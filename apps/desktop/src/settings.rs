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
        .child(txt(if on { "켬" } else { "끔" }, 12., SUB))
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
            Err(e) => self.notice = format!("움직임 설정을 저장하지 못했습니다. {e}"),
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
            Err(e) => self.notice = format!("타임라인 설정을 저장하지 못했습니다. {e}"),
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
            Err(e) => self.notice = format!("프롬프트 표시 설정을 저장하지 못했습니다. {e}"),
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
                .child(section.name()),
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
            "‹  모니터",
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
                "모든 소스 보기",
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
        let body = body
            .child(
                row()
                    .py(px(9.))
                    .gap(px(20.))
                    .child(preference_title(
                        "타임라인 표시",
                        "모니터에 세션별 활동 막대와 시간 탐색 도구를 표시합니다.",
                    ))
                    .child(setting_switch(
                        "show-timeline",
                        "타임라인 표시",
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
                        "마지막 프롬프트 표시",
                        "세션 목록과 상세에 각 세션의 마지막 사용자 프롬프트를 작게 표시합니다. 본문은 메모리에만 유지합니다.",
                    ))
                    .child(setting_switch(
                        "show-prompts",
                        "마지막 프롬프트 표시",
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
                        "움직임 줄이기",
                        "시간축의 이동과 패널 전환 효과를 줄입니다.",
                    ))
                    .child(setting_switch(
                        "reduced",
                        "움직임 줄이기",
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
                            "확인 필요 전역 단축키",
                            "⌃⌥⌘A로 확인이 필요한 세션을 엽니다. 창을 닫아도 사용할 수 있습니다.",
                        )
                        .children(
                            attention::registration_error().map(|error| txt(error, 12., AMBER)),
                        ),
                    )
                    .child(setting_switch(
                        "attention-hotkey",
                        "확인 필요 전역 단축키",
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
                        "목록 열기",
                        false,
                        c,
                        |_, _, c| {
                            c.defer(attention::show);
                        },
                    )),
            );
        body.child(line()).child(
            row()
                .py(px(9.))
                .gap(px(20.))
                .child(preference_title(
                    "시작 가이드",
                    "상태 그룹 안내, 연결 절차, 상단 표시 방식과 핵심 단축키를 다시 확인합니다.",
                ))
                .child(button(
                    "reopen-onboarding",
                    "시작 가이드 열기",
                    false,
                    c,
                    |b, _, _| b.open_onboarding(true),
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
                                format!("표시 방식을 저장하지 못했습니다. {e}")
                            });
                    },
                )
                .h(px(34.))
                .aria_selected(selected == mode),
            );
        }
        let description = match selected {
            Mode::Off => "모니터 창에서 작업 상태를 확인합니다.",
            Mode::Auto => "노치가 있는 화면에서는 노치 양옆에, 그 외에는 메뉴 막대에 표시합니다.",
            Mode::Capsule => "주 화면 상단에 플로팅 캡슐을 표시합니다.",
            Mode::Menu => "메뉴 막대 아이콘을 눌러 작업 상태를 엽니다.",
        };
        body.child(
            col()
                .py(px(7.))
                .gap(px(9.))
                .child(preference_title(
                    "화면 상단 작업 상태",
                    "모니터 창을 닫아도 확인할 수 있는 표시 방식을 선택합니다.",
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
                                "마우스를 올려 펼치기",
                                "노치 양옆의 작업 상태가 표시될 때 적용합니다.",
                            ))
                            .child(setting_switch(
                                "top-bar-hover",
                                "마우스를 올려 펼치기",
                                hover,
                                c,
                                |b, _, c| {
                                    b.notice = top_bar::set_hover(!top_bar::hover_enabled(), c)
                                        .err()
                                        .map_or_else(String::new, |e| {
                                            format!("펼치기 설정을 저장하지 못했습니다. {e}")
                                        });
                                },
                            )),
                    )
                }),
        )
    }
}
