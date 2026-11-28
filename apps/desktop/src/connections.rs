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

impl Board {
    pub(super) fn connection_settings(&self, mut body: Div, c: &Context<Self>) -> Div {
        body = body.child(
            txt(
                "연결된 에이전트와 지원하는 로컬 세션을 자동으로 감지합니다.",
                13.,
                SUB,
            )
            .mb(px(12.)),
        );
        for (id, name) in [
            ("chrome", "Chrome 연결 방법"),
            ("cli", "Claude Code / CLI · 봇 연결 방법"),
        ] {
            let open = self.expanded.contains(id);
            body = body.child(
                control(id, name, open, c, move |b, _, _| {
                    if !b.expanded.remove(id) {
                        b.expanded.insert(id.into());
                    }
                })
                .aria_expanded(open)
                .h(px(42.))
                .px(px(12.))
                .text_size(px(13.))
                .child(glyph(
                    if open {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    },
                    SUB,
                    14.,
                ))
                .child(name)
                .mb(px(2.)),
            );
            if !open {
                continue;
            }
            let Some(files) = &self.setup else {
                body = body.child(txt(
                    "배포 ZIP을 한 폴더에 풀고 README.txt의 연결 절차를 확인하세요.",
                    13.,
                    SUB,
                ));
                continue;
            };
            let py = if cfg!(windows) { "py" } else { "python3" };
            if id == "chrome" {
                let path = files.extension.display().to_string();
                let ext = self.extension.read(c).value();
                let id = ext.trim();
                let valid = id.len() == 32 && id.bytes().all(|b| (b'a'..=b'p').contains(&b));
                body = body
                    .child(txt(
                        "1. chrome://extensions에서 개발자 모드를 켭니다.",
                        13.,
                        TEXT,
                    ))
                    .child(txt(
                        "2. ‘압축해제된 확장 프로그램을 로드’로 extension 폴더를 선택합니다.",
                        13.,
                        TEXT,
                    ))
                    .child(row().child(txt("…/extension", 12., SUB)).child(button(
                        "copy-extension",
                        "확장 폴더 경로 복사",
                        false,
                        c,
                        move |b, _, c| {
                            c.write_to_clipboard(ClipboardItem::new_string(path.clone()));
                            b.notice = "확장 폴더 경로를 복사했습니다.".into();
                        },
                    )))
                    .child(txt(
                        "3. 확장 ID를 입력하고 등록 명령을 터미널에서 실행하세요.",
                        13.,
                        TEXT,
                    ))
                    .child(
                        div()
                            .max_w(px(365.))
                            .child(Input::new(&self.extension).aria_label("Chrome 확장 ID (32자)")),
                    );
                let cmd = format!(
                    "{py} {} chrome --binary {} --extension-id {id} --register",
                    quote(&files.script),
                    quote(&files.binary)
                );
                if valid {
                    body = body.child(button(
                        "register",
                        "등록 명령 복사",
                        true,
                        c,
                        move |b, _, c| {
                            c.write_to_clipboard(ClipboardItem::new_string(cmd.clone()));
                            b.notice = "등록 명령을 복사했습니다.".into();
                        },
                    ));
                } else {
                    body = body.child(txt(
                        if id.is_empty() {
                            "등록 명령 복사 · 확장 ID 입력 필요"
                        } else {
                            "확장 ID는 a부터 p까지의 소문자 32자입니다."
                        },
                        12.,
                        if id.is_empty() { MUTED } else { AMBER },
                    ));
                }
            } else {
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
                    body = body
                        .child(section(title))
                        .child(txt(cmd.clone(), 12., SUB))
                        .child(row().flex_none().child(button(
                            key,
                            format!("{title} 명령 복사"),
                            false,
                            c,
                            move |b, _, c| {
                                c.write_to_clipboard(ClipboardItem::new_string(cmd.clone()));
                                b.notice = format!("{title} 명령을 복사했습니다.");
                            },
                        )));
                }
            }
        }
        body
    }

    pub(super) fn observation_settings(&self, mut body: Div, c: &Context<Self>) -> Div {
        let accept = |src: &str| self.connection_source.as_ref().is_none_or(|s| s == src);
        let offline = self.status.is_some();
        if offline {
            body = body.child(txt("수집기 연결 끊김 · 마지막 수신 기록", 13., AMBER));
        }
        for svc in self
            .data
            .services
            .iter()
            .filter(|s| accept(s.source_name()))
        {
            let paused = self.data.paused.iter().any(|s| s == svc.source_name());
            let (color, status) = if paused {
                (AMBER, "일시 정지")
            } else if offline {
                (AMBER, "현재 연결 미확인")
            } else if svc.connected {
                (GREEN, "연결됨")
            } else {
                (RED, "관측 끊김")
            };
            body = body.child(
                row()
                    .py(px(8.))
                    .flex_none()
                    .child(dot(color))
                    .child(
                        col()
                            .flex_1()
                            .gap(px(4.))
                            .child(txt(svc.name.clone(), 14., TEXT))
                            .child(txt(
                                format!(
                                    "{} · 마지막 관측 {}",
                                    if offline || paused || !svc.connected {
                                        format!("마지막 연결 시 세션 {}개", svc.sessions)
                                    } else if svc.sessions == 0
                                        && svc.name.ends_with(" · 자동 감지")
                                    {
                                        "프로세스 감지 · 식별된 세션 없음".into()
                                    } else {
                                        format!("세션 {}개", svc.sessions)
                                    },
                                    clock(svc.at)
                                ),
                                12.,
                                SUB,
                            )),
                    )
                    .child(txt(status, 12., color)),
            );
        }
        let sources: BTreeSet<_> = self
            .data
            .services
            .iter()
            .map(|s| s.source_name().to_string())
            .chain(self.data.sessions.iter().map(|s| s.source.clone()))
            .filter(|s| accept(s))
            .collect();
        if sources.is_empty() {
            body = body
                .child(section("아직 감지된 소스가 없습니다"))
                .child(txt(
                    "클라이언트에서 세션을 관측하면 모니터에 표시됩니다.",
                    13.,
                    SUB,
                ))
                .child(row().child(button(
                    "setup-empty",
                    "연결 설정 열기",
                    false,
                    c,
                    |b, _, _| {
                        b.settings_section = SettingsSection::Connections;
                        b.notice.clear();
                    },
                )));
        } else {
            body = body.child(section("소스별 관측"));
        }
        for src in sources {
            let paused = self.data.paused.contains(&src);
            let src2 = src.clone();
            body = body.child(
                row()
                    .flex_none()
                    .py(px(5.))
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .child(txt(src.clone(), 13., TEXT).flex_1().truncate())
                    .child(txt(
                        if paused {
                            "일시 정지됨"
                        } else if offline {
                            "현재 연결 미확인"
                        } else {
                            "관측 중"
                        },
                        12.,
                        if paused { AMBER } else { SUB },
                    ))
                    .child(
                        button(
                            format!("observe-{src}"),
                            if paused {
                                "관측 재개"
                            } else {
                                "일시 정지"
                            },
                            paused,
                            c,
                            move |b, _, c| {
                                if b.cmd(
                                    Request::Observe {
                                        source: src2.clone(),
                                        enabled: paused,
                                    },
                                    if paused {
                                        "관측을 재개했습니다."
                                    } else {
                                        "관측을 일시 정지했습니다."
                                    },
                                ) {
                                    b.edit_feed(c, |data| {
                                        data.paused.retain(|s| s != &src2);
                                        if !paused {
                                            data.paused.push(src2.clone());
                                        }
                                    });
                                    b.notice = format!("{src2} · {}", b.notice);
                                }
                            },
                        )
                        .role(Role::CheckBox)
                        .aria_label(src.clone())
                        .aria_toggled(if paused {
                            Toggled::False
                        } else {
                            Toggled::True
                        }),
                    ),
            );
        }
        let ss: Vec<_> = self
            .data
            .sessions
            .iter()
            .filter(|s| accept(&s.source))
            .collect();
        if !ss.is_empty() {
            body = body.child(section("관측자와 마지막 수신"));
        }
        for s in ss {
            let observers = s
                .observers
                .iter()
                .map(|(id, on)| {
                    let status = match (offline, on) {
                        (true, true) => "마지막 기록: 연결",
                        (true, false) => "마지막 기록: 연결 없음",
                        (false, true) => "연결",
                        (false, false) => "연결 없음",
                    };
                    format!("{id} · {status}")
                })
                .collect::<Vec<_>>()
                .join("\n");
            body = body.child(
                row()
                    .flex_none()
                    .py(px(2.))
                    .id(format!("observer-{}-{}", s.source, s.id))
                    .tooltip(tip(observers))
                    .child(dot(if offline || self.data.paused.contains(&s.source) {
                        AMBER
                    } else if s.connected() {
                        GREEN
                    } else if s.observation_lost() {
                        RED
                    } else {
                        MUTED
                    }))
                    .child(txt(session_label(s), 12., TEXT).flex_1().truncate())
                    .child(txt(
                        format!(
                            "{} · 관측자 {}개 · {}",
                            s.source,
                            s.observers.len(),
                            clock(s.last)
                        ),
                        12.,
                        SUB,
                    )),
            );
        }
        body
    }
}
