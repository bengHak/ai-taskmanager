use super::*;
use std::fs;

const ID: &str = "00000000-0000-0000-0000-000000000001";
const MODEL: &str = "gpt-5.3-codex";

fn fixture() -> (tempfile::TempDir, Scope, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().to_owned();
    fs::create_dir(home.join("sessions")).unwrap();
    let path = home.join("sessions").join(format!("rollout-{ID}.jsonl"));
    let db = rusqlite::Connection::open(home.join("state_5.sqlite")).unwrap();
    db.execute_batch("CREATE TABLE threads(id TEXT,rollout_path TEXT,model TEXT,model_provider TEXT,archived INTEGER)").unwrap();
    db.execute(
        "INSERT INTO threads VALUES(?,?,?,'openai',0)",
        [ID, path.to_str().unwrap(), MODEL],
    )
    .unwrap();
    fs::write(&path,format!("{}\n{}\n{}\n{}\n{}\n{}\n{}\n",
        json!({"type":"session_meta","payload":{"id":ID,"model_provider":"openai"}}),
        json!({"type":"turn_context","payload":{"model":MODEL}}),
        json!({"type":"event_msg","payload":{"type":"user_message","message":"Check search sorting"}}),
        json!({"type":"response_item","payload":{"type":"reasoning","summary":"PRIVATE"}}),
        json!({"type":"response_item","payload":{"type":"function_call","name":"apply_patch","arguments":"PRIVATE"}}),
        json!({"type":"response_item","payload":{"type":"function_call_output","output":"PRIVATE"}}),
        json!({"type":"event_msg","payload":{"type":"agent_message","message":"Comparing search keys"}})
    )).unwrap();
    let scope = Scope {
        profile: Profile { codex: true, home },
        id: ID.into(),
        model: Some(MODEL.into()),
        locale: Locale::En,
        project: None,
        owner_required: false,
    };
    (tmp, scope, path)
}
fn append(path: &Path, record: Value) {
    use std::io::Write;
    writeln!(
        fs::OpenOptions::new().append(true).open(path).unwrap(),
        "{record}"
    )
    .unwrap();
}
#[test]
fn inspect_is_scoped_and_only_public_changes_affect_calls() {
    let (_tmp, mut scope, path) = fixture();
    let input = scope.inspect().unwrap();
    let v: Value = serde_json::from_str(&input.evidence.data).unwrap();
    assert_eq!(
        v,
        json!({"request":"Check search sorting","operation":"edit","public_update":"Comparing search keys","language":"en"})
    );
    append(
        &path,
        json!({"type":"response_item","payload":{"type":"function_call_output","output":"PRIVATE"}}),
    );
    assert_eq!(input.fingerprint, scope.inspect().unwrap().fingerprint);
    append(
        &path,
        json!({"type":"event_msg","payload":{"type":"agent_message","message":"Reviewing pagination"}}),
    );
    assert_ne!(input.fingerprint, scope.inspect().unwrap().fingerprint);
    let budget = Budget {
        cancel: Cancel::default(),
        deadline: Instant::now() + Duration::from_secs(5),
    };
    assert_eq!(input.recheck(&budget), Err(Issue::Changed));
    scope.locale = Locale::Ko;
    assert!(scope.inspect().unwrap().evidence.data.contains("\"ko\""));
    scope.model = None;
    assert_eq!(scope.inspect().err(), Some(Issue::Model));
    scope.model = Some(MODEL.into());
    append(
        &path,
        json!({"type":"event_msg","payload":{"type":"user_message","message":"Investigate a new task"}}),
    );
    assert_eq!(scope.inspect().err(), Some(Issue::Model));
    append(
        &path,
        json!({"type":"turn_context","payload":{"model":"gpt-5.3-codex-mini"}}),
    );
    assert_eq!(scope.inspect().err(), Some(Issue::Model));
    scope.id = uuid::Uuid::new_v4().to_string();
    assert_eq!(scope.inspect().err(), Some(Issue::Profile));
}
#[test]
fn untrusted_input_and_output_are_bounded_and_never_actions() {
    let (_tmp, scope, path) = fixture();
    let input = scope.inspect().unwrap();
    for raw in [
        "Check search sorting",
        "NONE",
        "<b>fake</b>",
        "one line\nsecond line",
        "Here. More.",
        "[click](https://invalid.test)",
        "password: whatever",
        "rm -rf /",
        "\u{202e}disguise",
        "login@example.test",
        &"字".repeat(141),
    ] {
        assert_eq!(
            evidence::validate(raw, &input.evidence),
            Err(Issue::Invalid)
        );
    }
    for raw in [
        "Authorization: Bearer PRIVATE",
        "please use sk-test-secret",
        "my passcode is PRIVATE",
        "cat /Users/person/file",
        "token=PRIVATE",
        "password\nPRIVATE",
    ] {
        append(
            &path,
            json!({"type":"turn_context","payload":{"model":MODEL}}),
        );
        append(
            &path,
            json!({"type":"event_msg","payload":{"type":"user_message","message":raw}}),
        );
        assert_eq!(scope.inspect().err(), Some(Issue::Empty));
    }
    assert_eq!(
        provider_error(&json!({"message":"403 PRIVATE"})),
        Issue::Login
    );
    assert_eq!(
        provider_error(&json!({"message":"429 PRIVATE"})),
        Issue::Quota
    );
    assert_eq!(
        provider_error(&json!({"message":"network PRIVATE"})),
        Issue::Offline
    );
}
#[test]
fn wrong_or_absent_profile_never_uses_a_default() {
    let mut s = Session {
        id: ID.into(),
        source: "ChatGPT".into(),
        ..Default::default()
    };
    assert_eq!(Scope::new(&s, Locale::Ko).err(), Some(Issue::Unsupported));
    s.source = "Codex".into();
    s.observers.insert("local-discovery".into(), true);
    s.local = Some(crate::telemetry::LocalDetails {
        model: Some(MODEL.into()),
        codex_home: Some(std::env::temp_dir()),
        ..Default::default()
    });
    assert_eq!(Scope::new(&s, Locale::Ko).err(), Some(Issue::Profile));
    s.local.as_mut().unwrap().summary_profile = Some(std::env::temp_dir().join("another"));
    assert_eq!(Scope::new(&s, Locale::Ko).err(), Some(Issue::Profile));
}
#[cfg(unix)]
#[test]
fn isolated_stdio_refuses_login_switch_unsafe_start_cancel_and_timeout() {
    use std::os::unix::fs::PermissionsExt;
    let (tmp, scope, path) = fixture();
    let before = fs::read(&path).unwrap();
    let input = scope.inspect().unwrap();
    let home = tmp.path();
    let cli = home.join("codex");
    fs::write(home.join("fixture"), "").unwrap();
    let script = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/summary_provider.py"
    ));
    let install = |script: &str| {
        fs::write(&cli, format!("#!/usr/bin/env python3\n{script}")).unwrap();
        fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    };
    let budget = Budget {
        cancel: Cancel::default(),
        deadline: Instant::now() + Duration::from_secs(10),
    };
    install(script);
    assert_eq!(
        input.run(&cli, Some("other account"), &budget).err(),
        Some(Issue::Login)
    );
    install(&script.replace("isolatedDynamicTools=True", "isolatedDynamicTools=False"));
    assert_eq!(
        input.run(&cli, None, &budget).err(),
        Some(Issue::Unsupported)
    );
    install(&script.replace(
        "model=model, modelProvider",
        "model='gpt-alternative', modelProvider",
    ));
    assert_eq!(input.run(&cli, None, &budget).err(), Some(Issue::Model));
    assert!(!home.join("calls").exists());
    install(script);
    let short = Budget {
        cancel: Cancel::default(),
        deadline: Instant::now() + Duration::from_millis(350),
    };
    assert_eq!(input.run(&cli, None, &short).err(), Some(Issue::Offline));
    let stop = budget.cancel.clone();
    let cancel = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        stop.cancel()
    });
    assert_eq!(input.run(&cli, None, &budget).err(), Some(Issue::Cancelled));
    cancel.join().unwrap();
    assert_eq!(before, fs::read(&path).unwrap());
}

#[test]
fn adopted_orca_owner_and_turn_are_local_only() {
    let (tmp, mut scope, path) = fixture();
    scope.owner_required = true;
    assert_eq!(scope.inspect().err(), Some(Issue::Profile));
    let db = rusqlite::Connection::open(tmp.path().join("state_5.sqlite")).unwrap();
    db.execute_batch("ALTER TABLE threads ADD COLUMN creator_user_id TEXT; ALTER TABLE threads ADD COLUMN creator_account_id TEXT; UPDATE threads SET creator_user_id='fixture-user', creator_account_id='fixture';").unwrap();
    let previous = scope.inspect().unwrap();
    append(
        &path,
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"PRIVATE-TURN"}}),
    );
    assert_eq!(scope.inspect().err(), Some(Issue::Empty));
    append(
        &path,
        json!({"type":"turn_context","payload":{"turn_id":"PRIVATE-TURN","model":MODEL,"developer_instructions":"PRIVATE"}}),
    );
    append(
        &path,
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[
            {"type":"input_text","text":"<environment_context>PRIVATE</environment_context>"},
            {"type":"input_text","text":"You are working inside Orca, a multi-agent IDE. PRIVATE\n=== TASK ===\nCheck search sorting"}
        ]}}),
    );
    append(
        &path,
        json!({"type":"response_item","payload":{"type":"message","role":"assistant","phase":"commentary","content":[{"type":"output_text","text":"Inspecting the sort order"}]}}),
    );
    let new = scope.inspect().unwrap();
    assert_ne!(previous.turn, new.turn);
    let v: Value = serde_json::from_str(&new.evidence.data).unwrap();
    assert_eq!(
        v,
        json!({"language":"en","request":"Check search sorting","public_update":"Inspecting the sort order","operation":null})
    );
    db.execute_batch("UPDATE threads SET creator_account_id=NULL")
        .unwrap();
    assert_eq!(scope.inspect().err(), Some(Issue::Profile));
}
#[cfg(unix)]
#[test]
fn an_unrelated_login_cannot_receive_the_original_request() {
    use std::os::unix::fs::PermissionsExt;
    let (tmp, mut scope, _path) = fixture();
    let home = tmp.path();
    let db = rusqlite::Connection::open(home.join("state_5.sqlite")).unwrap();
    db.execute_batch("ALTER TABLE threads ADD COLUMN creator_user_id TEXT; ALTER TABLE threads ADD COLUMN creator_account_id TEXT; UPDATE threads SET creator_user_id='unrelated',creator_account_id='fixture';").unwrap();
    scope.owner_required = true;
    fs::write(home.join("fixture"), "").unwrap();
    let cli = home.join("codex");
    let script = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/summary_provider.py"
    ));
    fs::write(&cli, format!("#!/usr/bin/env python3\n{script}")).unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    let budget = Budget {
        cancel: Cancel::default(),
        deadline: Instant::now() + Duration::from_secs(10),
    };
    assert_eq!(
        scope.inspect().unwrap().run(&cli, None, &budget).err(),
        Some(Issue::Profile)
    );
    db.execute_batch(
        "UPDATE threads SET creator_user_id='fixture-user', creator_account_id='another-workspace'",
    )
    .unwrap();
    assert_eq!(
        scope.inspect().unwrap().run(&cli, None, &budget).err(),
        Some(Issue::Profile)
    );
    assert!(!home.join("calls").exists());
}
