use super::*;
use rusqlite::{Connection, OpenFlags, Row, types::ValueRef};
use std::fs;

fn db(path: &Path) -> Result<Connection> {
    let sidecar = |suffix: &str| {
        let mut s = path.as_os_str().to_owned();
        s.push(suffix);
        PathBuf::from(s)
    };
    // With a live WAL, never ignore its pages or create missing sidecars.
    let db = if sidecar("-wal").try_exists()? {
        ensure!(sidecar("-shm").try_exists()?, "WAL not ready");
        crate::telemetry::read_db(path)?
    } else {
        let mut uri =
            url::Url::from_file_path(path).map_err(|_| anyhow::anyhow!("invalid path"))?;
        uri.set_query(Some("mode=ro&immutable=1"));
        Connection::open_with_flags(
            uri.as_str(),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
        )?
    };
    db.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF; BEGIN")?;
    Ok(db)
}
fn has(c: &Connection, name: &str) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name=? AND type='table')",
        [name],
        |r| r.get(0),
    )?)
}
fn stamp(row: &Row<'_>, i: usize) -> Option<i64> {
    match row.get_ref(i).ok()? {
        ValueRef::Text(t) => millis(std::str::from_utf8(t).ok()?),
        ValueRef::Real(x) => Some((x * 1000.) as i64),
        ValueRef::Integer(x) => x.checked_mul(1000),
        _ => None,
    }
}
fn state(value: &str) -> State {
    match value {
        "completed" | "done" | "success" => State::Done,
        "running" | "dispatched" => State::Running,
        "failed" | "error" | "timed_out" => State::Failed,
        "cancelled" | "canceled" | "stopped" | "interrupted" => State::Stopped,
        "blocked" | "waiting" => State::Waiting,
        "todo" | "ready" | "scheduled" => State::Planned,
        _ => State::Unknown,
    }
}
pub(super) fn legacy(id: &str) -> Option<&str> {
    let (date, clock) = id.strip_prefix("cron_")?.rsplit_once('_')?;
    let (key, day) = date.rsplit_once('_')?;
    (!key.is_empty()
        && day.len() == 8
        && clock.len() == 6
        && day.bytes().chain(clock.bytes()).all(|x| x.is_ascii_digit()))
    .then_some(key)
}
fn group<'a>(tasks: &'a mut BTreeMap<String, Task>, job: &str) -> &'a mut Task {
    tasks.entry(job.to_owned()).or_insert_with(|| Task {
        id: format!("cron/{job}"),
        kind: Kind::Cron,
        ..Default::default()
    })
}
#[derive(Deserialize)]
struct Jobs {
    jobs: Vec<Job>,
}
#[derive(Deserialize)]
struct Job {
    id: String,
    name: Option<String>,
    enabled: Option<bool>,
    next_run_at: Option<String>,
    last_run_at: Option<String>,
}
fn profile(home: &Path, scope: &str, name: &str) -> Result<Bot> {
    let mut bot = Bot::new(Platform::Hermes, scope, name, name);
    let mut cron = BTreeMap::new();
    let jobs = home.join("cron/jobs.json");
    if jobs.try_exists()? {
        for j in serde_json::from_reader::<_, Jobs>(fs::File::open(jobs)?)?.jobs {
            let t = group(&mut cron, &j.id);
            t.title = label(j.name.as_deref().unwrap_or_default());
            t.at = j
                .last_run_at
                .as_deref()
                .and_then(millis)
                .unwrap_or_default();
            if j.enabled == Some(true) {
                t.state = State::Planned;
                t.next = j.next_run_at.as_deref().and_then(millis);
            }
        }
    }
    let ledger = home.join("cron/executions.db");
    let mut index = BTreeMap::new();
    if ledger.try_exists()? {
        let c = db(&ledger)?;
        let mut q =
            c.prepare("SELECT id,job_id,status,started_at,finished_at,claimed_at FROM executions")?;
        let mut rows = q.query([])?;
        while let Some(r) = rows.next()? {
            let (id, job): (String, String) = (r.get(0)?, r.get(1)?);
            let t = group(&mut cron, &job);
            ensure!(!job.is_empty() && !id.is_empty(), "empty execution key");
            ensure!(
                index.insert((job, id.clone()), t.runs.len()).is_none(),
                "duplicate execution key"
            );
            t.runs.push(Run {
                id: format!("execution/{id}"),
                run_id: Some(id),
                state: state(&r.get::<_, String>(2)?),
                start: stamp(r, 3).or_else(|| stamp(r, 5)).unwrap_or_default(),
                end: stamp(r, 4),
                ..Default::default()
            });
        }
    }
    let file = home.join("state.db");
    if file.try_exists()? {
        let c = db(&file)?;
        let mut admissions = BTreeMap::new();
        if has(&c, "session_admissions")? {
            let mut q=c.prepare("SELECT target_session_id,request_id FROM session_admissions WHERE principal_id='cron-owner' ORDER BY seq")?;
            for row in q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
                let (sid, request) = row?;
                if let Some((job, run)) = request
                    .strip_prefix("cron:")
                    .and_then(|x| x.split_once(':'))
                    && !job.is_empty()
                    && !run.is_empty()
                    && !run.contains(':')
                {
                    admissions
                        .entry(sid)
                        .or_insert_with(BTreeSet::new)
                        .insert((job.to_owned(), run.to_owned()));
                }
            }
        }
        let mut children = BTreeMap::new();
        if has(&c, "resumable_subagents")? {
            let mut q=c.prepare("SELECT json_extract(record_json,'$.session_id'),json_extract(record_json,'$.delegation_id') FROM resumable_subagents WHERE json_valid(record_json)")?;
            let mut rows = q.query([])?;
            while let Some(r) = rows.next()? {
                if let (Some(s), Some(d)) = (
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, Option<String>>(1)?,
                ) {
                    children.insert(s, d);
                }
            }
        }
        let mut delegates = BTreeMap::new();
        if has(&c, "async_delegations")? {
            let mut q=c.prepare("SELECT delegation_id,parent_session_id,state,dispatched_at,completed_at FROM async_delegations")?;
            let mut rows = q.query([])?;
            while let Some(r) = rows.next()? {
                let key: String = r.get(0)?;
                let mut task = Task {
                    id: format!("delegation/{key}"),
                    kind: Kind::Delegation,
                    parent: r.get(1)?,
                    state: state(&r.get::<_, String>(2)?),
                    start: stamp(r, 3).unwrap_or_default(),
                    end: stamp(r, 4),
                    ..Default::default()
                };
                task.at = task.end.unwrap_or(task.start);
                delegates.insert(key, task);
            }
        }
        let cols = c
            .prepare("SELECT name FROM pragma_table_info('sessions')")?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<BTreeSet<_>>>()?;
        let mut fields = [
            "parent_session_id",
            "last_activity_at",
            "input_tokens",
            "output_tokens",
            "actual_cost_usd",
            "estimated_cost_usd",
        ]
        .map(|s| if cols.contains(s) { s } else { "NULL" })
        .join(",");
        if has(&c, "session_turn_leases")? {
            fields.push_str(
                ",(SELECT MAX(expires_at) FROM session_turn_leases WHERE conversation_id=s.id)",
            );
        } else {
            fields.push_str(",NULL");
        }
        let mut q = c.prepare(&format!(
            "SELECT id,source,started_at,ended_at,{fields} FROM sessions s {}",
            if cols.contains("hidden") {
                "WHERE coalesce(hidden,0)=0"
            } else {
                ""
            }
        ))?;
        let mut rows = q.query([])?;
        let at = now();
        while let Some(r) = rows.next()? {
            let sid: String = r.get(0)?;
            let src: String = r.get(1)?;
            let parent: Option<String> = r.get(4)?;
            let end = stamp(r, 3);
            let usage = Usage {
                tokens: match (r.get::<_, Option<i64>>(6)?, r.get::<_, Option<i64>>(7)?) {
                    (None, None) => None,
                    (i, o) => Some(i.unwrap_or(0).saturating_add(o.unwrap_or(0))),
                },
                actual: r.get(8)?,
                estimate: r.get(9)?,
            };
            let run = Run {
                id: format!("session/{sid}"),
                session: Some(sid.clone()),
                state: if end.is_some() {
                    State::Ended
                } else if stamp(r, 10).is_some_and(|e| e > at) {
                    State::Running
                } else {
                    State::Unknown
                },
                start: stamp(r, 2).unwrap_or_default(),
                end,
                usage,
                ..Default::default()
            };
            if src == "cron" {
                if let Some(keys) = admissions.remove(&sid)
                    && let Some((job, execution)) = keys.first()
                    && keys.iter().all(|(candidate, _)| candidate == job)
                {
                    let t = group(&mut cron, job);
                    if keys.len() == 1
                        && let Some(&i) = index.get(&(job.clone(), execution.clone()))
                    {
                        let record = &mut t.runs[i];
                        if record.session.is_none() {
                            record.session = Some(sid);
                            record.usage = run.usage;
                        } else if record.session.as_ref() != Some(&sid)
                            && !record.additional_sessions.contains(&sid)
                        {
                            record.additional_sessions.push(sid);
                            // Never present one session's partial usage as the execution total.
                            record.usage = Usage::default();
                        }
                    } else {
                        t.runs.push(run);
                    }
                    continue;
                }
                if let Some(job) = legacy(&sid) {
                    group(&mut cron, job).runs.push(run);
                    continue;
                }
            }
            if src == "subagent"
                && let Some(d) = children.get(&sid).and_then(|k| delegates.get_mut(k))
                && parent.is_some()
                && d.parent == parent
            {
                d.runs.push(run);
                continue;
            }
            bot.tasks.push(Task {
                id: run.id.clone(),
                kind: if src == "subagent" {
                    Kind::Delegation
                } else {
                    Kind::Session
                },
                session: Some(sid),
                parent: if src == "subagent" { parent } else { None },
                start: run.start,
                at: end.or_else(|| stamp(r, 5)).unwrap_or(run.start),
                end,
                state: run.state,
                runs: vec![run],
                ..Default::default()
            });
        }
        bot.tasks.extend(delegates.into_values());
    }
    for mut task in cron.into_values() {
        for r in &task.runs {
            task.at = task.at.max(r.end.unwrap_or(r.start));
        }
        if task.running() {
            task.state = State::Running;
        }
        bot.tasks.push(task);
    }
    Ok(bot)
}
pub(super) fn read(root: &Path, scope: &str) -> Result<Vec<Bot>> {
    ensure!(root.is_dir(), "missing Hermes home");
    let mut bots = vec![profile(root, scope, "default")?];
    let profiles = root.join("profiles");
    if profiles.try_exists()? {
        for dir in fs::read_dir(&profiles)? {
            let d = dir?;
            let path = d.path();
            let name = d.file_name();
            let Some(name) = name.to_str() else { continue };
            if !d.file_type()?.is_dir()
                || name == "default"
                || name.len() > 64
                || !name.bytes().enumerate().all(|(i, b)| {
                    b.is_ascii_lowercase()
                        || b.is_ascii_digit()
                        || i > 0 && matches!(b, b'_' | b'-')
                })
                || profiles.join(".deleted").join(name).try_exists()?
            {
                continue;
            }
            if [
                "config.yaml",
                ".env",
                "SOUL.md",
                "auth.json",
                "profile.yaml",
                "state.db",
            ]
            .iter()
            .any(|f| path.join(f).is_file())
            {
                bots.push(profile(&path, scope, name)?);
            }
        }
    }
    let mut boards = vec![("default".into(), root.join("kanban.db"))];
    let dir = root.join("kanban/boards");
    if dir.try_exists()? {
        for entry in fs::read_dir(dir)? {
            let d = entry?;
            if d.file_type()?.is_dir() {
                boards.push((
                    d.file_name().to_string_lossy().into_owned(),
                    d.path().join("kanban.db"),
                ));
            }
        }
    }
    for (board, file) in boards {
        if file.try_exists()? {
            kanban(&mut bots, scope, &board, &db(&file)?)?;
        }
    }
    bots.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(bots)
}
fn kanban(bots: &mut Vec<Bot>, scope: &str, board: &str, c: &Connection) -> Result<()> {
    let mut q = c.prepare(
        "SELECT id,assignee,status,created_at,started_at,completed_at,session_id,title FROM tasks",
    )?;
    let mut runs = c.prepare(
        "SELECT id,status,started_at,ended_at FROM task_runs WHERE task_id=? AND profile=?",
    )?;
    let mut rows = q.query([])?;
    while let Some(r) = rows.next()? {
        let owner = r.get::<_, Option<String>>(1)?;
        let profile = bots
            .iter()
            .position(|b| b.assignment == Assignment::Assigned && Some(&b.id) == owner.as_ref());
        let bot = if let Some(i) = profile {
            &mut bots[i]
        } else {
            // These are display groups, never profiles. A slash cannot occur in a
            // validated profile name. Do not persist an unresolved assignee.
            let (assignment, id) = if owner.as_deref().is_none_or(|s| s.trim().is_empty()) {
                (Assignment::Unassigned, "/unassigned")
            } else {
                (Assignment::Unresolved, "/unresolved")
            };
            let i = bots
                .iter()
                .position(|b| b.assignment == assignment)
                .unwrap_or_else(|| {
                    let mut group = Bot::new(Platform::Hermes, scope, id, "");
                    group.assignment = assignment;
                    bots.push(group);
                    bots.len() - 1
                });
            &mut bots[i]
        };
        let id: String = r.get(0)?;
        let start = stamp(r, 4).or_else(|| stamp(r, 3)).unwrap_or_default();
        let end = stamp(r, 5);
        let mut t = Task {
            id: format!("kanban/{board}/{id}"),
            kind: Kind::Kanban,
            title: label(&r.get::<_, String>(7)?),
            state: state(&r.get::<_, String>(2)?),
            start,
            at: end.unwrap_or(start),
            end,
            session: r.get(6)?,
            ..Default::default()
        };
        let Some(owner) = owner.filter(|_| bot.assignment == Assignment::Assigned) else {
            bot.tasks.push(t);
            continue;
        };
        let mut rr = runs.query([&id, &owner])?;
        while let Some(x) = rr.next()? {
            t.runs.push(Run {
                id: format!("kanban/{board}/{}", x.get::<_, i64>(0)?),
                state: state(&x.get::<_, String>(1)?),
                start: stamp(x, 2).unwrap_or_default(),
                end: stamp(x, 3),
                ..Default::default()
            });
        }
        bot.tasks.push(t);
    }
    Ok(())
}
