use super::*;
use std::path::{Path, PathBuf};

pub(super) struct SetupFiles {
    binary: PathBuf,
    script: PathBuf,
    extension: PathBuf,
}

impl SetupFiles {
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

fn connection_step(number: u8, title: &str, detail: &str) -> Div {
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
        if self.sessions.iter().any(|s| s.observation_lost()) {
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

    fn chrome_setup(&self, files: &SetupFiles, details: Div, c: &Context<Self>) -> Div {
        let path = files.extension.display().to_string();
        let value = self.extension.read(c).value();
        let id = value.trim();
        let valid = id.len() == 32 && id.bytes().all(|b| (b'a'..=b'p').contains(&b));
        let details = details
            .child(connection_step(
                1,
                "개발자 모드 켜기",
                "Chrome에서 chrome://extensions를 열고 개발자 모드를 켜세요.",
            ))
            .child(
                col()
                    .gap(px(7.))
                    .child(connection_step(
                        2,
                        "AITM 확장 불러오기",
                    "‘압축해제된 확장 프로그램을 로드’를 누르고, 복사한 확장 폴더 경로로 이동하세요.",
                    ))
                    .child(row().pl(px(33.)).child(button(
                        "copy-extension",
                        "확장 폴더 경로 복사",
                        false,
                        c,
                        move |b, _, c| {
                            c.write_to_clipboard(ClipboardItem::new_string(path.clone()));
                            b.notice = "확장 폴더 경로를 복사했습니다.".into();
                        },
                    ))),
            )
            .child(connection_step(
                3,
                "로컬 수집기 연결",
                "확장 카드의 ID를 붙여넣은 뒤 등록 명령을 복사해 터미널에서 실행하세요.",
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
            form = form.child(row().child(button("register", "등록 명령 복사", true, c, move |b, _, c| {
                c.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                b.notice = "등록 명령을 복사했습니다. 터미널에서 실행한 뒤 Chrome 대화 탭을 열어 확인하세요.".into();
            })));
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

    fn cli_setup(&self, files: &SetupFiles, mut details: Div, c: &Context<Self>) -> Div {
        let py = if cfg!(windows) { "py" } else { "python3" };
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
                format!(
                    "{}{} openclaw",
                    if cfg!(windows) { "& " } else { "" },
                    quote(&files.binary)
                ),
            ),
        ] {
            details = details.child(
                col()
                    .gap(px(6.))
                    .child(txt(title, 13., TEXT).font_weight(FontWeight::SEMIBOLD))
                    .child(txt(cmd.clone(), 12., SUB))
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
        details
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
            body = body.child(txt(
                "수집기 연결을 기다리는 중입니다. 마지막 수신 기록을 표시합니다.",
                13.,
                AMBER,
            ));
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
                    )),
            );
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
            let state = if info.paused {
                ObservationState::Paused
            } else if offline {
                ObservationState::Offline
            } else if session.observation_lost() {
                ObservationState::Lost
            } else if session.connected() {
                ObservationState::Connected
            } else {
                ObservationState::History
            };
            let (status, color) = state.display();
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
    }
}
