use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SettingsSection {
    General,
    #[cfg(target_os = "macos")]
    TopBar,
    Connections,
    Observation,
}

impl SettingsSection {
    #[cfg(target_os = "macos")]
    const ALL: [Self; 4] = [
        Self::General,
        Self::TopBar,
        Self::Connections,
        Self::Observation,
    ];
    #[cfg(not(target_os = "macos"))]
    const ALL: [Self; 3] = [Self::General, Self::Connections, Self::Observation];

    fn name(self) -> &'static str {
        match self {
            Self::General => t("일반", "General"),
            #[cfg(target_os = "macos")]
            Self::TopBar => t("상단 바", "Top Bar"),
            Self::Connections => t("연결", "Connections"),
            Self::Observation => t("관측 · Doctor", "Observation · Doctor"),
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::General => "sliders-horizontal",
            #[cfg(target_os = "macos")]
            Self::TopBar => "panel-top",
            Self::Connections => "cable",
            Self::Observation => "radio-tower",
        }
    }

    fn scroll_id(self) -> &'static str {
        match self {
            Self::General => "settings-general",
            #[cfg(target_os = "macos")]
            Self::TopBar => "settings-top-bar",
            Self::Connections => "settings-connections",
            Self::Observation => "settings-observation",
        }
    }
}

fn source_guide(source: &str) -> Option<&'static str> {
    match source.split(" · ").next()? {
        "ChatGPT" | "Gemini" | "Claude" | "Grok" => Some("chrome"),
        "Claude Code" | "OpenClaw" => Some("cli"),
        _ => None,
    }
}

pub(super) fn preference_title(label: &'static str, description: &'static str) -> Div {
    col()
        .flex_1()
        .gap(px(2.))
        .child(txt(label, 13., TEXT).font_weight(FontWeight::SEMIBOLD))
        .child(txt(description, 12., SUB).whitespace_normal())
}

pub(super) fn setting_switch(
    id: &'static str,
    label: &'static str,
    on: bool,
    c: &Context<Board>,
    update: impl Fn(&mut Board, &mut Window, &mut Context<Board>) + 'static,
) -> Control {
    control(id, label, on, c, update)
        .role(Role::CheckBox)
        .aria_toggled(if on { Toggled::True } else { Toggled::False })
        .h(px(density::CONTROL_H))
        .gap(px(6.))
        .px(px(7.))
        .child(txt(
            if on { t("켬", "On") } else { t("끔", "Off") },
            11.5,
            SUB,
        ))
        .child(
            row()
                .w(px(30.))
                .h(px(16.))
                .px(px(2.5))
                .when(on, |r| r.justify_end())
                .bg(rgb(if on { ACCENT } else { CONTROL_BORDER }))
                .rounded_full()
                .child(
                    div()
                        .size(px(11.))
                        .bg(rgb(if on { BG } else { TEXT }))
                        .rounded_full(),
                ),
        )
}

const TIMELINE_SETTING: &str = "show-timeline";
const HIDE_PROMPTS_SETTING: &str = "hide-prompt-preview";
const HIDE_TOOL_TARGETS_SETTING: &str = "hide-tool-targets";

pub(super) fn timeline_enabled() -> bool {
    aitm::ipc::dir().is_ok_and(|dir| dir.join(TIMELINE_SETTING).is_file())
}

pub(super) fn prompts_enabled() -> bool {
    !aitm::ipc::dir().is_ok_and(|dir| dir.join(HIDE_PROMPTS_SETTING).is_file())
}

pub(super) fn tool_targets_enabled() -> bool {
    aitm::ipc::dir().map_or(true, |dir| tool_targets_enabled_in(&dir))
}

pub(super) fn tool_targets_enabled_in(dir: &std::path::Path) -> bool {
    !dir.join(HIDE_TOOL_TARGETS_SETTING).is_file()
}

pub(super) fn save_toggle_in(dir: &std::path::Path, name: &str, on: bool) -> std::io::Result<()> {
    let path = dir.join(name);
    if on {
        std::fs::create_dir_all(dir)?;
        std::fs::write(path, b"1")
    } else {
        match std::fs::remove_file(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

pub(super) fn save_toggle(name: &str, on: bool) -> std::io::Result<()> {
    let dir = aitm::ipc::dir().map_err(std::io::Error::other)?;
    save_toggle_in(&dir, name, on)
}

#[cfg(test)]
pub(super) fn save_tool_targets_in(dir: &std::path::Path, on: bool) -> std::io::Result<()> {
    save_toggle_in(dir, HIDE_TOOL_TARGETS_SETTING, !on)
}

impl Board {
    pub(super) fn set_reduced_motion(&mut self, on: bool, c: &App) {
        match save_toggle("reduce-motion", on) {
            Ok(()) => {
                self.reduced = on;
                self.notice.clear();
                #[cfg(target_os = "macos")]
                top_bar::set_reduced(on, c);
                #[cfg(not(target_os = "macos"))]
                let _ = c;
            }
            Err(e) => {
                self.notice = if locale().is_en() {
                    format!("Could not save motion setting. {e}")
                } else {
                    format!("움직임 설정을 저장하지 못했습니다. {e}")
                }
            }
        }
    }

    pub(super) fn set_timeline(&mut self, on: bool) {
        match save_toggle(TIMELINE_SETTING, on) {
            Ok(()) => {
                if self.timeline != on {
                    self.camera = Default::default();
                }
                self.timeline = on;
                self.notice.clear();
            }
            Err(e) => {
                self.notice = if locale().is_en() {
                    format!("Could not save timeline setting. {e}")
                } else {
                    format!("타임라인 설정을 저장하지 못했습니다. {e}")
                }
            }
        }
    }

    pub(super) fn set_show_prompts(&mut self, on: bool) {
        match save_toggle(HIDE_PROMPTS_SETTING, !on) {
            Ok(()) => {
                self.show_prompts = on;
                if !on {
                    self.chrome_prompt = None;
                }
                self.notice.clear();
            }
            Err(e) => {
                self.notice = if locale().is_en() {
                    format!("Could not save prompt preview setting. {e}")
                } else {
                    format!("프롬프트 표시 설정을 저장하지 못했습니다. {e}")
                }
            }
        }
    }

    pub(super) fn set_show_tool_targets(&mut self, on: bool) {
        match save_toggle(HIDE_TOOL_TARGETS_SETTING, !on) {
            Ok(()) => {
                self.show_tool_targets = on;
                self.notice.clear();
            }
            Err(e) => {
                self.notice = if locale().is_en() {
                    format!("Could not save tool argument summary setting. {e}")
                } else {
                    format!("도구 인자 요약 표시 설정을 저장하지 못했습니다. {e}")
                }
            }
        }
    }

    pub(super) fn open_settings(&mut self, section: SettingsSection) {
        self.go(Page::Settings);
        self.settings_section = section;
        if section == SettingsSection::Connections {
            self.refresh_chrome_host();
        }
    }

    fn settings_navigation(&self, compact: bool, c: &Context<Self>) -> Div {
        let mut nav = if compact {
            row().p(px(6.)).gap(px(4.)).border_b_1()
        } else {
            col()
                .w(px(if locale().is_en() {
                    204.
                } else {
                    density::SETTINGS_NAV_W
                }))
                .p(px(8.))
                .gap(px(2.))
                .border_r_1()
        }
        .flex_none()
        .bg(rgb(BG))
        .border_color(rgb(LINE));
        for section in SettingsSection::ALL {
            let selected = self.settings_section == section;
            let show_update_dot =
                section == SettingsSection::General && self.update_status.has_available_update();
            let show_issue_dot = section == SettingsSection::Observation
                && (self.status.is_some()
                    || self
                        .data
                        .sessions
                        .iter()
                        .any(|s| s.has_unacknowledged_issue()));
            let nav_dot = if show_update_dot {
                Some(ACCENT)
            } else if show_issue_dot {
                Some(RED)
            } else {
                None
            };
            nav = nav.child(
                control(
                    format!("settings-{}", section.name()),
                    section.name(),
                    selected,
                    c,
                    move |b, _, c| {
                        if b.settings_section != section {
                            b.settings_section = section;
                            if section == SettingsSection::Connections {
                                b.refresh_chrome_host();
                            } else if section == SettingsSection::Observation {
                                b.run_doctor(None, c);
                            }
                            b.notice.clear();
                        }
                    },
                )
                .aria_selected(selected)
                .when(compact, |tab| tab.flex_1().justify_center())
                .when(!compact, |tab| tab.w_full())
                .h(px(density::SETTINGS_NAV_ITEM_H))
                .px(px(10.))
                .gap(px(5.))
                .text_size(px(12.5))
                .bg(rgb(if selected { RAISED } else { BG }))
                .border_color(rgb(if selected { LINE } else { BG }))
                .child(glyph(
                    section.icon(),
                    if selected { VIOLET } else { SUB },
                    14.5,
                ))
                .child(section.name())
                .when(nav_dot.is_some() && !compact, |tab| {
                    tab.child(div().flex_1())
                })
                .when_some(nav_dot, |tab, color| tab.child(dot(color))),
            );
        }
        nav
    }

    fn settings_route(&self, c: &Context<Self>) -> Option<Div> {
        let src = self.connection_source.as_deref()?;
        if self.settings_section == SettingsSection::General {
            return None;
        }
        #[cfg(target_os = "macos")]
        if self.settings_section == SettingsSection::TopBar {
            return None;
        }
        let mut route = row().flex_wrap().child(button(
            "back-monitor",
            format!("‹  {}", Page::Monitor.name()),
            false,
            c,
            |b, _, _| b.back_from_doctor(),
        ));
        if self.settings_section == SettingsSection::Observation {
            route = route.child(button(
                "all",
                t("모든 소스 보기", "Show all sources"),
                false,
                c,
                |b, w, c| {
                    b.connection_source = None;
                    b.clear_doctor();
                    b.observation_search
                        .update(c, |input, c| input.set_value("", w, c));
                    b.notice.clear();
                    b.run_doctor(None, c);
                },
            ));
            if let Some(guide) = source_guide(src) {
                route = route.child(button(
                    "show-connection-guide",
                    t("연결 방법 보기", "View connection guide"),
                    false,
                    c,
                    move |b, _, _| {
                        b.settings_section = SettingsSection::Connections;
                        b.expanded.insert(guide.into());
                        b.notice.clear();
                    },
                ));
            }
        }
        Some(route)
    }

    pub(super) fn settings(&self, compact: bool, c: &Context<Self>) -> Div {
        let section = self.settings_section;
        let padding = px(if compact { 14. } else { 20. });
        let header = col()
            .gap(px(6.))
            .flex_none()
            .px(padding)
            .py(px(12.))
            .border_b_1()
            .border_color(rgb(LINE))
            .children(self.settings_route(c))
            .child(txt(section.name(), 17., TEXT).font_weight(FontWeight::SEMIBOLD))
            .when(!self.notice.is_empty(), |header| {
                header.child(
                    txt(self.notice.clone(), 12., TEXT)
                        .px(px(9.))
                        .py(px(5.))
                        .bg(rgb(RAISED))
                        .rounded(px(6.)),
                )
            });
        let compact_list = matches!(section, SettingsSection::General) || {
            #[cfg(target_os = "macos")]
            {
                section == SettingsSection::TopBar
            }
            #[cfg(not(target_os = "macos"))]
            {
                false
            }
        };
        let body = if compact_list {
            col().w_full().px(padding).pt(px(6.)).pb(px(16.)).gap_0()
        } else {
            col()
                .w_full()
                .px(padding)
                .pt(px(10.))
                .pb(px(16.))
                .gap(px(density::CARD_GAP))
        };
        let body = match section {
            SettingsSection::General => self.general_settings(body, c),
            #[cfg(target_os = "macos")]
            SettingsSection::TopBar => self.top_bar_settings(body, compact, c),
            SettingsSection::Connections => self.connection_settings(body, c),
            SettingsSection::Observation => self.observation_settings(body, c),
        };
        let content = col().flex_1().child(header).child(
            scroll(section.scroll_id(), body)
                .when(section == SettingsSection::Observation, |view| {
                    view.track_scroll(&self.doctor.scroll)
                }),
        );
        let layout = if compact {
            col()
        } else {
            row().items_stretch().gap_0()
        };
        panel().flex_1().max_w(px(1050.)).mx_auto().child(
            layout
                .flex_1()
                .min_h_0()
                .child(self.settings_navigation(compact, c))
                .child(content),
        )
    }

    fn general_settings(&self, body: Div, c: &Context<Self>) -> Div {
        let prioritize_update = self.update_status.has_available_update();
        let body = if prioritize_update {
            body.child(
                self.update_settings(c)
                    .border_b_1()
                    .border_color(rgb(BORDER_SUBTLE)),
            )
        } else {
            body
        };
        let active_locale = locale();
        let mut locale_choices = row().flex_wrap().gap(px(5.));
        for candidate in Locale::ALL {
            let label = match candidate {
                Locale::Ko => active_locale.pick("한국어", "Korean"),
                Locale::En => "English",
            };
            locale_choices = locale_choices.child(
                button(
                    format!("locale-{}", candidate.code()),
                    label,
                    active_locale == candidate,
                    c,
                    move |b, w, c| b.set_locale(candidate, w, c),
                )
                .h(px(density::CONTROL_H))
                .aria_selected(active_locale == candidate),
            );
        }
        let body = body
            .child(
                row()
                    .py(px(9.))
                    .gap(px(16.))
                    .border_b_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .child(preference_title(
                        t("언어", "Language"),
                        t(
                            "앱 표시 언어를 선택합니다. AITM_LOCALE 환경 변수가 설정된 경우 시작 시 해당 언어가 우선 적용됩니다.",
                            "Choose the display language. AITM_LOCALE takes precedence at startup when set.",
                        ),
                    ))
                    .child(locale_choices),
            )
            .child(
                row()
                    .py(px(9.))
                    .gap(px(16.))
                    .border_b_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .child(preference_title(
                        t("타임라인 표시", "Show Timeline"),
                        t(
                            "모니터에 세션별 활동 막대와 시간 탐색 도구를 표시합니다.",
                            "Display per-session activity bars and time navigation controls in Explorer.",
                        ),
                    ))
                    .child(setting_switch(
                        "show-timeline",
                        t("타임라인 표시", "Show Timeline"),
                        self.timeline,
                        c,
                        |b, _, _| b.set_timeline(!b.timeline),
                    )),
            )
            .child(
                row()
                    .py(px(9.))
                    .gap(px(16.))
                    .border_b_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .child(preference_title(
                        t("마지막 프롬프트 표시", "Show Last Prompt"),
                        t(
                            "세션 목록과 상세에 각 세션의 마지막 사용자 프롬프트를 작게 표시합니다. 본문은 메모리에만 유지합니다.",
                            "Show each session's latest user prompt in the list and detail panel. Prompt text stays in memory only.",
                        ),
                    ))
                    .child(setting_switch(
                        "show-prompts",
                        t("마지막 프롬프트 표시", "Show Last Prompt"),
                        self.show_prompts,
                        c,
                        |b, _, _| b.set_show_prompts(!b.show_prompts),
                    )),
            )
            .child(
                row()
                    .py(px(9.))
                    .gap(px(16.))
                    .border_b_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .child(preference_title(
                        t("도구 인자 요약 표시", "Show tool argument summaries"),
                        t(
                            "툴콜 목록과 상세에 민감 정보가 마스킹된 1줄 대상 요약을 표시합니다. 끄면 도구 이름·상태·소요 시간만 표시합니다.",
                            "Show secret-redacted 1-line target summaries in tool call lists and details. Turn off to show tool names, statuses, and durations only.",
                        ),
                    ))
                    .child(setting_switch(
                        "show-tool-targets",
                        t("도구 인자 요약 표시", "Show tool argument summaries"),
                        self.show_tool_targets,
                        c,
                        |b, _, _| b.set_show_tool_targets(!b.show_tool_targets),
                    )),
            )
            .child(
                row()
                    .py(px(9.))
                    .gap(px(16.))
                    .border_b_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .child(preference_title(
                        t("움직임 줄이기", "Reduce Motion"),
                        t(
                            "시간축의 이동과 패널 전환 효과를 줄입니다.",
                            "Reduce timeline camera motion and panel transitions.",
                        ),
                    ))
                    .child(setting_switch(
                        "reduced",
                        t("움직임 줄이기", "Reduce Motion"),
                        self.reduced,
                        c,
                        |b, _, c| {
                            let on = !b.reduced;
                            b.set_reduced_motion(on, c);
                        },
                    )),
            );
        #[cfg(target_os = "macos")]
        let body = body.child(
            row()
                .py(px(9.))
                .gap(px(16.))
                .border_b_1()
                .border_color(rgb(BORDER_SUBTLE))
                .child(
                    preference_title(
                        t("확인 필요 전역 단축키", "Global Attention Shortcut"),
                        t(
                            "⌃⌥⌘A로 확인이 필요한 세션을 엽니다. 창을 닫아도 사용할 수 있습니다.",
                            "Press ⌃⌥⌘A to open sessions needing attention, even when the window is closed.",
                        ),
                    )
                    .children(
                        attention::registration_error().map(|error| txt(error, 11.5, AMBER)),
                    ),
                )
                .child(setting_switch(
                    "attention-hotkey",
                    t("확인 필요 전역 단축키", "Global Attention Shortcut"),
                    attention::registered(),
                    c,
                    |b, _, _| {
                        b.notice = attention::set_enabled(!attention::registered())
                            .err()
                            .unwrap_or_default();
                    },
                ))
                .child(button(
                    "open-attention",
                    t("목록 열기", "Open list"),
                    false,
                    c,
                    |_, _, c| {
                        c.defer(attention::show);
                    },
                )),
        );
        body.child(
            row()
                .py(px(9.))
                .gap(px(16.))
                .when(!prioritize_update, |r| {
                    r.border_b_1().border_color(rgb(BORDER_SUBTLE))
                })
                .child(preference_title(
                    t("시작 가이드", "Getting Started"),
                    t(
                        "상태 그룹 안내, 연결 절차, 상단 표시 방식과 핵심 단축키를 다시 확인합니다.",
                        "Revisit status groups, connection guides, top-bar modes, and key shortcuts.",
                    ),
                ))
                .child(button(
                    "reopen-onboarding",
                    t("시작 가이드 열기", "Open guide"),
                    false,
                    c,
                    |b, _, _| b.open_onboarding(true),
                )),
        )
        .when(!prioritize_update, |body| body.child(self.update_settings(c)))
    }

    fn update_settings(&self, c: &Context<Self>) -> Div {
        use update::Status;

        let en = locale().is_en();
        let status = &self.update_status;
        let busy = status.is_busy();
        let has_update = status.has_available_update();
        let installable = (!busy).then(|| status.installable_update()).flatten();
        let release_url = status.release_url().to_owned();

        let (icon, icon_color, badge): (&'static str, u32, Option<(String, u32)>) = match status {
            Status::Idle => ("package", SUB, None),
            Status::Checking { .. } => (
                "refresh-cw",
                BLUE,
                Some((t("확인 중", "Checking").into(), BLUE)),
            ),
            Status::UpToDate { .. } => (
                "circle-check",
                GREEN,
                Some((t("최신 버전", "Up to date").into(), GREEN)),
            ),
            Status::Available(u) => (
                "download",
                ACCENT,
                Some((
                    if en {
                        format!("v{} available", u.latest_version)
                    } else {
                        format!("v{} 사용 가능", u.latest_version)
                    },
                    ACCENT,
                )),
            ),
            Status::Downloading { update: u, .. } => (
                "download",
                ACCENT,
                Some((
                    if en {
                        format!("Downloading v{}", u.latest_version)
                    } else {
                        format!("v{} 다운로드 중", u.latest_version)
                    },
                    BLUE,
                )),
            ),
            Status::Verifying { update: u } => (
                "shield-check",
                BLUE,
                Some((
                    if en {
                        format!("Verifying v{}", u.latest_version)
                    } else {
                        format!("v{} 검증 중", u.latest_version)
                    },
                    BLUE,
                )),
            ),
            Status::Extracting { update: u } => (
                "package",
                BLUE,
                Some((
                    if en {
                        format!("Preparing v{}", u.latest_version)
                    } else {
                        format!("v{} 준비 중", u.latest_version)
                    },
                    BLUE,
                )),
            ),
            Status::Installing { update: u } => (
                "download",
                GREEN,
                Some((
                    if en {
                        format!("Applying v{}", u.latest_version)
                    } else {
                        format!("v{} 적용 중", u.latest_version)
                    },
                    GREEN,
                )),
            ),
            Status::Error {
                available: Some(u), ..
            } => (
                "circle-alert",
                AMBER,
                Some((
                    if en {
                        format!("v{} available", u.latest_version)
                    } else {
                        format!("v{} 사용 가능", u.latest_version)
                    },
                    AMBER,
                )),
            ),
            Status::Error {
                available: None, ..
            } => (
                "circle-alert",
                AMBER,
                Some((t("확인 실패", "Check failed").into(), AMBER)),
            ),
        };

        let mut actions = row().flex_wrap().max_w_full().gap(px(6.));
        if let Some(installable) = installable {
            actions = actions.child(
                button(
                    "update-install",
                    update::settings_install_cta(&installable.install_target),
                    true,
                    c,
                    |b, _, c| b.start_self_update(c),
                )
                .border_color(rgb(GREEN))
                .bg(wash(GREEN))
                .text_color(rgb(TEXT)),
            );
        }
        if !matches!(
            status,
            Status::Downloading { .. }
                | Status::Verifying { .. }
                | Status::Extracting { .. }
                | Status::Installing { .. }
        ) {
            actions = actions.child(button(
                "update-check",
                if matches!(status, Status::Checking { .. }) {
                    t("확인 중…", "Checking…")
                } else {
                    t("업데이트 확인", "Check for updates")
                },
                false,
                c,
                |b, _, c| b.check_for_updates(c),
            ));
        }
        actions = actions.child(button(
            "update-open-release",
            t("릴리즈 페이지 열기", "Open release page"),
            false,
            c,
            move |b, _, _| b.open_release_page(release_url.clone()),
        ));

        let mut card = col()
            .p(px(11.))
            .gap(px(8.))
            .rounded(px(density::CARD_RADIUS))
            .border_1()
            .border_color(rgb(if has_update { CONTROL_BORDER } else { LINE }))
            .bg(rgb(BG))
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        row()
                            .flex_wrap()
                            .max_w_full()
                            .gap(px(6.))
                            .child(glyph(icon, icon_color, 14.5))
                            .child(
                                txt(t("업데이트", "Updates"), 13., TEXT)
                                    .font_weight(FontWeight::SEMIBOLD),
                            )
                            .child(tag(
                                format!("{} v{}", t("현재", "Current"), env!("CARGO_PKG_VERSION")),
                                SUB,
                            ))
                            .children(badge.map(|(label, color)| tag(label, color))),
                    )
                    .child(actions),
            );

        match status {
            Status::Idle => {
                card = card.child(
                    txt(
                        t(
                            "GitHub 최신 릴리즈를 확인해 새 버전이 있으면 안전하게 업데이트할 수 있습니다.",
                            "Check the latest GitHub release to update safely when a new version is available.",
                        ),
                        13.,
                        SUB,
                    )
                    .whitespace_normal(),
                );
            }
            Status::Checking { .. } => {
                card = card.child(
                    txt(
                        t(
                            "GitHub 최신 릴리즈를 확인하는 중입니다…",
                            "Checking latest GitHub release…",
                        ),
                        13.,
                        SUB,
                    )
                    .whitespace_normal(),
                );
            }
            Status::UpToDate {
                checked_at,
                latest_tag,
            } => {
                card = card.child(
                    txt(
                        if en {
                            format!(
                                "Up to date. Checked {} · Latest release {latest_tag}",
                                clock(*checked_at)
                            )
                        } else {
                            format!(
                                "최신 버전입니다. 최근 확인 {} · 최신 릴리즈 {latest_tag}",
                                clock(*checked_at)
                            )
                        },
                        13.,
                        SUB,
                    )
                    .whitespace_normal(),
                );
            }
            Status::Available(u) => {
                let mut headline = if en {
                    format!("New version v{} available", u.latest_version)
                } else {
                    format!("새 버전 v{} 사용 가능", u.latest_version)
                };
                if let Some(date) = &u.published_at {
                    headline.push_str(&format!(" · {date}"));
                }
                if let Some(asset) = &u.asset {
                    if let Some(size) = asset.size {
                        headline.push_str(&format!(
                            " · {} ({})",
                            asset.name,
                            update::asset_size_label(size)
                        ));
                    } else {
                        headline.push_str(&format!(" · {}", asset.name));
                    }
                }
                card = card.child(
                    txt(headline, 13., TEXT)
                        .font_weight(FontWeight::SEMIBOLD)
                        .whitespace_normal(),
                );
                if !u.notes.is_empty() {
                    card = card.child(
                        col()
                            .gap(px(4.))
                            .px(px(11.))
                            .py(px(9.))
                            .rounded(px(7.))
                            .bg(rgb(SURFACE))
                            .border_1()
                            .border_color(rgb(LINE))
                            .child(
                                txt(t("릴리즈 노트 요약", "Release notes"), 12., MUTED)
                                    .font_weight(FontWeight::SEMIBOLD),
                            )
                            .child(txt(u.notes.clone(), 12., SUB).whitespace_normal())
                            .when(u.notes_truncated, |notes| {
                                notes.child(txt(
                                    t(
                                        "전체 변경 내역은 릴리즈 페이지에서 확인하세요.",
                                        "View the full changelog on the release page.",
                                    ),
                                    11.,
                                    MUTED,
                                ))
                            }),
                    );
                }
                if let Some(reason) = u.install_target.unsupported_reason() {
                    card = card.child(
                        row()
                            .items_start()
                            .gap(px(6.))
                            .child(glyph("circle-alert", AMBER, 14.))
                            .child(
                                txt(reason.message(), 12., AMBER)
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_normal(),
                            ),
                    );
                } else if u.asset.is_none() {
                    let expected = update::Platform::current()
                        .expected_asset_name()
                        .unwrap_or_else(|| t("플랫폼 패키지", "platform package"));
                    card = card.child(
                        row()
                            .items_start()
                            .gap(px(6.))
                            .child(glyph("circle-alert", AMBER, 14.))
                            .child(
                                txt(
                                    if en {
                                        format!(
                                            "This release does not include an automatic update package ({expected}) for this platform. Download it from the release page."
                                        )
                                    } else {
                                        format!(
                                            "이 릴리즈에 현재 플랫폼용 자동 업데이트 파일({expected})이 없습니다. 릴리즈 페이지에서 직접 받아 주세요."
                                        )
                                    },
                                    12.,
                                    AMBER,
                                )
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal(),
                            ),
                    );
                } else {
                    let integrity_note = update::settings_install_caption(u);
                    card = card.child(
                        row()
                            .items_start()
                            .gap(px(6.))
                            .child(glyph("shield-check", GREEN, 14.))
                            .child(
                                txt(integrity_note, 12., SUB)
                                    .flex_1()
                                    .min_w_0()
                                    .whitespace_normal(),
                            ),
                    );
                }
            }
            Status::Downloading {
                downloaded, total, ..
            } => {
                card = card.child(
                    txt(
                        update::download_progress_label(*downloaded, *total),
                        13.,
                        TEXT,
                    )
                    .whitespace_normal(),
                );
                if let Some(total) = total.filter(|&t| t > 0) {
                    let ratio = ((*downloaded).min(total) as f32 / total as f32).clamp(0.02, 1.0);
                    card = card.child(
                        div()
                            .h(px(6.))
                            .w_full()
                            .rounded_full()
                            .bg(rgb(SURFACE))
                            .overflow_hidden()
                            .child(div().h_full().w(relative(ratio)).bg(rgb(ACCENT))),
                    );
                }
            }
            Status::Verifying { .. } => {
                card = card.child(
                    txt(
                        t(
                            "SHA-256 무결성을 검증하는 중입니다…",
                            "Verifying SHA-256 integrity…",
                        ),
                        13.,
                        BLUE,
                    )
                    .whitespace_normal(),
                );
            }
            Status::Extracting { .. } => {
                card = card.child(
                    txt(
                        t(
                            "업데이트 패키지를 안전하게 압축 해제하고 번들 구조를 확인하는 중입니다…",
                            "Safely extracting update archive and validating bundle layout…",
                        ),
                        13.,
                        BLUE,
                    )
                    .whitespace_normal(),
                );
            }
            Status::Installing { update: u } => {
                card = card.child(
                    txt(
                        update::settings_installing_label(&u.install_target),
                        13.,
                        GREEN,
                    )
                    .whitespace_normal(),
                );
            }
            Status::Error {
                error, available, ..
            } => {
                card = card.child(
                    row()
                        .items_start()
                        .gap(px(6.))
                        .child(glyph("circle-alert", AMBER, 14.))
                        .child(
                            txt(error.message_for(locale()), 12., AMBER)
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal(),
                        ),
                );
                if let Some(u) = available
                    && u.can_self_update()
                {
                    card = card.child(
                        txt(
                            if en {
                                format!(
                                    "You can retry the v{} update or download it from the release page.",
                                    u.latest_version
                                )
                            } else {
                                format!(
                                    "v{} 업데이트를 다시 시도하거나 릴리즈 페이지에서 직접 받을 수 있습니다.",
                                    u.latest_version
                                )
                            },
                            12.,
                            SUB,
                        )
                        .whitespace_normal(),
                    );
                }
            }
        }

        col().pt(px(10.)).pb(px(6.)).gap(px(8.)).child(card).child(
            row()
                .py(px(4.))
                .gap(px(16.))
                .child(preference_title(
                    t("시작 시 업데이트 자동 확인", "Check for updates on startup"),
                    t(
                        "앱을 열 때 GitHub 최신 릴리즈를 백그라운드에서 확인합니다. 설치와 재시작은 사용자가 선택할 때만 진행합니다.",
                        "Check GitHub for the latest release in the background on launch. Installation only runs when you confirm.",
                    ),
                ))
                .child(setting_switch(
                    "auto-update-check",
                    t("시작 시 업데이트 자동 확인", "Check for updates on startup"),
                    self.auto_update_check,
                    c,
                    |b, _, _| b.set_auto_update_check(!b.auto_update_check),
                )),
        )
    }

    #[cfg(target_os = "macos")]
    fn top_bar_settings(&self, body: Div, compact: bool, c: &Context<Self>) -> Div {
        use top_bar::{Mode, ROW_LIMIT_OPTIONS};

        let en = locale().is_en();
        let prefs = top_bar::preferences();
        let selected = prefs.mode;
        let (live_running, live_issues) = top_bar::live_counts(&self.data, self.status.is_some());
        let is_sample_preview = live_running == 0 && live_issues == 0;
        let preview_running = if live_running > 0 { live_running } else { 3 };
        let preview_issues = if live_issues > 0 { live_issues } else { 1 };

        let running_chip_text = if en {
            format!("{live_running} running")
        } else {
            format!("실행 중 {live_running}")
        };
        let issue_chip_text = if en {
            if live_issues == 1 {
                "1 issue".to_owned()
            } else {
                format!("{live_issues} issues")
            }
        } else {
            format!("관측 문제 {live_issues}")
        };
        let preview_issue_pill_label = if en {
            if preview_issues == 1 {
                "1 issue".to_owned()
            } else {
                format!("{preview_issues} issues")
            }
        } else {
            format!("관측 문제 {preview_issues}")
        };

        let compact_issue_badge = |count: usize| {
            row()
                .flex_none()
                .h(px(18.))
                .px(px(6.))
                .gap(px(4.))
                .rounded_full()
                .bg(tint(RED, 0.20))
                .border_1()
                .border_color(tint(RED, 0.48))
                .child(div().flex_none().size(px(6.)).rounded_full().bg(rgb(RED)))
                .child(mono(count.to_string(), 10.5, RED).font_weight(FontWeight::BOLD))
        };

        let collapsed_stage = match selected {
            Mode::Auto => row()
                .w_full()
                .min_h(px(42.))
                .px(px(14.))
                .py(px(6.))
                .rounded(px(9.))
                .bg(rgb(0x05070a))
                .border_1()
                .border_color(rgb(BORDER_SUBTLE))
                .justify_center()
                .child(
                    row()
                        .h(px(28.))
                        .px(px(10.))
                        .gap(px(10.))
                        .rounded(px(10.))
                        .bg(rgb(0x000000))
                        .border_1()
                        .border_color(rgb(0x232a35))
                        .child(
                            row()
                                .gap(px(6.))
                                .child(glyph("activity", GREEN, 12.5))
                                .child(
                                    txt(t("실행 중", "Running"), 11.5, TEXT)
                                        .font_weight(FontWeight::MEDIUM),
                                ),
                        )
                        .child(
                            div()
                                .w(px(64.))
                                .h(px(17.))
                                .rounded_b(px(7.))
                                .bg(rgb(0x0c0f14))
                                .border_1()
                                .border_color(rgb(0x1d242e)),
                        )
                        .child(
                            row()
                                .gap(px(6.))
                                .child(
                                    mono(preview_running.to_string(), 11.5, GREEN)
                                        .font_weight(FontWeight::BOLD),
                                )
                                .when(prefs.show_issue_indicator, |r| {
                                    r.child(compact_issue_badge(preview_issues))
                                })
                                .child(glyph("chevron-down", SUB, 10.5)),
                        ),
                ),
            Mode::Capsule => row()
                .w_full()
                .min_h(px(42.))
                .px(px(14.))
                .py(px(6.))
                .rounded(px(9.))
                .bg(rgb(0x05070a))
                .border_1()
                .border_color(rgb(BORDER_SUBTLE))
                .justify_center()
                .child(
                    row()
                        .h(px(30.))
                        .px(px(12.))
                        .gap(px(7.))
                        .rounded_full()
                        .bg(rgb(SURFACE))
                        .border_1()
                        .border_color(rgb(CONTROL_BORDER))
                        .child(glyph("activity", GREEN, 13.))
                        .child(
                            txt(t("실행 중", "Running"), 12., TEXT)
                                .font_weight(FontWeight::SEMIBOLD),
                        )
                        .child(
                            div()
                                .px(px(7.))
                                .py(px(2.))
                                .rounded(px(7.))
                                .bg(tint(GREEN, 0.16))
                                .child(
                                    mono(preview_running.to_string(), 11., GREEN)
                                        .font_weight(FontWeight::BOLD),
                                ),
                        )
                        .when(prefs.show_issue_indicator, |r| {
                            r.child(compact_issue_badge(preview_issues))
                        })
                        .child(glyph("chevron-down", SUB, 10.5)),
                ),
            Mode::Menu => row()
                .w_full()
                .min_h(px(42.))
                .px(px(14.))
                .py(px(6.))
                .rounded(px(9.))
                .bg(rgb(0x05070a))
                .border_1()
                .border_color(rgb(BORDER_SUBTLE))
                .justify_between()
                .child(txt(
                    t("macOS 메뉴 막대 우측 상단", "Top-right macOS menu bar"),
                    11.5,
                    DIM,
                ))
                .child(
                    row()
                        .h(px(26.))
                        .px(px(9.))
                        .gap(px(6.))
                        .rounded(px(6.))
                        .bg(rgb(RAISED))
                        .border_1()
                        .border_color(rgb(LINE))
                        .child(glyph("activity", GREEN, 13.))
                        .child(
                            mono(preview_running.to_string(), 11.5, TEXT)
                                .font_weight(FontWeight::SEMIBOLD),
                        )
                        .when(prefs.show_issue_indicator, |r| {
                            r.child(
                                row()
                                    .gap(px(3.))
                                    .child(div().size(px(6.)).rounded_full().bg(rgb(RED)))
                                    .child(
                                        mono(preview_issues.to_string(), 11., RED)
                                            .font_weight(FontWeight::BOLD),
                                    ),
                            )
                        }),
                ),
            Mode::Off => row()
                .w_full()
                .min_h(px(42.))
                .px(px(14.))
                .py(px(6.))
                .rounded(px(9.))
                .bg(rgb(0x05070a))
                .border_1()
                .border_color(rgb(BORDER_SUBTLE))
                .justify_center()
                .child(
                    txt(
                        t(
                            "상단 바 표시가 꺼져 있습니다. 아래에서 표시 위치를 선택하면 즉시 활성화됩니다.",
                            "Top Bar is off. Choose a display mode below to enable it immediately.",
                        ),
                        12.,
                        MUTED,
                    )
                    .whitespace_normal(),
                ),
        };

        let mut preview_rows: Vec<(String, String, String, Option<String>)> = Vec::new();
        let offline = self.status.is_some();
        if !offline {
            let mut running: Vec<&Session> = self
                .data
                .sessions
                .iter()
                .filter(|s| monitor::is_running_session(s, &self.data, offline))
                .map(Rc::as_ref)
                .collect();
            monitor::sort_sessions(&mut running);
            let at = now();
            for s in running.into_iter().take(2) {
                let source = s.source.split(" · ").next().unwrap_or(&s.source);
                let mut meta = source.to_owned();
                if let Some(branch) = branch_label(s) {
                    meta.push_str(" · ");
                    meta.push_str(branch);
                }
                let metric = monitor::live_speed(s, at)
                    .map(|rate| format!("{} tok/s", monitor::format_speed(rate)))
                    .or_else(|| monitor::percent(s).map(|pct| format!("{pct:.0}%")));
                preview_rows.push((session_label(s), meta, s.phase().label().to_owned(), metric));
            }
        }
        if preview_rows.is_empty() {
            preview_rows.push((
                t(
                    "payments-api / 빌드 파이프라인",
                    "payments-api / Build pipeline",
                )
                .into(),
                "Codex · main".into(),
                t("응답 생성", "Generating").into(),
                Some("42.0 tok/s".into()),
            ));
            preview_rows.push((
                t("desktop-ui / 테스트 검증", "desktop-ui / Test suite").into(),
                "Claude Code · feat/top-bar".into(),
                t("도구 실행", "Running tool").into(),
                Some("64%".into()),
            ));
        }

        let expanded_header_label = if en {
            format!("Running ({preview_running}) · Max {} rows", prefs.row_limit)
        } else {
            format!(
                "실행 중 ({preview_running}) · 최대 {}개 표시",
                prefs.row_limit
            )
        };

        let mut expanded_preview = col()
            .w_full()
            .p(px(7.))
            .gap(px(4.))
            .rounded(px(8.))
            .bg(rgb(BG))
            .border_1()
            .border_color(rgb(LINE))
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.))
                    .child(row().gap(px(6.)).child(dot(GREEN)).child(
                        txt(expanded_header_label, 11.5, SUB).font_weight(FontWeight::SEMIBOLD),
                    ))
                    .when(prefs.show_issue_indicator, |r| {
                        r.child(
                            row()
                                .flex_none()
                                .px(px(8.))
                                .py(px(2.))
                                .gap(px(5.))
                                .rounded_full()
                                .bg(tint(RED, 0.16))
                                .border_1()
                                .border_color(tint(RED, 0.45))
                                .child(glyph("unplug", RED, 11.))
                                .child(
                                    txt(preview_issue_pill_label.clone(), 11., RED)
                                        .font_weight(FontWeight::SEMIBOLD),
                                ),
                        )
                    }),
            );
        for (title, meta, phase, metric) in preview_rows {
            expanded_preview = expanded_preview.child(
                row()
                    .w_full()
                    .px(px(9.))
                    .py(px(5.))
                    .gap(px(8.))
                    .rounded(px(7.))
                    .bg(rgb(SURFACE))
                    .border_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .child(glyph("activity", GREEN, 12.))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(7.))
                            .child(
                                txt(title, 12., TEXT)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate(),
                            )
                            .child(txt(meta, 11., MUTED).truncate()),
                    )
                    .child(
                        row()
                            .flex_none()
                            .gap(px(8.))
                            .child(txt(phase, 11., GREEN).font_weight(FontWeight::SEMIBOLD))
                            .when_some(metric.filter(|_| prefs.show_metrics), |r, value| {
                                r.child(mono(value, 10.5, SUB))
                            }),
                    ),
            );
        }

        let preview_card = col()
            .mt(px(4.))
            .mb(px(6.))
            .p(px(10.))
            .gap(px(6.))
            .rounded(px(density::CARD_RADIUS))
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(SURFACE_DIM))
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(glyph("panel-top", ACCENT, 15.))
                            .child(
                                txt(t("상단 바 미리보기", "Top Bar Preview"), 13.5, TEXT)
                                    .font_weight(FontWeight::SEMIBOLD),
                            )
                            .child(status_pill(
                                selected.label(),
                                if selected.enabled() { ACCENT } else { MUTED },
                                selected.enabled(),
                            )),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap(px(6.))
                            .child(tag(
                                running_chip_text,
                                if live_running > 0 { GREEN } else { SUB },
                            ))
                            .when(live_issues > 0, |r| r.child(tag(issue_chip_text, RED)))
                            .when(is_sample_preview, |r| {
                                r.child(tag(t("예시 미리보기", "Sample preview"), MUTED))
                            }),
                    ),
            )
            .child(collapsed_stage)
            .when(selected.enabled(), |card| card.child(expanded_preview))
            .child(
                row()
                    .items_start()
                    .gap(px(7.))
                    .child(dot(if selected.enabled() { GREEN } else { MUTED }).mt(px(4.)))
                    .child(
                        txt(
                            if selected.enabled() {
                                t(
                                    "창을 닫아도 상단 바에서 실행 중인 세션을 계속 표시합니다. 항상 실행 중 세션만 표시하며 관측 문제는 인디케이터로만 알립니다.",
                                    "Stays active when the main window is closed. Always displays running sessions only, surfacing observation issues strictly as an indicator.",
                                )
                            } else {
                                t(
                                    "상단 바가 꺼져 있습니다. 표시 위치를 선택하면 창을 닫아도 상단에서 실행 중 세션을 바로 확인할 수 있습니다.",
                                    "Top Bar is currently off. Enable a display mode to keep tracking running sessions even after closing the main window.",
                                )
                            },
                            12.,
                            SUB,
                        )
                        .flex_1()
                        .min_w_0()
                        .whitespace_normal(),
                    ),
            );

        let mut mode_choices = row().flex_wrap().gap(px(6.));
        for mode in Mode::ALL {
            mode_choices = mode_choices.child(
                button(
                    format!("top-bar-{mode:?}"),
                    mode.label(),
                    selected == mode,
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
                .h(px(density::CONTROL_H))
                .aria_selected(selected == mode),
            );
        }

        let mode_description = match selected {
            Mode::Auto => t(
                "노치가 있는 MacBook에서는 노치 양옆에, 외장 화면에서는 메뉴 막대에 표시합니다.",
                "Shows beside the notch on notched MacBooks and falls back to the menu bar on external displays.",
            ),
            Mode::Capsule => t(
                "주 화면 상단 안전 영역 아래에 독립된 플로팅 캡슐(Dynamic Island 스타일)을 표시합니다.",
                "Shows a standalone Dynamic Island-style floating capsule beneath the primary display's safe area.",
            ),
            Mode::Menu => t(
                "메뉴 막대 아이콘으로 실행 중 개수와 관측 문제 인디케이터를 표시하고 클릭 시 패널을 엽니다.",
                "Shows running count and issue indicator in the menu bar icon; click to open the running panel.",
            ),
            Mode::Off => t(
                "상단 바 패널을 숨기고 메인 창에서 작업 상태를 확인합니다.",
                "Hides the top bar panel and tracks sessions inside the main window.",
            ),
        };

        let mut row_limit_choices = row().flex_none().gap(px(6.));
        for limit in ROW_LIMIT_OPTIONS {
            let active = prefs.row_limit == limit;
            row_limit_choices = row_limit_choices.child(
                button(
                    format!("top-bar-rows-{limit}"),
                    limit.to_string(),
                    active,
                    c,
                    move |b, _, c| {
                        b.notice =
                            top_bar::set_row_limit(limit, c)
                                .err()
                                .map_or_else(String::new, |e| {
                                    if locale().is_en() {
                                        format!("Could not save row limit. {e}")
                                    } else {
                                        format!("표시 개수 설정을 저장하지 못했습니다. {e}")
                                    }
                                });
                    },
                )
                .w(px(32.))
                .h(px(density::CONTROL_H))
                .px_0()
                .justify_center()
                .aria_selected(active),
            );
        }

        let hover_applies = matches!(selected, Mode::Auto | Mode::Capsule);

        body.child(preview_card)
            .child(
                col()
                    .py(px(8.))
                    .gap(px(6.))
                    .border_b_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .child(preference_title(
                        t("표시 위치", "Display Mode"),
                        t(
                            "실행 중인 세션을 화면 상단 어디에 표시할지 선택합니다.",
                            "Choose where running sessions appear at the top of your screen.",
                        ),
                    ))
                    .child(mode_choices)
                    .child(txt(mode_description, 11.5, SUB).whitespace_normal()),
            )
            .child(
                row()
                    .py(px(8.))
                    .gap(px(16.))
                    .border_b_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .child(preference_title(
                        t("관측 문제 인디케이터 표시", "Show observation issue indicator"),
                        t(
                            "관측 문제는 세션 행 대신 빨간 인디케이터로만 표시하며, 클릭 시 관측 문제 모니터로 이동합니다.",
                            "Show observation issues only as a compact red indicator—never as list rows. Click to open Observation Issues in Explorer.",
                        ),
                    ))
                    .child(setting_switch(
                        "top-bar-issue-indicator",
                        t("관측 문제 인디케이터 표시", "Show observation issue indicator"),
                        prefs.show_issue_indicator,
                        c,
                        |b, _, c| {
                            let next = !top_bar::preferences().show_issue_indicator;
                            b.notice = top_bar::set_show_issue_indicator(next, c)
                                .err()
                                .map_or_else(String::new, |e| {
                                    if locale().is_en() {
                                        format!("Could not save issue indicator setting. {e}")
                                    } else {
                                        format!("관측 문제 인디케이터 설정을 저장하지 못했습니다. {e}")
                                    }
                                });
                        },
                    )),
            )
            .child(
                txt(t("펼침 패널 옵션", "Expanded Panel Options"), 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .pt(px(8.))
                    .pb(px(2.)),
            )
            .child(
                row()
                    .when(compact, |r| r.flex_wrap())
                    .py(px(8.))
                    .gap(px(if compact { 10. } else { 16. }))
                    .border_b_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .child(preference_title(
                        t("최대 실행 중 세션 표시 수", "Maximum running sessions"),
                        t(
                            "패널을 펼쳤을 때 한 번에 표시할 실행 중 세션 수입니다. 초과분은 모니터로 이동해 전체를 볼 수 있습니다.",
                            "Maximum running sessions listed in the expanded panel before showing a link to view the rest in Explorer.",
                        ),
                    ))
                    .child(row_limit_choices),
            )
            .child(
                row()
                    .py(px(8.))
                    .gap(px(16.))
                    .border_b_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .child(preference_title(
                        t("실시간 속도·컨텍스트 표시", "Show live TPS & context"),
                        t(
                            "각 실행 중 세션 오른쪽에 실시간 토큰 속도(tok/s)와 컨텍스트 사용률(%)을 표시합니다.",
                            "Display live token speed (tok/s) and context usage (%) on the right side of each running session row.",
                        ),
                    ))
                    .child(setting_switch(
                        "top-bar-metrics",
                        t("실시간 속도·컨텍스트 표시", "Show live TPS & context"),
                        prefs.show_metrics,
                        c,
                        |b, _, c| {
                            let next = !top_bar::preferences().show_metrics;
                            b.notice = top_bar::set_show_metrics(next, c)
                                .err()
                                .map_or_else(String::new, |e| {
                                    if locale().is_en() {
                                        format!("Could not save live metric setting. {e}")
                                    } else {
                                        format!("실시간 지표 표시 설정을 저장하지 못했습니다. {e}")
                                    }
                                });
                        },
                    )),
            )
            .child(
                row()
                    .py(px(8.))
                    .gap(px(16.))
                    .child(
                        preference_title(
                            t("마우스 호버로 펼치기", "Expand notch on hover"),
                            t(
                                "노치 양옆이나 플로팅 캡슐 위에 마우스를 올리면 0.24초 뒤 실행 중 세션 패널을 자동으로 펼칩니다.",
                                "Automatically expand the running session panel after hovering beside the notch or over the floating capsule for 240ms.",
                            ),
                        )
                        .when(!hover_applies, |col| {
                            col.child(txt(
                                t(
                                    "자동(노치) 또는 플로팅 캡슐 모드에서 동작합니다.",
                                    "Applies when Auto (notch) or Floating Capsule mode is active.",
                                ),
                                11.5,
                                MUTED,
                            ))
                        }),
                    )
                    .child(setting_switch(
                        "top-bar-hover",
                        t("마우스 호버로 펼치기", "Expand notch on hover"),
                        prefs.hover_expand,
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
    }
}
