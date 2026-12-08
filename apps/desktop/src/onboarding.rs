use super::*;
use aitm::setup::ChromeHostStatus;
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
            Self::Welcome => t("소개", "Overview"),
            Self::Sources => t("환경", "Sources"),
            Self::Connect => t("연결 안내", "Connect"),
            Self::Finish => t("마무리", "Finish"),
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
    match loc {
        Locale::Ko => [
            PreviewRow {
                group: "응답 필요",
                icon: "circle-alert",
                color: AMBER,
                title: "로그인 오류 수정",
                source: "Claude Code",
                status: "승인 필요",
                metric: "71%",
                action: "상세 열기",
                summary: "대기 사유와 상위 세션을 확인한 뒤 선택한 작업의 상세나 원본을 엽니다.",
            },
            PreviewRow {
                group: "실행 중",
                icon: "activity",
                color: GREEN,
                title: "테스트 보강",
                source: "Codex",
                status: "응답 생성",
                metric: "42.6 tok/s",
                action: "흐름 보기",
                summary: "지금 응답 생성이나 도구 실행이 진행 중인 세션입니다. 실시간 출력 속도(TPS), 컨텍스트 점유율, 호출 흐름을 추적합니다.",
            },
            PreviewRow {
                group: "미확인 결과",
                icon: "inbox",
                color: BLUE,
                title: "문서 초안",
                source: "ChatGPT",
                status: "미확인 1건",
                metric: "미확인",
                action: "결과 보기",
                summary: "새 응답이 완료되어 아직 확인하지 않은 세션입니다. ‘결과 보기’로 확인 처리하거나 언제든 미확인으로 되돌릴 수 있습니다.",
            },
            PreviewRow {
                group: "관측 문제",
                icon: "unplug",
                color: RED,
                title: "경쟁 제품 조사",
                source: "Grok",
                status: "관측 끊김",
                metric: "공백 3분",
                action: "연결 확인",
                summary: "진행 중이던 작업의 연결이 끊겼거나 실패하면 완료로 오판하지 않고 공백 구간과 마지막 관측 근거를 그대로 표시합니다.",
            },
        ],
        Locale::En => [
            PreviewRow {
                group: "Needs Response",
                icon: "circle-alert",
                color: AMBER,
                title: "Fix login error",
                source: "Claude Code",
                status: "Approval needed",
                metric: "71%",
                action: "Open detail",
                summary: "Review the waiting reason and parent session, then open details or jump back to the original tab or terminal.",
            },
            PreviewRow {
                group: "Running",
                icon: "activity",
                color: GREEN,
                title: "Test hardening",
                source: "Codex",
                status: "Generating",
                metric: "42.6 tok/s",
                action: "View flow",
                summary: "Sessions actively generating output or running tools. Track live output rate (TPS), context usage, and execution flow.",
            },
            PreviewRow {
                group: "Unread Results",
                icon: "inbox",
                color: BLUE,
                title: "Draft docs",
                source: "ChatGPT",
                status: "1 unread",
                metric: "Unread",
                action: "View result",
                summary: "Completed responses you haven't reviewed yet. Acknowledge them from Session Detail or mark them unread again anytime.",
            },
            PreviewRow {
                group: "Observation Issues",
                icon: "unplug",
                color: RED,
                title: "Competitor analysis",
                source: "Grok",
                status: "Disconnected",
                metric: "3m gap",
                action: "Check link",
                summary: "When an active run disconnects or fails, AITM records the gap and last evidence instead of guessing it finished.",
            },
        ],
    }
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
            t("가이드 닫기", "Close guide")
        } else {
            t("나중에 하기", "Skip for now")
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
                txt(t("시작 가이드", "Getting Started"), 11.5, ACCENT)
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
                            t("로컬 연결 정상", "Local connected")
                        } else {
                            t("수집기 연결 대기", "Waiting for collector")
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
            stepper = stepper.child(
                control(
                    format!("onboarding-step-{}", candidate.number()),
                    if locale().is_en() {
                        format!("Step {} {}", candidate.number(), candidate.short_label())
                    } else {
                        format!("{}단계 {}", candidate.number(), candidate.short_label())
                    },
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
                    t("이전", "Back"),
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
                .child(t("이전", "Back")),
            );
        } else {
            footer = footer.child(txt(
                if locale().is_en() {
                    format!("Step {} of 4", step.number())
                } else {
                    format!("{} / 4 단계", step.number())
                },
                12.,
                MUTED,
            ));
        }

        footer = footer.child(div().flex_1());

        if let Some(next) = step.next() {
            footer = footer.child(
                control(
                    "onboarding-next",
                    t("다음", "Next"),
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
                .child(t("다음", "Next"))
                .child(glyph("arrow-right", TEXT, 14.)),
            );
        } else {
            footer = footer
                .child(
                    control(
                        "onboarding-usage",
                        t("토큰 사용량 먼저 보기", "View Token Usage"),
                        false,
                        c,
                        |b, _, _| b.finish_onboarding(Page::Usage),
                    )
                    .h(px(32.))
                    .px(px(12.))
                    .gap(px(6.))
                    .child(glyph("database", SUB, 14.))
                    .child(t("토큰 사용량 먼저 보기", "View Token Usage")),
                )
                .child(
                    control(
                        "onboarding-start",
                        t("모니터 시작하기", "Start Explorer"),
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
                    .child(t("모니터 시작하기", "Start Explorer")),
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
                    if locale().is_en() {
                        format!("Preview {}", item.group)
                    } else {
                        format!("{} 미리보기", item.group)
                    },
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
                .child(txt(t("세션", "Session"), 12., SUB).flex_1())
                .child(txt(t("도구", "Tool"), 12., SUB).w(px(115.)))
                .child(txt(t("상태", "Status"), 12., SUB).w(px(110.))),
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
                        .child(txt(t("인증 흐름 점검", "Auth flow audit"), 12., SUB))
                        .child(tag(t("하위 1", "Sub 1"), SUB)),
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
                    .child(tag(t("예시 세션", "Sample sessions"), SUB)),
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
                    .child(txt(active.metric, 11., MUTED))
                    .child(tag(active.action, ACCENT)),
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
            t("본문 미저장 · 로컬 전용", "Local-only · no content stored"),
            t(
                "프롬프트와 응답 본문은 저장하지 않고 상태, 시각, 수치와 관측 근거만 DB에 기록합니다.",
                "Only statuses, timestamps, numeric metrics, and evidence are written to SQLite—never prompts or responses.",
            ),
        ))
        .child(trust_card(
            "cpu",
            BLUE,
            t("추가 모델 호출 없음", "Zero extra model calls"),
            t(
                "별도 API 키나 모델 호출 없이 로컬 프로세스, 세션 파일, 확장 신호만 읽습니다.",
                "Reads local processes, session files, and extension signals with no API keys or extra inference.",
            ),
        ))
        .child(trust_card(
            "radio-tower",
            VIOLET,
            t("창을 닫아도 계속 관측", "Keeps observing in background"),
            t(
                "사용자 계정의 백그라운드 수집기가 관측을 이어가 창을 다시 열면 바로 보여줍니다.",
                "Your user-scoped background collector stays active so history is ready when you reopen AITM.",
            ),
        ));

        body.child(
            col()
                .gap(px(6.))
                .child(
                    txt(
                        t(
                            "실행 중인 AI 작업을 한눈에 관리하세요",
                            "Monitor all running AI tasks in one window",
                        ),
                        21.,
                        TEXT,
                    )
                    .font_weight(FontWeight::SEMIBOLD),
                )
                .child(txt(
                    t(
                        "브라우저 대화, 터미널 에이전트, 로컬 모델과 봇의 작업 상태를 한곳에 모읍니다. 아래 상태를 눌러 각 그룹의 역할을 확인해 보세요.",
                        "Track browser chats, terminal agents, local models, and bots together. Click any status below to preview how groups work.",
                    ),
                    13.,
                    SUB,
                )),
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

        let session_summary = if session_count > 0 {
            let names: Vec<_> = session_sources.iter().copied().take(3).collect();
            let extra = session_sources.len().saturating_sub(names.len());
            if locale().is_en() {
                if extra > 0 {
                    format!("{session_count} ({} +{extra})", names.join(" · "))
                } else {
                    format!("{session_count} ({})", names.join(" · "))
                }
            } else if extra > 0 {
                format!("{session_count}개 ({} 외 {extra}개)", names.join(" · "))
            } else {
                format!("{session_count}개 ({})", names.join(" · "))
            }
        } else {
            t(
                "세션 대기 중 · 도구 실행 시 자동 표시",
                "Waiting · appears automatically when tools run",
            )
            .into()
        };

        let tools_summary = if running_tools.is_empty() {
            t(
                "실행 중인 대상 프로세스 없음",
                "No target processes running",
            )
            .into()
        } else {
            let names: Vec<&str> = running_tools.iter().map(String::as_str).take(4).collect();
            let extra = running_tools.len().saturating_sub(names.len());
            if extra > 0 {
                if locale().is_en() {
                    format!("{} +{extra}", names.join(" · "))
                } else {
                    format!("{} 외 {extra}개", names.join(" · "))
                }
            } else {
                names.join(" · ")
            }
        };

        let (chrome_text, chrome_color) = match &self.chrome_host {
            ChromeHostStatus::Registered {
                binary_exists: true,
                ..
            } => (t("등록됨", "Registered"), GREEN),
            ChromeHostStatus::Registered {
                binary_exists: false,
                ..
            } => (t("재등록 필요", "Re-register"), AMBER),
            ChromeHostStatus::Invalid(_) => (t("확인 필요", "Check setup"), AMBER),
            ChromeHostStatus::NotRegistered => (t("미연결", "Not connected"), SUB),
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
                .child(txt(t("감지된 세션", "Detected sessions"), 11., MUTED))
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
                .child(txt(t("실행 중인 AI 도구", "Running AI tools"), 11., MUTED))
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
                .child(txt(
                    t("Chrome 네이티브 브리지", "Chrome native bridge"),
                    11.,
                    MUTED,
                ))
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
                        txt(t("실시간 환경 감지", "Live environment scan"), 14., TEXT)
                            .font_weight(FontWeight::SEMIBOLD)
                            .flex_1()
                            .min_w_0(),
                    )
                    .child(badge(
                        if collector_ok {
                            t("로컬 수집기 정상", "Collector ready")
                        } else {
                            t("수집기 연결 대기", "Waiting for collector")
                        },
                        if collector_ok { GREEN } else { AMBER },
                    ))
                    .child(button(
                        "onboarding-rescan",
                        t("다시 확인", "Refresh"),
                        false,
                        c,
                        |b, _, _| {
                            b.refresh_chrome_host();
                            b.notice = t(
                                "로컬 환경 상태를 다시 확인했습니다.",
                                "Refreshed local environment status.",
                            )
                            .into();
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
                                txt(
                                    t("로컬 코딩 에이전트 & IDE", "Local Coding Agents & IDEs"),
                                    14.,
                                    TEXT,
                                )
                                .font_weight(FontWeight::SEMIBOLD),
                            )
                            .child(badge(t("자동 감지", "Auto-discovered"), GREEN)),
                    )
                    .child(txt(
                        t(
                            "Codex · Antigravity · Claude Code · OpenCode · Hermes · Cursor · Gemini CLI · Copilot CLI 등",
                            "Codex · Antigravity · Claude Code · OpenCode · Hermes · Cursor · Gemini CLI · Copilot CLI & more",
                        ),
                        12.,
                        SUB,
                    ))
                    .child(txt(
                        t(
                            "별도 설정 없이 세션을 열면 약 8초 안에 모니터에 자동 표시됩니다.",
                            "No setup needed—sessions appear automatically within ~8 seconds of starting.",
                        ),
                        12.,
                        MUTED,
                    )),
            )
            .child(glyph("circle-check", GREEN, 18.));

        let chrome_selected = self.onboarding.want_chrome;
        let chrome_badge = if chrome_ready {
            badge(t("브리지 등록됨", "Bridge registered"), GREEN)
        } else if chrome_running {
            badge(
                t(
                    "Chrome 실행 감지 · 1회 연결",
                    "Chrome detected · 1-time setup",
                ),
                BLUE,
            )
        } else {
            badge(t("1회 연결 필요", "1-time setup"), BLUE)
        };
        let chrome_card = control(
            "onboarding-toggle-chrome",
            t("Chrome 웹 대화 연결 선택", "Select Chrome web chat setup"),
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
                            txt(t("Chrome 웹 대화", "Chrome Web Chats"), 14., TEXT)
                                .font_weight(FontWeight::SEMIBOLD),
                        )
                        .child(chrome_badge),
                )
                .child(txt(
                    t(
                        "ChatGPT · Claude · Gemini · Grok 웹 대화",
                        "ChatGPT · Claude · Gemini · Grok web chats",
                    ),
                    12.,
                    SUB,
                ))
                .child(txt(
                    if chrome_ready {
                        t(
                            "이미 브리지가 등록되어 있습니다. 확장 재등록이나 폴더 확인이 필요할 때 선택하세요.",
                            "Bridge is already registered. Select if you want to re-register or check the extension folder.",
                        )
                    } else {
                        t(
                            "다음 단계에서 확장 폴더를 로드하고 브리지를 한 번 등록하면 대화 탭과 완료 알림을 추적합니다.",
                            "Load the extension folder and register the bridge once in the next step to track chat tabs.",
                        )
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
                        t("선택됨", "Selected")
                    } else {
                        t("선택", "Select")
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
            t(
                "Claude Code 상세 Hook 및 CLI 봇 연결 선택",
                "Select Claude Code hooks & CLI/bot setup",
            ),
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
                            txt(
                                t(
                                    "Claude Code 상세 Hook · CLI · 봇",
                                    "Claude Code Hooks · CLI · Bots",
                                ),
                                14.,
                                TEXT,
                            )
                            .font_weight(FontWeight::SEMIBOLD),
                        )
                        .child(badge(t("선택 설정", "Optional"), VIOLET)),
                )
                .child(txt(
                    t(
                        "Claude Code 승인·도구 hook · OpenClaw Gateway · Orca · Ollama 스트림",
                        "Claude Code approval/tool hooks · OpenClaw Gateway · Orca · Ollama streams",
                    ),
                    12.,
                    SUB,
                ))
                .child(txt(
                    t(
                        "도구 호출·승인 대기 같은 세밀한 이벤트와 백그라운드 봇 상태를 함께 관측할 때 선택하세요.",
                        "Select to capture fine-grained tool/approval hooks and background bot status.",
                    ),
                    12.,
                    MUTED,
                )),
        )
        .child(
            row()
                .flex_none()
                .gap(px(5.))
                .child(txt(
                    if cli_selected {
                        t("선택됨", "Selected")
                    } else {
                        t("선택", "Select")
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
                    txt(
                        t(
                            "내 환경을 확인하고 연결할 도구를 고르세요",
                            "Review detected tools and pick optional connections",
                        ),
                        21.,
                        TEXT,
                    )
                    .font_weight(FontWeight::SEMIBOLD),
                )
                .child(txt(
                    t(
                        "로컬 에이전트는 별도 설정 없이 자동 감지됩니다. 추가로 연결할 웹 대화나 CLI hook이 있으면 선택하세요.",
                        "Local agents are auto-discovered without configuration. Choose any web chats or CLI hooks to connect.",
                    ),
                    13.,
                    SUB,
                )),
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
                        txt(
                            t("선택한 소스를 연결하세요", "Connect selected sources"),
                            21.,
                            TEXT,
                        )
                        .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(txt(
                        t(
                            "지금 바로 연결하거나 건너뛰고 나중에 설정 → 연결에서 언제든 이어서 진행할 수 있습니다.",
                            "Connect now or skip and complete setup anytime under Settings → Connections.",
                        ),
                        13.,
                        SUB,
                    )),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        control(
                            "onboarding-connect-chrome-tab",
                            t("Chrome 연결 안내 표시", "Toggle Chrome guide"),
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
                        .child(t("Chrome 웹 대화", "Chrome Web Chats")),
                    )
                    .child(
                        control(
                            "onboarding-connect-cli-tab",
                            t("CLI 및 봇 연결 안내 표시", "Toggle CLI & bot guide"),
                            want_cli,
                            c,
                            |b, _, _| b.onboarding.want_cli = !b.onboarding.want_cli,
                        )
                        .aria_selected(want_cli)
                        .px(px(10.))
                        .gap(px(6.))
                        .child(glyph("cable", if want_cli { VIOLET } else { MUTED }, 13.))
                        .child(t("Claude Code · CLI · 봇", "Claude Code · CLI · Bots")),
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
            let mut card = col()
                .p(px(16.))
                .gap(px(12.))
                .rounded(px(11.))
                .border_1()
                .border_color(rgb(LINE))
                .bg(rgb(SURFACE))
                .child(
                    row().gap(px(8.)).child(glyph("globe", BLUE, 16.)).child(
                        txt(
                            t("Chrome 웹 대화 연결", "Connect Chrome Web Chats"),
                            15.,
                            TEXT,
                        )
                        .font_weight(FontWeight::SEMIBOLD),
                    ),
                );
            card = match &self.setup {
                Some(files) => self.chrome_setup(files, card, c),
                None => card.child(txt(
                    t(
                        "연결 파일을 찾을 수 없습니다. 배포 ZIP을 한 폴더에 풀고 README.txt의 연결 절차를 확인하세요.",
                        "Setup files not found. Extract the release ZIP into one folder and follow README.txt.",
                    ),
                    13.,
                    AMBER,
                )),
            };
            body = body.child(card);
        }

        if want_cli {
            let mut card = col()
                .p(px(16.))
                .gap(px(12.))
                .rounded(px(11.))
                .border_1()
                .border_color(rgb(LINE))
                .bg(rgb(SURFACE))
                .child(
                    row().gap(px(8.)).child(glyph("cable", VIOLET, 16.)).child(
                        txt(
                            t(
                                "Claude Code / CLI · 봇 연결",
                                "Connect Claude Code / CLI & Bots",
                            ),
                            15.,
                            TEXT,
                        )
                        .font_weight(FontWeight::SEMIBOLD),
                    ),
                );
            card = match &self.setup {
                Some(files) => self.cli_setup(files, card, c),
                None => card.child(txt(
                    t(
                        "연결 파일을 찾을 수 없습니다. 배포 ZIP을 한 폴더에 풀고 README.txt의 연결 절차를 확인하세요.",
                        "Setup files not found. Extract the release ZIP into one folder and follow README.txt.",
                    ),
                    13.,
                    AMBER,
                )),
            };
            body = body.child(card);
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
                t("외 20+ 클라이언트", "+20 more clients"),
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
                                txt(
                                    t(
                                        "로컬 자동 감지 준비 완료",
                                        "Local auto-discovery is ready",
                                    ),
                                    15.,
                                    TEXT,
                                )
                                .font_weight(FontWeight::SEMIBOLD),
                            ),
                    )
                    .child(txt(
                        t(
                            "별도 설정 없이 아래 도구의 실행 중 세션을 자동으로 감지하고, 사용량 탭에서는 64개 클라이언트의 로컬 토큰·비용 기록을 읽습니다.",
                            "Running sessions from these tools are discovered automatically, and the Usage tab reads local token & cost history for 64 clients.",
                        ),
                        13.,
                        SUB,
                    ))
                    .child(chips)
                    .child(
                        row()
                            .flex_wrap()
                            .pt(px(4.))
                            .gap(px(8.))
                            .child(button(
                                "onboarding-add-chrome",
                                t("Chrome 연결 추가하기", "Add Chrome setup"),
                                false,
                                c,
                                |b, _, _| {
                                    b.onboarding.want_chrome = true;
                                    b.refresh_chrome_host();
                                },
                            ))
                            .child(button(
                                "onboarding-add-cli",
                                t("CLI · 봇 연결 추가하기", "Add CLI & bot setup"),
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
                    txt(
                        t("표시 방식을 정하고 시작하세요", "Choose display preferences and start"),
                        21.,
                        TEXT,
                    )
                    .font_weight(FontWeight::SEMIBOLD),
                )
                .child(txt(
                    t(
                        "모니터 창을 닫아도 작업을 놓치지 않도록 표시 방식을 고르고, 핵심 단축키만 확인하면 바로 시작할 수 있습니다.",
                        "Pick how AITM stays visible after closing the window, review key shortcuts, and jump in.",
                    ),
                    13.,
                    SUB,
                )),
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
                            txt(t("확인 필요 목록", "Needs Attention list"), 13., TEXT)
                                .font_weight(FontWeight::SEMIBOLD),
                        )
                        .child(tag("⌃⌥⌘A", ACCENT))
                        .child(div().flex_1())
                        .child(button(
                            "onboarding-attention",
                            t("확인 필요 목록 열어보기", "Try Needs Attention"),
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
                t("움직임 줄이기", "Reduce Motion"),
                t(
                    "시간축의 부드러운 이동과 패널 전환 애니메이션을 줄입니다.",
                    "Reduce timeline camera motion and panel transition animations.",
                ),
            ))
            .child(settings::setting_switch(
                "onboarding-reduced",
                t("움직임 줄이기", "Reduce Motion"),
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
            t("빠른 검색", "Quick Search"),
            t(
                "세션·프로젝트·모델을 검색하고 ↓로 이동합니다.",
                "Search sessions, projects, or models and press ↓ to select.",
            ),
        ))
        .child(shortcut_card(
            "Enter / ⇧Enter",
            t("상세 · 실행 흐름", "Detail & Flow"),
            t(
                "Enter로 상세, Shift+Enter로 호출 그래프를 엽니다.",
                "Press Enter for Session Detail, or Shift+Enter for Execution Flow.",
            ),
        ))
        .when(self.timeline, |shortcuts| {
            shortcuts.child(shortcut_card(
                "N / + −",
                t("시간축 탐색", "Timeline Navigation"),
                t(
                    "과거 구간을 살핀 뒤 N으로 실시간 추적에 복귀합니다.",
                    "Zoom and pan history, then press N to jump back to live tracking.",
                ),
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
            .child(txt(t("준비 상태", "Readiness"), 12., MUTED).mr(px(4.)))
            .child(badge(
                if self.status.is_none() {
                    t("수집기 정상", "Collector ready")
                } else {
                    t("수집기 대기", "Collector pending")
                },
                if self.status.is_none() { GREEN } else { AMBER },
            ))
            .child(badge(
                if self.data.sessions.is_empty() {
                    t("로컬 자동 감지 대기", "Waiting for local sessions").into()
                } else if locale().is_en() {
                    format!("{} sessions detected", self.data.sessions.len())
                } else {
                    format!("감지된 세션 {}개", self.data.sessions.len())
                },
                if self.data.sessions.is_empty() {
                    BLUE
                } else {
                    GREEN
                },
            ))
            .child(badge(
                if self.chrome_host.is_ready() {
                    t("Chrome 브리지 등록됨", "Chrome bridge registered")
                } else {
                    t(
                        "Chrome 미연결 · 나중에 설정 가능",
                        "Chrome not connected · configure later",
                    )
                },
                if self.chrome_host.is_ready() {
                    GREEN
                } else {
                    MUTED
                },
            ));
        #[cfg(target_os = "macos")]
        let summary = {
            let mode = top_bar::mode();
            summary.child(badge(
                format!("{}: {}", t("상단 상태", "Top bar"), mode.label()),
                if mode.enabled() { VIOLET } else { MUTED },
            ))
        };

        body.child(reduced_card)
            .child(
                col()
                    .gap(px(8.))
                    .child(
                        row().gap(px(6.)).child(glyph("keyboard", SUB, 14.)).child(
                            txt(t("핵심 단축키", "Key Shortcuts"), 13., TEXT)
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
                            txt(t("실행 중", "Running"), 11., GREEN)
                                .font_weight(FontWeight::MEDIUM),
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
                            txt(t("실행 중 2", "Running 2"), 11., GREEN)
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
                .child(txt(
                    t("상단 상태 표시가 꺼져 있습니다.", "Top-bar status is off."),
                    12.,
                    MUTED,
                )),
        };

        let mut choices = row().flex_wrap().gap(px(6.));
        for mode in Mode::ALL {
            let active = selected == mode;
            let label = if mode == Mode::Auto {
                t("자동 (권장)", "Auto (Recommended)")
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
                                if locale().is_en() {
                                    format!("Could not save display mode. {e}")
                                } else {
                                    format!("표시 방식을 저장하지 못했습니다. {e}")
                                }
                            });
                    },
                )
                .h(px(34.))
                .border_color(rgb(if active { CONTROL_BORDER } else { LINE }))
                .aria_selected(active),
            );
        }

        let description = match selected {
            Mode::Off => t(
                "상단 패널은 표시하지 않으며 전역 확인 목록은 따로 열 수 있습니다.",
                "No top-bar panel; the global attention shortcut still works independently.",
            ),
            Mode::Auto => t(
                "노치가 있는 MacBook에서는 노치 양옆에, 외장 화면에서는 메뉴 막대에 표시합니다.",
                "Shows beside the notch on MacBook screens and in the menu bar on external displays.",
            ),
            Mode::Capsule => t(
                "주 화면 상단 안전 영역 아래에 독립된 플로팅 캡슐을 표시합니다.",
                "Shows a standalone floating capsule below the primary screen's top edge.",
            ),
            Mode::Menu => t(
                "메뉴 막대 AITM 아이콘을 눌러 작업 상태 패널을 엽니다.",
                "Click the AITM icon in the menu bar to open the task status panel.",
            ),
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
                        t("화면 상단 작업 상태", "Top-bar Task Status"),
                        t(
                            "창을 닫아도 실행 중인 세션을 표시할 위치입니다. 세부 옵션은 설정 → 상단 바에서 바꿀 수 있습니다.",
                            "Where running sessions stay visible after closing the window. Customize more under Settings → Top Bar.",
                        ),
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
                            t("마우스 호버로 펼치기", "Expand notch on hover"),
                            t(
                                "노치 양옆이나 플로팅 캡슐에 마우스를 올리면 실행 중 세션 목록을 자동으로 펼칩니다.",
                                "Automatically expand running sessions when hovering beside the notch or over the capsule.",
                            ),
                        ))
                        .child(settings::setting_switch(
                            "onboarding-top-bar-hover",
                            t("마우스 호버로 펼치기", "Expand notch on hover"),
                            hover,
                            c,
                            |b, _, c| {
                                b.notice = top_bar::set_hover(!top_bar::hover_enabled(), c)
                                    .err()
                                    .map_or_else(String::new, |e| {
                                        if locale().is_en() {
                                            format!("Could not save hover setting. {e}")
                                        } else {
                                            format!("펼치기 설정을 저장하지 못했습니다. {e}")
                                        }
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
