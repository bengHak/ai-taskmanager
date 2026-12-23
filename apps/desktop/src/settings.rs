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
            Self::General => tr(Msg::SettingsNavGeneral),
            #[cfg(target_os = "macos")]
            Self::TopBar => tr(Msg::SettingsNavTopBar),
            Self::Connections => tr(Msg::SettingsNavConnections),
            Self::Observation => tr(Msg::SettingsNavObservation),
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
            if on {
                tr(Msg::CommonOn)
            } else {
                tr(Msg::CommonOff)
            },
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
                let err_s = e.to_string();
                self.notice = fmt(Msg::SettingsSaveMotionFailed, &[("err", &err_s)]);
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
                let err_s = e.to_string();
                self.notice = fmt(Msg::SettingsSaveTimelineFailed, &[("err", &err_s)]);
            }
        }
    }

    pub(super) fn set_show_prompts(&mut self, on: bool) {
        match save_toggle(HIDE_PROMPTS_SETTING, !on) {
            Ok(()) => {
                self.show_prompts = on;
                if !on {
                    self.chrome_prompt = None;
                    self.summaries.clear();
                }
                self.notice.clear();
            }
            Err(e) => {
                let err_s = e.to_string();
                self.notice = fmt(Msg::SettingsSavePromptFailed, &[("err", &err_s)]);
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
                let err_s = e.to_string();
                self.notice = fmt(Msg::SettingsSaveToolTargetsFailed, &[("err", &err_s)]);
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
                .w(px(if locale().is_cjk() {
                    density::SETTINGS_NAV_W
                } else {
                    222.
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
                    || self.data.sessions.iter().any(|s| {
                        s.has_unacknowledged_issue()
                            && !(self.data.is_paused(&s.source) && aitm::doctor::pause_only(s))
                    }));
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
                            b.doctor.cancel_review();
                            b.settings_section = section;
                            if section == SettingsSection::Connections {
                                b.refresh_chrome_host();
                            } else if section == SettingsSection::Observation {
                                b.check_doctor(c);
                            }
                            b.notice.clear();
                        }
                    },
                )
                .aria_selected(selected)
                .when(compact, |tab| tab.flex_1().min_w_0().justify_center())
                .when(!compact, |tab| tab.w_full().min_w_0())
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
                .child(
                    txt(
                        section.name(),
                        12.5,
                        if selected { ACCENT } else { TEXT_SOFT },
                    )
                    .flex_shrink_1()
                    .min_w_0()
                    .truncate(),
                )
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
                tr(Msg::SettingsShowAllSources),
                false,
                c,
                |b, w, c| {
                    b.connection_source = None;
                    b.clear_doctor();
                    b.observation_search
                        .update(c, |input, c| input.set_value("", w, c));
                    b.notice.clear();
                    b.check_doctor(c);
                },
            ));
            if let Some(guide) = source_guide(src) {
                route = route.child(button(
                    "show-connection-guide",
                    tr(Msg::SettingsViewConnGuide),
                    false,
                    c,
                    move |b, _, _| {
                        b.doctor.cancel_review();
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
        let pref = current_preference();
        let auto_selected = pref == LocalePreference::Auto;
        let mut locale_choices = row().w_full().flex_wrap().gap(px(5.)).child(
            button(
                "locale-auto",
                tr(Msg::SettingsLanguageAuto),
                auto_selected,
                c,
                |b, w, c| b.set_locale_preference(LocalePreference::Auto, w, c),
            )
            .debug_selector(|| "locale-auto".into())
            .h(px(density::CONTROL_H))
            .aria_selected(auto_selected),
        );
        for candidate in Locale::ALL {
            let selected = pref == LocalePreference::Explicit(candidate);
            locale_choices = locale_choices.child(
                button(
                    format!("locale-{}", candidate.code()),
                    candidate.native_label(),
                    selected,
                    c,
                    move |b, w, c| {
                        b.set_locale_preference(LocalePreference::Explicit(candidate), w, c)
                    },
                )
                .debug_selector(move || format!("locale-{}", candidate.code()))
                .h(px(density::CONTROL_H))
                .aria_selected(selected),
            );
        }
        let body = body
            .child(
                col()
                    .w_full()
                    .py(px(9.))
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .child(preference_title(
                        tr(Msg::SettingsLanguage),
                        tr(Msg::SettingsLanguageDesc),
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
                        tr(Msg::SettingsShowTimeline),
                        tr(Msg::SettingsShowTimelineDesc),
                    ))
                    .child(setting_switch(
                        "show-timeline",
                        tr(Msg::SettingsShowTimeline),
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
                        tr(Msg::SettingsShowLastPrompt),
                        tr(Msg::SettingsShowLastPromptDesc),
                    ))
                    .child(setting_switch(
                        "show-prompts",
                        tr(Msg::SettingsShowLastPrompt),
                        self.show_prompts,
                        c,
                        |b, _, _| b.set_show_prompts(!b.show_prompts),
                    )),
            )
            .child(self.summary_settings(c))
            .child(
                row()
                    .py(px(9.))
                    .gap(px(16.))
                    .border_b_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .child(preference_title(
                        tr(Msg::SettingsShowToolTargets),
                        tr(Msg::SettingsShowToolTargetsDesc),
                    ))
                    .child(setting_switch(
                        "show-tool-targets",
                        tr(Msg::SettingsShowToolTargets),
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
                        tr(Msg::OnboardingReduceMotion),
                        tr(Msg::SettingsReduceMotionShortDesc),
                    ))
                    .child(setting_switch(
                        "reduced",
                        tr(Msg::OnboardingReduceMotion),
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
                        tr(Msg::SettingsGlobalAttentionShortcut),
                        tr(Msg::SettingsGlobalAttentionDesc),
                    )
                    .children(attention::registration_error().map(|error| txt(error, 11.5, AMBER))),
                )
                .child(setting_switch(
                    "attention-hotkey",
                    tr(Msg::SettingsGlobalAttentionShortcut),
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
                    tr(Msg::SettingsOpenList),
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
                    tr(Msg::NavOnboarding),
                    tr(Msg::SettingsGuideDesc),
                ))
                .child(button(
                    "reopen-onboarding",
                    tr(Msg::SettingsOpenGuide),
                    false,
                    c,
                    |b, _, _| b.open_onboarding(true),
                )),
        )
        .when(!prioritize_update, |body| {
            body.child(self.update_settings(c))
        })
    }

    fn update_settings(&self, c: &Context<Self>) -> Div {
        use update::Status;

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
                Some((tr(Msg::SettingsUpdatesChecking).into(), BLUE)),
            ),
            Status::UpToDate { .. } => (
                "circle-check",
                GREEN,
                Some((tr(Msg::SettingsUpdatesUpToDate).into(), GREEN)),
            ),
            Status::Available(u) => (
                "download",
                ACCENT,
                Some((
                    fmt(
                        Msg::SettingsUpdatesBadgeAvailable,
                        &[("ver", &u.latest_version)],
                    ),
                    ACCENT,
                )),
            ),
            Status::Downloading { update: u, .. } => (
                "download",
                ACCENT,
                Some((
                    fmt(
                        Msg::SettingsUpdatesBadgeDownloading,
                        &[("ver", &u.latest_version)],
                    ),
                    BLUE,
                )),
            ),
            Status::Verifying { update: u } => (
                "shield-check",
                BLUE,
                Some((
                    fmt(
                        Msg::SettingsUpdatesBadgeVerifying,
                        &[("ver", &u.latest_version)],
                    ),
                    BLUE,
                )),
            ),
            Status::Extracting { update: u } => (
                "package",
                BLUE,
                Some((
                    fmt(
                        Msg::SettingsUpdatesBadgePreparing,
                        &[("ver", &u.latest_version)],
                    ),
                    BLUE,
                )),
            ),
            Status::Installing { update: u } => (
                "download",
                GREEN,
                Some((
                    fmt(
                        Msg::SettingsUpdatesBadgeApplying,
                        &[("ver", &u.latest_version)],
                    ),
                    GREEN,
                )),
            ),
            Status::Error {
                available: Some(u), ..
            } => (
                "circle-alert",
                AMBER,
                Some((
                    fmt(
                        Msg::SettingsUpdatesBadgeAvailable,
                        &[("ver", &u.latest_version)],
                    ),
                    AMBER,
                )),
            ),
            Status::Error {
                available: None, ..
            } => (
                "circle-alert",
                AMBER,
                Some((tr(Msg::SettingsUpdatesCheckFailed).into(), AMBER)),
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
                    tr(Msg::SettingsUpdatesCheckingEllipsis)
                } else {
                    tr(Msg::SettingsUpdatesCheckNow)
                },
                false,
                c,
                |b, _, c| b.check_for_updates(c),
            ));
        }
        actions = actions.child(button(
            "update-open-release",
            tr(Msg::SettingsUpdatesOpenReleasePage),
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
                                txt(tr(Msg::SettingsNavUpdates), 13., TEXT)
                                    .font_weight(FontWeight::SEMIBOLD),
                            )
                            .child(tag(
                                format!(
                                    "{} v{}",
                                    tr(Msg::CommonCurrent),
                                    env!("CARGO_PKG_VERSION")
                                ),
                                SUB,
                            ))
                            .children(badge.map(|(label, color)| tag(label, color))),
                    )
                    .child(actions),
            );

        match status {
            Status::Idle => {
                card =
                    card.child(txt(tr(Msg::SettingsUpdatesIdleDesc), 13., SUB).whitespace_normal());
            }
            Status::Checking { .. } => {
                card = card.child(
                    txt(tr(Msg::SettingsUpdatesCheckingGithub), 13., SUB).whitespace_normal(),
                );
            }
            Status::UpToDate {
                checked_at,
                latest_tag,
            } => {
                let checked = clock(*checked_at);
                card = card.child(
                    txt(
                        fmt(
                            Msg::SettingsUpdatesUpToDateDetail,
                            &[("time", &checked), ("tag", latest_tag)],
                        ),
                        13.,
                        SUB,
                    )
                    .whitespace_normal(),
                );
            }
            Status::Available(u) => {
                let mut headline = fmt(
                    Msg::SettingsUpdatesNewVersionHeadline,
                    &[("ver", &u.latest_version)],
                );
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
                                txt(tr(Msg::SettingsUpdatesReleaseNotes), 12., MUTED)
                                    .font_weight(FontWeight::SEMIBOLD),
                            )
                            .child(txt(u.notes.clone(), 12., SUB).whitespace_normal())
                            .when(u.notes_truncated, |notes| {
                                notes.child(txt(tr(Msg::SettingsUpdatesFullChangelog), 11., MUTED))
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
                        .unwrap_or_else(|| tr(Msg::SettingsUpdatesPlatformPackage));
                    card = card.child(
                        row()
                            .items_start()
                            .gap(px(6.))
                            .child(glyph("circle-alert", AMBER, 14.))
                            .child(
                                txt(
                                    fmt(
                                        Msg::SettingsUpdatesNoAssetForPlatform,
                                        &[("expected", expected)],
                                    ),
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
                    txt(tr(Msg::SettingsUpdatesVerifyingSha), 13., BLUE).whitespace_normal(),
                );
            }
            Status::Extracting { .. } => {
                card = card
                    .child(txt(tr(Msg::SettingsUpdatesExtracting), 13., BLUE).whitespace_normal());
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
                            fmt(
                                Msg::SettingsUpdatesRetryOrDownload,
                                &[("ver", &u.latest_version)],
                            ),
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
                    tr(Msg::SettingsUpdatesCheckOnStartup),
                    tr(Msg::SettingsUpdatesCheckOnStartupDesc),
                ))
                .child(setting_switch(
                    "auto-update-check",
                    tr(Msg::SettingsUpdatesCheckOnStartup),
                    self.auto_update_check,
                    c,
                    |b, _, _| b.set_auto_update_check(!b.auto_update_check),
                )),
        )
    }

    #[cfg(target_os = "macos")]
    fn top_bar_settings(&self, body: Div, compact: bool, c: &Context<Self>) -> Div {
        use top_bar::{Mode, ROW_LIMIT_OPTIONS};

        let prefs = top_bar::preferences();
        let selected = prefs.mode;
        let (live_running, live_issues) = top_bar::live_counts(&self.data, self.status.is_some());
        let is_sample_preview = live_running == 0 && live_issues == 0;
        let preview_running = if live_running > 0 { live_running } else { 3 };
        let preview_issues = if live_issues > 0 { live_issues } else { 1 };

        let live_running_s = live_running.to_string();
        let running_chip_text = fmt(Msg::TopBarHeaderRunningCount, &[("count", &live_running_s)]);
        let issue_chip_text = plural(
            Msg::TopBarIssueLabelOne,
            Msg::TopBarIssueLabelOther,
            live_issues,
        );
        let preview_issue_pill_label = plural(
            Msg::TopBarIssueLabelOne,
            Msg::TopBarIssueLabelOther,
            preview_issues,
        );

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
                                    txt(tr(Msg::CommonRunning), 11.5, TEXT)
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
                            txt(tr(Msg::CommonRunning), 12., TEXT)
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
                .child(txt(tr(Msg::SettingsTopBarMenuPos), 11.5, DIM))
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
                .child(txt(tr(Msg::SettingsTopBarOffPreview), 12., MUTED).whitespace_normal()),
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
                tr(Msg::SettingsPreviewRowPayments).into(),
                "Codex · main".into(),
                tr(Msg::OnboardingPreviewRow1Status).into(),
                Some("42.0 tok/s".into()),
            ));
            preview_rows.push((
                tr(Msg::SettingsPreviewRowDesktop).into(),
                "Claude Code · feat/top-bar".into(),
                tr(Msg::SettingsPreviewRunningTool).into(),
                Some("64%".into()),
            ));
        }

        let preview_running_s = preview_running.to_string();
        let limit_s = prefs.row_limit.to_string();
        let expanded_header_label = fmt(
            Msg::SettingsPreviewExpandedHeader,
            &[("count", &preview_running_s), ("limit", &limit_s)],
        );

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
                                txt(tr(Msg::SettingsTopBarPreview), 13.5, TEXT)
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
                                r.child(tag(tr(Msg::SettingsSamplePreview), MUTED))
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
                                tr(Msg::SettingsTopBarIntro)
                            } else {
                                tr(Msg::SettingsTopBarOffBanner)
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
                                let err_s = e.to_string();
                                fmt(Msg::SettingsSaveDisplayModeFailed, &[("err", &err_s)])
                            });
                    },
                )
                .h(px(density::CONTROL_H))
                .aria_selected(selected == mode),
            );
        }

        let mode_description = match selected {
            Mode::Auto => tr(Msg::SettingsModeDescAuto),
            Mode::Capsule => tr(Msg::SettingsModeDescCapsule),
            Mode::Menu => tr(Msg::SettingsModeDescMenu),
            Mode::Off => tr(Msg::SettingsModeDescOff),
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
                                    let err_s = e.to_string();
                                    fmt(Msg::SettingsSaveRowLimitFailed, &[("err", &err_s)])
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

        let body = body.child(preview_card).child(
            col()
                .py(px(8.))
                .gap(px(6.))
                .border_b_1()
                .border_color(rgb(BORDER_SUBTLE))
                .child(preference_title(
                    tr(Msg::SettingsDisplayMode),
                    tr(Msg::SettingsDisplayModeDesc),
                ))
                .child(mode_choices)
                .child(txt(mode_description, 11.5, SUB).whitespace_normal()),
        );
        if !selected.enabled() {
            // Read-only values have no click, keyboard or accessibility action.
            let value = |on| tr(if on { Msg::CommonOn } else { Msg::CommonOff }).to_owned();
            let mut saved = col()
                .gap(px(10.))
                .py(px(10.))
                .child(txt(tr(Msg::SettingsInactiveSaved), 12., SUB).whitespace_normal());
            for (label, state) in [
                (
                    Msg::SettingsShowIssueIndicator,
                    value(prefs.show_issue_indicator),
                ),
                (Msg::SettingsMaxRunningSessions, prefs.row_limit.to_string()),
                (Msg::SettingsShowLiveMetrics, value(prefs.show_metrics)),
                (Msg::SettingsExpandNotchHover, value(prefs.hover_expand)),
            ] {
                saved = saved.child(
                    row()
                        .child(txt(tr(label), 12., MUTED).flex_1().whitespace_normal())
                        .child(tag(state, MUTED)),
                );
            }
            return body.child(saved);
        }
        body.child(
            row()
                .py(px(8.))
                .gap(px(16.))
                .border_b_1()
                .border_color(rgb(BORDER_SUBTLE))
                .child(preference_title(
                    tr(Msg::SettingsShowIssueIndicator),
                    tr(Msg::SettingsShowIssueIndicatorDesc),
                ))
                .child(setting_switch(
                    "top-bar-issue-indicator",
                    tr(Msg::SettingsShowIssueIndicator),
                    prefs.show_issue_indicator,
                    c,
                    |b, _, c| {
                        let next = !top_bar::preferences().show_issue_indicator;
                        b.notice = top_bar::set_show_issue_indicator(next, c)
                            .err()
                            .map_or_else(String::new, |e| {
                                let err_s = e.to_string();
                                fmt(Msg::SettingsSaveIssueIndicatorFailed, &[("err", &err_s)])
                            });
                    },
                )),
        )
        .child(
            txt(tr(Msg::SettingsExpandedPanelOptions), 11., MUTED)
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
                    tr(Msg::SettingsMaxRunningSessions),
                    tr(Msg::SettingsMaxRunningDesc),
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
                    tr(Msg::SettingsShowLiveMetrics),
                    tr(Msg::SettingsShowLiveMetricsDesc),
                ))
                .child(setting_switch(
                    "top-bar-metrics",
                    tr(Msg::SettingsShowLiveMetrics),
                    prefs.show_metrics,
                    c,
                    |b, _, c| {
                        let next = !top_bar::preferences().show_metrics;
                        b.notice = top_bar::set_show_metrics(next, c).err().map_or_else(
                            String::new,
                            |e| {
                                let err_s = e.to_string();
                                fmt(Msg::SettingsSaveLiveMetricFailed, &[("err", &err_s)])
                            },
                        );
                    },
                )),
        )
        .child(
            row()
                .py(px(8.))
                .gap(px(16.))
                .child(
                    preference_title(
                        tr(Msg::SettingsExpandNotchHover),
                        tr(Msg::SettingsExpandNotchHoverDesc),
                    )
                    .when(!hover_applies, |col| {
                        col.child(txt(tr(Msg::SettingsHoverAppliesNote), 11.5, MUTED))
                    }),
                )
                .child(setting_switch(
                    "top-bar-hover",
                    tr(Msg::SettingsExpandNotchHover),
                    prefs.hover_expand,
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
    }
}
