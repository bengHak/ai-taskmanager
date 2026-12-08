use super::*;
use aitm::navigation::BrowserPrompt;

type PromptTarget = (Key, String);
const EVENT_PREVIEW_SIZE: usize = 4;
pub(super) const EVENT_PAGE_SIZE: usize = 60;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum HistoryFilter {
    Waiting,
    Results,
    Issues,
}

impl HistoryFilter {
    const ALL: [Self; 3] = [Self::Waiting, Self::Results, Self::Issues];

    fn label(self) -> &'static str {
        match self {
            Self::Waiting => t("응답 대기", "Waiting"),
            Self::Results => t("결과", "Results"),
            Self::Issues => t("실패·끊김", "Failed & Gaps"),
        }
    }

    fn includes(self, phase: Phase) -> bool {
        match self {
            Self::Waiting => matches!(phase, Phase::Waiting | Phase::Blocked),
            Self::Results => matches!(phase, Phase::Ready | Phase::Completed),
            Self::Issues => matches!(phase, Phase::Failed | Phase::Gap | Phase::Interrupted),
        }
    }
}

pub(super) struct ChromePrompt {
    target: PromptTarget,
    result: Option<Result<BrowserPrompt, String>>,
    _task: Task<()>,
}

fn timed_phase(phase: Phase) -> bool {
    matches!(
        phase,
        Phase::Active
            | Phase::Submitted
            | Phase::Generating
            | Phase::Tool
            | Phase::Waiting
            | Phase::Blocked
            | Phase::AgentWaiting
    )
}

fn event_timing(mark: &aitm::Mark, newer: Option<&aitm::Mark>, recovered: bool) -> String {
    event_timing_for(mark, newer, recovered, locale())
}

fn event_timing_for(
    mark: &aitm::Mark,
    newer: Option<&aitm::Mark>,
    recovered: bool,
    loc: Locale,
) -> String {
    if timed_phase(mark.phase)
        && let Some(next) = newer
        && (mark.run == next.run || (next.phase == Phase::Gap && next.run.is_empty()))
        && next.at.saturating_sub(mark.at) >= 1000
    {
        let span = elapsed_for(next.at.saturating_sub(mark.at), loc);
        return if next.phase == Phase::Gap {
            format!("{} {span}", loc.pick("공백 전", "Before gap"))
        } else if recovered {
            format!("{} {span}", loc.pick("재연결 후", "After reconnect"))
        } else {
            span
        };
    }
    clock(mark.at)
}

fn event_trail(s: &Session, limit: usize, evidence_limit: usize) -> (Div, usize, bool) {
    let mut marks = s.activity_marks().rev().peekable();
    let mut trail = col();
    let mut shown = 0;
    let mut newer: Option<&aitm::Mark> = None;
    while shown < limit {
        let Some((_, mark)) = marks.next() else {
            break;
        };
        shown += 1;
        let gap = mark.phase == Phase::Gap;
        let older = marks.peek().map(|(_, mark)| *mark);
        let connect_next = !gap && shown < limit && older.is_some_and(|m| m.phase != Phase::Gap);
        let stem = || div().absolute().left(px(5.)).w(px(1.)).bg(rgb(LINE));
        let marker = div()
            .relative()
            .w(px(11.))
            .flex_none()
            .when(!gap && newer.is_some_and(|m| m.phase != Phase::Gap), |p| {
                p.child(stem().top_0().h(px(15.)))
            })
            .when(connect_next, |p| p.child(stem().top(px(15.)).bottom_0()))
            .child(dot(tone(mark.phase)).absolute().left(px(2.)).top(px(11.)));
        let call = mark.call.trim();
        let tool = mark.phase == Phase::Tool && !call.is_empty();
        let label = if tool {
            format!("{} · {call}", mark.phase.label())
        } else {
            mark.phase.label().into()
        };
        let raw_evidence = display_evidence(mark.evidence.trim());
        let evidence = match (raw_evidence.as_ref(), if tool { "" } else { call }) {
            (evidence, "") | ("", evidence) => evidence.to_owned(),
            (evidence, call) => format!("{evidence} · {call}"),
        };
        let recovered = older.is_some_and(|m| m.phase == Phase::Gap && m.at <= mark.at);
        let timing = event_timing(mark, newer, recovered);
        let show_evidence = shown <= evidence_limit && !evidence.is_empty();
        let item = row().items_stretch().gap(px(8.)).child(marker).child(
            col()
                .flex_1()
                .gap(px(2.))
                .py(px(6.))
                .child(
                    row()
                        .items_start()
                        .gap(px(8.))
                        .child(
                            txt(
                                label,
                                12.5,
                                if gap { RED_SOFT } else { soft_tone(mark.phase) },
                            )
                            .font_weight(FontWeight::MEDIUM)
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal(),
                        )
                        .child(mono(timing, 11., MUTED)),
                )
                .when(show_evidence, |p| {
                    p.child(txt(evidence.clone(), 11., DIM).whitespace_normal())
                }),
        );
        trail = if !show_evidence && !evidence.is_empty() {
            trail.child(item.id(("event-evidence", shown)).tooltip(tip(evidence)))
        } else {
            trail.child(item)
        };
        newer = Some(mark);
    }
    (trail, shown, marks.peek().is_some())
}

impl Board {
    pub(super) fn open_flow_tab(&mut self, tab: usize) {
        self.tab = tab;
        self.event_limit = EVENT_PAGE_SIZE;
        self.flow_scroll.set_offset(Point::default());
    }

    fn prompt_target(&self) -> Option<PromptTarget> {
        let s = self.chosen()?;
        if !self.show_prompts
            || !self.detail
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
                            std::io::Error::other(t(
                                "Chrome 확장과 AITM을 업데이트해 주세요.",
                                "Update the Chrome extension and AITM.",
                            ))
                            .into()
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

    fn prompt_preview_section(&self, s: &Session, preview: &aitm::prompt::PromptPreview) -> Div {
        let heading = if s.phase().ended() || s.phase() == Phase::Ready {
            t("최근 프롬프트 · 메모리 전용", "RECENT PROMPT · MEMORY-ONLY")
        } else {
            t(
                "현재 프롬프트 · 메모리 전용",
                "CURRENT PROMPT · MEMORY-ONLY",
            )
        };
        let mut part = col()
            .gap(px(5.))
            .px(px(12.))
            .py(px(10.))
            .rounded(px(10.))
            .bg(rgb(BG))
            .border_1()
            .border_color(rgb(LINE))
            .child(txt(heading, 10.5, MUTED).font_weight(FontWeight::SEMIBOLD))
            .child(
                txt(preview.text.clone(), 13., TEXT_SOFT)
                    .w_full()
                    .whitespace_normal(),
            );
        if preview.truncated {
            part = part.child(txt(
                t("프롬프트 일부 표시", "Partial prompt shown"),
                11.,
                DIM,
            ));
        }
        part
    }

    fn chrome_prompt_section(&self, s: &Session, c: &Context<Self>) -> Div {
        let heading = if s.phase().ended() || s.phase() == Phase::Ready {
            t("최근 프롬프트 · 메모리 전용", "RECENT PROMPT · MEMORY-ONLY")
        } else {
            t(
                "현재 프롬프트 · 메모리 전용",
                "CURRENT PROMPT · MEMORY-ONLY",
            )
        };
        let mut part = col()
            .gap(px(5.))
            .px(px(12.))
            .py(px(10.))
            .rounded(px(10.))
            .bg(rgb(BG))
            .border_1()
            .border_color(rgb(LINE))
            .child(txt(heading, 10.5, MUTED).font_weight(FontWeight::SEMIBOLD));
        let target = self.prompt_target();
        let cache = self
            .chrome_prompt
            .as_ref()
            .filter(|p| Some(&p.target) == target.as_ref());
        match cache.and_then(|p| p.result.as_ref()) {
            Some(Ok(p)) => {
                part = part.child(
                    txt(p.text.clone(), 13., TEXT_SOFT)
                        .w_full()
                        .whitespace_normal(),
                );
                if p.truncated {
                    part = part.child(txt(
                        t("프롬프트 일부 표시", "Partial prompt shown"),
                        11.,
                        DIM,
                    ));
                }
            }
            Some(Err(e)) => {
                part = part
                    .child(txt(e.clone(), 12., SUB))
                    .child(row().child(button(
                        "retry-prompt",
                        t("다시 확인", "Retry"),
                        false,
                        c,
                        |b, _, _| b.chrome_prompt = None,
                    )));
            }
            None => {
                part = part.child(txt(
                    if target.is_some() {
                        t("Chrome 탭에서 확인 중…", "Reading from Chrome tab…")
                    } else {
                        t(
                            "Chrome 탭의 프롬프트를 확인할 수 없습니다.",
                            "Unable to read prompt from Chrome tab.",
                        )
                    },
                    12.,
                    SUB,
                ))
            }
        }
        part
    }

    pub(super) fn original(s: &Session) -> Option<String> {
        aitm::navigation::verified_conversation_url(s)
    }
    pub(super) fn open_original(&mut self, key: Key, c: &mut Context<Self>) {
        let probe = key.clone();
        self.return_to_source(
            key,
            true,
            move || {
                send(Request::Focus {
                    source: probe.0,
                    session: probe.1,
                })
                .map(|_| ())
                .map_err(|e| e.to_string())
            },
            c,
        );
    }

    #[cfg(target_os = "macos")]
    pub(super) fn terminal_target(s: &Session) -> Option<aitm::ProcessKey> {
        s.process.or_else(|| {
            let local = s.local.as_ref()?;
            (s.observers.get("local-discovery") == Some(&true)).then_some(local.process)?
        })
    }

    fn return_to_source(
        &mut self,
        key: Key,
        browser: bool,
        open: impl FnOnce() -> Result<(), String> + Send + 'static,
        c: &mut Context<Self>,
    ) {
        self.fallback = false;
        self.notice = if browser {
            t("Chrome 탭 확인 중", "Opening Chrome tab…")
        } else {
            t("터미널 확인 중", "Opening Terminal…")
        }
        .into();
        c.spawn(async move |this, c| {
            let result = c.background_executor().spawn(async move { open() }).await;
            let _ = this.update(c, |b, c| {
                if b.selected.as_ref() == Some(&key) {
                    b.fallback = browser && result.is_err();
                    b.notice = result.err().unwrap_or_else(|| {
                        if browser {
                            t("Chrome 탭으로 이동했습니다.", "Switched to Chrome tab.")
                        } else {
                            t("터미널로 이동했습니다.", "Switched to Terminal.")
                        }
                        .into()
                    });
                    c.notify();
                }
            });
        })
        .detach();
    }
    pub(super) fn return_button(
        &self,
        s: &Session,
        id: &'static str,
        primary: bool,
        c: &Context<Self>,
    ) -> Option<Control> {
        let key = (s.source.clone(), s.id.clone());
        if Self::original(s).is_some() {
            let label = t("크롬 탭으로 이동 ↗", "Open Chrome tab ↗");
            return Some(if primary {
                primary_cta(id, label, Some("external-link"), c, move |b, _, c| {
                    b.set_return_selection(&key);
                    b.open_original(key.clone(), c);
                })
            } else {
                button(id, label, false, c, move |b, _, c| {
                    b.set_return_selection(&key);
                    b.open_original(key.clone(), c);
                })
            });
        }
        #[cfg(target_os = "macos")]
        if let Some(process) = Self::terminal_target(s) {
            let label = t("터미널 열기 ↗", "Open Terminal ↗");
            return Some(if primary {
                primary_cta(id, label, Some("external-link"), c, move |b, _, c| {
                    b.set_return_selection(&key);
                    b.return_to_source(
                        key.clone(),
                        false,
                        move || {
                            aitm::process::terminal::focus(process)
                                .map_err(|error| error.to_string())
                        },
                        c,
                    );
                })
            } else {
                button(id, label, false, c, move |b, _, c| {
                    b.set_return_selection(&key);
                    b.return_to_source(
                        key.clone(),
                        false,
                        move || {
                            aitm::process::terminal::focus(process)
                                .map_err(|error| error.to_string())
                        },
                        c,
                    );
                })
            });
        }
        None
    }

    fn set_return_selection(&mut self, key: &Key) {
        if self.selected.as_ref() != Some(key) {
            let detail = self.detail;
            self.select(key.clone());
            self.detail = detail;
        }
    }

    pub(super) fn browser_fallback(&self, s: &Session, c: &Context<Self>) -> Option<Control> {
        let url = self.fallback.then(|| Self::original(s)).flatten()?;
        Some(button(
            "fallback",
            t(
                "기본 브라우저로 대화 주소 열기",
                "Open URL in default browser",
            ),
            false,
            c,
            move |b, _, _| {
                if let Err(e) = open::that(&url) {
                    b.notice = e.to_string();
                }
            },
        ))
    }

    fn parent_link(&self, s: &Session, c: &Context<Self>) -> Option<Control> {
        let parent = parent_session(&self.data, s)?;
        let key = (parent.source.clone(), parent.id.clone());
        Some(button(
            "open-parent",
            t("상위 세션 열기", "Open parent session"),
            false,
            c,
            move |b, _, _| {
                if b.page == Page::Flow {
                    (b.page, b.detail) = b.back;
                }
                b.select(key.clone());
            },
        ))
    }
    pub(super) fn recovery(&mut self, source: String) {
        self.open_settings(SettingsSection::Observation);
        self.connection_source = Some(source);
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

    fn result_review(&self, s: &Session, c: &Context<Self>) -> Div {
        let mut results: Vec<_> = s.results.iter().collect();
        results.sort_by_key(|(id, _)| {
            std::cmp::Reverse(s.result_observations.get(*id).map(|entry| entry.at))
        });
        let mut review = col().child(
            section(t("관측된 결과", "Observed results"))
                .mt(px(4.))
                .mb_0(),
        );
        for (position, (id, ack)) in results.into_iter().enumerate() {
            let color = if *ack { SUB } else { BLUE };
            let state = if *ack {
                t("확인함", "Acknowledged")
            } else {
                t("미확인", "Unread")
            };
            let label = if s.results.len() > 1 {
                format!("{} {} · {state}", t("결과", "Result"), position + 1)
            } else {
                state.into()
            };
            let mut card = col().gap(px(6.)).py(px(8.)).child(
                row()
                    .gap(px(5.))
                    .child(dot(color))
                    .child(txt(label, 12., color)),
            );
            if let Some(result) = s.result_observations.get(id) {
                card = card.child(
                    txt(
                        format!(
                            "{} · {}",
                            clock(result.at),
                            display_evidence(&result.evidence)
                        ),
                        12.,
                        SUB,
                    )
                    .whitespace_normal(),
                );
            }
            if s.results.len() > 1 {
                card = card.child(
                    txt(id.clone(), 11., MUTED)
                        .truncate()
                        .id(format!("review-id-{id}"))
                        .tooltip(tip(id.clone())),
                );
            }
            let (key, id, value) = ((s.source.clone(), s.id.clone()), id.clone(), !*ack);
            let action = if value {
                t("결과 확인함", "Acknowledge result")
            } else {
                t("확인 되돌리기", "Undo ack")
            };
            let button = button(format!("ack-{id}"), action, value, c, move |b, _, c| {
                b.ack(&key, id.clone(), value, c)
            });
            review = review
                .when(position > 0, |p| p.child(line()))
                .child(card.child(row().child(if s.results.len() > 1 {
                    button.aria_label(format!(
                        "{action} · {} {}",
                        t("결과", "Result"),
                        position + 1
                    ))
                } else {
                    button
                })));
        }
        review
    }

    fn chrome_host_summary(&self) -> String {
        match &self.chrome_host {
            aitm::setup::ChromeHostStatus::Registered {
                binary_exists: true,
                ..
            } => t("등록됨 (정상)", "Registered (OK)").into(),
            aitm::setup::ChromeHostStatus::Registered {
                binary_exists: false,
                ..
            } => t("실행 파일 재등록 필요", "Binary re-registration needed").into(),
            aitm::setup::ChromeHostStatus::Invalid(reason) => {
                format!("{} · {reason}", t("설정 오류", "Config error"))
            }
            aitm::setup::ChromeHostStatus::NotRegistered => t("미등록", "Not registered").into(),
        }
    }

    fn session_status(&self, s: &Session, c: &Context<Self>) -> Div {
        let phase = s.phase();
        let offline = self.status.is_some();
        let lost = self.observation_lost(s);
        let acked_issue = !self.collector_lost(s) && s.issue_acknowledged();
        let paused = self.data.is_paused(&s.source);
        let cause = self.issue_cause(s);
        let status = if lost {
            self.observation_issue(s)
        } else if acked_issue {
            monitor::acknowledged_issue_label(s)
        } else if phase == Phase::Discovered {
            t("작업 상태 미확인", "Status unverified")
        } else {
            phase.label()
        };
        let color = if lost {
            if !offline && paused { AMBER } else { RED }
        } else if acked_issue {
            SUB
        } else {
            tone(phase)
        };
        let at = now();
        let mut marks = s.activity_marks().rev();
        let mark = marks.next().map(|(_, m)| m).filter(|m| {
            m.phase == phase
                && s.current().is_none_or(|run| {
                    s.runs
                        .get(&m.run)
                        .is_some_and(|observed| std::ptr::eq(run, observed))
                        || (m.at == s.agent_state_at
                            && s.agent_state.is_some_and(|state| state.phase() == phase))
                })
        });
        let has_gap_state = lost || (acked_issue && s.observation_lost());
        let timing = if has_gap_state && !offline {
            monitor::last_signal(s, at)
        } else if !has_gap_state && !s.connected() && s.last > 0 {
            Some(format!(
                "{} {}",
                t("마지막 관측", "Last observed"),
                clock(s.last)
            ))
        } else if let Some(mark) =
            mark.filter(|_| !has_gap_state && !offline && s.connected() && timed_phase(phase))
            && mark.at > 0
            && mark.at <= at
        {
            let recovered = marks
                .next()
                .is_some_and(|(_, m)| m.phase == Phase::Gap && m.at <= mark.at);
            Some(format!(
                "{} {}",
                if recovered {
                    t("재연결 후", "After reconnect")
                } else {
                    t("관측 경과", "Elapsed")
                },
                elapsed(at - mark.at)
            ))
        } else if let Some(mark) = mark.filter(|_| phase.settled() && !has_gap_state && !offline) {
            Some(clock(mark.at))
        } else if phase == Phase::Discovered
            && !has_gap_state
            && !offline
            && let Some(activity) = s.local.as_ref().and_then(|d| d.activity_at)
        {
            let span = elapsed(at - activity);
            Some(if locale().is_en() {
                format!("Last active {span} ago")
            } else {
                format!("마지막 활동 {span} 전")
            })
        } else if s.last > 0 {
            Some(format!(
                "{} {}",
                t("마지막 수신", "Last signal"),
                clock(s.last)
            ))
        } else {
            None
        };
        let mut card = col()
            .gap(px(5.))
            .p(px(14.))
            .rounded(px(12.))
            .border_1()
            .border_color(if has_gap_state {
                tint(RED, 0.38)
            } else if !s.results.is_empty() && unread_count(s) > 0 {
                tint(BLUE, 0.35)
            } else if monitor::waiting_reason(s).is_some() {
                tint(AMBER, 0.38)
            } else {
                rgb(BORDER_CARD)
            })
            .bg(rgb(SURFACE))
            .child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .child(
                        row()
                            .gap(px(7.))
                            .child(dot(color))
                            .child(txt(status, 13., color).font_weight(FontWeight::SEMIBOLD)),
                    )
                    .when_some(timing, |r, timing| r.child(mono(timing, 11.5, MUTED))),
            );
        if has_gap_state {
            card = card.child(pair(t("마지막 작업 상태", "Last state"), phase.label()));
            if s.last > 0 && !offline {
                card = card.child(pair(t("마지막 수신", "Last signal"), clock(s.last)));
            }
        }
        if let Some(reason) = monitor::waiting_reason(s) {
            card = card.child(
                pair(t("입력 대기 사유", "Wait reason"), reason.to_owned()).whitespace_normal(),
            );
        } else if !has_gap_state
            && let Some(operation) = s.local.as_ref().and_then(|d| d.last_operation.as_ref())
        {
            card = card.child(
                pair(
                    t("마지막 동작", "Last action"),
                    display_operation(operation).into_owned(),
                )
                .whitespace_normal(),
            );
        }
        if has_gap_state
            && s.observation_lost()
            && let Some((_, mark)) = s
                .activity_marks()
                .rev()
                .find(|(_, m)| m.phase == Phase::Gap)
        {
            card = card.child(
                pair(
                    t("연결 경로", "Connection"),
                    format!("{} · {}", s.source, display_evidence(&mark.evidence)),
                )
                .whitespace_normal(),
            );
        }
        if cause == Some(monitor::IssueCause::BrowserLost) {
            card = card.child(
                pair(
                    t("Chrome 브리지", "Chrome bridge"),
                    self.chrome_host_summary(),
                )
                .whitespace_normal(),
            );
        }
        if acked_issue {
            card = card.child(
                txt(
                    t(
                        "이 문제는 확인 처리되어 관측 문제 목록에서 제외되었습니다. 새 끊김이나 실패가 발생하면 다시 표시됩니다.",
                        "This issue was acknowledged and hidden from Observation Issues. New gaps or failures will resurface.",
                    ),
                    11.,
                    MUTED,
                )
                .whitespace_normal(),
            );
        }
        if let Some(cause) = cause {
            let key = (s.source.clone(), s.id.clone());
            let mut actions = row().mt(px(5.)).flex_wrap().gap(px(6.));
            match cause {
                monitor::IssueCause::CollectorOffline => {
                    actions = actions.child(button(
                        "detail-restart-collector",
                        t("수집기 재시작", "Restart collector"),
                        true,
                        c,
                        |b, _, c| b.restart_collector(c),
                    ));
                }
                monitor::IssueCause::Paused => {
                    let resume_source = s.source.clone();
                    let review_source = s.source.clone();
                    let ack_key = key.clone();
                    actions = actions
                        .child(button(
                            "detail-resume-observe",
                            t("관측 재개", "Resume"),
                            true,
                            c,
                            move |b, _, c| b.resume_observation(resume_source.clone(), c),
                        ))
                        .child(button(
                            "detail-ack-issue",
                            if acked_issue {
                                t("문제 확인 되돌리기", "Undo issue ack")
                            } else {
                                t("문제 확인함", "Ack issue")
                            },
                            false,
                            c,
                            move |b, _, c| b.ack_issue(&ack_key, !acked_issue, c),
                        ))
                        .child(button(
                            "review-source",
                            t("연결 확인", "Check connection"),
                            false,
                            c,
                            move |b, _, _| b.recovery(review_source.clone()),
                        ));
                }
                monitor::IssueCause::BrowserLost => {
                    let host_ready = self.chrome_host.is_ready();
                    let can_repair = self.chrome_host.extension_id().is_some()
                        && self.aitm_binary_path().is_some();
                    if !host_ready {
                        if can_repair {
                            actions = actions.child(button(
                                "detail-repair-chrome-host",
                                t("브리지 다시 등록", "Re-register bridge"),
                                true,
                                c,
                                |b, _, _| b.repair_chrome_host(),
                            ));
                        } else {
                            actions = actions.child(button(
                                "detail-chrome-setup",
                                t("Chrome 연결 설정", "Chrome setup"),
                                true,
                                c,
                                |b, _, _| {
                                    b.open_settings(SettingsSection::Connections);
                                    b.expanded.insert("chrome".into());
                                },
                            ));
                        }
                    }
                    let sync_key = key.clone();
                    let reopen_key = key.clone();
                    let ack_key = key.clone();
                    let review_source = s.source.clone();
                    actions = actions
                        .child(button(
                            "detail-resync-browser",
                            if self.browser_syncing.as_ref() == Some(&key) {
                                t("스냅샷 요청 중…", "Requesting snapshot…")
                            } else {
                                t("스냅샷 다시 받기", "Resync snapshot")
                            },
                            host_ready && !acked_issue,
                            c,
                            move |b, _, c| b.resync_browser(sync_key.clone(), c),
                        ))
                        .when(Self::original(s).is_some(), |r| {
                            r.child(button(
                                "detail-reopen-browser",
                                t("대화 다시 열기", "Reopen chat"),
                                false,
                                c,
                                move |b, _, c| b.reopen_browser(reopen_key.clone(), c),
                            ))
                        })
                        .child(button(
                            "detail-ack-issue",
                            if acked_issue {
                                t("문제 확인 되돌리기", "Undo issue ack")
                            } else {
                                t("문제 확인함", "Ack issue")
                            },
                            false,
                            c,
                            move |b, _, c| b.ack_issue(&ack_key, !acked_issue, c),
                        ))
                        .child(button(
                            "review-source",
                            t("연결 확인", "Check connection"),
                            false,
                            c,
                            move |b, _, _| b.recovery(review_source.clone()),
                        ));
                }
                monitor::IssueCause::LocalLost => {
                    let ack_key = key.clone();
                    let review_source = s.source.clone();
                    actions = actions
                        .child(button(
                            "detail-rescan-local",
                            if self.rescanning {
                                t("다시 스캔 중…", "Rescanning…")
                            } else {
                                t("다시 스캔", "Rescan")
                            },
                            !acked_issue,
                            c,
                            |b, _, c| b.rescan_local(c),
                        ))
                        .child(button(
                            "detail-ack-issue",
                            if acked_issue {
                                t("문제 확인 되돌리기", "Undo issue ack")
                            } else {
                                t("문제 확인함", "Ack issue")
                            },
                            false,
                            c,
                            move |b, _, c| b.ack_issue(&ack_key, !acked_issue, c),
                        ))
                        .child(button(
                            "review-source",
                            t("연결 확인", "Check connection"),
                            false,
                            c,
                            move |b, _, _| b.recovery(review_source.clone()),
                        ));
                }
                monitor::IssueCause::Failed => {
                    if !offline {
                        let ack_key = key.clone();
                        actions = actions.child(button(
                            "detail-ack-issue",
                            if acked_issue {
                                t("문제 확인 되돌리기", "Undo issue ack")
                            } else {
                                t("문제 확인함", "Ack issue")
                            },
                            !acked_issue,
                            c,
                            move |b, _, c| b.ack_issue(&ack_key, !acked_issue, c),
                        ));
                        if s.browser_site().is_none() {
                            actions = actions.child(button(
                                "detail-rescan-local",
                                if self.rescanning {
                                    t("다시 스캔 중…", "Rescanning…")
                                } else {
                                    t("다시 스캔", "Rescan")
                                },
                                false,
                                c,
                                |b, _, c| b.rescan_local(c),
                            ));
                        }
                    }
                }
            }
            card = card.child(actions);
        }
        if !s.results.is_empty() {
            card = card.child(self.result_review(s, c));
        }
        if s.source == "Claude Code"
            && !s.id.is_empty()
            && s.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            let cmd = format!("claude --resume {}", s.id);
            card = card.child(row().child(button(
                "resume",
                t("세션 복귀 명령 복사", "Copy resume command"),
                false,
                c,
                move |b, _, c| {
                    c.write_to_clipboard(ClipboardItem::new_string(cmd.clone()));
                    b.notice = t("복귀 명령을 복사했습니다.", "Copied resume command.").into();
                },
            )));
        }
        card
    }

    fn live_telemetry_card(&self, s: &Session) -> Option<Div> {
        let counters = local::token_counters(s);
        let (ctx_used, ctx_limit) = local::context_tokens(s);
        let quotas = local::quota_rows(s);
        let at = now();
        let online = self.status.is_none();
        let live_tps = if online {
            s.tps(at)
                .map(|(v, est)| (v, est, t("최근 5초 수신", "5s receive window").to_owned()))
                .or_else(|| {
                    monitor::local_rate(s, at).map(|(v, ms)| {
                        (
                            v,
                            true,
                            if locale().is_en() {
                                format!("{} output window", elapsed(ms))
                            } else {
                                format!("최근 {} 출력", elapsed(ms))
                            },
                        )
                    })
                })
        } else {
            None
        };
        let has_rate = !s.speeds.is_empty()
            || live_tps.is_some()
            || s.runs.values().any(|r| {
                r.rates
                    .values()
                    .any(|v| v.engine.is_some() || v.completed.is_some())
            });
        let measured = !counters.is_empty() || ctx_used.is_some() || !quotas.is_empty() || has_rate;
        if !measured {
            return None;
        }
        let window_caption = if let Some((_, _, ref w)) = live_tps {
            w.clone()
        } else if let Some((t_val, _)) = s.speeds.last() {
            format!("{} {}", t("마지막 기록", "Last recorded"), clock(*t_val))
        } else {
            t("관측된 세션 메트릭", "Observed session metrics").into()
        };
        let peak = s.speeds.iter().map(|(_, v)| *v).fold(0., f64::max);
        let pct = monitor::percent(s);
        let warning = pct.is_some_and(|v| v >= 80.);

        let mut kpis = row().flex_wrap().items_baseline().gap(px(22.));
        if let Some((v, est, _)) = &live_tps {
            kpis = kpis.child(
                row()
                    .items_baseline()
                    .gap(px(4.))
                    .child(
                        mono(
                            format!("{}{v:.1}", if *est { "≈" } else { "" }),
                            24.,
                            ACCENT,
                        )
                        .font_weight(FontWeight::BOLD),
                    )
                    .child(txt("tok/s", 12.5, PROMPT).font_weight(FontWeight::MEDIUM)),
            );
        } else if let Some((_, last_v)) = s.speeds.last() {
            kpis = kpis.child(
                row()
                    .items_baseline()
                    .gap(px(4.))
                    .child(mono(format!("{last_v:.1}"), 24., SUB).font_weight(FontWeight::BOLD))
                    .child(txt("tok/s", 12.5, MUTED)),
            );
        }
        if let Some(p) = pct {
            kpis = kpis.child(
                row()
                    .items_baseline()
                    .gap(px(5.))
                    .child(
                        mono(format!("{p:.0}%"), 24., if warning { AMBER } else { TEXT })
                            .font_weight(FontWeight::BOLD),
                    )
                    .child(
                        txt(t("컨텍스트", "context"), 12.5, PROMPT).font_weight(FontWeight::MEDIUM),
                    ),
            );
        } else if let Some(used) = ctx_used {
            kpis = kpis.child(
                row()
                    .items_baseline()
                    .gap(px(5.))
                    .child(mono(tokens(used), 22., TEXT).font_weight(FontWeight::BOLD))
                    .child(txt(t("컨텍스트 tok", "context tok"), 12., PROMPT)),
            );
        }

        let mut card = col()
            .flex_1()
            .min_w_0()
            .p(px(16.))
            .gap(px(10.))
            .rounded(px(14.))
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(BORDER_CARD))
            .child(
                row()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        txt(t("세션 성능", "Session performance"), 14., TEXT)
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(mono(window_caption, 11.5, MUTED)),
            );
        if live_tps.is_some() || !s.speeds.is_empty() || ctx_used.is_some() {
            card = card.child(kpis);
        }
        if let Some(p) = pct {
            card = card.child(
                div()
                    .w_full()
                    .h(px(7.))
                    .rounded(px(4.))
                    .bg(rgb(TRACK))
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .rounded(px(4.))
                            .w(relative((p / 100.).clamp(0., 1.) as f32))
                            .bg(rgb(if warning { AMBER } else { ACCENT })),
                    ),
            );
        }
        let left_meta = match (ctx_used, ctx_limit) {
            (Some(u), Some(l)) => Some(format!(
                "{} / {} {}",
                tokens(u),
                tokens(l),
                t("토큰", "tokens")
            )),
            (Some(u), None) => Some(format!(
                "{} tok · {}",
                tokens(u),
                t("한도 미제공", "limit N/A")
            )),
            _ => None,
        };
        let right_meta = (peak > 0.).then(|| format!("{} {peak:.1} tok/s", t("최대", "Peak")));
        if left_meta.is_some() || right_meta.is_some() {
            card = card.child(
                row()
                    .justify_between()
                    .gap(px(8.))
                    .when_some(left_meta, |r, v| r.child(mono(v, 11.5, MUTED)))
                    .child(div().flex_1())
                    .when_some(right_meta, |r, v| r.child(mono(v, 11.5, MUTED))),
            );
        }
        if !s.speeds.is_empty() {
            let chart_color = if live_tps.is_some() { ACCENT } else { MUTED };
            card = card.child(performance::sparkline_chart(&s.speeds, chart_color));
        }
        if !counters.is_empty() {
            let mut pills = row().flex_wrap().gap(px(8.)).pt(px(2.));
            for (label, n) in counters {
                pills = pills.child(
                    row()
                        .id(format!("tokens-{label}"))
                        .tooltip(tip(exact_tokens(n)))
                        .px(px(8.))
                        .py(px(3.))
                        .gap(px(5.))
                        .rounded(px(6.))
                        .bg(rgb(BG))
                        .border_1()
                        .border_color(rgb(BORDER_SUBTLE))
                        .child(txt(label, 11., MUTED))
                        .child(mono(tokens(n), 11.5, TEXT_SOFT).font_weight(FontWeight::SEMIBOLD)),
                );
            }
            card = card.child(pills);
        }
        if online {
            for ((run, call), v) in s.call_rates(at) {
                card = card.child(pair(
                    format!("{} {call}", t("호출", "Call")),
                    format!("{v:.1} tok/s · {run}"),
                ));
            }
        }
        for r in s.runs.values() {
            for (call, rate) in &r.rates {
                if let Some(v) = rate.engine {
                    card = card.child(pair(
                        t("엔진 평균", "Engine avg"),
                        format!("{v:.1} tok/s · {call}"),
                    ));
                }
                if let Some(v) = rate.completed {
                    card = card.child(pair(
                        t("응답 평균", "Response avg"),
                        format!("{v:.1} tok/s · {call}"),
                    ));
                }
            }
        }
        for q in quotas {
            card = card.child(q);
        }
        Some(card)
    }

    pub(super) fn detail_workspace(&self, s: &Session, compact: bool, c: &Context<Self>) -> Div {
        let phase = s.phase();
        let offline = self.status.is_some();
        let lost = self.observation_lost(s);
        let acked_issue = !self.collector_lost(s) && s.issue_acknowledged();
        let paused = self.data.is_paused(&s.source);
        let cause = self.issue_cause(s);
        let unread = unread_count(s);
        let status_label = if lost {
            self.observation_issue(s)
        } else if acked_issue {
            monitor::acknowledged_issue_label(s)
        } else if let Some(reason) = monitor::waiting_reason(s) {
            reason
        } else if unread > 0 && monitor::category(s) == 2 {
            t("미확인 결과", "Unread Result")
        } else if phase == Phase::Discovered {
            t("작업 상태 미확인", "Status unverified")
        } else {
            phase.label()
        };
        let status_color = if lost {
            if !offline && paused { AMBER } else { RED }
        } else if acked_issue {
            SUB
        } else if unread > 0 && monitor::category(s) == 2 {
            BLUE
        } else {
            tone(phase)
        };
        let source_text = branch_label(s).map_or_else(
            || display_service_name(source_label(s)).into_owned(),
            |b| format!("{} · {b}", display_service_name(source_label(s))),
        );
        let latest_ev = s
            .activity_marks()
            .next_back()
            .map(|(_, m)| display_evidence(m.evidence.trim()).into_owned())
            .filter(|e| !e.is_empty());
        let observed_meta = if s.last > 0 {
            let mut text = format!("{} {}", t("관측", "Observed"), clock(s.last));
            if let Some(ev) = latest_ev {
                text.push_str(&format!(" · {ev}"));
            }
            Some(text)
        } else {
            None
        };

        let mut body = col()
            .w_full()
            .px(px(if compact { 14. } else { 24. }))
            .py(px(if compact { 12. } else { 18. }))
            .gap(px(if compact { 12. } else { 16. }));

        // Header Row 1: Source badge + Semantic status pill + Observed provenance + Close
        body = body.child(
            row()
                .flex_wrap()
                .justify_between()
                .gap(px(8.))
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(8.))
                        .children(provider_icon::detail_header_chips(s, source_text, 13.5))
                        .child(status_pill(status_label, status_color, true)),
                )
                .child(
                    row()
                        .gap(px(10.))
                        .when_some(observed_meta.filter(|_| !compact), |r, m| {
                            r.child(mono(m, 11.5, MUTED).max_w(px(280.)).truncate())
                        })
                        .child(button(
                            "dismiss",
                            t("닫기", "Close"),
                            false,
                            c,
                            |b, w, c| b.close_detail(w, c),
                        )),
                ),
        );

        // Header Row 2 & 3: Title (or inline rename) + Actions + Origin Pill
        if self.editing {
            body = body.child(
                col()
                    .gap(px(8.))
                    .child(Input::new(&self.rename).aria_label(t("세션 이름", "Session name")))
                    .child(
                        row()
                            .gap(px(8.))
                            .child(primary_cta(
                                "save",
                                t("이름 저장", "Save name"),
                                Some("check"),
                                c,
                                |b, w, c| b.save_title(w, c),
                            ))
                            .child(button(
                                "cancel-rename",
                                t("취소", "Cancel"),
                                false,
                                c,
                                |b, _, _| b.editing = false,
                            )),
                    ),
            );
        } else {
            let name = s.name().to_string();
            let has_return = self.return_button(s, "inspector-return", true, c);
            let mut actions = row()
                .flex_wrap()
                .gap(px(8.))
                .children(has_return)
                .child(button(
                    "rename",
                    t("이름 편집", "Edit name"),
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
                    t("실행 흐름 열기", "Execution flow"),
                    s.results.is_empty() && self.origin_badge(s).is_none(),
                    c,
                    |b, _, _| b.flow(),
                ))
                .children(self.parent_link(s, c));
            if !compact && let Some((icon, ic_color, origin_text)) = self.origin_badge(s) {
                actions =
                    actions
                        .child(div().flex_1())
                        .child(origin_pill(icon, ic_color, origin_text));
            }
            body = body
                .child(
                    txt(session_label(s), if compact { 20. } else { 24. }, TEXT)
                        .font_weight(FontWeight::SEMIBOLD)
                        .whitespace_normal(),
                )
                .child(actions);
        }

        if !self.notice.is_empty() {
            body = body.child(
                row()
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(9.))
                    .bg(tint(AMBER, 0.12))
                    .border_1()
                    .border_color(tint(AMBER, 0.35))
                    .child(txt(self.notice.clone(), 12., AMBER_SOFT).whitespace_normal()),
            );
        }
        if let Some(fb) = self.browser_fallback(s, c) {
            body = body.child(row().child(fb));
        }

        // Contextual diagnostic / result review card when attention, recovery,
        // results, inactive history, or unverified status exist.
        let needs_status_card = lost
            || acked_issue
            || cause.is_some()
            || !s.results.is_empty()
            || !s.connected()
            || phase == Phase::Discovered
            || monitor::waiting_reason(s).is_some()
            || (s.source == "Claude Code"
                && !s.id.is_empty()
                && s.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
        if needs_status_card {
            body = body.child(self.session_status(s, c));
        }

        // Card 1: Embedded Observed Execution Flow DAG (when runs exist)
        let featured_run = s
            .runs
            .iter()
            .filter(|(_, r)| !r.spans.is_empty())
            .max_by_key(|(_, r)| r.at)
            .or_else(|| s.runs.iter().max_by_key(|(_, r)| r.at));
        if let Some((run_id, run)) = featured_run {
            let subtitle = if !run.spans.is_empty() {
                format!(
                    "{} · {}",
                    run.request,
                    t("인과 부모 간선", "causal parent edges")
                )
            } else {
                format!("{} {}", t("요청", "Request"), run.request)
            };
            body = body.child(
                col()
                    .w_full()
                    .p(px(16.))
                    .gap(px(8.))
                    .rounded(px(14.))
                    .bg(rgb(SURFACE))
                    .border_1()
                    .border_color(rgb(BORDER_CARD))
                    .child(
                        row()
                            .flex_wrap()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                row()
                                    .gap(px(8.))
                                    .child(glyph("git-branch", ACCENT, 15.))
                                    .child(
                                        txt(
                                            t("관측된 실행 흐름", "Observed Execution Flow"),
                                            14.,
                                            TEXT,
                                        )
                                        .font_weight(FontWeight::SEMIBOLD),
                                    ),
                            )
                            .child(mono(subtitle, 11.5, MUTED)),
                    )
                    .child(self.graph(s, run_id, run, true, c)),
            );
        }

        // Card 2 & Card 3: Live Telemetry + Observed Evidence & Prompt
        let telemetry_card = self.live_telemetry_card(s);
        let has_telemetry = telemetry_card.is_some();
        let prompt_box = if self.show_prompts {
            if s.browser_site() == Some("ChatGPT") {
                Some(self.chrome_prompt_section(s, c))
            } else {
                self.session_prompt(s)
                    .map(|preview| self.prompt_preview_section(s, preview))
            }
        } else {
            None
        };
        let (trail, shown, _) = event_trail(s, EVENT_PREVIEW_SIZE, 2);
        let evidence_card = (shown > 0 || prompt_box.is_some()).then(|| {
            let count = s.activity_marks().count();
            col()
                .flex_1()
                .min_w_0()
                .p(px(16.))
                .gap(px(10.))
                .rounded(px(14.))
                .bg(rgb(SURFACE))
                .border_1()
                .border_color(rgb(BORDER_CARD))
                .child(
                    row()
                        .justify_between()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(
                            txt(t("최근 단계", "Observed Evidence"), 14., TEXT)
                                .font_weight(FontWeight::SEMIBOLD),
                        )
                        .when(count > 0, |r| {
                            r.child(self.events_button(count, c).h(px(26.)).px(px(9.)))
                        }),
                )
                .when(shown > 0, |card| card.child(trail))
                .children(prompt_box)
        });

        match (telemetry_card, evidence_card) {
            (Some(t_card), Some(e_card)) => {
                if compact {
                    body = body.child(t_card).child(e_card);
                } else {
                    body = body.child(
                        row()
                            .w_full()
                            .items_stretch()
                            .gap(px(14.))
                            .child(t_card)
                            .child(e_card),
                    );
                }
            }
            (Some(t_card), None) => body = body.child(t_card),
            (None, Some(e_card)) => body = body.child(e_card),
            (None, None) => {}
        }

        // Card 4: Parent / Sub-sessions / Local session tracking (ALWAYS after Session performance!)
        let mut children_iter = self
            .data
            .sessions
            .iter()
            .filter(|child| child.source == s.source && child.parent_id() == Some(&s.id));
        let first_child = children_iter.next();
        if s.local.is_some() || s.parent_id().is_some() || first_child.is_some() {
            let mut local_card = col()
                .w_full()
                .p(px(16.))
                .gap(px(6.))
                .rounded(px(14.))
                .bg(rgb(SURFACE))
                .border_1()
                .border_color(rgb(BORDER_CARD));
            if let Some(id) = s.parent_id() {
                let parent = parent_session(&self.data, s);
                local_card = local_card
                    .child(section(t("상위 세션", "Parent session")).mt_0())
                    .child(
                        txt(
                            parent.map_or_else(|| id.to_owned(), session_label),
                            13.,
                            TEXT,
                        )
                        .whitespace_normal(),
                    );
                if self.parent_link(s, c).is_none() {
                    local_card = local_card.child(txt(
                        t(
                            "AITM에서 이 세션을 아직 관측하지 않았습니다.",
                            "AITM has not observed this parent session yet.",
                        ),
                        12.,
                        MUTED,
                    ));
                }
            }
            if let Some(first) = first_child {
                local_card = local_card.child(section(t("하위 세션", "Sub-sessions")));
                for child in std::iter::once(first).chain(children_iter) {
                    let key = (child.source.clone(), child.id.clone());
                    let name = child.name().to_owned();
                    local_card = local_card.child(
                        control(
                            format!("child-{}", child.id),
                            name.clone(),
                            false,
                            c,
                            move |b, _, _| b.select(key.clone()),
                        )
                        .w_full()
                        .min_w_0()
                        .px(px(10.))
                        .child(glyph("git-branch", ACCENT, 13.))
                        .child(provider_icon::icon_svg(
                            provider_icon::for_session(child),
                            12.,
                        ))
                        .child(txt(name, 12., TEXT).flex_1().truncate())
                        .child(txt(
                            child.phase().label(),
                            11.5,
                            tone(child.phase()),
                        )),
                    );
                }
            }
            if s.local.is_some() {
                local_card = local_card.child(self.details(s, c));
            }
            body = body.child(local_card);
        }

        if !has_telemetry {
            body = body.child(txt(
                t("토큰·속도 정보 미제공", "Token & rate data unavailable"),
                11.5,
                DIM,
            ));
        }

        col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(rgb(BG))
            .child(scroll("inspector-body", body).track_scroll(&self.inspector_scroll))
    }

    pub(super) fn inspector(&self, s: &Session, c: &Context<Self>) -> Div {
        self.detail_workspace(s, true, c)
    }
    fn events_button(&self, count: usize, c: &Context<Self>) -> Control {
        button(
            "events-open",
            if locale().is_en() {
                format!("All events ({count})")
            } else {
                format!("전체 이벤트 보기 ({count}개)")
            },
            false,
            c,
            |b, _, _| {
                if b.page != Page::Flow {
                    b.flow();
                }
                b.open_flow_tab(3);
            },
        )
    }

    fn events(&self, s: &Session, c: &Context<Self>) -> Div {
        let (trail, shown, more) = event_trail(s, self.event_limit, self.event_limit);
        col()
            .max_w(px(740.))
            .child(section(t("전체 이벤트", "All events")))
            .when(shown == 0, |p| {
                p.child(
                    txt(
                        t("아직 관측된 이벤트가 없습니다.", "No events observed yet."),
                        13.,
                        SUB,
                    )
                    .py(px(12.)),
                )
            })
            .child(trail)
            .when(more, |p| {
                p.child(row().mt(px(8.)).child(button(
                    "events-more",
                    t("이전 이벤트 더 보기", "Load older events"),
                    false,
                    c,
                    |b, _, _| b.event_limit += EVENT_PAGE_SIZE,
                )))
            })
    }
    fn rate(&self, s: &Session) -> Div {
        let n = now();
        let online = self.status.is_none();
        let (desc, color) = if online && let Some((v, est)) = s.tps(n) {
            (
                format!(
                    "{}{} tok/s · {}",
                    if est { "≈" } else { "" },
                    format_args!("{v:.1}"),
                    t("최근 5초 수신", "last 5s receive")
                ),
                GREEN,
            )
        } else if online && let Some((v, ms)) = monitor::local_rate(s, n) {
            (
                if locale().is_en() {
                    format!("≈{v:.1} tok/s · output rate over {}", elapsed(ms))
                } else {
                    format!("≈{v:.1} tok/s · 최근 {} 출력 증가율", elapsed(ms))
                },
                GREEN,
            )
        } else if let Some((t_val, _)) = s.speeds.last() {
            (
                format!(
                    "{} {}",
                    t("현재 미측정 · 마지막 기록", "Idle · last recorded"),
                    clock(*t_val)
                ),
                MUTED,
            )
        } else {
            (
                t(
                    "세션 속도 · 현재 측정값 없음",
                    "Session rate · no current reading",
                )
                .into(),
                MUTED,
            )
        };
        let mut p = col().gap(px(4.)).child(txt(desc, 12., color));
        if !s.speeds.is_empty() {
            p = p.child(performance::rate_chart(&s.speeds, color));
        }
        if online {
            for ((run, call), v) in s.call_rates(n) {
                p = p.child(pair(
                    format!("{} {call}", t("호출", "Call")),
                    format!("{v:.1} tok/s · {run}"),
                ));
            }
        }
        for r in s.runs.values() {
            for (call, rate) in &r.rates {
                if let Some(v) = rate.engine {
                    p = p.child(pair(
                        t("엔진 평균", "Engine avg"),
                        format!("{v:.1} tok/s · {call}"),
                    ));
                }
                if let Some(v) = rate.completed {
                    p = p.child(pair(
                        t("응답 평균", "Response avg"),
                        format!("{v:.1} tok/s · {call}"),
                    ));
                }
            }
        }
        p
    }
    pub(super) fn flow_page(&self, c: &Context<Self>) -> Div {
        let Some(s) = self.chosen() else {
            return panel().flex_1().child(button(
                "back-empty",
                t("돌아가기", "Back"),
                false,
                c,
                |b, w, c| b.leave(w, c),
            ));
        };
        let online = self.status.is_none();
        let connected = online && s.connected();
        let lost = self.observation_lost(s);
        let acked_issue = !self.collector_lost(s) && s.issue_acknowledged();
        let phase_color = if connected { tone(s.phase()) } else { MUTED };
        let speed = if online {
            monitor::speed(s)
        } else {
            s.speeds
                .last()
                .map_or("—".into(), |(_, rate)| format!("{rate:.1}"))
        };
        let mut p = panel().flex_1().child(
            row()
                .h(px(48.))
                .px(px(20.))
                .gap(px(10.))
                .bg(rgb(SURFACE_DIM))
                .border_b_1()
                .border_color(rgb(BORDER_SUBTLE))
                .child(button(
                    "go-back",
                    format!("‹  {}", self.back.0.name()),
                    false,
                    c,
                    |b, w, c| {
                        (b.page, b.detail) = b.back;
                        b.pinned = None;
                        if b.page == Page::Monitor && !b.detail {
                            b.sync_selected_row(w, c);
                        }
                    },
                ))
                .children(provider_icon::detail_header_chips(
                    s,
                    display_service_name(source_label(s)).into_owned(),
                    13.5,
                ))
                .child(div().flex_1())
                .children(self.parent_link(s, c))
                .children(self.return_button(s, "flow-return", true, c)),
        );
        let mut tabs = row().px(px(20.)).pb(px(10.)).gap(px(6.));
        for (i, name) in [
            t("요약", "Summary"),
            t("실행 흐름", "Execution Flow"),
            t("성능", "Performance"),
            t("이벤트", "Events"),
        ]
        .into_iter()
        .enumerate()
        {
            let on = self.tab == i;
            tabs = tabs.child(
                button(format!("tab-{i}"), name, on, c, move |b, _, _| {
                    b.open_flow_tab(i)
                })
                .aria_selected(on)
                .bg(if on {
                    rgb(SELECTED)
                } else {
                    gpui::transparent_black().into()
                })
                .border_color(if on {
                    tint(ACCENT, 0.35)
                } else {
                    gpui::transparent_black().into()
                })
                .text_color(rgb(if on { ACCENT } else { MUTED })),
            );
        }
        p = p
            .child(
                row()
                    .px(px(20.))
                    .pt(px(14.))
                    .pb(px(8.))
                    .gap(px(10.))
                    .child(
                        txt(session_label(s), 22., TEXT)
                            .font_weight(FontWeight::SEMIBOLD)
                            .flex_shrink_1()
                            .min_w_0()
                            .truncate(),
                    )
                    .child(status_pill(s.phase().label(), phase_color, true))
                    .child(mono(
                        if lost {
                            self.observation_issue(s)
                        } else if acked_issue {
                            monitor::acknowledged_issue_label(s)
                        } else if connected {
                            t("관측 정상", "Observing")
                        } else {
                            t("마지막 관측 기록", "Last recorded")
                        },
                        12.,
                        if lost { RED } else { MUTED },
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
                            "{}  {}{}   ·   {}  {}   ·",
                            t("세션 TPS", "Session TPS"),
                            speed,
                            if speed == "—" {
                                ""
                            } else if connected {
                                " tok/s"
                            } else {
                                t(" tok/s · 이전", " tok/s · prev")
                            },
                            t("관측 경과", "Elapsed"),
                            elapsed(s.last - s.since)
                        ),
                        12.,
                        SUB,
                    ))
                    .child(txt(
                        format!("{}  {}   ·", t("컨텍스트", "Context"), monitor::context(s)),
                        12.,
                        SUB,
                    ))
                    .child(txt(monitor::observation_time(s), 12., MUTED)),
            )
            .children(self.browser_fallback(s, c));
        if !self.notice.is_empty() {
            body = body.child(txt(self.notice.clone(), 12., AMBER));
        }
        match self.tab {
            0 => {
                body = body
                    .child(self.details(s, c))
                    .children(local::usage(s))
                    .child(row().child(button(
                        "flow-performance",
                        t("세션 성능 보기", "View session performance"),
                        false,
                        c,
                        |b, _, _| b.open_flow_tab(2),
                    )));
                if let Some(r) = self.data.dedicated(s) {
                    body = body.child(pair(
                        t("로컬 자원", "Local resources"),
                        format!(
                            "CPU {} · RAM {} MiB",
                            r.cpu.map_or("—".into(), |n| format!("{n:.1}%")),
                            r.memory / 1048576
                        ),
                    ));
                }
                if !s.results.is_empty() {
                    body = body.child(self.result_review(s, c));
                }
                for (id, r) in &s.runs {
                    body = body.child(pair(
                        r.phase.label(),
                        format!(
                            "{} {} · {} {id}",
                            t("요청", "Request"),
                            r.request,
                            t("실행", "Run")
                        ),
                    ));
                }
            }
            1 => {
                let n = s.activity_marks().count();
                body = body.child(
                    row()
                        .mt(px(12.))
                        .mb(px(4.))
                        .flex_wrap()
                        .child(
                            section(t("관측된 실행 흐름", "Observed execution flow"))
                                .mt_0()
                                .mb_0()
                                .flex_1(),
                        )
                        .when(n > 0, |r| r.child(self.events_button(n, c))),
                );
                if s.runs.is_empty() {
                    body = body.child(txt(
                        t(
                            "이 소스가 보고한 세션 상태만 있습니다. 요청이나 실행 단계는 아직 관측되지 않았습니다.",
                            "Only session status was reported by this source. No requests or execution steps have been observed yet.",
                        ),
                        13.,
                        SUB,
                    ));
                }
                for (id, r) in &s.runs {
                    body = body.child(self.graph(s, id, r, false, c));
                }
            }
            2 => {
                body = body
                    .child(section(if s.local.is_some() {
                        t("세션 출력 증가율", "Session output rate")
                    } else {
                        t("세션 수신 TPS", "Session receive TPS")
                    }))
                    .child(self.rate(s))
                    .children(local::usage(s));
                if let Some(r) = self.data.dedicated(s) {
                    body = body.child(performance::resource_charts(r));
                } else {
                    body = body.child(txt(
                        t(
                            "세션 전용 프로세스 귀속 정보 없음",
                            "No dedicated process attributed to this session",
                        ),
                        12.,
                        MUTED,
                    ));
                }
            }
            _ => body = body.child(self.events(s, c)),
        }
        p.child(scroll("flow-body", body).track_scroll(&self.flow_scroll))
    }
    pub(super) fn history(&self, c: &Context<Self>) -> Div {
        let query = self.query(c);
        let matching: Vec<(&Session, String)> = self
            .data
            .sessions
            .iter()
            .filter(|s| s.matches_search(&query))
            .map(|s| (s.as_ref(), session_label(s)))
            .collect();
        let mut marks: Vec<_> = matching
            .iter()
            .enumerate()
            .flat_map(|(si, (s, _))| s.activity_marks().map(move |(index, m)| (si, index, m)))
            .filter(|(_, _, mark)| self.history_filter.is_none_or(|f| f.includes(mark.phase)))
            .collect();
        marks.sort_by_key(|(_, _, m)| std::cmp::Reverse(m.at));
        let status_col = if locale().is_en() { 114. } else { 86. };
        let source_col = if locale().is_en() { 200. } else { 188. };
        let mut body = scroll_content().gap_0();
        if marks.is_empty() {
            body = body.child(
                col()
                    .mt(px(85.))
                    .items_center()
                    .gap(px(12.))
                    .child(glyph("clock-3", MUTED, 28.))
                    .child(title(if !query.is_empty() {
                        t("검색과 일치하는 이벤트가 없습니다", "No matching events")
                    } else if self.history_filter.is_some() {
                        t(
                            "조건에 일치하는 이벤트가 없습니다",
                            "No events match this filter",
                        )
                    } else {
                        t("아직 기록된 이벤트가 없습니다", "No events recorded yet")
                    }))
                    .when(!query.is_empty() || self.history_filter.is_some(), |p| {
                        p.child(button(
                            "clear-history",
                            t("전체 기록 보기", "Show all history"),
                            false,
                            c,
                            |b, w, c| {
                                b.history_filter = None;
                                b.clear(w, c);
                            },
                        ))
                    }),
            );
        }
        if !marks.is_empty() {
            body = body.child(
                table_heading()
                    .px(px(8.))
                    .py(px(6.))
                    .child(txt(t("시각", "Time"), 12., MUTED).w(px(68.)))
                    .child(txt(t("상태", "Status"), 12., MUTED).w(px(status_col)))
                    .child(txt(t("세션", "Session"), 12., MUTED).flex_1())
                    .child(txt(t("소스", "Source"), 12., MUTED).w(px(source_col)))
                    .child(txt(t("근거 / 호출", "Evidence / Call"), 12., MUTED).flex_1()),
            );
        }
        let mut date = String::new();
        for (si, index, m) in marks {
            let (s, n) = &matching[si];
            let local_dt = chrono::DateTime::from_timestamp_millis(m.at)
                .map(|t| t.with_timezone(&chrono::Local));
            let day = local_dt
                .as_ref()
                .map_or_else(String::new, |t| t.format("%Y-%m-%d").to_string());
            let time = local_dt
                .as_ref()
                .map_or_else(String::new, |t| t.format("%H:%M:%S").to_string());
            if day != date {
                date = day;
                body = body.child(
                    row()
                        .h(px(34.))
                        .px(px(8.))
                        .border_b_1()
                        .border_color(rgb(LINE))
                        .child(glyph("calendar", MUTED, 13.))
                        .child(txt(date.clone(), 12., SUB).font_weight(FontWeight::SEMIBOLD)),
                );
            }
            let k = (s.source.clone(), s.id.clone());
            let ev_text = display_evidence(&m.evidence);
            body = body.child(
                control(
                    format!("event-{}-{}-{index}", s.source, s.id),
                    format!(
                        "{} · {} · {} · {} · {}",
                        n,
                        time,
                        m.phase.label(),
                        s.source,
                        ev_text
                    ),
                    false,
                    c,
                    move |b, w, c| {
                        b.select(k.clone());
                        if f32::from(w.viewport_size().width) < 1020. {
                            b.root.focus(w, c);
                        }
                    },
                )
                .h(px(42.))
                .rounded_none()
                .border_0()
                .border_b_1()
                .px(px(8.))
                .child(txt(time, 12., MUTED).w(px(68.)))
                .child(
                    txt(m.phase.label(), 12., tone(m.phase))
                        .w(px(status_col))
                        .truncate(),
                )
                .child(txt(n.clone(), 13., TEXT).flex_1().truncate())
                .child(provider_icon::history_source_cell(s, source_col))
                .child(
                    txt(format!("{ev_text} {}", m.call), 12., MUTED)
                        .flex_1()
                        .truncate(),
                ),
            );
        }
        panel()
            .flex_1()
            .child(
                row()
                    .px(px(20.))
                    .h(px(54.))
                    .gap(px(10.))
                    .bg(rgb(SURFACE_DIM))
                    .border_b_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .child(icon_badge("clock-3", VIOLET, 28., 15.))
                    .child(title(t("기록", "History")).flex_1())
                    .children(HistoryFilter::ALL.into_iter().map(|filter| {
                        let on = self.history_filter == Some(filter);
                        button(filter.label(), filter.label(), on, c, move |b, _, _| {
                            b.history_filter = (b.history_filter != Some(filter)).then_some(filter);
                        })
                        .aria_selected(on)
                    })),
            )
            .child(scroll("history", body))
    }
}

#[cfg(test)]
mod tests {
    use super::{Phase, clock, event_timing};

    fn mark(phase: Phase, at: i64, run: &str) -> aitm::Mark {
        aitm::Mark {
            phase,
            at,
            run: run.into(),
            call: String::new(),
            evidence: String::new(),
        }
    }

    #[test]
    fn durations_end_at_the_gap_and_restart_after_reconnection() {
        let waiting = mark(Phase::Waiting, 1_000, "run");
        let gap = mark(Phase::Gap, 26_000, "");
        let recovered = mark(Phase::Generating, 86_000, "run");
        let finished = mark(Phase::Completed, 96_000, "run");
        assert_eq!(event_timing(&waiting, Some(&gap), false), "공백 전 25초");
        assert_eq!(event_timing(&gap, Some(&recovered), false), clock(gap.at));
        assert_eq!(
            event_timing(&recovered, Some(&finished), true),
            "재연결 후 10초"
        );
    }

    #[test]
    fn unrelated_runs_and_terminal_marks_show_only_the_timestamp() {
        let working = mark(Phase::Tool, 2_000, "a");
        let another = mark(Phase::Ready, 5_000, "b");
        let backwards = mark(Phase::Tool, 1_000, "a");
        let instant = mark(Phase::Completed, 5_000, "b");
        assert_eq!(
            event_timing(&working, Some(&another), false),
            clock(working.at)
        );
        assert_eq!(
            event_timing(&working, Some(&backwards), false),
            clock(working.at)
        );
        assert_eq!(
            event_timing(&another, Some(&instant), false),
            clock(another.at)
        );
    }

    #[test]
    fn event_timing_for_english_formats_gap_and_reconnect_durations() {
        let waiting = mark(Phase::Waiting, 1_000, "run");
        let gap = mark(Phase::Gap, 26_000, "");
        let recovered = mark(Phase::Generating, 86_000, "run");
        let finished = mark(Phase::Completed, 96_000, "run");
        assert_eq!(
            super::event_timing_for(&waiting, Some(&gap), false, aitm::locale::Locale::En),
            "Before gap 25s"
        );
        assert_eq!(
            super::event_timing_for(&recovered, Some(&finished), true, aitm::locale::Locale::En),
            "After reconnect 10s"
        );
    }
}
