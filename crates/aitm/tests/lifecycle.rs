use aitm::{store::Store, *};
use chrono::DateTime;
use std::path::Path;
fn event(session: &str, seq: i64, change: Change) -> Event {
    Event {
        schema_version: 1,
        event_id: format!("{session}-{seq}"),
        source_id: "source".into(),
        observer_id: session.into(),
        epoch: 1,
        seq,
        observed_at: DateTime::from_timestamp_millis(1000000 + seq * 1000).unwrap(),
        session_id: session.into(),
        request_id: "q".into(),
        run_id: "r".into(),
        call_id: "c".into(),
        evidence: "fixture".into(),
        change,
    }
}
fn tokens(n: u32) -> Change {
    Change::Metrics {
        tokens: n,
        estimated: false,
        context: None,
        limit: None,
        input_total: None,
        output_total: None,
        engine_tps: None,
        response_tps: None,
    }
}
fn memory() -> Store {
    Store::open(Path::new(":memory:")).unwrap()
}
#[test]
fn session_scoped_window_and_parallel_calls() {
    let mut db = memory();
    for (id, n) in [("a", 210), ("b", 90)] {
        let mut s = event(id, 0, Change::Generating);
        db.ingest(&s).unwrap();
        for i in 1..=5 {
            s = event(id, i, tokens(n / 5));
            s.call_id = format!("c{}", i % 2);
            db.ingest(&s).unwrap();
        }
        let session = db.session("source", id).unwrap();
        assert_eq!(session.tps(1005000), Some((n as f64 / 5., false)));
        assert_eq!(session.tps(1020000), None);
    }
}
#[test]
fn result_with_live_children_and_late_output() {
    let mut db = memory();
    let ready = Change::Ready {
        result_id: "result".into(),
        historical: false,
    };
    for (i, c) in [
        Change::Tool,
        ready,
        Change::Ended {
            outcome: Outcome::Completed,
        },
        Change::Generating,
    ]
    .into_iter()
    .enumerate()
    {
        let e = event("s", i as i64, c);
        assert!(db.ingest(&e).unwrap());
        assert!(!db.ingest(&e).unwrap());
        let s = db.session("source", "s").unwrap();
        if i == 1 {
            assert!(s.unread());
            assert_eq!(s.phase(), Phase::Tool);
        }
    }
    assert_eq!(db.session("source", "s").unwrap().phase(), Phase::Completed);
}
#[test]
fn snapshot_history_and_rediscovery() {
    let mut db = memory();
    let ready = Change::Ready {
        result_id: "r".into(),
        historical: true,
    };
    db.ingest(&event("existing", 0, ready.clone())).unwrap();
    assert!(!db.session("source", "existing").unwrap().unread());
    for (i, c) in [Change::Generating, Change::Lost, Change::Snapshot, ready]
        .into_iter()
        .enumerate()
    {
        db.ingest(&event("live", i as i64, c)).unwrap();
    }
    let s = db.session("source", "live").unwrap();
    assert!(s.unread());
    assert!(s.marks.iter().any(|m| m.phase == Phase::Gap));
}
#[test]
fn restart_with_two_observers() {
    let mut db = memory();
    for o in ["a", "b"] {
        let mut e = event("s", 0, Change::Generating);
        e.event_id = o.into();
        e.observer_id = o.into();
        db.ingest(&e).unwrap();
    }
    let before = db.session("source", "s").unwrap();
    for id in before.observers.keys() {
        db.disconnect(&before, id, "restart").unwrap();
    }
    let s = db.session("source", "s").unwrap();
    assert!(!s.connected());
    assert_eq!(s.marks.iter().filter(|m| m.phase == Phase::Gap).count(), 1);
    assert_eq!(s.phase(), Phase::Generating);
}

#[test]
fn disconnect_preserves_result_and_parallel_work() {
    for parallel in [false, true] {
        let mut db = memory();
        if parallel {
            let mut working = event("s", 0, Change::Generating);
            working.run_id = "parallel".into();
            db.ingest(&working).unwrap();
        }
        db.ingest(&event(
            "s",
            1,
            Change::Ready {
                result_id: "answer".into(),
                historical: false,
            },
        ))
        .unwrap();
        db.ingest(&event("s", 2, Change::Lost)).unwrap();
        let s = db.session("source", "s").unwrap();
        assert!(!s.connected());
        assert!(s.unread());
        assert_eq!(s.observation_lost(), parallel);
        assert_eq!(s.marks.iter().any(|m| m.phase == Phase::Gap), parallel);
    }
}
#[test]
fn ack_survives_reopen_and_undo() {
    let path = std::env::temp_dir().join(format!("aitm-{}.sqlite", uuid::Uuid::new_v4()));
    let mut db = Store::open(&path).unwrap();
    let e = event(
        "s",
        0,
        Change::Ready {
            result_id: "out".into(),
            historical: false,
        },
    );
    db.ingest(&e).unwrap();
    let newer = event(
        "s",
        1,
        Change::Ready {
            result_id: "next".into(),
            historical: false,
        },
    );
    db.ingest(&newer).unwrap();
    db.ack("source", "s", "out", true).unwrap();
    drop(db);
    let mut db = Store::open(&path).unwrap();
    assert!(!db.ingest(&e).unwrap());
    let session = db.session("source", "s").unwrap();
    assert!(session.results["out"]);
    assert!(!session.results["next"]);
    assert_eq!(
        session.result_observations["out"].at,
        e.observed_at.timestamp_millis()
    );
    assert_eq!(
        session.result_observations["next"].at,
        newer.observed_at.timestamp_millis()
    );
    db.ack("source", "s", "out", false).unwrap();
    assert!(!db.session("source", "s").unwrap().results["out"]);
    drop(db);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn pending_input_reason_survives_lost_observation() {
    let mut db = memory();
    let waiting = event(
        "s",
        0,
        Change::Waiting {
            reason: "approval".into(),
        },
    );
    db.ingest(&waiting).unwrap();
    db.ingest(&event("s", 1, Change::Lost)).unwrap();
    let session = db.session("source", "s").unwrap();
    assert!(session.observation_lost());
    assert_eq!(session.phase(), Phase::Waiting);
    assert_eq!(
        session.current().unwrap().waiting_reason.as_deref(),
        Some("approval")
    );
    db.ingest(&event("s", 2, Change::Generating)).unwrap();
    assert!(
        db.session("source", "s")
            .unwrap()
            .current()
            .unwrap()
            .waiting_reason
            .is_none()
    );
}
#[test]
fn stale_generation_does_not_reopen_observer() {
    let mut db = memory();
    db.ingest(&event("s", 1, Change::Generating)).unwrap();
    db.ingest(&event("s", 2, Change::Lost)).unwrap();
    let mut e = event("s", 3, Change::Generating);
    e.epoch = 0;
    db.ingest(&e).unwrap();
    assert!(!db.session("source", "s").unwrap().connected());
}

#[test]
fn same_identifier_with_different_payload_is_rejected() {
    let mut db = memory();
    let mut evt = event("s", 1, Change::Generating);
    db.ingest(&evt).unwrap();
    evt.change = Change::Lost;
    assert!(db.ingest(&evt).is_err());
    assert!(db.session("source", "s").unwrap().connected());
}

#[test]
fn frozen_browser_is_disconnected_without_failing_the_run() {
    let mut db = memory();
    let mut evt = event("s", 1, Change::Generating);
    evt.source_id = "ChatGPT · test".into();
    db.ingest(&evt).unwrap();
    db.expire_web(evt.observed_at.timestamp_millis() + 300000)
        .unwrap();
    let s = db.session(&evt.source_id, "s").unwrap();
    assert!(!s.connected());
    assert_eq!(s.phase(), Phase::Generating);
    assert_eq!(s.marks.last().unwrap().phase, Phase::Gap);
}

#[test]
fn pausing_keeps_a_gap_and_skips_observations_until_resume() {
    let mut db = memory();
    let mut e = event("s", 1, Change::Generating);
    db.ingest(&e).unwrap();
    db.observe("source", false).unwrap();
    assert_eq!(db.paused().unwrap(), vec!["source"]);
    e = event("s", 2, Change::Tool);
    assert!(!db.ingest(&e).unwrap());
    db.observe("source", true).unwrap();
    assert!(!db.ingest(&e).unwrap());
    e.observed_at = chrono::Utc::now() + chrono::Duration::milliseconds(1);
    assert!(db.ingest(&e).unwrap());
    let s = db.session("source", "s").unwrap();
    assert!(s.connected());
    assert_eq!(s.phase(), Phase::Tool);
    assert!(s.marks.iter().any(|m| m.phase == Phase::Gap));
}

#[test]
fn turn_snapshots_reconcile_without_inventing_progress() {
    let mut db = memory();
    let sample = |seq, turn| event("s", seq, Change::TurnSnapshot(turn));
    db.ingest(&sample(
        0,
        BrowserTurn::Generating {
            viewed: None,
            title: Some("브라우저 테스트".into()),
        },
    ))
    .unwrap();
    let s = db.session("source", "s").unwrap();
    db.ingest(&sample(
        1,
        BrowserTurn::Generating {
            viewed: None,
            title: None,
        },
    ))
    .unwrap();
    let same = db.session("source", "s").unwrap();
    assert_eq!(s.progress, same.progress);
    assert_eq!(s.marks.len(), same.marks.len());
    assert_eq!(same.name(), "브라우저 테스트");
    db.ingest(&event("s", 2, Change::Lost)).unwrap();
    let ready = BrowserTurn::Ready {
        result_id: "response".into(),
        historical: true,
        viewed: None,
        title: None,
    };
    db.ingest(&sample(3, ready.clone())).unwrap();
    let completed = db.session("source", "s").unwrap();
    assert_eq!(completed.phase(), Phase::Completed);
    assert!(completed.unread());
    assert!(
        completed
            .marks
            .iter()
            .any(|m| m.evidence.contains("재연결 시 발견"))
    );
    db.ack("source", "s", "response", true).unwrap();
    db.ingest(&sample(4, ready)).unwrap();
    let refreshed = db.session("source", "s").unwrap();
    assert!(!refreshed.unread());
    assert_eq!(completed.marks.len(), refreshed.marks.len());
}

#[test]
fn only_new_browser_results_track_visits_and_replays_never_undo_them() {
    for site in [
        "ChatGPT",
        "Gemini",
        "Grok",
        "Claude",
        "Gemini CLI",
        "Grok Build",
    ] {
        let mut db = memory();
        let source = format!("{site} · 11223344");
        let sample = |seq, result: &str, historical, viewed| {
            let mut e = event(
                "web",
                seq,
                Change::TurnSnapshot(BrowserTurn::Ready {
                    title: None,
                    result_id: result.into(),
                    historical,
                    viewed,
                }),
            );
            e.source_id.clone_from(&source);
            e.request_id = result.into();
            e.run_id = result.into();
            e
        };
        let tracked = matches!(site, "ChatGPT" | "Gemini" | "Grok");
        db.ingest(&sample(1, "old", true, Some(false))).unwrap();
        db.ingest(&sample(2, "first", false, Some(false))).unwrap();
        let before = db.session(&source, "web").unwrap();
        assert_eq!(before.result_observations["old"].web_visited, None);
        assert_eq!(
            before.result_observations["first"].web_visited,
            tracked.then_some(false)
        );
        db.ingest(&sample(3, "first", true, Some(true))).unwrap();
        db.ingest(&sample(4, "first", false, Some(false))).unwrap();
        let after = db.session(&source, "web").unwrap();
        assert_eq!(
            after.result_observations["first"].web_visited,
            tracked.then_some(true)
        );
        assert_eq!(before.results, after.results);
        assert_eq!(before.progress, after.progress);
        assert_eq!(before.marks.len(), after.marks.len());
        db.ingest(&sample(5, "second", false, Some(false))).unwrap();
        assert_eq!(
            db.session(&source, "web").unwrap().result_observations["second"].web_visited,
            tracked.then_some(false)
        );
    }
}

#[test]
fn composer_bindings_retire_from_full_and_incremental_snapshots() {
    let mut db = memory();
    let mut e = event("new:temp", 1, Change::Generating);
    e.source_id = "Grok · 1234abcd".into();
    db.ingest(&e).unwrap();
    let mut first = Snapshot::default();
    db.session_changes("qa", None, &mut first).unwrap();
    assert_eq!(first.sessions.len(), 1);
    e.seq += 1;
    e.event_id = "retire".into();
    e.change = Change::Lost;
    db.ingest(&e).unwrap();
    let mut next = Snapshot::default();
    db.session_changes("qa", Some(&first.sync.unwrap().cursor), &mut next)
        .unwrap();
    assert_eq!(next.sync.unwrap().removed, [(e.source_id, e.session_id)]);
    assert!(db.sessions().unwrap().is_empty());
}

#[test]
fn newer_browser_snapshot_can_resume_the_same_turn() {
    let mut db = memory();
    let ready = BrowserTurn::Ready {
        result_id: "response".into(),
        historical: true,
        viewed: None,
        title: None,
    };
    let sample = |seq, turn| event("s", seq, Change::TurnSnapshot(turn));
    let completion = sample(1, ready.clone());
    db.ingest(&completion).unwrap();
    let mut stale = sample(
        2,
        BrowserTurn::Generating {
            viewed: None,
            title: None,
        },
    );
    stale.observed_at = completion.observed_at - chrono::Duration::milliseconds(1);
    db.ingest(&stale).unwrap();
    assert_eq!(db.session("source", "s").unwrap().phase(), Phase::Completed);

    db.ingest(&sample(
        3,
        BrowserTurn::Generating {
            viewed: None,
            title: None,
        },
    ))
    .unwrap();
    let active = db.session("source", "s").unwrap();
    assert_eq!(active.phase(), Phase::Generating);
    assert_eq!(active.runs.len(), 1);

    db.ingest(&sample(4, ready)).unwrap();
    let finished = db.session("source", "s").unwrap();
    assert_eq!(finished.phase(), Phase::Completed);
    assert_eq!(finished.results.len(), 1);
    assert!(finished.results["response"]);
}

#[test]
fn inventories_reconcile_across_restarts_and_incomplete_pages() {
    use aitm::inventory::{Inventory, InventoryRow};
    let mut db = memory();
    let mut r = Inventory {
        source: "OpenClaw".into(),
        service: "OpenClaw Gateway".into(),
        observer: "gateway".into(),
        evidence: "fixture".into(),
        epoch: 1,
        complete: true,
        rows: Some(vec![]),
    };
    db.inventory(&r).unwrap();
    assert!(db.services().unwrap()[0].connected);
    assert!(db.sessions().unwrap().is_empty());
    let row = |ids: &[&str]| InventoryRow {
        orca_id: None,
        label: None,
        details: None,
        id: "s".into(),
        state: None,
        active_runs: Some(ids.iter().map(|s| s.to_string()).collect()),
    };
    r.rows = Some(vec![row(&["r"])]);
    db.inventory(&r).unwrap();
    assert_eq!(db.session("OpenClaw", "s").unwrap().phase(), Phase::Active);
    r.epoch = 2;
    r.complete = false;
    r.rows = Some(vec![]);
    db.inventory(&r).unwrap();
    assert!(db.session("OpenClaw", "s").unwrap().connected());
    r.rows = Some(vec![row(&[])]);
    db.inventory(&r).unwrap();
    assert_eq!(
        db.session("OpenClaw", "s").unwrap().phase(),
        Phase::Inactive
    );
    r.rows = None;
    db.inventory(&r).unwrap();
    let idle = db.session("OpenClaw", "s").unwrap();
    assert!(!idle.connected());
    assert!(!idle.observation_lost());
    assert_eq!(idle.marks.last().unwrap().phase, Phase::Inactive);
    r.rows = Some(vec![row(&["r"])]);
    db.inventory(&r).unwrap();
    assert_eq!(db.session("OpenClaw", "s").unwrap().phase(), Phase::Active);
    let previous = db.session("OpenClaw", "s").unwrap();
    r.rows = Some(vec![row(&[]), row(&[])]);
    assert!(db.inventory(&r).is_err());
    assert_eq!(
        db.session("OpenClaw", "s").unwrap().marks.len(),
        previous.marks.len()
    );
    r.epoch = 1;
    r.rows = None;
    db.inventory(&r).unwrap();
    assert!(db.services().unwrap()[0].connected);
    db.expire_inventories(chrono::Utc::now().timestamp_millis() + 60000)
        .unwrap();
    assert!(!db.services().unwrap()[0].connected);
    assert!(!db.session("OpenClaw", "s").unwrap().connected());
}

#[test]
fn orca_waiting_state_has_no_synthetic_task_or_unread_result() {
    use aitm::inventory::{Inventory, InventoryRow};
    let mut db = memory();
    let mut report = Inventory {
        source: "Orca".into(),
        service: "Orca".into(),
        observer: "agents".into(),
        epoch: 1,
        evidence: "fixture".into(),
        complete: true,
        rows: Some(vec![InventoryRow {
            orca_id: None,
            label: None,
            details: None,
            id: "s".into(),
            state: Some(AgentState::Waiting),
            active_runs: None,
        }]),
    };
    db.inventory(&report).unwrap();
    let s = db.session("Orca", "s").unwrap();
    assert_eq!(s.phase(), Phase::AgentWaiting);
    assert!(s.runs.is_empty() && !s.unread());
    report.rows.as_mut().unwrap()[0].state = Some(AgentState::Done);
    db.inventory(&report).unwrap();
    let s = db.session("Orca", "s").unwrap();
    assert_eq!(s.phase(), Phase::Inactive);
    assert!(s.runs.is_empty() && !s.unread());
}

#[test]
fn session_cursor_covers_ack_disconnect_and_restart() {
    let mut db = memory();
    let initial = event(
        "a",
        0,
        Change::Ready {
            result_id: "r".into(),
            historical: false,
        },
    );
    db.ingest(&initial).unwrap();
    db.ingest(&event("b", 0, Change::Generating)).unwrap();
    let mut all = Snapshot::default();
    db.session_changes("one", None, &mut all).unwrap();
    assert!(all.sync.as_ref().unwrap().full);
    assert_eq!(all.sessions.len(), 2);
    let mut delta = Snapshot::default();
    db.ack("source", "a", "r", true).unwrap();
    db.session_changes("one", Some(&all.sync.as_ref().unwrap().cursor), &mut delta)
        .unwrap();
    assert!(!delta.sync.as_ref().unwrap().full);
    assert_eq!(delta.sessions.len(), 1);
    assert!(!delta.sessions[0].unread());
    all.merge(delta);
    assert_eq!(all.sessions.len(), 2);
    let cursor = &all.sync.as_ref().unwrap().cursor;
    let mut unchanged = Snapshot::default();
    db.session_changes("one", Some(cursor), &mut unchanged)
        .unwrap();
    assert!(unchanged.sessions.is_empty());
    assert_eq!(
        cursor.revision,
        unchanged.sync.as_ref().unwrap().cursor.revision
    );
    db.disconnect(&all.sessions[1], "b", "restart").unwrap();
    let mut recovered = Snapshot::default();
    db.session_changes("two", Some(cursor), &mut recovered)
        .unwrap();
    assert!(recovered.sync.as_ref().unwrap().full);
    all.merge(recovered);
    assert!(!all.sessions[1].connected());
}

#[test]
fn published_schema_matches_the_rust_protocol() {
    let schema = schemars::schema_for!(Event);
    let published: serde_json::Value =
        serde_json::from_str(include_str!("../../../protocol/event-v1.schema.json")).unwrap();
    assert_eq!(serde_json::to_value(schema).unwrap(), published);
}

#[test]
fn automatic_native_identity_keeps_names_and_survives_host_only_and_partial_polls() {
    use aitm::inventory::{Inventory, InventoryRow};
    let mut db = memory();
    let row = |id: &str| InventoryRow {
        id: id.into(),
        orca_id: Some("host-1".into()),
        label: Some("project".into()),
        details: None,
        state: Some(AgentState::Working),
        active_runs: None,
    };
    let mut report = Inventory {
        source: "Codex".into(),
        service: "Codex · 자동 감지".into(),
        observer: "local-discovery".into(),
        epoch: 4,
        evidence: "local".into(),
        complete: true,
        rows: Some(vec![row("host-1")]),
    };
    db.inventory(&report).unwrap();
    db.rename("Codex", "host-1", "내 작업").unwrap();
    report.rows = Some(vec![row("host-1"), row("native-1")]);
    db.inventory(&report).unwrap();
    assert_eq!(db.sessions().unwrap().len(), 1);
    let s = db.session("Codex", "native-1").unwrap();
    assert_eq!(s.name(), "내 작업");
    assert!(s.runs.is_empty() && s.results.is_empty());
    report.rows = Some(vec![row("host-1")]);
    db.inventory(&report).unwrap();
    let current = db.session("Codex", "native-1").unwrap();
    assert!(current.connected());
    assert_eq!(s.marks.len(), current.marks.len());
    report.complete = false;
    report.rows = Some(vec![]);
    db.inventory(&report).unwrap();
    assert!(db.session("Codex", "native-1").unwrap().connected());
    db.expire_inventories(chrono::Utc::now().timestamp_millis() + 46000)
        .unwrap();
    assert!(!db.session("Codex", "native-1").unwrap().connected());
}

#[test]
fn automatic_discovery_distinguishes_idle_departure_from_lost_work() {
    use aitm::inventory::{Inventory, InventoryRow};
    let mut db = memory();
    let mut report = Inventory {
        source: "Codex".into(),
        service: "Codex · 자동 감지".into(),
        observer: "local-discovery".into(),
        epoch: 1,
        evidence: "fixture".into(),
        complete: true,
        rows: Some(
            [
                ("idle", AgentState::Done),
                ("unknown", AgentState::Unknown),
                ("busy", AgentState::Working),
            ]
            .into_iter()
            .map(|(id, state)| InventoryRow {
                id: id.into(),
                state: Some(state),
                orca_id: None,
                label: None,
                details: None,
                active_runs: None,
            })
            .collect(),
        ),
    };
    db.inventory(&report).unwrap();
    report.rows = Some(vec![]);
    db.inventory(&report).unwrap();
    let busy = db.session("Codex", "busy").unwrap();
    assert!(busy.observation_lost());
    let gap = busy.activity_marks().last().unwrap().1.clone();
    assert_eq!(gap.phase, Phase::Gap);
    let mut idle = db.session("Codex", "idle").unwrap();
    assert_eq!(idle.phase(), Phase::Inactive);
    assert!(!idle.connected());
    assert!(!idle.observation_lost());
    assert_eq!(idle.marks.last().unwrap().phase, Phase::Inactive);
    // A stored gap from an older version is hidden without deleting the record.
    idle.marks.push(gap);
    assert_eq!(
        idle.activity_marks().last().unwrap().1.phase,
        Phase::Inactive
    );
    assert_eq!(idle.marks.last().unwrap().phase, Phase::Gap);
    let unknown = db.session("Codex", "unknown").unwrap();
    assert!(!unknown.connected() && !unknown.observation_lost());
    assert_eq!(unknown.marks.last().unwrap().phase, Phase::Discovered);
}

#[test]
fn issue_ack_persists_across_reopen_preserves_history_and_supports_undo() {
    let dir = std::env::temp_dir().join(format!("aitm-issue-ack-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("events.sqlite3");

    let mut db = Store::open(&path).unwrap();
    db.ingest(&event("gap-session", 0, Change::Generating))
        .unwrap();
    db.ingest(&event("gap-session", 1, Change::Lost)).unwrap();

    let before = db.session("source", "gap-session").unwrap();
    assert!(before.observation_lost());
    assert!(before.has_unacknowledged_issue());
    assert!(!before.issue_acknowledged());
    let gap_marks_before = before
        .marks
        .iter()
        .filter(|m| m.phase == Phase::Gap)
        .count();
    assert_eq!(gap_marks_before, 1);

    let marker = db.ack_issue("source", "gap-session", true).unwrap();
    assert!(marker.is_some());
    let after = db.session("source", "gap-session").unwrap();
    // Never delete Gap marks or fabricate completion.
    assert!(after.observation_lost());
    assert_eq!(after.phase(), Phase::Generating);
    assert!(after.issue_acknowledged());
    assert!(!after.has_unacknowledged_issue());
    assert_eq!(
        after.marks.iter().filter(|m| m.phase == Phase::Gap).count(),
        gap_marks_before
    );
    drop(db);

    // Reopen SQLite from disk and verify persistence.
    let mut db = Store::open(&path).unwrap();
    let reopened = db.session("source", "gap-session").unwrap();
    assert!(reopened.observation_lost());
    assert!(reopened.issue_acknowledged());
    assert!(!reopened.has_unacknowledged_issue());
    let all = db.sessions().unwrap();
    assert_eq!(all.len(), 1);
    assert!(all[0].issue_acknowledged());

    // Undo restores the issue to unacknowledged without modifying marks.
    db.ack_issue("source", "gap-session", false).unwrap();
    let undone = db.session("source", "gap-session").unwrap();
    assert!(undone.has_unacknowledged_issue());
    assert!(!undone.issue_acknowledged());
    assert_eq!(
        undone
            .marks
            .iter()
            .filter(|m| m.phase == Phase::Gap)
            .count(),
        gap_marks_before
    );
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn issue_ack_migrates_legacy_database_without_acknowledgements_table() {
    let dir = std::env::temp_dir().join(format!("aitm-legacy-mig-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("events.sqlite3");

    // Seed a database with the pre-migration schema (no issue_acknowledgements table).
    {
        let raw = rusqlite::Connection::open(&path).unwrap();
        raw.execute_batch(
            "CREATE TABLE events(cursor INTEGER PRIMARY KEY,id TEXT NOT NULL UNIQUE,source TEXT NOT NULL,observer TEXT NOT NULL,epoch INTEGER NOT NULL,seq INTEGER NOT NULL,body TEXT NOT NULL,UNIQUE(source,observer,epoch,seq));
             CREATE TABLE observation_settings(source TEXT PRIMARY KEY,enabled INTEGER NOT NULL,since INTEGER NOT NULL);
             CREATE TABLE inventory_watches(service TEXT PRIMARY KEY,source TEXT NOT NULL,observer TEXT NOT NULL,epoch INTEGER NOT NULL);
             CREATE TABLE discovery_aliases(source TEXT NOT NULL,host_id TEXT NOT NULL,native_id TEXT NOT NULL,PRIMARY KEY(source,host_id));
             CREATE TABLE services(name TEXT PRIMARY KEY, body TEXT NOT NULL);
             CREATE TABLE sessions(source TEXT,id TEXT,body TEXT NOT NULL,PRIMARY KEY(source,id));",
        )
        .unwrap();
        let legacy_session = serde_json::json!({
            "source": "Codex",
            "id": "legacy-failed",
            "runs": {
                "r1": {
                    "request": "q1",
                    "phase": "Failed",
                    "at": 5000,
                    "calls": {},
                    "samples": [],
                    "context": null,
                    "limit": null,
                    "input": null,
                    "output": null,
                    "rates": {}
                }
            },
            "results": {},
            "observers": { "local": true },
            "observed": { "local": 5000 },
            "speeds": [],
            "last": 5000,
            "progress": 5000,
            "marks": [
                { "at": 5000, "phase": "Failed", "run": "r1", "call": "", "evidence": "stream" }
            ],
            "since": 4000
        });
        raw.execute(
            "INSERT INTO sessions VALUES('Codex','legacy-failed',?)",
            [legacy_session.to_string()],
        )
        .unwrap();
    }

    // Open through Store::open to run additive migration.
    let mut db = Store::open(&path).unwrap();
    let migrated = db.session("Codex", "legacy-failed").unwrap();
    assert_eq!(migrated.phase(), Phase::Failed);
    assert!(migrated.has_unacknowledged_issue());
    assert!(!migrated.issue_acknowledged());

    db.ack_issue("Codex", "legacy-failed", true).unwrap();
    drop(db);

    let db = Store::open(&path).unwrap();
    let reloaded = db.session("Codex", "legacy-failed").unwrap();
    assert!(reloaded.issue_acknowledged());
    assert!(!reloaded.has_unacknowledged_issue());
    assert_eq!(reloaded.phase(), Phase::Failed);
    assert_eq!(reloaded.marks.len(), 1);
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn new_disconnect_or_new_failure_resurfaces_after_prior_issue_ack() {
    let mut db = memory();

    // 1) Observation loss acknowledged -> stray duplicate Lost does NOT resurface ->
    //    reconnect + new disconnect DOES resurface, keeping both Gap marks.
    db.ingest(&event("gap", 0, Change::Generating)).unwrap();
    db.ingest(&event("gap", 1, Change::Lost)).unwrap();
    db.ack_issue("source", "gap", true).unwrap();
    assert!(db.session("source", "gap").unwrap().issue_acknowledged());

    let mut stray_lost = event("gap", 2, Change::Lost);
    stray_lost.observer_id = "other-dead-observer".into();
    db.ingest(&stray_lost).unwrap();
    assert!(db.session("source", "gap").unwrap().issue_acknowledged());

    db.ingest(&event("gap", 3, Change::Snapshot)).unwrap();
    let reconnected = db.session("source", "gap").unwrap();
    assert!(reconnected.connected());
    assert!(reconnected.current_issue().is_none());

    db.ingest(&event("gap", 4, Change::Lost)).unwrap();
    let second_gap = db.session("source", "gap").unwrap();
    assert!(second_gap.observation_lost());
    assert!(second_gap.has_unacknowledged_issue());
    assert!(!second_gap.issue_acknowledged());
    assert_eq!(
        second_gap
            .marks
            .iter()
            .filter(|m| m.phase == Phase::Gap)
            .count(),
        2
    );

    // 2) Failed run acknowledged -> heartbeat does NOT resurface ->
    //    new failed run DOES resurface, keeping both Failed marks.
    db.ingest(&event("fail", 0, Change::Generating)).unwrap();
    db.ingest(&event(
        "fail",
        1,
        Change::Ended {
            outcome: Outcome::Failed,
        },
    ))
    .unwrap();
    db.ack_issue("source", "fail", true).unwrap();
    assert!(db.session("source", "fail").unwrap().issue_acknowledged());

    db.ingest(&event("fail", 2, Change::Heartbeat)).unwrap();
    let after_hb = db.session("source", "fail").unwrap();
    assert!(after_hb.issue_acknowledged());
    assert!(!after_hb.has_unacknowledged_issue());

    let mut next_run_start = event("fail", 3, Change::Generating);
    next_run_start.request_id = "q2".into();
    next_run_start.run_id = "r2".into();
    db.ingest(&next_run_start).unwrap();
    let mut next_run_fail = event(
        "fail",
        4,
        Change::Ended {
            outcome: Outcome::Failed,
        },
    );
    next_run_fail.request_id = "q2".into();
    next_run_fail.run_id = "r2".into();
    db.ingest(&next_run_fail).unwrap();
    let second_fail = db.session("source", "fail").unwrap();
    assert!(second_fail.has_unacknowledged_issue());
    assert!(!second_fail.issue_acknowledged());
    assert_eq!(
        second_fail
            .marks
            .iter()
            .filter(|m| m.phase == Phase::Failed)
            .count(),
        2
    );

    // 3) Acknowledged failure followed by a new active run that loses connection resurfaces.
    db.ack_issue("source", "fail", true).unwrap();
    assert!(db.session("source", "fail").unwrap().issue_acknowledged());
    let mut r3_start = event("fail", 5, Change::Generating);
    r3_start.request_id = "q3".into();
    r3_start.run_id = "r3".into();
    db.ingest(&r3_start).unwrap();
    let mut r3_lost = event("fail", 6, Change::Lost);
    r3_lost.request_id = "q3".into();
    r3_lost.run_id = "r3".into();
    db.ingest(&r3_lost).unwrap();
    let lost_after_fail = db.session("source", "fail").unwrap();
    assert!(lost_after_fail.observation_lost());
    assert!(lost_after_fail.has_unacknowledged_issue());
}

#[test]
fn issue_ack_propagates_through_session_cursor_and_alias_migration() {
    use aitm::inventory::{Inventory, InventoryRow};
    let mut db = memory();
    let mut report = Inventory {
        source: "Codex".into(),
        service: "Codex · 자동 감지".into(),
        observer: "local-discovery".into(),
        epoch: 1,
        evidence: "local".into(),
        complete: true,
        rows: Some(vec![InventoryRow {
            id: "host-1".into(),
            orca_id: Some("host-1".into()),
            label: Some("project".into()),
            details: None,
            state: Some(AgentState::Working),
            active_runs: None,
        }]),
    };
    db.inventory(&report).unwrap();
    report.rows = Some(vec![]);
    db.inventory(&report).unwrap();

    let mut initial = Snapshot::default();
    db.session_changes("inst", None, &mut initial).unwrap();
    assert!(initial.sessions[0].has_unacknowledged_issue());

    db.ack_issue("Codex", "host-1", true).unwrap();
    let mut delta = Snapshot::default();
    db.session_changes(
        "inst",
        Some(&initial.sync.as_ref().unwrap().cursor),
        &mut delta,
    )
    .unwrap();
    assert!(!delta.sync.as_ref().unwrap().full);
    assert_eq!(delta.sessions.len(), 1);
    assert!(delta.sessions[0].issue_acknowledged());

    // Migrating host-1 -> native-1 preserves the acknowledged issue record.
    report.rows = Some(vec![InventoryRow {
        id: "native-1".into(),
        orca_id: Some("host-1".into()),
        label: Some("project".into()),
        details: None,
        state: Some(AgentState::Working),
        active_runs: None,
    }]);
    db.inventory(&report).unwrap();
    // Reconnecting cleared the active issue; disconnecting again creates a NEW gap that resurfaces.
    report.rows = Some(vec![]);
    db.inventory(&report).unwrap();
    let native = db.session("Codex", "native-1").unwrap();
    assert!(native.observation_lost());
    assert!(native.has_unacknowledged_issue());
}

#[test]
fn claude_code_stop_hook_settles_tool_phase_before_session_end() {
    let mut db = memory();
    let send_hook = |db: &mut Store, name: &str| {
        let s = db.session("Claude Code", "claude-tool").unwrap();
        let hook = aitm::hooks::Hook {
            process: None,
            session_id: "claude-tool".into(),
            hook_event_name: name.into(),
            tool_use_id: (name == "PreToolUse").then(|| "tool-1".into()),
            turn_id: None,
            notification_type: None,
            prompt: None,
            ..Default::default()
        };
        for mut e in aitm::hooks::normalize(hook, &s).unwrap() {
            e.seq = db.next_seq(&e.source_id, &e.observer_id, e.epoch).unwrap();
            db.ingest(&e).unwrap();
        }
    };

    send_hook(&mut db, "SessionStart");
    send_hook(&mut db, "UserPromptSubmit");
    send_hook(&mut db, "PreToolUse");
    assert_eq!(
        db.session("Claude Code", "claude-tool").unwrap().phase(),
        Phase::Tool
    );

    // Stop fires directly from Phase::Tool and must settle the run while creating an unread result.
    send_hook(&mut db, "Stop");
    let after_stop = db.session("Claude Code", "claude-tool").unwrap();
    assert_eq!(after_stop.phase(), Phase::Completed);
    assert!(after_stop.unread());
    assert!(!after_stop.has_unsettled_work());

    // Subsequent SessionEnd disconnects without leaving a false observation_lost gap.
    send_hook(&mut db, "SessionEnd");
    let ended = db.session("Claude Code", "claude-tool").unwrap();
    assert!(!ended.connected());
    assert!(!ended.observation_lost());
    assert!(!ended.has_unacknowledged_issue());
    assert!(ended.unread());
    assert!(!ended.marks.iter().any(|m| m.phase == Phase::Gap));
}

#[test]
fn bulk_issue_ack_persists_preserves_marks_and_resurfaces_on_new_issue() {
    let dir = std::env::temp_dir().join(format!("aitm-bulk-ack-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("events.sqlite3");

    {
        let mut db = Store::open(&path).unwrap();
        // 1. Disconnected gap session
        db.ingest(&event("gap-1", 0, Change::Generating)).unwrap();
        db.ingest(&event("gap-1", 1, Change::Lost)).unwrap();
        // 2. Failed session
        db.ingest(&event("fail-1", 0, Change::Generating)).unwrap();
        db.ingest(&event(
            "fail-1",
            1,
            Change::Ended {
                outcome: Outcome::Failed,
            },
        ))
        .unwrap();
        // 3. Healthy active session (must be untouched)
        db.ingest(&event("healthy-1", 0, Change::Generating))
            .unwrap();

        let count = db.ack_all_issues(None).unwrap();
        assert_eq!(count, 2);
        // Repeating immediately acknowledges 0 more.
        assert_eq!(db.ack_all_issues(None).unwrap(), 0);
    }

    // Reopen and verify persistence & preserved marks.
    let mut db = Store::open(&path).unwrap();
    let gap = db.session("source", "gap-1").unwrap();
    assert!(gap.observation_lost());
    assert!(gap.issue_acknowledged());
    assert!(!gap.has_unacknowledged_issue());
    assert_eq!(
        gap.marks.iter().filter(|m| m.phase == Phase::Gap).count(),
        1
    );

    let fail = db.session("source", "fail-1").unwrap();
    assert_eq!(fail.phase(), Phase::Failed);
    assert!(fail.issue_acknowledged());
    assert!(!fail.has_unacknowledged_issue());
    assert_eq!(
        fail.marks
            .iter()
            .filter(|m| m.phase == Phase::Failed)
            .count(),
        1
    );

    let healthy = db.session("source", "healthy-1").unwrap();
    assert!(healthy.connected());
    assert!(!healthy.issue_acknowledged());

    // New disconnect on gap-1 must resurface it automatically.
    db.ingest(&event("gap-1", 2, Change::Snapshot)).unwrap();
    db.ingest(&event("gap-1", 3, Change::Lost)).unwrap();
    let resurfaced = db.session("source", "gap-1").unwrap();
    assert!(resurfaced.has_unacknowledged_issue());
    assert!(!resurfaced.issue_acknowledged());
    assert_eq!(
        resurfaced
            .marks
            .iter()
            .filter(|m| m.phase == Phase::Gap)
            .count(),
        2
    );

    // Scoped bulk ack targets only the requested keys.
    let scoped = db
        .ack_all_issues(Some(&[("source".into(), "gap-1".into())]))
        .unwrap();
    assert_eq!(scoped, 1);
    assert!(db.session("source", "gap-1").unwrap().issue_acknowledged());

    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn last_confirmation_survives_repeated_loss_reopen_pause_and_recovery() {
    let path = std::env::temp_dir().join(format!("{}.sqlite3", uuid::Uuid::new_v4()));
    let read = |db: &Store| db.session("source", "s").unwrap();
    {
        let mut db = Store::open(&path).unwrap();
        db.ingest(&event("s", 1, Change::Generating)).unwrap();
        db.ingest(&event("s", 2, Change::Heartbeat)).unwrap();
        assert_eq!(read(&db).confirmed_at(), Some(1_002_000));
        for seq in 3..=5 {
            db.ingest(&event("s", seq, Change::Lost)).unwrap();
            let s = read(&db);
            assert_eq!(s.confirmed_at(), Some(1_002_000));
            assert_eq!(s.phase(), Phase::Generating);
            assert_eq!(s.marks.iter().filter(|m| m.phase == Phase::Gap).count(), 1);
        }
    }
    {
        let mut db = Store::open(&path).unwrap();
        assert_eq!(read(&db).confirmed_at(), Some(1_002_000));
        db.ingest(&event("s", 6, Change::Generating)).unwrap();
        assert_eq!(read(&db).confirmed_at(), Some(1_006_000));
        db.observe("source", false).unwrap();
        assert_eq!(read(&db).confirmed_at(), Some(1_006_000));
    }
    {
        let db = Store::open(&path).unwrap();
        assert!(db.is_paused("source"));
        assert!(!read(&db).connected());
        assert_eq!(read(&db).confirmed_at(), Some(1_006_000));
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn metadata_only_inventory_cannot_refresh_a_previous_working_state() {
    use aitm::inventory::{Inventory, InventoryRow};
    let mut db = memory();
    let mut report = Inventory {
        source: "Codex".into(),
        service: "Codex".into(),
        observer: "local-discovery".into(),
        epoch: 1,
        evidence: "fixture".into(),
        complete: true,
        rows: Some(vec![InventoryRow {
            id: "s".into(),
            state: Some(AgentState::Working),
            orca_id: None,
            label: None,
            details: None,
            active_runs: None,
        }]),
    };
    db.inventory(&report).unwrap();
    let confirmed = db.session("Codex", "s").unwrap().confirmed_at().unwrap();
    for (i, state) in [None, Some(AgentState::Unknown), None]
        .into_iter()
        .enumerate()
    {
        let label = format!("updated {i}");
        report.rows.as_mut().unwrap()[0].label = Some(label.clone());
        report.rows.as_mut().unwrap()[0].state = state;
        db.inventory(&report).unwrap();
        let s = db.session("Codex", "s").unwrap();
        assert_eq!(s.phase(), Phase::Active);
        assert!(!s.connected());
        assert_eq!(s.confirmed_at(), Some(confirmed));
        assert_eq!(s.discovered_name.as_ref(), Some(&label));
        assert_eq!(s.marks.iter().filter(|m| m.phase == Phase::Gap).count(), 1);
    }
    for state in [
        Some(AgentState::Working),
        Some(AgentState::Done),
        Some(AgentState::Unknown),
    ] {
        report.rows.as_mut().unwrap()[0].state = state;
        db.inventory(&report).unwrap();
        let s = db.session("Codex", "s").unwrap();
        assert!(s.connected());
        assert_eq!(
            s.phase(),
            if state == Some(AgentState::Working) {
                Phase::Active
            } else {
                Phase::Inactive
            }
        );
    }
}

#[test]
fn unknown_state_events_do_not_erase_work_or_advance_confirmation() {
    let mut db = memory();
    for (seq, state) in [
        (1, AgentState::Working),
        (2, AgentState::Unknown),
        (3, AgentState::Unknown),
        (4, AgentState::Working),
        (5, AgentState::Done),
        (6, AgentState::Unknown),
    ] {
        db.ingest(&event("status", seq, Change::AgentState { state }))
            .unwrap();
        let s = db.session("source", "status").unwrap();
        assert_eq!(
            s.phase(),
            if seq < 5 {
                Phase::Active
            } else {
                Phase::Inactive
            }
        );
        if (2..=3).contains(&seq) {
            assert!(!s.connected());
            assert_eq!(s.confirmed_at(), Some(1_001_000));
        } else {
            assert!(s.connected());
        }
    }
}
