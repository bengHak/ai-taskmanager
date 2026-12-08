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
        let stem = || div().absolute().left(px(4.5)).w(px(1.)).bg(rgb(LINE));
        let marker = div()
            .relative()
            .w(px(10.))
            .flex_none()
            .when(!gap && newer.is_some_and(|m| m.phase != Phase::Gap), |p| {
                p.child(stem().top_0().h(px(10.)))
            })
            .when(connect_next, |p| p.child(stem().top(px(10.)).bottom_0()))
            .child(dot(tone(mark.phase)).absolute().left(px(2.)).top(px(7.)));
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
        let item = row().items_stretch().gap(px(7.)).child(marker).child(
            col()
                .flex_1()
                .gap(px(1.))
                .py(px(3.))
                .child(
                    row()
                        .items_start()
                        .gap(px(6.))
                        .child(
                            txt(
                                label,
                                11.5,
                                if gap { RED_SOFT } else { soft_tone(mark.phase) },
                            )
                            .font_weight(FontWeight::MEDIUM)
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal(),
                        )
                        .child(mono(timing, 10.5, MUTED)),
                )
                .when(show_evidence, |p| {
                    p.child(txt(evidence.clone(), 10.5, DIM).whitespace_normal())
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
            .gap(px(3.))
            .px(px(9.))
            .py(px(7.))
            .rounded(px(7.))
            .bg(rgb(BG))
            .border_1()
            .border_color(rgb(LINE))
            .child(txt(heading, 10., MUTED).font_weight(FontWeight::SEMIBOLD))
            .child(
                txt(preview.text.clone(), 11.5, TEXT_SOFT)
                    .w_full()
                    .whitespace_normal(),
            );
        if preview.truncated {
            part = part.child(txt(
                t("프롬프트 일부 표시", "Partial prompt shown"),
                10.5,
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
            .gap(px(3.))
            .px(px(9.))
            .py(px(7.))
            .rounded(px(7.))
            .bg(rgb(BG))
            .border_1()
            .border_color(rgb(LINE))
            .child(txt(heading, 10., MUTED).font_weight(FontWeight::SEMIBOLD));
        let target = self.prompt_target();
        let cache = self
            .chrome_prompt
            .as_ref()
            .filter(|p| Some(&p.target) == target.as_ref());
        match cache.and_then(|p| p.result.as_ref()) {
            Some(Ok(p)) => {
                part = part.child(
                    txt(p.text.clone(), 11.5, TEXT_SOFT)
                        .w_full()
                        .whitespace_normal(),
                );
                if p.truncated {
                    part = part.child(txt(
                        t("프롬프트 일부 표시", "Partial prompt shown"),
                        10.5,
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
                if b.page == Page::Monitor {
                    b.ensure_session_group_visible(&key);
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
            let mut card = col().gap(px(4.)).py(px(5.)).child(
                row()
                    .gap(px(5.))
                    .child(dot(color))
                    .child(txt(label, 11.5, color)),
            );
            if let Some(result) = s.result_observations.get(id) {
                card = card.child(
                    txt(
                        format!(
                            "{} · {}",
                            clock(result.at),
                            display_evidence(&result.evidence)
                        ),
                        11.5,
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
            .gap(px(3.))
            .p(px(density::CARD_PAD))
            .rounded(px(density::CARD_RADIUS))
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
                            .gap(px(5.))
                            .child(dot(color))
                            .child(txt(status, 12., color).font_weight(FontWeight::SEMIBOLD)),
                    )
                    .when_some(timing, |r, timing| r.child(mono(timing, 10.5, MUTED))),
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

        let mut kpis = row().flex_wrap().items_baseline().gap(px(12.));
        if let Some((v, est, _)) = &live_tps {
            kpis = kpis.child(
                row()
                    .items_baseline()
                    .gap(px(4.))
                    .child(
                        mono(
                            format!("{}{v:.1}", if *est { "≈" } else { "" }),
                            18.,
                            ACCENT,
                        )
                        .font_weight(FontWeight::BOLD),
                    )
                    .child(txt("tok/s", 11., PROMPT).font_weight(FontWeight::MEDIUM)),
            );
        } else if let Some((_, last_v)) = s.speeds.last() {
            kpis = kpis.child(
                row()
                    .items_baseline()
                    .gap(px(4.))
                    .child(mono(format!("{last_v:.1}"), 18., SUB).font_weight(FontWeight::BOLD))
                    .child(txt("tok/s", 11., MUTED)),
            );
        }
        if let Some(p) = pct {
            kpis = kpis.child(
                row()
                    .items_baseline()
                    .gap(px(4.))
                    .child(
                        mono(format!("{p:.0}%"), 18., if warning { AMBER } else { TEXT })
                            .font_weight(FontWeight::BOLD),
                    )
                    .child(
                        txt(t("컨텍스트", "context"), 11., PROMPT).font_weight(FontWeight::MEDIUM),
                    ),
            );
        } else if let Some(used) = ctx_used {
            kpis = kpis.child(
                row()
                    .items_baseline()
                    .gap(px(4.))
                    .child(mono(tokens(used), 17., TEXT).font_weight(FontWeight::BOLD))
                    .child(txt(t("컨텍스트 tok", "context tok"), 11., PROMPT)),
            );
        }

        let mut card = col()
            .w_full()
            .min_w_0()
            .p(px(density::CARD_PAD))
            .gap(px(6.))
            .rounded(px(density::CARD_RADIUS))
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(BORDER_CARD))
            .child(
                row()
                    .justify_between()
                    .gap(px(6.))
                    .child(
                        txt(t("세션 성능", "Session performance"), 12., TEXT)
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(mono(window_caption, 10.5, MUTED)),
            );
        if live_tps.is_some() || !s.speeds.is_empty() || ctx_used.is_some() {
            card = card.child(kpis);
        }
        if let Some(p) = pct {
            card = card.child(
                div()
                    .w_full()
                    .h(px(5.))
                    .rounded(px(2.5))
                    .bg(rgb(TRACK))
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .rounded(px(2.5))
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
                    .gap(px(6.))
                    .when_some(left_meta, |r, v| r.child(mono(v, 10.5, MUTED)))
                    .child(div().flex_1())
                    .when_some(right_meta, |r, v| r.child(mono(v, 10.5, MUTED))),
            );
        }
        if !s.speeds.is_empty() {
            let chart_color = if live_tps.is_some() { ACCENT } else { MUTED };
            card = card.child(performance::sparkline_chart(&s.speeds, chart_color));
        }
        if !counters.is_empty() {
            let mut strip = row()
                .flex_wrap()
                .px(px(8.))
                .py(px(4.))
                .gap(px(8.))
                .rounded(px(6.))
                .bg(rgb(BG))
                .border_1()
                .border_color(rgb(BORDER_SUBTLE));
            for (idx, (label, n)) in counters.into_iter().enumerate() {
                if idx > 0 {
                    strip = strip.child(txt("·", 10.5, DIM));
                }
                strip = strip.child(
                    row()
                        .id(format!("tokens-{label}"))
                        .tooltip(tip(exact_tokens(n)))
                        .gap(px(4.))
                        .child(txt(label, 10.5, MUTED))
                        .child(mono(tokens(n), 10.5, TEXT_SOFT).font_weight(FontWeight::SEMIBOLD)),
                );
            }
            card = card.child(strip);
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

    pub(super) fn inspector(&self, s: &Session, compact: bool, c: &Context<Self>) -> Div {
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
        let observed_clock =
            (s.last > 0).then(|| format!("{} {}", t("관측", "Observed"), clock(s.last)));

        let header = row()
            .h(px(36.))
            .flex_none()
            .px(px(12.))
            .gap(px(6.))
            .bg(rgb(SURFACE_DIM))
            .border_b_1()
            .border_color(rgb(BORDER_SUBTLE))
            .child(glyph("panel-right", MUTED, 13.))
            .child(
                txt(t("세션 상세", "Session Detail"), 12., SUB).font_weight(FontWeight::SEMIBOLD),
            )
            .child(div().flex_1())
            .when_some(observed_clock, |r, ts| {
                r.child(mono(ts, 10.5, DIM).truncate())
            })
            .child(
                button("dismiss", t("닫기", "Close"), false, c, |b, w, c| {
                    b.close_detail(w, c)
                })
                .h(px(24.))
                .px(px(8.))
                .text_size(px(11.5)),
            );

        let mut body = col()
            .w_full()
            .px(px(if compact { 14. } else { 12. }))
            .py(px(10.))
            .gap(px(density::CARD_GAP));

        // Identity block: title (or inline rename), provider/model/branch chips, status pill, and actions
        if self.editing {
            body = body.child(
                col()
                    .gap(px(6.))
                    .child(Input::new(&self.rename).aria_label(t("세션 이름", "Session name")))
                    .child(
                        row()
                            .gap(px(6.))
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
            let return_cta = self.return_button(s, "inspector-return", true, c);
            let chips = row()
                .flex_wrap()
                .gap(px(4.))
                .children(provider_icon::detail_header_chips(s, source_text, 11.5))
                .child(status_pill(status_label, status_color, true))
                .when_some(self.origin_badge(s), |r, (icon, ic_color, origin_text)| {
                    r.child(origin_pill(icon, ic_color, origin_text))
                });
            let actions = row()
                .flex_wrap()
                .gap(px(5.))
                .children(return_cta)
                .child(
                    button(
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
                    )
                    .h(px(density::CONTROL_H)),
                )
                .children(self.parent_link(s, c));
            body = body.child(
                col()
                    .gap(px(5.))
                    .child(
                        txt(session_label(s), if compact { 16.5 } else { 16. }, TEXT)
                            .font_weight(FontWeight::SEMIBOLD)
                            .whitespace_normal(),
                    )
                    .child(chips)
                    .child(actions),
            );
        }

        if !self.notice.is_empty() {
            body = body.child(
                row()
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(8.))
                    .bg(tint(AMBER, 0.12))
                    .border_1()
                    .border_color(tint(AMBER, 0.35))
                    .child(txt(self.notice.clone(), 11.5, AMBER_SOFT).whitespace_normal()),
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

        // Recent Steps & Memory-Only Prompt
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
        let (limit, evidence_limit) = if self.show_all_events {
            (self.event_limit, self.event_limit)
        } else {
            (EVENT_PREVIEW_SIZE, 2)
        };
        let (trail, shown, more) = event_trail(s, limit, evidence_limit);
        if shown > 0 || prompt_box.is_some() {
            let count = s.activity_marks().count();
            body = body.child(
                col()
                    .w_full()
                    .min_w_0()
                    .p(px(density::CARD_PAD))
                    .gap(px(5.))
                    .rounded(px(density::CARD_RADIUS))
                    .bg(rgb(SURFACE))
                    .border_1()
                    .border_color(rgb(BORDER_CARD))
                    .child(
                        row()
                            .justify_between()
                            .flex_wrap()
                            .gap(px(6.))
                            .child(
                                txt(
                                    if self.show_all_events {
                                        t("전체 이벤트", "All events")
                                    } else {
                                        t("최근 단계", "Recent steps")
                                    },
                                    12.,
                                    TEXT,
                                )
                                .font_weight(FontWeight::SEMIBOLD),
                            )
                            .when(count > 0, |r| {
                                r.child(
                                    self.events_button(count, c)
                                        .h(px(22.))
                                        .px(px(7.))
                                        .text_size(px(11.)),
                                )
                            }),
                    )
                    .when(shown > 0, |card| card.child(trail))
                    .when(self.show_all_events && more, |card| {
                        card.child(row().pt(px(2.)).child(button(
                            "events-more",
                            t("이전 이벤트 더 보기", "Load older events"),
                            false,
                            c,
                            |b, _, _| b.event_limit += EVENT_PAGE_SIZE,
                        )))
                    })
                    .children(prompt_box),
            );
        }

        // Session Performance telemetry (tok/s, context %, sparkline, token counters, quotas)
        let telemetry_card = self.live_telemetry_card(s);
        let has_telemetry = telemetry_card.is_some();
        if let Some(t_card) = telemetry_card {
            body = body.child(t_card);
        }

        // Parent / Sub-sessions / Local session tracking (ALWAYS after Session performance!)
        let mut children_iter = self
            .data
            .sessions
            .iter()
            .filter(|child| child.source == s.source && child.parent_id() == Some(&s.id));
        let first_child = children_iter.next();
        if s.local.is_some() || s.parent_id().is_some() || first_child.is_some() {
            let mut local_card = col()
                .w_full()
                .p(px(density::CARD_PAD))
                .gap(px(4.))
                .rounded(px(density::CARD_RADIUS))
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
                            12.5,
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
                        11.5,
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
                            move |b, _, _| {
                                if b.page == Page::Monitor {
                                    b.ensure_session_group_visible(&key);
                                }
                                b.select(key.clone());
                            },
                        )
                        .w_full()
                        .min_w_0()
                        .px(px(8.))
                        .child(glyph("git-branch", ACCENT, 12.5))
                        .child(provider_icon::icon_svg(
                            provider_icon::for_session(child),
                            12.,
                        ))
                        .child(txt(name, 12., TEXT).flex_1().truncate())
                        .child(txt(
                            child.phase().label(),
                            11.,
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
                11.,
                DIM,
            ));
        }

        col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(rgb(BG))
            .child(header)
            .child(scroll("inspector-body", body).track_scroll(&self.inspector_scroll))
    }
    fn events_button(&self, count: usize, c: &Context<Self>) -> Control {
        let label = if self.show_all_events {
            t("최근만 보기", "Show recent").to_owned()
        } else if locale().is_en() {
            format!("All events ({count})")
        } else {
            format!("전체 이벤트 보기 ({count}개)")
        };
        button("events-open", label, self.show_all_events, c, |b, _, _| {
            b.show_all_events = !b.show_all_events;
            b.event_limit = EVENT_PAGE_SIZE;
        })
    }
    pub(super) fn history(&self, compact: bool, c: &Context<Self>) -> Div {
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
        let pad_x = if compact {
            density::PAGE_PAD_X_COMPACT
        } else {
            density::PAGE_PAD_X
        };
        let status_col = if locale().is_en() { 106. } else { 84. };
        let source_col = if locale().is_en() { 184. } else { 172. };
        let heading = (!marks.is_empty()).then(|| {
            table_heading()
                .px(px(pad_x))
                .gap(px(8.))
                .child(
                    txt(t("시각", "Time"), 11., MUTED)
                        .font_weight(FontWeight::SEMIBOLD)
                        .w(px(64.)),
                )
                .child(
                    txt(t("상태", "Status"), 11., MUTED)
                        .font_weight(FontWeight::SEMIBOLD)
                        .w(px(status_col)),
                )
                .child(
                    txt(t("세션", "Session"), 11., MUTED)
                        .font_weight(FontWeight::SEMIBOLD)
                        .flex_1(),
                )
                .child(
                    txt(t("소스", "Source"), 11., MUTED)
                        .font_weight(FontWeight::SEMIBOLD)
                        .w(px(source_col)),
                )
                .child(
                    txt(t("근거 / 호출", "Evidence / Call"), 11., MUTED)
                        .font_weight(FontWeight::SEMIBOLD)
                        .flex_1(),
                )
        });
        let mut body = col().w_full().gap_0();
        if marks.is_empty() {
            body = body.child(
                col()
                    .mt(px(72.))
                    .items_center()
                    .gap(px(10.))
                    .child(glyph("clock-3", MUTED, 26.))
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
                                b.search.update(c, |s, c| s.set_value("", w, c));
                            },
                        ))
                    }),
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
                        .h(px(density::HISTORY_DATE_H))
                        .px(px(pad_x))
                        .gap(px(6.))
                        .bg(rgb(SURFACE_DIM))
                        .border_b_1()
                        .border_color(rgb(BORDER_SUBTLE))
                        .child(glyph("calendar", MUTED, 12.))
                        .child(mono(date.clone(), 11.5, SUB).font_weight(FontWeight::SEMIBOLD)),
                );
            }
            let k = (s.source.clone(), s.id.clone());
            let ev_text = display_evidence(&m.evidence);
            let call_suffix = m.call.trim();
            let ev_display = if call_suffix.is_empty() {
                ev_text.to_string()
            } else {
                format!("{ev_text} · {call_suffix}")
            };
            body = body.child(
                raw_control(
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
                        if f32::from(w.viewport_size().width) < COMPACT_BREAKPOINT {
                            b.root.focus(w, c);
                        }
                    },
                )
                .h(px(density::HISTORY_ROW_H))
                .rounded_none()
                .border_0()
                .border_b_1()
                .border_color(rgb(BORDER_SUBTLE))
                .bg(rgb(BG))
                .hover(|r| r.bg(rgb(HOVER)))
                .px(px(pad_x))
                .gap(px(8.))
                .child(mono(time, 11.5, MUTED).w(px(64.)))
                .child(
                    row()
                        .w(px(status_col))
                        .flex_none()
                        .gap(px(5.))
                        .min_w_0()
                        .child(dot(tone(m.phase)))
                        .child(txt(m.phase.label(), 11.5, tone(m.phase)).truncate()),
                )
                .child(txt(n.clone(), 12.5, TEXT).flex_1().min_w_0().truncate())
                .child(provider_icon::history_source_cell(s, source_col))
                .child(txt(ev_display, 11.5, MUTED).flex_1().min_w_0().truncate()),
            );
        }
        panel()
            .flex_1()
            .child(
                row()
                    .px(px(pad_x))
                    .h(px(density::SUBHEADER_H))
                    .gap(px(8.))
                    .bg(rgb(SURFACE_DIM))
                    .border_b_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .child(icon_badge(
                        "clock-3",
                        VIOLET,
                        density::ICON_BADGE_ROW,
                        density::ICON_GLYPH_ROW,
                    ))
                    .child(title(t("기록", "History")).flex_1())
                    .children(HistoryFilter::ALL.into_iter().map(|filter| {
                        let on = self.history_filter == Some(filter);
                        button(filter.label(), filter.label(), on, c, move |b, _, _| {
                            b.history_filter = (b.history_filter != Some(filter)).then_some(filter);
                        })
                        .aria_selected(on)
                    })),
            )
            .children(heading)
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
