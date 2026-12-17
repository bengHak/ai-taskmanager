use super::*;
use aitm::setup::{ChromeHostBinaryStatus, ChromeHostStatus};
use std::path::Path;

const ONBOARDING_FILE: &str = "onboarding";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Step {
    #[default]
    Welcome = 0,
    Sources = 1,
    Connect = 2,
    Finish = 3,
}

impl Step {
    pub const ALL: [Self; 4] = [Self::Welcome, Self::Sources, Self::Connect, Self::Finish];

    fn number(self) -> usize {
        self as usize + 1
    }

    fn short_label(self) -> &'static str {
        match self {
            Self::Welcome => tr(Msg::OnboardingStepOverview),
            Self::Sources => tr(Msg::OnboardingStepSources),
            Self::Connect => tr(Msg::OnboardingStepConnect),
            Self::Finish => tr(Msg::OnboardingStepFinish),
        }
    }

    fn next(self) -> Option<Self> {
        match self {
            Self::Welcome => Some(Self::Sources),
            Self::Sources => Some(Self::Connect),
            Self::Connect => Some(Self::Finish),
            Self::Finish => None,
        }
    }

    fn prev(self) -> Option<Self> {
        match self {
            Self::Welcome => None,
            Self::Sources => Some(Self::Welcome),
            Self::Connect => Some(Self::Sources),
            Self::Finish => Some(Self::Connect),
        }
    }
}

pub(super) struct State {
    pub step: Step,
    pub preview: usize,
    pub want_chrome: bool,
    pub want_cli: bool,
    pub revisiting: bool,
    pub return_to: Page,
    pub scroll: ScrollHandle,
}

impl State {
    pub(super) fn new() -> Self {
        Self {
            step: Step::Welcome,
            preview: 0,
            want_chrome: false,
            want_cli: false,
            revisiting: false,
            return_to: Page::Monitor,
            scroll: ScrollHandle::new(),
        }
    }

    pub(super) fn reset(&mut self, revisiting: bool, return_to: Page) {
        self.step = Step::Welcome;
        self.preview = 0;
        self.revisiting = revisiting;
        self.return_to = return_to;
        self.scroll.set_offset(Point::default());
    }

    pub(super) fn set_step(&mut self, step: Step) {
        self.step = step;
        self.scroll.set_offset(Point::default());
    }
}

pub(super) fn should_show_on_launch() -> bool {
    should_show_with(
        std::env::var("AITM_ONBOARDING").ok().as_deref(),
        std::env::var("AITM_SKIP_ONBOARDING").ok().as_deref(),
        aitm::ipc::dir().ok().as_deref(),
    )
}

fn should_show_with(force: Option<&str>, skip: Option<&str>, dir: Option<&Path>) -> bool {
    if force == Some("1") {
        return true;
    }
    if skip == Some("1") {
        return false;
    }
    dir.is_none_or(|path| !path.join(ONBOARDING_FILE).is_file())
}

pub(super) fn mark_completed() -> std::io::Result<()> {
    let dir = aitm::ipc::dir().map_err(std::io::Error::other)?;
    mark_completed_in(&dir)
}

fn mark_completed_in(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    std::fs::write(dir.join(ONBOARDING_FILE), b"done\n")
}

struct PreviewRow {
    group: &'static str,
    icon: &'static str,
    color: u32,
    title: &'static str,
    source: &'static str,
    status: &'static str,
    metric: &'static str,
    action: &'static str,
    summary: &'static str,
}

fn preview_rows(loc: Locale) -> [PreviewRow; 4] {
    [
        PreviewRow {
            group: tr_for(loc, Msg::CommonNeedsResponse),
            icon: "circle-alert",
            color: AMBER,
            title: tr_for(loc, Msg::OnboardingPreviewRow0Title),
            source: "Claude Code",
            status: tr_for(loc, Msg::MonitorApprovalNeeded),
            metric: "71%",
            action: tr_for(loc, Msg::CommonOpenDetail),
            summary: tr_for(loc, Msg::OnboardingPreviewRow0Summary),
        },
        PreviewRow {
            group: tr_for(loc, Msg::CommonRunning),
            icon: "activity",
            color: GREEN,
            title: tr_for(loc, Msg::OnboardingPreviewRow1Title),
            source: "Codex",
            status: tr_for(loc, Msg::OnboardingPreviewRow1Status),
            metric: "42.6 tok/s",
            action: tr_for(loc, Msg::CommonOpenDetail),
            summary: tr_for(loc, Msg::OnboardingPreviewRow1Summary),
        },
        PreviewRow {
            group: tr_for(loc, Msg::CommonUnreadResults),
            icon: "inbox",
            color: BLUE,
            title: tr_for(loc, Msg::OnboardingPreviewRow2Title),
            source: "ChatGPT",
            status: tr_for(loc, Msg::OnboardingPreviewRow2Status),
            metric: tr_for(loc, Msg::DetailUnread),
            action: tr_for(loc, Msg::CommonViewResult),
            summary: tr_for(loc, Msg::OnboardingPreviewRow2Summary),
        },
        PreviewRow {
            group: tr_for(loc, Msg::CommonObservationIssues),
            icon: "unplug",
            color: RED,
            title: tr_for(loc, Msg::OnboardingPreviewRow3Title),
            source: "Grok",
            status: tr_for(loc, Msg::CommonDisconnected),
            metric: tr_for(loc, Msg::OnboardingPreviewRow3Metric),
            action: tr_for(loc, Msg::CommonCheckLink),
            summary: tr_for(loc, Msg::OnboardingPreviewRow3Summary),
        },
    ]
}

fn badge(label: impl Into<SharedString>, color: u32) -> Div {
    row()
        .flex_none()
        .px(px(8.))
        .py(px(3.))
        .gap(px(5.))
        .rounded(px(6.))
        .bg(wash(color))
        .child(dot(color))
        .child(txt(label, 11., color).font_weight(FontWeight::MEDIUM))
}

fn trust_card(icon: &'static str, color: u32, heading: &'static str, body: &'static str) -> Div {
    col()
        .flex_1()
        .min_w_0()
        .p(px(13.))
        .gap(px(6.))
        .rounded(px(10.))
        .border_1()
        .border_color(rgb(LINE))
        .bg(rgb(BG))
        .child(
            row()
                .gap(px(7.))
                .child(glyph(icon, color, 15.))
                .child(txt(heading, 13., TEXT).font_weight(FontWeight::SEMIBOLD)),
        )
        .child(txt(body, 12., SUB))
}

fn shortcut_card(keys: &'static str, heading: &'static str, detail: &'static str) -> Div {
    col()
        .flex_1()
        .min_w_0()
        .p(px(12.))
        .gap(px(6.))
        .rounded(px(10.))
        .border_1()
        .border_color(rgb(LINE))
        .bg(rgb(BG))
        .child(
            row()
                .gap(px(7.))
                .child(
                    txt(keys, 11., TEXT)
                        .font_weight(FontWeight::SEMIBOLD)
                        .px(px(7.))
                        .py(px(2.))
                        .rounded(px(5.))
                        .bg(rgb(RAISED))
                        .border_1()
                        .border_color(rgb(LINE)),
                )
                .child(txt(heading, 13., TEXT).font_weight(FontWeight::SEMIBOLD)),
        )
        .child(txt(detail, 12., SUB))
}

impl Board {
    pub(super) fn open_onboarding(&mut self, revisiting: bool) {
        let return_to = if revisiting && self.page != Page::Onboarding {
            self.page
        } else {
            Page::Monitor
        };
        self.go(Page::Onboarding);
        self.onboarding.reset(revisiting, return_to);
        self.refresh_chrome_host();
    }

    pub(super) fn finish_onboarding(&mut self, target: Page) {
        let _ = mark_completed();
        self.onboarding.revisiting = false;
        self.go(target);
    }

    pub(super) fn skip_onboarding(&mut self) {
        let target = if self.onboarding.revisiting {
            self.onboarding.return_to
        } else {
            Page::Monitor
        };
        self.finish_onboarding(target);
    }

    pub(super) fn onboarding_top(&self, compact: bool, c: &Context<Self>) -> Div {
        let exit_label = if self.onboarding.revisiting {
            tr(Msg::OnboardingCloseGuide)
        } else {
            tr(Msg::OnboardingSkipForNow)
        };
        row()
            .h(px(56.))
            .px(px(20.))
            .gap(px(10.))
            .flex_none()
            .bg(rgb(SURFACE))
            .border_b_1()
            .border_color(rgb(LINE))
            .child(aitm_logo(26.))
            .child(txt("AITM", 17.5, TEXT).font_weight(FontWeight::BOLD))
            .child(
                txt(tr(Msg::NavOnboarding), 11.5, ACCENT)
                    .font_weight(FontWeight::SEMIBOLD)
                    .px(px(9.))
                    .py(px(3.))
                    .rounded(px(6.))
                    .bg(rgb(SELECTED))
                    .border_1()
                    .border_color(tint(ACCENT, 0.30)),
            )
            .child(div().flex_1())
            .child(
                row()
                    .mr(px(if compact { 4. } else { 8. }))
                    .child(dot(if self.status.is_none() { GREEN } else { AMBER }))
                    .child(txt(
                        if self.status.is_none() {
                            tr(Msg::NavStatusConnected)
                        } else {
                            tr(Msg::NavStatusWaiting)
                        },
                        12.,
                        SUB,
                    )),
            )
            .child(button(
                "onboarding-skip",
                exit_label,
                false,
                c,
                |b, _, _| {
                    b.skip_onboarding();
                },
            ))
    }

    pub(super) fn onboarding_page(&self, compact: bool, c: &Context<Self>) -> Div {
        let step = self.onboarding.step;
        let pad_x = px(if compact { 18. } else { 28. });
        let mut stepper = row()
            .flex_none()
            .px(px(if compact { 12. } else { 20. }))
            .py(px(11.))
            .gap(px(6.))
            .bg(rgb(BG))
            .border_b_1()
            .border_color(rgb(LINE));

        for candidate in Step::ALL {
            let active = candidate == step;
            let done = candidate < step;
            let indicator = if done {
                glyph("circle-check", GREEN, 14.).into_any_element()
            } else {
                txt(
                    candidate.number().to_string(),
                    11.,
                    if active { TEXT } else { MUTED },
                )
                .size(px(18.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(rgb(if active { SELECTED } else { RAISED }))
                .into_any_element()
            };
            let num_s = candidate.number().to_string();
            stepper = stepper.child(
                control(
                    format!("onboarding-step-{}", candidate.number()),
                    fmt(
                        Msg::OnboardingStepLabel,
                        &[("num", &num_s), ("label", candidate.short_label())],
                    ),
                    active,
                    c,
                    move |b, _, _| {
                        b.onboarding.set_step(candidate);
                        if matches!(candidate, Step::Sources | Step::Connect | Step::Finish) {
                            b.refresh_chrome_host();
                        }
                        b.notice.clear();
                    },
                )
                .aria_selected(active)
                .flex_1()
                .justify_center()
                .h(px(34.))
                .px(px(10.))
                .gap(px(6.))
                .border_color(rgb(if active { CONTROL_BORDER } else { LINE }))
                .bg(rgb(if active { SELECTED } else { SURFACE }))
                .child(indicator)
                .child(
                    txt(
                        candidate.short_label(),
                        12.,
                        if active {
                            TEXT
                        } else if done {
                            SUB
                        } else {
                            MUTED
                        },
                    )
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    }),
                ),
            );
        }

        let body = col()
            .w_full()
            .px(pad_x)
            .py(px(if compact { 16. } else { 22. }))
            .gap(px(16.));
        let body = match step {
            Step::Welcome => self.onboarding_welcome(body, compact, c),
            Step::Sources => self.onboarding_sources(body, compact, c),
            Step::Connect => self.onboarding_connect(body, compact, c),
            Step::Finish => self.onboarding_finish(body, compact, c),
        };

        let mut footer = row()
            .flex_none()
            .px(pad_x)
            .py(px(13.))
            .gap(px(8.))
            .bg(rgb(BG))
            .border_t_1()
            .border_color(rgb(LINE));

        if let Some(prev) = step.prev() {
            footer = footer.child(
                control(
                    "onboarding-prev",
                    tr(Msg::CommonBack),
                    false,
                    c,
                    move |b, _, _| {
                        b.onboarding.set_step(prev);
                        b.notice.clear();
                    },
                )
                .h(px(32.))
                .px(px(12.))
                .gap(px(6.))
                .child(glyph("arrow-left", SUB, 14.))
                .child(tr(Msg::CommonBack)),
            );
        } else {
            let num_s = step.number().to_string();
            footer = footer.child(txt(
                fmt(Msg::OnboardingStepOf4, &[("num", &num_s)]),
                12.,
                MUTED,
            ));
        }

        footer = footer.child(div().flex_1());

        if let Some(next) = step.next() {
            footer = footer.child(
                control(
                    "onboarding-next",
                    tr(Msg::CommonNext),
                    true,
                    c,
                    move |b, _, _| {
                        b.onboarding.set_step(next);
                        if matches!(next, Step::Sources | Step::Connect | Step::Finish) {
                            b.refresh_chrome_host();
                        }
                        b.notice.clear();
                    },
                )
                .h(px(32.))
                .px(px(14.))
                .gap(px(6.))
                .border_color(rgb(ACCENT))
                .bg(rgb(SELECTED))
                .text_color(rgb(TEXT))
                .child(tr(Msg::CommonNext))
                .child(glyph("arrow-right", TEXT, 14.)),
            );
        } else {
            footer = footer
                .child(
                    control(
                        "onboarding-usage",
                        tr(Msg::OnboardingViewTokenUsage),
                        false,
                        c,
                        |b, _, _| b.finish_onboarding(Page::Usage),
                    )
                    .h(px(32.))
                    .px(px(12.))
                    .gap(px(6.))
                    .child(glyph("database", SUB, 14.))
                    .child(tr(Msg::OnboardingViewTokenUsage)),
                )
                .child(
                    control(
                        "onboarding-start",
                        tr(Msg::OnboardingStartExplorer),
                        true,
                        c,
                        |b, _, _| b.finish_onboarding(Page::Monitor),
                    )
                    .h(px(32.))
                    .px(px(14.))
                    .gap(px(6.))
                    .border_color(rgb(GREEN))
                    .bg(wash(GREEN))
                    .text_color(rgb(TEXT))
                    .child(glyph("check", GREEN, 14.))
                    .child(tr(Msg::OnboardingStartExplorer)),
                );
        }

        panel()
            .flex_1()
            .max_w(px(940.))
            .mx_auto()
            .child(stepper)
            .child(scroll("onboarding-body", body).track_scroll(&self.onboarding.scroll))
            .child(footer)
    }

    fn onboarding_welcome(&self, body: Div, compact: bool, c: &Context<Self>) -> Div {
        let rows = preview_rows(locale());
        let selected = self.onboarding.preview.min(rows.len() - 1);
        let active = &rows[selected];

        let mut filter_bar = row()
            .flex_wrap()
            .px(px(12.))
            .py(px(10.))
            .gap(px(6.))
            .border_b_1()
            .border_color(rgb(LINE));
        for (i, item) in rows.iter().enumerate() {
            let picked = i == selected;
            filter_bar = filter_bar.child(
                control(
                    format!("onboarding-preview-chip-{i}"),
                    fmt(Msg::OnboardingPreviewChipA11y, &[("group", item.group)]),
                    picked,
                    c,
                    move |b, _, _| b.onboarding.preview = i,
                )
                .aria_selected(picked)
                .h(px(26.))
                .px(px(8.))
                .gap(px(5.))
                .border_color(rgb(if picked { item.color } else { LINE }))
                .bg(if picked {
                    wash(item.color)
                } else {
                    rgb(SURFACE)
                })
                .child(glyph(item.icon, item.color, 12.))
                .child(txt("1", 12., item.color).font_weight(FontWeight::BOLD))
                .child(txt(item.group, 12., if picked { TEXT } else { SUB })),
            );
        }

        let mut preview_rows_el = col().w_full().child(
            table_heading()
                .px(px(13.))
                .gap(px(12.))
                .child(txt(tr(Msg::CommonSession), 12., SUB).flex_1())
                .child(txt(tr(Msg::CommonTool), 12., SUB).w(px(115.)))
                .child(txt(tr(Msg::CommonStatus), 12., SUB).w(px(110.))),
        );
        for (i, item) in rows.iter().enumerate() {
            let picked = i == selected;
            if i == 0 {
                preview_rows_el = preview_rows_el.child(
                    row()
                        .h(px(37.))
                        .px(px(13.))
                        .gap(px(7.))
                        .border_b_1()
                        .border_color(rgb(LINE))
                        .child(glyph("chevron-down", MUTED, 12.))
                        .child(glyph("git-branch", MUTED, 13.))
                        .child(txt(tr(Msg::OnboardingAuthFlowAudit), 12., SUB))
                        .child(tag(tr(Msg::OnboardingSub1), SUB)),
                );
            }
            preview_rows_el = preview_rows_el.child(
                control(
                    format!("onboarding-preview-row-{i}"),
                    format!("{} · {} · {}", item.group, item.title, item.status),
                    picked,
                    c,
                    move |b, _, _| b.onboarding.preview = i,
                )
                .aria_selected(picked)
                .w_full()
                .h(px(43.))
                .px(px(13.))
                .gap(px(12.))
                .rounded_none()
                .border_0()
                .border_b_1()
                .border_color(rgb(LINE))
                .bg(rgb(if picked { SELECTED } else { SURFACE }))
                .child(
                    row()
                        .flex_1()
                        .min_w_0()
                        .gap(px(7.))
                        .pl(px(if i == 0 { 18. } else { 0. }))
                        .child(glyph(
                            if i == 0 { "git-branch" } else { item.icon },
                            item.color,
                            14.,
                        ))
                        .child(txt(item.title, 13., TEXT).flex_1().min_w_0().truncate()),
                )
                .child(txt(item.source, 12., SUB).w(px(115.)).truncate())
                .child(
                    row()
                        .w(px(110.))
                        .flex_none()
                        .gap(px(5.))
                        .child(dot(item.color))
                        .child(txt(item.status, 11., item.color).truncate()),
                ),
            );
        }

        let preview_card = col()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(SURFACE))
            .overflow_hidden()
            .child(
                filter_bar
                    .child(div().flex_1())
                    .child(tag(tr(Msg::OnboardingSampleSessions), SUB)),
            )
            .child(preview_rows_el)
            .child(
                row()
                    .px(px(13.))
                    .py(px(10.))
                    .bg(rgb(RAISED))
                    .gap(px(8.))
                    .child(glyph("git-branch", ACCENT, 14.))
                    .child(txt(active.title, 12., TEXT).flex_1().truncate())
                    .child(txt(
                        if selected == 0 {
                            format!("{} {}", tr(Msg::CommonContext), active.metric)
                        } else {
                            active.metric.to_owned()
                        },
                        11.,
                        SUB,
                    ))
                    .child(txt(
                        fmt(Msg::OnboardingExampleAction, &[("action", active.action)]),
                        11.,
                        MUTED,
                    )),
            )
            .child(
                txt(active.summary, 12., SUB)
                    .px(px(13.))
                    .py(px(9.))
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .whitespace_normal(),
            );

        let trust = if compact {
            col()
        } else {
            row().items_stretch()
        }
        .gap(px(10.))
        .child(trust_card(
            "shield-check",
            GREEN,
            tr(Msg::OnboardingLocalOnlyTitle),
            tr(Msg::OnboardingLocalOnlyDesc),
        ))
        .child(trust_card(
            "cpu",
            BLUE,
            tr(Msg::OnboardingZeroCallsTitle),
            tr(Msg::OnboardingZeroCallsDesc),
        ))
        .child(trust_card(
            "radio-tower",
            VIOLET,
            tr(Msg::OnboardingBgObservingTitle),
            tr(Msg::OnboardingBgObservingDesc),
        ));

        body.child(
            col()
                .gap(px(6.))
                .child(
                    txt(tr(Msg::OnboardingHeroTitle), 21., TEXT).font_weight(FontWeight::SEMIBOLD),
                )
                .child(txt(tr(Msg::OnboardingHeroSubtitle), 13., SUB)),
        )
        .child(preview_card)
        .child(trust)
    }

    fn onboarding_sources(&self, body: Div, compact: bool, c: &Context<Self>) -> Div {
        let collector_ok = self.status.is_none();
        let session_count = self.data.sessions.len();
        let session_sources: BTreeSet<&str> = self
            .data
            .sessions
            .iter()
            .map(|s| s.browser_site().unwrap_or(s.source.as_str()))
            .collect();
        let running_tools: Vec<String> = self
            .data
            .resources
            .iter()
            .map(|r| display_resource_name(&r.name).into_owned())
            .collect();
        let chrome_running = self.data.resources.iter().any(|r| r.name == "Chrome 전체");
        let chrome_ready = self.chrome_host.is_ready();
        let invalid_transport =
            matches!(self.chrome_host, ChromeHostStatus::InvalidTransport { .. });

        let session_summary = if session_count > 0 {
            let names: Vec<_> = session_sources.iter().copied().take(3).collect();
            let extra = session_sources.len().saturating_sub(names.len());
            let count_s = session_count.to_string();
            let joined = names.join(" · ");
            if extra > 0 {
                let extra_s = extra.to_string();
                fmt(
                    Msg::OnboardingDetectedCountSourcesExtra,
                    &[("count", &count_s), ("names", &joined), ("extra", &extra_s)],
                )
            } else {
                fmt(
                    Msg::OnboardingDetectedCountSources,
                    &[("count", &count_s), ("names", &joined)],
                )
            }
        } else {
            tr(Msg::OnboardingWaitingAutoAppear).into()
        };

        let tools_summary = if running_tools.is_empty() {
            tr(Msg::OnboardingNoTargetProcs).into()
        } else {
            let names: Vec<&str> = running_tools.iter().map(String::as_str).take(4).collect();
            let extra = running_tools.len().saturating_sub(names.len());
            if extra > 0 {
                let joined = names.join(" · ");
                let extra_s = extra.to_string();
                fmt(
                    Msg::OnboardingToolsExtra,
                    &[("names", &joined), ("extra", &extra_s)],
                )
            } else {
                names.join(" · ")
            }
        };

        let (chrome_text, chrome_color) = match &self.chrome_host {
            ChromeHostStatus::Registered {
                binary_status: ChromeHostBinaryStatus::Ready,
                ..
            } => (tr(Msg::OnboardingRegistered), GREEN),
            ChromeHostStatus::Registered { .. } | ChromeHostStatus::InvalidTransport { .. } => {
                (tr(Msg::OnboardingReregister), AMBER)
            }
            ChromeHostStatus::Invalid(_) => (tr(Msg::OnboardingCheckSetup), AMBER),
            ChromeHostStatus::NotRegistered => (tr(Msg::OnboardingNotConnected), SUB),
        };

        let scan_metrics = if compact {
            col()
        } else {
            row().items_stretch()
        }
        .gap(px(8.))
        .child(
            col()
                .flex_1()
                .min_w_0()
                .p(px(10.))
                .gap(px(4.))
                .rounded(px(8.))
                .bg(rgb(SURFACE))
                .border_1()
                .border_color(rgb(LINE))
                .child(txt(tr(Msg::OnboardingDetectedSessions), 11., MUTED))
                .child(
                    txt(
                        session_summary,
                        12.,
                        if session_count > 0 { GREEN } else { SUB },
                    )
                    .font_weight(FontWeight::MEDIUM),
                ),
        )
        .child(
            col()
                .flex_1()
                .min_w_0()
                .p(px(10.))
                .gap(px(4.))
                .rounded(px(8.))
                .bg(rgb(SURFACE))
                .border_1()
                .border_color(rgb(LINE))
                .child(txt(tr(Msg::OnboardingRunningAiTools), 11., MUTED))
                .child(
                    txt(
                        tools_summary,
                        12.,
                        if running_tools.is_empty() { SUB } else { TEXT },
                    )
                    .font_weight(FontWeight::MEDIUM),
                ),
        )
        .child(
            col()
                .flex_1()
                .min_w_0()
                .p(px(10.))
                .gap(px(4.))
                .rounded(px(8.))
                .bg(rgb(SURFACE))
                .border_1()
                .border_color(rgb(LINE))
                .child(txt(tr(Msg::OnboardingChromeNativeBridge), 11., MUTED))
                .child(txt(chrome_text, 12., chrome_color).font_weight(FontWeight::MEDIUM)),
        );

        let live_scan = col()
            .p(px(14.))
            .gap(px(11.))
            .rounded(px(11.))
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(BG))
            .child(
                row()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(glyph(
                        "radio-tower",
                        if collector_ok { GREEN } else { AMBER },
                        16.,
                    ))
                    .child(
                        txt(tr(Msg::OnboardingLiveEnvScan), 14., TEXT)
                            .font_weight(FontWeight::SEMIBOLD)
                            .flex_1()
                            .min_w_0(),
                    )
                    .child(badge(
                        if collector_ok {
                            tr(Msg::OnboardingCollectorReadyLocal)
                        } else {
                            tr(Msg::NavStatusWaiting)
                        },
                        if collector_ok { GREEN } else { AMBER },
                    ))
                    .child(button(
                        "onboarding-rescan",
                        tr(Msg::CommonRefresh),
                        false,
                        c,
                        |b, _, _| {
                            b.refresh_chrome_host();
                            b.notice = tr(Msg::OnboardingRefreshedEnv).into();
                        },
                    )),
            )
            .child(scan_metrics);

        let auto_card = row()
            .p(px(14.))
            .gap(px(12.))
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(BG))
            .child(
                row()
                    .size(px(34.))
                    .rounded(px(8.))
                    .justify_center()
                    .bg(wash(GREEN))
                    .child(glyph("terminal", GREEN, 16.)),
            )
            .child(
                col()
                    .flex_1()
                    .gap(px(3.))
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(
                                txt(tr(Msg::OnboardingLocalCodingAgents), 14., TEXT)
                                    .font_weight(FontWeight::SEMIBOLD),
                            )
                            .child(badge(tr(Msg::ConnectionsLocalAutoDiscovery), ACCENT)),
                    )
                    .child(
                        txt(
                            format!(
                                "{} · {}",
                                tr(Msg::ConnectionsSupported),
                                tr(Msg::OnboardingLocalToolsList)
                            ),
                            12.,
                            SUB,
                        )
                        .whitespace_normal(),
                    )
                    .child(txt(tr(Msg::OnboardingLocalAuto8s), 12., MUTED)),
            )
            .child(glyph("circle-check", GREEN, 18.));

        let chrome_selected = self.onboarding.want_chrome;
        let chrome_badge = if chrome_ready {
            badge(tr(Msg::OnboardingBridgeRegistered), GREEN)
        } else if invalid_transport {
            badge(tr(Msg::OnboardingReregisterBridge), AMBER)
        } else if chrome_running {
            badge(tr(Msg::OnboardingChromeDetectedSetup), BLUE)
        } else {
            badge(tr(Msg::OnboardingOneTimeSetup), BLUE)
        };
        let chrome_card = control(
            "onboarding-toggle-chrome",
            tr(Msg::OnboardingSelectChromeA11y),
            chrome_selected,
            c,
            |b, _, _| b.onboarding.want_chrome = !b.onboarding.want_chrome,
        )
        .role(Role::CheckBox)
        .aria_toggled(if chrome_selected {
            Toggled::True
        } else {
            Toggled::False
        })
        .w_full()
        .h_auto()
        .p(px(14.))
        .gap(px(12.))
        .rounded(px(10.))
        .border_color(rgb(if chrome_selected { VIOLET } else { LINE }))
        .bg(rgb(if chrome_selected { SELECTED } else { BG }))
        .child(
            row()
                .size(px(34.))
                .rounded(px(8.))
                .justify_center()
                .bg(wash(BLUE))
                .child(glyph("globe", BLUE, 16.)),
        )
        .child(
            col()
                .flex_1()
                .gap(px(3.))
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(
                            txt(tr(Msg::OnboardingChromeWebChats), 14., TEXT)
                                .font_weight(FontWeight::SEMIBOLD),
                        )
                        .child(chrome_badge),
                )
                .child(txt(tr(Msg::OnboardingWebChatsDots), 12., SUB))
                .child(txt(
                    if chrome_ready {
                        tr(Msg::OnboardingBridgeAlreadyRegistered)
                    } else if invalid_transport {
                        tr(Msg::OnboardingSelectReregisterDesc)
                    } else {
                        tr(Msg::OnboardingChromeNextStepDesc)
                    },
                    12.,
                    MUTED,
                )),
        )
        .child(
            row()
                .flex_none()
                .gap(px(5.))
                .child(txt(
                    if chrome_selected {
                        tr(Msg::OnboardingSelected)
                    } else {
                        tr(Msg::OnboardingSelect)
                    },
                    12.,
                    if chrome_selected { VIOLET } else { SUB },
                ))
                .child(glyph(
                    "circle-check",
                    if chrome_selected { VIOLET } else { LINE },
                    18.,
                )),
        );

        let cli_selected = self.onboarding.want_cli;
        let cli_card = control(
            "onboarding-toggle-cli",
            tr(Msg::OnboardingSelectCliA11y),
            cli_selected,
            c,
            |b, _, _| b.onboarding.want_cli = !b.onboarding.want_cli,
        )
        .role(Role::CheckBox)
        .aria_toggled(if cli_selected {
            Toggled::True
        } else {
            Toggled::False
        })
        .w_full()
        .h_auto()
        .p(px(14.))
        .gap(px(12.))
        .rounded(px(10.))
        .border_color(rgb(if cli_selected { VIOLET } else { LINE }))
        .bg(rgb(if cli_selected { SELECTED } else { BG }))
        .child(
            row()
                .size(px(34.))
                .rounded(px(8.))
                .justify_center()
                .bg(wash(VIOLET))
                .child(glyph("cable", VIOLET, 16.)),
        )
        .child(
            col()
                .flex_1()
                .gap(px(3.))
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(
                            txt(tr(Msg::OnboardingClaudeHooksCliBots), 14., TEXT)
                                .font_weight(FontWeight::SEMIBOLD),
                        )
                        .child(badge(tr(Msg::OnboardingOptional), VIOLET)),
                )
                .child(txt(tr(Msg::OnboardingClaudeHooksDesc), 12., SUB))
                .child(txt(tr(Msg::OnboardingSelectCliDesc), 12., MUTED)),
        )
        .child(
            row()
                .flex_none()
                .gap(px(5.))
                .child(txt(
                    if cli_selected {
                        tr(Msg::OnboardingSelected)
                    } else {
                        tr(Msg::OnboardingSelect)
                    },
                    12.,
                    if cli_selected { VIOLET } else { SUB },
                ))
                .child(glyph(
                    "circle-check",
                    if cli_selected { VIOLET } else { LINE },
                    18.,
                )),
        );

        body.child(
            col()
                .gap(px(6.))
                .child(
                    txt(tr(Msg::OnboardingSourcesHeading), 21., TEXT)
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(txt(tr(Msg::OnboardingSourcesSubtitle), 13., SUB)),
        )
        .child(live_scan)
        .child(
            col()
                .gap(px(9.))
                .child(auto_card)
                .child(chrome_card)
                .child(cli_card),
        )
    }

    fn onboarding_connect(&self, mut body: Div, _compact: bool, c: &Context<Self>) -> Div {
        let want_chrome = self.onboarding.want_chrome;
        let want_cli = self.onboarding.want_cli;

        body = body
            .child(
                col()
                    .gap(px(6.))
                    .child(
                        txt(tr(Msg::OnboardingConnectSelected), 21., TEXT)
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(txt(tr(Msg::OnboardingConnectSkipHint), 13., SUB)),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        control(
                            "onboarding-connect-chrome-tab",
                            tr(Msg::OnboardingToggleChromeGuide),
                            want_chrome,
                            c,
                            |b, _, _| {
                                b.onboarding.want_chrome = !b.onboarding.want_chrome;
                                b.refresh_chrome_host();
                            },
                        )
                        .aria_selected(want_chrome)
                        .px(px(10.))
                        .gap(px(6.))
                        .child(glyph("globe", if want_chrome { BLUE } else { MUTED }, 13.))
                        .child(tr(Msg::OnboardingChromeWebChats)),
                    )
                    .child(
                        control(
                            "onboarding-connect-cli-tab",
                            tr(Msg::OnboardingToggleCliGuide),
                            want_cli,
                            c,
                            |b, _, _| b.onboarding.want_cli = !b.onboarding.want_cli,
                        )
                        .aria_selected(want_cli)
                        .px(px(10.))
                        .gap(px(6.))
                        .child(glyph("cable", if want_cli { VIOLET } else { MUTED }, 13.))
                        .child(tr(Msg::OnboardingClaudeCliBots)),
                    ),
            );

        if !self.notice.is_empty() {
            body = body.child(
                txt(self.notice.clone(), 13., TEXT)
                    .px(px(12.))
                    .py(px(8.))
                    .bg(rgb(RAISED))
                    .border_1()
                    .border_color(rgb(LINE))
                    .rounded(px(8.)),
            );
        }

        if want_chrome {
            let card = col()
                .p(px(16.))
                .gap(px(12.))
                .rounded(px(11.))
                .border_1()
                .border_color(rgb(LINE))
                .bg(rgb(SURFACE))
                .child(
                    row().gap(px(8.)).child(glyph("globe", BLUE, 16.)).child(
                        txt(tr(Msg::OnboardingConnectChromeTitle), 15., TEXT)
                            .font_weight(FontWeight::SEMIBOLD),
                    ),
                );
            body = body.child(self.chrome_setup(card, c));
        }

        if want_cli {
            let card = col()
                .p(px(16.))
                .gap(px(12.))
                .rounded(px(11.))
                .border_1()
                .border_color(rgb(LINE))
                .bg(rgb(SURFACE))
                .child(
                    row().gap(px(8.)).child(glyph("cable", VIOLET, 16.)).child(
                        txt(tr(Msg::OnboardingConnectCliTitle), 15., TEXT)
                            .font_weight(FontWeight::SEMIBOLD),
                    ),
                );
            body = body.child(self.cli_setup(card, c));
        }

        if !want_chrome && !want_cli {
            let mut chips = row().flex_wrap().gap(px(6.));
            for name in [
                "Codex",
                "Antigravity",
                "Claude Code",
                "OpenCode",
                "Hermes",
                "Cursor IDE",
                "Gemini CLI",
                "Copilot CLI",
                tr(Msg::OnboardingMoreClients),
            ] {
                chips = chips.child(
                    txt(name, 12., SUB)
                        .px(px(9.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .bg(rgb(SURFACE))
                        .border_1()
                        .border_color(rgb(LINE)),
                );
            }
            body = body.child(
                col()
                    .p(px(18.))
                    .gap(px(12.))
                    .rounded(px(11.))
                    .border_1()
                    .border_color(rgb(LINE))
                    .bg(rgb(BG))
                    .child(
                        row()
                            .gap(px(9.))
                            .child(glyph("circle-check", GREEN, 18.))
                            .child(
                                txt(tr(Msg::OnboardingLocalAutoReady), 15., TEXT)
                                    .font_weight(FontWeight::SEMIBOLD),
                            ),
                    )
                    .child(txt(tr(Msg::OnboardingAutoUsage64), 13., SUB))
                    .child(chips)
                    .child(
                        row()
                            .flex_wrap()
                            .pt(px(4.))
                            .gap(px(8.))
                            .child(button(
                                "onboarding-add-chrome",
                                tr(Msg::OnboardingAddChromeSetup),
                                false,
                                c,
                                |b, _, _| {
                                    b.onboarding.want_chrome = true;
                                    b.refresh_chrome_host();
                                },
                            ))
                            .child(button(
                                "onboarding-add-cli",
                                tr(Msg::OnboardingAddCliSetup),
                                false,
                                c,
                                |b, _, _| b.onboarding.want_cli = true,
                            )),
                    ),
            );
        }

        body
    }

    fn onboarding_finish(&self, mut body: Div, compact: bool, c: &Context<Self>) -> Div {
        body = body.child(
            col()
                .gap(px(6.))
                .child(
                    txt(tr(Msg::OnboardingFinishHeading), 21., TEXT)
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(txt(tr(Msg::OnboardingFinishSubtitle), 13., SUB)),
        );

        if !self.notice.is_empty() {
            body = body.child(
                txt(self.notice.clone(), 13., TEXT)
                    .px(px(12.))
                    .py(px(8.))
                    .bg(rgb(RAISED))
                    .border_1()
                    .border_color(rgb(LINE))
                    .rounded(px(8.)),
            );
        }

        #[cfg(target_os = "macos")]
        {
            body = body
                .child(
                    row()
                        .flex_wrap()
                        .p(px(12.))
                        .gap(px(10.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(rgb(LINE))
                        .bg(rgb(RAISED))
                        .child(glyph("inbox", ACCENT, 16.))
                        .child(
                            txt(tr(Msg::OnboardingAttentionListTitle), 13., TEXT)
                                .font_weight(FontWeight::SEMIBOLD),
                        )
                        .child(tag("⌃⌥⌘A", ACCENT))
                        .child(div().flex_1())
                        .child(button(
                            "onboarding-attention",
                            tr(Msg::OnboardingTryAttention),
                            true,
                            c,
                            |_, _, c| attention::show(c),
                        )),
                )
                .child(self.onboarding_top_bar_card(compact, c));
        }

        let reduced_card = row()
            .p(px(14.))
            .gap(px(16.))
            .rounded(px(11.))
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(BG))
            .child(settings::preference_title(
                tr(Msg::OnboardingReduceMotion),
                tr(Msg::OnboardingReduceMotionDesc),
            ))
            .child(settings::setting_switch(
                "onboarding-reduced",
                tr(Msg::OnboardingReduceMotion),
                self.reduced,
                c,
                |b, _, c| {
                    let on = !b.reduced;
                    b.set_reduced_motion(on, c);
                },
            ));

        let search_key = if cfg!(target_os = "macos") {
            "⌘K"
        } else {
            "Ctrl+K"
        };
        let shortcuts = if compact {
            col()
        } else {
            row().items_stretch()
        }
        .gap(px(9.))
        .child(shortcut_card(
            search_key,
            tr(Msg::OnboardingQuickSearch),
            tr(Msg::OnboardingQuickSearchDesc),
        ))
        .child(shortcut_card(
            "Enter",
            tr(Msg::DetailSessionDetail),
            tr(Msg::OnboardingShortcutDetailDesc),
        ))
        .when(self.timeline, |shortcuts| {
            shortcuts.child(shortcut_card(
                "N / + −",
                tr(Msg::OnboardingTimelineNavTitle),
                tr(Msg::OnboardingTimelineNavDesc),
            ))
        });

        let summary = row()
            .flex_wrap()
            .p(px(12.))
            .gap(px(8.))
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(BG))
            .child(txt(tr(Msg::OnboardingReadiness), 12., MUTED).mr(px(4.)))
            .child(badge(
                if self.status.is_none() {
                    tr(Msg::OnboardingCollectorReady)
                } else {
                    tr(Msg::OnboardingCollectorPending)
                },
                if self.status.is_none() { GREEN } else { AMBER },
            ))
            .child(badge(
                if self.data.sessions.is_empty() {
                    tr(Msg::OnboardingWaitingLocalSessions).into()
                } else {
                    plural(
                        Msg::OnboardingSessionsDetectedOne,
                        Msg::OnboardingSessionsDetectedOther,
                        self.data.sessions.len(),
                    )
                },
                if self.data.sessions.is_empty() {
                    BLUE
                } else {
                    GREEN
                },
            ))
            .child({
                let (label, color) = match self.chrome_host {
                    ChromeHostStatus::InvalidTransport { .. } => {
                        (tr(Msg::OnboardingReregisterChromeBridge), AMBER)
                    }
                    _ if self.chrome_host.is_ready() => {
                        (tr(Msg::OnboardingChromeBridgeRegistered), GREEN)
                    }
                    _ => (tr(Msg::OnboardingChromeNotConnected), MUTED),
                };
                badge(label, color)
            });
        #[cfg(target_os = "macos")]
        let summary = {
            let mode = top_bar::mode();
            summary.child(badge(
                format!("{}: {}", tr(Msg::OnboardingTopBarShort), mode.label()),
                if mode.enabled() { VIOLET } else { MUTED },
            ))
        };

        body.child(reduced_card)
            .child(
                col()
                    .gap(px(8.))
                    .child(
                        row().gap(px(6.)).child(glyph("keyboard", SUB, 14.)).child(
                            txt(tr(Msg::OnboardingKeyShortcuts), 13., TEXT)
                                .font_weight(FontWeight::SEMIBOLD),
                        ),
                    )
                    .child(shortcuts),
            )
            .child(summary)
    }

    #[cfg(target_os = "macos")]
    fn onboarding_top_bar_card(&self, compact: bool, c: &Context<Self>) -> Div {
        use top_bar::Mode;

        let selected = top_bar::mode();
        let hover = top_bar::hover_enabled();

        let preview = match selected {
            Mode::Auto => row()
                .h(px(34.))
                .px(px(14.))
                .rounded(px(9.))
                .bg(rgb(0x050507))
                .border_1()
                .border_color(rgb(LINE))
                .justify_center()
                .gap(px(8.))
                .child(
                    row()
                        .px(px(9.))
                        .py(px(3.))
                        .gap(px(5.))
                        .rounded(px(6.))
                        .bg(rgb(0x16161c))
                        .child(dot(GREEN))
                        .child(
                            txt(tr(Msg::CommonRunning), 11., GREEN).font_weight(FontWeight::MEDIUM),
                        ),
                )
                .child(
                    div()
                        .w(px(74.))
                        .h(px(20.))
                        .rounded_b(px(8.))
                        .bg(rgb(0x000000))
                        .border_1()
                        .border_color(rgb(0x1f1f26)),
                )
                .child(
                    row()
                        .px(px(9.))
                        .py(px(3.))
                        .gap(px(6.))
                        .rounded(px(6.))
                        .bg(rgb(0x16161c))
                        .child(txt("2", 11., GREEN).font_weight(FontWeight::BOLD))
                        .child(dot(RED))
                        .child(txt("1", 11., RED).font_weight(FontWeight::BOLD)),
                ),
            Mode::Capsule => row()
                .h(px(34.))
                .px(px(14.))
                .rounded(px(9.))
                .bg(rgb(0x050507))
                .border_1()
                .border_color(rgb(LINE))
                .justify_center()
                .child(
                    row()
                        .px(px(12.))
                        .py(px(4.))
                        .gap(px(7.))
                        .rounded_full()
                        .bg(rgb(0x17171f))
                        .border_1()
                        .border_color(rgb(LINE))
                        .child(dot(GREEN))
                        .child(
                            txt(tr(Msg::OnboardingRunning2), 11., GREEN)
                                .font_weight(FontWeight::MEDIUM),
                        )
                        .child(dot(RED))
                        .child(txt("1", 11., RED).font_weight(FontWeight::BOLD)),
                ),
            Mode::Menu => row()
                .h(px(34.))
                .px(px(14.))
                .rounded(px(9.))
                .bg(rgb(0x050507))
                .border_1()
                .border_color(rgb(LINE))
                .justify_end()
                .child(
                    row()
                        .px(px(9.))
                        .py(px(3.))
                        .gap(px(5.))
                        .rounded(px(6.))
                        .bg(rgb(0x17171f))
                        .child(glyph("activity", GREEN, 13.))
                        .child(txt("2", 11., TEXT).font_weight(FontWeight::BOLD))
                        .child(dot(RED))
                        .child(txt("1", 11., RED).font_weight(FontWeight::BOLD)),
                ),
            Mode::Off => row()
                .h(px(34.))
                .px(px(14.))
                .rounded(px(9.))
                .bg(rgb(0x050507))
                .border_1()
                .border_color(rgb(LINE))
                .justify_center()
                .child(txt(tr(Msg::OnboardingTopBarStatusOff), 12., MUTED)),
        };

        let mut choices = row().flex_wrap().gap(px(6.));
        for mode in Mode::ALL {
            let active = selected == mode;
            let label = if mode == Mode::Auto {
                tr(Msg::OnboardingAutoRecommended)
            } else {
                mode.label()
            };
            choices = choices.child(
                button(
                    format!("onboarding-top-bar-{mode:?}"),
                    label,
                    active,
                    c,
                    move |b, _, c| {
                        b.notice = top_bar::set_mode(mode, c)
                            .err()
                            .map_or_else(String::new, |e| {
                                let err_s = e.to_string();
                                fmt(Msg::SettingsSaveDisplayModeFailed, &[("err", &err_s)])
                            });
                    },
                )
                .h(px(34.))
                .border_color(rgb(if active { CONTROL_BORDER } else { LINE }))
                .aria_selected(active),
            );
        }

        let description = match selected {
            Mode::Off => tr(Msg::OnboardingTopBarOffDesc),
            Mode::Auto => tr(Msg::OnboardingAutoModeDesc),
            Mode::Capsule => tr(Msg::OnboardingCapsuleModeDesc),
            Mode::Menu => tr(Msg::OnboardingMenuBarModeDesc),
        };

        col()
            .p(px(if compact { 11. } else { 15. }))
            .gap(px(if compact { 6. } else { 11. }))
            .rounded(px(11.))
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(BG))
            .child(
                row()
                    .gap(px(8.))
                    .child(glyph("panel-top", ACCENT, 16.))
                    .child(settings::preference_title(
                        tr(Msg::OnboardingTopBarTaskStatus),
                        tr(Msg::OnboardingTopBarIntro),
                    )),
            )
            .child(preview)
            .child(choices)
            .child(txt(description, 12., SUB))
            .when(matches!(selected, Mode::Auto | Mode::Capsule), |card| {
                card.child(
                    row()
                        .pt(px(10.))
                        .border_t_1()
                        .border_color(rgb(LINE))
                        .gap(px(16.))
                        .child(settings::preference_title(
                            tr(Msg::SettingsExpandNotchHover),
                            tr(Msg::OnboardingHoverDesc),
                        ))
                        .child(settings::setting_switch(
                            "onboarding-top-bar-hover",
                            tr(Msg::SettingsExpandNotchHover),
                            hover,
                            c,
                            |b, _, c| {
                                b.notice = top_bar::set_hover(!top_bar::hover_enabled(), c)
                                    .err()
                                    .map_or_else(String::new, |e| {
                                        let err_s = e.to_string();
                                        fmt(Msg::SettingsSaveHoverFailed, &[("err", &err_s)])
                                    });
                            },
                        )),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{ONBOARDING_FILE, Step, mark_completed_in, should_show_with};

    #[test]
    fn launch_gate_respects_env_overrides_and_persisted_completion() {
        let dir = std::env::temp_dir().join(format!(
            "aitm-onboarding-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        assert!(should_show_with(None, None, Some(&dir)));
        assert!(!should_show_with(None, Some("1"), Some(&dir)));
        assert!(should_show_with(Some("1"), Some("1"), Some(&dir)));

        mark_completed_in(&dir).unwrap();
        assert!(dir.join(ONBOARDING_FILE).is_file());
        assert!(!should_show_with(None, None, Some(&dir)));
        assert!(should_show_with(Some("1"), None, Some(&dir)));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn step_navigation_walks_all_four_steps_cleanly() {
        assert_eq!(Step::Welcome.prev(), None);
        assert_eq!(Step::Welcome.next(), Some(Step::Sources));
        assert_eq!(Step::Sources.next(), Some(Step::Connect));
        assert_eq!(Step::Connect.next(), Some(Step::Finish));
        assert_eq!(Step::Finish.next(), None);
        assert_eq!(Step::Finish.prev(), Some(Step::Connect));
    }
}
