//! Local session discovery. Process presence identifies an application; only a
//! provider session ID, an open session file, or an Orca row identifies a session.
use crate::ProcessKey;
use crate::monitor_clients::provider;
use crate::telemetry::{Cache, Child};
use crate::{
    AgentState,
    inventory::{Inventory, InventoryRow},
    store::Store,
};
use anyhow::{Context, Result, ensure};
use directories::BaseDirs;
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
#[path = "discovery_files.rs"]
mod files;
const SOURCES: [&str; 5] = ["Codex", "Antigravity", "Hermes", "Claude Code", "OpenCode"];
type Rows = BTreeMap<String, InventoryRow>;
type OrcaSessions = BTreeSet<(&'static str, String)>;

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
        _ => files::client(p, &name),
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

pub(crate) fn hermes_model_probe(project: &str) -> bool {
    let path = Path::new(project);
    if !path.is_absolute() {
        return false;
    }
    let parts: Vec<_> = path.components().map(|part| part.as_os_str()).collect();
    parts.windows(4).any(|p| {
        p[0].eq_ignore_ascii_case("orca")
            && p[1] == "acp-listing-sessions"
            && p[2].eq_ignore_ascii_case("hermes")
            && p[3]
                .to_str()
                .is_some_and(|name| name.starts_with("run-") && name.len() > 4)
    })
}

pub struct Candidate {
    source: &'static str,
    pid: u32,
    managed: Option<String>,
    home: Option<PathBuf>,
    session_roots: Vec<PathBuf>,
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
        let account_home = env_path(p, "HOME=")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(base_home);
        let home = match source {
            "Hermes" => env_path(p, "HERMES_HOME=")
                .map(PathBuf::from)
                .or_else(|| base_home().map(|h| h.join(".hermes"))),
            "Codex" => env_path(p, "CODEX_HOME=")
                .map(PathBuf::from)
                .or_else(|| base_home().map(|h| h.join(".codex"))),
            "Antigravity" => env_path(p, "GEMINI_CLI_HOME=")
                .map(PathBuf::from)
                .or_else(|| base_home().map(|h| h.join(".gemini")))
                .map(|h| h.join("antigravity-cli")),
            "Antigravity IDE Extension" => account_home
                .as_ref()
                .map(|home| home.join(".gemini/antigravity")),
            "Claude Code" => env_path(p, "CLAUDE_CONFIG_DIR=")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .or_else(|| account_home.as_ref().map(|home| home.join(".claude"))),
            "OpenCode" => env_path(p, "XDG_DATA_HOME=")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .or_else(|| account_home.as_ref().map(|home| home.join(".local/share")))
                .map(|path| path.join("opencode")),
            _ => None,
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
            session_roots: files::roots(p, source, account_home.as_deref()),
            gateway: source == "Hermes" && gateway_args(p),
            session,
        }
    }
}
pub(crate) fn valid_id(s: &str) -> bool {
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
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn file_identity(candidate: &Candidate, path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_str()?;
    let parent = path.parent()?.file_name()?.to_str()?;
    match (candidate.source, parent, path.extension()?.to_str()?) {
        ("Codex", "thread-writer-locks", "lock") => uuid(stem),
        ("Codex", _, "jsonl")
            if stem.starts_with("rollout-")
                && path
                    .ancestors()
                    .any(|p| p.file_name() == Some(OsStr::new("sessions"))) =>
        {
            stem.get(stem.len().saturating_sub(36)..).and_then(uuid)
        }
        ("Antigravity", "presence", "lock") | ("Antigravity", "conversations", "db") => uuid(stem),
        _ => files::session(candidate, path),
    }
}

#[cfg(target_os = "macos")]
fn open_sessions(candidates: &[Candidate]) -> Result<BTreeMap<u32, BTreeSet<String>>> {
    let eligible: BTreeMap<_, _> = candidates
        .iter()
        .filter(|p| p.source != "Hermes")
        .map(|p| (p.pid, p))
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
        let Some(candidate) = eligible.get(&pid) else {
            continue;
        };
        if candidate.source == "Antigravity"
            && path.parent().and_then(Path::file_name) == Some(OsStr::new("brain"))
            && let Some(id) = path.file_name().and_then(OsStr::to_str).and_then(uuid)
            && path.parent().and_then(Path::parent).is_some_and(|home| {
                home.join("conversations")
                    .join(format!("{id}.db"))
                    .is_file()
            })
        {
            workspaces.entry(pid).or_default().insert(id);
        }
        if let Some(id) = file_identity(candidate, path) {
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
#[cfg(target_os = "linux")]
fn open_sessions(candidates: &[Candidate]) -> Result<BTreeMap<u32, BTreeSet<String>>> {
    let mut sessions = BTreeMap::new();
    for candidate in candidates.iter().filter(|p| p.source != "Hermes") {
        let descriptors = match std::fs::read_dir(format!("/proc/{}/fd", candidate.pid)) {
            Ok(descriptors) => descriptors,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        let ids: BTreeSet<_> = descriptors
            .flatten()
            .filter_map(|entry| std::fs::read_link(entry.path()).ok())
            .filter_map(|path| file_identity(candidate, &path))
            .collect();
        if !ids.is_empty() {
            sessions.insert(candidate.pid, ids);
        }
    }
    Ok(sessions)
}
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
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
fn hermes_routes_with_cache(home: &Path, cache: &mut Cache) -> Result<Rows> {
    let entries = cache.hermes_routes_cached(home)?;
    let now = chrono::Utc::now().timestamp() as f64;
    let mut rows = Rows::new();
    for entry in entries {
        let title = label(entry.platform.as_deref(), &entry.id);
        let state = if entry.from_db {
            if entry.lease_expires_at.is_some_and(|exp| exp > now) {
                Some(AgentState::Working)
            } else {
                Some(AgentState::Unknown)
            }
        } else {
            None
        };
        let mut captured = row(entry.id.clone(), state, title);
        captured.details = entry.details;
        rows.insert(entry.id, captured);
    }
    Ok(rows)
}

#[cfg(test)]
fn hermes_routes(home: &Path) -> Result<Rows> {
    hermes_routes_with_cache(home, &mut Cache::default())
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
    orca_seen: &mut OrcaSessions,
) -> BTreeMap<&'static str, ProviderRows> {
    let mut out = BTreeMap::new();
    let mut managed = BTreeSet::new();
    let mut orca_sources = BTreeSet::new();
    let listed = orca.and_then(|r| r.as_ref().ok());
    let orca_index: BTreeMap<(&'static str, String), &OrcaRow> = listed
        .into_iter()
        .flat_map(|l| &l.agents)
        .filter_map(|r| {
            let src = r.agent.as_deref().and_then(provider)?;
            let id = r.orca_session_id.as_deref().and_then(uuid)?;
            Some(((src, id), r))
        })
        .collect();
    let mut homes = BTreeSet::new();
    for p in candidates {
        if p.source == "Hermes" && p.cwd.as_deref().is_some_and(hermes_model_probe) {
            continue;
        }
        let group = out.entry(p.source).or_insert_with(ProviderRows::default);
        group.present |= SOURCES.contains(&p.source);
        let meta = p
            .managed
            .as_ref()
            .and_then(|id| orca_index.get(&(p.source, id.clone())).copied());
        // Tools started inside an Orca terminal inherit its environment. Use the ID
        // for a new client only when Orca confirms that the session belongs to it.
        let orca_id = p
            .managed
            .as_deref()
            .filter(|_| meta.is_some() || SOURCES.contains(&p.source));
        if meta.is_some() {
            orca_sources.insert(p.source);
        }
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
        group.present |= !ids.is_empty();
        if files.is_err() && p.source != "Hermes" {
            group.partial = true;
        }
        let single = ids.len() == 1;
        if let Some(id) = orca_id.filter(|_| single) {
            managed.insert((p.source, id));
        }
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
            if p.source == "Codex" {
                details.codex_home.clone_from(&p.home);
            }
            if p.source == "OpenCode"
                && let Some(home) = p.home.as_deref()
            {
                let (parent, prompt) = cache.opencode(home, &id);
                details.parent_session_id = parent;
                if details.last_prompt.is_none() {
                    details.last_prompt = prompt;
                }
            }
            if p.source == "Antigravity IDE Extension"
                && details.last_prompt.is_none()
                && let Some(home) = &p.home
            {
                details.last_prompt =
                    cache.antigravity_prompt(&home.join("conversations").join(format!("{id}.db")));
            }
            if p.source == "Hermes"
                && details.last_prompt.is_none()
                && let Some(home) = &p.home
            {
                details.last_prompt = cache.hermes_prompt(home, &id);
            }
            if p.source == "Antigravity"
                && let Some(home) = &p.home
                && let Some(summary_state) = cache.antigravity_summary(home, &id)
            {
                details.state = Some(summary_state);
            }
            if details.project.is_none() {
                details.project = p.cwd.clone();
            }
            if p.source == "Claude Code"
                && details.last_prompt.is_none()
                && let Some(home) = &p.home
            {
                details.last_prompt =
                    cache.claude_code_prompt(home, details.project.as_deref(), &id);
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
                details.branch = cache.git_branch(project);
            }
            let title = label(
                meta.and_then(|r| r.workspace.as_deref())
                    .or(details.project.as_deref()),
                &id,
            );
            let state = state.or(details.state).or_else(|| {
                (SOURCES.contains(&p.source) && !(p.managed.is_some() && orca_partial(orca)))
                    .then_some(AgentState::Unknown)
            });
            let mut entry = row(id.clone(), state, title);
            entry.orca_id = orca_id.filter(|_| single).map(str::to_owned);
            entry.details = Some(details);
            group.rows.insert(id, entry);
        }
        if p.gateway
            && let Some(home) = &p.home
            && homes.insert(home)
        {
            match hermes_routes_with_cache(home, cache) {
                Ok(r) => group.rows.extend(r),
                Err(_) => {
                    group.failed = true;
                    group.partial = true;
                }
            }
        }
    }
    if let Some(list) = listed {
        let mut seen = OrcaSessions::new();
        for r in &list.agents {
            let Some(source) = r.agent.as_deref().and_then(provider) else {
                continue;
            };
            if source == "Hermes" && r.workspace.as_deref().is_some_and(hermes_model_probe) {
                continue;
            }
            let Some(id) = r.orca_session_id.as_deref().and_then(uuid) else {
                continue;
            };
            let key = (source, id.clone());
            if !matches!(
                r.state,
                Some(AgentState::Working | AgentState::Waiting | AgentState::Blocked)
            ) && !(r.state == Some(AgentState::Done) && orca_seen.contains(&key))
            {
                continue;
            }
            seen.insert(key);
            if managed.contains(&(source, id.as_str())) {
                continue;
            }
            let group = out.entry(source).or_insert_with(ProviderRows::default);
            group.present = true;
            let title = label(r.workspace.as_deref(), &id);
            let mut entry = row(id.clone(), r.state, title);
            entry.orca_id = Some(id.clone());
            group.rows.insert(id, entry);
        }
        if list.truncated {
            orca_seen.extend(seen);
        } else {
            *orca_seen = seen;
        }
    }
    for (source, sessions) in files::recent_sessions(candidates, &orca_sources) {
        let group = out.entry(source).or_default();
        group.present = true;
        for (id, at) in sessions {
            let entry = group
                .rows
                .entry(id.clone())
                .or_insert_with(|| row(id.clone(), None, label(None, &id)));
            let details = entry.details.get_or_insert_with(Default::default);
            details.activity_at = Some(details.activity_at.map_or(at, |prior| prior.max(at)));
        }
    }
    if orca_partial(orca) {
        for group in out.values_mut() {
            group.partial = true;
        }
    }
    out
}

fn orca_partial(orca: Option<&Result<Listing>>) -> bool {
    orca.is_some_and(|result| result.as_ref().map_or(true, |listing| listing.truncated))
}

pub struct Probe {
    candidates: Vec<Candidate>,
    orca_running: bool,
    force_recovery: bool,
    waiters: Vec<mpsc::SyncSender<()>>,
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
            force_recovery: false,
            waiters: Vec::new(),
        }
    }

    pub fn with_rescan(mut self, waiters: Vec<mpsc::SyncSender<()>>) -> Self {
        self.force_recovery = true;
        self.waiters = waiters;
        self
    }

    pub fn into_waiters(self) -> Vec<mpsc::SyncSender<()>> {
        self.waiters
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

fn recover_codex(db: &Mutex<Store>, cache: &mut Cache, homes: &[PathBuf]) -> Result<()> {
    let pending = db.lock().unwrap().codex_recovery_candidates()?;
    cache.retain_live(&pending.iter().map(|s| s.id.clone()).collect());
    for s in pending {
        let recorded_home = s.local.as_ref().and_then(|d| d.codex_home.as_ref());
        let sources = recorded_home.map_or(homes, std::slice::from_ref);
        // Inspect only sessions formerly tracked by this collector, outside the writer lock.
        let details = sources
            .iter()
            .find_map(|home| cache.codex(home, &s.id).ok());
        if let Some(end) = details.and_then(|d| d.codex_turn_end) {
            db.lock().unwrap().recover_codex_turn(&s.id, end)?;
        }
    }
    Ok(())
}

fn default_codex_homes() -> Vec<PathBuf> {
    let mut codex_homes: Vec<_> = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .into_iter()
        .collect();
    if let Some(home) = base_home().map(|home| home.join(".codex"))
        && !codex_homes.contains(&home)
    {
        codex_homes.push(home);
    }
    codex_homes
}

pub fn recover_codex_now(db: &Mutex<Store>) -> Result<()> {
    let homes = default_codex_homes();
    let mut cache = Cache::default();
    recover_codex(db, &mut cache, &homes)
}

#[derive(Default)]
struct HydrationState {
    checked: BTreeMap<(String, String), i64>,
    last_revision: Option<i64>,
    last_paused: BTreeSet<String>,
}

fn hydrate_stored_prompts(
    db: &Mutex<Store>,
    prompts: &Mutex<crate::prompt::PromptStore>,
    cache: &mut Cache,
    codex_homes: &[PathBuf],
    state: &mut HydrationState,
    forced: bool,
) {
    let (sessions, paused, current_revision) = {
        let store = db.lock().unwrap();
        let Ok(current_revision) = store.max_revision() else {
            return;
        };
        let paused: BTreeSet<String> = store.paused().unwrap_or_default().into_iter().collect();
        let resumed_sources: Vec<String> = state.last_paused.difference(&paused).cloned().collect();
        if !forced && resumed_sources.is_empty() && state.last_revision == Some(current_revision) {
            state.last_paused = paused;
            return;
        }
        let sessions = if forced || state.last_revision.is_none() || !resumed_sources.is_empty() {
            let Ok(all) = store.sessions() else {
                return;
            };
            all
        } else {
            let after = state.last_revision.unwrap_or(0);
            let Ok(changed) = store.changed_sessions_since(after) else {
                return;
            };
            changed
        };
        (sessions, paused, current_revision)
    };
    if forced {
        cache.clear();
        state.checked.clear();
    } else {
        for source in state.last_paused.difference(&paused) {
            state.checked.retain(|(src, _), _| src != source);
        }
    }
    state.last_revision = Some(current_revision);
    state.last_paused = paused.clone();
    let agy_home = std::env::var_os("GEMINI_CLI_HOME")
        .map(PathBuf::from)
        .or_else(|| base_home().map(|h| h.join(".gemini")))
        .map(|h| h.join("antigravity-cli"));
    let agy_ext_home = base_home().map(|h| h.join(".gemini/antigravity"));
    let hermes_home = std::env::var_os("HERMES_HOME")
        .map(PathBuf::from)
        .or_else(|| base_home().map(|h| h.join(".hermes")));
    let opencode_home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| base_home().map(|home| home.join(".local/share")))
        .map(|path| path.join("opencode"));
    let claude_home = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| base_home().map(|home| home.join(".claude")));

    let now_ms = chrono::Utc::now().timestamp_millis();
    for s in sessions {
        if paused.contains(&s.source) {
            continue;
        }
        let key = (s.source.clone(), s.id.clone());
        let stamp = s.progress.max(s.last);
        if state.checked.get(&key).is_some_and(|prev| *prev >= stamp) {
            continue;
        }
        if prompts.lock().unwrap().get(&s.source, &s.id).is_some() {
            state.checked.insert(key, stamp);
            continue;
        }
        let found = match s.source.as_str() {
            "Antigravity" if uuid(&s.id).is_some() => agy_home.as_deref().and_then(|home| {
                cache.antigravity_prompt(&home.join("conversations").join(format!("{}.db", s.id)))
            }),
            "Antigravity IDE Extension" if uuid(&s.id).is_some() => {
                agy_ext_home.as_deref().and_then(|home| {
                    cache.antigravity_prompt(
                        &home.join("conversations").join(format!("{}.db", s.id)),
                    )
                })
            }
            "Codex" => {
                let recorded = s.local.as_ref().and_then(|d| d.codex_home.as_ref());
                let homes = recorded.map_or(codex_homes, std::slice::from_ref);
                homes
                    .iter()
                    .find_map(|home| cache.codex_prompt(home, &s.id))
            }
            "Hermes" => hermes_home
                .as_deref()
                .and_then(|home| cache.hermes_prompt(home, &s.id)),
            "OpenCode" => opencode_home
                .as_deref()
                .and_then(|home| cache.opencode(home, &s.id).1),
            "Claude Code" => claude_home.as_deref().and_then(|home| {
                cache.claude_code_prompt(
                    home,
                    s.local.as_ref().and_then(|d| d.project.as_deref()),
                    &s.id,
                )
            }),
            _ => None,
        };
        state.checked.insert(key, stamp);
        if let Some(preview) = found {
            let paused = db.lock().unwrap().is_paused(&s.source);
            if !paused {
                prompts
                    .lock()
                    .unwrap()
                    .set_preview(s.source, s.id, None, preview, now_ms);
            }
        }
    }
}

pub fn start(
    db: Arc<Mutex<Store>>,
    prompts: Arc<Mutex<crate::prompt::PromptStore>>,
) -> Option<mpsc::SyncSender<Probe>> {
    if std::env::var_os("AITM_AUTO_DISCOVERY").as_deref() == Some(OsStr::new("0")) {
        return None;
    }
    let (tx, rx) = mpsc::sync_channel::<Probe>(1);
    let (recover_tx, recover_rx) =
        mpsc::sync_channel::<(Vec<PathBuf>, bool, Option<mpsc::SyncSender<()>>)>(1);
    let recovery_db = db.clone();
    let hydration_prompts = prompts.clone();
    thread::spawn(move || {
        let mut cache = Cache::default();
        let mut hydration = HydrationState::default();
        for (homes, forced, done) in recover_rx {
            if forced {
                cache.clear();
            }
            if let Err(e) = recover_codex(&recovery_db, &mut cache, &homes) {
                eprintln!("Codex recovery: {e}");
            }
            hydrate_stored_prompts(
                &recovery_db,
                &hydration_prompts,
                &mut cache,
                &homes,
                &mut hydration,
                forced,
            );
            if let Some(done) = done {
                let _ = done.try_send(());
            }
        }
    });
    thread::spawn(move || {
        let epoch = chrono::Utc::now().timestamp_millis();
        let mut known = BTreeSet::new();
        let mut orca_seen = OrcaSessions::new();
        let mut cache = Cache::default();
        let mut next_recovery = Instant::now();
        let codex_homes = default_codex_homes();
        let _ = recover_tx.try_send((codex_homes.clone(), false, None));
        for Probe {
            candidates,
            orca_running,
            force_recovery,
            waiters,
        } in rx
        {
            if force_recovery {
                cache.clear();
            }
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
                &mut orca_seen,
            );
            if let Err(e) = abtop::supplement(&candidates, &mut found, &mut cache) {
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
            for source in &known {
                found.entry(*source).or_default();
            }
            let now_ms = chrono::Utc::now().timestamp_millis();
            for (source, group) in found {
                if !group.present
                    && (!known.contains(source) || group.partial || orca_partial(orca.as_ref()))
                {
                    continue;
                }
                known.insert(source);
                let online = group.present && !(group.failed && group.rows.is_empty());
                let evidence = if group.abtop {
                    "로컬 세션 자동 감지 · 보조 수집기"
                } else {
                    match source {
                        "Hermes" => "로컬 세션 자동 감지 · Gateway / Orca",
                        "Codex" => "로컬 세션 자동 감지 · Codex / Orca",
                        "Antigravity" => "로컬 세션 자동 감지 · Antigravity / Orca",
                        _ => "로컬 세션 자동 감지",
                    }
                };
                let row_prompts: Vec<_> = if online {
                    group
                        .rows
                        .values()
                        .map(|row| {
                            (
                                row.id.clone(),
                                row.orca_id.clone(),
                                row.details.as_ref().and_then(|d| d.last_prompt.clone()),
                            )
                        })
                        .collect()
                } else {
                    Vec::new()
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
                let recorded = {
                    let mut store = db.lock().unwrap();
                    match store.inventory(&report) {
                        Ok(()) if !store.is_paused(source) => row_prompts
                            .into_iter()
                            .map(|(id, orca_id, preview)| {
                                let resolved = match orca_id.as_deref() {
                                    Some(host) if host == id => store
                                        .resolve_alias(source, host)
                                        .unwrap_or_else(|| id.clone()),
                                    _ => id.clone(),
                                };
                                (id, orca_id, resolved, preview)
                            })
                            .collect(),
                        Ok(()) => Vec::new(),
                        Err(e) => {
                            eprintln!("{source} discovery: {e}");
                            Vec::new()
                        }
                    }
                };
                if !recorded.is_empty() {
                    let mut prompt_store = prompts.lock().unwrap();
                    for (id, orca_id, resolved, preview) in recorded {
                        if let Some(host) = orca_id.as_deref()
                            && host != id
                        {
                            prompt_store.migrate(source, host, &id);
                        }
                        if let Some(preview) = preview {
                            prompt_store.set_preview(source, resolved, None, preview, now_ms);
                        }
                    }
                }
            }
            if force_recovery || Instant::now() >= next_recovery {
                let mut homes = codex_homes.clone();
                for home in candidates
                    .iter()
                    .filter(|p| p.source == "Codex")
                    .filter_map(|p| p.home.as_ref())
                {
                    if !homes.contains(home) {
                        homes.push(home.clone());
                    }
                }
                if force_recovery {
                    let (done_tx, done_rx) = mpsc::sync_channel(1);
                    match recover_tx.try_send((homes, true, Some(done_tx))) {
                        Ok(()) => {
                            let _ = done_rx.recv_timeout(Duration::from_secs(2));
                        }
                        Err(mpsc::TrySendError::Full((homes, _, _))) => {
                            let mut direct_cache = Cache::default();
                            if let Err(e) = recover_codex(&db, &mut direct_cache, &homes) {
                                eprintln!("Codex recovery: {e}");
                            }
                        }
                        Err(mpsc::TrySendError::Disconnected(_)) => {}
                    }
                } else {
                    // A slow provider log should not delay live discovery or its lease renewals.
                    let _ = recover_tx.try_send((homes, false, None));
                }
                next_recovery = Instant::now() + Duration::from_secs(30);
            }
            for waiter in waiters {
                let _ = waiter.try_send(());
            }
        }
    });
    Some(tx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Change, Event, Phase};
    use chrono::{Duration, Utc};
    use rusqlite::Connection;

    #[test]
    fn codex_recovery_uses_a_newer_terminal_record_without_reconnecting() {
        let dir = std::env::temp_dir().join(Uuid::new_v4().to_string());
        std::fs::create_dir_all(dir.join("sessions")).unwrap();
        let rollout = dir.join("sessions/rollout.jsonl");
        let native = Connection::open(dir.join("state_5.sqlite")).unwrap();
        native.execute_batch("CREATE TABLE threads (id TEXT PRIMARY KEY, rollout_path TEXT, cwd TEXT, model TEXT, git_branch TEXT, tokens_used INTEGER)").unwrap();
        let id = "01a2228c-e6df-7c11-a505-d43547f5dae5";
        native
            .execute(
                "INSERT INTO threads VALUES (?1,?2,'/project',NULL,NULL,NULL)",
                rusqlite::params![id, rollout.to_str().unwrap()],
            )
            .unwrap();
        let now = Utc::now();
        let started = now - Duration::seconds(30);
        let finished = now - Duration::seconds(10);
        let event = |seq, at, state| Event {
            schema_version: 1,
            event_id: format!("codex-{seq}"),
            source_id: "Codex".into(),
            session_id: id.into(),
            observer_id: "local-discovery".into(),
            epoch: 1,
            seq,
            observed_at: at,
            request_id: String::new(),
            run_id: String::new(),
            call_id: String::new(),
            evidence: "fixture".into(),
            change: Change::AgentState { state },
        };
        let line = |at, kind| {
            serde_json::json!({"timestamp":at,"type":"event_msg","payload":{"type":kind}})
                .to_string()
                + "\n"
        };
        let db = Mutex::new(Store::open(Path::new(":memory:")).unwrap());
        {
            let mut db = db.lock().unwrap();
            db.ingest(&event(1, started, AgentState::Working)).unwrap();
            let active = db.session("Codex", id).unwrap();
            db.disconnect(&active, "local-discovery", "수집기 재시작")
                .unwrap();
        }
        let homes = [dir.clone()];
        let mut cache = Cache::default();
        std::fs::write(
            &rollout,
            line(started - Duration::seconds(10), "task_complete") + &line(started, "task_started"),
        )
        .unwrap();
        recover_codex(&db, &mut cache, &homes).unwrap();
        assert!(
            db.lock()
                .unwrap()
                .session("Codex", id)
                .unwrap()
                .observation_lost()
        );
        use std::io::Write;
        std::fs::OpenOptions::new()
            .append(true)
            .open(&rollout)
            .unwrap()
            .write_all(line(finished, "task_complete").as_bytes())
            .unwrap();
        recover_codex(&db, &mut cache, &homes).unwrap();
        recover_codex(&db, &mut cache, &homes).unwrap();
        let session = db.lock().unwrap().session("Codex", id).unwrap();
        assert_eq!(session.phase(), Phase::Completed);
        assert_eq!(session.last, started.timestamp_millis());
        assert!(!session.connected() && !session.observation_lost() && !session.unread());
        assert_eq!(
            session
                .activity_marks()
                .map(|(_, m)| m.phase)
                .collect::<Vec<_>>(),
            [Phase::Active, Phase::Gap, Phase::Completed]
        );
        assert_eq!(
            session.marks.last().unwrap().at,
            finished.timestamp_millis()
        );
        db.lock()
            .unwrap()
            .ingest(&event(2, now, AgentState::Working))
            .unwrap();
        let restarted = db.lock().unwrap().session("Codex", id).unwrap();
        assert!(restarted.connected());
        assert_eq!(restarted.phase(), Phase::Active);
        drop(native);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn hermes_model_listing_process_is_ignored() {
        let project = std::env::temp_dir().join("orca/acp-listing-sessions/hermes/run-example");
        let candidate = Candidate {
            source: "Hermes",
            pid: 43,
            start: 17,
            managed: None,
            home: None,
            session_roots: vec![],
            gateway: false,
            session: Some("local-example".into()),
            cwd: Some(project.to_string_lossy().into_owned()),
            children: vec![],
        };
        let groups = collect(
            &[candidate],
            None,
            &Ok(BTreeMap::new()),
            &mut Cache::default(),
            None,
            &mut OrcaSessions::new(),
        );
        assert!(!groups.contains_key("Hermes"));
        assert!(!hermes_model_probe(
            &std::env::temp_dir()
                .join("projects/acp-listing-sessions/hermes/run-example")
                .to_string_lossy()
        ));
    }

    #[test]
    fn history_and_idle_processes_do_not_create_running_sessions() {
        let id = "d2cb4ef1-bb45-4cdd-ac11-e989759fc067";
        let candidate = Candidate {
            source: "Codex",
            pid: 43,
            start: 17,
            managed: None,
            home: None,
            session_roots: vec![],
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
            &mut OrcaSessions::new(),
        );
        assert!(groups["Codex"].rows.is_empty());
    }

    #[test]
    fn orca_client_catalog_tracks_active_sessions_and_observed_exits() {
        let agents = |state| {
            crate::monitor_clients::sources()
                .enumerate()
                .map(|(index, (id, _))| OrcaRow {
                    orca_session_id: Some(Uuid::from_u128(index as u128 + 1).to_string()),
                    agent: Some(id.into()),
                    state: Some(state),
                    workspace: None,
                })
                .collect()
        };
        let mut tracked = OrcaSessions::new();
        for state in [AgentState::Done, AgentState::Working, AgentState::Done] {
            let listing = Ok(Listing {
                agents: agents(state),
                truncated: false,
            });
            let before = tracked.len();
            let groups = collect(
                &[],
                Some(&listing),
                &Ok(BTreeMap::new()),
                &mut Cache::default(),
                None,
                &mut tracked,
            );
            if state == AgentState::Done && before == 0 {
                assert!(groups.is_empty());
                continue;
            }
            assert_eq!(groups.len(), 64);
            for (_, source) in crate::monitor_clients::sources() {
                let group = &groups[source];
                assert_eq!(group.rows.len(), 1);
                assert_eq!(group.rows.values().next().unwrap().state, Some(state));
            }
        }
    }

    #[test]
    fn recent_client_file_is_visible_without_inventing_work() {
        let root = std::env::temp_dir().join(format!("aitm-discovery-{}", Uuid::new_v4()));
        let current = root.join("new/events.jsonl");
        let historical = root.join("old/events.jsonl");
        for file in [&current, &historical] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "{\"type\":\"session.start\"}\n").unwrap();
        }
        std::fs::File::options()
            .write(true)
            .open(&historical)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(
                std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1),
            ))
            .unwrap();
        let candidates = [Candidate {
            source: "Copilot CLI",
            pid: 43,
            start: 17,
            managed: Some(Uuid::new_v4().to_string()),
            home: None,
            session_roots: vec![root.clone()],
            gateway: false,
            session: None,
            cwd: None,
            children: vec![],
        }];
        let groups = collect(
            &candidates,
            None,
            &Ok(BTreeMap::new()),
            &mut Cache::default(),
            None,
            &mut OrcaSessions::new(),
        );
        let mut rows = groups["Copilot CLI"].rows.values();
        let session = rows.next().unwrap();
        assert_eq!(session.id, "new");
        assert_eq!(session.state, None);
        assert!(session.details.as_ref().unwrap().activity_at.is_some());
        assert!(rows.next().is_none());
        std::fs::remove_dir_all(root).unwrap();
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
