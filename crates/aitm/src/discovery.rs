//! Local session discovery. Process presence identifies an application; only a
//! provider session ID, an open session file, or an Orca row identifies a session.
use crate::monitor_clients::provider;
use crate::telemetry::{AntigravityTurnEnd, Cache, Child, OrcaDomainSnapshot};
use crate::{
    AgentState,
    inventory::{Inventory, InventoryRow},
    store::Store,
};
use crate::{ProcessKey, Session};
use anyhow::{Context, Result, ensure};
use directories::BaseDirs;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    io::Read,
    path::{Component, Path, PathBuf},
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

/// Canonical storage suffix and evidence tokens persisted by local discovery and
/// translated into all 8 UI locales at render time by desktop `style.rs`.
pub const AUTO_DISCOVERED_SERVICE_SUFFIX: &str = " · 자동 감지";
pub const EVIDENCE_LOCAL_AUTO: &str = "로컬 세션 자동 감지";
pub const EVIDENCE_LOCAL_AUTO_HELPER: &str = "로컬 세션 자동 감지 · 보조 수집기";
pub const EVIDENCE_LOCAL_AUTO_GATEWAY_ORCA: &str = "로컬 세션 자동 감지 · Gateway / Orca";
pub const EVIDENCE_LOCAL_AUTO_CODEX_ORCA: &str = "로컬 세션 자동 감지 · Codex / Orca";
pub const EVIDENCE_LOCAL_AUTO_ANTIGRAVITY_ORCA: &str = "로컬 세션 자동 감지 · Antigravity / Orca";
pub const TOOL_CALL_OP_PREFIX: &str = "도구 호출 · ";
pub const CANONICAL_EVIDENCE_TOKENS: &[&str] = &[
    EVIDENCE_LOCAL_AUTO,
    EVIDENCE_LOCAL_AUTO_HELPER,
    EVIDENCE_LOCAL_AUTO_GATEWAY_ORCA,
    EVIDENCE_LOCAL_AUTO_CODEX_ORCA,
    EVIDENCE_LOCAL_AUTO_ANTIGRAVITY_ORCA,
];

type Rows = BTreeMap<String, InventoryRow>;
type OrcaSessions = BTreeSet<(&'static str, String)>;

pub fn summary_child(p: &Process) -> bool {
    p.environ().iter().any(|v| v == "AITM_SUMMARY_CHILD=1")
}

pub fn application(p: &Process) -> Option<&'static str> {
    if summary_child(p) {
        return None;
    }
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

fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else if !out.has_root() {
                    out.push(comp.as_os_str());
                }
            }
            Component::Normal(seg) => out.push(seg),
        }
    }
    out
}

fn cli_flag_value(args: &[OsString], names: &[&str]) -> Option<PathBuf> {
    let mut iter = args.iter().skip(1);
    while let Some(arg) = iter.next() {
        let Some(text) = arg.to_str() else {
            continue;
        };
        if text == "--" {
            break;
        }
        let stripped = text
            .strip_prefix("--")
            .or_else(|| text.strip_prefix('-'))
            .unwrap_or("");
        if stripped.is_empty() {
            continue;
        }
        if let Some((flag, value)) = stripped.split_once('=') {
            if names.contains(&flag) && !value.is_empty() {
                return Some(PathBuf::from(value));
            }
        } else if names.contains(&stripped)
            && let Some(next) = iter.next()
            && !next.is_empty()
        {
            return Some(PathBuf::from(next));
        }
    }
    None
}

/// Resolve an Antigravity process's data directory from its CLI flags
/// (`--gemini-dir` / `--app-data-dir`, used by Orca ACP sessions), falling back to
/// `$GEMINI_CLI_HOME/antigravity-cli` and `<home>/.gemini/antigravity-cli`.
fn antigravity_home_from_args(
    args: &[OsString],
    gemini_env: Option<&Path>,
    account_home: Option<&Path>,
    cwd: Option<&Path>,
) -> Option<PathBuf> {
    let gemini_dir = cli_flag_value(args, &["gemini-dir", "gemini_dir"])
        .map(|p| {
            if p.is_absolute() {
                normalize_path(&p)
            } else if let Some(base) = account_home.or(cwd) {
                normalize_path(&base.join(&p))
            } else {
                normalize_path(&p)
            }
        })
        .or_else(|| gemini_env.map(normalize_path))
        .or_else(|| account_home.map(|h| normalize_path(&h.join(".gemini"))));

    if let Some(app_data) = cli_flag_value(args, &["app-data-dir", "app_data_dir"]) {
        if app_data.is_absolute() {
            return Some(normalize_path(&app_data));
        }
        if let Some(base) = gemini_dir.as_deref().or(cwd) {
            return Some(normalize_path(&base.join(&app_data)));
        }
        return Some(normalize_path(&app_data));
    }

    gemini_dir.map(|dir| dir.join("antigravity-cli"))
}

fn resolve_antigravity_home(
    id: &str,
    primary: Option<&Path>,
    fallback_homes: &[PathBuf],
) -> Option<PathBuf> {
    let file = format!("{id}.db");
    primary
        .into_iter()
        .chain(fallback_homes.iter().map(PathBuf::as_path))
        .find(|home| home.join("conversations").join(&file).is_file())
        .map(Path::to_path_buf)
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
    native_login: bool,
    home: Option<PathBuf>,
    session_roots: Vec<PathBuf>,
    start: u64,
    children: Vec<Child>,
    cwd: Option<String>,
    gateway: bool,
    session: Option<String>,
}
impl Candidate {
    // Local history needs a native transcript in the observed process's own
    // profile. Login and model eligibility are separate checks for summaries.
    fn bind_conversation(
        &self,
        details: &mut crate::telemetry::LocalDetails,
        id: &str,
        cache: &mut Cache,
    ) {
        let Some(home) = self.home.as_deref().filter(|h| h.is_absolute()) else {
            return;
        };
        if details.summary_owner_required
            || details.conversation_profile.is_some()
            || uuid(id).is_none()
        {
            return;
        }
        let found = match self.source {
            "Codex" => {
                details.codex_home.as_deref() == Some(home)
                    && cache
                        .codex_rollout_info(home, id)
                        .is_some_and(|(path, _, _)| path.starts_with(home.join("sessions")))
            }
            "Claude Code" => cache.has_claude_transcript(home, id),
            _ => false,
        };
        if found {
            details.conversation_profile = Some(home.to_owned());
        }
    }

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
                .or_else(|| account_home.as_ref().map(|h| h.join(".codex"))),
            "Antigravity" => {
                let gemini_env = env_path(p, "GEMINI_CLI_HOME=").map(PathBuf::from);
                let fallback_home = account_home.clone().or_else(base_home);
                antigravity_home_from_args(
                    p.cmd(),
                    gemini_env.as_deref(),
                    fallback_home.as_deref(),
                    p.cwd(),
                )
            }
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
            native_login: !p.environ().is_empty()
                && !p.environ().iter().any(|v| {
                    let key = v.to_str().and_then(|v| v.split_once('=')).map(|v| v.0);
                    matches!(
                        (source, key),
                        (
                            "Codex",
                            Some(
                                "OPENAI_API_KEY"
                                    | "CODEX_API_KEY"
                                    | "OPENAI_BASE_URL"
                                    | "CODEX_ACCESS_TOKEN"
                            )
                        ) | (
                            "Claude Code",
                            Some(
                                "ANTHROPIC_API_KEY"
                                    | "ANTHROPIC_AUTH_TOKEN"
                                    | "ANTHROPIC_BASE_URL"
                                    | "CLAUDE_CODE_OAUTH_TOKEN"
                                    | "CLAUDE_CODE_USE_BEDROCK"
                                    | "CLAUDE_CODE_USE_FOUNDRY"
                                    | "CLAUDE_CODE_USE_VERTEX"
                            )
                        )
                    )
                })
                && !p.cmd().iter().any(|arg| {
                    matches!(
                        arg.to_str().unwrap_or_default().split('=').next(),
                        Some(
                            "--settings" | "--profile" | "--provider" | "--oss" | "--config" | "-c"
                        )
                    )
                }),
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
    updated_at: Option<i64>,
}
#[derive(Deserialize)]
struct Listing {
    agents: Vec<OrcaRow>,
    truncated: bool,
}
pub(crate) fn orca_executable() -> Option<PathBuf> {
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
pub(crate) fn output(cmd: &mut Command) -> Result<Vec<u8>> {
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
#[derive(Default)]
struct ProviderHomes<'a> {
    codex: &'a [PathBuf],
    antigravity: &'a [PathBuf],
    opencode: Option<&'a Path>,
    claude: Option<&'a Path>,
    hermes: Option<&'a Path>,
}

#[allow(clippy::too_many_arguments)]
fn collect(
    candidates: &[Candidate],
    orca: Option<&Result<Listing>>,
    files: &Result<BTreeMap<u32, BTreeSet<String>>>,
    cache: &mut Cache,
    ports: Option<&BTreeMap<u32, BTreeSet<u16>>>,
    orca_seen: &mut OrcaSessions,
    orca_domain: Option<&OrcaDomainSnapshot>,
    provider_homes: &ProviderHomes<'_>,
) -> BTreeMap<&'static str, ProviderRows> {
    let mut out = BTreeMap::new();
    let mut managed = BTreeSet::<(&'static str, String)>::new();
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
        let candidate_orca_id = p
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
            && let Some(id) = candidate_orca_id
        {
            // A managed Orca ID and its adopted provider thread ID differ.
            // Only follow a corroborated native mapping in this process's home.
            let native = orca_domain
                .and_then(|d| d.native_id_for_orca(p.source, id))
                .filter(|native| {
                    p.source == "Codex"
                        && p.home
                            .as_ref()
                            .is_some_and(|home| cache.codex(home, native).is_ok())
                });
            ids.insert(native.unwrap_or(id).to_owned());
        }
        group.present |= !ids.is_empty();
        if files.is_err() && p.source != "Hermes" {
            group.partial = true;
        }
        let single = ids.len() == 1;
        if let Some(id) = candidate_orca_id.filter(|_| single) {
            managed.insert((p.source, id.to_owned()));
        }
        for id in ids {
            let row_orca_id = candidate_orca_id
                .filter(|_| single)
                .map(str::to_owned)
                .or_else(|| {
                    orca_domain
                        .and_then(|d| d.orca_id_for_native(p.source, &id))
                        .map(str::to_owned)
                });
            let row_meta = if single && row_orca_id.as_deref() == candidate_orca_id {
                meta
            } else {
                row_orca_id
                    .as_deref()
                    .and_then(|oid| orca_index.get(&(p.source, oid.to_owned())).copied())
            };
            if row_meta.is_some() {
                orca_sources.insert(p.source);
            }
            if let Some(oid) = &row_orca_id {
                managed.insert((p.source, oid.clone()));
            }
            let state = row_meta.and_then(|r| r.state);
            let resolved_agy_home =
                if matches!(p.source, "Antigravity" | "Antigravity IDE Extension") {
                    resolve_antigravity_home(&id, p.home.as_deref(), provider_homes.antigravity)
                        .or_else(|| p.home.clone())
                } else {
                    None
                };
            let mut details = match (p.source, &resolved_agy_home) {
                ("Codex", _) => p
                    .home
                    .iter()
                    .chain(provider_homes.codex.iter())
                    .find_map(|home| cache.codex(home, &id).ok()),
                ("Antigravity" | "Antigravity IDE Extension", Some(home)) => cache
                    .antigravity(&home.join("conversations").join(format!("{id}.db")))
                    .ok(),
                _ => None,
            }
            .unwrap_or_default();
            if p.source == "Codex" && details.codex_home.is_none() {
                details.codex_home.clone_from(&p.home);
            }
            if matches!(p.source, "Antigravity" | "Antigravity IDE Extension") {
                details.antigravity_home.clone_from(&resolved_agy_home);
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
                && let Some(home) = resolved_agy_home.as_deref()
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
                && let Some(home) = resolved_agy_home.as_deref()
                && let Some(summary) = cache.antigravity_summary_entry(home, &id)
            {
                details.state = summary.state;
                details.idle_proof_at = summary.modified_at;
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
            p.bind_conversation(&mut details, &id, cache);
            if p.native_login
                && ((p.source == "Codex"
                    && details.codex_home == p.home
                    && details.model.is_some())
                    || (p.source == "Claude Code" && details.last_prompt.is_some()))
            {
                details.summary_profile.clone_from(&p.home);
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
                row_meta
                    .and_then(|r| r.workspace.as_deref())
                    .or(details.project.as_deref()),
                &id,
            );
            let state = state.or(details.state).or_else(|| {
                (SOURCES.contains(&p.source)
                    && !((p.managed.is_some() || row_orca_id.is_some()) && orca_partial(orca)))
                .then_some(AgentState::Unknown)
            });
            if state == Some(AgentState::Done) {
                details.idle_proof_at =
                    if row_meta.is_some_and(|r| r.state == Some(AgentState::Done)) {
                        row_meta.and_then(|r| r.updated_at)
                    } else if p.source == "Codex" {
                        details.codex_turn_end.map(|end| end.at)
                    } else {
                        details.idle_proof_at
                    };
            }
            let mut entry = row(id.clone(), state, title);
            entry.orca_id = row_orca_id;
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
            if managed.contains(&(source, id.clone())) {
                continue;
            }
            let resolved_native = orca_domain
                .and_then(|d| d.native_id_for_orca(source, &id))
                .map(str::to_owned);
            if let Some(native_id) = &resolved_native
                && out
                    .get(source)
                    .is_some_and(|g| g.rows.contains_key(native_id))
            {
                continue;
            }
            let group = out.entry(source).or_insert_with(ProviderRows::default);
            group.present = true;
            let adopted = resolved_native.is_some();
            let row_id = resolved_native.unwrap_or_else(|| id.clone());
            let title = label(r.workspace.as_deref(), &row_id);
            let mut entry = row(row_id.clone(), r.state, title);
            let mut details = match source {
                "Antigravity" => {
                    resolve_antigravity_home(&row_id, None, provider_homes.antigravity)
                        .map(|home| {
                            let mut d = cache
                                .antigravity(
                                    &home.join("conversations").join(format!("{row_id}.db")),
                                )
                                .unwrap_or_default();
                            d.antigravity_home = Some(home);
                            d
                        })
                        .unwrap_or_default()
                }
                "Codex" => provider_homes
                    .codex
                    .iter()
                    .find_map(|home| cache.codex(home, &row_id).ok())
                    .unwrap_or_default(),
                "OpenCode" => {
                    let mut d = crate::telemetry::LocalDetails::default();
                    if let Some(home) = provider_homes.opencode {
                        let (parent, prompt) = cache.opencode(home, &row_id);
                        d.parent_session_id = parent;
                        d.last_prompt = prompt;
                    }
                    d
                }
                "Hermes" => {
                    let mut d = crate::telemetry::LocalDetails::default();
                    if let Some(home) = provider_homes.hermes {
                        d.last_prompt = cache.hermes_prompt(home, &row_id);
                    }
                    d
                }
                _ => crate::telemetry::LocalDetails::default(),
            };
            // A listing alone cannot authorize inference. For adopted native
            // threads, require one home and a matching user AND workspace at send time.
            if source == "Codex"
                && adopted
                && r.state != Some(AgentState::Done)
                && details.model.is_some()
                && provider_homes
                    .codex
                    .iter()
                    .filter(|h| cache.codex(h, &row_id).is_ok())
                    .count()
                    == 1
            {
                details.summary_profile.clone_from(&details.codex_home);
                details.summary_owner_required = true;
            }
            if details.project.is_none() {
                details.project.clone_from(&r.workspace);
            }
            if source == "Claude Code"
                && details.last_prompt.is_none()
                && let Some(home) = provider_homes.claude
            {
                details.last_prompt =
                    cache.claude_code_prompt(home, details.project.as_deref(), &row_id);
            }
            if details.branch.is_none()
                && let Some(project) = details.project.as_deref()
            {
                details.branch = cache.git_branch(project);
            }
            if r.state == Some(AgentState::Done) {
                details.idle_proof_at = r
                    .updated_at
                    .or_else(|| {
                        (source == "Codex")
                            .then(|| details.codex_turn_end.map(|end| end.at))
                            .flatten()
                    })
                    .or(details.idle_proof_at);
            }
            if details != crate::telemetry::LocalDetails::default() {
                entry.details = Some(details);
            }
            entry.orca_id = Some(id);
            group.rows.insert(row_id, entry);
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
            if source == "Antigravity IDE Extension"
                && entry
                    .details
                    .as_ref()
                    .is_none_or(|d| d.model.is_none() && d.input.is_none() && d.output.is_none())
                && let Some(home) = resolve_antigravity_home(&id, None, provider_homes.antigravity)
                && let Ok(mut hydrated) =
                    cache.antigravity(&home.join("conversations").join(format!("{id}.db")))
            {
                hydrated.antigravity_home = Some(home);
                if let Some(existing) = entry.details.as_ref() {
                    hydrated.activity_at = existing.activity_at;
                    hydrated.project = hydrated.project.or_else(|| existing.project.clone());
                }
                entry.details = Some(hydrated);
            }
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

fn reconcile_orca_done(
    db: &Mutex<Store>,
    listed: &Listing,
    orca_domain: Option<&OrcaDomainSnapshot>,
) -> Result<()> {
    let pending = db.lock().unwrap().local_recovery_candidates()?;
    if pending.is_empty() {
        return Ok(());
    }
    reconcile_orca_rows(db, listed, orca_domain, pending)
}
fn reconcile_orca_rows(
    db: &Mutex<Store>,
    listed: &Listing,
    orca_domain: Option<&OrcaDomainSnapshot>,
    pending: Vec<Session>,
) -> Result<()> {
    let mut done_rows = BTreeMap::<&'static str, BTreeMap<String, i64>>::new();
    for r in &listed.agents {
        if r.state != Some(AgentState::Done) {
            continue;
        }
        let Some(updated_at) = r.updated_at.filter(|&ts| ts > 0) else {
            continue;
        };
        if let Some(id) = r.orca_session_id.as_ref() {
            done_rows
                .entry("Orca")
                .or_default()
                .insert(id.clone(), updated_at);
        }
        let Some(source) = r.agent.as_deref().and_then(provider) else {
            continue;
        };
        if source == "Hermes" && r.workspace.as_deref().is_some_and(hermes_model_probe) {
            continue;
        }
        let Some(id) = r.orca_session_id.as_deref().and_then(uuid) else {
            continue;
        };
        done_rows
            .entry(source)
            .or_default()
            .entry(id)
            .and_modify(|prev| *prev = (*prev).max(updated_at))
            .or_insert(updated_at);
    }
    if done_rows.is_empty() {
        return Ok(());
    }
    for s in pending {
        let Some(by_id) = done_rows.get(s.source.as_str()) else {
            continue;
        };
        let mut best = by_id.get(&s.id).copied();
        let hosts = db
            .lock()
            .unwrap()
            .alias_hosts_for_native(&s.source, &s.id)?;
        for host in hosts {
            if let Some(&ts) = by_id.get(&host) {
                best = Some(best.map_or(ts, |prev| prev.max(ts)));
            }
        }
        if let Some(oid) = orca_domain.and_then(|d| d.orca_id_for_native(&s.source, &s.id))
            && let Some(&ts) = by_id.get(oid)
        {
            best = Some(best.map_or(ts, |prev| prev.max(ts)));
        }
        if let Some(updated_at) = best {
            if let Some(domain) = orca_domain {
                reconcile_orca_domain(db, domain, &s)?;
            }
            db.lock()
                .unwrap()
                .recover_orca_done(&s.source, &s.id, updated_at)?;
        }
    }
    Ok(())
}

fn reconcile_orca_aliases(
    db: &Mutex<Store>,
    cache: &mut Cache,
    domain_db: Option<&Path>,
) -> Result<()> {
    let Some(domain_path) = domain_db else {
        return Ok(());
    };
    let pending = db.lock().unwrap().local_recovery_candidates()?;
    if pending.is_empty() {
        return Ok(());
    }
    let Some(domain) = cache.orca_domain(domain_path) else {
        return Ok(());
    };
    for s in pending {
        if let Some(native_id) = domain.native_id_for_orca(&s.source, &s.id) {
            db.lock()
                .unwrap()
                .reconcile_discovery_alias(&s.source, &s.id, native_id)?;
        }
    }
    Ok(())
}

fn recover_codex(db: &Mutex<Store>, cache: &mut Cache, homes: &[PathBuf]) -> Result<()> {
    let pending = db.lock().unwrap().codex_recovery_candidates()?;
    cache.retain_live(&pending.iter().map(|s| s.id.clone()).collect());
    for s in pending {
        let home = s.local.as_ref().and_then(|d| d.codex_home.as_ref());
        if let Some(end) = codex_end(cache, home.map_or(homes, std::slice::from_ref), &s, None) {
            db.lock().unwrap().recover_codex_turn(&s.id, end)?;
        }
    }
    Ok(())
}

fn codex_end(
    cache: &mut Cache,
    homes: &[PathBuf],
    s: &Session,
    native_id: Option<&str>,
) -> Option<crate::telemetry::CodexTurnEnd> {
    let home = s.local.as_ref().and_then(|d| d.codex_home.as_ref());
    let mut ids = [Some(s.id.as_str()), native_id.filter(|id| *id != s.id)]
        .into_iter()
        .flatten();
    ids.find_map(|id| {
        home.into_iter()
            .chain(homes.iter().filter(|h| Some(*h) != home))
            .find_map(|h| cache.codex(h, id).ok())
    })?
    .codex_turn_end
}

pub(crate) fn codex_stream_proof(s: &Session) -> Option<crate::telemetry::CodexExecCompletion> {
    crate::store::interrupted_codex_stream(s)?;
    let homes = default_codex_homes();
    let home = s
        .local
        .as_ref()
        .and_then(|d| d.codex_home.as_ref())
        .or_else(|| homes.first())?;
    crate::telemetry::codex_exec_completion(home, &s.id)
}

fn recover_antigravity(db: &Mutex<Store>, cache: &mut Cache, homes: &[PathBuf]) -> Result<()> {
    let pending = db.lock().unwrap().antigravity_recovery_candidates()?;
    for s in pending {
        if let Some(end) = antigravity_end(cache, homes, &s, None) {
            db.lock().unwrap().recover_antigravity_turn(&s.id, end)?;
        }
    }
    Ok(())
}

fn antigravity_end(
    cache: &mut Cache,
    homes: &[PathBuf],
    s: &Session,
    native_id: Option<&str>,
) -> Option<AntigravityTurnEnd> {
    let home = s.local.as_ref().and_then(|d| d.antigravity_home.as_ref());
    let mut ids = [Some(s.id.as_str()), native_id.filter(|id| *id != s.id)]
        .into_iter()
        .flatten();
    let summary = ids.find_map(|id| {
        home.into_iter()
            .chain(homes.iter().filter(|h| Some(*h) != home))
            .find_map(|h| cache.antigravity_summary_entry(h, id))
    })?;
    (summary.killed || summary.state == Some(AgentState::Done)).then_some(AntigravityTurnEnd {
        at: summary.modified_at,
        killed: summary.killed,
    })
}

fn domain_end(domain: &OrcaDomainSnapshot, s: &Session) -> Option<crate::telemetry::OrcaTurnEnd> {
    if s.source == "Orca" {
        let mut matches = domain
            .by_orca
            .values()
            .filter_map(|sessions| sessions.get(&s.id));
        let record = matches.next()?;
        return matches
            .next()
            .is_none()
            .then_some(record.last_turn_settled)
            .flatten();
    }
    domain
        .get_by_orca(&s.source, &s.id)
        .or_else(|| domain.get_by_native(&s.source, &s.id))?
        .last_turn_settled
}

#[derive(Clone, Copy)]
enum TerminalRecord {
    Codex(crate::telemetry::CodexTurnEnd),
    Orca(crate::telemetry::OrcaTurnEnd),
    Antigravity { at: i64, killed: bool },
}

impl TerminalRecord {
    fn evidence(self) -> (crate::Phase, i64) {
        use crate::Phase;
        match self {
            Self::Codex(end) => (Phase::from_outcome(end.outcome), end.at),
            Self::Orca(end) => (Phase::from_outcome(end.outcome), end.at),
            Self::Antigravity { at, killed } => (
                if killed {
                    Phase::Interrupted
                } else {
                    Phase::Inactive
                },
                at,
            ),
        }
    }

    fn apply(self, db: &Mutex<Store>, s: &Session) -> Result<bool> {
        let mut db = db.lock().unwrap();
        match self {
            Self::Codex(end) => db.recover_codex_turn(&s.id, end),
            Self::Orca(end) => db.recover_orca_domain_turn(&s.source, &s.id, end),
            Self::Antigravity { at, killed } => db.recover_antigravity_turn(
                &s.id,
                AntigravityTurnEnd {
                    at: Some(at),
                    killed,
                },
            ),
        }
    }
}

/// Reusable read-only provider cache for Doctor inspections across multiple sessions.
pub(crate) struct ProviderInspectionCache {
    cache: Cache,
    codex_homes: Vec<PathBuf>,
    agy_homes: Vec<PathBuf>,
    orca_domain: Option<Arc<OrcaDomainSnapshot>>,
    orca_available: bool,
}

impl ProviderInspectionCache {
    pub(crate) fn new() -> Self {
        let mut cache = Cache::default();
        let orca_domain = default_orca_domain_db().and_then(|p| cache.orca_domain(&p));
        Self {
            cache,
            codex_homes: default_codex_homes(),
            agy_homes: default_antigravity_homes(),
            orca_domain,
            orca_available: orca_executable().is_some(),
        }
    }

    /// Source-time evidence only. Doctor may inspect these records with the
    /// collector offline. The store independently checks freshness on a repair.
    pub(crate) fn recorded_terminal(
        &mut self,
        s: &Session,
        alias_hosts: &[String],
    ) -> Option<(crate::Phase, i64)> {
        self.terminal_record(s, alias_hosts)
            .map(TerminalRecord::evidence)
    }

    // Diagnosis and repair must agree on which record wins. Re-read the
    // providers in the collector and let Store validate the current session.
    fn terminal_record(&mut self, s: &Session, alias_hosts: &[String]) -> Option<TerminalRecord> {
        let domain = self.orca_domain.as_deref();
        let native_id = domain.and_then(|d| {
            let native = d.native_id_for_orca(&s.source, &s.id)?;
            (d.orca_id_for_native(&s.source, native) == Some(s.id.as_str())).then_some(native)
        });
        let provider = match s.source.as_str() {
            "Codex" => codex_end(&mut self.cache, &self.codex_homes, s, native_id)
                .map(TerminalRecord::Codex),
            "Antigravity" => antigravity_end(&mut self.cache, &self.agy_homes, s, native_id)
                .and_then(|end| {
                    Some(TerminalRecord::Antigravity {
                        at: end.at?,
                        killed: end.killed,
                    })
                }),
            _ => None,
        };
        let orca = domain
            .and_then(|domain| {
                domain_end(domain, s).or_else(|| {
                    alias_hosts
                        .iter()
                        .filter_map(|host| domain.get_by_orca(&s.source, host)?.last_turn_settled)
                        .max_by_key(|turn| turn.at)
                })
            })
            .map(TerminalRecord::Orca);
        // A later generic idle timestamp must not erase a fresh explicit
        // outcome. Conversely, a stale or future outcome cannot prove a turn.
        let checked = chrono::Utc::now().timestamp_millis();
        [provider, orca].into_iter().flatten().max_by_key(|record| {
            let (phase, at) = record.evidence();
            (
                crate::store::fresh_terminal_time_at(s, at, checked),
                phase != crate::Phase::Inactive,
                at,
                phase == crate::Phase::Failed,
            )
        })
    }

    pub(crate) fn can_query_orca_list(&self, s: &Session, alias_hosts: &[String]) -> bool {
        self.orca_available
            && (s.source == "Orca"
                || self.orca_domain.as_deref().is_some_and(|d| {
                    d.get_by_orca(&s.source, &s.id).is_some()
                        || d.get_by_native(&s.source, &s.id).is_some()
                })
                || !alias_hosts.is_empty())
    }
}

fn recover_orca_domain(
    db: &Mutex<Store>,
    cache: &mut Cache,
    domain_db: Option<&Path>,
) -> Result<()> {
    let Some(domain_path) = domain_db else {
        return Ok(());
    };
    let pending = db.lock().unwrap().local_recovery_candidates()?;
    if pending.is_empty() {
        return Ok(());
    }
    let Some(domain) = cache.orca_domain(domain_path) else {
        return Ok(());
    };
    for s in pending {
        reconcile_orca_domain(db, &domain, &s)?;
    }
    Ok(())
}

fn reconcile_orca_domain(
    db: &Mutex<Store>,
    domain: &OrcaDomainSnapshot,
    s: &Session,
) -> Result<()> {
    let mut end = domain_end(domain, s);
    if end.is_none() {
        let hosts = db
            .lock()
            .unwrap()
            .alias_hosts_for_native(&s.source, &s.id)?;
        end = hosts
            .into_iter()
            .filter_map(|host| {
                domain
                    .get_by_orca(&s.source, &host)
                    .and_then(|record| record.last_turn_settled)
            })
            .max_by_key(|turn| turn.at);
    }
    if let Some(end) = end {
        db.lock()
            .unwrap()
            .recover_orca_domain_turn(&s.source, &s.id, end)?;
    }
    Ok(())
}

fn recover_offline(
    db: &Mutex<Store>,
    cache: &mut Cache,
    codex_homes: &[PathBuf],
    agy_homes: &[PathBuf],
    domain_db: Option<&Path>,
) -> Result<()> {
    if let Err(e) = reconcile_orca_aliases(db, cache, domain_db) {
        eprintln!("Orca alias reconciliation: {e}");
    }
    if let Err(e) = recover_codex(db, cache, codex_homes) {
        eprintln!("Codex recovery: {e}");
    }
    if let Err(e) = recover_orca_domain(db, cache, domain_db) {
        eprintln!("Orca domain recovery: {e}");
    }
    if let Err(e) = recover_antigravity(db, cache, agy_homes) {
        eprintln!("Antigravity recovery: {e}");
    }
    Ok(())
}

pub fn default_codex_homes() -> Vec<PathBuf> {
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

pub fn default_hermes_home() -> Option<PathBuf> {
    std::env::var_os("HERMES_HOME")
        .map(PathBuf::from)
        .or_else(|| base_home().map(|h| h.join(".hermes")))
}

pub fn default_opencode_home() -> Option<PathBuf> {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| base_home().map(|home| home.join(".local/share")))
        .map(|path| path.join("opencode"))
}

fn default_claude_home() -> Option<PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| base_home().map(|home| home.join(".claude")))
}

fn default_orca_agy_session_roots() -> Vec<PathBuf> {
    if let Some(dir) = std::env::var_os("ORCA_DATA_DIR")
        && !dir.is_empty()
    {
        return vec![PathBuf::from(dir).join("agy-sessions")];
    }
    let Some(base) = BaseDirs::new() else {
        return Vec::new();
    };
    let mut roots = vec![base.data_dir().join("orca").join("agy-sessions")];
    let local = base.data_local_dir().join("orca").join("agy-sessions");
    if !roots.contains(&local) {
        roots.push(local);
    }
    roots
}

fn discover_orca_agy_session_homes() -> Vec<PathBuf> {
    const MAX_ORCA_AGY_HOMES: usize = 256;
    let mut entries = Vec::new();
    for root in default_orca_agy_session_roots() {
        let Ok(read) = std::fs::read_dir(&root) else {
            continue;
        };
        for entry in read.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if !kind.is_dir() {
                continue;
            }
            let mtime = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            entries.push((mtime, entry.path()));
        }
    }
    entries.sort_by_key(|(mtime, _)| std::cmp::Reverse(*mtime));
    entries
        .into_iter()
        .take(MAX_ORCA_AGY_HOMES)
        .map(|(_, path)| path)
        .collect()
}

pub(crate) fn default_antigravity_homes() -> Vec<PathBuf> {
    let mut homes: Vec<_> = std::env::var_os("GEMINI_CLI_HOME")
        .map(PathBuf::from)
        .map(|h| h.join("antigravity-cli"))
        .into_iter()
        .collect();
    if let Some(home) = base_home().map(|h| h.join(".gemini/antigravity-cli"))
        && !homes.contains(&home)
    {
        homes.push(home);
    }
    if let Some(home) = base_home().map(|h| h.join(".gemini/antigravity"))
        && !homes.contains(&home)
    {
        homes.push(home);
    }
    for home in discover_orca_agy_session_homes() {
        if !homes.contains(&home) {
            homes.push(home);
        }
    }
    homes
}

pub fn default_orca_domain_db() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("ORCA_DATA_DIR")
        && !dir.is_empty()
    {
        return Some(PathBuf::from(dir).join("agent-session-domain.db"));
    }
    let base = BaseDirs::new()?;
    let primary = base.data_dir().join("orca").join("agent-session-domain.db");
    if primary.is_file() {
        return Some(primary);
    }
    let local = base
        .data_local_dir()
        .join("orca")
        .join("agent-session-domain.db");
    if local.is_file() {
        return Some(local);
    }
    Some(primary)
}

/// Re-read only the requested session's trusted providers. Store writers reload
/// the canonical session inside their transaction before accepting any proof.
pub fn reconcile_session(db: &Mutex<Store>, source: &str, id: &str) -> Result<()> {
    let s = db.lock().unwrap().session(source, id)?;
    if !s.runs.is_empty() {
        if let Some(proof) = codex_stream_proof(&s) {
            db.lock().unwrap().recover_codex_stream(id, &proof)?;
        }
        return Ok(());
    }
    if !s.observation_lost() {
        return Ok(());
    }
    let mut providers = ProviderInspectionCache::new();
    let hosts = db.lock().unwrap().alias_hosts_for_native(source, id)?;
    if let Some(record) = providers.terminal_record(&s, &hosts)
        && record.apply(db, &s)?
    {
        return Ok(());
    }
    // A missing or stale record is never an idle signal. Only query a known
    // Orca session, and only while its observation is still pending.
    let still_pending = db.lock().unwrap().session(source, id)?;
    if crate::store::pending_orca_recovery(&still_pending)
        && providers.can_query_orca_list(&still_pending, &hosts)
        && let Some(cli) = orca_executable()
    {
        let listed = orca_list(&cli)?;
        reconcile_orca_rows(
            db,
            &listed,
            providers.orca_domain.as_deref(),
            vec![still_pending],
        )?;
    }
    Ok(())
}

pub fn recover_offline_now(db: &Mutex<Store>) -> Result<()> {
    let codex_homes = default_codex_homes();
    let agy_homes = default_antigravity_homes();
    let domain_db = default_orca_domain_db();
    let mut cache = Cache::default();
    recover_offline(
        db,
        &mut cache,
        &codex_homes,
        &agy_homes,
        domain_db.as_deref(),
    )?;
    let mut indexer = crate::tool_indexer::ToolIndexer::default();
    indexer.index_sessions(db, &mut cache, &codex_homes, &agy_homes, true);
    Ok(())
}

pub fn recover_codex_now(db: &Mutex<Store>) -> Result<()> {
    recover_offline_now(db)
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
    agy_homes: &[PathBuf],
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
    let hermes_home = default_hermes_home();
    let opencode_home = default_opencode_home();
    let claude_home = default_claude_home();

    let now_ms = chrono::Utc::now().timestamp_millis();
    let mut backfilled_any = false;
    for s in sessions {
        if paused.contains(&s.source) {
            continue;
        }
        let key = (s.source.clone(), s.id.clone());
        let stamp = s.progress.max(s.last);
        if state.checked.get(&key).is_some_and(|prev| *prev >= stamp) {
            continue;
        }
        let needs_prompt = prompts.lock().unwrap().get(&s.source, &s.id).is_none();
        let needs_local = matches!(
            s.source.as_str(),
            "Codex" | "Antigravity" | "Antigravity IDE Extension"
        ) && s.local.as_ref().is_none_or(|d| {
            (d.model.is_none() && d.input.is_none() && d.output.is_none())
                || (d.branch.is_none() && d.project.is_some())
        });
        if !needs_prompt && !needs_local {
            state.checked.insert(key, stamp);
            continue;
        }
        let mut backfilled: Option<crate::telemetry::LocalDetails> = None;
        let found =
            match s.source.as_str() {
                "Antigravity" if uuid(&s.id).is_some() => {
                    let recorded = s.local.as_ref().and_then(|d| d.antigravity_home.as_ref());
                    let resolved = recorded
                        .into_iter()
                        .chain(agy_homes.iter())
                        .chain(agy_home.iter())
                        .find_map(|home| {
                            let db_path = home.join("conversations").join(format!("{}.db", s.id));
                            db_path.is_file().then(|| (home.clone(), db_path))
                        });
                    if let Some((home, db_path)) = resolved {
                        if needs_local {
                            if let Ok(mut details) = cache.antigravity(&db_path) {
                                details.antigravity_home = Some(home);
                                let prompt = details.last_prompt.clone();
                                let project = details.project.as_deref().or_else(|| {
                                    s.local.as_ref().and_then(|d| d.project.as_deref())
                                });
                                if details.branch.is_none()
                                    && let Some(project) = project
                                {
                                    details.branch = cache.git_branch(project);
                                }
                                backfilled = Some(details);
                                prompt
                            } else {
                                cache.antigravity_prompt(&db_path)
                            }
                        } else {
                            cache.antigravity_prompt(&db_path)
                        }
                    } else {
                        None
                    }
                }
                "Antigravity IDE Extension" if uuid(&s.id).is_some() => {
                    let recorded = s.local.as_ref().and_then(|d| d.antigravity_home.as_ref());
                    let resolved = recorded
                        .into_iter()
                        .chain(agy_ext_home.iter())
                        .chain(agy_homes.iter())
                        .find_map(|home| {
                            let db_path = home.join("conversations").join(format!("{}.db", s.id));
                            db_path.is_file().then(|| (home.clone(), db_path))
                        });
                    if let Some((home, db_path)) = resolved {
                        if needs_local {
                            if let Ok(mut details) = cache.antigravity(&db_path) {
                                details.antigravity_home = Some(home);
                                let prompt = details.last_prompt.clone();
                                let project = details.project.as_deref().or_else(|| {
                                    s.local.as_ref().and_then(|d| d.project.as_deref())
                                });
                                if details.branch.is_none()
                                    && let Some(project) = project
                                {
                                    details.branch = cache.git_branch(project);
                                }
                                backfilled = Some(details);
                                prompt
                            } else {
                                cache.antigravity_prompt(&db_path)
                            }
                        } else {
                            cache.antigravity_prompt(&db_path)
                        }
                    } else {
                        None
                    }
                }
                "Codex" => {
                    let recorded = s.local.as_ref().and_then(|d| d.codex_home.as_ref());
                    let homes = recorded.map_or(codex_homes, std::slice::from_ref);
                    if let Some(mut details) =
                        homes.iter().find_map(|home| cache.codex(home, &s.id).ok())
                    {
                        let prompt = details.last_prompt.clone();
                        if needs_local {
                            let project = details
                                .project
                                .as_deref()
                                .or_else(|| s.local.as_ref().and_then(|d| d.project.as_deref()));
                            if details.branch.is_none()
                                && let Some(project) = project
                            {
                                details.branch = cache.git_branch(project);
                            }
                            backfilled = Some(details);
                        }
                        prompt
                    } else {
                        None
                    }
                }
                "Hermes" if needs_prompt => hermes_home
                    .as_deref()
                    .and_then(|home| cache.hermes_prompt(home, &s.id)),
                "OpenCode" if needs_prompt => opencode_home
                    .as_deref()
                    .and_then(|home| cache.opencode(home, &s.id).1),
                "Claude Code" if needs_prompt => claude_home.as_deref().and_then(|home| {
                    cache.claude_code_prompt(
                        home,
                        s.local.as_ref().and_then(|d| d.project.as_deref()),
                        &s.id,
                    )
                }),
                _ => None,
            };
        if let Some(details) = backfilled.as_ref()
            && db
                .lock()
                .unwrap()
                .backfill_local_details(&s.source, &s.id, details)
                .unwrap_or(false)
        {
            backfilled_any = true;
        }
        state.checked.insert(key, stamp);
        if needs_prompt && let Some(preview) = found {
            let paused = db.lock().unwrap().is_paused(&s.source);
            if !paused {
                prompts
                    .lock()
                    .unwrap()
                    .set_preview(s.source, s.id, None, preview, now_ms);
            }
        }
    }
    if backfilled_any && let Ok(rev) = db.lock().unwrap().max_revision() {
        state.last_revision = Some(rev);
    }
}

struct RecoveryJob {
    codex_homes: Vec<PathBuf>,
    agy_homes: Vec<PathBuf>,
    domain_db: Option<PathBuf>,
    run_recovery: bool,
    forced: bool,
    done: Option<mpsc::SyncSender<()>>,
}

pub fn start(
    db: Arc<Mutex<Store>>,
    prompts: Arc<Mutex<crate::prompt::PromptStore>>,
) -> Option<mpsc::SyncSender<Probe>> {
    if std::env::var_os("AITM_AUTO_DISCOVERY").as_deref() == Some(OsStr::new("0")) {
        return None;
    }
    let (tx, rx) = mpsc::sync_channel::<Probe>(1);
    let (recover_tx, recover_rx) = mpsc::sync_channel::<RecoveryJob>(1);
    let recovery_db = db.clone();
    let hydration_prompts = prompts.clone();
    thread::spawn(move || {
        let mut cache = Cache::default();
        let mut hydration = HydrationState::default();
        let mut tool_indexer = crate::tool_indexer::ToolIndexer::default();
        for job in recover_rx {
            if job.forced {
                cache.clear();
            }
            if job.run_recovery {
                if let Err(e) = recover_offline(
                    &recovery_db,
                    &mut cache,
                    &job.codex_homes,
                    &job.agy_homes,
                    job.domain_db.as_deref(),
                ) {
                    eprintln!("Offline recovery: {e}");
                }
                hydrate_stored_prompts(
                    &recovery_db,
                    &hydration_prompts,
                    &mut cache,
                    &job.codex_homes,
                    &job.agy_homes,
                    &mut hydration,
                    job.forced,
                );
            }
            tool_indexer.index_sessions(
                &recovery_db,
                &mut cache,
                &job.codex_homes,
                &job.agy_homes,
                job.forced,
            );
            if let Some(done) = job.done {
                let _ = done.try_send(());
            }
        }
    });
    thread::spawn(move || {
        let epoch = chrono::Utc::now().timestamp_millis();
        let mut known = BTreeSet::new();
        let mut orca_seen = OrcaSessions::new();
        let mut cache = Cache::default();
        let mut workspace_seen: BTreeMap<String, Option<String>> = BTreeMap::new();
        let mut session_ws_seen: BTreeMap<(String, String), (String, Option<String>)> =
            BTreeMap::new();
        let mut next_recovery = Instant::now();
        let codex_homes = default_codex_homes();
        let mut agy_homes = default_antigravity_homes();
        let hermes_home = default_hermes_home();
        let opencode_home = default_opencode_home();
        let claude_home = default_claude_home();
        let domain_db = default_orca_domain_db();
        let _ = recover_tx.try_send(RecoveryJob {
            codex_homes: codex_homes.clone(),
            agy_homes: agy_homes.clone(),
            domain_db: domain_db.clone(),
            run_recovery: true,
            forced: false,
            done: None,
        });
        for Probe {
            candidates,
            orca_running,
            force_recovery,
            waiters,
        } in rx
        {
            if force_recovery {
                cache.clear();
                workspace_seen.clear();
                session_ws_seen.clear();
            }
            let run_recovery = force_recovery || Instant::now() >= next_recovery;
            if run_recovery {
                agy_homes = default_antigravity_homes();
            }
            let mut active_codex_homes = codex_homes.clone();
            for home in candidates
                .iter()
                .filter(|p| p.source == "Codex")
                .filter_map(|p| p.home.as_ref())
            {
                if !active_codex_homes.contains(home) {
                    active_codex_homes.push(home.clone());
                }
            }
            let mut active_agy_homes = agy_homes.clone();
            for home in candidates
                .iter()
                .filter(|p| matches!(p.source, "Antigravity" | "Antigravity IDE Extension"))
                .filter_map(|p| p.home.as_ref())
            {
                if !active_agy_homes.contains(home) {
                    active_agy_homes.push(home.clone());
                }
            }
            let provider_homes = ProviderHomes {
                codex: &active_codex_homes,
                antigravity: &active_agy_homes,
                opencode: opencode_home.as_deref(),
                claude: claude_home.as_deref(),
                hermes: hermes_home.as_deref(),
            };
            let orca = (orca_running || candidates.iter().any(|p| p.managed.is_some()))
                .then(orca_executable)
                .flatten()
                .map(|p| orca_list(&p));
            let orca_domain = domain_db
                .as_deref()
                .and_then(|path| cache.orca_domain(path));
            let files = open_sessions(&candidates);
            let ports = listeners(&candidates);
            let mut found = collect(
                &candidates,
                orca.as_ref(),
                &files,
                &mut cache,
                ports.as_ref(),
                &mut orca_seen,
                orca_domain.as_deref(),
                &provider_homes,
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
            // Resolve newly observed live workspace paths outside Store's lock so
            // canonical repo/worktree identity is captured before worktree deletion.
            let mut ws_upserts = Vec::new();
            let mut ws_sessions = Vec::new();
            for (source, group) in &found {
                let client = crate::monitor_clients::client_id(source);
                for row in group.rows.values() {
                    let Some(details) = row.details.as_ref() else {
                        continue;
                    };
                    let Some(project) = details.project.as_deref() else {
                        continue;
                    };
                    let Some(norm) = crate::workspace::normalize_path(project) else {
                        continue;
                    };
                    let branch = details.branch.clone();
                    let needs_ws = workspace_seen
                        .get(&norm)
                        .is_none_or(|prev_branch| prev_branch != &branch);
                    if needs_ws
                        && let Some(mut resolved) = crate::workspace::resolve_workspace_path(&norm)
                    {
                        if resolved.last_branch.is_none() {
                            resolved.last_branch.clone_from(&branch);
                        }
                        workspace_seen.insert(norm.clone(), resolved.last_branch.clone());
                        ws_upserts.push(resolved);
                    }
                    if let Some(client) = client {
                        let hash = crate::workspace::cwd_hash(&norm);
                        let key = (client.to_owned(), row.id.clone());
                        let val = (hash.clone(), branch.clone());
                        if session_ws_seen.get(&key) != Some(&val) {
                            session_ws_seen.insert(key, val);
                            ws_sessions.push(crate::workspace::SessionWorkspaceUpsert {
                                client: client.to_owned(),
                                session_id: row.id.clone(),
                                cwd_hash: hash,
                                git_branch: branch,
                            });
                        }
                    }
                }
            }
            if workspace_seen.len() > 2048 {
                workspace_seen.clear();
            }
            if session_ws_seen.len() > 4096 {
                session_ws_seen.clear();
            }
            if (!ws_upserts.is_empty() || !ws_sessions.is_empty())
                && let Err(e) = db.lock().unwrap().upsert_workspace_identities(
                    &ws_upserts,
                    &ws_sessions,
                    now_ms,
                )
            {
                eprintln!("workspace identity persistence: {e}");
            }
            for (source, group) in found {
                if !group.present
                    && (!known.contains(source) || group.partial || orca_partial(orca.as_ref()))
                {
                    continue;
                }
                known.insert(source);
                let online = group.present && !(group.failed && group.rows.is_empty());
                let evidence = if group.abtop {
                    EVIDENCE_LOCAL_AUTO_HELPER
                } else {
                    match source {
                        "Hermes" => EVIDENCE_LOCAL_AUTO_GATEWAY_ORCA,
                        "Codex" => EVIDENCE_LOCAL_AUTO_CODEX_ORCA,
                        "Antigravity" => EVIDENCE_LOCAL_AUTO_ANTIGRAVITY_ORCA,
                        _ => EVIDENCE_LOCAL_AUTO,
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
                let state = if group.failed {
                    crate::DiscoveryState::Error
                } else if group.partial || (cfg!(windows) && group.present && group.rows.is_empty())
                {
                    crate::DiscoveryState::Partial
                } else if !group.present || group.rows.is_empty() {
                    crate::DiscoveryState::Idle
                } else {
                    crate::DiscoveryState::Observing
                };
                let report = Inventory {
                    source: source.into(),
                    observer: "local-discovery".into(),
                    service: format!("{source}{AUTO_DISCOVERED_SERVICE_SUFFIX}"),
                    evidence: evidence.into(),
                    epoch,
                    complete: !group.partial,
                    rows: online.then(|| group.rows.into_values().collect()),
                };
                let recorded = {
                    let mut store = db.lock().unwrap();
                    match store.discovery_inventory(&report, Some(state)) {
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
            if let Some(Ok(listed)) = orca.as_ref()
                && let Err(e) = reconcile_orca_done(&db, listed, orca_domain.as_deref())
            {
                eprintln!("Orca recovery: {e}");
            }
            let homes = active_codex_homes;
            let agy = active_agy_homes;
            if force_recovery {
                let (done_tx, done_rx) = mpsc::sync_channel(1);
                let job = RecoveryJob {
                    codex_homes: homes,
                    agy_homes: agy,
                    domain_db: domain_db.clone(),
                    run_recovery: true,
                    forced: true,
                    done: Some(done_tx),
                };
                match recover_tx.try_send(job) {
                    Ok(()) => {
                        if done_rx.recv_timeout(Duration::from_secs(2)).is_err() {
                            continue;
                        }
                    }
                    Err(mpsc::TrySendError::Full(job)) => {
                        let mut direct_cache = Cache::default();
                        if let Err(e) = recover_offline(
                            &db,
                            &mut direct_cache,
                            &job.codex_homes,
                            &job.agy_homes,
                            job.domain_db.as_deref(),
                        ) {
                            eprintln!("Offline recovery: {e}");
                        }
                        let mut direct_indexer = crate::tool_indexer::ToolIndexer::default();
                        direct_indexer.index_sessions(
                            &db,
                            &mut direct_cache,
                            &job.codex_homes,
                            &job.agy_homes,
                            true,
                        );
                    }
                    Err(mpsc::TrySendError::Disconnected(_)) => continue,
                }
                next_recovery = Instant::now() + Duration::from_secs(30);
            } else {
                // A slow provider log should not delay live discovery or its lease renewals.
                let _ = recover_tx.try_send(RecoveryJob {
                    codex_homes: homes,
                    agy_homes: agy,
                    domain_db: domain_db.clone(),
                    run_recovery,
                    forced: false,
                    done: None,
                });
                if run_recovery {
                    next_recovery = Instant::now() + Duration::from_secs(30);
                }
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

    #[cfg(unix)]
    #[test]
    fn summary_subprocess_is_excluded_after_environment_refresh() {
        use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, UpdateKind};
        // A system binary such as /bin/sleep may have its environment
        // hidden by macOS. Run a private copy of this test as a CLI child.
        if std::env::var_os("AITM_SUMMARY_CHILD").is_some() {
            std::thread::sleep(std::time::Duration::from_secs(5));
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let cli = tmp.path().join("codex");
        std::fs::copy(std::env::current_exe().unwrap(), &cli).unwrap();
        let mut child = Command::new(cli)
            .args([
                "--exact",
                "discovery::tests::summary_subprocess_is_excluded_after_environment_refresh",
            ])
            .env_clear()
            .env("AITM_SUMMARY_CHILD", "1")
            .env("HOME", tmp.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(120));
        let pid = Pid::from_u32(child.id());
        let mut sys = System::new();
        sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            false,
            ProcessRefreshKind::nothing().with_environ(UpdateKind::Always),
        );
        let _ = child.kill();
        let _ = child.wait();
        let process = sys.process(pid).unwrap();
        assert!(summary_child(process));
        assert_eq!(application(process), None);
    }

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
            native_login: false,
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
            None,
            &ProviderHomes::default(),
        );
        assert!(!groups.contains_key("Hermes"));
        assert!(!hermes_model_probe(
            &std::env::temp_dir()
                .join("projects/acp-listing-sessions/hermes/run-example")
                .to_string_lossy()
        ));
    }

    #[test]
    fn local_conversations_do_not_require_a_summary_login() {
        use crate::conversation::{Query, Source};
        use std::sync::atomic::AtomicBool;

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let id = Uuid::new_v4().to_string();
        let rollout = home.join("sessions").join(format!("rollout-{id}.jsonl"));
        let transcript = home.join("projects/demo").join(format!("{id}.jsonl"));
        std::fs::create_dir_all(rollout.parent().unwrap()).unwrap();
        std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
        let db = Connection::open(home.join("state_5.sqlite")).unwrap();
        db.execute_batch("CREATE TABLE threads(id TEXT PRIMARY KEY, rollout_path TEXT, cwd TEXT, model TEXT, git_branch TEXT, tokens_used INTEGER, archived INTEGER, model_provider TEXT)").unwrap();
        db.execute(
            "INSERT INTO threads VALUES(?,?,'/demo','model',NULL,0,0,'openai')",
            rusqlite::params![id, rollout.to_str().unwrap()],
        )
        .unwrap();
        let meta = serde_json::json!({"type":"session_meta","payload":{"id":id,"model_provider":"openai"}});
        let reply = serde_json::json!({"type":"response_item","payload":{"type":"message","role":"assistant","phase":"final_answer","content":[{"type":"output_text","text":"Ready"}]}});
        std::fs::write(&rollout, format!("{meta}\n{reply}\n")).unwrap();
        let answer = serde_json::json!({"sessionId":id,"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"Ready"}]}});
        std::fs::write(&transcript, format!("{answer}\n")).unwrap();

        for source in ["Codex", "Claude Code"] {
            let candidate = Candidate {
                source,
                pid: 43,
                start: 17,
                managed: None,
                home: Some(home.clone()),
                native_login: false,
                session_roots: vec![],
                gateway: false,
                session: None,
                cwd: Some("/demo".into()),
                children: vec![],
            };
            let groups = collect(
                &[candidate],
                None,
                &Ok(BTreeMap::from([(43, BTreeSet::from([id.clone()]))])),
                &mut Cache::default(),
                None,
                &mut Default::default(),
                None,
                &ProviderHomes::default(),
            );
            let session = Session {
                source: source.into(),
                id: id.clone(),
                local: groups[source].rows[&id].details.clone(),
                observers: BTreeMap::from([("local-discovery".into(), true)]),
                ..Default::default()
            };
            let session: Session =
                serde_json::from_slice(&serde_json::to_vec(&session).unwrap()).unwrap();
            assert!(session.local.as_ref().unwrap().summary_profile.is_none());
            let reader =
                Source::new(&session).expect("live local transcript without summary login");
            let page = reader.page(Query::Latest, &AtomicBool::new(false)).unwrap();
            assert_eq!(page.entries.iter().filter(|e| e.speech()).count(), 1);
        }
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
            native_login: false,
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
                updated_at: None,
            }],
        });
        let groups = collect(
            &[candidate],
            Some(&listing),
            &Ok(BTreeMap::new()),
            &mut Cache::default(),
            None,
            &mut OrcaSessions::new(),
            None,
            &ProviderHomes::default(),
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
                    updated_at: None,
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
                None,
                &ProviderHomes::default(),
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
            native_login: false,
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
            None,
            &ProviderHomes::default(),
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

    #[test]
    fn orca_done_recovers_direct_and_aliased_sessions_after_restart_without_orca_seen() {
        let now = Utc::now();
        let started = now - Duration::seconds(60);
        let stale_done = started - Duration::seconds(5);
        let fresh_done = now - Duration::seconds(10);

        let direct_id = "040e82f1-453b-4363-b3ba-4cce8b382875";
        let alias_host = "401872d5-1fd0-499e-a7b2-23a93b926db5";
        let alias_native = "31bfba91-7355-4116-a543-c48daaf23d3f";
        let unknown_id = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";

        let db = Mutex::new(Store::open(Path::new(":memory:")).unwrap());
        {
            let mut store = db.lock().unwrap();
            let ev = |seq, sid: &str, at| Event {
                schema_version: 1,
                event_id: format!("orca-rec-{sid}-{seq}"),
                source_id: "Antigravity".into(),
                session_id: sid.into(),
                observer_id: "local-discovery".into(),
                epoch: 1,
                seq,
                observed_at: at,
                request_id: String::new(),
                run_id: String::new(),
                call_id: String::new(),
                evidence: "fixture".into(),
                change: Change::AgentState {
                    state: AgentState::Working,
                },
            };
            store.ingest(&ev(1, direct_id, started)).unwrap();
            store.ingest(&ev(2, alias_native, started)).unwrap();
            store
                .reconcile_discovery_alias("Antigravity", alias_host, alias_native)
                .unwrap();
            // Simulate daemon restart disconnecting all live observers.
            for id in [direct_id, alias_native] {
                let active = store.session("Antigravity", id).unwrap();
                store
                    .disconnect(&active, "local-discovery", "수집기 재시작")
                    .unwrap();
            }
        }

        // Older updatedAt must NOT recover either session.
        let stale_listing = Listing {
            truncated: false,
            agents: vec![
                OrcaRow {
                    orca_session_id: Some(direct_id.into()),
                    agent: Some("antigravity".into()),
                    state: Some(AgentState::Done),
                    workspace: Some("repo".into()),
                    updated_at: Some(stale_done.timestamp_millis()),
                },
                OrcaRow {
                    orca_session_id: Some(alias_host.into()),
                    agent: Some("antigravity".into()),
                    state: Some(AgentState::Done),
                    workspace: Some("repo".into()),
                    updated_at: Some(stale_done.timestamp_millis()),
                },
                OrcaRow {
                    orca_session_id: Some(unknown_id.into()),
                    agent: Some("antigravity".into()),
                    state: Some(AgentState::Done),
                    workspace: Some("other".into()),
                    updated_at: Some(fresh_done.timestamp_millis()),
                },
            ],
        };
        reconcile_orca_done(&db, &stale_listing, None).unwrap();
        {
            let store = db.lock().unwrap();
            assert!(
                store
                    .session("Antigravity", direct_id)
                    .unwrap()
                    .observation_lost()
            );
            assert!(
                store
                    .session("Antigravity", alias_native)
                    .unwrap()
                    .observation_lost()
            );
            // Unknown Done row must never be imported.
            assert!(
                store
                    .session("Antigravity", unknown_id)
                    .unwrap()
                    .id
                    .is_empty()
            );
        }

        // Newer updatedAt reconciles both direct and aliased sessions even with empty orca_seen.
        let fresh_listing = Listing {
            truncated: false,
            agents: vec![
                OrcaRow {
                    orca_session_id: Some(direct_id.into()),
                    agent: Some("antigravity".into()),
                    state: Some(AgentState::Done),
                    workspace: Some("repo".into()),
                    updated_at: Some(fresh_done.timestamp_millis()),
                },
                OrcaRow {
                    orca_session_id: Some(alias_host.into()),
                    agent: Some("antigravity".into()),
                    state: Some(AgentState::Done),
                    workspace: Some("repo".into()),
                    updated_at: Some(fresh_done.timestamp_millis()),
                },
            ],
        };
        reconcile_orca_done(&db, &fresh_listing, None).unwrap();
        reconcile_orca_done(&db, &fresh_listing, None).unwrap();

        let store = db.lock().unwrap();
        for id in [direct_id, alias_native] {
            let s = store.session("Antigravity", id).unwrap();
            assert!(!s.observation_lost());
            assert!(!s.connected());
            assert_eq!(s.phase(), Phase::Inactive);
            assert_eq!(
                s.activity_marks().map(|(_, m)| m.phase).collect::<Vec<_>>(),
                [Phase::Active, Phase::Gap, Phase::Inactive]
            );
            assert_eq!(
                s.marks.last().unwrap().evidence,
                "Orca 상태 목록에서 완료 확인"
            );
        }
    }

    #[test]
    fn antigravity_offline_recovery_respects_status_timestamp_killed_and_preserves_gap() {
        let dir = std::env::temp_dir().join(format!("aitm-agy-rec-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("conversation_summaries.db");
        let native = Connection::open(&db_path).unwrap();
        native
            .execute_batch(
                "CREATE TABLE conversation_summaries(
                    conversation_id TEXT PRIMARY KEY,
                    status TEXT NOT NULL,
                    killed NUMERIC NOT NULL DEFAULT 0,
                    last_modified_time DATETIME NOT NULL
                );",
            )
            .unwrap();

        let now = Utc::now();
        let started = now - Duration::seconds(40);
        let older = started - Duration::seconds(10);
        let finished = now - Duration::seconds(5);

        let id_idle = "31bfba91-7355-4116-a543-c48daaf23d3f";
        let id_running = "b06325d9-46ba-4ee5-a039-f8391398626f";
        let id_killed = "47d8e35f-05be-4b35-9b09-5d34e3ba0474";

        let db = Mutex::new(Store::open(Path::new(":memory:")).unwrap());
        {
            let mut store = db.lock().unwrap();
            for (seq, sid) in [(1, id_idle), (2, id_running), (3, id_killed)] {
                store
                    .ingest(&Event {
                        schema_version: 1,
                        event_id: format!("agy-{seq}"),
                        source_id: "Antigravity".into(),
                        session_id: sid.into(),
                        observer_id: "local-discovery".into(),
                        epoch: 1,
                        seq,
                        observed_at: started,
                        request_id: String::new(),
                        run_id: String::new(),
                        call_id: String::new(),
                        evidence: "fixture".into(),
                        change: Change::AgentState {
                            state: AgentState::Working,
                        },
                    })
                    .unwrap();
                let s = store.session("Antigravity", sid).unwrap();
                store
                    .disconnect(&s, "local-discovery", "수집기 재시작")
                    .unwrap();
            }
        }

        // Insert older IDLE for id_idle, RUNNING for id_running, killed=1 for id_killed.
        native
            .execute(
                "INSERT INTO conversation_summaries VALUES (?1, 'CASCADE_RUN_STATUS_IDLE', 0, ?2)",
                rusqlite::params![
                    id_idle,
                    older.format("%Y-%m-%d %H:%M:%S%.6f+00:00").to_string()
                ],
            )
            .unwrap();
        native
            .execute(
                "INSERT INTO conversation_summaries VALUES (?1, 'CASCADE_RUN_STATUS_RUNNING', 0, ?2)",
                rusqlite::params![
                    id_running,
                    finished
                        .format("%Y-%m-%d %H:%M:%S%.6f+00:00")
                        .to_string()
                ],
            )
            .unwrap();
        native
            .execute(
                "INSERT INTO conversation_summaries VALUES (?1, 'CASCADE_RUN_STATUS_RUNNING', 1, '0001-01-01 00:00:00+00:00')",
                rusqlite::params![id_killed],
            )
            .unwrap();

        let homes = [dir.clone()];
        let mut cache = Cache::default();
        recover_antigravity(&db, &mut cache, &homes).unwrap();
        {
            let store = db.lock().unwrap();
            // Older IDLE must NOT recover.
            assert!(
                store
                    .session("Antigravity", id_idle)
                    .unwrap()
                    .observation_lost()
            );
            // Still RUNNING must NOT recover.
            assert!(
                store
                    .session("Antigravity", id_running)
                    .unwrap()
                    .observation_lost()
            );
            // Legacy undated kill flags cannot be attributed to the current turn.
            assert!(
                store
                    .session("Antigravity", id_killed)
                    .unwrap()
                    .has_unacknowledged_issue()
            );
        }

        // Update id_idle to newer IDLE timestamp -> recovers cleanly.
        native
            .execute(
                "UPDATE conversation_summaries SET last_modified_time=?2 WHERE conversation_id=?1",
                rusqlite::params![
                    id_idle,
                    finished.format("%Y-%m-%d %H:%M:%S%.6f+00:00").to_string()
                ],
            )
            .unwrap();
        native
            .execute(
                "UPDATE conversation_summaries SET last_modified_time=?2 WHERE conversation_id=?1",
                rusqlite::params![
                    id_killed,
                    finished.format("%Y-%m-%d %H:%M:%S%.6f+00:00").to_string()
                ],
            )
            .unwrap();
        cache.clear();
        recover_antigravity(&db, &mut cache, &homes).unwrap();
        recover_antigravity(&db, &mut cache, &homes).unwrap();
        {
            let store = db.lock().unwrap();
            // A dated kill record proves interruption while preserving the gap.
            let killed = store.session("Antigravity", id_killed).unwrap();
            assert!(!killed.observation_lost());
            assert!(!killed.connected());
            assert_eq!(killed.phase(), Phase::Interrupted);
            assert_eq!(
                killed
                    .activity_marks()
                    .map(|(_, m)| m.phase)
                    .collect::<Vec<_>>(),
                [Phase::Active, Phase::Gap, Phase::Interrupted]
            );
            let recovered = store.session("Antigravity", id_idle).unwrap();
            assert!(!recovered.observation_lost());
            assert!(!recovered.connected());
            assert!(!recovered.unread());
            assert!(!recovered.has_unacknowledged_issue());
            assert_eq!(recovered.recovered_outcome, None);
            assert_eq!(recovered.phase(), Phase::Inactive);
            assert_eq!(
                recovered
                    .activity_marks()
                    .map(|(_, m)| m.phase)
                    .collect::<Vec<_>>(),
                [Phase::Active, Phase::Gap, Phase::Inactive]
            );
            assert_eq!(
                recovered.marks.last().unwrap().at,
                finished.timestamp_millis()
            );
        }

        // A proof fetched before a new turn cannot be applied afterwards. An
        // actual execution failure also survives attempts to apply idle.
        {
            let mut store = db.lock().unwrap();
            let current = Utc::now();
            let mut event = Event {
                schema_version: 1,
                event_id: "new-turn".into(),
                source_id: "Antigravity".into(),
                session_id: id_idle.into(),
                observer_id: "local-discovery".into(),
                epoch: 2,
                seq: 1,
                observed_at: current,
                request_id: String::new(),
                run_id: String::new(),
                call_id: String::new(),
                evidence: "fixture".into(),
                change: Change::AgentState {
                    state: AgentState::Working,
                },
            };
            store.ingest(&event).unwrap();
            let session = store.session("Antigravity", id_idle).unwrap();
            store
                .disconnect(&session, "local-discovery", "fixture")
                .unwrap();
            for at in [None, Some(finished.timestamp_millis())] {
                assert!(
                    !store
                        .recover_antigravity_turn(id_idle, AntigravityTurnEnd { at, killed: false })
                        .unwrap()
                );
                assert!(
                    store
                        .session("Antigravity", id_idle)
                        .unwrap()
                        .has_unacknowledged_issue()
                );
            }
            event.event_id = "failed-turn".into();
            event.seq = 3;
            event.run_id = "actual-run".into();
            event.request_id = "request".into();
            event.change = Change::Ended {
                outcome: crate::Outcome::Failed,
            };
            store.ingest(&event).unwrap();
            assert!(
                !store
                    .recover_antigravity_turn(
                        id_idle,
                        AntigravityTurnEnd {
                            at: Some(current.timestamp_millis()),
                            killed: false
                        }
                    )
                    .unwrap()
            );
            assert_eq!(
                store.session("Antigravity", id_idle).unwrap().phase(),
                Phase::Failed
            );
        }
        drop(native);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn orca_domain_deduplicates_shared_provider_and_recovers_closed_and_unaliased_sessions() {
        let dir = std::env::temp_dir().join(format!("aitm-domain-e2e-{}", Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("codex/sessions")).unwrap();
        let domain_path = dir.join("agent-session-domain.db");
        let now = Utc::now();
        let started = now - Duration::seconds(60);
        let finished = now - Duration::seconds(10);

        let orca_agy_1 = "e909dc65-7e04-47a5-9c14-5247432a84e1";
        let native_agy_1 = "47d8e35f-05be-4b35-9b09-5d34e3ba0474";
        let orca_agy_2 = "0d734bf9-02c0-4b44-ad8c-2da1c06c079c";
        let native_agy_2 = "98388975-71f8-4ae1-965b-d7776f550e82";
        let orca_codex = "077a4570-df5e-4e97-9352-117847466cb7";
        let native_codex = "01a23067-6e2f-7a92-886a-e84b5c8c36e1";
        let closed_orca_only = "58d862c6-a94a-4b29-9ed7-102000d3b6a6";

        let rollout = dir.join("codex/sessions/rollout.jsonl");
        std::fs::write(
            &rollout,
            format!(
                "{}\n{}\n",
                serde_json::json!({"timestamp": started, "type": "event_msg", "payload": {"type": "task_started"}}),
                serde_json::json!({"timestamp": finished, "type": "event_msg", "payload": {"type": "task_complete"}})
            ),
        )
        .unwrap();
        {
            let codex_db = Connection::open(dir.join("codex/state_5.sqlite")).unwrap();
            codex_db
                .execute_batch(
                    "CREATE TABLE threads (id TEXT PRIMARY KEY, rollout_path TEXT, cwd TEXT, model TEXT, git_branch TEXT, tokens_used INTEGER)",
                )
                .unwrap();
            codex_db
                .execute(
                    "INSERT INTO threads VALUES (?1, ?2, '/project', NULL, NULL, NULL)",
                    rusqlite::params![native_codex, rollout.to_str().unwrap()],
                )
                .unwrap();
        }
        {
            let dom_db = Connection::open(&domain_path).unwrap();
            dom_db
                .execute_batch(
                    "CREATE TABLE agent_session_records (
                        session_id TEXT PRIMARY KEY,
                        record_json TEXT NOT NULL,
                        adopted_native_id TEXT GENERATED ALWAYS AS (
                            CASE WHEN json_valid(record_json) THEN COALESCE(
                                json_extract(record_json,'$.providerHandleChain[#-1].handle.nativeId'),
                                json_extract(record_json,'$.providerHandleChain[#-1].handle.sessionId'),
                                json_extract(record_json,'$.providerHandleChain[#-1].handle.threadId')
                            ) END
                        ) VIRTUAL
                    );",
                )
                .unwrap();
            for (sid, provider, native_id) in [
                (orca_agy_1, "antigravity", Some(native_agy_1)),
                (orca_agy_2, "antigravity", Some(native_agy_2)),
                (orca_codex, "codex", Some(native_codex)),
                (closed_orca_only, "antigravity", None),
            ] {
                let mut obj = serde_json::json!({
                    "provider": provider,
                    "lastTurn": {
                        "state": "settled",
                        "outcome": "success",
                        "at": finished.timestamp_millis()
                    }
                });
                if let Some(nid) = native_id {
                    obj["providerHandleChain"] = serde_json::json!([{"handle": {"nativeId": nid}}]);
                }
                dom_db
                    .execute(
                        "INSERT INTO agent_session_records(session_id, record_json) VALUES(?1, ?2)",
                        rusqlite::params![sid, obj.to_string()],
                    )
                    .unwrap();
            }
        }

        let mut cache = Cache::default();
        let domain = cache.orca_domain(&domain_path).unwrap();

        // 1. Live collect(): shared-provider `agy acp` (managed = None) with 2 open conversations
        // links BOTH native IDs to their Orca IDs and emits ZERO duplicate Orca-UUID rows.
        let shared_candidate = Candidate {
            source: "Antigravity",
            pid: 99,
            start: 123,
            managed: None,
            home: None,
            native_login: false,
            session_roots: vec![],
            gateway: false,
            session: None,
            cwd: Some("/Users/dev".into()),
            children: vec![],
        };
        let files = Ok(BTreeMap::from([(
            99u32,
            BTreeSet::from([native_agy_1.to_owned(), native_agy_2.to_owned()]),
        )]));
        let listing = Ok(Listing {
            truncated: false,
            agents: vec![
                OrcaRow {
                    orca_session_id: Some(orca_agy_1.into()),
                    agent: Some("antigravity".into()),
                    state: Some(AgentState::Working),
                    workspace: Some("AI TaskManager 봇".into()),
                    updated_at: Some(now.timestamp_millis()),
                },
                OrcaRow {
                    orca_session_id: Some(orca_agy_2.into()),
                    agent: Some("antigravity".into()),
                    state: Some(AgentState::Working),
                    workspace: Some("perf-optimization".into()),
                    updated_at: Some(now.timestamp_millis()),
                },
            ],
        });
        let groups = collect(
            &[shared_candidate],
            Some(&listing),
            &files,
            &mut cache,
            None,
            &mut OrcaSessions::new(),
            Some(domain.as_ref()),
            &ProviderHomes::default(),
        );
        let agy_rows = &groups["Antigravity"].rows;
        assert_eq!(agy_rows.len(), 2);
        assert_eq!(agy_rows[native_agy_1].orca_id.as_deref(), Some(orca_agy_1));
        assert_eq!(agy_rows[native_agy_2].orca_id.as_deref(), Some(orca_agy_2));
        assert!(!agy_rows.contains_key(orca_agy_1));
        assert!(!agy_rows.contains_key(orca_agy_2));

        // 2. Offline recovery:
        //    - Duplicate historical Orca Antigravity row merges into its already-Done native twin
        //    - Unaliased Orca Codex row renames to native Codex thread and recovers via rollout
        //    - Closed-tab Orca-only row recovers via authoritative lastTurn
        let db = Mutex::new(Store::open(Path::new(":memory:")).unwrap());
        {
            let mut store = db.lock().unwrap();
            let make_ev = |seq, src: &str, sid: &str, at, state| Event {
                schema_version: 1,
                event_id: format!("dom-off-{seq}"),
                source_id: src.into(),
                session_id: sid.into(),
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
            // Native twin is already Done, duplicate host row is observation_lost.
            store
                .ingest(&make_ev(
                    1,
                    "Antigravity",
                    native_agy_2,
                    started,
                    AgentState::Working,
                ))
                .unwrap();
            store
                .ingest(&make_ev(
                    2,
                    "Antigravity",
                    native_agy_2,
                    finished,
                    AgentState::Done,
                ))
                .unwrap();
            let done_native = store.session("Antigravity", native_agy_2).unwrap();
            store
                .disconnect(&done_native, "local-discovery", "수집기 재시작")
                .unwrap();

            for (seq, src, sid) in [
                (3, "Antigravity", orca_agy_2),
                (4, "Codex", orca_codex),
                (5, "Antigravity", closed_orca_only),
            ] {
                store
                    .ingest(&make_ev(seq, src, sid, started, AgentState::Working))
                    .unwrap();
                let s = store.session(src, sid).unwrap();
                store
                    .disconnect(&s, "local-discovery", "수집기 재시작")
                    .unwrap();
            }
        }

        recover_offline(
            &db,
            &mut cache,
            &[dir.join("codex")],
            &[],
            Some(&domain_path),
        )
        .unwrap();

        let store = db.lock().unwrap();
        // Duplicate host row deleted & merged into Done native twin.
        assert!(
            store
                .session("Antigravity", orca_agy_2)
                .unwrap()
                .id
                .is_empty()
        );
        let merged_agy = store.session("Antigravity", native_agy_2).unwrap();
        assert!(!merged_agy.observation_lost());
        assert_eq!(merged_agy.phase(), Phase::Inactive);

        // Unaliased Orca Codex row renamed to native Codex thread & recovered via rollout!
        assert!(store.session("Codex", orca_codex).unwrap().id.is_empty());
        let recovered_codex = store.session("Codex", native_codex).unwrap();
        assert!(!recovered_codex.observation_lost());
        assert_eq!(recovered_codex.phase(), Phase::Completed);
        assert!(
            recovered_codex
                .marks
                .iter()
                .any(|m| m.evidence.contains("Codex 로컬 기록"))
        );

        // Closed-tab Orca-only row recovered via domain lastTurn while preserving Gap mark!
        let recovered_closed = store.session("Antigravity", closed_orca_only).unwrap();
        assert!(!recovered_closed.observation_lost());
        assert_eq!(recovered_closed.phase(), Phase::Completed);
        assert_eq!(
            recovered_closed
                .activity_marks()
                .map(|(_, m)| m.phase)
                .collect::<Vec<_>>(),
            [Phase::Active, Phase::Gap, Phase::Completed]
        );
        assert!(
            recovered_closed
                .marks
                .last()
                .unwrap()
                .evidence
                .contains("Orca 세션 기록")
        );

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn antigravity_home_from_args_resolves_orca_app_data_dir_and_normalizes() {
        let home = std::env::temp_dir().join("aitm-home-user");
        let gemini_dir = home.join(".gemini");
        let args: Vec<OsString> = vec![
            "agy".into(),
            "acp".into(),
            "--dangerously-skip-permissions".into(),
            "--gemini-dir".into(),
            gemini_dir.clone().into_os_string(),
            "--app-data-dir".into(),
            "../Library/Application Support/orca/agy-sessions/0b3bb7c1".into(),
        ];
        let resolved = antigravity_home_from_args(&args, None, Some(&home), None).unwrap();
        assert_eq!(
            resolved,
            normalize_path(&home.join("Library/Application Support/orca/agy-sessions/0b3bb7c1"))
        );

        let abs_dir = home.join("custom-agy");
        let eq_args: Vec<OsString> = vec![
            "agy".into(),
            "acp".into(),
            format!("--app_data_dir={}", abs_dir.display()).into(),
        ];
        assert_eq!(
            antigravity_home_from_args(&eq_args, None, Some(&home), None),
            Some(normalize_path(&abs_dir))
        );

        let default_args: Vec<OsString> = vec!["agy".into()];
        assert_eq!(
            antigravity_home_from_args(&default_args, None, Some(&home), None),
            Some(normalize_path(&gemini_dir.join("antigravity-cli")))
        );
    }

    #[test]
    fn collect_hydrates_orca_only_antigravity_and_ide_extension_telemetry() {
        let dir = std::env::temp_dir().join(format!("aitm-agy-collect-{}", Uuid::new_v4()));
        let orca_agy_home = dir.join("orca-agy-home");
        let ext_home = dir.join("ext-home");
        std::fs::create_dir_all(orca_agy_home.join("conversations")).unwrap();
        std::fs::create_dir_all(ext_home.join("conversations")).unwrap();

        let orca_id = Uuid::new_v4().to_string();
        let native_id = Uuid::new_v4().to_string();
        let ext_id = Uuid::new_v4().to_string();

        // Build minimal valid Antigravity gen_metadata protobuf with usage, context window (512000),
        // TTFT (2s), streaming_duration (2s), output (200) -> 50 tok/s, context=10_000/512_000.
        // Encoded manually via prost::encoding or raw wire bytes matching telemetry::Generation.
        let write_conv = |db_path: &Path| {
            let db = rusqlite::Connection::open(db_path).unwrap();
            db.execute_batch(
                "CREATE TABLE gen_metadata(idx INTEGER, data BLOB);
                 CREATE TABLE steps(idx INTEGER PRIMARY KEY, step_type INTEGER, step_format INTEGER, step_payload BLOB);",
            )
            .unwrap();
            // Hand-assembled valid Generation proto:
            // chat(1) { usage(4){input(2)=4000, output(3)=200, cached(5)=6000, response_id(11)='r1'},
            //   context_budget(9){window(10){used(1)=10000, max(4)=512000}},
            //   ttft(11){seconds(1)=2}, streaming(12){seconds(1)=2}, model(19)='gemini-4-neon' }
            let mut usage = Vec::new();
            prost::encoding::uint64::encode(2, &4000, &mut usage);
            prost::encoding::uint64::encode(3, &200, &mut usage);
            prost::encoding::uint64::encode(5, &6000, &mut usage);
            prost::encoding::string::encode(11, &"r1".to_owned(), &mut usage);

            let mut win = Vec::new();
            prost::encoding::uint64::encode(1, &10000, &mut win);
            prost::encoding::uint64::encode(4, &512_000, &mut win);
            let mut budget = Vec::new();
            prost::encoding::bytes::encode(10, &win, &mut budget);

            let mut dur = Vec::new();
            prost::encoding::int64::encode(1, &2, &mut dur);

            let mut chat = Vec::new();
            prost::encoding::bytes::encode(4, &usage, &mut chat);
            prost::encoding::bytes::encode(9, &budget, &mut chat);
            prost::encoding::bytes::encode(11, &dur, &mut chat);
            prost::encoding::bytes::encode(12, &dur, &mut chat);
            prost::encoding::string::encode(19, &"gemini-4-neon".to_owned(), &mut chat);

            let mut gen_blob = Vec::new();
            prost::encoding::bytes::encode(1, &chat, &mut gen_blob);
            db.execute("INSERT INTO gen_metadata VALUES(0, ?1)", [&gen_blob])
                .unwrap();
        };

        write_conv(
            &orca_agy_home
                .join("conversations")
                .join(format!("{native_id}.db")),
        );
        write_conv(&ext_home.join("conversations").join(format!("{ext_id}.db")));

        let domain_path = dir.join("agent-session-domain.db");
        {
            let db = rusqlite::Connection::open(&domain_path).unwrap();
            db.execute(
                "CREATE TABLE agent_session_records (session_id TEXT PRIMARY KEY, adopted_native_id TEXT, record_json TEXT NOT NULL)",
                [],
            )
            .unwrap();
            let rec = serde_json::json!({"provider": "antigravity"}).to_string();
            db.execute(
                "INSERT INTO agent_session_records VALUES(?1, ?2, ?3)",
                rusqlite::params![orca_id, native_id, rec],
            )
            .unwrap();
        }
        let mut cache = Cache::default();
        let domain = cache.orca_domain(&domain_path).unwrap();

        let ext_candidate = Candidate {
            source: "Antigravity IDE Extension",
            pid: 55,
            start: 100,
            managed: None,
            home: Some(ext_home.clone()),
            native_login: false,
            session_roots: vec![],
            gateway: false,
            session: None,
            cwd: Some("/workspace".into()),
            children: vec![],
        };
        let files = Ok(BTreeMap::from([(55u32, BTreeSet::from([ext_id.clone()]))]));
        let listing = Ok(Listing {
            truncated: false,
            agents: vec![OrcaRow {
                orca_session_id: Some(orca_id.clone()),
                agent: Some("antigravity".into()),
                state: Some(AgentState::Working),
                workspace: Some("/workspace".into()),
                updated_at: Some(chrono::Utc::now().timestamp_millis()),
            }],
        });

        let groups = collect(
            &[ext_candidate],
            Some(&listing),
            &files,
            &mut cache,
            None,
            &mut OrcaSessions::new(),
            Some(domain.as_ref()),
            &ProviderHomes {
                antigravity: std::slice::from_ref(&orca_agy_home),
                ..Default::default()
            },
        );

        let agy_row = &groups["Antigravity"].rows[&native_id];
        let agy_d = agy_row.details.as_ref().unwrap();
        assert_eq!(
            agy_d.antigravity_home.as_deref(),
            Some(orca_agy_home.as_path())
        );
        assert_eq!(agy_d.model.as_deref(), Some("gemini-4-neon"));
        assert_eq!(agy_d.context, Some(10_000));
        assert_eq!(agy_d.limit, Some(512_000));
        assert!((agy_d.output_rate.unwrap() - 50.0).abs() < 1e-6);

        let ext_row = &groups["Antigravity IDE Extension"].rows[&ext_id];
        let ext_d = ext_row.details.as_ref().unwrap();
        assert_eq!(ext_d.antigravity_home.as_deref(), Some(ext_home.as_path()));
        assert_eq!(ext_d.context, Some(10_000));
        assert_eq!(ext_d.limit, Some(512_000));
        assert!((ext_d.output_rate.unwrap() - 50.0).abs() < 1e-6);

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn collect_hydrates_orca_only_codex_opencode_and_worktree_branch_and_backfills_stored() {
        let dir = std::env::temp_dir().join(format!("aitm-orca-hydrate-{}", Uuid::new_v4()));
        let codex_home = dir.join("codex-home");
        let sessions_dir = codex_home.join("sessions/2026/12/09");
        let opencode_home = dir.join("opencode-home");
        let git_wt_dir = dir.join("repo/.git/worktrees/ws-1");
        let worktree = dir.join("workspaces/ws-1");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        std::fs::create_dir_all(&opencode_home).unwrap();
        std::fs::create_dir_all(&git_wt_dir).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(
            git_wt_dir.join("HEAD"),
            "ref: refs/heads/feat/orca-codex-hydration\n",
        )
        .unwrap();
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", git_wt_dir.display()),
        )
        .unwrap();

        let orca_codex_id = Uuid::new_v4().to_string();
        let native_codex_id = Uuid::new_v4().to_string();
        let orca_oc_id = Uuid::new_v4().to_string();
        let native_oc_id = "ses_opencode_123";

        let rollout = sessions_dir.join(format!("rollout-{native_codex_id}.jsonl"));
        std::fs::write(
            &rollout,
            concat!(
                "{\"timestamp\":\"2026-12-09T10:00:01Z\",\"type\":\"turn_context\",\"payload\":{\"model\":\"gpt-5.4\"}}\n",
                "{\"timestamp\":\"2026-12-09T10:00:02Z\",\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"Fix telemetry hydration\"}}\n",
                "{\"timestamp\":\"2026-12-09T10:00:03Z\",\"type\":\"response_item\",\"payload\":{\"type\":\"custom_tool_call\",\"name\":\"exec\",\"call_id\":\"c1\",\"input\":\"git status\"}}\n",
                "{\"timestamp\":\"2026-12-09T10:00:04Z\",\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"info\":{\"total_token_usage\":{\"input_tokens\":9000,\"output_tokens\":350,\"cached_input_tokens\":6000,\"total_tokens\":9350},\"last_token_usage\":{\"total_tokens\":9000},\"model_context_window\":272000}}}\n",
            ),
        )
        .unwrap();
        {
            let db = rusqlite::Connection::open(codex_home.join("state_5.sqlite")).unwrap();
            db.execute_batch(
                "CREATE TABLE threads (id TEXT PRIMARY KEY, rollout_path TEXT, cwd TEXT, model TEXT, git_branch TEXT, tokens_used INTEGER);",
            )
            .unwrap();
            db.execute(
                "INSERT INTO threads VALUES(?1, ?2, ?3, ?4, NULL, ?5)",
                rusqlite::params![
                    native_codex_id,
                    rollout.to_string_lossy().as_ref(),
                    worktree.to_string_lossy().as_ref(),
                    "gpt-5.4",
                    9350i64
                ],
            )
            .unwrap();
        }
        {
            let db = rusqlite::Connection::open(opencode_home.join("opencode.db")).unwrap();
            db.execute_batch(
                "CREATE TABLE session (id TEXT PRIMARY KEY, parent_id TEXT);
                 CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, data TEXT);
                 CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT, time_created INTEGER, data TEXT);",
            )
            .unwrap();
            db.execute(
                "INSERT INTO session VALUES(?1, ?2)",
                rusqlite::params![native_oc_id, "ses_parent_001"],
            )
            .unwrap();
            db.execute(
                "INSERT INTO message VALUES('m1', ?1, 1000, '{\"role\":\"user\"}')",
                [native_oc_id],
            )
            .unwrap();
            db.execute(
                "INSERT INTO part VALUES('p1', 'm1', ?1, 1001, '{\"type\":\"text\",\"text\":\"Audit OpenCode\"}')",
                [native_oc_id],
            )
            .unwrap();
        }

        let domain_path = dir.join("agent-session-domain.db");
        {
            let db = rusqlite::Connection::open(&domain_path).unwrap();
            db.execute(
                "CREATE TABLE agent_session_records (session_id TEXT PRIMARY KEY, adopted_native_id TEXT, record_json TEXT NOT NULL)",
                [],
            )
            .unwrap();
            db.execute(
                "INSERT INTO agent_session_records VALUES(?1, ?2, ?3)",
                rusqlite::params![
                    orca_codex_id,
                    native_codex_id,
                    serde_json::json!({"provider": "codex"}).to_string()
                ],
            )
            .unwrap();
            db.execute(
                "INSERT INTO agent_session_records VALUES(?1, ?2, ?3)",
                rusqlite::params![
                    orca_oc_id,
                    native_oc_id,
                    serde_json::json!({"provider": "opencode"}).to_string()
                ],
            )
            .unwrap();
        }

        let mut cache = Cache::default();
        let domain = cache.orca_domain(&domain_path).unwrap();
        let listing = Ok(Listing {
            truncated: false,
            agents: vec![
                OrcaRow {
                    orca_session_id: Some(orca_codex_id.clone()),
                    agent: Some("codex".into()),
                    state: Some(AgentState::Working),
                    workspace: Some(worktree.to_string_lossy().into_owned()),
                    updated_at: Some(chrono::Utc::now().timestamp_millis()),
                },
                OrcaRow {
                    orca_session_id: Some(orca_oc_id.clone()),
                    agent: Some("opencode".into()),
                    state: Some(AgentState::Working),
                    workspace: Some(worktree.to_string_lossy().into_owned()),
                    updated_at: Some(chrono::Utc::now().timestamp_millis()),
                },
            ],
        });

        let groups = collect(
            &[],
            Some(&listing),
            &Ok(BTreeMap::new()),
            &mut cache,
            None,
            &mut OrcaSessions::new(),
            Some(domain.as_ref()),
            &ProviderHomes {
                codex: std::slice::from_ref(&codex_home),
                opencode: Some(opencode_home.as_path()),
                ..Default::default()
            },
        );

        let codex_row = &groups["Codex"].rows[&native_codex_id];
        let cd = codex_row.details.as_ref().unwrap();
        assert_eq!(cd.model.as_deref(), Some("gpt-5.4"));
        assert_eq!(cd.summary_profile.as_ref(), Some(&codex_home));
        assert!(cd.summary_owner_required);
        let adopted = Session {
            source: "Codex".into(),
            id: native_codex_id.clone(),
            local: Some(cd.clone()),
            observers: BTreeMap::from([("local-discovery".into(), true)]),
            ..Default::default()
        };
        let summary =
            crate::usage::subscriptions::summary::Scope::new(&adopted, crate::locale::Locale::En)
                .unwrap();
        // A legacy DB without creator information cannot authorize a listing-only route.
        assert_eq!(
            summary.inspect().err(),
            Some(crate::usage::subscriptions::summary::Issue::Profile)
        );
        assert_eq!(cd.input, Some(9000));
        assert_eq!(cd.output, Some(350));
        assert_eq!(cd.cached, Some(6000));
        assert_eq!(cd.context, Some(9000));
        assert_eq!(cd.limit, Some(272_000));
        assert_eq!(cd.codex_home.as_deref(), Some(codex_home.as_path()));
        assert_eq!(cd.branch.as_deref(), Some("feat/orca-codex-hydration"));
        assert_eq!(cd.last_operation.as_deref(), Some("도구 호출 · exec"));
        assert_eq!(
            cd.last_prompt.as_ref().map(|p| p.text.as_str()),
            Some("Fix telemetry hydration")
        );

        let oc_row = &groups["OpenCode"].rows[native_oc_id];
        let od = oc_row.details.as_ref().unwrap();
        assert_eq!(od.parent_session_id.as_deref(), Some("ses_parent_001"));
        assert_eq!(od.branch.as_deref(), Some("feat/orca-codex-hydration"));
        assert_eq!(
            od.last_prompt.as_ref().map(|p| p.text.as_str()),
            Some("Audit OpenCode")
        );

        // Stored wiped Codex session is backfilled by hydrate_stored_prompts.
        let store = Mutex::new(Store::open(Path::new(":memory:")).unwrap());
        store
            .lock()
            .unwrap()
            .inventory(&crate::inventory::Inventory {
                source: "Codex".into(),
                observer: "local-discovery".into(),
                service: "Codex · 자동 감지".into(),
                evidence: "test".into(),
                epoch: 1,
                complete: true,
                rows: Some(vec![InventoryRow {
                    id: native_codex_id.clone(),
                    orca_id: None,
                    state: Some(AgentState::Done),
                    active_runs: None,
                    label: Some("codex-wiped".into()),
                    details: None,
                }]),
            })
            .unwrap();
        let prompts = Mutex::new(crate::prompt::PromptStore::default());
        let mut hydration = HydrationState::default();
        hydrate_stored_prompts(
            &store,
            &prompts,
            &mut Cache::default(),
            std::slice::from_ref(&codex_home),
            &[],
            &mut hydration,
            false,
        );
        let backfilled = store
            .lock()
            .unwrap()
            .session("Codex", &native_codex_id)
            .unwrap();
        let bd = backfilled.local.as_ref().unwrap();
        assert_eq!(bd.model.as_deref(), Some("gpt-5.4"));
        assert_eq!(bd.input, Some(9000));
        assert_eq!(bd.context, Some(9000));
        assert_eq!(bd.limit, Some(272_000));
        assert_eq!(bd.branch.as_deref(), Some("feat/orca-codex-hydration"));
        assert_eq!(
            prompts
                .lock()
                .unwrap()
                .get("Codex", &native_codex_id)
                .map(|p| p.text),
            Some("Fix telemetry hydration".to_owned())
        );

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn provider_inspection_resolves_native_alias_fallback_home_and_freshest_terminal() {
        let dir = std::env::temp_dir().join(format!("aitm-provider-insp-{}", Uuid::new_v4()));
        let codex_home = dir.join("codex");
        let stale_home = dir.join("other-codex");
        let agy_home = dir.join("agy");
        std::fs::create_dir_all(codex_home.join("sessions")).unwrap();
        std::fs::create_dir_all(&stale_home).unwrap();
        std::fs::create_dir_all(&agy_home).unwrap();

        let orca_codex_id = "11111111-1111-4111-8111-111111111111";
        let native_codex_id = "22222222-2222-4222-8222-222222222222";
        let orca_agy_id = "33333333-3333-4333-8333-333333333333";
        let native_agy_id = "44444444-4444-4444-8444-444444444444";

        let now = Utc::now();
        let older = now - Duration::seconds(40);
        let started = now - Duration::seconds(20);
        let finished = now - Duration::seconds(5);

        // Codex rollout under native_codex_id with fresh task_complete.
        let rollout = codex_home.join("sessions/rollout.jsonl");
        std::fs::write(
            &rollout,
            format!(
                "{}\n{}\n",
                serde_json::json!({
                    "timestamp": started.to_rfc3339(),
                    "type": "event_msg",
                    "payload": {"type": "task_started"}
                }),
                serde_json::json!({
                    "timestamp": finished.to_rfc3339(),
                    "type": "event_msg",
                    "payload": {"type": "task_complete"}
                }),
            ),
        )
        .unwrap();
        let cdb = rusqlite::Connection::open(codex_home.join("state_5.sqlite")).unwrap();
        cdb.execute(
            "CREATE TABLE threads (id TEXT PRIMARY KEY, rollout_path TEXT, cwd TEXT, model TEXT, git_branch TEXT, tokens_used INTEGER)",
            [],
        )
        .unwrap();
        cdb.execute(
            "INSERT INTO threads VALUES (?1, ?2, '/project', NULL, NULL, 0)",
            rusqlite::params![native_codex_id, rollout.to_string_lossy().as_ref()],
        )
        .unwrap();

        // Antigravity summary under native_agy_id with fresh IDLE (newer than stale domain record).
        let adb = rusqlite::Connection::open(agy_home.join("conversation_summaries.db")).unwrap();
        adb.execute(
            "CREATE TABLE conversation_summaries (conversation_id TEXT PRIMARY KEY, status TEXT NOT NULL, killed NUMERIC NOT NULL DEFAULT 0, last_modified_time DATETIME NOT NULL)",
            [],
        )
        .unwrap();
        adb.execute(
            "INSERT INTO conversation_summaries VALUES (?1, 'CASCADE_RUN_STATUS_IDLE', 0, ?2)",
            rusqlite::params![
                native_agy_id,
                finished.format("%Y-%m-%d %H:%M:%S%.6f+00:00").to_string()
            ],
        )
        .unwrap();

        // Orca domain DB maps orca IDs to native IDs; Antigravity has an older stale lastTurn.
        let domain_path = dir.join("agent-session-domain.db");
        let odb = rusqlite::Connection::open(&domain_path).unwrap();
        odb.execute(
            "CREATE TABLE agent_session_records (session_id TEXT PRIMARY KEY, adopted_native_id TEXT, record_json TEXT NOT NULL)",
            [],
        )
        .unwrap();
        odb.execute(
            "INSERT INTO agent_session_records VALUES (?1, ?2, ?3)",
            rusqlite::params![
                orca_codex_id,
                native_codex_id,
                serde_json::json!({"provider": "codex"}).to_string()
            ],
        )
        .unwrap();
        odb.execute(
            "INSERT INTO agent_session_records VALUES (?1, ?2, ?3)",
            rusqlite::params![
                orca_agy_id,
                native_agy_id,
                serde_json::json!({
                    "provider": "antigravity",
                    "lastTurn": {
                        "state": "settled",
                        "outcome": "success",
                        "at": older.timestamp_millis()
                    }
                })
                .to_string()
            ],
        )
        .unwrap();

        let mut cache = Cache::default();
        let domain = cache.orca_domain(&domain_path);
        let mut inspector = ProviderInspectionCache {
            cache,
            codex_homes: vec![codex_home.clone()],
            agy_homes: vec![agy_home.clone()],
            orca_domain: domain,
            orca_available: false,
        };

        // Codex session tracked by Orca host ID with a stale local.codex_home falls back to default homes + native ID.
        let codex_session = Session {
            source: "Codex".into(),
            id: orca_codex_id.into(),
            since: started.timestamp_millis(),
            agent_state: Some(AgentState::Working),
            agent_state_at: started.timestamp_millis(),
            observers: [("local-discovery".into(), false)].into(),
            local: Some(crate::telemetry::LocalDetails {
                codex_home: Some(stale_home),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            inspector.recorded_terminal(&codex_session, &[]),
            Some((crate::Phase::Completed, finished.timestamp_millis()))
        );

        // Antigravity session tracked by Orca host ID picks fresher IDLE summary over stale domain lastTurn.
        let agy_session = Session {
            source: "Antigravity".into(),
            id: orca_agy_id.into(),
            since: started.timestamp_millis(),
            agent_state: Some(AgentState::Working),
            agent_state_at: started.timestamp_millis(),
            observers: [("local-discovery".into(), false)].into(),
            ..Default::default()
        };
        assert_eq!(
            inspector.recorded_terminal(&agy_session, &[]),
            Some((crate::Phase::Inactive, finished.timestamp_millis()))
        );
        let failure_time = finished.timestamp_millis() - 1;
        let domain = Arc::make_mut(inspector.orca_domain.as_mut().unwrap());
        domain
            .by_orca
            .get_mut("Antigravity")
            .unwrap()
            .get_mut(orca_agy_id)
            .unwrap()
            .last_turn_settled = Some(crate::telemetry::OrcaTurnEnd {
            at: failure_time,
            outcome: crate::Outcome::Failed,
        });
        assert_eq!(
            inspector.recorded_terminal(&agy_session, &[]),
            Some((crate::Phase::Failed, failure_time))
        );

        // Reconciling via native_id recovers the Codex session stored under its Orca host ID.
        let store = Mutex::new(Store::open(Path::new(":memory:")).unwrap());
        {
            let mut db = store.lock().unwrap();
            db.ingest(&Event {
                schema_version: 1,
                event_id: "codex-host-1".into(),
                source_id: "Codex".into(),
                session_id: orca_codex_id.into(),
                observer_id: "local-discovery".into(),
                epoch: 1,
                seq: 1,
                observed_at: started,
                request_id: String::new(),
                run_id: String::new(),
                call_id: String::new(),
                evidence: "fixture".into(),
                change: Change::AgentState {
                    state: AgentState::Working,
                },
            })
            .unwrap();
            let active = db.session("Codex", orca_codex_id).unwrap();
            db.disconnect(&active, "local-discovery", "fixture")
                .unwrap();
        }
        assert!(
            inspector
                .terminal_record(&codex_session, &[])
                .unwrap()
                .apply(&store, &codex_session)
                .unwrap()
        );
        let recovered = store
            .lock()
            .unwrap()
            .session("Codex", orca_codex_id)
            .unwrap();
        assert!(!recovered.observation_lost());
        assert_eq!(recovered.phase(), crate::Phase::Completed);

        drop((cdb, adb, odb));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
