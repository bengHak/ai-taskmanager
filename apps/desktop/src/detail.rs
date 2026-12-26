use super::*;
use aitm::navigation::BrowserPrompt;

type PromptTarget = (Key, String);
mod history;
pub(super) use history::History;
mod steps;
mod telemetry;
mod timeline;
pub(super) use timeline::StepId;
use timeline::{Chart, Step};

// Only UI state is kept here. Transcript data is separately permission-gated.
pub(super) struct Reading {
    activity: bool,
    scroll: ScrollHandle,
    step: Option<StepId>,
    messages: bool,
    events: bool,
    limit: usize,
    tools: bool,
}
impl Board {
    pub(super) fn remember_detail(&mut self) {
        let Some(key) = self.tool_calls.session.key.clone() else {
            return;
        };
        if self.data.get_session(&key.0, &key.1).is_none() {
            return;
        }
        self.chat.park(key.clone());
        self.reading.insert(
            key,
            Reading {
                activity: self.chat.activity,
                scroll: std::mem::take(&mut self.inspector_scroll),
                step: self.inspected_step.take(),
                messages: self.detail_messages,
                events: self.show_all_events,
                limit: self.event_limit,
                tools: self.tool_calls.session.section_expanded,
            },
        );
    }
    pub(super) fn resume_detail(&mut self, key: &Key) {
        self.tool_calls.on_session_selected(Some(key.clone()));
        let saved = self.reading.remove(key);
        self.chat.activity = saved.as_ref().is_some_and(|v| v.activity);
        self.detail_messages = saved.as_ref().is_some_and(|v| v.messages);
        self.show_all_events = saved.as_ref().is_some_and(|v| v.events);
        self.event_limit = saved.as_ref().map_or(EVENT_PAGE_SIZE, |v| v.limit);
        self.tool_calls.session.section_expanded = saved.as_ref().is_some_and(|v| v.tools);
        self.inspected_step = saved.as_ref().and_then(|v| v.step.clone());
        self.inspector_scroll = saved.map(|v| v.scroll).unwrap_or_default();
    }
}

const EVENT_PREVIEW_SIZE: usize = 6;
const CANVAS: u32 = ELEVATED;
const CARD: u32 = SURFACE;
const OUTLINE: u32 = BORDER_CARD;
const GRID: u32 = LINE;
const CARD_PAD: f32 = 14.;
const CARD_CONTENT_INSET: f32 = (CARD_PAD + 1.) * 2.;

fn card() -> Div {
    col()
        .w_full()
        .min_w_0()
        .flex_none()
        .p(px(CARD_PAD))
        .gap(px(9.))
        .rounded(px(density::CARD_RADIUS))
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
            Self::Issues => matches!(phase, Phase::Failed | Phase::Interrupted),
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
        && next.phase != Phase::Gap
        && !mark.run.is_empty()
        && mark.run == next.run
        && mark.call == next.call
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
        return if recovered {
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
            || !self.chat.activity
            || self.status.is_some()
            || !s.has_live_observer_at(now())
            || self.data.is_paused(&s.source)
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
        self.clear_return_notice();
        let generation = self.return_generation;
        #[cfg(target_os = "macos")]
        if !browser {
            self.return_permissions(&key);
        }
        let pending = if browser {
            tr(Msg::DetailOpeningChromeTab)
        } else {
            tr(Msg::DetailOpeningTerminal)
        };
        self.return_notice = Some((key.clone(), pending.to_owned()));
        c.spawn(async move |this, c| {
            let result = c.background_executor().spawn(async move { open() }).await;
            let _ = this.update(c, |b, c| {
                if b.selected.as_ref() == Some(&key) && b.return_generation == generation {
                    if result.is_err() {
                        b.detail = true;
                        b.inspector_scroll.set_offset(Point::default());
                    }
                    b.fallback = browser && result.is_err();
                    let message = result.err().unwrap_or_else(|| {
                        if browser {
                            tr(Msg::DetailSwitchedChromeTab)
                        } else {
                            tr(Msg::DetailSwitchedTerminal)
                        }
                        .into()
                    });
                    b.return_notice = Some((key, message));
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
                    if let Some((_, message)) = &mut b.return_notice {
                        *message = e.to_string();
                    } else {
                        b.notice = e.to_string();
                    }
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
            move |b, w, c| {
                if b.page == Page::Monitor {
                    b.open_monitor_session(key.clone(), w, c);
                } else {
                    b.select(key.clone());
                }
            },
        ))
    }
    fn details(&self, s: &Session, c: &Context<Self>) -> Div {
        let mut body = local::summary(
            s,
            self.status.is_none() && !self.data.is_paused(&s.source),
            c,
        );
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
            if self.status.is_some() {
                review = review.when(position > 0, |p| p.child(line())).child(card);
                continue;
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

    fn session_status(&self, s: &Session, c: &Context<Self>) -> Div {
        let phase = s.phase();
        let offline = self.status.is_some();
        let confidence = self.confidence(s);
        let lost = confidence != monitor::Confidence::Known;
        let paused = self.data.is_paused(&s.source);
        let status = confidence.label(s);
        let color = if lost { SUB } else { tone(phase) };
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
        let timing = if lost {
            monitor::last_confirmed(s, at, locale())
        } else if let Some(mark) =
            mark.filter(|_| !lost && !offline && s.connected() && timed_phase(phase))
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
        } else if let Some(mark) = mark.filter(|_| phase.settled() && !lost && !offline) {
            Some(clock(mark.at))
        } else {
            s.confirmed_at()
                .map(|at| format!("{} {}", tr(Msg::DetailLastObserved), clock(at)))
        };
        let mut card = col()
            .gap(px(3.))
            .p(px(density::CARD_PAD))
            .rounded(px(density::CARD_RADIUS))
            .border_1()
            .border_color(if lost {
                rgb(BORDER_CARD)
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
        if !lost && let Some(reason) = monitor::waiting_reason(s) {
            card =
                card.child(pair(tr(Msg::DetailWaitReason), reason.to_owned()).whitespace_normal());
        } else if !lost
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
        if paused && !offline {
            let source = s.source.clone();
            card = card.child(button(
                "detail-resume",
                tr(Msg::CommonResume),
                false,
                c,
                move |b, _, c| b.resume_observation(source.clone(), c),
            ));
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

    fn response_instruction(s: &Session, loc: Locale) -> Option<String> {
        if s.phase() != Phase::Waiting {
            return None;
        }
        let msg = match s.current()?.waiting_reason.as_deref()?.trim() {
            "approval" => Msg::DetailApprovalAt,
            "user_input" => Msg::DetailInputAt,
            _ => return None,
        };
        Some(fmt_for(
            loc,
            msg,
            &[(
                "source",
                display_service_name_for(source_label(s), loc).as_ref(),
            )],
        ))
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
        let confidence = self.confidence(s);
        let lost = confidence != monitor::Confidence::Known;
        let paused = self.data.is_paused(&s.source);
        let status_label = if lost {
            confidence.label(s)
        } else {
            monitor::waiting_reason(s).unwrap_or_else(|| confidence.label(s))
        };
        let status_color = if lost { SUB } else { tone(phase) };
        let source_text = branch_label(s).map_or_else(
            || display_service_name(source_label(s)).into_owned(),
            |b| format!("{} · {b}", display_service_name(source_label(s))),
        );
        let observed_clock = if lost {
            monitor::last_confirmed(s, now(), locale())
        } else {
            s.confirmed_at()
                .map(|at| format!("{} {}", tr(Msg::MonitorObserved), clock(at)))
        };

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
                .tooltip(tip(label))
                .when(wide, |d| d.child(label)),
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
        let mut header = col().gap(px(4.)).when(!wide, |header| {
            header.child(
                row()
                    .justify_between()
                    .child(status_pill(status_label, status_color, true))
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
            // A live card displays the full stable ID, including in a narrow pane.
            // Avoid repeating a truncated ID in the heading above it.
            let heading = if self.live_permission_label(s).is_some() && s.name() == s.id {
                session_folder_prefix(s).unwrap_or(&s.source).to_owned()
            } else {
                session_label(s)
            };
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
                .when(!s.observers.contains_key("live-permission"), |actions| {
                    actions.child(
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
                })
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
                                        txt(heading.clone(), if wide { 25. } else { 18. }, TEXT)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .max_w_full()
                                            .min_w_0()
                                            .truncate()
                                            .id("detail-title")
                                            .role(Role::Heading)
                                            .accessibility_id("detail-title")
                                            .aria_label(heading)
                                            .tooltip(tip(session_label(s))),
                                    )
                                    .when(wide, |d| {
                                        d.child(status_pill(status_label, status_color, true))
                                    }),
                            )
                            .when(wide, |r| r.children(actions.take())),
                    )
                    .child(chips)
                    .when_some(
                        Self::response_instruction(s, locale()).filter(|_| {
                            !lost && !paused && !offline && self.live_permission_label(s).is_none()
                        }),
                        |p, line| {
                            p.child(
                                txt(line, 12.5, AMBER_SOFT)
                                    .w_full()
                                    .whitespace_normal()
                                    .font_weight(FontWeight::MEDIUM),
                            )
                        },
                    )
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
        if phase == Phase::Failed {
            let evidence = s
                .marks
                .iter()
                .rev()
                .find(|m| {
                    m.phase == Phase::Failed
                        && s.current().is_none_or(|run| {
                            s.runs.get(&m.run).is_some_and(|r| std::ptr::eq(run, r))
                        })
                })
                .map(|m| m.evidence.trim())
                .filter(|e| !e.is_empty() && *e != "구조화 이벤트");
            let reason = evidence.map_or_else(
                || tr(Msg::DetailFailureUnspecified).to_owned(),
                |e| display_evidence(e).into_owned(),
            );
            body = body.child(
                col()
                    .w_full()
                    .gap(px(4.))
                    .child(
                        txt(tr(Msg::DetailFailureReason), 11.5, SUB)
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(txt(reason, 12.5, TEXT).whitespace_normal()),
            );
        }
        #[cfg(target_os = "macos")]
        if self.inspected_step.is_none() {
            body = body.children(self.permission_detail(s, c));
        }
        let jump = self
            .return_notice
            .as_ref()
            .filter(|((source, id), _)| source == &s.source && id == &s.id)
            .map(|(_, message)| message);
        for message in jump
            .into_iter()
            .chain((!self.notice.is_empty()).then_some(&self.notice))
        {
            body = body.child(
                col()
                    .w_full()
                    .flex_none()
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(8.))
                    .bg(tint(AMBER, 0.12))
                    .border_1()
                    .border_color(tint(AMBER, 0.35))
                    .child(
                        txt(message.clone(), 12., AMBER_SOFT)
                            .w_full()
                            .min_w_0()
                            .whitespace_normal(),
                    ),
            );
        }
        if let Some(fb) = self.browser_fallback(s, c) {
            body = body.child(row().flex_wrap().flex_none().child(fb));
        }

        let header = header
            .when(
                self.visit.is_some() || self.group_filters.return_to.is_some(),
                |h| {
                    h.child(
                        txt(tr(Msg::MonitorTemporary), 11.5, ACCENT)
                            .whitespace_normal()
                            .max_w_full(),
                    )
                },
            )
            .child(self.chat_tabs(c))
            .id("session-detail")
            .role(Role::Group)
            .accessibility_id("session-detail")
            .aria_label(tr(Msg::DetailSessionDetail));
        if !self.chat.activity {
            return col()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .bg(rgb(CANVAS))
                .child(header)
                .child(
                    body.py_0()
                        .flex_none()
                        .max_h(relative(0.35))
                        .id("detail-alerts")
                        .overflow_y_scroll(),
                )
                .child(self.conversation_panel(s, w, c));
        }
        if !s.observers.contains_key("live-permission") {
            body = body.children(self.summary_detail(s, c));
        }
        let needs_status_card = paused
            || !s.results.is_empty()
            || (!s.connected() && phase.settled() && phase != Phase::Failed)
            || (!lost && monitor::waiting_reason(s).is_some())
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
        let prompt = if self.show_prompts && !lost && !offline && s.connected() && !paused {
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
                            move |b, w, c| {
                                if b.page == Page::Monitor {
                                    b.open_monitor_session(key.clone(), w, c);
                                } else {
                                    b.select(key.clone());
                                }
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
                            self.confidence(child).label(child),
                            11.,
                            if self.confidence(child) == monitor::Confidence::Known {
                                tone(child.phase())
                            } else {
                                SUB
                            },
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
    fn durations_require_verified_transitions_and_restart_after_reconnection() {
        aitm::locale::with_thread_locale(aitm::locale::Locale::Ko, || {
            let waiting = mark(Phase::Waiting, 1_000, "run");
            let gap = mark(Phase::Gap, 26_000, "");
            let recovered = mark(Phase::Generating, 86_000, "run");
            let finished = mark(Phase::Completed, 96_000, "run");
            assert_eq!(event_timing(&waiting, Some(&gap), false), clock(waiting.at));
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
    fn english_never_extends_elapsed_work_to_an_unverified_disconnect() {
        let waiting = mark(Phase::Waiting, 1_000, "run");
        let gap = mark(Phase::Gap, 26_000, "");
        let recovered = mark(Phase::Generating, 86_000, "run");
        let finished = mark(Phase::Completed, 96_000, "run");
        assert_eq!(
            super::event_timing_for(&waiting, Some(&gap), false, aitm::locale::Locale::En),
            clock(waiting.at)
        );
        assert_eq!(
            super::event_timing_for(&recovered, Some(&finished), true, aitm::locale::Locale::En),
            "After reconnect 10s"
        );
    }
}

#[cfg(test)]
mod response_tests {
    use super::*;
    #[core::prelude::v1::test]
    fn jump_feedback_is_scoped_and_late_errors_cannot_reopen_details() {
        use super::super::{feed::Feed, update};
        use gpui::{AppContext as _, TestAppContext, size};
        let mut app = TestAppContext::single();
        app.update(gpui::init);
        let window = app.open_window(size(px(820.), px(540.)), |w, c| {
            let feed = c.new(|_| Feed::new());
            let updater = c.new(|_| update::Updater::new());
            Board::new(w, c, &feed, &updater)
        });
        let key = ("ChatGPT".to_owned(), "example".to_owned());
        let start = |b: &mut Board, c: &mut Context<Board>| {
            b.set_return_selection(&key);
            b.return_to_source(
                key.clone(),
                true,
                || Err("synthetic jump failure".to_owned()),
                c,
            );
        };
        window
            .update(&mut app, |b, _, c| {
                b.detail = false;
                start(b, c);
                b.notice = "unrelated".into();
                b.result_undo = vec![("agent".into(), "session".into(), vec!["result".into()])];
            })
            .unwrap();
        app.run_until_parked();
        window
            .update(&mut app, |b, w, c| {
                assert!(b.detail && b.fallback);
                assert_eq!(
                    b.return_notice.as_ref().unwrap().1,
                    "synthetic jump failure"
                );
                b.close_detail(w, c);
                assert!(b.return_notice.is_none() && !b.fallback);
                assert_eq!(b.notice, "unrelated");
                assert_eq!(b.result_undo.len(), 1);
                start(b, c);
                b.close_detail(w, c);
            })
            .unwrap();
        app.run_until_parked();
        window
            .update(&mut app, |b, _, c| {
                assert!(!b.detail && !b.fallback && b.return_notice.is_none());
                start(b, c);
                b.select(("Codex".into(), "second".into()));
            })
            .unwrap();
        app.run_until_parked();
        window
            .update(&mut app, |b, _, _| {
                assert!(b.detail && !b.fallback && b.return_notice.is_none());
                assert_eq!(b.selected.as_ref().unwrap().1, "second");
            })
            .unwrap();
    }

    #[core::prelude::v1::test]
    fn original_session_instructions_distinguish_input_and_approval_in_every_locale() {
        let mut s = Session {
            source: "Codex".into(),
            runs: [(
                "run".into(),
                aitm::Run {
                    phase: Phase::Waiting,
                    ..Default::default()
                },
            )]
            .into(),
            ..Default::default()
        };
        for locale in Locale::ALL {
            s.runs.get_mut("run").unwrap().waiting_reason = Some("approval".into());
            let approval = Board::response_instruction(&s, locale).unwrap();
            s.runs.get_mut("run").unwrap().waiting_reason = Some("user_input".into());
            let input = Board::response_instruction(&s, locale).unwrap();
            assert_ne!(approval, input);
            assert!(approval.contains("Codex") && input.contains("Codex"));
            s.runs.get_mut("run").unwrap().waiting_reason = Some("unknown".into());
            assert!(Board::response_instruction(&s, locale).is_none());
        }
    }
}
