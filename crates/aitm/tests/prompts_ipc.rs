use aitm::{
    BrowserTurn, Change, Event,
    hooks::Hook,
    ipc::{Request, connect, read_json, send, write_json},
    navigation::{BrowserAck, BrowserCommand, BrowserPrompt},
};
use chrono::Utc;
use std::{
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

struct DaemonGuard(Child);

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn_daemon(home: &Path) -> DaemonGuard {
    let mut guard = DaemonGuard(
        Command::new(env!("CARGO_BIN_EXE_aitm-daemon"))
            .env("AITM_HOME", home)
            .env("AITM_AUTO_DISCOVERY", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn aitm-daemon"),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if let Some(status) = guard.0.try_wait().expect("poll daemon") {
            let mut err = String::new();
            if let Some(mut stderr) = guard.0.stderr.take() {
                use std::io::Read;
                let _ = stderr.read_to_string(&mut err);
            }
            panic!("aitm-daemon exited early ({status}): {err}");
        }
        if home.join("ipc.key").is_file() && send(Request::Snapshot).is_ok() {
            return guard;
        }
        thread::sleep(Duration::from_millis(50));
    }
    panic!("timed out waiting for aitm-daemon");
}

#[test]
fn in_memory_prompts_survive_completion_clear_on_pause_and_never_hit_sqlite_or_snapshot() {
    let dir = std::env::temp_dir().join(format!("aitm-prompts-ipc-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    // Single-test binary: setting AITM_HOME before spawning any threads is isolated to this test.
    unsafe {
        std::env::set_var("AITM_HOME", &dir);
    }

    {
        let _daemon = spawn_daemon(&dir);

        // 1. Claude Code hook UserPromptSubmit captures prompt in memory and retains it after Stop.
        send(Request::Hook {
            hook: Hook {
                process: None,
                session_id: "claude-s1".into(),
                hook_event_name: "UserPromptSubmit".into(),
                tool_use_id: None,
                turn_id: Some("t1".into()),
                notification_type: None,
                prompt: Some("SECRET_CLAUDE_PROMPT_1\n둘째 줄".into()),
                ..Default::default()
            },
        })
        .unwrap();
        send(Request::Hook {
            hook: Hook {
                process: None,
                session_id: "claude-s1".into(),
                hook_event_name: "Stop".into(),
                tool_use_id: None,
                turn_id: Some("t1".into()),
                notification_type: None,
                prompt: Some("SHOULD_BE_IGNORED_ON_STOP".into()),
                ..Default::default()
            },
        })
        .unwrap();

        let reply = send(Request::Prompts {
            sessions: vec![("Claude Code".into(), "claude-s1".into())],
        })
        .unwrap();
        let rev_after_first = reply.prompt_revision.expect("prompt_revision on Prompts");
        let prompts = reply.prompts.unwrap();
        assert_eq!(prompts.len(), 1);
        assert_eq!(prompts[0].text, "SECRET_CLAUDE_PROMPT_1\n둘째 줄");
        assert!(!prompts[0].truncated);

        // Request::Changes exposes the exact same prompt_revision and keeps it steady when unchanged.
        let changes1 = send(Request::Changes { after: None }).unwrap();
        assert_eq!(changes1.prompt_revision, Some(rev_after_first));
        let cursor = changes1.snapshot.unwrap().sync.unwrap().cursor;
        let changes_steady = send(Request::Changes {
            after: Some(cursor.clone()),
        })
        .unwrap();
        assert_eq!(changes_steady.prompt_revision, Some(rev_after_first));
        assert!(changes_steady.snapshot.unwrap().sessions.is_empty());

        // 2. Second UserPromptSubmit replaces the retained prompt and increments prompt_revision.
        send(Request::Hook {
            hook: Hook {
                process: None,
                session_id: "claude-s1".into(),
                hook_event_name: "UserPromptSubmit".into(),
                tool_use_id: None,
                turn_id: Some("t2".into()),
                notification_type: None,
                prompt: Some("SECRET_CLAUDE_PROMPT_2".into()),
                ..Default::default()
            },
        })
        .unwrap();
        let changes_after_second = send(Request::Changes {
            after: Some(cursor),
        })
        .unwrap();
        let rev_after_second = changes_after_second
            .prompt_revision
            .expect("prompt_revision on Changes");
        assert!(rev_after_second > rev_after_first);
        let prompts = send(Request::Prompts {
            sessions: vec![("Claude Code".into(), "claude-s1".into())],
        })
        .unwrap()
        .prompts
        .unwrap();
        assert_eq!(prompts[0].text, "SECRET_CLAUDE_PROMPT_2");

        // 3. Dedicated UpdatePrompt IPC sanitizes injected wrappers for Antigravity.
        send(Request::UpdatePrompt {
            source: "Antigravity".into(),
            session: "agy-s1".into(),
            request: None,
            text: "You are working inside Orca, a multi-agent IDE.\n---\n\n=== TASK ===\nSECRET_AGY_TASK"
                .into(),
        })
        .unwrap();
        let prompts = send(Request::Prompts {
            sessions: vec![("Antigravity".into(), "agy-s1".into())],
        })
        .unwrap()
        .prompts
        .unwrap();
        assert_eq!(prompts.len(), 1);
        assert_eq!(prompts[0].text, "SECRET_AGY_TASK");

        // 4. Snapshot and SQLite files must never contain prompt text.
        let snap = serde_json::to_string(&send(Request::Snapshot).unwrap().snapshot).unwrap();
        for secret in [
            "SECRET_CLAUDE_PROMPT_1",
            "SECRET_CLAUDE_PROMPT_2",
            "SECRET_AGY_TASK",
        ] {
            assert!(!snap.contains(secret), "snapshot leaked {secret}");
            for file in ["events.sqlite3", "events.sqlite3-wal"] {
                let path = dir.join(file);
                if path.is_file() {
                    let bytes = std::fs::read(&path).unwrap();
                    assert!(
                        !bytes.windows(secret.len()).any(|w| w == secret.as_bytes()),
                        "{file} persisted {secret}"
                    );
                }
            }
        }

        // 5. ChatGPT TurnSnapshot triggers background browser prompt fetch without deadlocking db,
        // updates when a new turn arrives, and never persists prompt text to SQLite or Snapshot.
        let profile = uuid::Uuid::new_v4().to_string();
        let source = format!("ChatGPT · {}", &profile[..8]);
        let observer = format!("{profile}-7");
        let mut browser_stream = connect(Request::ListenBrowser {
            profile: profile.clone(),
        })
        .unwrap();
        let browser_thread = thread::spawn(move || {
            for _ in 0..8 {
                let Ok(cmd) = read_json::<BrowserCommand>(&mut browser_stream, 8192) else {
                    break;
                };
                let ack = match cmd {
                    BrowserCommand::Ping { .. } => BrowserAck {
                        tab: None,
                        ok: true,
                        prompt: None,
                        focus_issue: None,
                    },
                    BrowserCommand::Prompt { request, .. } => BrowserAck {
                        tab: None,
                        ok: true,
                        prompt: Some(BrowserPrompt {
                            text: format!("SECRET_BROWSER_{request}"),
                            truncated: false,
                        }),
                        focus_issue: None,
                    },
                    _ => BrowserAck {
                        tab: None,
                        ok: false,
                        prompt: None,
                        focus_issue: None,
                    },
                };
                if write_json(&mut browser_stream, &ack).is_err() {
                    break;
                }
            }
        });
        // Give the daemon thread a moment to register the browser profile listener.
        thread::sleep(Duration::from_millis(100));
        for (seq, req_id) in [(1, "user-1"), (2, "user-2")] {
            send(Request::Ingest {
                event: Box::new(Event {
                    schema_version: 1,
                    event_id: format!("chat-{seq}"),
                    source_id: source.clone(),
                    session_id: "chat-s1".into(),
                    observer_id: observer.clone(),
                    epoch: 1,
                    seq,
                    observed_at: Utc::now(),
                    request_id: req_id.into(),
                    run_id: req_id.into(),
                    call_id: String::new(),
                    evidence: "화면 관측".into(),
                    change: Change::TurnSnapshot(BrowserTurn::Generating {
                        viewed: None,
                        title: Some("테스트 대화".into()),
                    }),
                }),
            })
            .unwrap();
            let expected = format!("SECRET_BROWSER_{req_id}");
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let list = send(Request::Prompts {
                    sessions: vec![(source.clone(), "chat-s1".into())],
                })
                .unwrap()
                .prompts
                .unwrap();
                if list.first().is_some_and(|p| p.text == expected) {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for {expected}, got {list:?}"
                );
                thread::sleep(Duration::from_millis(50));
            }
            // Snapshot must still respond immediately (no db deadlock) and stay prompt-free.
            let snap = serde_json::to_string(&send(Request::Snapshot).unwrap().snapshot).unwrap();
            assert!(!snap.contains("SECRET_BROWSER_"));
        }
        drop(browser_thread);

        // 6. Pausing a source clears its in-memory prompts, bumps prompt_revision,
        // and ignores further prompt updates.
        let rev_before_pause = send(Request::Changes { after: None })
            .unwrap()
            .prompt_revision
            .unwrap();
        send(Request::Observe {
            source: "Antigravity".into(),
            enabled: false,
        })
        .unwrap();
        let rev_after_pause = send(Request::Changes { after: None })
            .unwrap()
            .prompt_revision
            .unwrap();
        assert!(rev_after_pause > rev_before_pause);
        assert!(
            send(Request::Prompts {
                sessions: vec![("Antigravity".into(), "agy-s1".into())],
            })
            .unwrap()
            .prompts
            .unwrap()
            .is_empty()
        );
        send(Request::UpdatePrompt {
            source: "Antigravity".into(),
            session: "agy-s1".into(),
            request: None,
            text: "PAUSED_SHOULD_DROP".into(),
        })
        .unwrap();
        send(Request::Observe {
            source: "Antigravity".into(),
            enabled: true,
        })
        .unwrap();
        assert!(
            send(Request::Prompts {
                sessions: vec![("Antigravity".into(), "agy-s1".into())],
            })
            .unwrap()
            .prompts
            .unwrap()
            .is_empty()
        );
    }

    // 6. Restarting the daemon starts with an empty in-memory prompt cache.
    {
        let _restarted = spawn_daemon(&dir);
        let prompts = send(Request::Prompts {
            sessions: vec![("Claude Code".into(), "claude-s1".into())],
        })
        .unwrap()
        .prompts
        .unwrap();
        assert!(prompts.is_empty());
    }

    let _ = std::fs::remove_dir_all(&dir);
}
