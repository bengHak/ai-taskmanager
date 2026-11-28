//! Local session discovery. Process presence identifies an application; only a
//! provider session ID, an open session file, or an Orca row identifies a session.
use crate::ProcessKey;
use crate::telemetry::{Cache, Child};
use crate::{
    AgentState,
    inventory::{Inventory, InventoryRow},
    store::Store,
};
use anyhow::{Context, Result, ensure};
use directories::BaseDirs;
use rusqlite::{Connection, OpenFlags};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};
use sysinfo::{Process, System};
use uuid::Uuid;

#[path = "discovery_abtop.rs"]
mod abtop;
const SOURCES: [&str; 5] = ["Codex", "Antigravity", "Hermes", "Claude Code", "OpenCode"];
type Rows = BTreeMap<String, InventoryRow>;

pub fn application(p: &Process) -> Option<&'static str> {
    let name = p
        .name()
        .to_str()?
        .trim_end_matches(".exe")
        .to_ascii_lowercase();
    match name.as_str() {
        "codex" => Some("Codex"),
        "claude" => Some("Claude Code"),
        "opencode" => Some("OpenCode"),
        "agy" | "antigravity" => Some("Antigravity"),
        "hermes" | "hermes-acp" => Some("Hermes"),
        n if n.starts_with("python")
            && p.cmd().iter().take(5).any(|a| {
                let arg = Path::new(a);
                matches!(
                    arg.file_name().and_then(OsStr::to_str),
                    Some("hermes" | "hermes-acp" | "hermes_cli.main")
                ) || (arg.file_name() == Some(OsStr::new("main.py"))
                    && arg.parent().and_then(Path::file_name) == Some(OsStr::new("hermes_cli")))
                    || (arg.file_name() == Some(OsStr::new("cli.py"))
                        && arg.parent().and_then(Path::file_name)
                            == Some(OsStr::new("hermes-agent")))
            }) =>
        {
            Some("Hermes")
        }
        n if n.starts_with("python")
            && p.exe()
                .is_some_and(|path| path.components().any(|v| v.as_os_str() == ".hermes"))
            && gateway_args(p) =>
        {
            Some("Hermes")
        }
        _ => None,
    }
}
fn gateway_args(p: &Process) -> bool {
    p.cmd()
        .windows(2)
        .any(|a| a[0] == "gateway" && a[1] == "run")
}
fn env_path(p: &Process, key: &str) -> Option<String> {
    p.environ()
        .iter()
        .filter_map(|v| v.to_str())
        .find_map(|s| s.strip_prefix(key))
        .map(str::to_owned)
}
fn uuid(text: &str) -> Option<String> {
    Uuid::parse_str(text).ok().map(|x| x.to_string())
}
fn base_home() -> Option<PathBuf> {
    BaseDirs::new().map(|b| b.home_dir().to_owned())
}

pub struct Candidate {
    source: &'static str,
    pid: u32,
    managed: Option<String>,
    home: Option<PathBuf>,
    start: u64,
    children: Vec<Child>,
    cwd: Option<String>,
    gateway: bool,
    session: Option<String>,
}
impl Candidate {
    pub fn new(p: &Process, source: &'static str) -> Self {
        let managed = env_path(p, "ORCA_AGENT_SESSION_ID=")
            .and_then(|s| uuid(s.trim_start_matches("orca_session_id:")));
        let home = match source {
            "Hermes" => env_path(p, "HERMES_HOME=")
                .map(PathBuf::from)
                .or_else(|| base_home().map(|h| h.join(".hermes"))),
            "Codex" => env_path(p, "CODEX_HOME=")
                .map(PathBuf::from)
                .or_else(|| base_home().map(|h| h.join(".codex"))),
            _ => env_path(p, "GEMINI_CLI_HOME=")
                .map(PathBuf::from)
                .or_else(|| base_home().map(|h| h.join(".gemini")))
                .map(|h| h.join("antigravity-cli")),
        };
        let session = if source == "Hermes" {
            env_path(p, "HERMES_SESSION_ID=").filter(|s| valid_id(s))
        } else {
            None
        };
        Self {
            source,
            pid: p.pid().as_u32(),
            start: p.start_time(),
            children: vec![],
            cwd: p.cwd().map(|s| s.display().to_string()),
            managed,
            home,
            gateway: source == "Hermes" && gateway_args(p),
            session,
        }
    }
}
fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 256
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OrcaRow {
    orca_session_id: Option<String>,
    agent: Option<String>,
    state: Option<AgentState>,
    workspace: Option<String>,
}
#[derive(Deserialize)]
struct Listing {
    agents: Vec<OrcaRow>,
    truncated: bool,
}
fn orca_executable() -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .unwrap_or_default();
    let name = format!("orca{}", std::env::consts::EXE_SUFFIX);
    std::env::var_os("ORCA_CLI_COMMAND")
        .map(PathBuf::from)
        .into_iter()
        .chain(paths.iter().map(|p| p.join(&name)))
        .chain([PathBuf::from(
            "/Applications/Orca.app/Contents/Resources/bin/orca",
        )])
        .find(|p| p.is_absolute() && p.is_file())
}
// A stuck provider must not freeze the UI or hold the SQLite writer lock.
fn output(cmd: &mut Command) -> Result<Vec<u8>> {
    output_status(cmd, false)
}
fn output_status(cmd: &mut Command, allow_empty: bool) -> Result<Vec<u8>> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let pipe = child.stdout.take().context("provider stdout")?;
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut buf = Vec::new();
        let read = pipe
            .take(16 * 1024 * 1024 + 1)
            .read_to_end(&mut buf)
            .map(|_| buf);
        let _ = tx.send(read);
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(
                status.success() || (allow_empty && status.code() == Some(1)),
                "provider exited with {status}"
            );
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("provider timed out");
        }
        thread::sleep(Duration::from_millis(25));
    }
    let bytes = rx.recv_timeout(Duration::from_secs(1))??;
    ensure!(
        bytes.len() <= 16 * 1024 * 1024,
        "provider response too large"
    );
    Ok(bytes)
}
fn orca_list(path: &Path) -> Result<Listing> {
    #[derive(Deserialize)]
    struct Reply {
        result: Listing,
    }
    let buf =
        output(Command::new(path).args(["agent", "list", "--environment", "local", "--json"]))?;
    Ok(serde_json::from_slice::<Reply>(&buf)?.result)
}
fn provider(name: &str) -> Option<&'static str> {
    SOURCES.into_iter().find(|s| s.eq_ignore_ascii_case(name))
}

#[cfg(target_os = "macos")]
fn open_sessions(candidates: &[Candidate]) -> Result<BTreeMap<u32, BTreeSet<String>>> {
    let eligible: BTreeMap<_, _> = candidates
        .iter()
        .filter(|p| p.source != "Hermes")
        .map(|p| (p.pid, p.source))
        .collect();
    if eligible.is_empty() {
        return Ok(BTreeMap::new());
    }
    let ids = eligible
        .keys()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let bytes = output(Command::new("/usr/sbin/lsof").args(["-nP", "-a", "-p", &ids, "-Fpn"]))?;
    let mut sets = BTreeMap::<u32, BTreeSet<String>>::new();
    let mut workspaces = BTreeMap::<u32, BTreeSet<String>>::new();
    let mut pid = 0;
    for line in bytes
        .split(|b| *b == b'\n')
        .filter_map(|b| std::str::from_utf8(b).ok())
    {
        if let Some(n) = line.strip_prefix('p') {
            pid = n.parse().unwrap_or(0);
            continue;
        }
        let Some(path) = line.strip_prefix('n').map(Path::new) else {
            continue;
        };
        let Some(stem) = path.file_stem().and_then(OsStr::to_str) else {
            continue;
        };
        let parent = path
            .parent()
            .and_then(Path::file_name)
            .and_then(OsStr::to_str);
        if eligible.get(&pid) == Some(&"Antigravity")
            && parent == Some("brain")
            && let Some(id) = uuid(stem)
            && path.parent().and_then(Path::parent).is_some_and(|home| {
                home.join("conversations")
                    .join(format!("{id}.db"))
                    .is_file()
            })
        {
            workspaces.entry(pid).or_default().insert(id);
        }
        let id = match (
            eligible.get(&pid).copied(),
            parent,
            path.extension().and_then(OsStr::to_str),
        ) {
            (Some("Codex"), Some("thread-writer-locks"), Some("lock")) => uuid(stem),
            (Some("Codex"), _, Some("jsonl"))
                if stem.starts_with("rollout-")
                    && path
                        .ancestors()
                        .any(|p| p.file_name() == Some(OsStr::new("sessions"))) =>
            {
                stem.get(stem.len().saturating_sub(36)..).and_then(uuid)
            }
            (Some("Antigravity"), Some("presence"), Some("lock"))
            | (Some("Antigravity"), Some("conversations"), Some("db")) => uuid(stem),
            _ => None,
        };
        if let Some(id) = id {
            sets.entry(pid).or_default().insert(id);
        }
    }
    for (pid, ids) in workspaces {
        if ids.len() == 1 {
            sets.entry(pid).or_insert(ids);
        }
    }
    Ok(sets)
}
#[cfg(not(target_os = "macos"))]
fn open_sessions(_: &[Candidate]) -> Result<BTreeMap<u32, BTreeSet<String>>> {
    Ok(BTreeMap::new())
}

fn row(id: String, state: Option<AgentState>, label: Option<String>) -> InventoryRow {
    InventoryRow {
        orca_id: None,
        details: None,
        id,
        state,
        active_runs: None,
        label,
    }
}
fn label(workspace: Option<&str>, id: &str) -> Option<String> {
    let workspace = workspace?.trim();
    let name = Path::new(workspace).file_name()?.to_str()?.trim();
    if name.is_empty() {
        return None;
    }
    Some(format!(
        "{} · {}",
        name.chars()
            .filter(|c| !c.is_control())
            .take(60)
            .collect::<String>(),
        id.chars().take(8).collect::<String>()
    ))
}

// Hermes maintains a current routing index distinct from its transcript archive.
// A gateway route is connected, but is not evidence of an active generation.
fn hermes_routes(home: &Path) -> Result<Rows> {
    let path = home.join("state.db");
    let mut rows = Rows::new();
    if path.is_file() {
        let db = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        db.busy_timeout(Duration::from_millis(300))?;
        let has_routes:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='gateway_routing')",[],|r|r.get(0))?;
        if has_routes {
            // Older Hermes indices have routing data without session lifecycle columns.
            let mut closed = db.prepare("SELECT ended_at IS NOT NULL OR coalesce(archived,0)!=0 OR coalesce(hidden,0)!=0 FROM sessions WHERE id=?").ok();
            let mut q=db.prepare("SELECT json_extract(entry_json,'$.session_id'),json_extract(entry_json,'$.platform') FROM gateway_routing WHERE json_valid(entry_json) AND coalesce(json_extract(entry_json,'$.expiry_finalized'),0)=0 AND coalesce(json_extract(entry_json,'$.suspended'),0)=0")?;
            for pair in q.query_map([], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, Option<String>>(1)?,
                ))
            })? {
                let (id, platform) = pair?;
                if let Some(id) = id.filter(|s| valid_id(s)) {
                    if closed
                        .as_mut()
                        .and_then(|q| q.query_row([&id], |r| r.get::<_, bool>(0)).ok())
                        == Some(true)
                    {
                        continue;
                    }
                    let title = label(platform.as_deref(), &id);
                    let mut captured = row(id.clone(), Some(AgentState::Unknown), title);
                    let lease:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM session_turn_leases WHERE conversation_id=? AND expires_at>?)",rusqlite::params![id,chrono::Utc::now().timestamp() as f64],|r|r.get(0)).unwrap_or(false);
                    if lease {
                        captured.state = Some(AgentState::Working);
                    }
                    captured.details = crate::telemetry::hermes(&db, &id).ok().flatten();
                    rows.insert(id, captured);
                }
            }
            return Ok(rows);
        }
    }
    #[derive(Deserialize)]
    struct Route {
        session_id: Option<String>,
        platform: Option<String>,
        #[serde(default)]
        suspended: bool,
        #[serde(default)]
        expiry_finalized: bool,
    }
    let path = home.join("sessions/sessions.json");
    if !path.is_file() {
        anyhow::bail!("Hermes routing index unavailable");
    }
    let routes: BTreeMap<String, serde_json::Value> =
        serde_json::from_reader(std::fs::File::open(path)?.take(16 * 1024 * 1024))?;
    for v in routes.into_values().filter(|v| v.is_object()) {
        let route: Route = serde_json::from_value(v)?;
        if route.suspended || route.expiry_finalized {
            continue;
        }
        if let Some(id) = route.session_id.filter(|id| valid_id(id)) {
            let title = label(route.platform.as_deref(), &id);
            rows.insert(id.clone(), row(id, None, title));
        }
    }
    Ok(rows)
}

#[derive(Default)]
struct ProviderRows {
    rows: Rows,
    present: bool,
    partial: bool,
    failed: bool,
    abtop: bool,
}
fn collect(
    candidates: &[Candidate],
    orca: Option<&Result<Listing>>,
    files: &Result<BTreeMap<u32, BTreeSet<String>>>,
    cache: &mut Cache,
    ports: Option<&BTreeMap<u32, BTreeSet<u16>>>,
) -> BTreeMap<&'static str, ProviderRows> {
    let mut out = BTreeMap::new();
    let mut managed = BTreeSet::new();
    let listed = orca.and_then(|r| r.as_ref().ok());
    let mut homes = BTreeSet::new();
    for p in candidates {
        let group = out.entry(p.source).or_insert_with(ProviderRows::default);
        group.present = true;
        let orca_id = p.managed.as_deref();
        if let Some(id) = orca_id {
            managed.insert((p.source, id));
        }
        let meta = listed.and_then(|l| {
            l.agents.iter().find(|r| {
                r.orca_session_id.as_deref() == orca_id
                    && orca_id.is_some()
                    && r.agent.as_deref().and_then(provider) == Some(p.source)
            })
        });
        let mut ids = files
            .as_ref()
            .ok()
            .and_then(|f| f.get(&p.pid))
            .cloned()
            .unwrap_or_default();
        if let Some(id) = &p.session {
            ids.insert(id.clone());
        }
        if ids.is_empty()
            && let Some(id) = orca_id
        {
            ids.insert(id.to_owned());
        }
        if files.is_err() && p.source != "Hermes" {
            group.partial = true;
        }
        let single = ids.len() == 1;
        for id in ids {
            let state = if single {
                meta.and_then(|r| r.state)
            } else {
                None
            };
            let mut details = match (p.source, &p.home) {
                ("Codex", Some(home)) => cache.codex(home, &id).ok(),
                ("Antigravity", Some(home)) => cache
                    .antigravity(&home.join("conversations").join(format!("{id}.db")))
                    .ok(),
                _ => None,
            }
            .unwrap_or_default();
            if p.source == "Antigravity"
                && let Some(home) = &p.home
                && let Ok(db) = crate::telemetry::read_db(&home.join("conversation_summaries.db"))
                && let Ok((status, killed)) = db.query_row(
                    "SELECT status,killed FROM conversation_summaries WHERE conversation_id=?",
                    [&id],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)),
                )
            {
                details.state = if killed {
                    Some(AgentState::Done)
                } else {
                    match status.as_str() {
                        "CASCADE_RUN_STATUS_IDLE" => Some(AgentState::Done),
                        "CASCADE_RUN_STATUS_RUNNING" => Some(AgentState::Working),
                        _ => None,
                    }
                };
            }
            if details.project.is_none() {
                details.project = p.cwd.clone();
            }
            if single && !p.gateway {
                details.process = Some(ProcessKey {
                    pid: p.pid,
                    start: p.start,
                });
                details.child_count = p.children.len();
                details.children = p.children.iter().take(80).cloned().collect();
                details.ports = ports.map(|all| {
                    std::iter::once(p.pid)
                        .chain(p.children.iter().map(|v| v.pid))
                        .filter_map(|pid| all.get(&pid))
                        .flatten()
                        .copied()
                        .collect::<BTreeSet<_>>()
                        .into_iter()
                        .collect()
                });
            }
            if details.branch.is_none()
                && let Some(project) = &details.project
            {
                let head = Path::new(project).join(".git/HEAD");
                if let Ok(file) = std::fs::File::open(head) {
                    let mut text = String::new();
                    if file.take(256).read_to_string(&mut text).is_ok() {
                        details.branch = text
                            .trim()
                            .strip_prefix("ref: refs/heads/")
                            .map(str::to_owned);
                    }
                }
            }
            let title = label(
                meta.and_then(|r| r.workspace.as_deref())
                    .or(details.project.as_deref()),
                &id,
            );
            let mut entry = row(
                id.clone(),
                Some(state.or(details.state).unwrap_or(AgentState::Unknown)),
                title,
            );
            entry.orca_id = if single { p.managed.clone() } else { None };
            entry.details = Some(details);
            group.rows.insert(id, entry);
        }
        if p.gateway
            && let Some(home) = &p.home
            && homes.insert(home)
        {
            match hermes_routes(home) {
                Ok(r) => group.rows.extend(r),
                Err(_) => {
                    group.failed = true;
                    group.partial = true;
                }
            }
        }
    }
    if let Some(list) = listed {
        for r in &list.agents {
            let Some(source) = r.agent.as_deref().and_then(provider) else {
                continue;
            };
            let Some(id) = r.orca_session_id.as_deref().and_then(uuid) else {
                continue;
            };
            if managed.contains(&(source, id.as_str()))
                || !matches!(
                    r.state,
                    Some(AgentState::Working | AgentState::Waiting | AgentState::Blocked)
                )
            {
                continue;
            }
            let group = out.entry(source).or_insert_with(ProviderRows::default);
            group.present = true;
            let title = label(r.workspace.as_deref(), &id);
            let mut entry = row(id.clone(), r.state, title);
            entry.orca_id = Some(id.clone());
            group.rows.insert(id, entry);
        }
    }
    if listed.is_some_and(|l| l.truncated) || orca.is_some_and(Result::is_err) {
        for source in SOURCES {
            out.entry(source).or_default().partial = true;
        }
    }
    out
}

pub struct Probe {
    candidates: Vec<Candidate>,
    orca_running: bool,
}
impl Probe {
    pub fn new(mut candidates: Vec<Candidate>, sys: &System, orca_running: bool) -> Self {
        let roots: BTreeMap<_, _> = candidates
            .iter()
            .enumerate()
            .map(|(i, p)| (p.pid, i))
            .collect();
        for proc in sys.processes().values() {
            if roots.contains_key(&proc.pid().as_u32()) {
                continue;
            }
            let mut parent = proc.parent();
            for _ in 0..32 {
                let Some(pid) = parent else { break };
                if let Some(&at) = roots.get(&pid.as_u32()) {
                    candidates[at].children.push(Child {
                        pid: proc.pid().as_u32(),
                        executable: proc.name().to_string_lossy().into_owned(),
                    });
                    break;
                }
                parent = sys.process(pid).and_then(Process::parent);
            }
        }
        for root in &mut candidates {
            root.children.sort_by_key(|p| p.pid);
        }
        Self {
            candidates,
            orca_running,
        }
    }
}
#[cfg(target_os = "macos")]
fn listeners(candidates: &[Candidate]) -> Option<BTreeMap<u32, BTreeSet<u16>>> {
    let ids = candidates
        .iter()
        .flat_map(|p| std::iter::once(p.pid).chain(p.children.iter().map(|v| v.pid)))
        .collect::<BTreeSet<_>>();
    if ids.is_empty() {
        return Some(BTreeMap::new());
    }
    let list = ids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
    let mut cmd = Command::new("/usr/sbin/lsof");
    cmd.args(["-nP", "-a", "-p", &list, "-iTCP", "-sTCP:LISTEN", "-Fpn"]);
    let bytes = output_status(&mut cmd, true).ok()?;
    let mut result = BTreeMap::<u32, BTreeSet<u16>>::new();
    let mut pid = 0;
    for line in bytes
        .split(|b| *b == b'\n')
        .filter_map(|v| std::str::from_utf8(v).ok())
    {
        if let Some(p) = line.strip_prefix('p') {
            pid = p.parse().unwrap_or(0);
        } else if let Some(n) = line
            .strip_prefix('n')
            .and_then(|s| s.rsplit_once(':'))
            .and_then(|(_, n)| n.parse().ok())
            && ids.contains(&pid)
        {
            result.entry(pid).or_default().insert(n);
        }
    }
    Some(result)
}
#[cfg(not(target_os = "macos"))]
fn listeners(_: &[Candidate]) -> Option<BTreeMap<u32, BTreeSet<u16>>> {
    None
}

pub fn start(db: Arc<Mutex<Store>>) -> Option<mpsc::SyncSender<Probe>> {
    if std::env::var_os("AITM_AUTO_DISCOVERY").as_deref() == Some(OsStr::new("0")) {
        return None;
    }
    let (tx, rx) = mpsc::sync_channel::<Probe>(1);
    thread::spawn(move || {
        let epoch = chrono::Utc::now().timestamp_millis();
        let mut known = BTreeSet::new();
        let mut cache = Cache::default();
        for Probe {
            candidates,
            orca_running,
        } in rx
        {
            let orca = (orca_running || candidates.iter().any(|p| p.managed.is_some()))
                .then(orca_executable)
                .flatten()
                .map(|p| orca_list(&p));
            let files = open_sessions(&candidates);
            let ports = listeners(&candidates);
            let mut found = collect(
                &candidates,
                orca.as_ref(),
                &files,
                &mut cache,
                ports.as_ref(),
            );
            if let Err(e) = abtop::supplement(&candidates, &mut found) {
                for name in ["Claude Code", "OpenCode"] {
                    if let Some(g) = found.get_mut(name) {
                        g.partial = true;
                        g.failed = true;
                    }
                }
                eprintln!("abtop observer: {e}");
            }
            cache.retain_live(
                &found
                    .values()
                    .flat_map(|g| g.rows.keys().cloned())
                    .collect(),
            );
            for source in SOURCES {
                let group = found.remove(source).unwrap_or_default();
                if !group.present && !known.contains(source) {
                    continue;
                }
                known.insert(source);
                let online = group.present && !(group.failed && group.rows.is_empty());
                let evidence = if group.abtop {
                    "로컬 세션 자동 감지 · abtop"
                } else {
                    match source {
                        "Hermes" => "로컬 세션 자동 감지 · Gateway / Orca",
                        "Codex" => "로컬 세션 자동 감지 · Codex / Orca",
                        "Antigravity" => "로컬 세션 자동 감지 · Antigravity / Orca",
                        _ => "로컬 세션 자동 감지",
                    }
                };
                let report = Inventory {
                    source: source.into(),
                    observer: "local-discovery".into(),
                    service: format!("{source} · 자동 감지"),
                    evidence: evidence.into(),
                    epoch,
                    complete: !group.partial,
                    rows: online.then(|| group.rows.into_values().collect()),
                };
                if let Err(e) = db.lock().unwrap().inventory(&report) {
                    eprintln!("{source} discovery: {e}");
                }
            }
        }
    });
    Some(tx)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn history_and_idle_processes_do_not_create_running_sessions() {
        let id = "d2cb4ef1-bb45-4cdd-ac11-e989759fc067";
        let candidate = Candidate {
            source: "Codex",
            pid: 43,
            start: 17,
            managed: None,
            home: None,
            gateway: false,
            session: None,
            cwd: None,
            children: vec![],
        };
        let listing = Ok(Listing {
            truncated: false,
            agents: vec![OrcaRow {
                orca_session_id: Some(id.into()),
                agent: Some("codex".into()),
                workspace: None,
                state: Some(AgentState::Done),
            }],
        });
        let groups = collect(
            &[candidate],
            Some(&listing),
            &Ok(BTreeMap::new()),
            &mut Cache::default(),
            None,
        );
        assert!(groups["Codex"].rows.is_empty());
    }
    #[test]
    fn routed_hermes_session_requires_a_fresh_lease_for_working() {
        let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
        std::fs::create_dir(&dir).unwrap();
        let db = Connection::open(dir.join("state.db")).unwrap();
        db.execute_batch(
            r#"CREATE TABLE gateway_routing(entry_json TEXT);
            CREATE TABLE session_turn_leases(conversation_id TEXT,expires_at REAL);
            CREATE TABLE sessions(id TEXT, ended_at INTEGER, archived INTEGER, hidden INTEGER);
            INSERT INTO gateway_routing VALUES('{"session_id":"s1","platform":"telegram"}'),
                ('{"session_id":"old","expiry_finalized":true}'),('{"session_id":"ended"}');
            INSERT INTO sessions VALUES('ended',1,0,0);
            INSERT INTO session_turn_leases VALUES('s1',0);"#,
        )
        .unwrap();
        let rows = hermes_routes(&dir).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows["s1"].state, Some(AgentState::Unknown));
        db.execute(
            "UPDATE session_turn_leases SET expires_at=unixepoch()+60",
            [],
        )
        .unwrap();
        assert_eq!(
            hermes_routes(&dir).unwrap()["s1"].state,
            Some(AgentState::Working)
        );
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
