use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SettingsSection {
    General,
    Connections,
    Observation,
}

impl SettingsSection {
    fn name(self) -> &'static str {
        match self {
            Self::General => "일반",
            Self::Connections => "연결",
            Self::Observation => "관측",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::General => "sliders-horizontal",
            Self::Connections => "cable",
            Self::Observation => "radio-tower",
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

impl Board {
    pub(super) fn open_settings(&mut self, section: SettingsSection) {
        self.go(Page::Settings);
        self.settings_section = section;
    }

    pub(super) fn settings(&self, compact: bool, c: &Context<Self>) -> Div {
        let mut rail = col()
            .w(px(if compact { 162. } else { 208. }))
            .flex_none()
            .p(px(14.))
            .gap(px(3.))
            .bg(rgb(BG))
            .border_r_1()
            .border_color(rgb(LINE))
            .child(title("설정").px(px(10.)).py(px(9.)).mb(px(8.)));
        for section in [
            SettingsSection::General,
            SettingsSection::Connections,
            SettingsSection::Observation,
        ] {
            let selected = self.settings_section == section;
            rail = rail.child(
                control(
                    format!("settings-{}", section.name()),
                    section.name(),
                    selected,
                    c,
                    move |b, _, _| {
                        if b.settings_section != section {
                            b.settings_section = section;
                            b.notice.clear();
                        }
                    },
                )
                .aria_selected(selected)
                .h(px(38.))
                .w_full()
                .px(px(10.))
                .text_size(px(13.))
                .bg(rgb(if selected { RAISED } else { BG }))
                .border_color(if selected { rgb(LINE) } else { rgb(BG) })
                .child(glyph(
                    section.icon(),
                    if selected { VIOLET } else { SUB },
                    16.,
                ))
                .child(section.name()),
            );
        }

        let section = self.settings_section;
        let mut body = scroll_content()
            .max_w(px(780.))
            .mx_auto()
            .px(px(if compact { 20. } else { 30. }))
            .pt(px(24.))
            .pb(px(28.))
            .gap(px(8.));
        if let Some(src) = &self.connection_source {
            let mut route = row()
                .flex_wrap()
                .child(button(
                    "back-monitor",
                    "‹  모니터",
                    false,
                    c,
                    |b, _, _| {
                        b.page = Page::Monitor;
                        b.detail = b.chosen().is_some();
                        b.connection_source = None;
                        b.notice.clear();
                    },
                ))
                .child(txt(src.clone(), 13., SUB));
            if section == SettingsSection::Observation {
                route = route.child(button(
                    "all",
                    "모든 소스 보기",
                    false,
                    c,
                    |b, _, _| {
                        b.connection_source = None;
                        b.notice.clear();
                    },
                ));
                if let Some(guide) = source_guide(src) {
                    route = route.child(button(
                        "show-connection-guide",
                        "연결 방법 보기",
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
            body = body.child(route.mb(px(6.)));
        }
        body = body
            .child(
                txt(section.name(), 22., TEXT)
                    .font_weight(FontWeight::SEMIBOLD)
                    .mb(px(10.)),
            )
            .child(line());
        if !self.notice.is_empty() {
            body = body.child(
                txt(self.notice.clone(), 13., AMBER)
                    .px(px(10.))
                    .py(px(6.))
                    .bg(wash(AMBER))
                    .rounded(px(6.)),
            );
        }
        let (id, body) = match section {
            SettingsSection::General => ("settings-general", self.general_settings(body, c)),
            SettingsSection::Connections => {
                ("settings-connections", self.connection_settings(body, c))
            }
            SettingsSection::Observation => {
                ("settings-observation", self.observation_settings(body, c))
            }
        };
        panel()
            .flex_1()
            .child(
                row()
                    .gap_0()
                    .items_stretch()
                    .flex_1()
                    .min_h_0()
                    .child(rail)
                    .child(scroll(id, body)),
            )
            .max_w(px(1080.))
            .mx_auto()
    }

    fn general_settings(&self, body: Div, c: &Context<Self>) -> Div {
        let on = self.reduced;
        let body = body
            .child(
                row()
                    .py(px(12.))
                    .child(
                        col()
                            .flex_1()
                            .gap(px(4.))
                            .child(txt("움직임 줄이기", 14., TEXT))
                            .child(txt("시간축과 패널의 전환 효과를 줄입니다.", 12., SUB)),
                    )
                    .child(
                        control("reduced", "움직임 줄이기", on, c, |b, _, _| {
                            let on = !b.reduced;
                            let result = aitm::ipc::dir().and_then(|d| {
                                let path = d.join("reduce-motion");
                                if on {
                                    std::fs::create_dir_all(d)?;
                                    std::fs::write(path, b"1")?;
                                } else if path.exists() {
                                    std::fs::remove_file(path)?;
                                }
                                Ok(())
                            });
                            match result {
                                Ok(()) => {
                                    b.reduced = on;
                                    b.notice.clear();
                                }
                                Err(e) => b.notice = e.to_string(),
                            }
                        })
                        .role(Role::CheckBox)
                        .aria_toggled(if on { Toggled::True } else { Toggled::False })
                        .px(px(7.))
                        .bg(rgb(SURFACE))
                        .child(txt(if on { "켬" } else { "끔" }, 12., SUB))
                        .child(
                            row()
                                .w(px(34.))
                                .h(px(19.))
                                .px(px(3.))
                                .when(on, |r| r.justify_end())
                                .bg(rgb(if on { VIOLET } else { 0x45454f }))
                                .rounded_full()
                                .child(div().size(px(13.)).bg(rgb(TEXT)).rounded_full()),
                        ),
                    ),
            )
            .child(line());
        #[cfg(target_os = "macos")]
        let body = self.top_bar_settings(body, c);
        body
    }

    #[cfg(target_os = "macos")]
    fn top_bar_settings(&self, body: Div, c: &Context<Self>) -> Div {
        let selected = top_bar::mode();
        let hover = top_bar::hover_enabled();
        let mut choices = row().flex_wrap().gap(px(5.));
        for mode in top_bar::Mode::ALL {
            choices = choices.child(
                button(
                    format!("top-bar-{mode:?}"),
                    mode.label(),
                    selected == mode,
                    c,
                    move |b, _, c| {
                        b.notice = top_bar::set_mode(mode, c)
                            .err()
                            .map(|e| e.to_string())
                            .unwrap_or_default();
                    },
                )
                .aria_selected(selected == mode),
            );
        }
        body.child(
            col()
                .py(px(12.))
                .gap(px(7.))
                .child(txt("화면 상단 작업 상태", 14., TEXT))
                .child(txt(
                    "자동은 내장 화면의 물리 노치에 붙여 표시합니다. 플로팅 캡슐은 주 화면에 따로 표시합니다.",
                    12.,
                    SUB,
                ))
                .child(choices)
                .when(selected == top_bar::Mode::Auto, |body| {
                    body.child(
                        button("top-bar-hover", "호버로 펼치기", hover, c, |b, _, c| {
                            b.notice = top_bar::set_hover(!top_bar::hover_enabled(), c)
                                .err()
                                .map(|e| e.to_string())
                                .unwrap_or_default();
                        })
                        .aria_selected(hover),
                    )
                }),
        )
        .child(line())
    }
}
