use super::*;
use serde_json::json;

#[test]
fn orca_successor_does_not_revive_old_items_or_poison_the_cache() -> Result<()> {
    // 28 closed items share 30 historical dispatches through 38 links.
    // All links describe one current successor, which also has its own item.
    let mut items = vec![
        json!({"uid":"current","owner":{"botId":"a"},"status":"in_progress",
        "links":[{"kind":"dispatch","ref":"new","latest":null,"state":"working","startedAt":9000}]}),
    ];
    let mut n = 0;
    for i in 0..28 {
        let count = if i < 19 {
            1
        } else if i < 27 {
            2
        } else {
            3
        };
        let links = (0..count).map(|_| {
            let id = format!("old-{}", n % 30);
            n += 1;
            json!({"kind":"dispatch","ref":id,"latest":"new","state":"working","startedAt":9000})
        }).collect::<Vec<_>>();
        items.push(
            json!({"uid":format!("past-{i}"),"owner":{"botId":"a"},"status":"done",
            "version":3,"closedAt":3000,"links":links}),
        );
    }
    let query = |args: &[&str]| {
        Ok(match (args[0], args[1]) {
            ("bot", "list") => json!({"bots":[{"name":"alpha","id":"a"}]}),
            ("bot", "chats") => json!({"chats":[]}),
            ("bot", "work") => json!({"items":[]}),
            ("bot", "item") => json!({"botId":"a","items":items}),
            ("agent", "list") => json!({"agents":[]}),
            ("orchestration", "worker-show") => {
                let id = args[3];
                assert!(id.starts_with("old-"));
                let status = if id == "old-0" { "failed" } else { "completed" };
                json!({"dispatch":{"id":id,"taskId":id,"runId":"shared","status":status,
                    "dispatchedAt":"1970-01-01 00:00:01","completedAt":"1970-01-01T00:00:02Z"},
                    "worker":{"stage":"settled","effects":[{"kind":"terminal","sessionId":"reused"}]},
                    "observation":{"status":"live"},"handedOnTo":"new"})
            }
            _ => unreachable!(),
        })
    };
    let mut legacy = orca::read_with("host", query)?;
    for t in &mut legacy[0].tasks {
        for r in &mut t.runs {
            r.state = State::Running;
            r.start = 9000;
            r.task_id = Some("cached".into());
        }
    }
    assert_eq!(legacy[0].tasks.iter().filter(|t| t.running()).count(), 29);
    let dir = tempfile::tempdir()?;
    let old_file = dir.path().join("bots-v1-Orca-host.json");
    save(
        &old_file,
        &Snapshot {
            bots: legacy,
            checked: 10,
            online: true,
        },
    )?;
    let (file, cached) = load_cache(dir.path(), Platform::Orca, "host");
    assert!(!cached.online);
    assert_eq!(
        cached.bots[0].tasks.iter().filter(|t| t.running()).count(),
        1
    );
    let mut collector = Collector {
        platform: Platform::Orca,
        root: dir.path().into(),
        scope: "host".into(),
        file,
        previous: Arc::new(cached),
        fingerprint: None,
        history_cursor: 0,
    };
    for _ in 0..5 {
        let bots = orca::read_with_history(
            "host",
            &collector.previous.bots,
            &mut collector.history_cursor,
            query,
        )?;
        let snap = collector.publish(Ok(bots));
        let active = snap.bots[0]
            .tasks
            .iter()
            .filter(|t| t.running())
            .collect::<Vec<_>>();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].runs[0].id, "new");
        assert_eq!(active[0].runs[0].start, 9000);
    }
    let (_, restored) = load_cache(dir.path(), Platform::Orca, "host");
    let old = restored.bots[0]
        .tasks
        .iter()
        .filter(|t| t.state == State::Done)
        .flat_map(|t| &t.runs)
        .collect::<Vec<_>>();
    assert_eq!(old.len(), 38);
    assert_eq!(old.iter().map(|r| &r.id).collect::<BTreeSet<_>>().len(), 30);
    for r in old {
        assert_eq!(
            r.state,
            if r.id == "old-0" {
                State::Failed
            } else {
                State::Done
            }
        );
        assert_eq!((r.start, r.end, &r.session), (1000, Some(2000), &None));
    }
    assert!(old_file.exists());
    Ok(())
}

#[test]
fn orca_exact_dispatch_evidence_beats_successor_and_terminal_liveness() -> Result<()> {
    let query = |args: &[&str]| {
        Ok(match (args[0], args[1]) {
            ("bot", "list") => json!({"bots":[{"name":"alpha","id":"a"}]}),
            ("bot", "chats") => json!({"chats":[]}),
            ("agent", "list") => json!({"agents":[]}),
            ("bot", "work") => json!({"items":[
                {"dispatchId":"resumed","state":"working","startedAt":400},
                {"dispatchId":"finished","state":"working","startedAt":10},
                {"dispatchId":"orphan","state":"working","startedAt":50},
                {"dispatchId":"known","state":"stopped","startedAt":12,"settledAt":20}
            ]}),
            ("bot", "item") => json!({"botId":"a","items":[
                {"uid":"x","owner":{"botId":"a"},"status":"done","closedAt":100,"links":[
                    {"kind":"dispatch","ref":"resumed","latest":"other","state":"completed","settledAt":300},
                    {"kind":"dispatch","ref":"finished","state":"working"},
                    {"kind":"dispatch","ref":"known","latest":"other","state":"working","startedAt":900},
                    {"kind":"dispatch","ref":"unknown","latest":"other","state":"working","startedAt":900},
                    {"kind":"dispatch","ref":"remote","host":"server","latest":"other","state":"working"},
                    {"kind":"dispatch","ref":"timed","state":"working","settledAt":99}
                ]}
            ]}),
            ("orchestration", "worker-show") => match args[3] {
                "resumed" => json!({"dispatch":{"id":"resumed","status":"dispatched"},
                    "projection":{"dispatchId":"resumed","outcome":"in_progress"}}),
                "finished" => {
                    json!({"dispatch":{"id":"finished","status":"completed","completedAt":90},
                    "observation":{"status":"live","agentWait":{}}})
                }
                "known" => json!({"dispatch":{"id":"known","status":"stopped"}}),
                "orphan" => {
                    json!({"dispatch":{"id":"orphan"},"worker":{"state":"succeeded","stage":"settled"}})
                }
                "unknown" => {
                    json!({"dispatch":{"id":"other","status":"completed","completedAt":300}})
                }
                "timed" => anyhow::bail!("history unavailable"),
                id => panic!("unexpected lookup for {id}"),
            },
            _ => unreachable!(),
        })
    };
    let bots = orca::read_with_history("host", &[], &mut 0, query)?;
    let tasks = &bots[0].tasks;
    let t = &tasks[0];
    assert!(t.running() && !t.needs_you());
    assert_eq!(
        t.runs.iter().filter(|r| r.state == State::Running).count(),
        1
    );
    assert_eq!((t.runs[0].start, t.runs[0].end), (400, None));
    assert_eq!((t.runs[1].state, t.runs[1].end), (State::Done, Some(90)));
    assert_eq!((t.runs[2].state, t.runs[2].end), (State::Stopped, Some(20)));
    for r in &t.runs[3..5] {
        assert_eq!((r.state, r.start, r.end), (State::Unknown, 0, None));
    }
    assert_eq!(t.runs[5].state, State::Ended);
    assert_eq!(tasks[1].state, State::Done);
    assert!(!tasks[1].running());
    Ok(())
}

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
        history_cursor: 0,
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
    for bots in [
        hermes::read(&root, "test")?,
        orca::read("test", &[], &mut 0)?,
    ] {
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

#[test]
fn hermes_board_keeps_missing_and_unresolved_assignments_separate() -> Result<()> {
    let home = tempfile::tempdir()?;
    {
        let db = rusqlite::Connection::open(home.path().join("kanban.db"))?;
        db.execute_batch("
            CREATE TABLE tasks(id TEXT,assignee TEXT,status TEXT,created_at INTEGER,started_at INTEGER,completed_at INTEGER,session_id TEXT,title TEXT);
            CREATE TABLE task_runs(id INTEGER,status TEXT,started_at INTEGER,ended_at INTEGER,task_id TEXT,profile TEXT);
            INSERT INTO tasks VALUES
              ('a',NULL,'todo',1,NULL,NULL,NULL,'Private task A'),
              ('b','removed-profile','unknown',1,NULL,NULL,NULL,'Private task B'),
              ('c','default','done',1,2,3,NULL,'Private task C');
            INSERT INTO task_runs VALUES (1,'running',1,NULL,'a','default'), (2,'running',1,NULL,'b','removed-profile'), (3,'done',2,3,'c','default');
        ")?;
    }
    let bots = hermes::read(home.path(), "local")?;
    assert_eq!(bots.len(), 3);
    for (assignment, id, n) in [
        (Assignment::Unassigned, "a", 0),
        (Assignment::Unresolved, "b", 0),
        (Assignment::Assigned, "c", 1),
    ] {
        let bot = bots.iter().find(|b| b.assignment == assignment).unwrap();
        assert_eq!(bot.tasks.len(), 1);
        assert_eq!(bot.tasks[0].id, format!("kanban/default/{id}"));
        assert_eq!(bot.tasks[0].runs.len(), n);
    }
    let data = serde_json::to_string(&bots)?;
    assert!(!data.contains("Private task") && !data.contains("removed-profile"));
    let restored: Vec<Bot> = serde_json::from_str(&data)?;
    assert_eq!(
        restored
            .iter()
            .filter(|b| b.assignment == Assignment::Assigned)
            .count(),
        1
    );
    Ok(())
}
