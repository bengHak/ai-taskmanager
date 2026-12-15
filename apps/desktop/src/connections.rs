use super::*;
use aitm::setup::{ChromeHostBinaryStatus, ChromeHostStatus};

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
    script: Option<PathBuf>,
    extension: Option<PathBuf>,
    in_macos_bundle: bool,
}

impl SetupFiles {
    pub(super) fn binary_path(&self) -> &Path {
        &self.binary
    }

    pub(super) fn locate() -> Option<Self> {
        let exe = std::env::current_exe().ok()?;
        Self::locate_for_exe(&exe)
    }

    fn release_url_for_missing_file(&self, file: Option<&Path>) -> Option<String> {
        (self.in_macos_bundle && file.is_none()).then(|| {
            format!(
                "{}/tag/v{}",
                update::RELEASES_FALLBACK_URL,
                env!("CARGO_PKG_VERSION")
            )
        })
    }

    fn cli_commands(&self) -> impl Iterator<Item = (&'static str, &'static str, String)> {
        let py = if cfg!(windows) { "py" } else { "python3" };
        let prefix = if cfg!(windows) { "& " } else { "" };
        let binary = quote(&self.binary);
        let hooks = self.script.as_ref().map(|script| {
            [
                (
                    "hook-config",
                    t("Claude Code hook 설정", "Claude Code hook setup"),
                    format!(
                        "{py} {} claude --binary {binary} --output aitm-hooks.json",
                        quote(script)
                    ),
                ),
                (
                    "hook-start",
                    t("Claude Code 실행", "Launch Claude Code"),
                    "claude --settings ./aitm-hooks.json".into(),
                ),
            ]
        });
        hooks.into_iter().flatten().chain([
            (
                "gateway",
                "OpenClaw Gateway",
                format!("{prefix}{binary} openclaw"),
            ),
            (
                "orca-sync",
                t("Orca 세션 연결", "Connect Orca sessions"),
                format!("{prefix}{binary} orca"),
            ),
        ])
    }

    fn locate_for_exe(exe: &Path) -> Option<Self> {
        let binary = exe.with_file_name(format!("aitm{}", std::env::consts::EXE_SUFFIX));
        if !binary.is_file() {
            return None;
        }
        let extension_at = |dir: &Path| {
            let path = dir.join("extension");
            path.join("manifest.json").is_file().then_some(path)
        };
        let script_at = |dir: &Path| {
            [dir.join("configure.py"), dir.join("scripts/configure.py")]
                .into_iter()
                .find(|path| path.is_file())
        };
        if cfg!(target_os = "macos") {
            let in_bundle = exe
                .parent()
                .is_some_and(|dir| dir.ends_with("Contents/MacOS"))
                && exe
                    .ancestors()
                    .nth(3)
                    .and_then(Path::extension)
                    .is_some_and(|ext| ext == "app");
            // Optional files in a release are beside the app bundle. Only source
            // builds walk their ancestors to reach the repository's setup files.
            let mut roots = exe
                .ancestors()
                .skip(if in_bundle { 4 } else { 1 })
                .take(if in_bundle { 1 } else { usize::MAX });
            return Some(Self {
                binary,
                script: roots.clone().find_map(script_at),
                extension: roots.find_map(extension_at),
                in_macos_bundle: in_bundle,
            });
        }
        for dir in exe.ancestors().skip(1) {
            if let (Some(script), Some(extension)) = (script_at(dir), extension_at(dir)) {
                return Some(Self {
                    binary,
                    script: Some(script),
                    extension: Some(extension),
                    in_macos_bundle: false,
                });
            }
        }
        None
    }
}

fn setup_files_missing(details: Div) -> Div {
    details.child(txt(
        t(
            "연결 파일을 찾을 수 없습니다. 배포 ZIP을 한 폴더에 풀고 README.txt의 연결 절차를 확인하세요.",
            "Setup files not found. Extract the release ZIP into one folder and follow README.txt.",
        ),
        13.,
        AMBER,
    ))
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
            Self::Lost => (t("관측 끊김", "Disconnected"), RED),
            Self::Offline => (t("현재 연결 미확인", "Unverified"), AMBER),
            Self::Connected => (t("연결됨", "Connected"), GREEN),
            Self::Paused => (t("일시 정지", "Paused"), AMBER),
            Self::History => (t("기록만 있음", "History only"), SUB),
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
            .any(|s| !s.name.ends_with(" · 자동 감지") && !s.name.ends_with(" · Auto-discovered"))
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
                .child(
                    txt(
                        t("로컬 세션 자동 감지", "Local session auto-discovery"),
                        14.,
                        TEXT,
                    )
                    .font_weight(FontWeight::SEMIBOLD),
                )
                .child(txt(
                    t(
                        "지원하는 클라이언트에서 세션을 열면 모니터에 표시됩니다. Chrome과 직접 연결할 CLI는 아래 절차를 따르세요.",
                        "Sessions from supported clients appear automatically in Explorer. Follow the guides below for Chrome and manual CLI hooks.",
                    ),
                    13.,
                    SUB,
                )),
        );
        for (id, name, hint) in [
            (
                "chrome",
                t("Chrome 연결 방법", "How to Connect Chrome"),
                t(
                    "ChatGPT, Claude, Gemini, Grok 웹 대화",
                    "ChatGPT, Claude, Gemini, and Grok web chats",
                ),
            ),
            (
                "cli",
                t(
                    "Claude Code / CLI · 봇 연결 방법",
                    "How to Connect Claude Code / CLI & Bots",
                ),
                t(
                    "Claude Code hook과 OpenClaw Gateway",
                    "Claude Code hooks, OpenClaw Gateway, and Orca",
                ),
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
                    .h(px(density::SETTINGS_ACCORDION_H))
                    .w_full()
                    .px(px(12.))
                    .rounded_none()
                    .border_color(rgb(if open { RAISED } else { SURFACE }))
                    .bg(rgb(if open { RAISED } else { SURFACE }))
                    .child(
                        col()
                            .flex_1()
                            .gap(px(1.5))
                            .child(txt(name, 13., TEXT).font_weight(FontWeight::SEMIBOLD))
                            .child(txt(hint, 11.5, SUB)),
                    )
                    .child(glyph(
                        if open {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        SUB,
                        14.,
                    )),
                );
            if open {
                let details = col()
                    .gap(px(10.))
                    .p(px(12.))
                    .border_t_1()
                    .border_color(rgb(LINE));
                let details = match id {
                    "chrome" => self.chrome_setup(details, c),
                    _ => self.cli_setup(details, c),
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
                    && !self.data.is_paused(&s.source)
            })
            .map(Rc::as_ref)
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
            ChromeHostStatus::Registered {
                extension_id,
                binary_status: ChromeHostBinaryStatus::Ready,
                ..
            } => (
                "circle-check",
                if detected.is_some() { BLUE } else { SUB },
                t(
                    "Chrome 네이티브 브리지 등록됨",
                    "Chrome native bridge registered",
                )
                .to_owned(),
                extension_id
                    .as_deref()
                    .map(|id| format!("{} {}", t("확장 ID", "Extension ID"), short_extension_id(id)))
                    .unwrap_or_default(),
            ),
            ChromeHostStatus::Registered {
                binary_status: ChromeHostBinaryStatus::NotExecutable,
                ..
            } => (
                "circle-alert",
                AMBER,
                t("Chrome 브리지를 실행할 수 없습니다", "Chrome bridge cannot run").to_owned(),
                t(
                    "등록된 브리지 파일에 실행 권한이 없습니다.",
                    "The registered bridge file lacks execute permission.",
                )
                .to_owned(),
            ),
            ChromeHostStatus::Registered {
                binary_status: ChromeHostBinaryStatus::Missing,
                ..
            } => (
                "circle-alert",
                AMBER,
                t(
                    "브리지 실행 파일 재등록 필요",
                    "Bridge binary needs re-registration",
                )
                .to_owned(),
                t(
                    "이전에 등록한 브리지 경로가 변경되었습니다. 확장 ID를 입력해 다시 등록하세요.",
                    "The previously registered bridge path changed. Enter the extension ID to re-register.",
                )
                .to_owned(),
            ),
            ChromeHostStatus::InvalidTransport { .. } => (
                "circle-alert",
                AMBER,
                t("Chrome 브리지를 다시 등록하세요", "Re-register the Chrome bridge").to_owned(),
                t(
                    "브리지 등록의 전송 유형은 stdio여야 합니다.",
                    "The registration must use the stdio transport.",
                )
                .to_owned(),
            ),
            ChromeHostStatus::Invalid(reason) => (
                "circle-alert",
                AMBER,
                t("Chrome 브리지 설정 확인 필요", "Check Chrome bridge setup").to_owned(),
                reason.clone(),
            ),
            ChromeHostStatus::NotRegistered => (
                "globe",
                SUB,
                t("Chrome 브리지 미연결", "Chrome bridge not connected").to_owned(),
                t(
                    "아래 3단계를 한 번 완료하면 ChatGPT·Claude·Gemini·Grok 탭을 실시간으로 관측합니다.",
                    "Complete the 3 steps below once to observe ChatGPT, Claude, Gemini, and Grok tabs live.",
                )
                .to_owned(),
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
                            t("바로 재등록", "Re-register now"),
                            true,
                            c,
                            |b, _, _| b.repair_chrome_host(),
                        ))
                    })
                    .child(button(
                        "refresh-chrome-host",
                        t("상태 확인", "Check status"),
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
                    ChromeCheck::Checking => (
                        t(
                            "ChatGPT 원본 탭을 여는 중입니다.",
                            "Opening original ChatGPT tab…",
                        )
                        .into(),
                        SUB,
                    ),
                    ChromeCheck::Finished(Ok(())) if detected.is_some() => (
                        t(
                            "복귀 확인됨 · 원본 ChatGPT 탭을 열었습니다.",
                            "Verified · opened original ChatGPT tab.",
                        )
                        .into(),
                        GREEN,
                    ),
                    ChromeCheck::Finished(Err(error)) => (
                        format!("{} · {error}", t("복귀 실패", "Focus failed")),
                        AMBER,
                    ),
                    _ => match detected {
                        Some(s) => (
                            format!(
                                "{} · {}",
                                t("ChatGPT 탭 감지됨", "ChatGPT tab detected"),
                                session_label(s)
                            ),
                            BLUE,
                        ),
                        None => (
                            t(
                                "Chrome에서 기존 ChatGPT 대화 하나를 열거나 새로고침하세요. 탭이 감지되면 복귀를 테스트할 수 있습니다.",
                                "Open or refresh an existing ChatGPT conversation in Chrome to test tab focusing.",
                            )
                            .into(),
                            SUB,
                        ),
                    },
                };
                banner.child(
                    row()
                        .items_center()
                        .gap(px(8.))
                        .child(txt(status, 12., color).flex_1().min_w_0().whitespace_normal())
                        .when(
                            detected.is_some() && !matches!(self.chrome_check, ChromeCheck::Checking),
                            |r| {
                                r.child(button(
                                    "test-chrome-focus",
                                    t("원본 탭 열기 테스트", "Test opening original tab"),
                                    true,
                                    c,
                                    |b, _, c| b.test_chrome_focus(c),
                                ))
                            },
                        ),
                )
            })
    }

    pub(super) fn chrome_setup(&self, details: Div, c: &Context<Self>) -> Div {
        let Some(files) = &self.setup else {
            return setup_files_missing(details);
        };
        let binary = files.binary.clone();
        let extension = files.extension.as_ref();
        let extension_release = files.release_url_for_missing_file(files.extension.as_deref());
        let script = files.script.as_ref();
        let value = self.extension.read(c).value();
        let id = value.trim();
        let valid = aitm::setup::valid_chrome_extension_id(id);
        let details = details
            .child(self.chrome_host_banner(c))
            .child(
                col()
                    .gap(px(7.))
                    .child(connection_step(
                        1,
                        t("개발자 모드 켜기", "Enable Developer mode"),
                        t(
                            "Chrome 주소창에 chrome://extensions를 열어 우측 상단의 개발자 모드를 켜세요.",
                            "Open chrome://extensions in Chrome and enable Developer mode in the top-right corner.",
                        ),
                    ))
                    .child(row().pl(px(33.)).child(button(
                        "copy-chrome-url",
                        t("chrome://extensions 복사", "Copy chrome://extensions"),
                        false,
                        c,
                        |b, _, c| {
                            c.write_to_clipboard(ClipboardItem::new_string(
                                "chrome://extensions".into(),
                            ));
                            b.notice = t(
                                "chrome://extensions 주소를 복사했습니다. Chrome 주소창에 붙여넣어 여세요.",
                                "Copied chrome://extensions. Paste it into Chrome's address bar.",
                            )
                            .into();
                        },
                    ))),
            )
            .child(
                col()
                    .gap(px(7.))
                    .child(connection_step(
                        2,
                        t("AITM 확장 불러오기", "Load the AITM extension"),
                        if extension.is_some() {
                            t(
                                "‘압축해제된 확장 프로그램을 로드’를 누르고 아래 extension 폴더를 선택하세요.",
                                "Click 'Load unpacked' and select the extension folder below.",
                            )
                        } else if extension_release.is_some() {
                            t(
                                "릴리즈 페이지의 Assets에서 macOS ZIP을 다운로드하고 압축을 푸세요. Chrome에서 ‘압축해제된 확장 프로그램을 로드’를 눌러 extension/ 폴더를 선택하세요.",
                                "Under Assets, download and unzip the macOS ZIP. In Chrome, click 'Load unpacked' and select its extension/ folder.",
                            )
                        } else {
                            t(
                                "‘압축해제된 확장 프로그램을 로드’를 누르고 설치한 AITM과 같은 버전의 배포 ZIP을 푼 폴더에서 extension/을 선택하세요.",
                                "Click 'Load unpacked' and select extension/ from the extracted release ZIP for your installed AITM version.",
                            )
                        },
                    ))
                    .when_some(extension, |step, extension| {
                        let ext_dir = extension.clone();
                        let path = extension.display().to_string();
                        let actions = row()
                            .pl(px(33.))
                            .flex_wrap()
                            .gap(px(6.))
                            .child(button(
                                "open-extension-folder",
                                t("확장 폴더 열기", "Open extension folder"),
                                false,
                                c,
                                move |b, _, _| match open::that(&ext_dir) {
                                    Ok(()) => {
                                        b.notice = t(
                                            "확장 폴더를 열었습니다.",
                                            "Opened extension folder.",
                                        )
                                        .into()
                                    }
                                    Err(err) => {
                                        b.notice = if locale().is_en() {
                                            format!("Could not open extension folder. {err}")
                                        } else {
                                            format!("확장 폴더를 열지 못했습니다. {err}")
                                        }
                                    }
                                },
                            ))
                            .child(button(
                                "copy-extension",
                                t("확장 폴더 경로 복사", "Copy extension path"),
                                false,
                                c,
                                move |b, _, c| {
                                    c.write_to_clipboard(ClipboardItem::new_string(path.clone()));
                                    b.notice = t(
                                        "확장 폴더 경로를 복사했습니다.",
                                        "Copied extension folder path.",
                                    )
                                    .into();
                                },
                            ));
                        step.child(actions)
                    })
                    .when_some(extension_release, |step, url| {
                        step.child(row().pl(px(33.)).child(button(
                            "open-extension-release",
                            t("설치 버전 릴리즈 열기", "Open matching release"),
                            false,
                            c,
                            move |b, _, _| b.open_release_url(&url),
                        )))
                    }),
            )
            .child(connection_step(
                3,
                t("로컬 수집기 연결", "Register the native bridge"),
                if script.is_some() {
                    t(
                        "확장 카드의 32자 ID를 붙여넣은 뒤 바로 등록하거나, 터미널에서 등록 명령을 실행하세요.",
                        "Paste the 32-character extension ID and click Register directly, or run the command in a terminal.",
                    )
                } else {
                    t(
                        "확장 카드의 32자 ID를 붙여넣고 ‘바로 등록’을 누르세요.",
                        "Paste the 32-character ID from the extension card and click Register now.",
                    )
                },
            ));
        let mut form = col().pl(px(33.)).gap(px(7.)).child(
            div().max_w(px(380.)).child(
                Input::new(&self.extension)
                    .aria_label(t("Chrome 확장 ID (32자)", "Chrome extension ID (32 chars)")),
            ),
        );
        if valid {
            let register_id = id.to_owned();
            form = form.child(
                row()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(
                        button(
                            "register-direct",
                            t("바로 등록", "Register now"),
                            true,
                            c,
                            move |b, _, _| {
                                match aitm::setup::register_chrome_host(&binary, &register_id) {
                                    Ok(_) => {
                                        b.refresh_chrome_host();
                                        b.notice = t(
                                            "Chrome 네이티브 브리지를 등록했습니다. Chrome 대화 탭을 새로고침하거나 열어 확인하세요.",
                                            "Registered Chrome native bridge. Open or reload a chat tab in Chrome to verify.",
                                        )
                                        .into();
                                    }
                                    Err(err) => {
                                        b.notice = if locale().is_en() {
                                            format!("Failed to register Chrome bridge. {err}")
                                        } else {
                                            format!("Chrome 브리지 등록에 실패했습니다. {err}")
                                        };
                                    }
                                }
                            },
                        )
                        .border_color(rgb(GREEN))
                        .bg(wash(GREEN))
                        .text_color(rgb(TEXT)),
                    )
                    .when_some(script, |row, script| {
                        let py = if cfg!(windows) { "py" } else { "python3" };
                        let command = format!(
                            "{py} {} chrome --binary {} --extension-id {id} --register",
                            quote(script),
                            quote(&files.binary)
                        );
                        let copy_command = button(
                            "register",
                            t("등록 명령 복사", "Copy registration command"),
                            false,
                            c,
                            move |b, _, c| {
                                c.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                                b.notice = t(
                                    "등록 명령을 복사했습니다. 터미널에서 실행한 뒤 Chrome 대화 탭을 열어 확인하세요.",
                                    "Copied registration command. Run it in a terminal, then open a Chrome chat tab.",
                                )
                                .into();
                            },
                        );
                        row.child(copy_command)
                    }),
            );
        } else {
            form = form.child(txt(
                if id.is_empty() && script.is_some() {
                    t(
                        "등록 명령 복사 · 확장 ID 입력 필요",
                        "Enter a 32-character extension ID to register or copy the command",
                    )
                } else if id.is_empty() {
                    t(
                        "등록하려면 확장 ID 32자를 입력하세요.",
                        "Enter a 32-character extension ID to register",
                    )
                } else {
                    t(
                        "확장 ID는 a부터 p까지의 소문자 32자입니다.",
                        "Extension ID must be 32 lowercase letters from a to p.",
                    )
                },
                12.,
                if id.is_empty() { SUB } else { AMBER },
            ));
        }
        details.child(form)
    }

    pub(super) fn cli_setup(&self, mut details: Div, c: &Context<Self>) -> Div {
        let Some(files) = &self.setup else {
            return setup_files_missing(details);
        };
        if let Some(url) = files.release_url_for_missing_file(files.script.as_deref()) {
            details = details.child(
                col()
                    .gap(px(6.))
                    .child(
                        txt(
                            t(
                                "Claude Code hook을 설정하려면 설치 버전의 macOS ZIP에서 configure.py를 꺼내 AITM.app 옆에 두고 AITM을 다시 여세요.",
                                "For Claude Code hooks, extract configure.py from the matching macOS ZIP, place it next to AITM.app, and reopen AITM.",
                            ),
                            13.,
                            SUB,
                        )
                        .whitespace_normal(),
                    )
                    .child(row().child(button(
                        "open-hook-release",
                        t("설치 버전 릴리즈 열기", "Open matching release"),
                        false,
                        c,
                        move |b, _, _| b.open_release_url(&url),
                    ))),
            );
        }
        for (key, title, cmd) in files.cli_commands() {
            let copy_label = if locale().is_en() {
                format!("Copy {title} command")
            } else {
                format!("{title} 명령 복사")
            };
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
                    .child(
                        row().child(button(key, copy_label, false, c, move |b, _, c| {
                            c.write_to_clipboard(ClipboardItem::new_string(cmd.clone()));
                            b.notice = if locale().is_en() {
                                format!("Copied {title} command.")
                            } else {
                                format!("{title} 명령을 복사했습니다.")
                            };
                        })),
                    ),
            );
        }
        details.child(
            row()
                .gap(px(6.))
                .pt(px(2.))
                .child(glyph("shield-check", GREEN, 13.))
                .child(
                    txt(
                        t(
                            "프롬프트, 도구 인수, 응답 본문은 DB에 저장하지 않고 상태와 수치만 기록합니다.",
                            "Prompts, tool arguments, and response bodies are never stored in the DB—only status and metrics.",
                        ),
                        12.,
                        SUB,
                    )
                    .flex_1()
                    .min_w_0(),
                ),
        )
    }

    pub(super) fn observation_settings(&self, mut body: Div, c: &Context<Self>) -> Div {
        body = body.child(self.doctor_panel(c));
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
        for session in self.data.sessions.iter() {
            sources
                .entry(&session.source)
                .or_default()
                .sessions
                .push(session.as_ref());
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
                            t(
                                "수집기 연결을 기다리는 중입니다. 마지막 수신 기록을 표시합니다.",
                                "Waiting for collector connection. Showing last received state.",
                            ),
                            13.,
                            AMBER,
                        )
                        .flex_1()
                        .min_w_0()
                        .whitespace_normal(),
                    )
                    .child(button(
                        "observation-restart-collector",
                        t("수집기 재시작", "Restart collector"),
                        true,
                        c,
                        |b, _, c| b.restart_collector(c),
                    )),
            );
        }
        if sources.is_empty() {
            return body
                .child(
                    txt(
                        t("아직 감지된 소스가 없습니다", "No sources detected yet"),
                        15.,
                        TEXT,
                    )
                    .font_weight(FontWeight::SEMIBOLD),
                )
                .child(txt(
                    t(
                        "로컬 세션을 열거나 연결 설정에서 Chrome과 CLI 연결 방법을 확인하세요.",
                        "Open a local session or check Settings → Connections for Chrome and CLI setup.",
                    ),
                    13.,
                    SUB,
                ))
                .child(row().child(button(
                    "setup-empty",
                    t("연결 설정 열기", "Open Connections"),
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
                    || aitm::contains_lowercase(src, &query),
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
                                .aria_label(t("소스 검색", "Search sources")),
                        ),
                    )
                    .child(txt(
                        if locale().is_en() {
                            if sources.len() == total {
                                if total == 1 {
                                    "1 source".into()
                                } else {
                                    format!("{total} sources")
                                }
                            } else {
                                format!("{} / {total} sources", sources.len())
                            }
                        } else if sources.len() == total {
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
                                t("다시 스캔 중…", "Rescanning…")
                            } else {
                                t("로컬 다시 스캔", "Rescan local")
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
            } else if !scoped_browser && self.doctor.target.session.is_none() {
                body = body.child(row().child(button(
                    "observation-rescan",
                    if self.rescanning {
                        t("다시 스캔 중…", "Rescanning…")
                    } else {
                        t("로컬 다시 스캔", "Rescan local")
                    },
                    false,
                    c,
                    |b, _, c| b.rescan_local(c),
                )));
            }
        }
        if sources.is_empty() {
            return body.child(txt(
                t("검색과 일치하는 소스가 없습니다.", "No matching sources."),
                13.,
                SUB,
            ));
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
        let metadata = if locale().is_en() {
            let count = if info.sessions.len() == 1 {
                "1 session".into()
            } else {
                format!("{} sessions", info.sessions.len())
            };
            match info.last_seen() {
                Some(at) => format!("{count} · last recorded {}", clock(at)),
                None => count,
            }
        } else {
            match info.last_seen() {
                Some(at) => format!("세션 {}개 · 최근 기록 {}", info.sessions.len(), clock(at)),
                None => format!("세션 {}개", info.sessions.len()),
            }
        };
        let heading = col()
            .flex_1()
            .min_w_0()
            .gap(px(1.5))
            .child(txt(source.to_owned(), 13., TEXT).font_weight(FontWeight::SEMIBOLD))
            .child(txt(metadata.clone(), 11.5, SUB));
        let heading = if scoped {
            row()
                .flex_1()
                .min_w_0()
                .px(px(10.))
                .py(px(7.))
                .child(heading)
        } else {
            row().flex_1().min_w_0().child(
                control(
                    key.clone(),
                    format!("{source} {}", t("진단", "diagnostics")),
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
                .min_h(px(density::SETTINGS_OBS_ROW_MIN_H))
                .px(px(10.))
                .py(px(4.))
                .border_color(rgb(SURFACE))
                .child(glyph(
                    if open {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    },
                    SUB,
                    12.5,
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
        if !scoped {
            let source = source.to_owned();
            header = header.child(button(
                format!("doctor-{source}"),
                t("소스 진단", "Source Doctor"),
                false,
                c,
                move |b, _, c| b.open_doctor(source.clone(), None, c),
            ));
        }
        if !offline {
            let paused = info.paused;
            let action = if paused {
                t("관측 재개", "Resume")
            } else {
                t("관측 일시 정지", "Pause")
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
                                t("관측을 재개했습니다.", "Observation resumed.")
                            } else {
                                t("관측을 일시 정지했습니다.", "Observation paused.")
                            },
                        ) {
                            b.set_feed_paused(c, &source, !paused);
                            b.notice = format!("{source} · {}", b.notice);
                            b.poll_collector(c);
                            b.run_doctor(None, c);
                        }
                    }
                })
                .aria_label(format!("{source} {action}"))
                .mr(px(6.)),
            );
        }
        col().child(header).when(open, |row| {
            row.child(self.source_diagnostics(info, offline, c))
        })
    }

    fn source_diagnostics(
        &self,
        mut info: ObservedSource,
        offline: bool,
        c: &Context<Self>,
    ) -> Div {
        let mut body = col()
            .bg(rgb(BG))
            .border_t_1()
            .border_color(rgb(LINE))
            .px(px(12.))
            .py(px(9.))
            .gap(px(6.));
        if info.services.is_empty() && info.sessions.is_empty() {
            return body.child(txt(
                t(
                    "이 소스의 연결 기록이 아직 없습니다.",
                    "No connection history for this source yet.",
                ),
                13.,
                SUB,
            ));
        }
        if !info.services.is_empty() {
            body = body.child(
                txt(t("연결 경로", "Connection paths"), 12., SUB).font_weight(FontWeight::SEMIBOLD),
            );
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
                            .child(txt(
                                display_service_name(&service.name).into_owned(),
                                13.,
                                TEXT,
                            ))
                            .child(txt(
                                if locale().is_en() {
                                    let count = if service.sessions == 1 {
                                        "1 session".into()
                                    } else {
                                        format!("{} sessions", service.sessions)
                                    };
                                    if state == ObservationState::Connected {
                                        format!("{count} · {}", clock(service.at))
                                    } else {
                                        format!(
                                            "{count} at last connection · checked {}",
                                            clock(service.at)
                                        )
                                    }
                                } else if state == ObservationState::Connected {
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
            body = body.child(
                txt(t("세션과 최근 수신", "Sessions & last signal"), 12., SUB)
                    .font_weight(FontWeight::SEMIBOLD),
            );
        }
        info.sessions
            .sort_by_key(|session| std::cmp::Reverse(session.last));
        for session in info.sessions {
            let (status, color) = if info.paused {
                ObservationState::Paused.display()
            } else if offline {
                ObservationState::Offline.display()
            } else if session.observation_lost() && session.issue_acknowledged() {
                (t("관측 끊김 · 확인됨", "Disconnected · Acked"), SUB)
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
                            (true, true) => t("마지막 기록에서 연결됨", "Connected at last record"),
                            (true, false) => {
                                t("마지막 기록에서 연결 없음", "Disconnected at last record")
                            }
                            (false, true) => t("연결됨", "Connected"),
                            (false, false) => t("연결 없음", "Disconnected"),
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
                                if locale().is_en() {
                                    let count = if session.observers.len() == 1 {
                                        "1 observer".into()
                                    } else {
                                        format!("{} observers", session.observers.len())
                                    };
                                    format!("{count} · {}", clock(session.last))
                                } else {
                                    format!(
                                        "관측자 {}개 · {}",
                                        session.observers.len(),
                                        clock(session.last)
                                    )
                                },
                                12.,
                                SUB,
                            )),
                    )
                    .child(txt(status, 12., color))
                    .child({
                        let src = session.source.clone();
                        let sid = session.id.clone();
                        button(
                            format!("source-doctor-{}-{}", session.source, session.id),
                            "Doctor",
                            false,
                            c,
                            move |b, _, c| b.open_doctor(src.clone(), Some(sid.clone()), c),
                        )
                        .h(px(22.))
                        .px(px(7.))
                        .text_size(px(11.))
                    }),
            );
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::{ObservationState, ObservedSource};
    use aitm::{AgentState, Service, Session};

    #[cfg(target_os = "macos")]
    #[test]
    fn bundled_setup_uses_the_adjacent_binary_and_optional_release_files() {
        use super::SetupFiles;
        use std::fs;

        let root = std::env::temp_dir().join(format!("aitm-setup-{}", uuid::Uuid::new_v4()));
        let extracted = root.join("AITM");
        let app = extracted.join("AITM.app");
        let binaries = app.join("Contents/MacOS");
        let desktop = binaries.join("aitm-desktop");
        let binary = binaries.join("aitm");
        fs::create_dir_all(&binaries).unwrap();
        assert!(SetupFiles::locate_for_exe(&desktop).is_none());
        fs::write(&binary, []).unwrap();
        let extension = extracted.join("extension");
        fs::create_dir(&extension).unwrap();
        fs::write(extension.join("manifest.json"), "{}").unwrap();
        let files = SetupFiles::locate_for_exe(&desktop).unwrap();
        assert_eq!(files.extension.as_ref(), Some(&extension));
        assert!(
            files
                .release_url_for_missing_file(files.extension.as_deref())
                .is_none()
        );
        assert!(files.script.is_none());
        let script = extracted.join("configure.py");
        fs::write(&script, []).unwrap();
        let files = SetupFiles::locate_for_exe(&desktop).unwrap();
        assert_eq!(files.script.as_ref(), Some(&script));
        assert_eq!(files.binary, binary);
        assert!(
            files
                .release_url_for_missing_file(files.script.as_deref())
                .is_none()
        );
        assert_eq!(
            files
                .cli_commands()
                .map(|(key, _, _)| key)
                .collect::<Vec<_>>(),
            ["hook-config", "hook-start", "gateway", "orca-sync"]
        );

        let applications = root.join("Isolated Home/Applications");
        fs::create_dir_all(&applications).unwrap();
        let installed = applications.join("AITM.app");
        fs::rename(app, &installed).unwrap();
        // A parent of Applications can have another set of setup files.
        fs::create_dir(root.join("extension")).unwrap();
        fs::write(root.join("extension/manifest.json"), "{}").unwrap();
        fs::write(root.join("configure.py"), []).unwrap();
        let binaries = installed.join("Contents/MacOS");
        let files = SetupFiles::locate_for_exe(&binaries.join("aitm-desktop")).unwrap();
        assert_eq!(files.binary, binaries.join("aitm"));
        assert!(files.extension.is_none());
        assert!(files.script.is_none());
        let expected_url = concat!(
            "https://github.com/bengHak/ai-taskmanager/releases/tag/v",
            env!("CARGO_PKG_VERSION")
        );
        for file in [files.extension.as_deref(), files.script.as_deref()] {
            assert_eq!(
                files.release_url_for_missing_file(file).as_deref(),
                Some(expected_url)
            );
        }
        let binary = super::quote(&files.binary);
        assert_eq!(
            files
                .cli_commands()
                .map(|(key, _, command)| (key, command))
                .collect::<Vec<_>>(),
            [
                ("gateway", format!("{binary} openclaw")),
                ("orca-sync", format!("{binary} orca")),
            ]
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn stopped_auto_discovery_is_history_until_there_is_unsettled_work() {
        let service = Service {
            discovery: None,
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
