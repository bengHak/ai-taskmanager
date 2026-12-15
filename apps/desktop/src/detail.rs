use super::*;
use aitm::navigation::BrowserPrompt;
use aitm::setup::{ChromeHostBinaryStatus, ChromeHostStatus};

type PromptTarget = (Key, String);
mod steps;
mod telemetry;
mod timeline;
pub(super) use timeline::StepId;
use timeline::{Chart, Step};

const EVENT_PREVIEW_SIZE: usize = 6;
const CANVAS: u32 = 0x151617;
const CARD: u32 = 0x1d1e20;
const OUTLINE: u32 = 0x353638;
const GRID: u32 = 0x2b2c2e;
const CARD_PAD: f32 = 14.;
const CARD_CONTENT_INSET: f32 = (CARD_PAD + 1.) * 2.;

fn card() -> Div {
    col()
        .w_full()
        .min_w_0()
        .flex_none()
        .p(px(CARD_PAD))
        .gap(px(9.))
        .rounded(px(12.))
        .bg(rgb(CARD))
        .border_1()
        .border_color(rgb(OUTLINE))
}

fn heading(label: impl Into<SharedString>) -> Div {
    txt(label, 15., TEXT).font_weight(FontWeight::SEMIBOLD)
}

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
            Self::Waiting => tr(Msg::DetailWaitingResponse),
            Self::Results => tr(Msg::DetailResults),
            Self::Issues => tr(Msg::DetailFailedAndGaps),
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

fn observed_transition(mark: &aitm::Mark, next: &aitm::Mark) -> bool {
    timed_phase(mark.phase)
        && mark.at > 0
        && next.at > mark.at
        && ((!mark.run.is_empty() && mark.run == next.run && mark.call == next.call)
            || (next.phase == Phase::Gap && next.run.is_empty()))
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
    if let Some(next) = newer
        && observed_transition(mark, next)
        && next.at - mark.at >= 1000
    {
        let span = elapsed_for(next.at.saturating_sub(mark.at), loc);
        return if next.phase == Phase::Gap {
            format!("{} {span}", tr_for(loc, Msg::DetailBeforeGap))
        } else if recovered {
            format!("{} {span}", tr_for(loc, Msg::DetailAfterReconnect))
        } else {
            span
        };
    }
    clock(mark.at)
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
                            std::io::Error::other(tr(Msg::DetailUpdateChromeAndAitm)).into()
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
            tr(Msg::DetailRecentPromptMemory)
        } else {
            tr(Msg::DetailCurrentPromptMemory)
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
            part = part.child(txt(tr(Msg::DetailPartialPromptShown), 10.5, DIM));
        }
        part
    }

    fn chrome_prompt_section(&self, s: &Session, c: &Context<Self>) -> Div {
        let heading = if s.phase().ended() || s.phase() == Phase::Ready {
            tr(Msg::DetailRecentPromptMemory)
        } else {
            tr(Msg::DetailCurrentPromptMemory)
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
                    part = part.child(txt(tr(Msg::DetailPartialPromptShown), 10.5, DIM));
                }
            }
            Some(Err(e)) => {
                part = part
                    .child(txt(e.clone(), 12., SUB))
                    .child(row().child(button(
                        "retry-prompt",
                        tr(Msg::CommonRetry),
                        false,
                        c,
                        |b, _, _| b.chrome_prompt = None,
                    )));
            }
            None => {
                part = part.child(txt(
                    if target.is_some() {
                        tr(Msg::DetailReadingChromeTab)
                    } else {
                        tr(Msg::DetailUnableReadChromePrompt)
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
                .map_err(|e| aitm::ipc::localize_error(&e, locale()))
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
            tr(Msg::DetailOpeningChromeTab)
        } else {
            tr(Msg::DetailOpeningTerminal)
        }
        .into();
        c.spawn(async move |this, c| {
            let result = c.background_executor().spawn(async move { open() }).await;
            let _ = this.update(c, |b, c| {
                if b.selected.as_ref() == Some(&key) {
                    b.fallback = browser && result.is_err();
                    b.notice = result.err().unwrap_or_else(|| {
                        if browser {
                            tr(Msg::DetailSwitchedChromeTab)
                        } else {
                            tr(Msg::DetailSwitchedTerminal)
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
            let label = tr(Msg::DetailOpenChromeTabArrow);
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
            let label = tr(Msg::DetailOpenTerminalArrow);
            return Some(if primary {
                primary_cta(id, label, Some("external-link"), c, move |b, _, c| {
                    b.set_return_selection(&key);
                    b.return_to_source(
                        key.clone(),
                        false,
                        move || {
                            aitm::process::terminal::focus(process)
                                .map_err(|error| aitm::ipc::localize_error(&error, locale()))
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
                                .map_err(|error| aitm::ipc::localize_error(&error, locale()))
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
            tr(Msg::DetailOpenUrlDefault),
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
            tr(Msg::DetailOpenParentSession),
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
        let mut review = col().child(section(tr(Msg::DetailObservedResults)).mt(px(4.)).mb_0());
        for (position, (id, ack)) in results.into_iter().enumerate() {
            let color = if *ack { SUB } else { BLUE };
            let state = if *ack {
                tr(Msg::DetailAcknowledged)
            } else {
                tr(Msg::DetailUnread)
            };
            let label = if s.results.len() > 1 {
                format!("{} {} · {state}", tr(Msg::DetailResult), position + 1)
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
                tr(Msg::DetailAcknowledgeResult)
            } else {
                tr(Msg::DetailUndoAck)
            };
            let button = button(format!("ack-{id}"), action, value, c, move |b, _, c| {
                b.ack(&key, id.clone(), value, c)
            });
            review = review
                .when(position > 0, |p| p.child(line()))
                .child(card.child(row().child(if s.results.len() > 1 {
                    button.aria_label(format!(
                        "{action} · {} {}",
                        tr(Msg::DetailResult),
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
            ChromeHostStatus::Registered {
                binary_status: ChromeHostBinaryStatus::Ready,
                ..
            } => tr(Msg::DetailRegisteredOk).into(),
            ChromeHostStatus::Registered {
                binary_status: ChromeHostBinaryStatus::NotExecutable,
                ..
            } => tr(Msg::DetailExecPermMissing).into(),
            ChromeHostStatus::Registered {
                binary_status: ChromeHostBinaryStatus::Missing,
                ..
            } => tr(Msg::DetailBinaryReregisterNeeded).into(),
            ChromeHostStatus::InvalidTransport { .. } => {
                tr(Msg::DetailBridgeReregisterNeeded).into()
            }
            ChromeHostStatus::Invalid(reason) => {
                format!(
                    "{} · {}",
                    tr(Msg::DetailConfigError),
                    reason.message_for(locale())
                )
            }
            ChromeHostStatus::NotRegistered => tr(Msg::DetailNotRegistered).into(),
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
            tr(Msg::DetailStatusUnverified)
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
            Some(format!("{} {}", tr(Msg::DetailLastObserved), clock(s.last)))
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
                    tr(Msg::DetailAfterReconnect)
                } else {
                    tr(Msg::DetailElapsed)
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
            Some(fmt(Msg::DetailLastActiveAgo, &[("span", &span)]))
        } else if s.last > 0 {
            Some(format!("{} {}", tr(Msg::MonitorLastSignal), clock(s.last)))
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
            card = card.child(pair(tr(Msg::DetailLastState), phase.label()));
            if s.last > 0 && !offline {
                card = card.child(pair(tr(Msg::MonitorLastSignal), clock(s.last)));
            }
        }
        if let Some(reason) = monitor::waiting_reason(s) {
            card =
                card.child(pair(tr(Msg::DetailWaitReason), reason.to_owned()).whitespace_normal());
        } else if !has_gap_state
            && let Some(operation) = s.local.as_ref().and_then(|d| d.last_operation.as_ref())
        {
            card = card.child(
                pair(
                    tr(Msg::DetailLastAction),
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
                    tr(Msg::DetailConnection),
                    format!(
                        "{} · {}",
                        display_service_name(&s.source),
                        display_evidence(&mark.evidence)
                    ),
                )
                .whitespace_normal(),
            );
        }
        if cause == Some(monitor::IssueCause::BrowserLost) {
            card = card.child(
                pair(tr(Msg::DetailChromeBridge), self.chrome_host_summary()).whitespace_normal(),
            );
        }
        if acked_issue {
            card = card.child(txt(tr(Msg::DetailIssueAckedBanner), 11., MUTED).whitespace_normal());
        }
        if let Some(cause) = cause {
            let key = (s.source.clone(), s.id.clone());
            let mut actions = row().mt(px(5.)).flex_wrap().gap(px(6.));
            match cause {
                monitor::IssueCause::CollectorOffline => {
                    actions = actions.child(button(
                        "detail-restart-collector",
                        tr(Msg::CommonRestartCollector),
                        true,
                        c,
                        |b, _, c| b.restart_collector(c),
                    ));
                }
                monitor::IssueCause::Paused => {
                    let resume_source = s.source.clone();
                    let ack_key = key.clone();
                    actions = actions
                        .child(button(
                            "detail-resume-observe",
                            tr(Msg::CommonResume),
                            true,
                            c,
                            move |b, _, c| b.resume_observation(resume_source.clone(), c),
                        ))
                        .child(button(
                            "detail-ack-issue",
                            if acked_issue {
                                tr(Msg::DetailUndoIssueAck)
                            } else {
                                tr(Msg::CommonAckIssue)
                            },
                            false,
                            c,
                            move |b, _, c| b.ack_issue(&ack_key, !acked_issue, c),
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
                                tr(Msg::DetailReregisterBridge),
                                true,
                                c,
                                |b, _, _| b.repair_chrome_host(),
                            ));
                        } else {
                            actions = actions.child(button(
                                "detail-chrome-setup",
                                tr(Msg::DetailChromeSetup),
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
                    actions = actions
                        .child(button(
                            "detail-resync-browser",
                            if self.browser_syncing.as_ref() == Some(&key) {
                                tr(Msg::DetailRequestingSnapshot)
                            } else {
                                tr(Msg::DetailResyncSnapshot)
                            },
                            host_ready && !acked_issue,
                            c,
                            move |b, _, c| b.resync_browser(sync_key.clone(), c),
                        ))
                        .when(Self::original(s).is_some(), |r| {
                            r.child(button(
                                "detail-reopen-browser",
                                tr(Msg::DetailReopenChat),
                                false,
                                c,
                                move |b, _, c| b.reopen_browser(reopen_key.clone(), c),
                            ))
                        })
                        .child(button(
                            "detail-ack-issue",
                            if acked_issue {
                                tr(Msg::DetailUndoIssueAck)
                            } else {
                                tr(Msg::CommonAckIssue)
                            },
                            false,
                            c,
                            move |b, _, c| b.ack_issue(&ack_key, !acked_issue, c),
                        ));
                }
                monitor::IssueCause::LocalLost => {
                    let ack_key = key.clone();
                    actions = actions
                        .child(button(
                            "detail-rescan-local",
                            if self.rescanning {
                                tr(Msg::DetailRescanning)
                            } else {
                                tr(Msg::DetailRescan)
                            },
                            !acked_issue,
                            c,
                            |b, _, c| b.rescan_local(c),
                        ))
                        .child(button(
                            "detail-ack-issue",
                            if acked_issue {
                                tr(Msg::DetailUndoIssueAck)
                            } else {
                                tr(Msg::CommonAckIssue)
                            },
                            false,
                            c,
                            move |b, _, c| b.ack_issue(&ack_key, !acked_issue, c),
                        ));
                }
                monitor::IssueCause::Failed => {
                    if !offline {
                        let ack_key = key.clone();
                        actions = actions.child(button(
                            "detail-ack-issue",
                            if acked_issue {
                                tr(Msg::DetailUndoIssueAck)
                            } else {
                                tr(Msg::CommonAckIssue)
                            },
                            !acked_issue,
                            c,
                            move |b, _, c| b.ack_issue(&ack_key, !acked_issue, c),
                        ));
                        if s.browser_site().is_none() {
                            actions = actions.child(button(
                                "detail-rescan-local",
                                if self.rescanning {
                                    tr(Msg::DetailRescanning)
                                } else {
                                    tr(Msg::DetailRescan)
                                },
                                false,
                                c,
                                |b, _, c| b.rescan_local(c),
                            ));
                        }
                    }
                }
            }
            actions = actions.child(button(
                "review-source",
                tr(Msg::DetailCheckConnection),
                false,
                c,
                move |b, _, c| b.open_doctor(key.0.clone(), Some(key.1.clone()), c),
            ));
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
                tr(Msg::DetailCopyResumeCmd),
                false,
                c,
                move |b, _, c| {
                    c.write_to_clipboard(ClipboardItem::new_string(cmd.clone()));
                    b.notice = tr(Msg::DetailCopiedResumeCmd).into();
                },
            )));
        }
        card
    }

    pub(super) fn inspector(
        &mut self,
        s: &Session,
        width: f32,
        compact_window: bool,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> Div {
        let wide = width >= 920.;
        let pad = if wide { 26. } else { 12. };
        let width = width.min(1320.);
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
            tr(Msg::CommonUnreadResult)
        } else if phase == Phase::Discovered {
            tr(Msg::DetailStatusUnverified)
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
            (s.last > 0).then(|| format!("{} {}", tr(Msg::MonitorObserved), clock(s.last)));

        let mut chrome = row().gap(px(6.));
        if !compact_window {
            let (label, icon) = if self.detail_expanded {
                (tr(Msg::DetailCollapseDetail), "minimize-2")
            } else {
                (tr(Msg::DetailExpandDetail), "maximize-2")
            };
            chrome = chrome.child(
                control("detail-size", label, false, c, |b, w, c| {
                    b.detail_expanded = !b.detail_expanded;
                    if b.detail_expanded {
                        b.root.focus(w, c);
                    } else {
                        b.sync_selected_row(w, c);
                    }
                })
                .px(px(8.))
                .gap(px(5.))
                .child(glyph(icon, SUB, 13.))
                .child(label),
            );
        }
        chrome = chrome.child(
            control("dismiss", tr(Msg::CommonClose), false, c, |b, w, c| {
                b.close_detail(w, c)
            })
            .size(px(26.))
            .justify_center()
            .child(glyph("x", SUB, 14.))
            .tooltip(tip(tr(Msg::CommonClose))),
        );
        let mut body = col()
            .w_full()
            .max_w(px(width))
            .mx_auto()
            .px(px(pad))
            .py(px(if wide { 20. } else { 10. }))
            .gap(px(if wide { 14. } else { 9. }));
        let mut chrome = Some(chrome);
        let mut header = col().gap(px(7.)).when(!wide, |header| {
            header.child(
                row()
                    .justify_between()
                    .child(
                        row()
                            .gap(px(5.))
                            .child(glyph("panel-right", MUTED, 12.))
                            .child(txt(tr(Msg::DetailSessionDetail), 11., MUTED)),
                    )
                    .children(chrome.take()),
            )
        });
        if self.editing {
            header = header.children(chrome.take()).child(
                col()
                    .gap(px(6.))
                    .child(Input::new(&self.rename).aria_label(tr(Msg::MainPlaceholderSessionName)))
                    .child(
                        row()
                            .gap(px(6.))
                            .child(primary_cta(
                                "save",
                                tr(Msg::DetailSaveName),
                                Some("check"),
                                c,
                                |b, w, c| b.save_title(w, c),
                            ))
                            .child(button(
                                "cancel-rename",
                                tr(Msg::CommonCancel),
                                false,
                                c,
                                |b, _, _| b.editing = false,
                            )),
                    ),
            );
        } else {
            let name = s.name().to_string();
            let return_cta = self.return_button(s, "inspector-return", true, c);
            let source_tip = source_text.clone();
            let chips = row()
                .flex_wrap()
                .gap(px(8.))
                .children(
                    provider_icon::detail_header_chips(s, source_text, 12.)
                        .into_iter()
                        .enumerate()
                        .map(|(index, chip)| {
                            let caption = if index == 0 {
                                source_tip.clone()
                            } else {
                                provider_icon::session_model(s).unwrap_or("").to_owned()
                            };
                            chip.id(("detail-provider", index)).tooltip(tip(caption))
                        }),
                )
                .when_some(observed_clock, |r, ts| {
                    r.child(
                        row()
                            .gap(px(4.))
                            .child(glyph("clock-3", MUTED, 12.))
                            .child(mono(ts, 11., SUB)),
                    )
                })
                .when_some(self.origin_badge(s), |r, (icon, color, text)| {
                    r.child(origin_pill(icon, color, text))
                });
            let doctor_key = (s.source.clone(), s.id.clone());
            let actions = row()
                .flex_wrap()
                .gap(px(5.))
                .children(return_cta)
                .child(
                    button(
                        "rename",
                        tr(Msg::DetailEditName),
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
                .child(
                    button(
                        "detail-doctor",
                        tr(Msg::DetailDoctorButton),
                        false,
                        c,
                        move |b, _, c| {
                            b.open_doctor(doctor_key.0.clone(), Some(doctor_key.1.clone()), c);
                        },
                    )
                    .h(px(density::CONTROL_H))
                    .tooltip(tip(tr(Msg::DetailDoctorTooltip))),
                )
                .children(self.parent_link(s, c))
                .children(chrome.take());
            let mut actions = Some(actions);
            header = header.child(
                col()
                    .gap(px(5.))
                    .child(
                        row()
                            .items_start()
                            .child(
                                row()
                                    .flex_wrap()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(8.))
                                    .child(
                                        txt(session_label(s), if wide { 25. } else { 18. }, TEXT)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .max_w_full()
                                            .min_w_0()
                                            .truncate()
                                            .id("detail-title")
                                            .tooltip(tip(session_label(s))),
                                    )
                                    .child(status_pill(status_label, status_color, true)),
                            )
                            .when(wide, |r| r.children(actions.take())),
                    )
                    .child(chips)
                    .children(actions),
            );
        }
        let header = header
            .w_full()
            .max_w(px(width))
            .mx_auto()
            .flex_none()
            .px(px(pad))
            .pt(px(if wide { 22. } else { 10. }))
            .pb(px(6.));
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
        let steps = timeline::steps(s);
        let chart = Chart::new(
            &steps,
            self.inspected_step.as_ref(),
            width - pad * 2. - CARD_CONTENT_INSET,
        );
        body = body.child(chart.render(self, w, c));
        let prompt = if self.show_prompts && self.status.is_none() && s.connected() && !paused {
            if s.browser_site() == Some("ChatGPT") {
                Some(self.chrome_prompt_section(s, c))
            } else {
                self.session_prompt(s)
                    .map(|p| self.prompt_preview_section(s, p))
            }
        } else {
            None
        };
        let mut left = col()
            .min_w_0()
            .gap(px(10.))
            .child(self.steps_card(s, &steps, prompt, c))
            .child(self.session_tool_calls_section(s, c));
        if needs_status_card {
            left = left.child(self.session_status(s, c));
        }
        let right = col()
            .min_w_0()
            .gap(px(10.))
            .child(self.performance_card(s))
            .child(telemetry::context_card(s));
        body = if wide {
            body.child(
                row()
                    .w_full()
                    .items_start()
                    .gap(px(14.))
                    .child(left.flex_1())
                    .child(right.flex_1()),
            )
        } else {
            body.child(left).child(right)
        };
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
                    .child(section(tr(Msg::DetailParentSession)).mt_0())
                    .child(
                        txt(
                            parent.map_or_else(|| id.to_owned(), session_label),
                            12.5,
                            TEXT,
                        )
                        .whitespace_normal(),
                    );
                if self.parent_link(s, c).is_none() {
                    local_card =
                        local_card.child(txt(tr(Msg::DetailParentNotObserved), 11.5, MUTED));
                }
            }
            if let Some(first) = first_child {
                local_card = local_card.child(section(tr(Msg::DetailSubsessions)));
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

        col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(rgb(CANVAS))
            .child(header)
            .child(scroll("inspector-body", body).track_scroll(&self.inspector_scroll))
    }
    fn events_button(&self, count: usize, c: &Context<Self>) -> Control {
        let label = if self.show_all_events {
            tr(Msg::DetailShowRecent).to_owned()
        } else {
            let count_s = count.to_string();
            fmt(Msg::DetailAllEventsCount, &[("count", &count_s)])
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
        let status_col = if locale().is_cjk() { 84. } else { 124. };
        let source_col = if locale().is_cjk() { 172. } else { 184. };
        let heading = (!marks.is_empty()).then(|| {
            table_heading()
                .px(px(pad_x))
                .gap(px(8.))
                .child(
                    txt(tr(Msg::CommonTime), 11., MUTED)
                        .font_weight(FontWeight::SEMIBOLD)
                        .w(px(64.)),
                )
                .child(
                    txt(tr(Msg::CommonStatus), 11., MUTED)
                        .font_weight(FontWeight::SEMIBOLD)
                        .w(px(status_col)),
                )
                .child(
                    txt(tr(Msg::CommonSession), 11., MUTED)
                        .font_weight(FontWeight::SEMIBOLD)
                        .flex_1(),
                )
                .child(
                    txt(tr(Msg::CommonSource), 11., MUTED)
                        .font_weight(FontWeight::SEMIBOLD)
                        .w(px(source_col)),
                )
                .child(
                    txt(tr(Msg::DetailEvidenceCall), 11., MUTED)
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
                        tr(Msg::DetailNoMatchingEvents)
                    } else if self.history_filter.is_some() {
                        tr(Msg::DetailNoEventsMatchFilter)
                    } else {
                        tr(Msg::DetailNoEventsRecorded)
                    }))
                    .when(!query.is_empty() || self.history_filter.is_some(), |p| {
                        p.child(button(
                            "clear-history",
                            tr(Msg::DetailShowAllHistory),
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
            let observed_at = m.at;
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
                        display_service_name(&s.source),
                        ev_text
                    ),
                    false,
                    c,
                    move |b, w, c| {
                        b.select(k.clone());
                        b.inspected_step = Some(StepId::Mark(index, observed_at));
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
                        .overflow_hidden()
                        .gap(px(5.))
                        .min_w_0()
                        .child(dot(tone(m.phase)))
                        .child(
                            txt(m.phase.label(), 11.5, tone(m.phase))
                                .min_w_0()
                                .truncate(),
                        ),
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
                    .child(title(tr(Msg::DetailHistory)).flex_1())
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
        aitm::locale::with_thread_locale(aitm::locale::Locale::Ko, || {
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
        });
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
