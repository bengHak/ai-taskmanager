use super::*;
use aitm::navigation::BrowserPrompt;

type PromptTarget = (Key, String);

pub(super) struct ChromePrompt {
    target: PromptTarget,
    result: Option<Result<BrowserPrompt, String>>,
    _task: Task<()>,
}

impl Board {
    fn prompt_target(&self) -> Option<PromptTarget> {
        let s = self.chosen()?;
        if !self.detail
            || self.status.is_some()
            || !s.connected()
            || s.browser_site() != Some("ChatGPT")
        {
            return None;
        }
        let request = &s.current()?.request;
        (!request.is_empty()).then(|| ((s.source.clone(), s.id.clone()), request.clone()))
    }

    pub(super) fn update_chrome_prompt(&mut self, c: &mut Context<Self>) {
        let Some(target) = self.prompt_target() else {
            self.chrome_prompt = None;
            return;
        };
        if self
            .chrome_prompt
            .as_ref()
            .is_some_and(|p| p.target == target)
        {
            return;
        }
        let ((source, session), request) = target.clone();
        let requested = target.clone();
        let task = c.spawn(async move |this, c| {
            let result = c
                .background_executor()
                .spawn(async move {
                    send(Request::Prompt {
                        source,
                        session,
                        request,
                    })
                    .and_then(|r| {
                        r.prompt.ok_or_else(|| {
                            std::io::Error::other("Chrome 확장과 AITM을 업데이트해 주세요.").into()
                        })
                    })
                    .map_err(|e| e.to_string())
                })
                .await;
            let _ = this.update(c, |b, c| {
                if b.prompt_target().as_ref() == Some(&requested)
                    && let Some(cache) = &mut b.chrome_prompt
                    && cache.target == requested
                {
                    cache.result = Some(result);
                    c.notify();
                }
            });
        });
        self.chrome_prompt = Some(ChromePrompt {
            target,
            result: None,
            _task: task,
        });
    }

    fn chrome_prompt_section(&self, s: &Session, c: &Context<Self>) -> Div {
        let mut part =
            col()
                .gap(px(4.))
                .child(section(if s.phase().ended() || s.phase() == Phase::Ready {
                    "최근 프롬프트"
                } else {
                    "현재 프롬프트"
                }));
        let target = self.prompt_target();
        let cache = self
            .chrome_prompt
            .as_ref()
            .filter(|p| Some(&p.target) == target.as_ref());
        match cache.and_then(|p| p.result.as_ref()) {
            Some(Ok(p)) => {
                part = part.child(
                    txt(p.text.clone(), 13., TEXT)
                        .w_full()
                        .whitespace_normal()
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(px(6.))
                        .bg(rgb(BG)),
                );
                if p.truncated {
                    part = part.child(txt("프롬프트 일부 표시", 11., SUB));
                }
            }
            Some(Err(e)) => {
                part = part
                    .child(txt(e.clone(), 12., SUB))
                    .child(row().child(button(
                        "retry-prompt",
                        "다시 확인",
                        false,
                        c,
                        |b, _, _| b.chrome_prompt = None,
                    )));
            }
            None => {
                part = part.child(txt(
                    if target.is_some() {
                        "Chrome 탭에서 확인 중…"
                    } else {
                        "Chrome 탭의 프롬프트를 확인할 수 없습니다."
                    },
                    12.,
                    SUB,
                ))
            }
        }
        part
    }

    pub(super) fn original(s: &Session) -> Option<String> {
        if s.id.is_empty()
            || !s
                .id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        {
            return None;
        }
        let base = match s.browser_site()? {
            "ChatGPT" => "https://chatgpt.com/c/",
            "Claude" => "https://claude.ai/chat/",
            "Gemini" => "https://gemini.google.com/app/",
            "Grok" => "https://grok.com/c/",
            _ => return None,
        };
        Some(format!("{base}{}", s.id))
    }
    pub(super) fn open_original(&mut self, key: Key, c: &mut Context<Self>) {
        let probe = key.clone();
        self.notice = "크롬 탭 확인 중".into();
        c.spawn(async move |this, c| {
            let result = c
                .background_executor()
                .spawn(async move {
                    send(Request::Focus {
                        source: probe.0,
                        session: probe.1,
                    })
                    .map(|_| ())
                    .map_err(|e| e.to_string())
                })
                .await;
            let _ = this.update(c, |b, c| {
                if b.selected.as_ref() == Some(&key) {
                    b.fallback = result.is_err();
                    b.notice = result
                        .err()
                        .unwrap_or_else(|| "크롬 탭으로 이동했습니다.".into());
                    c.notify();
                }
            });
        })
        .detach();
    }
    fn origin(&self, s: &Session, c: &Context<Self>) -> Div {
        let mut r = row().flex_wrap();
        if let Some(url) = Self::original(s) {
            let key = (s.source.clone(), s.id.clone());
            r = r.child(button(
                "open-source",
                "크롬 탭으로 이동 ↗",
                true,
                c,
                move |b, _, c| {
                    b.open_original(key.clone(), c);
                },
            ));
            if self.fallback {
                r = r.child(button(
                    "fallback",
                    "기본 브라우저로 대화 주소 열기",
                    false,
                    c,
                    move |b, _, _| {
                        if let Err(e) = open::that(&url) {
                            b.notice = e.to_string();
                        }
                    },
                ));
            }
        }
        r
    }
    pub(super) fn recovery(&mut self, s: &Session) {
        self.open_settings(SettingsSection::Observation);
        self.connection_source = Some(s.source.clone());
    }
    fn details(&self, s: &Session, c: &Context<Self>) -> Div {
        let mut body = local::summary(s, c);
        if self
            .expanded
            .contains(&format!("children-{}-{}", s.source, s.id))
            && s.observers.get("local-discovery") == Some(&true)
            && let Some(d) = &s.local
        {
            for child in &d.children {
                body = body.child(pair(child.pid.to_string(), child.executable.clone()));
            }
        }
        body
    }
    pub(super) fn inspector(&self, s: &Session, c: &Context<Self>) -> Div {
        let lost = s.observation_lost();
        let badge_color = if lost { RED } else { tone(s.phase()) };
        let mut body = scroll_content().child(row().child(dot(badge_color)).child(txt(
            if lost {
                "관측 끊김"
            } else {
                s.phase().label()
            },
            13.,
            badge_color,
        )));
        if self.editing {
            body = body
                .child(Input::new(&self.rename).aria_label("세션 이름"))
                .child(
                    row()
                        .child(button("save", "이름 저장", true, c, |b, w, c| {
                            b.save_title(w, c)
                        }))
                        .child(button("cancel-rename", "취소", false, c, |b, _, _| {
                            b.editing = false
                        })),
                );
        } else {
            let name = s.name().to_string();
            body = body.child(title(session_label(s))).child(
                row()
                    .child(button(
                        "rename",
                        "이름 편집",
                        false,
                        c,
                        move |b, w, c| {
                            b.editing = true;
                            b.rename.update(c, |s, c| {
                                s.set_value(name.clone(), w, c);
                                s.focus(w, c);
                            });
                        },
                    ))
                    .child(button(
                        "flow-open",
                        "실행 흐름 열기",
                        true,
                        c,
                        |b, _, _| b.flow(),
                    )),
            );
        }
        if lost {
            let session = s.clone();
            body=body.child(section(if self.data.paused.contains(&s.source){"관측 일시 정지"}else{"관측 연결 끊김"})).child(pair("마지막 작업 상태",s.phase().label())).child(pair("마지막 관측",format!("{} · {} 전",clock(s.last),elapsed(now()-s.last)))).child(txt("작업의 현재 상태를 확인할 수 없습니다. 다시 연결되면 관측 공백 뒤에 새 상태를 표시합니다.",12.,SUB)).child(button("review-source","연결 확인",false,c,move|b,_,_|b.recovery(&session)));
            if let Some((_, m)) = s
                .activity_marks()
                .rev()
                .find(|(_, m)| m.phase == Phase::Gap)
            {
                body = body.child(pair("연결 경로", format!("{} · {}", s.source, m.evidence)));
            }
        } else if !s.connected() {
            body = body.child(pair("마지막 관측", clock(s.last)));
        }
        body = body.child(self.origin(s, c));
        if s.source == "Claude Code"
            && !s.id.is_empty()
            && s.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            let cmd = format!("claude --resume {}", s.id);
            body = body.child(button(
                "resume",
                "세션 복귀 명령 복사",
                false,
                c,
                move |b, _, c| {
                    c.write_to_clipboard(ClipboardItem::new_string(cmd.clone()));
                    b.notice = "복귀 명령을 복사했습니다.".into();
                },
            ));
        }
        for (id, ack) in &s.results {
            let (s, id, value) = (s.clone(), id.clone(), !*ack);
            body = body.child(button(
                format!("ack-{id}"),
                if value {
                    "결과 확인함"
                } else {
                    "확인 되돌리기"
                },
                false,
                c,
                move |b, _, c| b.ack(&s, id.clone(), value, c),
            ));
        }
        if !self.notice.is_empty() {
            body = body.child(txt(self.notice.clone(), 12., AMBER));
        }
        body = body
            .child(line())
            .child(section("세션 성능"))
            .child(local::usage(s))
            .child(self.rate(s));
        if s.browser_site() == Some("ChatGPT") {
            body = body.child(self.chrome_prompt_section(s, c));
        }
        body = body.child(self.details(s, c)).child(self.events(s));
        panel()
            .child(
                row()
                    .px(px(16.))
                    .h(px(44.))
                    .flex_none()
                    .child(glyph("panel-right", VIOLET, 16.))
                    .child(txt(s.browser_site().unwrap_or(&s.source).to_owned(), 13., SUB).flex_1())
                    .child(button("dismiss", "닫기", false, c, |b, _, _| {
                        b.detail = false;
                        b.editing = false;
                    })),
            )
            .child(line())
            .child(scroll("inspector-body", body))
    }
    fn events(&self, s: &Session) -> Div {
        let mut p = col().gap(px(6.)).child(section("최근 이벤트"));
        for (_, m) in s.activity_marks().rev().take(150) {
            p = p.child(
                col()
                    .gap(px(3.))
                    .py(px(4.))
                    .child(
                        row()
                            .child(dot(tone(m.phase)))
                            .child(txt(m.phase.label(), 13., TEXT))
                            .child(txt(clock(m.at), 11., MUTED)),
                    )
                    .child(txt(format!("{}  {}", m.evidence, m.call), 12., SUB)),
            );
        }
        p
    }
    fn rate(&self, s: &Session) -> Div {
        let n = now();
        let (desc, color) = if let Some((v, est)) = s.tps(n) {
            (
                format!(
                    "{}{} tok/s · 최근 5초 수신",
                    if est { "≈" } else { "" },
                    format_args!("{v:.1}")
                ),
                GREEN,
            )
        } else if let Some((v, ms)) = monitor::local_rate(s, n) {
            (
                format!("≈{v:.1} tok/s · 최근 {} 출력 증가율", elapsed(ms)),
                GREEN,
            )
        } else if let Some((t, _)) = s.speeds.last() {
            (format!("현재 미측정 · 마지막 기록 {}", clock(*t)), MUTED)
        } else {
            ("세션 속도 · 현재 측정값 없음".into(), MUTED)
        };
        let mut p = col().gap(px(4.)).child(txt(desc, 12., color));
        if !s.speeds.is_empty() {
            p = p.child(performance::rate_chart(&s.speeds, color));
        }
        for ((run, call), v) in s.call_rates(n) {
            p = p.child(pair(
                format!("호출 {call}"),
                format!("{v:.1} tok/s · {run}"),
            ));
        }
        for r in s.runs.values() {
            for (call, rate) in &r.rates {
                if let Some(v) = rate.engine {
                    p = p.child(pair("엔진 평균", format!("{v:.1} tok/s · {call}")));
                }
                if let Some(v) = rate.completed {
                    p = p.child(pair("응답 평균", format!("{v:.1} tok/s · {call}")));
                }
            }
        }
        p
    }
    pub(super) fn flow_page(&self, c: &Context<Self>) -> Div {
        let Some(s) = self.chosen() else {
            return panel().flex_1().child(button(
                "back-empty",
                "돌아가기",
                false,
                c,
                |b, _, _| b.leave(),
            ));
        };
        let mut p = panel()
            .flex_1()
            .child(
                row()
                    .h(px(46.))
                    .px(px(15.))
                    .child(button(
                        "go-back",
                        format!("‹  {}", self.back.0.name()),
                        false,
                        c,
                        |b, _, _| {
                            (b.page, b.detail) = b.back;
                            b.pinned = None;
                        },
                    ))
                    .child(txt(s.source.clone(), 12., SUB)),
            )
            .child(line());
        let mut tabs = row().px(px(18.)).py(px(8.));
        for (i, name) in ["요약", "실행 흐름", "성능", "이벤트"]
            .into_iter()
            .enumerate()
        {
            tabs = tabs.child(button(
                format!("tab-{i}"),
                name,
                self.tab == i,
                c,
                move |b, _, _| b.tab = i,
            ));
        }
        p = p
            .child(
                row()
                    .px(px(18.))
                    .pt(px(14.))
                    .child(title(session_label(s)).flex_shrink_1().min_w_0().truncate())
                    .child(dot(tone(s.phase())))
                    .child(txt(
                        s.phase().label(),
                        12.,
                        if s.connected() {
                            tone(s.phase())
                        } else {
                            MUTED
                        },
                    ))
                    .child(txt(
                        if s.observation_lost() {
                            "관측 끊김"
                        } else if s.connected() {
                            "관측 정상"
                        } else {
                            "마지막 관측 기록"
                        },
                        12.,
                        if s.observation_lost() { RED } else { SUB },
                    )),
            )
            .child(tabs)
            .child(line());
        let mut body = scroll_content()
            .child(
                row()
                    .flex_wrap()
                    .child(txt(
                        format!(
                            "세션 TPS  {}{}   ·   관측 경과  {}   ·",
                            monitor::speed(s),
                            if monitor::speed(s) == "—" {
                                ""
                            } else if s.connected() {
                                " tok/s"
                            } else {
                                " tok/s · 이전"
                            },
                            elapsed(s.last - s.since)
                        ),
                        12.,
                        SUB,
                    ))
                    .child(txt(
                        format!("컨텍스트  {}   ·", monitor::context(s)),
                        12.,
                        SUB,
                    ))
                    .child(txt(monitor::observation_time(s), 12., MUTED)),
            )
            .child(self.origin(s, c));
        if !self.notice.is_empty() {
            body = body.child(txt(self.notice.clone(), 12., AMBER));
        }
        match self.tab {
            0 => {
                body = body
                    .child(self.details(s, c))
                    .child(local::usage(s))
                    .child(row().child(button(
                        "flow-performance",
                        "세션 성능 보기",
                        false,
                        c,
                        |b, _, _| b.tab = 2,
                    )));
                if let Some(r) = self.data.dedicated(s) {
                    body = body.child(pair(
                        "로컬 자원",
                        format!(
                            "CPU {} · RAM {} MiB",
                            r.cpu.map_or("—".into(), |n| format!("{n:.1}%")),
                            r.memory / 1048576
                        ),
                    ));
                }
                for (id, ack) in &s.results {
                    let id = id.clone();
                    let value = !*ack;
                    let session = s.clone();
                    body = body.child(button(
                        format!("summary-ack-{id}"),
                        if value {
                            "결과 확인함"
                        } else {
                            "확인 되돌리기"
                        },
                        false,
                        c,
                        move |b, _, c| b.ack(&session, id.clone(), value, c),
                    ));
                }
                for (id, r) in &s.runs {
                    body = body.child(pair(
                        r.phase.label(),
                        format!("요청 {} · 실행 {id}", r.request),
                    ));
                }
            }
            1 => {
                body = body.child(section("관측된 실행 흐름"));
                if s.runs.is_empty() {
                    body=body.child(txt("이 소스가 보고한 세션 상태만 있습니다. 요청이나 실행 단계는 아직 관측되지 않았습니다.",13.,SUB));
                }
                for (id, r) in &s.runs {
                    body = body.child(self.graph(s, id, r, c));
                }
                body = body.child(self.events(s));
            }
            2 => {
                body = body
                    .child(section(if s.local.is_some() {
                        "세션 출력 증가율"
                    } else {
                        "세션 수신 TPS"
                    }))
                    .child(self.rate(s))
                    .child(local::usage(s));
                if let Some(r) = self.data.dedicated(s) {
                    body = body.child(performance::resource_charts(r));
                } else {
                    body = body.child(txt("세션 전용 프로세스 귀속 정보 없음", 12., MUTED));
                }
            }
            _ => body = body.child(self.events(s)),
        }
        p.child(scroll("flow-body", body))
    }
    pub(super) fn history(&self, c: &Context<Self>) -> Div {
        let query = self.query(c);
        let mut marks: Vec<_> = self
            .data
            .sessions
            .iter()
            .filter(|s| s.matches_search(&query))
            .flat_map(|s| s.activity_marks().map(move |(index, m)| (s, index, m)))
            .collect();
        marks.sort_by_key(|(_, _, m)| std::cmp::Reverse(m.at));
        let mut body = scroll_content().gap_0();
        if marks.is_empty() {
            body = body.child(
                col()
                    .mt(px(85.))
                    .items_center()
                    .gap(px(12.))
                    .child(glyph("clock-3", MUTED, 28.))
                    .child(title(if query.is_empty() {
                        "아직 기록된 이벤트가 없습니다"
                    } else {
                        "검색과 일치하는 이벤트가 없습니다"
                    }))
                    .when(!query.is_empty(), |p| {
                        p.child(button(
                            "clear-history",
                            "전체 기록 보기",
                            false,
                            c,
                            |b, w, c| b.clear(w, c),
                        ))
                    }),
            );
        }
        if !marks.is_empty() {
            body = body.child(
                row()
                    .flex_none()
                    .h(px(35.))
                    .px(px(8.))
                    .py(px(6.))
                    .child(txt("시각", 12., MUTED).w(px(68.)))
                    .child(txt("상태", 12., MUTED).w(px(86.)))
                    .child(txt("세션", 12., MUTED).flex_1())
                    .child(txt("소스", 12., MUTED).w(px(120.)))
                    .child(txt("근거 / 호출", 12., MUTED).flex_1()),
            );
        }
        let mut date = String::new();
        for (s, index, m) in marks {
            let day = chrono::DateTime::from_timestamp_millis(m.at).map_or(String::new(), |t| {
                t.with_timezone(&chrono::Local)
                    .format("%Y-%m-%d")
                    .to_string()
            });
            if day != date {
                date = day;
                body = body.child(section(date.clone()));
            }
            let k = (s.source.clone(), s.id.clone());
            let n = session_label(s);
            body = body.child(
                control(
                    format!("event-{}-{}-{index}", s.source, s.id),
                    format!(
                        "{} · {} · {} · {} · {}",
                        n,
                        clock(m.at),
                        m.phase.label(),
                        s.source,
                        m.evidence
                    ),
                    false,
                    c,
                    move |b, _, _| b.select(k.clone()),
                )
                .h(px(36.))
                .rounded_none()
                .border_0()
                .border_b_1()
                .px(px(8.))
                .child(txt(clock(m.at), 12., MUTED).w(px(68.)))
                .child(txt(m.phase.label(), 12., tone(m.phase)).w(px(86.)))
                .child(txt(n, 13., TEXT).flex_1().truncate())
                .child(txt(s.source.clone(), 12., SUB).w(px(120.)).truncate())
                .child(
                    txt(format!("{} {}", m.evidence, m.call), 12., MUTED)
                        .flex_1()
                        .truncate(),
                ),
            );
        }
        panel()
            .flex_1()
            .child(
                row()
                    .px(px(18.))
                    .h(px(52.))
                    .child(glyph("clock-3", VIOLET, 18.))
                    .child(title("기록")),
            )
            .child(line())
            .child(scroll("history", body))
    }
}
