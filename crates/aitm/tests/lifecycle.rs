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
            title: Some("브라우저 테스트".into()),
        },
    ))
    .unwrap();
    let s = db.session("source", "s").unwrap();
    db.ingest(&sample(1, BrowserTurn::Generating { title: None }))
        .unwrap();
    let same = db.session("source", "s").unwrap();
    assert_eq!(s.progress, same.progress);
    assert_eq!(s.marks.len(), same.marks.len());
    assert_eq!(same.name(), "브라우저 테스트");
    db.ingest(&event("s", 2, Change::Lost)).unwrap();
    let ready = BrowserTurn::Ready {
        result_id: "response".into(),
        historical: true,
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
fn newer_browser_snapshot_can_resume_the_same_turn() {
    let mut db = memory();
    let ready = BrowserTurn::Ready {
        result_id: "response".into(),
        historical: true,
        title: None,
    };
    let sample = |seq, turn| event("s", seq, Change::TurnSnapshot(turn));
    let completion = sample(1, ready.clone());
    db.ingest(&completion).unwrap();
    let mut stale = sample(2, BrowserTurn::Generating { title: None });
    stale.observed_at = completion.observed_at - chrono::Duration::milliseconds(1);
    db.ingest(&stale).unwrap();
    assert_eq!(db.session("source", "s").unwrap().phase(), Phase::Completed);

    db.ingest(&sample(3, BrowserTurn::Generating { title: None }))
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
