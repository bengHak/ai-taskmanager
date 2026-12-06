use aitm::{
    hooks::Hook,
    ipc::{Request, send},
};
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
            },
        })
        .unwrap();

        let prompts = send(Request::Prompts {
            sessions: vec![("Claude Code".into(), "claude-s1".into())],
        })
        .unwrap()
        .prompts
        .unwrap();
        assert_eq!(prompts.len(), 1);
        assert_eq!(prompts[0].text, "SECRET_CLAUDE_PROMPT_1\n둘째 줄");
        assert!(!prompts[0].truncated);

        // 2. Second UserPromptSubmit replaces the retained prompt.
        send(Request::Hook {
            hook: Hook {
                process: None,
                session_id: "claude-s1".into(),
                hook_event_name: "UserPromptSubmit".into(),
                tool_use_id: None,
                turn_id: Some("t2".into()),
                notification_type: None,
                prompt: Some("SECRET_CLAUDE_PROMPT_2".into()),
            },
        })
        .unwrap();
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

        // 5. Pausing a source clears its in-memory prompts and ignores further prompt updates.
        send(Request::Observe {
            source: "Antigravity".into(),
            enabled: false,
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
