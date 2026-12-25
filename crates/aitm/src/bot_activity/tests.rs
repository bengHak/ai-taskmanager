use super::*;
use serde_json::json;

#[test]
fn isolated_profiles_and_cron_identity() -> Result<()> {
    let root = tempfile::tempdir()?;
    for name in ["", "profiles/ops", "profiles/deleted"] {
        let p = root.path().join(name);
        std::fs::create_dir_all(p.join("cron"))?;
        let db = rusqlite::Connection::open(p.join("state.db"))?;
        db.execute_batch("CREATE TABLE sessions(id TEXT,source TEXT,started_at REAL,ended_at REAL,input_tokens INTEGER,estimated_cost_usd REAL,actual_cost_usd REAL);
 INSERT INTO sessions VALUES('cron_a_job_20261010_101010','cron',10,11,8,0,NULL),('local-123','cron',10,11,2,1,2),('chat','cli',1,NULL,NULL,NULL,NULL);
 CREATE TABLE session_admissions(seq INTEGER,principal_id TEXT,target_session_id TEXT,request_id TEXT);
 INSERT INTO session_admissions VALUES(1,'cron-owner','local-123','cron:a_job:exec');")?;
        rusqlite::Connection::open(p.join("cron/executions.db"))?.execute_batch("CREATE TABLE executions(id TEXT,job_id TEXT,status TEXT,started_at REAL,finished_at REAL,claimed_at REAL); INSERT INTO executions VALUES('exec','a_job','completed',10,11,9),('script','a_job','failed',10,11,9);")?;
    }
    std::fs::create_dir_all(root.path().join("profiles/.deleted"))?;
    std::fs::write(root.path().join("profiles/.deleted/deleted"), "deleted")?;
    let bots = hermes::read(root.path(), "scope")?;
    assert_eq!(bots.len(), 2);
    assert_ne!(bots[0].key, bots[1].key);
    for bot in bots {
        let t = bot.tasks.iter().find(|t| t.kind == Kind::Cron).unwrap();
        assert_eq!(t.runs.len(), 3);
        assert_eq!(t.cron_counts(), (2, 1));
        assert_eq!(t.runs[0].session.as_deref(), Some("local-123"));
        assert_eq!(t.runs[0].usage.actual, Some(2.));
        assert_eq!(t.runs[1].session, None);
        assert_eq!(bot.tasks[0].state, State::Unknown);
    }
    Ok(())
}

#[test]
fn orca_linked_unlinked_and_partial_refresh() -> Result<()> {
    let query = |args: &[&str]| {
        Ok(match args[1] {
            "list" => json!({"bots":[{"name":"alpha","id":"a"}]}),
            "chats" => json!({"chats":[{"id":"c","lastSaid":"DO NOT STORE"}]}),
            "work" => {
                json!({"items":[{"dispatchId":"d","state":"completed"},{"dispatchId":"orphan","state":"stopped"}]})
            }
            "item" if args.contains(&"--cursor") => {
                json!({"botId":"a","items":[{"uid":"x","version":1,"status":"done","owner":{"botId":"a"},"links":[]}]})
            }
            "item" => {
                json!({"botId":"a","items":[{"uid":"x","version":2,"status":"needs_you","owner":{"botId":"a"},"title":"DO NOT STORE","chat":{"id":"c"},"links":[{"kind":"dispatch","ref":"d"},{"kind":"dispatch","ref":"d"}]},{"uid":"y","status":"waiting","owner":{"botId":"a"},"links":[]}],"nextCursor":"next"})
            }
            _ => unreachable!(),
        })
    };
    let bots = orca::read_with("host", query)?;
    assert_eq!(bots[0].tasks.len(), 3);
    let t = &bots[0].tasks[0];
    assert!(t.needs_you());
    assert_eq!(t.runs.len(), 1);
    assert_eq!(t.runs[0].state, State::Done);
    assert!(!bots[0].tasks[1].needs_you());
    let tmp = tempfile::tempdir()?;
    let mut collector = Collector {
        platform: Platform::Orca,
        root: tmp.path().into(),
        scope: "host".into(),
        file: tmp.path().join("snap"),
        previous: Arc::default(),
        fingerprint: None,
    };
    let saved = collector.publish(Ok(bots));
    assert!(saved.online);
    assert!(!std::fs::read_to_string(&collector.file)?.contains("DO NOT STORE"));
    let partial = orca::read_with("host", |args| {
        ensure!(!args.contains(&"--cursor"), "failed page");
        query(args)
    });
    let stale = collector.publish(partial);
    assert!(!stale.online);
    assert_eq!(stale.bots, saved.bots);
    assert!(collector.publish(orca::read_with("host", query)).online);
    Ok(())
}

#[test]
#[ignore = "Local read-only integration probe. Prints only counts."]
fn live_sources() -> Result<()> {
    let root = crate::discovery::default_hermes_home().unwrap();
    for bots in [hermes::read(&root, "test")?, orca::read("test", &[])?] {
        let tasks = bots.iter().flat_map(|b| &b.tasks).collect::<Vec<_>>();
        println!(
            "{} bots={} tasks={} runs={} active={} cron={} linked={} chats={}",
            bots[0].platform.name(),
            bots.len(),
            tasks.len(),
            tasks.iter().map(|t| t.runs.len()).sum::<usize>(),
            tasks.iter().filter(|t| t.running()).count(),
            tasks.iter().filter(|t| t.kind == Kind::Cron).count(),
            tasks.iter().filter(|t| t.chat.is_some()).count(),
            bots.iter().map(|b| b.chats).sum::<usize>()
        );
    }
    Ok(())
}

#[test]
fn scheduled_sessions_are_not_execution_evidence() -> Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path().join("cron");
    std::fs::create_dir_all(&dir)?;
    let db = rusqlite::Connection::open(root.path().join("state.db"))?;
    db.execute_batch("CREATE TABLE sessions(id TEXT PRIMARY KEY, source TEXT,started_at REAL,ended_at REAL);
        CREATE TABLE session_admissions(seq INTEGER,principal_id TEXT,target_session_id TEXT,request_id TEXT);
        INSERT INTO sessions VALUES ('unverified','cron',1,2),('ambiguous','cron',1,2),('linked','cron',1,2),('also-linked','cron',1,2);
        INSERT INTO session_admissions VALUES
        (1,'cron-owner','unverified','cron:daily:missing'),
        (2,'cron-owner','ambiguous','cron:daily:a'),
        (3,'cron-owner','ambiguous','cron:daily:b'),
        (4,'cron-owner','linked','cron:daily:a'),
        (5,'cron-owner','linked','cron:daily:a'),
        (6,'cron-owner','also-linked','cron:daily:a');")?;
    let read = || -> Result<Task> {
        Ok(hermes::read(root.path(), "host")?
            .remove(0)
            .tasks
            .into_iter()
            .find(|t| t.kind == Kind::Cron && t.id == "cron/daily")
            .unwrap())
    };
    let sessions = read()?;
    assert_eq!(sessions.cron_counts(), (0, 4));
    assert!(
        sessions
            .runs
            .iter()
            .all(|r| r.state == State::Ended && r.run_id.is_none())
    );
    let ledger = rusqlite::Connection::open(dir.join("executions.db"))?;
    ledger.execute_batch("CREATE TABLE executions(id TEXT,job_id TEXT,status TEXT,started_at REAL,finished_at REAL,claimed_at REAL);
        INSERT INTO executions VALUES ('a','daily','failed',1,2,0),('b','daily','completed',1,2,0);")?;
    let mixed = read()?;
    assert_eq!(mixed.cron_counts(), (2, 2));
    let record = mixed.runs.iter().find(|r| r.id == "execution/a").unwrap();
    assert_eq!(record.state, State::Failed);
    assert_eq!(record.additional_sessions.len(), 1);
    assert!(
        mixed
            .runs
            .iter()
            .any(|r| r.id == "session/ambiguous" && r.state == State::Ended)
    );
    db.execute("DELETE FROM sessions", [])?;
    assert_eq!(read()?.cron_counts(), (2, 0));
    ledger.execute_batch("INSERT INTO executions VALUES ('a','daily','completed',1,2,0);")?;
    assert!(read().is_err());
    Ok(())
}
