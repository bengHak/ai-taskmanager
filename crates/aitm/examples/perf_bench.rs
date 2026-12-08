use aitm::{
    AgentState, Change, Event, Mark, Phase, ProcessKey, Resource, Run, Session, Snapshot,
    inventory::{Inventory, InventoryRow},
    ipc::{Request, send},
    prompt::PromptStore,
    store::Store,
    telemetry::{Cache, LocalDetails},
};
use chrono::{Duration as ChronoDuration, Utc};
use prost::Message;
use rusqlite::Connection;
use std::{
    collections::BTreeSet,
    io::Write,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use sysinfo::{
    CpuRefreshKind, MemoryRefreshKind, Pid, ProcessRefreshKind, ProcessesToUpdate, RefreshKind,
    System,
};
use uuid::Uuid;

#[derive(Message)]
struct GenMeta {
    #[prost(message, optional, tag = "1")]
    chat: Option<GenChat>,
}
#[derive(Message)]
struct GenChat {
    #[prost(message, optional, tag = "4")]
    usage: Option<GenUsage>,
    #[prost(string, optional, tag = "19")]
    model: Option<String>,
}
#[derive(Message)]
struct GenUsage {
    #[prost(uint64, optional, tag = "2")]
    input: Option<u64>,
    #[prost(uint64, optional, tag = "3")]
    output: Option<u64>,
    #[prost(uint64, optional, tag = "5")]
    cached: Option<u64>,
    #[prost(string, optional, tag = "11")]
    response_id: Option<String>,
}
#[derive(Message)]
struct AgyStep {
    #[prost(message, optional, tag = "19")]
    user_input: Option<AgyUserInput>,
}
#[derive(Message)]
struct AgyUserInput {
    #[prost(string, optional, tag = "2")]
    user_response: Option<String>,
}

struct DaemonGuard(Child);
impl Drop for DaemonGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn bench<F: FnMut()>(name: &str, iters: usize, mut f: F) {
    // Warmup
    f();
    let start = Instant::now();
    for _ in 0..iters {
        f();
    }
    let total = start.elapsed();
    let per_iter_us = total.as_secs_f64() * 1e6 / iters as f64;
    println!(
        "{name:<48} | {iters:>5} iters | total {:>8.2} ms | per-iter {:>9.2} us",
        total.as_secs_f64() * 1e3,
        per_iter_us
    );
}

fn synthetic_session(source: &str, idx: usize, active: bool, marks_count: usize) -> Session {
    let base = 1_700_000_000_000i64 + (idx as i64) * 1000;
    let mut marks = Vec::with_capacity(marks_count);
    for m in 0..marks_count {
        marks.push(Mark {
            at: base + (m as i64) * 500,
            phase: match m % 5 {
                0 => Phase::Submitted,
                1 => Phase::Tool,
                2 => Phase::Generating,
                3 => Phase::Ready,
                _ => Phase::Completed,
            },
            run: format!("run-{}", m / 5),
            call: format!("tool_{}", m % 4),
            evidence: "synthetic benchmark evidence".into(),
        });
    }
    let mut observers = std::collections::BTreeMap::new();
    let mut observed = std::collections::BTreeMap::new();
    observers.insert("local-discovery".into(), active);
    observed.insert("local-discovery".into(), base + 50_000);
    let mut runs = std::collections::BTreeMap::new();
    if active && idx.is_multiple_of(4) {
        runs.insert(
            "run-latest".into(),
            Run {
                request: format!("req-{idx}"),
                phase: Phase::Generating,
                at: base + 50_000,
                context: Some(64_000),
                limit: Some(128_000),
                ..Default::default()
            },
        );
    }
    let parent_session_id =
        (!idx.is_multiple_of(3) && idx > 0).then(|| format!("sess-{}", idx - (idx % 3)));
    Session {
        source: source.into(),
        id: format!("sess-{idx}"),
        discovered_name: Some(format!("workspace-{idx} · sess-{idx}")),
        agent_state: Some(if active {
            AgentState::Working
        } else {
            AgentState::Done
        }),
        agent_state_at: base + 50_000,
        observers,
        observed,
        runs,
        marks,
        last: base + 50_000,
        progress: base + 50_000,
        since: base,
        local: Some(LocalDetails {
            state: Some(if active {
                AgentState::Working
            } else {
                AgentState::Done
            }),
            project: Some(format!("/Users/dev/projects/workspace-{idx}")),
            model: Some("gpt-5.3-codex".into()),
            branch: Some(format!("feat/branch-{idx}")),
            input: Some(120_000 + idx as u64 * 100),
            output: Some(15_000 + idx as u64 * 10),
            cached: Some(80_000),
            total: Some(135_000 + idx as u64 * 110),
            context: Some(64_000),
            limit: Some(128_000),
            parent_session_id,
            process: active.then_some(ProcessKey {
                pid: 10_000 + idx as u32,
                start: 1_700_000_000,
            }),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn bench_sysinfo() {
    println!("\n=== 1. Process Sampling (sysinfo on live host) ===");
    let mut sys_old = System::new();
    sys_old.refresh_all();
    bench("sysinfo: refresh_all() [baseline]", 10, || {
        sys_old.refresh_all();
    });

    let mut sys = System::new();
    let full = RefreshKind::nothing()
        .with_cpu(CpuRefreshKind::nothing().with_cpu_usage())
        .with_memory(MemoryRefreshKind::nothing().with_ram())
        .with_processes(ProcessRefreshKind::nothing().with_cpu().with_memory());
    let fast_proc = ProcessRefreshKind::nothing().with_cpu().with_memory();
    sys.refresh_specifics(full);
    let tracked: Vec<Pid> = sys.processes().keys().copied().take(25).collect();
    bench(
        "sysinfo: full targeted scan [8s discovery tick]",
        10,
        || {
            sys.refresh_specifics(full);
        },
    );
    bench(
        "sysinfo: tracked 25 PIDs [2s intermediate tick]",
        40,
        || {
            sys.refresh_cpu_usage();
            sys.refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
            sys.refresh_processes_specifics(ProcessesToUpdate::Some(&tracked), true, fast_proc);
        },
    );
    let mut tick = 0u64;
    bench(
        "sysinfo: 2-tier steady avg per 2s tick (1/4 full)",
        20,
        || {
            if tick.is_multiple_of(4) {
                sys.refresh_specifics(full);
            } else {
                sys.refresh_cpu_usage();
                sys.refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
                sys.refresh_processes_specifics(ProcessesToUpdate::Some(&tracked), true, fast_proc);
            }
            tick += 1;
        },
    );
}

fn bench_telemetry_and_prompts() {
    println!("\n=== 2. Telemetry & Prompt Extraction (Synthetic Providers) ===");
    let root = std::env::temp_dir().join(format!("aitm-bench-tel-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();

    // Codex setup: 10 sessions, 3 MiB rollout each (with prompt before last 2 MiB on 2 sessions)
    let codex_home = root.join("codex");
    std::fs::create_dir_all(codex_home.join("sessions")).unwrap();
    let cdb = Connection::open(codex_home.join("state_5.sqlite")).unwrap();
    cdb.execute_batch(
        "CREATE TABLE threads(id TEXT PRIMARY KEY, rollout_path TEXT, cwd TEXT, model TEXT, git_branch TEXT, tokens_used INTEGER, preview TEXT, first_user_message TEXT);
         CREATE TABLE thread_spawn_edges(parent_thread_id TEXT, child_thread_id TEXT PRIMARY KEY);",
    ).unwrap();
    let filler = format!(
        "{{\"type\":\"response_item\",\"payload\":{{\"type\":\"reasoning\",\"summary\":\"{}\"}}}}\n",
        "x".repeat(4096)
    );
    let mut codex_ids = Vec::new();
    for i in 0..10 {
        let id = Uuid::new_v4().to_string();
        let rollout = codex_home.join(format!("sessions/rollout-{id}.jsonl"));
        let mut f = std::fs::File::create(&rollout).unwrap();
        writeln!(
            f,
            r#"{{"type":"event_msg","payload":{{"type":"user_message","message":"Codex prompt {i}"}}}}"#
        ).unwrap();
        let pad_lines = if i < 2 { 650 } else { 50 };
        for _ in 0..pad_lines {
            f.write_all(filler.as_bytes()).unwrap();
        }
        writeln!(
            f,
            r#"{{"timestamp":"2026-12-06T12:00:00Z","type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":5000,"output_tokens":400,"total_tokens":5400}},"last_token_usage":{{"total_tokens":1200}},"model_context_window":128000}}}}}}"#
        ).unwrap();
        cdb.execute(
            "INSERT INTO threads VALUES(?1,?2,'/repo','gpt-5','main',5400,'fallback','first')",
            rusqlite::params![id, rollout.to_str().unwrap()],
        )
        .unwrap();
        codex_ids.push(id);
    }
    drop(cdb);

    // Antigravity setup: 10 conversation DBs + summaries DB
    let agy_home = root.join("agy");
    std::fs::create_dir_all(agy_home.join("conversations")).unwrap();
    let sum_db = Connection::open(agy_home.join("conversation_summaries.db")).unwrap();
    sum_db.execute_batch("CREATE TABLE conversation_summaries(conversation_id TEXT PRIMARY KEY, status TEXT, killed INTEGER)").unwrap();
    let gen_bytes = GenMeta {
        chat: Some(GenChat {
            usage: Some(GenUsage {
                input: Some(200),
                output: Some(40),
                cached: Some(100),
                response_id: Some("r1".into()),
            }),
            model: Some("gemini-3".into()),
        }),
    }
    .encode_to_vec();
    let step_bytes = AgyStep {
        user_input: Some(AgyUserInput {
            user_response: Some("Antigravity prompt text".into()),
        }),
    }
    .encode_to_vec();
    let mut agy_paths = Vec::new();
    for _ in 0..10 {
        let id = Uuid::new_v4().to_string();
        let db_path = agy_home.join(format!("conversations/{id}.db"));
        let db = Connection::open(&db_path).unwrap();
        db.execute_batch(
            "CREATE TABLE gen_metadata(idx INTEGER, data BLOB);
             CREATE TABLE steps(idx INTEGER PRIMARY KEY, step_type INTEGER, step_format INTEGER, step_payload BLOB);",
        ).unwrap();
        for j in 0..30 {
            db.execute(
                "INSERT INTO gen_metadata VALUES(?1,?2)",
                rusqlite::params![j, &gen_bytes],
            )
            .unwrap();
        }
        db.execute("INSERT INTO steps VALUES(1,14,0,?1)", [&step_bytes])
            .unwrap();
        sum_db
            .execute(
                "INSERT INTO conversation_summaries VALUES(?1,'CASCADE_RUN_STATUS_RUNNING',0)",
                [&id],
            )
            .unwrap();
        agy_paths.push((id, db_path));
    }
    drop(sum_db);

    // Claude Code setup: 10 sessions, 3 MiB JSONL each
    let claude_home = root.join("claude");
    let proj_dir = claude_home.join("projects/-repo");
    std::fs::create_dir_all(&proj_dir).unwrap();
    let mut claude_ids = Vec::new();
    for i in 0..10 {
        let id = format!("claude-sess-{i}");
        let path = proj_dir.join(format!("{id}.jsonl"));
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(
            f,
            r#"{{"type":"user","isMeta":false,"message":{{"role":"user","content":"Claude prompt {i}"}}}}"#
        ).unwrap();
        for _ in 0..600 {
            f.write_all(filler.as_bytes()).unwrap();
        }
        claude_ids.push(id);
    }

    // OpenCode setup: 10 sessions
    let oc_home = root.join("opencode");
    std::fs::create_dir_all(&oc_home).unwrap();
    let odb = Connection::open(oc_home.join("opencode.db")).unwrap();
    odb.execute_batch(
        "CREATE TABLE session(id TEXT PRIMARY KEY, parent_id TEXT);
         CREATE TABLE message(id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, data TEXT);
         CREATE TABLE part(id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT, time_created INTEGER, data TEXT);",
    ).unwrap();
    for i in 0..10 {
        let id = format!("oc-{i}");
        odb.execute("INSERT INTO session VALUES(?1,NULL)", [&id])
            .unwrap();
        odb.execute(
            "INSERT INTO message VALUES(?1,?2,100,'{\"role\":\"user\"}')",
            rusqlite::params![format!("m-{i}"), &id],
        )
        .unwrap();
        odb.execute(
            "INSERT INTO part VALUES(?1,?2,?3,100,'{\"type\":\"text\",\"text\":\"OpenCode prompt\"}')",
            rusqlite::params![format!("p-{i}"), format!("m-{i}"), &id],
        ).unwrap();
    }
    drop(odb);

    // Hermes setup: 10 sessions
    let hermes_home = root.join("hermes");
    std::fs::create_dir_all(&hermes_home).unwrap();
    let hdb = Connection::open(hermes_home.join("state.db")).unwrap();
    hdb.execute_batch(
        "CREATE TABLE sessions(id TEXT PRIMARY KEY, model TEXT, cwd TEXT, git_branch TEXT, input_tokens INTEGER, output_tokens INTEGER, cache_read_tokens INTEGER, last_activity_at REAL, ended_at INTEGER, archived INTEGER, hidden INTEGER, parent_session_id TEXT, source TEXT);
         CREATE TABLE messages(id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT, role TEXT, content TEXT, active INTEGER, display_kind TEXT);",
    ).unwrap();
    for i in 0..10 {
        let id = format!("h-{i}");
        hdb.execute(
            "INSERT INTO sessions VALUES(?1,'claude','/repo','main',100,50,10,1700000000.0,NULL,0,0,NULL,'cli')",
            [&id],
        ).unwrap();
        hdb.execute(
            "INSERT INTO messages(session_id,role,content,active,display_kind) VALUES(?1,'user','Hermes prompt',1,NULL)",
            [&id],
        ).unwrap();
    }
    drop(hdb);

    let mut cache = Cache::default();
    // Cold pass
    let t0 = Instant::now();
    for id in &codex_ids {
        let _ = cache.codex(&codex_home, id);
    }
    for (_, path) in &agy_paths {
        let _ = cache.antigravity(path);
    }
    println!(
        "{:<48} |     1 iter  | total {:>8.2} ms",
        "telemetry: cold codex(10) + agy(10)",
        t0.elapsed().as_secs_f64() * 1e3
    );

    bench("telemetry: steady codex(10) tick", 20, || {
        for id in &codex_ids {
            let _ = cache.codex(&codex_home, id);
        }
    });
    bench("telemetry: steady agy(10) + ide_prompt(10)", 20, || {
        for (_, path) in &agy_paths {
            let _ = cache.antigravity(path);
            let _ = cache.antigravity_prompt(path);
        }
    });
    bench("telemetry: steady claude_code_prompt(10)", 20, || {
        for id in &claude_ids {
            let _ = cache.claude_code_prompt(&claude_home, Some("/repo"), id);
        }
    });
    bench("telemetry: steady opencode(10)", 20, || {
        for i in 0..10 {
            let id = format!("oc-{i}");
            let _ = cache.opencode(&oc_home, &id);
        }
    });
    bench("telemetry: steady hermes_prompt(10)", 20, || {
        for i in 0..10 {
            let id = format!("h-{i}");
            let _ = cache.hermes_prompt(&hermes_home, &id);
        }
    });

    let huge_prompt = format!("  {}\r\n{}", "한글 prompt line ".repeat(5000), "tail");
    bench("prompt: sanitize(100 KiB raw)", 200, || {
        let p = aitm::prompt::sanitize(&huge_prompt);
        assert!(p.is_some());
    });

    let mut pstore = PromptStore::default();
    let mut query_keys = Vec::new();
    for i in 0..200 {
        let s = format!("sess-{i}");
        pstore.set(
            "Codex",
            s.clone(),
            None,
            "Fix the failing benchmark test",
            i,
        );
        query_keys.push(("Codex".into(), s));
    }
    let paused = BTreeSet::new();
    bench("prompt: PromptStore::query(200 sessions)", 1000, || {
        let res = pstore.query(&query_keys, &paused);
        assert_eq!(res.len(), 200);
    });

    let _ = std::fs::remove_dir_all(&root);
}

fn bench_store() {
    println!("\n=== 3. SQLite Store Hot Paths (200 sessions x 100 marks) ===");
    let dir = std::env::temp_dir().join(format!("aitm-bench-store-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("events.sqlite3");
    let store = Store::open(&db_path).unwrap();

    // Seed 200 sessions (50 active across sources, 150 historical) via events + inventory
    let now = Utc::now();
    let sources = [
        "Codex",
        "Antigravity",
        "Claude Code",
        "ChatGPT · 1234abcd",
        "Hermes",
    ];
    let mut active_codex_rows = Vec::new();
    let mut seq = 1i64;
    // Direct insert realistic sessions with 100 marks each via raw sqlite to match production size quickly
    {
        let raw = Connection::open(&db_path).unwrap();
        let tx = raw.unchecked_transaction().unwrap();
        for idx in 0..200 {
            let source = sources[idx % sources.len()];
            let active = idx < 50;
            let mut s = synthetic_session(source, idx, active, 100);
            if source == "Codex" && active {
                active_codex_rows.push(InventoryRow {
                    id: s.id.clone(),
                    orca_id: None,
                    state: Some(AgentState::Working),
                    active_runs: None,
                    label: s.discovered_name.clone(),
                    details: s.local.clone(),
                });
            }
            if source == "Codex" && idx == 55 {
                // Pending recovery candidate
                s.agent_state = Some(AgentState::Working);
                s.observers.insert("local-discovery".into(), false);
            }
            tx.execute(
                "INSERT OR REPLACE INTO sessions VALUES(?1,?2,?3)",
                rusqlite::params![s.source, s.id, serde_json::to_string(&s).unwrap()],
            )
            .unwrap();
        }
        tx.commit().unwrap();
    }
    drop(store);
    let mut store = Store::open(&db_path).unwrap();

    let codex_inventory = Inventory {
        source: "Codex".into(),
        observer: "local-discovery".into(),
        service: "Codex · 자동 감지".into(),
        evidence: "bench".into(),
        epoch: 1,
        complete: true,
        rows: Some(active_codex_rows),
    };
    store.inventory(&codex_inventory).unwrap();

    let mut snap = Snapshot::default();
    store.session_changes("inst-1", None, &mut snap).unwrap();
    let cursor = snap.sync.as_ref().unwrap().cursor.clone();

    bench("store: bound_sessions() (200 sessions)", 100, || {
        let b = store.bound_sessions().unwrap();
        assert!(!b.is_empty());
    });
    bench(
        "store: inventory() unchanged (10 active/40 total)",
        30,
        || {
            store.inventory(&codex_inventory).unwrap();
        },
    );
    bench("store: session_changes() steady cursor", 200, || {
        let mut s = Snapshot::default();
        store
            .session_changes("inst-1", Some(&cursor), &mut s)
            .unwrap();
    });
    bench("store: expire_web() (200 sessions)", 30, || {
        store.expire_web(now.timestamp_millis()).unwrap();
    });
    bench("store: expire_inventories() (200 sessions)", 50, || {
        store.expire_inventories(now.timestamp_millis()).unwrap();
    });
    let _ = store.sessions().unwrap();
    bench("store: ingest() single event", 100, || {
        seq += 1;
        let ev = Event {
            schema_version: 1,
            event_id: format!("bench-ev-{seq}"),
            source_id: "Claude Code".into(),
            session_id: "sess-2".into(),
            observer_id: "hook-bench".into(),
            epoch: 1,
            seq,
            observed_at: now + ChronoDuration::milliseconds(seq),
            request_id: "req-1".into(),
            run_id: "run-1".into(),
            call_id: "call-1".into(),
            evidence: "hook".into(),
            change: Change::Metrics {
                tokens: 5,
                estimated: false,
                context: None,
                limit: None,
                input_total: None,
                output_total: None,
                engine_tps: None,
                response_tps: None,
            },
        };
        store.ingest(&ev).unwrap();
    });

    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

fn bench_ipc() {
    println!("\n=== 4. IPC Round-Trip (live aitm-daemon, 120 sessions x 100 marks) ===");
    let dir = std::env::temp_dir().join(format!("aitm-bench-ipc-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("events.sqlite3");
    {
        let _store = Store::open(&db_path).unwrap();
        let raw = Connection::open(&db_path).unwrap();
        let tx = raw.unchecked_transaction().unwrap();
        for idx in 0..120 {
            let s = synthetic_session("Codex", idx, idx < 20, 100);
            tx.execute(
                "INSERT OR REPLACE INTO sessions VALUES(?1,?2,?3)",
                rusqlite::params![s.source, s.id, serde_json::to_string(&s).unwrap()],
            )
            .unwrap();
        }
        tx.commit().unwrap();
    }

    let daemon_bin = std::env::current_exe()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join(format!("aitm-daemon{}", std::env::consts::EXE_SUFFIX));
    if !daemon_bin.is_file() {
        println!(
            "(skipping IPC bench: build aitm-daemon first with `cargo build --release -p aitm`)"
        );
        let _ = std::fs::remove_dir_all(&dir);
        return;
    }

    unsafe {
        std::env::set_var("AITM_HOME", &dir);
    }
    let _daemon = DaemonGuard(
        Command::new(&daemon_bin)
            .env("AITM_HOME", &dir)
            .env("AITM_AUTO_DISCOVERY", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn aitm-daemon"),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if dir.join("ipc.key").is_file() && send(Request::Snapshot).is_ok() {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }

    let mut prompt_keys = Vec::new();
    for idx in 0..120 {
        let sess = format!("sess-{idx}");
        send(Request::UpdatePrompt {
            source: "Codex".into(),
            session: sess.clone(),
            request: None,
            text: format!("Realistic user prompt text for session {idx}: please investigate the bottleneck in the collector loop and add unit tests."),
        }).unwrap();
        prompt_keys.push(("Codex".into(), sess));
    }

    let init = send(Request::Changes { after: None })
        .unwrap()
        .snapshot
        .unwrap();
    let cursor = init.sync.unwrap().cursor;

    bench(
        "ipc: Request::Snapshot (120 sessions x 100 marks)",
        20,
        || {
            let r = send(Request::Snapshot).unwrap();
            assert_eq!(r.snapshot.unwrap().sessions.len(), 120);
        },
    );
    bench("ipc: Request::Changes (steady cursor)", 100, || {
        let r = send(Request::Changes {
            after: Some(cursor.clone()),
        })
        .unwrap();
        assert!(r.snapshot.unwrap().sessions.is_empty());
    });
    bench("ipc: Request::Prompts (120 sessions)", 100, || {
        let r = send(Request::Prompts {
            sessions: prompt_keys.clone(),
        })
        .unwrap();
        assert_eq!(r.prompts.unwrap().len(), 120);
    });

    drop(_daemon);
    let _ = std::fs::remove_dir_all(&dir);
}

fn bench_model_and_merge() {
    println!("\n=== 5. Model & Snapshot Merge Hot Paths (200 sessions x 200 marks) ===");
    let sessions: Vec<Session> = (0..200)
        .map(|i| {
            let mut s = synthetic_session(
                ["Codex", "Antigravity", "Claude Code", "Hermes"][i % 4],
                i,
                i < 40,
                200,
            );
            if i.is_multiple_of(10) {
                s.observers.insert("local-discovery".into(), false);
                s.agent_state = Some(AgentState::Working);
                s.marks.push(Mark {
                    at: s.last + 100,
                    phase: Phase::Gap,
                    run: String::new(),
                    call: String::new(),
                    evidence: "lost".into(),
                });
                if i.is_multiple_of(20) {
                    s.acknowledged_issue = s.current_issue();
                }
            }
            s
        })
        .collect();

    bench("model: matches_search(\"\") x 200 sessions", 1000, || {
        let mut count = 0usize;
        for s in &sessions {
            if s.matches_search("") {
                count += 1;
            }
        }
        assert_eq!(count, 200);
    });
    bench("model: matches_search(\"branch-19\") x 200", 1000, || {
        let mut count = 0usize;
        for s in &sessions {
            if s.matches_search("branch-19") {
                count += 1;
            }
        }
        assert!(count > 0);
    });
    bench("model: issue_acknowledged + has_unack x 200", 1000, || {
        let mut acked = 0usize;
        let mut unack = 0usize;
        for s in &sessions {
            if s.issue_acknowledged() {
                acked += 1;
            }
            if s.has_unacknowledged_issue() {
                unack += 1;
            }
        }
        assert!(acked > 0 && unack > 0);
    });

    let snap = std::rc::Rc::new(Snapshot {
        sessions: sessions.clone(),
        resources: vec![Resource {
            name: "Codex".into(),
            cpu: Some(12.5),
            memory: 256 * 1024 * 1024,
            count: 5,
            history: (0..150)
                .map(|i| (i * 2000, 10.0, 256 * 1024 * 1024))
                .collect(),
        }],
        ..Default::default()
    });
    let empty_delta = Snapshot {
        sync: Some(aitm::SessionSync {
            cursor: aitm::Cursor {
                instance: "inst".into(),
                revision: 1,
            },
            full: false,
            removed: vec![],
        }),
        ..Default::default()
    };
    bench(
        "desktop: Rc::make_mut(snap).merge(empty) (2 Rcs)",
        100,
        || {
            let mut feed_rc = snap.clone();
            let _board_rc = feed_rc.clone();
            std::rc::Rc::make_mut(&mut feed_rc).merge(empty_delta.clone());
            assert_eq!(feed_rc.sessions.len(), 200);
        },
    );
}

fn bench_tool_calls() {
    use aitm::tool_calls::*;
    println!(
        "\n=== 6. Tool Calls Storage, Aggregation & Pagination (25 sessions x 1,000 calls) ==="
    );
    let dir = std::env::temp_dir().join(format!("aitm-bench-tc-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut store = Store::open(&dir.join("events.sqlite3")).unwrap();

    let tools = [
        ("Bash", "cargo test --workspace"),
        ("Read", "crates/aitm/src/store.rs"),
        ("Edit", "crates/aitm/src/model.rs"),
        ("Grep", "tool_calls in crates/"),
        ("exec_command", "git diff --stat"),
        ("read_file", "apps/desktop/src/detail.rs"),
        ("apply_patch", "crates/aitm/src/ipc.rs"),
        ("web_search", "sqlite wal indexing"),
    ];
    let sources = ["Claude Code", "Codex", "OpenCode", "Hermes"];
    let models = [
        "claude-sonnet-4",
        "gpt-5.3-codex",
        "claude-opus-4",
        "hermes-3-llama-70b",
    ];
    let base = 1_750_000_000_000i64;
    let mut all_records = Vec::with_capacity(25_000);
    for s in 0..25usize {
        let src = sources[s % sources.len()];
        let mdl = models[s % models.len()];
        let sid = format!("bench-sess-{s}");
        for i in 0..1_000usize {
            let (raw_name, target) = tools[(s + i) % tools.len()];
            let mut rec = ToolCallRecord::new(
                src,
                &sid,
                format!("call-{s}-{i}"),
                raw_name,
                ToolCallOrigin::Transcript,
            )
            .unwrap();
            rec.seq = (i + 1) as i64;
            let st = base + ((s * 1_000 + i) as i64) * 500;
            let dur = ((i % 40) as i64 + 1) * 45;
            rec.started_at = Some(st);
            rec.ended_at = Some(st + dur);
            rec.duration_ms = Some(dur);
            rec.status = if i % 25 == 0 {
                ToolCallStatus::Failed
            } else {
                ToolCallStatus::Completed
            };
            rec.target_summary = Some(target.into());
            rec.model = Some(mdl.into());
            all_records.push(rec);
        }
    }

    let t0 = Instant::now();
    let inserted = store.upsert_tool_calls(&all_records).unwrap();
    let bulk_ms = t0.elapsed().as_secs_f64() * 1e3;
    assert_eq!(inserted, 25_000);
    println!(
        "{:<50} | {:>5} rows  | total {:>8.2} ms",
        "tool_calls: bulk upsert 25k rows", inserted, bulk_ms
    );

    let mut tick_seq = 25_000usize;
    bench("tool_calls: incremental upsert (10 calls)", 50, || {
        let batch: Vec<ToolCallRecord> = (0..10)
            .map(|j| {
                tick_seq += 1;
                let mut rec = ToolCallRecord::new(
                    "Codex",
                    "bench-sess-1",
                    format!("live-{tick_seq}"),
                    "exec_command",
                    ToolCallOrigin::Transcript,
                )
                .unwrap();
                rec.seq = tick_seq as i64;
                rec.started_at = Some(base + 50_000_000 + (j as i64) * 200);
                rec.ended_at = Some(base + 50_000_000 + (j as i64) * 200 + 180);
                rec.duration_ms = Some(180);
                rec.status = ToolCallStatus::Completed;
                rec.target_summary = Some("cargo test".into());
                rec
            })
            .collect();
        assert_eq!(store.upsert_tool_calls(&batch).unwrap(), 10);
    });

    let now_ms = base + 60_000_000;
    bench(
        "tool_calls: list_tool_calls global (limit 100)",
        100,
        || {
            let page = store
                .list_tool_calls(&ListQuery::default(), now_ms)
                .unwrap();
            assert_eq!(page.items.len(), 100);
        },
    );

    bench(
        "tool_calls: list_tool_calls session (limit 100)",
        200,
        || {
            let page = store
                .list_tool_calls(
                    &ListQuery {
                        source: Some("Claude Code".into()),
                        session_id: Some("bench-sess-0".into()),
                        ..Default::default()
                    },
                    now_ms,
                )
                .unwrap();
            assert_eq!(page.items.len(), 100);
        },
    );

    bench("tool_calls: tool_call_stats raw (25k rows)", 30, || {
        let stats = store
            .tool_call_stats(&StatsQuery::default(), now_ms)
            .unwrap();
        assert!(stats.summary.total_calls >= 25_000);
        assert!(stats.summary.p95_duration_ms.is_some());
    });

    bench(
        "tool_calls: tool_call_stats canonical (25k rows)",
        30,
        || {
            let stats = store
                .tool_call_stats(
                    &StatsQuery {
                        group_by_canonical: true,
                        ..Default::default()
                    },
                    now_ms,
                )
                .unwrap();
            assert!(stats.by_tool.len() <= 8);
        },
    );

    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

fn main() {
    bench_sysinfo();
    bench_telemetry_and_prompts();
    bench_store();
    bench_ipc();
    bench_model_and_merge();
    bench_tool_calls();
}
