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
                    tr(Msg::ConnectionsClaudeHookSetup),
                    format!(
                        "{py} {} claude --binary {binary} --output aitm-hooks.json",
                        quote(script)
                    ),
                ),
                (
                    "hook-start",
                    tr(Msg::ConnectionsLaunchClaudeCode),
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
                tr(Msg::ConnectionsConnectOrca),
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
    details.child(txt(tr(Msg::ConnectionsSetupFilesMissing), 13., AMBER))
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

fn chrome_test_target(data: &feed::FeedSnapshot) -> Option<&Session> {
    data.sessions
        .iter()
        .filter(|s| s.browser_site().is_some() && s.connected() && !data.is_paused(&s.source))
        .map(Rc::as_ref)
        .max_by_key(|s| {
            s.observers
                .iter()
                .filter(|(_, live)| **live)
                .filter_map(|(id, _)| s.observed.get(id))
                .max()
        })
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
            Self::Lost => (tr(Msg::CommonDisconnected), RED),
            Self::Offline => (tr(Msg::ConnectionsUnverified), AMBER),
            Self::Connected => (tr(Msg::CommonConnected), GREEN),
            Self::Paused => (tr(Msg::CommonPaused), SUB),
            Self::History => (tr(Msg::ConnectionsHistoryOnly), SUB),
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
        if self.sessions.iter().any(|s| s.observation_lost()) {
            return ObservationState::Lost;
        }
        if self.services.iter().any(|s| s.connected) || self.sessions.iter().any(|s| s.connected())
        {
            return ObservationState::Connected;
        }
        if self.services.iter().any(|s| {
            !s.name
                .ends_with(aitm::discovery::AUTO_DISCOVERED_SERVICE_SUFFIX)
                && !s.name.ends_with(" · Auto-discovered")
        }) {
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
                    txt(tr(Msg::ConnectionsLocalAutoDiscovery), 14., TEXT)
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(txt(tr(Msg::ConnectionsAutoAppearIntro), 13., SUB)),
        );
        for (id, name, hint) in [
            (
                "chrome",
                tr(Msg::ConnectionsHowToChrome),
                tr(Msg::ConnectionsWebChatsDesc),
            ),
            (
                "cli",
                tr(Msg::ConnectionsHowToCli),
                tr(Msg::ConnectionsCliBotsDesc),
            ),
        ] {
            let open = self.expanded.contains(id);
            let state = if id == "chrome" {
                match &self.chrome_host {
                    ChromeHostStatus::NotRegistered => tr(Msg::DoctorOptionalChrome),
                    host if host.is_ready() => tr(Msg::ConnectionsChromeBridgeRegistered),
                    _ => tr(Msg::ConnectionsCheckChromeBridge),
                }
            } else {
                tr(Msg::ConnectionsOptional)
            };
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
                    .aria_description(format!("{hint} · {state}"))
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
                            .child(txt(hint, 11.5, SUB).min_w_0().truncate()),
                    )
                    .child(tag(state, SUB).max_w(px(245.)).truncate())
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

    fn chrome_test_target(&self) -> Option<&Session> {
        if self.status.is_some() {
            return None;
        }
        chrome_test_target(&self.data)
    }

    fn test_chrome_focus(&mut self, c: &mut Context<Self>) {
        if matches!(self.chrome_check, ChromeCheck::Checking) {
            return;
        }
        let Some(session) = self.chrome_test_target() else {
            return;
        };
        let (source, session) = (session.source.clone(), session.id.clone());
        self.chrome_check = ChromeCheck::Checking;
        let task = c.background_executor().spawn(async move {
            send(Request::Focus { source, session })
                .map(|_| ())
                .map_err(|e| aitm::ipc::localize_error(&e, locale()))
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
        let detected = self.chrome_test_target();
        let (icon, color, title_text, detail_text) = match &self.chrome_host {
            ChromeHostStatus::Registered {
                extension_id,
                binary_status: ChromeHostBinaryStatus::Ready,
                ..
            } => (
                "circle-check",
                if detected.is_some() { BLUE } else { SUB },
                tr(Msg::ConnectionsChromeBridgeRegistered).to_owned(),
                extension_id
                    .as_deref()
                    .map(|id| format!("{} {}", tr(Msg::ConnectionsExtId), short_extension_id(id)))
                    .unwrap_or_default(),
            ),
            ChromeHostStatus::Registered {
                binary_status: ChromeHostBinaryStatus::NotExecutable,
                ..
            } => (
                "circle-alert",
                AMBER,
                tr(Msg::ConnectionsChromeBridgeCannotRun).to_owned(),
                tr(Msg::ConnectionsBridgeNoExec).to_owned(),
            ),
            ChromeHostStatus::Registered {
                binary_status: ChromeHostBinaryStatus::Missing,
                ..
            } => (
                "circle-alert",
                AMBER,
                tr(Msg::ConnectionsBridgeReregisterNeeded).to_owned(),
                tr(Msg::ConnectionsBridgePathChanged).to_owned(),
            ),
            ChromeHostStatus::InvalidTransport { .. } => (
                "circle-alert",
                AMBER,
                tr(Msg::ConnectionsReregisterChromeBridge).to_owned(),
                tr(Msg::ConnectionsBridgeStdioOnly).to_owned(),
            ),
            ChromeHostStatus::Invalid(reason) => (
                "circle-alert",
                AMBER,
                tr(Msg::ConnectionsCheckChromeBridge).to_owned(),
                reason.message_for(locale()).to_owned(),
            ),
            ChromeHostStatus::NotRegistered => (
                "globe",
                SUB,
                tr(Msg::ConnectionsChromeBridgeNotConnected).to_owned(),
                tr(Msg::ConnectionsChromeStepsIntro).to_owned(),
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
                            tr(Msg::ConnectionsReregisterNow),
                            true,
                            c,
                            |b, w, c| b.review_chrome_host(w, c),
                        ))
                    })
                    .child(button(
                        "refresh-chrome-host",
                        tr(Msg::ConnectionsCheckStatus),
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
                    ChromeCheck::Checking => (tr(Msg::ConnectionsOpeningWebTab).into(), SUB),
                    ChromeCheck::Finished(Ok(())) if detected.is_some() => {
                        (tr(Msg::ConnectionsVerifiedOpenedWebTab).into(), GREEN)
                    }
                    ChromeCheck::Finished(Err(error)) => (
                        format!("{} · {error}", tr(Msg::ConnectionsFocusFailed)),
                        AMBER,
                    ),
                    _ => match detected {
                        Some(s) => (
                            format!(
                                "{} · {} · {}",
                                tr(Msg::ConnectionsWebTabDetected),
                                s.browser_site().unwrap_or_default(),
                                session_label(s)
                            ),
                            BLUE,
                        ),
                        None => (tr(Msg::ConnectionsWebTestHint).into(), SUB),
                    },
                };
                banner.child(
                    row()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            txt(status, 12., color)
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal(),
                        )
                        .when(
                            detected.is_some()
                                && !matches!(self.chrome_check, ChromeCheck::Checking),
                            |r| {
                                r.child(button(
                                    "test-chrome-focus",
                                    tr(Msg::ConnectionsTestOpenTab),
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
                        tr(Msg::ConnectionsEnableDevMode),
                        tr(Msg::ConnectionsOpenChromeDevSteps),
                    ))
                    .child(row().pl(px(33.)).child(button(
                        "copy-chrome-url",
                        tr(Msg::ConnectionsCopyChromeUrl),
                        false,
                        c,
                        |b, _, c| {
                            c.write_to_clipboard(ClipboardItem::new_string(
                                "chrome://extensions".into(),
                            ));
                            b.notice = tr(Msg::ConnectionsCopiedChromeUrl).into();
                        },
                    ))),
            )
            .child(
                col()
                    .gap(px(7.))
                    .child(connection_step(
                        2,
                        tr(Msg::ConnectionsLoadAitmExt),
                        if extension.is_some() {
                            tr(Msg::ConnectionsLoadUnpackedFolder)
                        } else if extension_release.is_some() {
                            tr(Msg::ConnectionsDownloadMacosZipHint)
                        } else {
                            tr(Msg::ConnectionsLoadUnpackedZip)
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
                                tr(Msg::ConnectionsOpenExtFolder),
                                false,
                                c,
                                move |b, _, _| match open::that(&ext_dir) {
                                    Ok(()) => b.notice = tr(Msg::ConnectionsOpenedExtFolder).into(),
                                    Err(err) => {
                                        let err_s = err.to_string();
                                        b.notice = fmt(
                                            Msg::ConnectionsOpenExtFolderFailed,
                                            &[("err", &err_s)],
                                        );
                                    }
                                },
                            ))
                            .child(button(
                                "copy-extension",
                                tr(Msg::ConnectionsCopyExtPath),
                                false,
                                c,
                                move |b, _, c| {
                                    c.write_to_clipboard(ClipboardItem::new_string(path.clone()));
                                    b.notice = tr(Msg::ConnectionsCopiedExtPath).into();
                                },
                            ));
                        step.child(actions)
                    })
                    .when_some(extension_release, |step, url| {
                        step.child(row().pl(px(33.)).child(button(
                            "open-extension-release",
                            tr(Msg::ConnectionsOpenMatchingRelease),
                            false,
                            c,
                            move |b, _, _| b.open_release_url(&url),
                        )))
                    }),
            )
            .child(connection_step(
                3,
                tr(Msg::ConnectionsRegisterNativeBridge),
                if script.is_some() {
                    tr(Msg::ConnectionsPasteIdOrTerminal)
                } else {
                    tr(Msg::ConnectionsPasteIdRegister)
                },
            ));
        let mut form =
            col()
                .pl(px(33.))
                .gap(px(7.))
                .child(div().max_w(px(380.)).child(
                    Input::new(&self.extension).aria_label(tr(Msg::MainPlaceholderChromeExtId)),
                ));
        if valid {
            let register_id = id.to_owned();
            form = form.child(
                row()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(
                        button(
                            "register-direct",
                            tr(Msg::ConnectionsRegisterNow),
                            true,
                            c,
                            move |b, _, c| {
                                if b.extension.read(c).value().trim() != register_id {
                                    return;
                                }
                                match aitm::setup::register_chrome_host(&binary, &register_id) {
                                    Ok(_) => {
                                        b.refresh_chrome_host();
                                        b.notice = tr(Msg::ConnectionsRegisteredVerify).into();
                                    }
                                    Err(err) => {
                                        let err_s = err
                                            .downcast_ref::<aitm::setup::ChromeHostError>()
                                            .map(|e| e.message_for(locale()).to_owned())
                                            .unwrap_or_else(|| err.to_string());
                                        b.notice = fmt(
                                            Msg::ConnectionsRegisterBridgeFailed,
                                            &[("err", &err_s)],
                                        );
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
                            tr(Msg::ConnectionsCopyRegCmd),
                            false,
                            c,
                            move |b, _, c| {
                                c.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                                b.notice = tr(Msg::ConnectionsCopiedRegCmd).into();
                            },
                        );
                        row.child(copy_command)
                    }),
            );
        } else {
            let reason = if id.is_empty() {
                tr(Msg::ConnectionsEnterExtIdRegister)
            } else {
                tr(Msg::ConnectionsExtIdRule)
            };
            form = form.child(
                row()
                    .flex_wrap()
                    .gap(px(7.))
                    .child(
                        gpui::base::Button::new("register-direct")
                            .accessibility_id("register-direct")
                            .accessibility_label(format!(
                                "{} · {reason}",
                                tr(Msg::ConnectionsRegisterNow)
                            ))
                            .disabled(true)
                            .h(px(density::CONTROL_H))
                            .px(px(10.))
                            .rounded(px(6.))
                            .border_1()
                            .border_color(rgb(BORDER_NODE))
                            .bg(rgb(SURFACE_DIM))
                            .text_color(rgb(MUTED))
                            .child(tr(Msg::ConnectionsRegisterNow)),
                    )
                    .child(
                        txt(reason, 12., if id.is_empty() { SUB } else { AMBER })
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal(),
                    ),
            );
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
                    .child(txt(tr(Msg::ConnectionsConfigurePyHint), 13., SUB).whitespace_normal())
                    .child(row().child(button(
                        "open-hook-release",
                        tr(Msg::ConnectionsOpenMatchingRelease),
                        false,
                        c,
                        move |b, _, _| b.open_release_url(&url),
                    ))),
            );
        }
        for (key, title, cmd) in files.cli_commands() {
            let copy_label = fmt(Msg::ConnectionsCopyCliCmd, &[("title", title)]);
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
                            b.notice = fmt(Msg::ConnectionsCopiedCliCmd, &[("title", title)]);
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
                    txt(tr(Msg::ConnectionsPrivacyNote), 12., SUB)
                        .flex_1()
                        .min_w_0(),
                ),
        )
    }

    pub(super) fn observation_settings(&self, mut body: Div, c: &Context<Self>) -> Div {
        body = body.child(self.doctor_panel(c));
        if self.doctor.in_review() {
            return body;
        }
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
            if let Some(id) = self.doctor.target.session.as_deref()
                && (id != session.id || scoped != Some(session.source.as_str()))
            {
                continue;
            }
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
                        txt(tr(Msg::ConnectionsWaitingCollectorLastState), 13., AMBER)
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal(),
                    )
                    .child(button(
                        "observation-restart-collector",
                        tr(Msg::CommonRestartCollector),
                        true,
                        c,
                        |b, _, c| b.restart_collector(c),
                    )),
            );
        }
        if sources.is_empty() {
            return body
                .child(
                    txt(tr(Msg::ConnectionsNoSourcesYet), 15., TEXT)
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(txt(tr(Msg::ConnectionsEmptyHint), 13., SUB))
                .child(row().child(button(
                    "setup-empty",
                    tr(Msg::ConnectionsOpenConnections),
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
                                .aria_label(tr(Msg::ConnectionsSearchSources)),
                        ),
                    )
                    .child(txt(
                        if sources.len() == total {
                            plural(
                                Msg::ConnectionsSourceCountOne,
                                Msg::ConnectionsSourceCountOther,
                                total,
                            )
                        } else {
                            let shown_s = sources.len().to_string();
                            let total_s = total.to_string();
                            fmt(
                                Msg::ConnectionsSourceCountFiltered,
                                &[("shown", &shown_s), ("total", &total_s)],
                            )
                        },
                        12.,
                        SUB,
                    ))
                    .when(!offline, |r| {
                        r.child(div().flex_1()).child(button(
                            "observation-rescan",
                            if self.rescanning {
                                tr(Msg::DetailRescanning)
                            } else {
                                tr(Msg::ConnectionsRescanLocal)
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
                body = body
                    .child(self.chrome_host_banner(c))
                    .child(row().child(button(
                        "observation-connect-chrome",
                        tr(Msg::ConnectionsHowToChrome),
                        false,
                        c,
                        |b, _, _| {
                            b.open_settings(SettingsSection::Connections);
                            b.expanded.insert("chrome".into());
                        },
                    )));
            } else if !scoped_browser && self.doctor.target.session.is_none() {
                body = body.child(row().child(button(
                    "observation-rescan",
                    if self.rescanning {
                        tr(Msg::DetailRescanning)
                    } else {
                        tr(Msg::ConnectionsRescanLocal)
                    },
                    false,
                    c,
                    |b, _, c| b.rescan_local(c),
                )));
            }
        }
        if sources.is_empty() {
            return body.child(txt(tr(Msg::ConnectionsNoMatchingSources), 13., SUB));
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
            Some(at) => {
                let time_s = clock(at);
                plural_with(
                    Msg::ConnectionsMetaSessionsLastOne,
                    Msg::ConnectionsMetaSessionsLastOther,
                    info.sessions.len(),
                    &[("time", &time_s)],
                )
            }
            None => plural(
                Msg::ConnectionsMetaSessionsOnlyOne,
                Msg::ConnectionsMetaSessionsOnlyOther,
                info.sessions.len(),
            ),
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
                    fmt(Msg::ConnectionsSourceDiagnostics, &[("source", source)]),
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
                tr(Msg::ConnectionsInspectSource),
                false,
                c,
                move |b, _, c| b.open_doctor(source.clone(), None, c),
            ));
        }
        if !offline {
            let paused = info.paused;
            let action = if paused {
                tr(Msg::CommonResume)
            } else {
                tr(Msg::CommonPause)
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
                                tr(Msg::ConnectionsNoticeResumed)
                            } else {
                                tr(Msg::ConnectionsNoticePaused)
                            },
                        ) {
                            b.set_feed_paused(c, &source, !paused);
                            b.notice = format!("{source} · {}", b.notice);
                            b.poll_collector(c);
                            b.check_doctor(c);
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
            return body.child(txt(tr(Msg::ConnectionsNoHistoryForSource), 13., SUB));
        }
        if !info.services.is_empty() {
            body = body.child(
                txt(tr(Msg::ConnectionsConnectionPaths), 12., SUB)
                    .font_weight(FontWeight::SEMIBOLD),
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
                                {
                                    let time_s = clock(service.at);
                                    if state == ObservationState::Connected {
                                        plural_with(
                                            Msg::ConnectionsServiceSessionsConnectedOne,
                                            Msg::ConnectionsServiceSessionsConnectedOther,
                                            service.sessions,
                                            &[("time", &time_s)],
                                        )
                                    } else {
                                        plural_with(
                                            Msg::ConnectionsServiceSessionsLastConnOne,
                                            Msg::ConnectionsServiceSessionsLastConnOther,
                                            service.sessions,
                                            &[("time", &time_s)],
                                        )
                                    }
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
                txt(tr(Msg::ConnectionsSessionsLastSignal), 12., SUB)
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
                            (true, true) => tr(Msg::ConnectionsConnectedLastRecord),
                            (true, false) => {
                                tr(Msg::ConnectionsDisconnectedLastRecord)
                            }
                            (false, true) => tr(Msg::CommonConnected),
                            (false, false) => tr(Msg::CommonDisconnectedNone),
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
                                {
                                    let time_s = session
                                        .confirmed_at()
                                        .map_or_else(|| "—".to_owned(), clock);
                                    plural_with(
                                        Msg::ConnectionsObserverCountOne,
                                        Msg::ConnectionsObserverCountOther,
                                        session.observers.len(),
                                        &[("time", &time_s)],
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

    #[test]
    fn chrome_guide_targets_the_latest_live_unpaused_web_tab() {
        let tab = |source: &str, time, live| Session {
            source: source.into(),
            observed: [("tab".into(), time)].into(),
            observers: [("tab".into(), live)].into(),
            ..Default::default()
        };
        for site in ["ChatGPT", "Claude", "Gemini", "Grok"] {
            let source = format!("{site} · 1234abcd");
            let data = super::feed::FeedSnapshot::from_snapshot(aitm::Snapshot {
                sessions: vec![
                    tab("Claude · 00000000", 1, true),
                    tab(&source, 2, true),
                    tab("Gemini CLI", 3, true),
                    tab("Grok Build", 4, true),
                    tab("Gemini · 87654321", 5, false),
                    tab("Grok · 12345678", 6, true),
                    tab("ChatGPT · 예시", 7, true),
                ],
                paused: vec!["Grok · 12345678".into()],
                ..Default::default()
            });
            assert_eq!(super::chrome_test_target(&data).unwrap().source, source);
        }
    }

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
        assert!(source.state(false) == ObservationState::Lost);
    }
}
