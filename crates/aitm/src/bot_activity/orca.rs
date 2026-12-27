use super::*;
use serde_json::Value;
use std::process::Command;

fn call(args: &[&str]) -> Result<Value> {
    let exe = crate::discovery::orca_executable().context("Orca CLI")?;
    let mut cmd = Command::new(exe);
    // Never borrow a bot, agent, or paired-server identity from the launching shell.
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("ORCA_") {
            cmd.env_remove(name);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd.args(args).args(["--environment", "local", "--json"]);
    let mut value: Value = serde_json::from_slice(&crate::discovery::output(&mut cmd)?)?;
    ensure!(value["ok"] == true, "Orca unavailable");
    Ok(value["result"].take())
}
fn rows<'a>(v: &'a Value, k: &str) -> Result<&'a [Value]> {
    Ok(v[k].as_array().context("missing array")?)
}
fn text(v: &Value, k: &str) -> Option<String> {
    v[k].as_str()
        .filter(|s| !s.is_empty() && s.len() <= 512 && !s.chars().any(char::is_control))
        .map(String::from)
}
fn id(v: &Value, k: &str) -> Result<String> {
    text(v, k).context("missing id")
}
fn time(v: &Value, k: &str) -> Option<i64> {
    v[k].as_i64().or_else(|| v[k].as_str().and_then(millis))
}
fn status(v: &Value) -> State {
    match v.as_str().unwrap_or_default() {
        "in_progress" | "working" => State::Running,
        "needs_you" => State::NeedsYou,
        "waiting" => State::Waiting,
        "planned" => State::Planned,
        "done" | "completed" | "succeeded" => State::Done,
        "stopped" | "canceled" | "cancelled" => State::Stopped,
        "failed" => State::Failed,
        _ => State::Unknown,
    }
}
fn run(v: &Value, key: &str) -> Result<Run> {
    let end = time(v, "settledAt");
    let state = status(&v["state"]);
    Ok(Run {
        id: id(v, key)?,
        state: if end.is_some() && !settled(state) {
            State::Ended
        } else {
            state
        },
        start: time(v, "startedAt").unwrap_or_default(),
        end,
        ..Default::default()
    })
}
fn settled(state: State) -> bool {
    matches!(
        state,
        State::Done | State::Stopped | State::Failed | State::Ended
    )
}
fn dispatch_time(d: &Value, key: &str) -> Option<i64> {
    // Orca also emits SQLite UTC timestamps for dispatchedAt.
    time(d, key).or_else(|| {
        chrono::NaiveDateTime::parse_from_str(d[key].as_str()?, "%Y-%m-%d %H:%M:%S%.f")
            .ok()
            .map(|t| t.and_utc().timestamp_millis())
    })
}
fn enrich(r: &mut Run, show: &Value) {
    let d = &show["dispatch"];
    if d["id"] != r.id {
        return;
    }
    r.run_id = text(d, "runId");
    r.task_id = text(d, "taskId");
    let worker = &show["worker"];
    let matching = worker["dispatchId"].is_null() || worker["dispatchId"] == r.id;
    let outcome = status(&d["status"]);
    let worker_state = if matching {
        status(&worker["state"])
    } else {
        State::Unknown
    };
    if let Some(start) = dispatch_time(d, "dispatchedAt") {
        r.start = start;
    }
    if let Some(end) = dispatch_time(d, "completedAt") {
        r.end = Some(end);
    }
    if settled(outcome) {
        r.state = outcome;
    } else if settled(worker_state) {
        r.state = worker_state;
    } else if r.end.is_some() || (matching && worker["stage"] == "settled") {
        if !settled(r.state) {
            r.state = State::Ended;
        }
    } else if !show["handedOnTo"].is_null() {
        r.state = State::Unknown;
    } else if outcome == State::Running
        || (show["projection"]["dispatchId"] == r.id
            && show["projection"]["outcome"] == "in_progress")
    {
        r.state = State::Running;
    }
    if r.state == State::Running && show["observation"]["agentWait"].is_object() {
        r.state = State::NeedsYou;
    }
    if !matching || !show["handedOnTo"].is_null() {
        r.session = None;
        r.provider = None;
        return;
    }
    let ids = ["effects", "residualResources"]
        .into_iter()
        .flat_map(|k| show["worker"][k].as_array().into_iter().flatten())
        .filter(|e| e["kind"] == "terminal")
        .filter_map(|e| text(e, "sessionId"))
        .collect::<BTreeSet<_>>();
    if ids.len() == 1 {
        r.session = ids.into_iter().next();
    }
}
pub(super) fn read(scope: &str, previous: &[Bot], cursor: &mut usize) -> Result<Vec<Bot>> {
    read_with_history(scope, previous, cursor, call)
}
pub(super) fn read_with_history(
    scope: &str,
    previous: &[Bot],
    cursor: &mut usize,
    query: impl Fn(&[&str]) -> Result<Value>,
) -> Result<Vec<Bot>> {
    let mut bots = read_with(scope, &query)?;
    let mut providers = BTreeMap::new();
    if let Ok(list) = query(&["agent", "list"])
        && let Ok(agents) = rows(&list, "agents")
    {
        for a in agents {
            if let Some(session) = text(a, "orcaSessionId")
                && let Some(source) = a["agent"]
                    .as_str()
                    .and_then(crate::monitor_clients::provider)
            {
                providers.insert(
                    session.trim_start_matches("orca_session_id:").to_owned(),
                    source.to_owned(),
                );
            }
        }
    }
    // Bound optional history lookups. Only a settled dispatch can be reused
    // when an item link reports a different dispatch's state.
    let mut budget = 6;
    // Resume after the last batch even if an unavailable dispatch could not
    // be verified. Otherwise six failed probes would starve the whole history.
    let skip = std::mem::take(cursor);
    let mut visited = 0;
    for b in &mut bots {
        let old = previous
            .iter()
            .find(|o| o.key == b.key)
            .into_iter()
            .flat_map(|o| o.tasks.iter())
            .flat_map(|t| &t.runs)
            .map(|r| (&r.id, r))
            .collect::<BTreeMap<_, _>>();
        let mut known = BTreeMap::<String, Run>::new();
        for t in &mut b.tasks {
            if let Some(chat) = t.chat.as_deref() {
                let sid = chat.trim_start_matches("chat:");
                if let Some(provider) = providers.get(sid) {
                    t.provider = Some(provider.clone());
                    t.session = Some(sid.to_owned());
                }
            }
            for r in &mut t.runs {
                if let Some(other) = known.get(&r.id) {
                    if r.state == State::Unknown || (settled(r.state) && settled(other.state)) {
                        r.clone_from(other);
                        continue;
                    }
                    r.task_id.clone_from(&other.task_id);
                    r.run_id.clone_from(&other.run_id);
                    r.session.clone_from(&other.session);
                    r.provider.clone_from(&other.provider);
                    continue;
                }
                if let Some(last) = old.get(&r.id) {
                    if r.state == State::Unknown && r.start == 0 && settled(last.state) {
                        r.clone_from(last);
                    } else if r.task_id.is_none() && settled(r.state) && settled(last.state) {
                        r.task_id.clone_from(&last.task_id);
                        r.run_id.clone_from(&last.run_id);
                        r.session.clone_from(&last.session);
                        r.provider.clone_from(&last.provider);
                        r.end = r.end.or(last.end);
                        if r.start == 0 {
                            r.start = last.start;
                        }
                    }
                }
                visited += 1;
                if visited > skip
                    && budget > 0
                    && (r.state == State::Unknown || settled(r.state) && r.task_id.is_none())
                    && !r.id.starts_with("remote:")
                {
                    budget -= 1;
                    if budget == 0 {
                        *cursor = visited;
                    }
                    if let Ok(show) = query(&[
                        "orchestration",
                        "worker-show",
                        "--dispatch",
                        &r.id,
                        "--full",
                    ]) {
                        enrich(r, &show);
                    }
                }
                if let Some(id) = &r.session
                    && let Some(provider) = providers.get(id)
                {
                    r.provider = Some(provider.clone());
                }
                known.insert(r.id.clone(), r.clone());
            }
            if t.kind == Kind::Worker
                && let [r] = t.runs.as_slice()
            {
                t.state = r.state;
                t.start = r.start;
                t.end = r.end;
                t.at = r.end.unwrap_or(r.start);
            }
        }
    }
    if *cursor == visited {
        *cursor = 0;
    }
    Ok(bots)
}
pub(super) fn read_with(scope: &str, query: impl Fn(&[&str]) -> Result<Value>) -> Result<Vec<Bot>> {
    let list = query(&["bot", "list"])?;
    ensure!(
        list["unreachable"].as_array().is_none_or(|a| a.is_empty()),
        "incomplete roster"
    );
    let mut result = vec![];
    let mut seen = BTreeSet::new();
    for info in rows(&list, "bots")? {
        let (bid, name) = (id(info, "id")?, id(info, "name")?);
        ensure!(
            seen.insert(bid.clone()) && !name.starts_with('-'),
            "ambiguous bot"
        );
        let mut bot = Bot::new(Platform::Orca, scope, &bid, &name);
        bot.paused = info["paused"] == true;
        let chats = query(&["bot", "chats", "--all", "--bot", &name])?;
        let chat_ids = rows(&chats, "chats")?
            .iter()
            .map(|v| id(v, "id"))
            .collect::<Result<BTreeSet<_>>>()?;
        bot.chats = chat_ids.len();
        let workers = query(&["bot", "work", "list", "--bot", &name])?;
        let mut work = BTreeMap::new();
        for w in rows(&workers, "items")? {
            let mut r = run(w, "dispatchId")?;
            if let Some(server) = text(w, "server") {
                r.id = format!("remote:{}:{}", crate::workspace::sha256_hex(&server), r.id);
            } else if r.state == State::Running {
                let show = query(&[
                    "orchestration",
                    "worker-show",
                    "--dispatch",
                    &r.id,
                    "--full",
                ])?;
                enrich(&mut r, &show);
            }
            work.insert(r.id.clone(), r);
        }
        let mut cursor = None::<String>;
        let mut cursors = BTreeSet::new();
        let mut linked = BTreeSet::new();
        let mut items = BTreeMap::<String, Task>::new();
        loop {
            let mut args = vec![
                "bot", "item", "list", "--bot", &name, "--all", "--limit", "100",
            ];
            if let Some(ref c) = cursor {
                args.extend(["--cursor", c]);
            }
            let page = query(&args)?;
            ensure!(page["botId"] == bid, "bot changed during read");
            for v in rows(&page, "items")? {
                let uid = id(v, "uid")?;
                ensure!(v["owner"]["botId"] == bid, "owner mismatch");
                let mut t = Task {
                    id: format!("item/{uid}"),
                    title: label(v["title"].as_str().unwrap_or_default()),
                    number: v["number"].as_u64(),
                    state: status(&v["status"]),
                    revision: v["version"].as_u64(),
                    start: time(v, "createdAt").unwrap_or_default(),
                    at: time(v, "lastActivityAt")
                        .or_else(|| time(v, "updatedAt"))
                        .unwrap_or_default(),
                    end: time(v, "closedAt"),
                    chat: text(&v["chat"], "id")
                        .filter(|id| chat_ids.contains(id) && v["chat"]["gone"] != true),
                    from_bot: text(&v["madeBy"], "botId").filter(|id| id != &bid),
                    ..Default::default()
                };
                let mut refs = BTreeSet::new();
                for l in rows(v, "links")?.iter().filter(|l| l["kind"] == "dispatch") {
                    let mut r = run(l, "ref")?;
                    if let Some(host) = text(l, "host").filter(|v| v != "local") {
                        r.id = format!("remote:{}:{}", crate::workspace::sha256_hex(&host), r.id);
                    }
                    if !refs.insert(r.id.clone()) {
                        continue;
                    }
                    // A link's ref is the original dispatch. When latest differs,
                    // Orca projects the successor's state AND times onto this ref.
                    // Keep the relationship, never copy the successor onto it.
                    let redirected = !l["latest"].is_null() && l["latest"] != l["ref"];
                    if let Some(w) = work.get(&r.id) {
                        linked.insert(r.id.clone());
                        let end = if !redirected && settled(w.state) {
                            r.end
                        } else {
                            None
                        };
                        r = w.clone();
                        r.end = r.end.or(end);
                    } else if redirected {
                        r = Run {
                            id: r.id,
                            ..Default::default()
                        };
                    }
                    t.runs.push(r);
                }
                if items.get(&t.id).is_none_or(|old| old.revision < t.revision) {
                    items.insert(t.id.clone(), t);
                }
            }
            cursor = text(&page, "nextCursor");
            if let Some(ref c) = cursor {
                ensure!(
                    cursors.insert(c.clone()) && cursors.len() < 10000,
                    "invalid pagination"
                );
            } else {
                ensure!(page["nextCursor"].is_null(), "invalid cursor");
                break;
            }
        }
        bot.tasks.extend(items.into_values());
        for (key, r) in work {
            if !linked.contains(&key) {
                bot.tasks.push(Task {
                    id: format!("dispatch/{key}"),
                    kind: Kind::Worker,
                    state: r.state,
                    start: r.start,
                    at: r.end.unwrap_or(r.start),
                    end: r.end,
                    runs: vec![r],
                    ..Default::default()
                });
            }
        }
        result.push(bot);
    }
    Ok(result)
}
/// Explicit user navigation only. Revalidate the bot and the opaque chat ID
/// against the live host before revealing a tab. No send, launch or approval.
pub fn open_chat(bot_id: &str, chat: &str) -> Result<()> {
    let list = call(&["bot", "list"])?;
    let info = rows(&list, "bots")?
        .iter()
        .find(|v| v["id"] == bot_id)
        .context("bot absent")?;
    let name = id(info, "name")?;
    ensure!(
        !chat.starts_with('-') && !name.starts_with('-'),
        "invalid selector"
    );
    let current = call(&["bot", "chats", "--all", "--bot", &name])?;
    ensure!(
        rows(&current, "chats")?.iter().any(|v| v["id"] == chat),
        "chat absent"
    );
    call(&["bot", "chats", "open", chat, "--bot", &name, "--focus"])?;
    Ok(())
}
