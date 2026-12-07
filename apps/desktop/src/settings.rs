use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SettingsSection {
    General,
    Connections,
    Observation,
}

impl SettingsSection {
    const ALL: [Self; 3] = [Self::General, Self::Connections, Self::Observation];

    fn name(self) -> &'static str {
        match self {
            Self::General => t("일반", "General"),
            Self::Connections => t("연결", "Connections"),
            Self::Observation => t("관측", "Observation"),
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::General => "sliders-horizontal",
            Self::Connections => "cable",
            Self::Observation => "radio-tower",
        }
    }

    fn scroll_id(self) -> &'static str {
        match self {
            Self::General => "settings-general",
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
        .gap(px(5.))
        .child(txt(label, 14., TEXT).font_weight(FontWeight::SEMIBOLD))
        .child(txt(description, 13., SUB))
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
        .h(px(32.))
        .gap(px(7.))
        .px(px(8.))
        .child(txt(
            if on { t("켬", "On") } else { t("끔", "Off") },
            12.,
            SUB,
        ))
        .child(
            row()
                .w(px(34.))
                .h(px(19.))
                .px(px(3.))
                .when(on, |r| r.justify_end())
                .bg(rgb(if on { ACCENT } else { CONTROL_BORDER }))
                .rounded_full()
                .child(
                    div()
                        .size(px(13.))
                        .bg(rgb(if on { BG } else { TEXT }))
                        .rounded_full(),
                ),
        )
}

const TIMELINE_SETTING: &str = "show-timeline";
const HIDE_PROMPTS_SETTING: &str = "hide-prompt-preview";

pub(super) fn timeline_enabled() -> bool {
    aitm::ipc::dir().is_ok_and(|dir| dir.join(TIMELINE_SETTING).is_file())
}

pub(super) fn prompts_enabled() -> bool {
    !aitm::ipc::dir().is_ok_and(|dir| dir.join(HIDE_PROMPTS_SETTING).is_file())
}

pub(super) fn save_toggle(name: &str, on: bool) -> std::io::Result<()> {
    let dir = aitm::ipc::dir().map_err(std::io::Error::other)?;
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

    pub(super) fn open_settings(&mut self, section: SettingsSection) {
        self.go(Page::Settings);
        self.settings_section = section;
        if section == SettingsSection::Connections {
            self.refresh_chrome_host();
        }
    }

    fn settings_navigation(&self, compact: bool, c: &Context<Self>) -> Div {
        let mut nav = if compact {
            row().p(px(8.)).gap(px(6.)).border_b_1()
        } else {
            col().w(px(182.)).p(px(12.)).gap(px(4.)).border_r_1()
        }
        .flex_none()
        .bg(rgb(BG))
        .border_color(rgb(LINE));
        for section in SettingsSection::ALL {
            let selected = self.settings_section == section;
            let show_update_dot =
                section == SettingsSection::General && self.update_status.has_available_update();
            nav = nav.child(
                control(
                    format!("settings-{}", section.name()),
                    section.name(),
                    selected,
                    c,
                    move |b, _, _| {
                        if b.settings_section != section {
                            b.settings_section = section;
                            if section == SettingsSection::Connections {
                                b.refresh_chrome_host();
                            }
                            b.notice.clear();
                        }
                    },
                )
                .aria_selected(selected)
                .when(compact, |tab| tab.flex_1().justify_center())
                .when(!compact, |tab| tab.w_full())
                .h(px(38.))
                .px(px(11.))
                .text_size(px(13.))
                .bg(rgb(if selected { RAISED } else { BG }))
                .border_color(rgb(if selected { LINE } else { BG }))
                .child(glyph(
                    section.icon(),
                    if selected { VIOLET } else { SUB },
                    16.,
                ))
                .child(section.name())
                .when(show_update_dot && !compact, |tab| tab.child(div().flex_1()))
                .when(show_update_dot, |tab| tab.child(dot(ACCENT))),
            );
        }
        nav
    }

    fn settings_route(&self, c: &Context<Self>) -> Option<Div> {
        let src = self.connection_source.as_deref()?;
        if self.settings_section == SettingsSection::General {
            return None;
        }
        let mut route = row().flex_wrap().child(button(
            "back-monitor",
            format!("‹  {}", Page::Monitor.name()),
            false,
            c,
            |b, _, _| {
                b.go(Page::Monitor);
                b.detail = b.chosen().is_some();
            },
        ));
        if self.settings_section == SettingsSection::Observation {
            route = route.child(button(
                "all",
                t("모든 소스 보기", "Show all sources"),
                false,
                c,
                |b, w, c| {
                    b.connection_source = None;
                    b.observation_search
                        .update(c, |input, c| input.set_value("", w, c));
                    b.notice.clear();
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
        let padding = px(if compact { 20. } else { 28. });
        let header = col()
            .gap(px(8.))
            .flex_none()
            .px(padding)
            .py(px(17.))
            .border_b_1()
            .border_color(rgb(LINE))
            .children(self.settings_route(c))
            .child(txt(section.name(), 22., TEXT).font_weight(FontWeight::SEMIBOLD))
            .when(!self.notice.is_empty(), |header| {
                header.child(
                    txt(self.notice.clone(), 13., TEXT)
                        .px(px(10.))
                        .py(px(7.))
                        .bg(rgb(RAISED))
                        .rounded(px(6.)),
                )
            });
        let body = scroll_content()
            .w_full()
            .px(padding)
            .pt(px(18.))
            .pb(px(24.))
            .gap(px(12.));
        let body = match section {
            SettingsSection::General => self.general_settings(body, c),
            SettingsSection::Connections => self.connection_settings(body, c),
            SettingsSection::Observation => self.observation_settings(body, c),
        };
        let content = col()
            .flex_1()
            .child(header)
            .child(scroll(section.scroll_id(), body));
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
            body.child(self.update_settings(c)).child(line())
        } else {
            body
        };
        let active_locale = locale();
        let mut locale_choices = row().flex_wrap().gap(px(6.));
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
                .h(px(32.))
                .aria_selected(active_locale == candidate),
            );
        }
        let body = body
            .child(
                row()
                    .py(px(9.))
                    .gap(px(20.))
                    .child(preference_title(
                        t("언어", "Language"),
                        t(
                            "앱 표시 언어를 선택합니다. AITM_LOCALE 환경 변수가 설정된 경우 시작 시 해당 언어가 우선 적용됩니다.",
                            "Choose the display language. AITM_LOCALE takes precedence at startup when set.",
                        ),
                    ))
                    .child(locale_choices),
            )
            .child(line())
            .child(
                row()
                    .py(px(9.))
                    .gap(px(20.))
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
            .child(line())
            .child(
                row()
                    .py(px(9.))
                    .gap(px(20.))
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
            .child(line())
            .child(
                row()
                    .py(px(9.))
                    .gap(px(20.))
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
        let body = self
            .top_bar_settings(body.child(line()), c)
            .child(line())
            .child(
                row()
                    .py(px(9.))
                    .gap(px(20.))
                    .child(
                        preference_title(
                            t("확인 필요 전역 단축키", "Global Attention Shortcut"),
                            t(
                                "⌃⌥⌘A로 확인이 필요한 세션을 엽니다. 창을 닫아도 사용할 수 있습니다.",
                                "Press ⌃⌥⌘A to open sessions needing attention, even when the window is closed.",
                            ),
                        )
                        .children(
                            attention::registration_error().map(|error| txt(error, 12., AMBER)),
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
        body.child(line())
            .child(
                row()
                    .py(px(9.))
                    .gap(px(20.))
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
            .when(!prioritize_update, |body| {
                body.child(line()).child(self.update_settings(c))
            })
    }

    fn update_settings(&self, c: &Context<Self>) -> Div {
        use update::Status;

        let en = locale().is_en();
        let status = &self.update_status;
        let busy = status.is_busy();
        let has_update = status.has_available_update();
        let can_install = !busy && status.installable_update().is_some();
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

        let mut actions = row().flex_wrap().gap(px(6.));
        if can_install {
            actions = actions.child(
                button(
                    "update-install",
                    t("지금 업데이트", "Update now"),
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
            .p(px(14.))
            .gap(px(11.))
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(if has_update { CONTROL_BORDER } else { LINE }))
            .bg(rgb(BG))
            .child(
                row()
                    .flex_wrap()
                    .gap(px(10.))
                    .child(
                        row()
                            .flex_1()
                            .min_w_0()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(glyph(icon, icon_color, 16.))
                            .child(
                                txt(t("업데이트", "Updates"), 14., TEXT)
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
                    let integrity_note = if u
                        .asset
                        .as_ref()
                        .and_then(|a| a.sha256.as_ref())
                        .is_some()
                    {
                        t(
                            "지금 업데이트를 누르면 GitHub 패키지를 받아 SHA-256 무결성을 검증한 뒤 앱을 다시 시작합니다.",
                            "Clicking Update now downloads the GitHub package, verifies SHA-256 integrity, and restarts the app.",
                        )
                    } else {
                        t(
                            "지금 업데이트를 누르면 GitHub 패키지를 받아 압축 구조를 검증한 뒤 앱을 다시 시작합니다.",
                            "Clicking Update now downloads the GitHub package, verifies archive structure, and restarts the app.",
                        )
                    };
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
            Status::Installing { .. } => {
                card = card.child(
                    txt(
                        t(
                            "업데이트를 적용하고 AITM을 다시 시작하는 중입니다…",
                            "Applying update and restarting AITM…",
                        ),
                        13.,
                        GREEN,
                    )
                    .whitespace_normal(),
                );
            }
            Status::Error {
                message, available, ..
            } => {
                card = card.child(
                    row()
                        .items_start()
                        .gap(px(6.))
                        .child(glyph("circle-alert", AMBER, 14.))
                        .child(
                            txt(message.clone(), 12., AMBER)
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

        col().py(px(9.)).gap(px(12.)).child(card).child(
            row()
                .py(px(4.))
                .gap(px(20.))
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
    fn top_bar_settings(&self, body: Div, c: &Context<Self>) -> Div {
        use top_bar::Mode;

        let selected = top_bar::mode();
        let hover = top_bar::hover_enabled();
        let mut choices = row().flex_wrap().gap(px(6.));
        for mode in Mode::ALL {
            choices = choices.child(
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
                .h(px(34.))
                .aria_selected(selected == mode),
            );
        }
        let description = match selected {
            Mode::Off => t(
                "모니터 창에서 작업 상태를 확인합니다.",
                "Track task status inside the main Explorer window.",
            ),
            Mode::Auto => t(
                "노치가 있는 화면에서는 노치 양옆에, 그 외에는 메뉴 막대에 표시합니다.",
                "Show beside the notch on built-in displays, or in the menu bar on external screens.",
            ),
            Mode::Capsule => t(
                "주 화면 상단에 플로팅 캡슐을 표시합니다.",
                "Show a floating capsule at the top of the primary display.",
            ),
            Mode::Menu => t(
                "메뉴 막대 아이콘을 눌러 작업 상태를 엽니다.",
                "Click the AITM icon in the menu bar to open task status.",
            ),
        };
        body.child(
            col()
                .py(px(7.))
                .gap(px(9.))
                .child(preference_title(
                    t("화면 상단 작업 상태", "Top-bar Task Status"),
                    t(
                        "모니터 창을 닫아도 확인할 수 있는 표시 방식을 선택합니다.",
                        "Choose how task status remains visible even after closing the window.",
                    ),
                ))
                .child(choices)
                .child(txt(description, 13., SUB))
                .when(selected == Mode::Auto, |body| {
                    body.child(
                        row()
                            .mt(px(3.))
                            .py(px(10.))
                            .border_t_1()
                            .border_color(rgb(LINE))
                            .child(preference_title(
                                t("마우스를 올려 펼치기", "Hover to expand"),
                                t(
                                    "노치 양옆의 작업 상태가 표시될 때 적용합니다.",
                                    "Applies when task status is shown beside the notch.",
                                ),
                            ))
                            .child(setting_switch(
                                "top-bar-hover",
                                t("마우스를 올려 펼치기", "Hover to expand"),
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
                }),
        )
    }
}
