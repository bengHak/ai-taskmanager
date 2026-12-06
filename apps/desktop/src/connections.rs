use super::*;

#[derive(Default)]
pub(super) enum ChromeCheck {
    #[default]
    Idle,
    Checking,
    Finished(Result<(), String>),
}
use std::path::{Path, PathBuf};

pub(super) struct SetupFiles {
    binary: PathBuf,
    script: PathBuf,
    extension: PathBuf,
}

impl SetupFiles {
    pub(super) fn binary_path(&self) -> &Path {
        &self.binary
    }

    pub(super) fn locate() -> Option<Self> {
        let exe = std::env::current_exe().ok()?;
        let binary = exe.with_file_name(format!("aitm{}", std::env::consts::EXE_SUFFIX));
        for dir in exe.ancestors().skip(1) {
            let extension = dir.join("extension");
            if !extension.join("manifest.json").is_file() {
                continue;
            }
            for script in [dir.join("configure.py"), dir.join("scripts/configure.py")] {
                if script.is_file() && binary.is_file() {
                    return Some(Self {
                        binary,
                        script,
                        extension,
                    });
                }
            }
        }
        None
    }
}

fn quote(path: &Path) -> String {
    let text = path.to_string_lossy();
    #[cfg(windows)]
    let escaped = text.replace('\'', "''");
    #[cfg(not(windows))]
    let escaped = text.replace('\'', "'\\''");
    format!("'{escaped}'")
}

pub(super) fn connection_step(number: u8, title: &str, detail: &str) -> Div {
    row()
        .items_start()
        .gap(px(10.))
        .child(
            txt(number.to_string(), 12., SUB)
                .size(px(23.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .bg(rgb(RAISED)),
        )
        .child(
            col()
                .flex_1()
                .gap(px(4.))
                .child(txt(title.to_owned(), 13., TEXT).font_weight(FontWeight::SEMIBOLD))
                .child(txt(detail.to_owned(), 13., SUB)),
        )
}

pub(super) fn short_extension_id(id: &str) -> String {
    if id.len() >= 12 {
        format!("{}…{}", &id[..6], &id[id.len() - 6..])
    } else {
        id.to_owned()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ObservationState {
    Lost,
    Offline,
    Connected,
    Paused,
    History,
}

impl ObservationState {
    fn display(self) -> (&'static str, u32) {
        match self {
            Self::Lost => ("관측 끊김", RED),
            Self::Offline => ("현재 연결 미확인", AMBER),
            Self::Connected => ("연결됨", GREEN),
            Self::Paused => ("일시 정지", AMBER),
            Self::History => ("기록만 있음", SUB),
        }
    }
}

#[derive(Default)]
struct ObservedSource<'a> {
    services: Vec<&'a aitm::Service>,
    sessions: Vec<&'a Session>,
    paused: bool,
}

impl ObservedSource<'_> {
    fn state(&self, offline: bool) -> ObservationState {
        if self.paused {
            return ObservationState::Paused;
        }
        if offline {
            return ObservationState::Offline;
        }
        if self
            .sessions
            .iter()
            .any(|s| s.observation_lost() && !s.issue_acknowledged())
        {
            return ObservationState::Lost;
        }
        if self.services.iter().any(|s| s.connected) || self.sessions.iter().any(|s| s.connected())
        {
            return ObservationState::Connected;
        }
        if self
            .services
            .iter()
            .any(|s| !s.name.ends_with(" · 자동 감지"))
        {
            return ObservationState::Lost;
        }
        ObservationState::History
    }

    fn last_seen(&self) -> Option<i64> {
        self.services
            .iter()
            .filter(|svc| svc.connected)
            .map(|svc| svc.at)
            .chain(self.sessions.iter().map(|session| session.last))
            .filter(|at| *at > 0)
            .max()
    }
}

impl Board {
    pub(super) fn connection_settings(&self, mut body: Div, c: &Context<Self>) -> Div {
        body = body.child(
            col()
                .gap(px(5.))
                .pb(px(5.))
                .child(txt("로컬 세션 자동 감지", 14., TEXT).font_weight(FontWeight::SEMIBOLD))
                .child(txt("지원하는 클라이언트에서 세션을 열면 모니터에 표시됩니다. Chrome과 직접 연결할 CLI는 아래 절차를 따르세요.", 13., SUB)),
        );
        for (id, name, hint) in [
            (
                "chrome",
                "Chrome 연결 방법",
                "ChatGPT, Claude, Gemini, Grok 웹 대화",
            ),
            (
                "cli",
                "Claude Code / CLI · 봇 연결 방법",
                "Claude Code hook과 OpenClaw Gateway",
            ),
        ] {
            let open = self.expanded.contains(id);
            let mut guide = col()
                .border_1()
                .border_color(rgb(LINE))
                .rounded(px(10.))
                .overflow_hidden()
                .child(
                    control(id, name, open, c, move |b, _, _| {
                        if !b.expanded.remove(id) {
                            b.expanded.insert(id.into());
                        }
                        b.notice.clear();
                    })
                    .aria_expanded(open)
                    .aria_description(hint)
                    .h(px(60.))
                    .w_full()
                    .px(px(14.))
                    .rounded_none()
                    .border_color(rgb(if open { RAISED } else { SURFACE }))
                    .bg(rgb(if open { RAISED } else { SURFACE }))
                    .child(
                        col()
                            .flex_1()
                            .gap(px(3.))
                            .child(txt(name, 14., TEXT).font_weight(FontWeight::SEMIBOLD))
                            .child(txt(hint, 12., SUB)),
                    )
                    .child(glyph(
                        if open {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        SUB,
                        15.,
                    )),
                );
            if open {
                let details = col()
                    .gap(px(13.))
                    .p(px(14.))
                    .border_t_1()
                    .border_color(rgb(LINE));
                let details = match (&self.setup, id) {
                    (Some(files), "chrome") => self.chrome_setup(files, details, c),
                    (Some(files), _) => self.cli_setup(files, details, c),
                    (None, _) => details.child(txt(
                        "연결 파일을 찾을 수 없습니다. 배포 ZIP을 한 폴더에 풀고 README.txt의 연결 절차를 확인하세요.",
                        13.,
                        AMBER,
                    )),
                };
                guide = guide.child(details);
            }
            body = body.child(guide);
        }
        body
    }

    fn chatgpt_test_target(&self) -> Option<&Session> {
        if self.status.is_some() {
            return None;
        }
        self.data
            .sessions
            .iter()
            .filter(|s| {
                s.browser_site() == Some("ChatGPT")
                    && s.connected()
                    && !self.data.paused.contains(&s.source)
            })
            .max_by_key(|s| {
                s.observers
                    .iter()
                    .filter(|(_, live)| **live)
                    .filter_map(|(id, _)| s.observed.get(id))
                    .max()
            })
    }

    fn test_chrome_focus(&mut self, c: &mut Context<Self>) {
        if matches!(self.chrome_check, ChromeCheck::Checking) {
            return;
        }
        let Some(session) = self.chatgpt_test_target() else {
            return;
        };
        let (source, session) = (session.source.clone(), session.id.clone());
        self.chrome_check = ChromeCheck::Checking;
        let task = c.background_executor().spawn(async move {
            send(Request::Focus { source, session })
                .map(|_| ())
                .map_err(|e| e.to_string())
        });
        c.spawn(async move |view, c| {
            let result = task.await;
            let _ = view.update(c, |view, c| {
                view.chrome_check = if matches!(view.chrome_check, ChromeCheck::Checking) {
                    ChromeCheck::Finished(result)
                } else {
                    return;
                };
                c.notify();
            });
        })
        .detach();
        c.notify();
    }

    pub(super) fn chrome_host_banner(&self, c: &Context<Self>) -> Div {
        let detected = self.chatgpt_test_target();
        let (icon, color, title_text, detail_text) = match &self.chrome_host {
            aitm::setup::ChromeHostStatus::Registered {
                extension_id,
                binary_exists: true,
                ..
            } => (
                "circle-check",
                if detected.is_some() { BLUE } else { SUB },
                "Chrome 네이티브 브리지 등록됨".to_owned(),
                extension_id
                    .as_deref()
                    .map(|id| format!("확장 ID {}", short_extension_id(id)))
                    .unwrap_or_default(),
            ),
            aitm::setup::ChromeHostStatus::Registered {
                binary_exists: false,
                ..
            } => (
                "circle-alert",
                AMBER,
                "브리지 실행 파일 재등록 필요".to_owned(),
                "이전에 등록한 브리지 경로가 변경되었습니다. 확장 ID를 입력해 다시 등록하세요.".to_owned(),
            ),
            aitm::setup::ChromeHostStatus::Invalid(reason) => (
                "circle-alert",
                AMBER,
                "Chrome 브리지 설정 확인 필요".to_owned(),
                reason.clone(),
            ),
            aitm::setup::ChromeHostStatus::NotRegistered => (
                "globe",
                SUB,
                "Chrome 브리지 미연결".to_owned(),
                "아래 3단계를 한 번 완료하면 ChatGPT·Claude·Gemini·Grok 탭을 실시간으로 관측합니다.".to_owned(),
            ),
        };
        let registered = self.chrome_host.is_ready();
        let needs_repair = !registered
            && self.chrome_host.extension_id().is_some()
            && self.aitm_binary_path().is_some();
        col()
            .px(px(12.))
            .py(px(10.))
            .gap(px(10.))
            .rounded(px(9.))
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(BG))
            .child(
                row()
                    .gap(px(8.))
                    .child(glyph(icon, color, 16.))
                    .child(
                        col()
                            .flex_1()
                            .gap(px(2.))
                            .child(txt(title_text, 13., color).font_weight(FontWeight::SEMIBOLD))
                            .when(!detail_text.is_empty(), |col| {
                                col.child(txt(detail_text, 12., SUB))
                            }),
                    )
                    .when(needs_repair, |r| {
                        r.child(button(
                            "repair-chrome-host-banner",
                            "바로 재등록",
                            true,
                            c,
                            |b, _, _| b.repair_chrome_host(),
                        ))
                    })
                    .child(button(
                        "refresh-chrome-host",
                        "상태 확인",
                        false,
                        c,
                        |b, _, _| {
                            b.refresh_chrome_host();
                            if !matches!(b.chrome_check, ChromeCheck::Checking) {
                                b.chrome_check = ChromeCheck::Idle;
                            }
                        },
                    )),
            )
            .when(registered, |banner| {
                let (status, color) = match &self.chrome_check {
                    ChromeCheck::Checking => ("ChatGPT 원본 탭을 여는 중입니다.".into(), SUB),
                    ChromeCheck::Finished(Ok(())) if detected.is_some() => ("복귀 확인됨 · 원본 ChatGPT 탭을 열었습니다.".into(), GREEN),
                    ChromeCheck::Finished(Err(error)) => (format!("복귀 실패 · {error}"), AMBER),
                    _ => match detected {
                        Some(s) => (format!("ChatGPT 탭 감지됨 · {}", session_label(s)), BLUE),
                        None => ("Chrome에서 기존 ChatGPT 대화 하나를 열거나 새로고침하세요. 탭이 감지되면 복귀를 테스트할 수 있습니다.".into(), SUB),
                    },
                };
                banner.child(
                    row().items_center().gap(px(8.)).child(txt(status, 12., color).flex_1().min_w_0().whitespace_normal())
                        .when(detected.is_some() && !matches!(self.chrome_check, ChromeCheck::Checking), |r| {
                            r.child(button("test-chrome-focus", "원본 탭 열기 테스트", true, c, |b, _, c| b.test_chrome_focus(c)))
                        }),
                )
            })
    }

    pub(super) fn chrome_setup(&self, files: &SetupFiles, details: Div, c: &Context<Self>) -> Div {
        let ext_dir = files.extension.clone();
        let path = files.extension.display().to_string();
        let binary = files.binary.clone();
        let value = self.extension.read(c).value();
        let id = value.trim().to_owned();
        let valid = aitm::setup::valid_chrome_extension_id(&id);
        let details = details
            .child(self.chrome_host_banner(c))
            .child(
                col()
                    .gap(px(7.))
                    .child(connection_step(
                        1,
                        "개발자 모드 켜기",
                        "Chrome 주소창에 chrome://extensions를 열어 우측 상단의 개발자 모드를 켜세요.",
                    ))
                    .child(row().pl(px(33.)).child(button(
                        "copy-chrome-url",
                        "chrome://extensions 복사",
                        false,
                        c,
                        |b, _, c| {
                            c.write_to_clipboard(ClipboardItem::new_string(
                                "chrome://extensions".into(),
                            ));
                            b.notice = "chrome://extensions 주소를 복사했습니다. Chrome 주소창에 붙여넣어 여세요.".into();
                        },
                    ))),
            )
            .child(
                col()
                    .gap(px(7.))
                    .child(connection_step(
                        2,
                        "AITM 확장 불러오기",
                        "‘압축해제된 확장 프로그램을 로드’를 누르고 아래 extension 폴더를 선택하세요.",
                    ))
                    .child(
                        row()
                            .pl(px(33.))
                            .flex_wrap()
                            .gap(px(6.))
                            .child(button(
                                "open-extension-folder",
                                "확장 폴더 열기",
                                false,
                                c,
                                move |b, _, _| match open::that(&ext_dir) {
                                    Ok(()) => b.notice = "확장 폴더를 열었습니다.".into(),
                                    Err(err) => {
                                        b.notice = format!("확장 폴더를 열지 못했습니다. {err}")
                                    }
                                },
                            ))
                            .child(button(
                                "copy-extension",
                                "확장 폴더 경로 복사",
                                false,
                                c,
                                move |b, _, c| {
                                    c.write_to_clipboard(ClipboardItem::new_string(path.clone()));
                                    b.notice = "확장 폴더 경로를 복사했습니다.".into();
                                },
                            )),
                    ),
            )
            .child(connection_step(
                3,
                "로컬 수집기 연결",
                "확장 카드의 32자 ID를 붙여넣은 뒤 바로 등록하거나, 터미널에서 등록 명령을 실행하세요.",
            ));
        let mut form = col().pl(px(33.)).gap(px(7.)).child(
            div()
                .max_w(px(380.))
                .child(Input::new(&self.extension).aria_label("Chrome 확장 ID (32자)")),
        );
        if valid {
            let py = if cfg!(windows) { "py" } else { "python3" };
            let command = format!(
                "{py} {} chrome --binary {} --extension-id {id} --register",
                quote(&files.script),
                quote(&files.binary)
            );
            let register_id = id.clone();
            form = form.child(
                row()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(
                        button("register-direct", "바로 등록", true, c, move |b, _, _| {
                            match aitm::setup::register_chrome_host(&binary, &register_id) {
                                Ok(_) => {
                                    b.refresh_chrome_host();
                                    b.notice = "Chrome 네이티브 브리지를 등록했습니다. Chrome 대화 탭을 새로고침하거나 열어 확인하세요.".into();
                                }
                                Err(err) => {
                                    b.notice = format!("Chrome 브리지 등록에 실패했습니다. {err}");
                                }
                            }
                        })
                        .border_color(rgb(GREEN))
                        .bg(wash(GREEN))
                        .text_color(rgb(TEXT)),
                    )
                    .child(button(
                        "register",
                        "등록 명령 복사",
                        false,
                        c,
                        move |b, _, c| {
                            c.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                            b.notice = "등록 명령을 복사했습니다. 터미널에서 실행한 뒤 Chrome 대화 탭을 열어 확인하세요.".into();
                        },
                    )),
            );
        } else {
            form = form.child(txt(
                if id.is_empty() {
                    "등록 명령 복사 · 확장 ID 입력 필요"
                } else {
                    "확장 ID는 a부터 p까지의 소문자 32자입니다."
                },
                12.,
                if id.is_empty() { SUB } else { AMBER },
            ));
        }
        details.child(form)
    }

    pub(super) fn cli_setup(&self, files: &SetupFiles, mut details: Div, c: &Context<Self>) -> Div {
        let py = if cfg!(windows) { "py" } else { "python3" };
        let prefix = if cfg!(windows) { "& " } else { "" };
        for (key, title, cmd) in [
            (
                "hook-config",
                "Claude Code hook 설정",
                format!(
                    "{py} {} claude --binary {} --output aitm-hooks.json",
                    quote(&files.script),
                    quote(&files.binary)
                ),
            ),
            (
                "hook-start",
                "Claude Code 실행",
                "claude --settings ./aitm-hooks.json".into(),
            ),
            (
                "gateway",
                "OpenClaw Gateway",
                format!("{prefix}{} openclaw", quote(&files.binary)),
            ),
            (
                "orca-sync",
                "Orca 세션 연결",
                format!("{prefix}{} orca", quote(&files.binary)),
            ),
        ] {
            details = details.child(
                col()
                    .gap(px(6.))
                    .child(txt(title, 13., TEXT).font_weight(FontWeight::SEMIBOLD))
                    .child(
                        txt(cmd.clone(), 12., SUB)
                            .px(px(10.))
                            .py(px(7.))
                            .rounded(px(7.))
                            .bg(rgb(BG))
                            .border_1()
                            .border_color(rgb(LINE)),
                    )
                    .child(row().child(button(
                        key,
                        format!("{title} 명령 복사"),
                        false,
                        c,
                        move |b, _, c| {
                            c.write_to_clipboard(ClipboardItem::new_string(cmd.clone()));
                            b.notice = format!("{title} 명령을 복사했습니다.");
                        },
                    ))),
            );
        }
        details.child(
            row()
                .gap(px(6.))
                .pt(px(2.))
                .child(glyph("shield-check", GREEN, 13.))
                .child(
                    txt(
                        "프롬프트, 도구 인수, 응답 본문은 DB에 저장하지 않고 상태와 수치만 기록합니다.",
                        12.,
                        SUB,
                    )
                    .flex_1()
                    .min_w_0(),
                ),
        )
    }

    pub(super) fn observation_settings(&self, mut body: Div, c: &Context<Self>) -> Div {
        let scoped = self.connection_source.as_deref();
        let offline = self.status.is_some();
        let mut sources = BTreeMap::<&str, ObservedSource>::new();
        for service in &self.data.services {
            sources
                .entry(service.source_name())
                .or_default()
                .services
                .push(service);
        }
        for session in &self.data.sessions {
            sources
                .entry(&session.source)
                .or_default()
                .sessions
                .push(session);
        }
        for source in &self.data.paused {
            sources.entry(source).or_default().paused = true;
        }
        if let Some(source) = scoped {
            sources.entry(source).or_default();
        }
        if offline {
            body = body.child(
                row()
                    .flex_wrap()
                    .gap(px(10.))
                    .child(
                        txt(
                            "수집기 연결을 기다리는 중입니다. 마지막 수신 기록을 표시합니다.",
                            13.,
                            AMBER,
                        )
                        .flex_1()
                        .min_w_0()
                        .whitespace_normal(),
                    )
                    .child(button(
                        "observation-restart-collector",
                        "수집기 재시작",
                        true,
                        c,
                        |b, _, c| b.restart_collector(c),
                    )),
            );
        }
        if sources.is_empty() {
            return body
                .child(
                    txt("아직 감지된 소스가 없습니다", 15., TEXT).font_weight(FontWeight::SEMIBOLD),
                )
                .child(txt(
                    "로컬 세션을 열거나 연결 설정에서 Chrome과 CLI 연결 방법을 확인하세요.",
                    13.,
                    SUB,
                ))
                .child(row().child(button(
                    "setup-empty",
                    "연결 설정 열기",
                    false,
                    c,
                    |b, _, _| {
                        b.open_settings(SettingsSection::Connections);
                    },
                )));
        }
        let query = self
            .observation_search
            .read(c)
            .value()
            .trim()
            .to_lowercase();
        let total = sources.len();
        let mut sources: Vec<_> = sources
            .into_iter()
            .filter(|(src, _)| {
                scoped.map_or_else(
                    || src.to_lowercase().contains(&query),
                    |current| current == *src,
                )
            })
            .collect();
        sources.sort_by_key(|(_, info)| info.state(offline));
        if scoped.is_none() {
            body = body.child(
                row()
                    .gap(px(12.))
                    .child(
                        div().flex_1().max_w(px(260.)).child(
                            Input::new(&self.observation_search)
                                .small()
                                .cleanable(true)
                                .aria_label("소스 검색"),
                        ),
                    )
                    .child(txt(
                        if sources.len() == total {
                            format!("{total}개 소스")
                        } else {
                            format!("{} / {total}개 소스", sources.len())
                        },
                        12.,
                        SUB,
                    ))
                    .when(!offline, |r| {
                        r.child(div().flex_1()).child(button(
                            "observation-rescan",
                            if self.rescanning {
                                "다시 스캔 중…"
                            } else {
                                "로컬 다시 스캔"
                            },
                            false,
                            c,
                            |b, _, c| b.rescan_local(c),
                        ))
                    }),
            );
        } else if !offline {
            let scoped_browser = sources
                .iter()
                .any(|(_, info)| info.sessions.iter().any(|s| s.browser_site().is_some()));
            if scoped_browser && !self.chrome_host.is_ready() {
                body = body.child(self.chrome_host_banner(c));
            } else if !scoped_browser {
                body = body.child(row().child(button(
                    "observation-rescan",
                    if self.rescanning {
                        "다시 스캔 중…"
                    } else {
                        "로컬 다시 스캔"
                    },
                    false,
                    c,
                    |b, _, c| b.rescan_local(c),
                )));
            }
        }
        if sources.is_empty() {
            return body.child(txt("검색과 일치하는 소스가 없습니다.", 13., SUB));
        }
        let mut list = col()
            .border_1()
            .border_color(rgb(LINE))
            .rounded(px(10.))
            .overflow_hidden();
        for (i, (source, info)) in sources.into_iter().enumerate() {
            if i > 0 {
                list = list.child(line());
            }
            list = list.child(self.observed_source(source, info, offline, scoped.is_some(), c));
        }
        body.child(list)
    }

    fn observed_source(
        &self,
        source: &str,
        info: ObservedSource,
        offline: bool,
        scoped: bool,
        c: &Context<Self>,
    ) -> Div {
        let key = format!("source-diagnostics-{source}");
        let open = scoped || self.expanded.contains(&key);
        let (status, color) = info.state(offline).display();
        let metadata = match info.last_seen() {
            Some(at) => format!("세션 {}개 · 최근 기록 {}", info.sessions.len(), clock(at)),
            None => format!("세션 {}개", info.sessions.len()),
        };
        let heading = col()
            .flex_1()
            .min_w_0()
            .gap(px(3.))
            .child(txt(source.to_owned(), 14., TEXT).font_weight(FontWeight::SEMIBOLD))
            .child(txt(metadata.clone(), 12., SUB));
        let heading = if scoped {
            row()
                .flex_1()
                .min_w_0()
                .px(px(12.))
                .py(px(10.))
                .child(heading)
        } else {
            row().flex_1().min_w_0().child(
                control(
                    key.clone(),
                    format!("{source} 진단"),
                    false,
                    c,
                    move |b, _, _| {
                        if !b.expanded.remove(&key) {
                            b.expanded.insert(key.clone());
                        }
                    },
                )
                .aria_expanded(open)
                .aria_description(metadata)
                .flex_1()
                .min_w_0()
                .h_auto()
                .min_h(px(56.))
                .px(px(10.))
                .py(px(6.))
                .border_color(rgb(SURFACE))
                .child(glyph(
                    if open {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    },
                    SUB,
                    13.,
                ))
                .child(heading),
            )
        };
        let mut header = row()
            .px(px(5.))
            .py(px(3.))
            .gap(px(10.))
            .child(heading)
            .child(
                row()
                    .flex_none()
                    .gap(px(5.))
                    .mr(px(7.))
                    .child(dot(color))
                    .child(txt(status, 12., color)),
            );
        if !offline {
            let paused = info.paused;
            let action = if paused {
                "관측 재개"
            } else {
                "관측 일시 정지"
            };
            let source = source.to_owned();
            header = header.child(
                button(format!("observe-{source}"), action, paused, c, {
                    let source = source.clone();
                    move |b, _, c| {
                        if b.cmd(
                            Request::Observe {
                                source: source.clone(),
                                enabled: paused,
                            },
                            if paused {
                                "관측을 재개했습니다."
                            } else {
                                "관측을 일시 정지했습니다."
                            },
                        ) {
                            b.edit_feed(c, |data| {
                                data.paused.retain(|s| s != &source);
                                if !paused {
                                    data.paused.push(source.clone());
                                }
                            });
                            b.notice = format!("{source} · {}", b.notice);
                            b.poll_collector(c);
                        }
                    }
                })
                .aria_label(format!("{source} {action}"))
                .mr(px(6.)),
            );
        }
        col().child(header).when(open, |row| {
            row.child(self.source_diagnostics(info, offline))
        })
    }

    fn source_diagnostics(&self, mut info: ObservedSource, offline: bool) -> Div {
        let mut body = col()
            .bg(rgb(BG))
            .border_t_1()
            .border_color(rgb(LINE))
            .px(px(15.))
            .py(px(11.))
            .gap(px(8.));
        if info.services.is_empty() && info.sessions.is_empty() {
            return body.child(txt("이 소스의 연결 기록이 아직 없습니다.", 13., SUB));
        }
        if !info.services.is_empty() {
            body = body.child(txt("연결 경로", 12., SUB).font_weight(FontWeight::SEMIBOLD));
        }
        let has_services = !info.services.is_empty();
        for service in info.services {
            let state = if info.paused {
                ObservationState::Paused
            } else if offline {
                ObservationState::Offline
            } else if service.connected {
                ObservationState::Connected
            } else {
                ObservationState::Lost
            };
            let (status, color) = state.display();
            body = body.child(
                row()
                    .items_start()
                    .child(
                        col()
                            .flex_1()
                            .gap(px(3.))
                            .child(txt(service.name.clone(), 13., TEXT))
                            .child(txt(
                                if state == ObservationState::Connected {
                                    format!("세션 {}개 · {}", service.sessions, clock(service.at))
                                } else {
                                    format!(
                                        "마지막 연결 시 세션 {}개 · 상태 확인 {}",
                                        service.sessions,
                                        clock(service.at)
                                    )
                                },
                                12.,
                                SUB,
                            )),
                    )
                    .child(txt(status, 12., color)),
            );
        }
        if !info.sessions.is_empty() {
            if has_services {
                body = body.child(line());
            }
            body = body.child(txt("세션과 최근 수신", 12., SUB).font_weight(FontWeight::SEMIBOLD));
        }
        info.sessions
            .sort_by_key(|session| std::cmp::Reverse(session.last));
        for session in info.sessions {
            let (status, color) = if info.paused {
                ObservationState::Paused.display()
            } else if offline {
                ObservationState::Offline.display()
            } else if session.observation_lost() && session.issue_acknowledged() {
                ("관측 끊김 · 확인됨", SUB)
            } else if session.observation_lost() {
                ObservationState::Lost.display()
            } else if session.connected() {
                ObservationState::Connected.display()
            } else {
                ObservationState::History.display()
            };
            let observers = session
                .observers
                .iter()
                .map(|(id, connected)| {
                    format!(
                        "{id} · {}",
                        match (offline || info.paused, connected) {
                            (true, true) => "마지막 기록에서 연결됨",
                            (true, false) => "마지막 기록에서 연결 없음",
                            (false, true) => "연결됨",
                            (false, false) => "연결 없음",
                        }
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            body = body.child(
                row()
                    .id(format!("observer-{}-{}", session.source, session.id))
                    .tooltip(tip(observers))
                    .child(
                        col()
                            .flex_1()
                            .gap(px(3.))
                            .child(txt(session_label(session), 13., TEXT))
                            .child(txt(
                                format!(
                                    "관측자 {}개 · {}",
                                    session.observers.len(),
                                    clock(session.last)
                                ),
                                12.,
                                SUB,
                            )),
                    )
                    .child(txt(status, 12., color)),
            );
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::{ObservationState, ObservedSource};
    use aitm::{AgentState, Service, Session};

    #[test]
    fn stopped_auto_discovery_is_history_until_there_is_unsettled_work() {
        let service = Service {
            name: "Hermes · 자동 감지".into(),
            source: Some("Hermes".into()),
            connected: false,
            sessions: 1,
            at: 2000,
        };
        let session = Session {
            agent_state: Some(AgentState::Done),
            last: 1000,
            ..Session::default()
        };
        let mut source = ObservedSource {
            services: vec![&service],
            sessions: vec![&session],
            paused: false,
        };
        assert!(source.state(false) == ObservationState::History);
        assert_eq!(source.last_seen(), Some(1000));

        let working = Session {
            agent_state: Some(AgentState::Working),
            ..session.clone()
        };
        source.sessions = vec![&working];
        assert!(source.state(false) == ObservationState::Lost);
        assert!(source.state(true) == ObservationState::Offline);
        source.paused = true;
        assert!(source.state(true) == ObservationState::Paused);

        let mut acked = working.clone();
        acked.acknowledged_issue = acked.current_issue();
        source.paused = false;
        source.sessions = vec![&acked];
        assert!(source.state(false) == ObservationState::History);
    }
}
