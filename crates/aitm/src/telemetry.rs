//! Allowlisted local metadata. No prompt, transcript text, tool arguments or command lines enter the projection.
use crate::{Outcome, ProcessKey};
use anyhow::{Result, ensure};
use prost::Message;
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime},
};

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct LocalDetails {
    pub state: Option<crate::AgentState>,
    pub output_rate: Option<f64>,
    pub interval_ms: Option<i64>,
    pub git_added: Option<u32>,
    pub git_modified: Option<u32>,
    pub turns: Option<u32>,
    pub subagents: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<String>,
    pub process: Option<ProcessKey>,
    pub project: Option<String>,
    pub model: Option<String>,
    pub branch: Option<String>,
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cached: Option<u64>,
    pub total: Option<u64>,
    pub context: Option<u64>,
    pub limit: Option<u64>,
    pub last_operation: Option<String>,
    pub activity_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codex_home: Option<PathBuf>,
    // Process-bound profile for local reads. Never inherit this from display metadata
    // or use it to authorize a model request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_profile: Option<PathBuf>,
    // Set only by live discovery. Never inherit from sticky display metadata.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary_profile: Option<PathBuf>,
    // An adopted thread without a native process requires both owner IDs.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub summary_owner_required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub antigravity_home: Option<PathBuf>,
    // Origin time of a local provider's idle evidence. Used only while applying
    // the inventory so the collector never restamps stale records as current.
    #[serde(skip)]
    pub idle_proof_at: Option<i64>,
    #[serde(skip)]
    pub codex_turn_end: Option<CodexTurnEnd>,
    #[serde(skip)]
    pub last_prompt: Option<crate::prompt::PromptPreview>,
    // Per-generation (timestamp_ms, tps) samples supplied directly by local providers
    // such as Antigravity. Consumed by Store::apply_inventory into Session.speeds.
    #[serde(skip)]
    pub speed_samples: Vec<(i64, f64)>,
    pub quotas: Vec<Quota>,
    pub children: Vec<Child>,
    pub child_count: usize,
    pub ports: Option<Vec<u16>>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CodexTurnEnd {
    pub at: i64,
    pub outcome: Outcome,
}

pub(crate) struct CodexExecCompletion {
    pub created_at: i64,
    pub started_at: i64,
    pub ended_at: i64,
    path: PathBuf,
    stamp: FileStamp,
    db_path: PathBuf,
    db_stamp: DbStamp,
}

impl CodexExecCompletion {
    pub fn unchanged(&self) -> bool {
        file_stamp(&self.path) == Some(self.stamp) && db_stamp(&self.db_path) == self.db_stamp
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AntigravitySummary {
    pub state: Option<crate::AgentState>,
    pub killed: bool,
    pub modified_at: Option<i64>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AntigravityTurnEnd {
    pub at: Option<i64>,
    pub killed: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OrcaTurnEnd {
    pub at: i64,
    pub outcome: Outcome,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrcaDomainSession {
    pub session_id: String,
    pub source: &'static str,
    pub adopted_native_id: Option<String>,
    pub last_turn_settled: Option<OrcaTurnEnd>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OrcaDomainSnapshot {
    pub by_orca: BTreeMap<&'static str, BTreeMap<String, OrcaDomainSession>>,
    pub by_native: BTreeMap<&'static str, BTreeMap<String, Option<String>>>,
}
impl OrcaDomainSnapshot {
    pub fn orca_id_for_native(&self, source: &str, native_id: &str) -> Option<&str> {
        self.by_native.get(source)?.get(native_id)?.as_deref()
    }
    pub fn native_id_for_orca(&self, source: &str, orca_id: &str) -> Option<&str> {
        self.get_by_orca(source, orca_id)?
            .adopted_native_id
            .as_deref()
    }
    pub fn get_by_orca(&self, source: &str, orca_id: &str) -> Option<&OrcaDomainSession> {
        self.by_orca.get(source)?.get(orca_id)
    }
    pub fn get_by_native(&self, source: &str, native_id: &str) -> Option<&OrcaDomainSession> {
        let orca_id = self.orca_id_for_native(source, native_id)?;
        self.get_by_orca(source, orca_id)
    }
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Child {
    pub pid: u32,
    pub executable: String,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Quota {
    pub minutes: u64,
    pub used: f64,
    pub resets_at: Option<i64>,
}

fn unsigned(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<Option<u64>> {
    Ok(row
        .get::<_, Option<i64>>(index)?
        .and_then(|v| v.try_into().ok()))
}
pub fn read_db(path: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    db.busy_timeout(Duration::from_millis(250))?;
    Ok(db)
}

fn session_parent(db: &Connection, sql: &str, id: &str) -> Option<String> {
    db.query_row(sql, [id], |r| r.get::<_, Option<String>>(0))
        .ok()
        .flatten()
        .filter(|parent| parent != id && crate::discovery::valid_id(parent))
}

fn codex_parent(db: &Connection, id: &str) -> Option<String> {
    session_parent(
        db,
        "SELECT parent_thread_id FROM thread_spawn_edges WHERE child_thread_id=?",
        id,
    )
    .or_else(|| {
        // Older state databases store spawn identity in the session source JSON.
        session_parent(db,
            "SELECT CASE WHEN json_valid(source) THEN json_extract(source,'$.subagent.thread_spawn.parent_thread_id') END FROM threads WHERE id=?",
            id,
        )
    })
}
#[derive(Default, Deserialize)]
struct Count {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    total_tokens: Option<u64>,
    #[serde(alias = "cache_read_input_tokens")]
    cached_input_tokens: Option<u64>,
}
#[derive(Deserialize)]
struct Info {
    total_token_usage: Option<Count>,
    last_token_usage: Option<Count>,
    model_context_window: Option<u64>,
}
#[derive(Deserialize)]
struct Window {
    window_minutes: Option<u64>,
    used_percent: Option<f64>,
    resets_at: Option<i64>,
}
#[derive(Deserialize)]
struct Limits {
    primary: Option<Window>,
    secondary: Option<Window>,
}
#[derive(Deserialize)]
struct MessagePart {
    #[serde(rename = "type")]
    kind: Option<String>,
    text: Option<String>,
}
#[derive(Deserialize)]
struct Event {
    #[serde(rename = "type")]
    kind: Option<String>,
    role: Option<String>,
    message: Option<String>,
    content: Option<Vec<MessagePart>>,
    info: Option<Info>,
    rate_limits: Option<Limits>,
    model: Option<String>,
    name: Option<String>,
}
#[derive(Deserialize)]
struct Envelope {
    #[serde(rename = "type")]
    kind: String,
    payload: Option<Event>,
    timestamp: Option<chrono::DateTime<chrono::Utc>>,
}

/// Exec JSONL carries a thread ID and a bare turn.started event. The only
/// unambiguous legacy match is a fresh exec thread with exactly one native turn.
/// Inspect the entire bounded rollout so a discarded prefix cannot hide a turn.
pub(crate) fn codex_exec_completion(home: &Path, id: &str) -> Option<CodexExecCompletion> {
    const MAX_ROLLOUT: u64 = 2 * 1024 * 1024;
    #[derive(Deserialize)]
    struct Entry {
        #[serde(rename = "type")]
        kind: String,
        timestamp: chrono::DateTime<chrono::Utc>,
        payload: Payload,
    }
    #[derive(Deserialize)]
    struct Payload {
        #[serde(rename = "type")]
        kind: Option<String>,
        id: Option<String>,
        source: Option<serde_json::Value>,
        timestamp: Option<chrono::DateTime<chrono::Utc>>,
        turn_id: Option<uuid::Uuid>,
    }

    let db_path = home.join("state_5.sqlite");
    let db_version = db_stamp(&db_path);
    let (path, _, _) = Cache::default().codex_rollout_info(home, id)?;
    let canonical = path.canonicalize().ok()?;
    if !canonical.starts_with(home.canonicalize().ok()?.join("sessions")) || !canonical.is_file() {
        return None;
    }
    let stamp = file_stamp(&canonical)?;
    if stamp.len > MAX_ROLLOUT {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(&canonical)
        .ok()?
        .take(MAX_ROLLOUT + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 != stamp.len || file_stamp(&path) != Some(stamp) {
        return None;
    }
    let mut lines = bytes.strip_suffix(b"\n")?.split(|&b| b == b'\n');
    let meta: Entry = serde_json::from_slice(lines.next()?).ok()?;
    if meta.kind != "session_meta"
        || meta.payload.id.as_deref() != Some(id)
        || meta.payload.source.as_ref()?.as_str() != Some("exec")
    {
        return None;
    }
    let created_at = meta.payload.timestamp?.timestamp_millis();
    let mut start = None;
    let mut ended_at = None;
    for line in lines {
        let text = std::str::from_utf8(line).ok()?;
        if ![
            "session_meta",
            "task_started",
            "task_complete",
            "turn_aborted",
            "thread_rolled_back",
        ]
        .iter()
        .any(|kind| text.contains(kind))
        {
            continue;
        }
        let entry: Entry = serde_json::from_slice(line).ok()?;
        let at = entry.timestamp.timestamp_millis();
        match (entry.kind.as_str(), entry.payload.kind.as_deref()) {
            ("session_meta", _) => return None,
            ("event_msg", Some("task_started")) if start.is_none() => {
                start = Some((entry.payload.turn_id?, at));
            }
            ("event_msg", Some("task_complete")) if ended_at.is_none() => {
                let (turn, started_at) = start?;
                if entry.payload.turn_id != Some(turn) || at <= started_at {
                    return None;
                }
                ended_at = Some(at);
            }
            (
                "event_msg",
                Some("task_started" | "task_complete" | "turn_aborted" | "thread_rolled_back"),
            ) => {
                return None;
            }
            _ => {}
        }
    }
    let (_, started_at) = start?;
    (created_at > 0
        && created_at <= meta.timestamp.timestamp_millis()
        && meta.timestamp.timestamp_millis() <= started_at)
        .then_some(CodexExecCompletion {
            created_at,
            started_at,
            ended_at: ended_at?,
            path,
            stamp,
            db_path,
            db_stamp: db_version,
        })
}

const MAX_CODEX_PROMPT_LINE_BYTES: usize = 8 * 1024 * 1024;

fn extract_codex_user_prompt(env: &Envelope) -> Option<crate::prompt::PromptPreview> {
    let p = env.payload.as_ref()?;
    match (env.kind.as_str(), p.kind.as_deref()) {
        ("event_msg", Some("user_message")) => {
            crate::prompt::extract_user_prompt(p.message.as_deref()?)
        }
        ("response_item", Some("message")) if p.role.as_deref() == Some("user") => {
            let parts = p.content.as_deref()?;
            let mut texts = Vec::new();
            for part in parts {
                if part.kind.as_deref() != Some("input_text") {
                    continue;
                }
                let Some(raw) = part.text.as_deref() else {
                    continue;
                };
                let stripped = crate::prompt::strip_injected_context(raw);
                if !stripped.is_empty() {
                    texts.push(stripped);
                }
            }
            if texts.is_empty() {
                None
            } else {
                crate::prompt::sanitize(&texts.join("\n"))
            }
        }
        _ => None,
    }
}

fn line_has_codex_prompt_tag(line: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(line) else {
        return false;
    };
    text.contains("\"user_message\"")
        || text.contains("\"role\":\"user\"")
        || text.contains("\"role\": \"user\"")
}

pub(crate) fn codex_prompt_from_line(line: &[u8]) -> Option<crate::prompt::PromptPreview> {
    if line.len() > MAX_CODEX_PROMPT_LINE_BYTES || !line_has_codex_prompt_tag(line) {
        return None;
    }
    let env = serde_json::from_slice::<Envelope>(line).ok()?;
    extract_codex_user_prompt(&env)
}

fn codex_backscan_prompt(file: &mut File, before: u64) -> Option<crate::prompt::PromptPreview> {
    const CHUNK: u64 = 2 * 1024 * 1024;
    const MAX_SCAN: u64 = 16 * 1024 * 1024;
    let floor = before.saturating_sub(MAX_SCAN);
    let mut cursor = before;
    let mut carry = Vec::new();
    let mut buf = Vec::new();
    while cursor > floor {
        let start = cursor.saturating_sub(CHUNK).max(floor);
        let len = (cursor - start) as usize;
        if file.seek(SeekFrom::Start(start)).is_err() {
            return None;
        }
        buf.resize(len, 0);
        if file.read_exact(&mut buf).is_err() {
            return None;
        }
        if !carry.is_empty() {
            buf.extend_from_slice(&carry);
            carry.clear();
        }
        let mut lines = buf.split_inclusive(|c| *c == b'\n');
        let first = if start > 0 {
            lines.next().map(|s| s.to_vec())
        } else {
            None
        };
        let rest: Vec<&[u8]> = lines.collect();
        for line in rest.into_iter().rev() {
            if let Some(prompt) = codex_prompt_from_line(line) {
                return Some(prompt);
            }
        }
        if let Some(partial) = first
            && partial.len() <= MAX_CODEX_PROMPT_LINE_BYTES
        {
            carry = partial;
        }
        cursor = start;
    }
    if !carry.is_empty() && floor == 0 {
        return codex_prompt_from_line(&carry);
    }
    None
}

fn codex_db_fallback_prompt(db: &Connection, id: &str) -> Option<crate::prompt::PromptPreview> {
    for sql in [
        "SELECT preview FROM threads WHERE id=?",
        "SELECT first_user_message FROM threads WHERE id=?",
    ] {
        if let Ok(Some(text)) = db
            .query_row(sql, [id], |r| r.get::<_, Option<String>>(0))
            .optional()
            .map(Option::flatten)
            && let Some(prompt) = crate::prompt::extract_user_prompt(&text)
        {
            return Some(prompt);
        }
    }
    None
}

fn codex_line(line: &[u8], d: &mut LocalDetails) {
    // Cheap discriminator before parsing: large messages and tool results are never decoded.
    let Ok(text) = std::str::from_utf8(line) else {
        return;
    };
    let maybe_prompt = line.len() <= MAX_CODEX_PROMPT_LINE_BYTES
        && (text.contains("\"user_message\"")
            || text.contains("\"role\":\"user\"")
            || text.contains("\"role\": \"user\""));
    if !maybe_prompt
        && !text.contains("\"token_count\"")
        && !text.contains("\"turn_context\"")
        && !text.contains("\"function_call\"")
        && !text.contains("\"custom_tool_call\"")
        && !text.contains("\"task_started\"")
        && !text.contains("\"task_complete\"")
        && !text.contains("\"turn_aborted\"")
    {
        return;
    }
    let Ok(env) = serde_json::from_slice::<Envelope>(line) else {
        return;
    };
    if let Some(prompt) = extract_codex_user_prompt(&env) {
        d.last_prompt = Some(prompt);
        return;
    }
    let Some(p) = env.payload else { return };
    let op = match (env.kind.as_str(), p.kind.as_deref()) {
        ("event_msg", Some("token_count")) => {
            if let Some(i) = p.info {
                if let Some(c) = i.total_token_usage {
                    d.input = c.input_tokens;
                    d.output = c.output_tokens;
                    d.total = c.total_tokens;
                    d.cached = c.cached_input_tokens;
                }
                if let Some(c) = i.last_token_usage {
                    d.context = c.total_tokens;
                }
                if i.model_context_window.is_some() {
                    d.limit = i.model_context_window;
                }
            }
            if let Some(l) = p.rate_limits {
                d.quotas = [l.primary, l.secondary]
                    .into_iter()
                    .flatten()
                    .filter_map(|w| {
                        let used = w.used_percent?;
                        let minutes = w.window_minutes?;
                        (used.is_finite() && minutes > 0).then_some(Quota {
                            minutes,
                            used,
                            resets_at: w.resets_at,
                        })
                    })
                    .collect();
            }
            return;
        }
        ("turn_context", _) => {
            if let Some(m) = p.model {
                d.model = Some(m);
            }
            return;
        }
        ("response_item", Some("function_call" | "custom_tool_call")) => p
            .name
            .filter(|s| {
                s.len() <= 100
                    && s.chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            })
            .map(|n| format!("도구 호출 · {n}")),
        ("event_msg", Some("task_started")) => Some("턴 시작".into()),
        ("event_msg", Some("task_complete")) => Some("턴 완료".into()),
        ("event_msg", Some("turn_aborted")) => Some("턴 중단".into()),
        _ => None,
    };
    if env.kind == "event_msg" {
        match p.kind.as_deref() {
            Some("task_started") => {
                d.state = Some(crate::AgentState::Working);
                d.codex_turn_end = None;
            }
            Some(kind @ ("task_complete" | "turn_aborted")) => {
                d.state = Some(crate::AgentState::Done);
                d.codex_turn_end = env.timestamp.map(|t| CodexTurnEnd {
                    at: t.timestamp_millis(),
                    outcome: if kind == "task_complete" {
                        Outcome::Completed
                    } else {
                        Outcome::Interrupted
                    },
                });
            }
            _ => {}
        }
    }
    if let Some(op) = op {
        d.last_operation = Some(op);
        d.activity_at = env.timestamp.map(|t| t.timestamp_millis());
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: SystemTime,
    #[cfg(unix)]
    ino: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DbStamp {
    db: Option<FileStamp>,
    wal: Option<FileStamp>,
    journal: Option<FileStamp>,
    db_change_counter: Option<[u8; 4]>,
    wal_salt: Option<[u8; 8]>,
}

impl DbStamp {
    pub(crate) fn exists(&self) -> bool {
        self.db.is_some()
    }
}

fn file_stamp(p: &Path) -> Option<FileStamp> {
    let m = p.metadata().ok()?;
    #[cfg(unix)]
    let ino = {
        use std::os::unix::fs::MetadataExt;
        m.ino()
    };
    Some(FileStamp {
        len: m.len(),
        modified: m.modified().ok()?,
        #[cfg(unix)]
        ino,
    })
}

fn sidecar_path(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

fn read_bytes_at<const N: usize>(path: &Path, offset: u64) -> Option<[u8; N]> {
    let mut f = File::open(path).ok()?;
    f.seek(SeekFrom::Start(offset)).ok()?;
    let mut buf = [0u8; N];
    f.read_exact(&mut buf).ok()?;
    Some(buf)
}

fn is_recent(stamp: Option<FileStamp>, now: SystemTime) -> bool {
    stamp.is_some_and(|s| {
        now.duration_since(s.modified)
            .map_or(true, |age| age < Duration::from_secs(2))
    })
}

pub(crate) fn db_stamp(path: &Path) -> DbStamp {
    let wal_path = sidecar_path(path, "-wal");
    let journal_path = sidecar_path(path, "-journal");
    let db = file_stamp(path);
    let wal = file_stamp(&wal_path);
    let journal = file_stamp(&journal_path);
    let now = SystemTime::now();
    // For recently modified DBs (within 2s), also verify SQLite's 4-byte file change counter
    // and 8-byte WAL header salt so rapid in-place same-size writes on coarse-mtime filesystems
    // are never missed. Idle DBs (>2s old) skip file opens completely.
    let db_change_counter = if is_recent(db, now) {
        read_bytes_at::<4>(path, 24)
    } else {
        None
    };
    let wal_salt = if is_recent(wal, now) {
        read_bytes_at::<8>(&wal_path, 16)
    } else {
        None
    };
    DbStamp {
        db,
        wal,
        journal,
        db_change_counter,
        wal_salt,
    }
}

struct Tail {
    path: PathBuf,
    offset: u64,
    stamp: FileStamp,
    prompt_backscanned: bool,
    details: LocalDetails,
}

#[derive(Clone)]
struct CodexThreadMeta {
    rollout_path: PathBuf,
    project: String,
    model: Option<String>,
    branch: Option<String>,
    total: Option<u64>,
    parent_session_id: Option<String>,
    fallback_prompt: Option<Option<crate::prompt::PromptPreview>>,
}

struct CodexDbCache {
    stamp: DbStamp,
    threads: BTreeMap<String, Option<CodexThreadMeta>>,
}

struct OpenCodeDbCache {
    stamp: DbStamp,
    sessions: BTreeMap<String, (Option<String>, Option<crate::prompt::PromptPreview>)>,
}

struct HermesDbCache {
    stamp: DbStamp,
    prompts: BTreeMap<String, Option<crate::prompt::PromptPreview>>,
}

#[derive(Clone)]
pub(crate) struct HermesRouteEntry {
    pub id: String,
    pub platform: Option<String>,
    pub lease_expires_at: Option<f64>,
    pub details: Option<LocalDetails>,
    pub from_db: bool,
}

enum HermesRoutesStamp {
    Db(DbStamp),
    Json(Option<FileStamp>),
}

struct HermesRoutesCache {
    stamp: HermesRoutesStamp,
    entries: Vec<HermesRouteEntry>,
}

struct ClaudePromptCache {
    path: PathBuf,
    stamp: FileStamp,
    prompt: Option<crate::prompt::PromptPreview>,
}

struct GitBranchCache {
    dot_git_stamp: Option<FileStamp>,
    dot_git_is_file: bool,
    head_path: Option<PathBuf>,
    head_stamp: Option<FileStamp>,
    branch: Option<String>,
}

#[derive(Default)]
pub struct Cache {
    codex: BTreeMap<String, Tail>,
    codex_dbs: BTreeMap<PathBuf, CodexDbCache>,
    agy: BTreeMap<PathBuf, (DbStamp, LocalDetails)>,
    agy_prompts: BTreeMap<PathBuf, (DbStamp, Option<crate::prompt::PromptPreview>)>,
    agy_summaries: BTreeMap<PathBuf, (DbStamp, BTreeMap<String, AntigravitySummary>)>,
    orca_domains: BTreeMap<PathBuf, (DbStamp, Option<Arc<OrcaDomainSnapshot>>)>,
    opencode_dbs: BTreeMap<PathBuf, OpenCodeDbCache>,
    hermes_dbs: BTreeMap<PathBuf, HermesDbCache>,
    hermes_routes: BTreeMap<PathBuf, HermesRoutesCache>,
    claude_prompts: BTreeMap<(PathBuf, String), ClaudePromptCache>,
    git_branches: BTreeMap<PathBuf, GitBranchCache>,
}

impl Cache {
    pub fn clear(&mut self) {
        self.codex.clear();
        self.codex_dbs.clear();
        self.agy.clear();
        self.agy_prompts.clear();
        self.agy_summaries.clear();
        self.orca_domains.clear();
        self.opencode_dbs.clear();
        self.hermes_dbs.clear();
        self.hermes_routes.clear();
        self.claude_prompts.clear();
        self.git_branches.clear();
    }

    pub fn retain_live(&mut self, ids: &BTreeSet<String>) {
        self.codex.retain(|id, _| ids.contains(id));
        self.agy.retain(|p, _| {
            p.file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|id| ids.contains(id))
        });
        self.agy_prompts.retain(|p, _| {
            p.file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|id| ids.contains(id))
        });
        for db in self.codex_dbs.values_mut() {
            db.threads.retain(|id, _| ids.contains(id));
        }
        for db in self.opencode_dbs.values_mut() {
            db.sessions.retain(|id, _| ids.contains(id));
        }
        for db in self.hermes_dbs.values_mut() {
            db.prompts.retain(|id, _| ids.contains(id));
        }
        self.claude_prompts.retain(|(_, id), _| ids.contains(id));
        if self.git_branches.len() > 256 {
            self.git_branches.clear();
        }
    }

    fn codex_meta(&mut self, home: &Path, id: &str) -> Result<Option<CodexThreadMeta>> {
        let db_path = home.join("state_5.sqlite");
        let ver = db_stamp(&db_path);
        if ver.db.is_none() {
            self.codex_dbs.remove(home);
            anyhow::bail!("missing Codex state database");
        }
        let db_cache = self
            .codex_dbs
            .entry(home.to_path_buf())
            .or_insert_with(|| CodexDbCache {
                stamp: ver,
                threads: BTreeMap::new(),
            });
        if db_cache.stamp != ver {
            db_cache.stamp = ver;
            db_cache.threads.clear();
        }
        if let Some(cached) = db_cache.threads.get(id) {
            return Ok(cached.clone());
        }
        let db = read_db(&db_path)?;
        let meta = db
            .query_row(
                "SELECT rollout_path,cwd,model,git_branch,tokens_used FROM threads WHERE id=?",
                [id],
                |r| {
                    Ok(CodexThreadMeta {
                        rollout_path: PathBuf::from(r.get::<_, String>(0)?),
                        project: r.get(1)?,
                        model: r.get(2)?,
                        branch: r.get(3)?,
                        total: unsigned(r, 4)?,
                        parent_session_id: codex_parent(&db, id),
                        fallback_prompt: None,
                    })
                },
            )
            .optional()?;
        db_cache.threads.insert(id.to_owned(), meta.clone());
        Ok(meta)
    }

    fn codex_fallback_prompt_cached(
        &mut self,
        home: &Path,
        id: &str,
    ) -> Option<crate::prompt::PromptPreview> {
        if let Some(Some(meta)) = self
            .codex_dbs
            .get(home)
            .and_then(|db_cache| db_cache.threads.get(id))
            && let Some(cached) = &meta.fallback_prompt
        {
            return cached.clone();
        }
        let db = read_db(&home.join("state_5.sqlite")).ok()?;
        let prompt = codex_db_fallback_prompt(&db, id);
        if let Some(Some(meta)) = self
            .codex_dbs
            .get_mut(home)
            .and_then(|db_cache| db_cache.threads.get_mut(id))
        {
            meta.fallback_prompt = Some(prompt.clone());
        }
        prompt
    }

    pub fn codex_parent(&mut self, home: &Path, id: &str) -> Option<String> {
        self.codex_meta(home, id)
            .ok()
            .flatten()
            .and_then(|meta| meta.parent_session_id)
    }

    pub(crate) fn codex_rollout_info(
        &mut self,
        home: &Path,
        id: &str,
    ) -> Option<(PathBuf, Option<String>, Option<String>)> {
        let meta = self.codex_meta(home, id).ok().flatten()?;
        let path = meta.rollout_path;
        if !(path.starts_with(home.join("sessions"))
            || path.starts_with(home.join("archived_sessions")))
            || path.extension().and_then(|s| s.to_str()) != Some("jsonl")
        {
            return None;
        }
        Some((path, Some(meta.project), meta.model))
    }

    pub fn codex(&mut self, home: &Path, id: &str) -> Result<LocalDetails> {
        let Some(meta) = self.codex_meta(home, id)? else {
            anyhow::bail!("unknown Codex thread");
        };
        let d = LocalDetails {
            project: Some(meta.project),
            model: meta.model,
            branch: meta.branch,
            total: meta.total,
            parent_session_id: meta.parent_session_id,
            codex_home: Some(home.to_path_buf()),
            ..Default::default()
        };
        let path = meta.rollout_path;
        if !(path.starts_with(home.join("sessions"))
            || path.starts_with(home.join("archived_sessions")))
            || path.extension().and_then(|s| s.to_str()) != Some("jsonl")
        {
            return Ok(d);
        }
        let Some(current_stamp) = file_stamp(&path) else {
            return Ok(d);
        };
        let len = current_stamp.len;
        let unchanged = self.codex.get(id).is_some_and(|entry| {
            entry.path == path && entry.stamp == current_stamp && entry.offset == len
        });
        if !unchanged {
            let Ok(mut f) = File::open(&path) else {
                return Ok(d);
            };
            let entry = self.codex.entry(id.into()).or_insert_with(|| Tail {
                path: path.clone(),
                offset: 0,
                stamp: FileStamp {
                    len: 0,
                    modified: SystemTime::UNIX_EPOCH,
                    #[cfg(unix)]
                    ino: 0,
                },
                prompt_backscanned: false,
                details: d.clone(),
            });
            let reset = entry.path != path
                || len < entry.offset
                || (len == entry.offset && current_stamp != entry.stamp)
                || {
                    #[cfg(unix)]
                    {
                        entry.stamp.ino != 0 && entry.stamp.ino != current_stamp.ino
                    }
                    #[cfg(not(unix))]
                    {
                        false
                    }
                };
            if reset {
                entry.offset = 0;
                entry.path = path;
                entry.prompt_backscanned = false;
                entry.details = d.clone();
            }
            if entry.stamp != current_stamp || entry.offset < len {
                // Bound first attachment and catch-up after a long absence. Keep partial lines for the next tick.
                let from = entry.offset.max(len.saturating_sub(2 * 1024 * 1024));
                let skipped_gap = from > entry.offset;
                f.seek(SeekFrom::Start(from))?;
                let mut bytes = Vec::with_capacity((len - from) as usize);
                f.by_ref().take(len - from).read_to_end(&mut bytes)?;
                let mut end = from;
                for line in bytes.split_inclusive(|c| *c == b'\n') {
                    if !line.ends_with(b"\n") {
                        break;
                    }
                    let partial = end == from && skipped_gap;
                    end += line.len() as u64;
                    if !partial {
                        codex_line(line, &mut entry.details);
                    }
                }
                entry.offset = end;
                entry.stamp = current_stamp;
                if entry.details.last_prompt.is_none()
                    && from > 0
                    && (!entry.prompt_backscanned || skipped_gap)
                {
                    entry.details.last_prompt = codex_backscan_prompt(&mut f, from);
                    entry.prompt_backscanned = true;
                } else if from == 0 {
                    entry.prompt_backscanned = true;
                }
            }
        }
        let (mut recorded, incomplete) = {
            let entry = &self.codex[id];
            (entry.details.clone(), entry.offset < len)
        };
        if recorded.last_prompt.is_none() {
            recorded.last_prompt = self.codex_fallback_prompt_cached(home, id);
        }
        if incomplete {
            recorded.codex_turn_end = None;
        }
        recorded.project = d.project;
        recorded.branch = d.branch;
        recorded.model = recorded.model.or(d.model);
        recorded.total = recorded.total.or(d.total);
        recorded.parent_session_id = d.parent_session_id;
        Ok(recorded)
    }

    pub fn codex_prompt(&mut self, home: &Path, id: &str) -> Option<crate::prompt::PromptPreview> {
        self.codex(home, id).ok().and_then(|d| d.last_prompt)
    }

    pub fn antigravity(&mut self, path: &Path) -> Result<LocalDetails> {
        let ver = db_stamp(path);
        if let Some((prev, d)) = self.agy.get(path)
            && *prev == ver
        {
            return Ok(d.clone());
        }
        let db = read_db(path)?;
        let step_times = antigravity_planner_timestamps(&db);
        let mut q = db.prepare("SELECT data FROM gen_metadata ORDER BY idx")?;
        let mut cursor = q.query([])?;
        let mut seen = BTreeSet::new();
        let mut d = LocalDetails::default();
        let mut speed_by_ts = BTreeMap::<i64, f64>::new();
        while let Some(r) = cursor.next()? {
            let data = r.get_ref(0)?.as_blob()?;
            ensure!(
                data.len() <= 32 * 1024 * 1024,
                "oversized generation metadata"
            );
            let Some(chat) = Generation::decode(data)?.chat else {
                continue;
            };
            let ctx_window = chat.context_budget.and_then(|b| b.window);
            if let Some(max_tokens) = ctx_window
                .as_ref()
                .and_then(|w| w.max_tokens)
                .filter(|&n| n > 0)
            {
                d.limit = Some(max_tokens);
            }
            if let Some(model) = chat
                .model
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    chat.display
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
            {
                d.model = Some(model.to_owned());
            }
            let Some(u) = chat.usage else {
                if let Some(used) = ctx_window
                    .as_ref()
                    .and_then(|w| w.used_tokens)
                    .filter(|&n| n > 0)
                {
                    d.context = Some(used);
                }
                continue;
            };
            let resp_id = u
                .response_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            if let Some(id) = &resp_id
                && !seen.insert(id.clone())
            {
                continue;
            }
            for (dst, value) in [
                (&mut d.input, u.input),
                (&mut d.output, u.output),
                (&mut d.cached, u.cached),
            ] {
                if let Some(n) = value {
                    *dst = Some(dst.unwrap_or(0).saturating_add(n));
                }
            }
            // Latest turn context occupancy: exact API prompt size (non-cached + cached input),
            // falling back to Antigravity's prompt-budget estimate when usage input is absent.
            let turn_context = if u.input.is_some() || u.cached.is_some() {
                let sum = u.input.unwrap_or(0).saturating_add(u.cached.unwrap_or(0));
                (sum > 0).then_some(sum)
            } else {
                None
            }
            .or_else(|| {
                ctx_window
                    .as_ref()
                    .and_then(|w| w.used_tokens)
                    .filter(|&n| n > 0)
            });
            if turn_context.is_some() {
                d.context = turn_context;
            }
            // End-to-end generation TPS using exact TTFT + streaming duration from gen_metadata.
            let total_ms = antigravity_generation_duration_ms(
                chat.ttft.as_ref(),
                chat.streaming_duration.as_ref(),
            );
            if let (Some(out), Some(ms)) = (u.output.filter(|&n| n > 0), total_ms)
                && ms >= 50
            {
                let rate = out as f64 * 1000.0 / ms as f64;
                if rate.is_finite() && rate > 0.0 {
                    d.output_rate = Some(rate);
                    d.interval_ms = Some(ms);
                    if let Some(id) = &resp_id
                        && let Some(&ts) = step_times.get(id)
                        && ts > 0
                    {
                        speed_by_ts.insert(ts, rate);
                    }
                }
            }
        }
        if d.limit.is_none()
            && let Some(model) = d.model.as_deref()
        {
            d.limit = antigravity_model_context_limit(model);
        }
        if !speed_by_ts.is_empty() {
            let mut samples: Vec<(i64, f64)> = speed_by_ts.into_iter().collect();
            if samples.len() > 240 {
                samples.drain(..samples.len() - 240);
            }
            d.speed_samples = samples;
        }
        d.last_prompt = antigravity_last_prompt(&db);
        self.agy.insert(path.to_owned(), (ver, d.clone()));
        Ok(d)
    }

    pub fn antigravity_prompt(&mut self, path: &Path) -> Option<crate::prompt::PromptPreview> {
        let ver = db_stamp(path);
        if ver.db.is_none() {
            self.agy_prompts.remove(path);
            return None;
        }
        if let Some((prev, cached)) = self.agy_prompts.get(path)
            && *prev == ver
        {
            return cached.clone();
        }
        let db = read_db(path).ok()?;
        let prompt = antigravity_last_prompt(&db);
        self.agy_prompts
            .insert(path.to_owned(), (ver, prompt.clone()));
        prompt
    }

    pub fn antigravity_summary_entry(
        &mut self,
        home: &Path,
        id: &str,
    ) -> Option<AntigravitySummary> {
        let db_path = home.join("conversation_summaries.db");
        let ver = db_stamp(&db_path);
        if ver.db.is_none() {
            self.agy_summaries.remove(home);
            return None;
        }
        let needs_reload = self
            .agy_summaries
            .get(home)
            .is_none_or(|(prev, _)| *prev != ver);
        if needs_reload {
            let db = read_db(&db_path).ok()?;
            let mut map = BTreeMap::new();
            let with_time = db
                .prepare(
                    "SELECT conversation_id,status,killed,last_modified_time FROM conversation_summaries",
                )
                .ok();
            if let Some(mut q) = with_time {
                if let Ok(mut rows) = q.query([]) {
                    while let Ok(Some(r)) = rows.next() {
                        let Ok(conv_id) = r.get::<_, String>(0) else {
                            continue;
                        };
                        let Ok(status) = r.get::<_, String>(1) else {
                            continue;
                        };
                        let Ok(killed) = r
                            .get::<_, bool>(2)
                            .or_else(|_| r.get::<_, i64>(2).map(|n| n != 0))
                        else {
                            continue;
                        };
                        let modified_at = r.get_ref(3).ok().and_then(parse_antigravity_time);
                        let state = antigravity_summary_state(&status, killed);
                        map.insert(
                            conv_id,
                            AntigravitySummary {
                                state,
                                killed,
                                modified_at,
                            },
                        );
                    }
                }
            } else if let Ok(mut q) =
                db.prepare("SELECT conversation_id,status,killed FROM conversation_summaries")
                && let Ok(mut rows) = q.query([])
            {
                while let Ok(Some(r)) = rows.next() {
                    let Ok(conv_id) = r.get::<_, String>(0) else {
                        continue;
                    };
                    let Ok(status) = r.get::<_, String>(1) else {
                        continue;
                    };
                    let Ok(killed) = r
                        .get::<_, bool>(2)
                        .or_else(|_| r.get::<_, i64>(2).map(|n| n != 0))
                    else {
                        continue;
                    };
                    let state = antigravity_summary_state(&status, killed);
                    map.insert(
                        conv_id,
                        AntigravitySummary {
                            state,
                            killed,
                            modified_at: None,
                        },
                    );
                }
            } else {
                return None;
            }
            self.agy_summaries.insert(home.to_path_buf(), (ver, map));
        }
        self.agy_summaries
            .get(home)
            .and_then(|(_, map)| map.get(id).copied())
    }

    pub fn antigravity_summary(&mut self, home: &Path, id: &str) -> Option<crate::AgentState> {
        self.antigravity_summary_entry(home, id)
            .and_then(|entry| entry.state)
    }

    pub fn orca_domain(&mut self, db_path: &Path) -> Option<Arc<OrcaDomainSnapshot>> {
        let ver = db_stamp(db_path);
        if ver.db.is_none() {
            self.orca_domains.remove(db_path);
            return None;
        }
        let needs_reload = self
            .orca_domains
            .get(db_path)
            .is_none_or(|(prev, _)| *prev != ver);
        if needs_reload {
            let loaded = read_orca_domain(db_path).map(Arc::new);
            self.orca_domains
                .insert(db_path.to_path_buf(), (ver, loaded));
        }
        self.orca_domains
            .get(db_path)
            .and_then(|(_, snapshot)| snapshot.clone())
    }

    pub fn opencode(
        &mut self,
        home: &Path,
        id: &str,
    ) -> (Option<String>, Option<crate::prompt::PromptPreview>) {
        let db_path = home.join("opencode.db");
        let ver = db_stamp(&db_path);
        if ver.db.is_none() {
            self.opencode_dbs.remove(home);
            return (None, None);
        }
        let db_cache = self
            .opencode_dbs
            .entry(home.to_path_buf())
            .or_insert_with(|| OpenCodeDbCache {
                stamp: ver,
                sessions: BTreeMap::new(),
            });
        if db_cache.stamp != ver {
            db_cache.stamp = ver;
            db_cache.sessions.clear();
        }
        if let Some(cached) = db_cache.sessions.get(id) {
            return cached.clone();
        }
        let Ok(db) = read_db(&db_path) else {
            return (None, None);
        };
        let parent = session_parent(&db, "SELECT parent_id FROM session WHERE id=?", id);
        let prompt = opencode_last_prompt_db(&db, id);
        let result = (parent, prompt);
        db_cache.sessions.insert(id.to_owned(), result.clone());
        result
    }

    pub fn hermes_prompt(&mut self, home: &Path, id: &str) -> Option<crate::prompt::PromptPreview> {
        let db_path = home.join("state.db");
        let ver = db_stamp(&db_path);
        if ver.db.is_none() {
            self.hermes_dbs.remove(home);
            return None;
        }
        let db_cache = self
            .hermes_dbs
            .entry(home.to_path_buf())
            .or_insert_with(|| HermesDbCache {
                stamp: ver,
                prompts: BTreeMap::new(),
            });
        if db_cache.stamp != ver {
            db_cache.stamp = ver;
            db_cache.prompts.clear();
        }
        if let Some(cached) = db_cache.prompts.get(id) {
            return cached.clone();
        }
        let db = read_db(&db_path).ok()?;
        let prompt = hermes_last_prompt(&db, id);
        db_cache.prompts.insert(id.to_owned(), prompt.clone());
        prompt
    }

    pub(crate) fn hermes_routes_cached(&mut self, home: &Path) -> Result<Vec<HermesRouteEntry>> {
        let db_path = home.join("state.db");
        let ver = db_stamp(&db_path);
        if ver.db.is_some() {
            if let Some(cached) = self.hermes_routes.get(home)
                && matches!(cached.stamp, HermesRoutesStamp::Db(prev) if prev == ver)
            {
                return Ok(cached.entries.clone());
            }
            let db = read_db(&db_path)?;
            let has_routes: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='gateway_routing')",
                [],
                |r| r.get(0),
            )?;
            if has_routes {
                let mut closed = db
                    .prepare("SELECT ended_at IS NOT NULL OR coalesce(archived,0)!=0 OR coalesce(hidden,0)!=0 FROM sessions WHERE id=?")
                    .ok();
                let mut lease_q = db
                    .prepare(
                        "SELECT max(expires_at) FROM session_turn_leases WHERE conversation_id=?",
                    )
                    .ok();
                let mut q = db.prepare(
                    "SELECT json_extract(entry_json,'$.session_id'),json_extract(entry_json,'$.platform') FROM gateway_routing WHERE json_valid(entry_json) AND coalesce(json_extract(entry_json,'$.expiry_finalized'),0)=0 AND coalesce(json_extract(entry_json,'$.suspended'),0)=0",
                )?;
                let mut entries = Vec::new();
                for pair in q.query_map([], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?,
                        r.get::<_, Option<String>>(1)?,
                    ))
                })? {
                    let (id, platform) = pair?;
                    if let Some(id) = id.filter(|s| crate::discovery::valid_id(s)) {
                        if closed
                            .as_mut()
                            .and_then(|q| q.query_row([&id], |r| r.get::<_, bool>(0)).ok())
                            == Some(true)
                        {
                            continue;
                        }
                        let lease_expires_at = lease_q
                            .as_mut()
                            .and_then(|q| q.query_row([&id], |r| r.get::<_, Option<f64>>(0)).ok())
                            .flatten();
                        let details = hermes(&db, &id).ok().flatten();
                        entries.push(HermesRouteEntry {
                            id,
                            platform,
                            lease_expires_at,
                            details,
                            from_db: true,
                        });
                    }
                }
                self.hermes_routes.insert(
                    home.to_path_buf(),
                    HermesRoutesCache {
                        stamp: HermesRoutesStamp::Db(ver),
                        entries: entries.clone(),
                    },
                );
                return Ok(entries);
            }
        }
        let json_path = home.join("sessions/sessions.json");
        let json_stamp = file_stamp(&json_path);
        if json_stamp.is_none() {
            self.hermes_routes.remove(home);
            anyhow::bail!("Hermes routing index unavailable");
        }
        if let Some(cached) = self.hermes_routes.get(home)
            && matches!(cached.stamp, HermesRoutesStamp::Json(prev) if prev == json_stamp)
        {
            return Ok(cached.entries.clone());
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
        let routes: BTreeMap<String, serde_json::Value> =
            serde_json::from_reader(File::open(&json_path)?.take(16 * 1024 * 1024))?;
        let mut entries = Vec::new();
        for v in routes.into_values().filter(|v| v.is_object()) {
            let route: Route = serde_json::from_value(v)?;
            if route.suspended || route.expiry_finalized {
                continue;
            }
            if let Some(id) = route.session_id.filter(|id| crate::discovery::valid_id(id)) {
                entries.push(HermesRouteEntry {
                    id,
                    platform: route.platform,
                    lease_expires_at: None,
                    details: None,
                    from_db: false,
                });
            }
        }
        self.hermes_routes.insert(
            home.to_path_buf(),
            HermesRoutesCache {
                stamp: HermesRoutesStamp::Json(json_stamp),
                entries: entries.clone(),
            },
        );
        Ok(entries)
    }

    // Prompt discovery already located this file, even for an empty or
    // assistant-only transcript. Avoid scanning the projects directory twice.
    pub(crate) fn has_claude_transcript(&self, home: &Path, id: &str) -> bool {
        self.claude_prompts
            .get(&(home.to_path_buf(), id.to_owned()))
            .is_some_and(|entry| entry.path.is_file())
    }

    pub fn claude_code_prompt(
        &mut self,
        home: &Path,
        project: Option<&str>,
        id: &str,
    ) -> Option<crate::prompt::PromptPreview> {
        if !crate::discovery::valid_id(id) || id.contains("..") {
            return None;
        }
        let key = (home.to_path_buf(), id.to_owned());
        if let Some(cached) = self.claude_prompts.get(&key)
            && let Some(current) = file_stamp(&cached.path)
            && current == cached.stamp
        {
            return cached.prompt.clone();
        }
        let path = self
            .claude_prompts
            .get(&key)
            .map(|cached| cached.path.clone())
            .filter(|path| path.is_file())
            .or_else(|| resolve_claude_transcript(home, project, id))?;
        let stamp = file_stamp(&path)?;
        let prompt = claude_prompt_from_file(&path);
        self.claude_prompts.insert(
            key,
            ClaudePromptCache {
                path,
                stamp,
                prompt: prompt.clone(),
            },
        );
        prompt
    }

    pub fn git_branch(&mut self, project: &str) -> Option<String> {
        let project_path = PathBuf::from(project);
        let dot_git = project_path.join(".git");
        let dot_git_meta = dot_git.metadata().ok();
        let dot_git_is_file = dot_git_meta.as_ref().is_some_and(|m| m.is_file());
        let dot_git_stamp = dot_git_meta.as_ref().and_then(|m| {
            #[cfg(unix)]
            let ino = {
                use std::os::unix::fs::MetadataExt;
                m.ino()
            };
            Some(FileStamp {
                len: m.len(),
                modified: m.modified().ok()?,
                #[cfg(unix)]
                ino,
            })
        });
        if let Some(cached) = self.git_branches.get(&project_path)
            && cached.dot_git_stamp == dot_git_stamp
            && cached.dot_git_is_file == dot_git_is_file
        {
            match &cached.head_path {
                Some(head) if file_stamp(head) == cached.head_stamp => {
                    return cached.branch.clone();
                }
                None => return cached.branch.clone(),
                _ => {}
            }
        }
        let head_path = resolve_git_head(&project_path, &dot_git, dot_git_meta.as_ref());
        let head_stamp = head_path.as_deref().and_then(file_stamp);
        let branch = head_path
            .as_deref()
            .filter(|_| head_stamp.is_some())
            .and_then(read_git_head_branch);
        self.git_branches.insert(
            project_path,
            GitBranchCache {
                dot_git_stamp,
                dot_git_is_file,
                head_path,
                head_stamp,
                branch: branch.clone(),
            },
        );
        branch
    }
}

fn resolve_git_head(
    project: &Path,
    dot_git: &Path,
    meta: Option<&std::fs::Metadata>,
) -> Option<PathBuf> {
    let meta = meta?;
    if meta.is_dir() {
        return Some(dot_git.join("HEAD"));
    }
    if !meta.is_file() {
        return None;
    }
    // Git worktrees and submodules store a `.git` file pointing to `gitdir: <path>`.
    let mut text = String::new();
    File::open(dot_git)
        .ok()?
        .take(4096)
        .read_to_string(&mut text)
        .ok()?;
    let target = text.lines().next()?.trim().strip_prefix("gitdir:")?.trim();
    if target.is_empty() || target.chars().any(char::is_control) {
        return None;
    }
    let raw = PathBuf::from(target);
    let gitdir = if raw.is_absolute() {
        raw
    } else {
        project.join(raw)
    };
    Some(gitdir.join("HEAD"))
}

fn read_git_head_branch(head: &Path) -> Option<String> {
    let mut text = String::new();
    File::open(head)
        .ok()?
        .take(256)
        .read_to_string(&mut text)
        .ok()?;
    let branch = text.trim().strip_prefix("ref: refs/heads/")?.trim();
    (!branch.is_empty() && !branch.chars().any(char::is_control)).then(|| branch.to_owned())
}

fn antigravity_summary_state(status: &str, killed: bool) -> Option<crate::AgentState> {
    if killed {
        Some(crate::AgentState::Done)
    } else {
        match status {
            "CASCADE_RUN_STATUS_IDLE" => Some(crate::AgentState::Done),
            "CASCADE_RUN_STATUS_RUNNING" => Some(crate::AgentState::Working),
            _ => None,
        }
    }
}

fn parse_antigravity_time(value: rusqlite::types::ValueRef<'_>) -> Option<i64> {
    match value {
        rusqlite::types::ValueRef::Text(bytes) => {
            let text = std::str::from_utf8(bytes).ok()?.trim();
            if text.is_empty() {
                return None;
            }
            let dt = chrono::DateTime::parse_from_rfc3339(text)
                .or_else(|_| chrono::DateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f%:z"))
                .or_else(|_| chrono::DateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%:z"))
                .ok()?;
            let ms = dt.timestamp_millis();
            // Ignore Go zero-time placeholders such as 0001-01-01 00:00:00+00:00.
            (ms > 0).then_some(ms)
        }
        rusqlite::types::ValueRef::Integer(n) if n > 0 => {
            Some(if n < 100_000_000_000 { n * 1000 } else { n })
        }
        rusqlite::types::ValueRef::Real(f) if f.is_finite() && f > 0.0 => {
            let ms = if f < 100_000_000_000.0 {
                (f * 1000.0) as i64
            } else {
                f as i64
            };
            (ms > 0).then_some(ms)
        }
        _ => None,
    }
}

fn read_orca_domain(db_path: &Path) -> Option<OrcaDomainSnapshot> {
    let db = read_db(db_path).ok()?;
    let mut stmt = db
        .prepare(
            "SELECT session_id,
                    adopted_native_id,
                    json_extract(record_json,'$.provider'),
                    json_extract(record_json,'$.lastTurn.state'),
                    json_extract(record_json,'$.lastTurn.outcome'),
                    json_extract(record_json,'$.lastTurn.at')
             FROM agent_session_records
             WHERE json_valid(record_json)",
        )
        .or_else(|_| {
            db.prepare(
                "SELECT session_id,
                        COALESCE(
                            json_extract(record_json,'$.providerHandleChain[#-1].handle.nativeId'),
                            json_extract(record_json,'$.providerHandleChain[#-1].handle.sessionId'),
                            json_extract(record_json,'$.providerHandleChain[#-1].handle.threadId')
                        ),
                        json_extract(record_json,'$.provider'),
                        json_extract(record_json,'$.lastTurn.state'),
                        json_extract(record_json,'$.lastTurn.outcome'),
                        json_extract(record_json,'$.lastTurn.at')
                 FROM agent_session_records
                 WHERE json_valid(record_json)",
            )
        })
        .ok()?;
    let mut rows = stmt.query([]).ok()?;
    let mut snapshot = OrcaDomainSnapshot::default();
    while let Ok(Some(r)) = rows.next() {
        let Some(raw_session_id) = r.get::<_, Option<String>>(0).ok().flatten() else {
            continue;
        };
        let session_id = raw_session_id
            .trim()
            .trim_start_matches("orca_session_id:")
            .to_owned();
        if !crate::discovery::valid_id(&session_id) {
            continue;
        }
        let Some(provider_name) = r.get::<_, Option<String>>(2).ok().flatten() else {
            continue;
        };
        let Some(source) = crate::monitor_clients::provider(&provider_name) else {
            continue;
        };
        let adopted_native_id = r
            .get::<_, Option<String>>(1)
            .ok()
            .flatten()
            .map(|s| s.trim().to_owned())
            .filter(|id| crate::discovery::valid_id(id) && id != &session_id);
        let state = r.get::<_, Option<String>>(3).ok().flatten();
        let outcome = r.get::<_, Option<String>>(4).ok().flatten();
        let at = r
            .get::<_, Option<i64>>(5)
            .ok()
            .flatten()
            .filter(|&ts| ts > 0);
        let last_turn_settled = if state.as_deref() == Some("settled")
            && let Some(at) = at
        {
            match outcome.as_deref() {
                Some("success") => Some(OrcaTurnEnd {
                    at,
                    outcome: Outcome::Completed,
                }),
                Some("failure") => Some(OrcaTurnEnd {
                    at,
                    outcome: Outcome::Failed,
                }),
                Some("cancellation" | "interruption") => Some(OrcaTurnEnd {
                    at,
                    outcome: Outcome::Interrupted,
                }),
                _ => None,
            }
        } else {
            None
        };
        if let Some(native_id) = &adopted_native_id {
            let slot = snapshot
                .by_native
                .entry(source)
                .or_default()
                .entry(native_id.clone());
            match slot {
                std::collections::btree_map::Entry::Vacant(v) => {
                    v.insert(Some(session_id.clone()));
                }
                std::collections::btree_map::Entry::Occupied(mut o) => {
                    if o.get().as_deref() != Some(session_id.as_str()) {
                        o.insert(None);
                    }
                }
            }
        }
        snapshot.by_orca.entry(source).or_default().insert(
            session_id.clone(),
            OrcaDomainSession {
                session_id,
                source,
                adopted_native_id,
                last_turn_settled,
            },
        );
    }
    Some(snapshot)
}
// GeneratorMetadata field numbers documented by Tokscale's Antigravity CLI format notes
// and verified against Antigravity conversation SQLite stores.
#[derive(Message)]
struct Generation {
    #[prost(message, optional, tag = "1")]
    chat: Option<Chat>,
}
#[derive(Message)]
struct Chat {
    #[prost(message, optional, tag = "4")]
    usage: Option<Usage>,
    #[prost(message, optional, tag = "9")]
    context_budget: Option<ContextBudget>,
    #[prost(message, optional, tag = "11")]
    ttft: Option<PbDuration>,
    #[prost(message, optional, tag = "12")]
    streaming_duration: Option<PbDuration>,
    #[prost(string, optional, tag = "19")]
    model: Option<String>,
    #[prost(string, optional, tag = "21")]
    display: Option<String>,
}
#[derive(Message)]
struct ContextBudget {
    #[prost(message, optional, tag = "10")]
    window: Option<ContextWindowInfo>,
}
#[derive(Message)]
struct ContextWindowInfo {
    #[prost(uint64, optional, tag = "1")]
    used_tokens: Option<u64>,
    #[prost(uint64, optional, tag = "4")]
    max_tokens: Option<u64>,
}
#[derive(Message)]
struct PbDuration {
    #[prost(int64, optional, tag = "1")]
    seconds: Option<i64>,
    #[prost(int32, optional, tag = "2")]
    nanos: Option<i32>,
}
impl PbDuration {
    fn as_millis(&self) -> Option<i64> {
        let secs = self.seconds.unwrap_or(0);
        let nanos = i64::from(self.nanos.unwrap_or(0));
        if secs < 0 || nanos < 0 {
            return None;
        }
        secs.checked_mul(1000)?.checked_add(nanos / 1_000_000)
    }
}
#[derive(Message)]
struct PbTimestamp {
    #[prost(int64, optional, tag = "1")]
    seconds: Option<i64>,
    #[prost(int32, optional, tag = "2")]
    nanos: Option<i32>,
}
impl PbTimestamp {
    fn as_millis(&self) -> Option<i64> {
        let secs = self.seconds?;
        if secs <= 0 {
            return None;
        }
        let nanos = i64::from(self.nanos.unwrap_or(0)).max(0);
        secs.checked_mul(1000)?.checked_add(nanos / 1_000_000)
    }
}
#[derive(Message)]
struct Usage {
    #[prost(uint64, optional, tag = "2")]
    input: Option<u64>,
    #[prost(uint64, optional, tag = "3")]
    output: Option<u64>,
    #[prost(uint64, optional, tag = "5")]
    cached: Option<u64>,
    #[prost(string, optional, tag = "11")]
    response_id: Option<String>,
}

// Antigravity conversation step protobuf fields for USER_INPUT (step_type = 14)
// and PLANNER_RESPONSE (step_type = 15) completion timestamps.
#[derive(Message)]
struct AntigravityStep {
    #[prost(message, optional, tag = "5")]
    metadata: Option<AntigravityStepMeta>,
    #[prost(message, optional, tag = "19")]
    user_input: Option<AntigravityUserInput>,
}
#[derive(Message)]
struct AntigravityStepMeta {
    #[prost(message, optional, tag = "1")]
    created_at: Option<PbTimestamp>,
    #[prost(message, optional, tag = "8")]
    completed_at: Option<PbTimestamp>,
    #[prost(string, optional, tag = "35")]
    response_id: Option<String>,
}
#[derive(Message)]
struct AntigravityUserInput {
    #[prost(string, optional, tag = "2")]
    user_response: Option<String>,
    #[prost(message, repeated, tag = "3")]
    items: Vec<AntigravityUserInputItem>,
}
#[derive(Message)]
struct AntigravityUserInputItem {
    #[prost(string, optional, tag = "1")]
    text: Option<String>,
}

fn antigravity_generation_duration_ms(
    ttft: Option<&PbDuration>,
    streaming: Option<&PbDuration>,
) -> Option<i64> {
    let a = ttft.and_then(PbDuration::as_millis);
    let b = streaming.and_then(PbDuration::as_millis);
    match (a, b) {
        (Some(x), Some(y)) => x.checked_add(y).filter(|&ms| ms > 0),
        (Some(x), None) | (None, Some(x)) => (x > 0).then_some(x),
        (None, None) => None,
    }
}

fn antigravity_planner_timestamps(db: &Connection) -> BTreeMap<String, i64> {
    let mut map = BTreeMap::new();
    let Ok(mut q) = db.prepare(
        "SELECT step_payload FROM steps WHERE step_type=15 AND step_format=0 ORDER BY idx",
    ) else {
        return map;
    };
    let Ok(mut rows) = q.query([]) else {
        return map;
    };
    while let Ok(Some(row)) = rows.next() {
        let Ok(val) = row.get_ref(0) else { continue };
        let Ok(blob) = val.as_blob() else { continue };
        if blob.len() > 32 * 1024 * 1024 {
            continue;
        }
        let Ok(step) = AntigravityStep::decode(blob) else {
            continue;
        };
        let Some(meta) = step.metadata else {
            continue;
        };
        let Some(rid) = meta
            .response_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if let Some(ts) = meta
            .completed_at
            .as_ref()
            .and_then(PbTimestamp::as_millis)
            .or_else(|| meta.created_at.as_ref().and_then(PbTimestamp::as_millis))
        {
            map.insert(rid.to_owned(), ts);
        }
    }
    map
}

/// Fallback context-window limit lookup by normalized model identifier when a
/// `gen_metadata` row omits its authoritative `context_budget.window.max_tokens`.
pub fn antigravity_model_context_limit(raw_model: &str) -> Option<u64> {
    let lower = raw_model.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    let normalized = lower
        .rsplit('/')
        .next()
        .unwrap_or(&lower)
        .split('(')
        .next()
        .unwrap_or(&lower)
        .trim()
        .replace([' ', '_'], "-");

    if normalized.starts_with("gemini-4")
        || normalized.contains("neon")
        || normalized.contains("hydrogen")
        || normalized.contains("flash-worker-agy")
    {
        return Some(512_000);
    }
    if normalized.starts_with("gemini-3.8") || normalized.starts_with("gemini-3-8") {
        return Some(256_000);
    }
    if normalized.starts_with("gemini-3")
        || normalized.starts_with("gemini-2.5")
        || normalized.starts_with("gemini-2-5")
        || normalized.starts_with("gemini-2.0")
        || normalized.starts_with("gemini-2-0")
    {
        return Some(1_048_576);
    }
    if normalized.starts_with("claude-") {
        if lower.contains("[1m]") || normalized.ends_with("-1m") || normalized.contains("-1m-") {
            return Some(1_000_000);
        }
        return Some(200_000);
    }
    if normalized.starts_with("gpt-5") {
        return Some(400_000);
    }
    if normalized.starts_with("gpt-4.1") || normalized.starts_with("gpt-4-1") {
        return Some(1_047_576);
    }
    if normalized.starts_with("gpt-4o") {
        return Some(128_000);
    }
    if normalized.starts_with("o3") || normalized.starts_with("o4") {
        return Some(200_000);
    }
    None
}

/// Lightweight lookup of the latest model string recorded in an Antigravity conversation DB.
pub fn antigravity_latest_model(db: &Connection) -> Option<String> {
    let mut q = db
        .prepare("SELECT data FROM gen_metadata ORDER BY idx DESC LIMIT 8")
        .ok()?;
    let mut rows = q.query([]).ok()?;
    while let Ok(Some(row)) = rows.next() {
        let Ok(val) = row.get_ref(0) else { continue };
        let Ok(blob) = val.as_blob() else { continue };
        if blob.len() > 32 * 1024 * 1024 {
            continue;
        }
        let Ok(gen_meta) = Generation::decode(blob) else {
            continue;
        };
        let Some(chat) = gen_meta.chat else {
            continue;
        };
        if let Some(model) = chat
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                chat.display
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
        {
            return Some(model.to_owned());
        }
    }
    None
}

pub fn antigravity_last_prompt(db: &Connection) -> Option<crate::prompt::PromptPreview> {
    let mut q = db
        .prepare("SELECT step_payload FROM steps WHERE step_type=14 AND step_format=0 ORDER BY idx DESC LIMIT 10")
        .ok()?;
    let mut rows = q.query([]).ok()?;
    while let Ok(Some(row)) = rows.next() {
        let Ok(val) = row.get_ref(0) else { continue };
        let Ok(blob) = val.as_blob() else { continue };
        if blob.len() > 32 * 1024 * 1024 {
            continue;
        }
        let Ok(step) = AntigravityStep::decode(blob) else {
            continue;
        };
        let Some(input) = step.user_input else {
            continue;
        };
        if let Some(raw) = input.user_response.as_deref()
            && let Some(prompt) = crate::prompt::extract_user_prompt(raw)
        {
            return Some(prompt);
        }
        let joined: Vec<&str> = input
            .items
            .iter()
            .filter_map(|item| item.text.as_deref())
            .map(crate::prompt::strip_injected_context)
            .filter(|s| !s.is_empty())
            .collect();
        if !joined.is_empty()
            && let Some(prompt) = crate::prompt::sanitize(&joined.join("\n"))
        {
            return Some(prompt);
        }
    }
    None
}

pub fn antigravity_prompt_from_path(path: &Path) -> Option<crate::prompt::PromptPreview> {
    if !path.is_file() {
        return None;
    }
    let db = read_db(path).ok()?;
    antigravity_last_prompt(&db)
}

pub fn hermes_last_prompt(db: &Connection, id: &str) -> Option<crate::prompt::PromptPreview> {
    let mut q = db
        .prepare(
            "SELECT content FROM messages WHERE session_id=? AND role='user' AND coalesce(active,1)=1 AND coalesce(display_kind,'')!='internal_notification' AND content IS NOT NULL AND content!='' ORDER BY id DESC LIMIT 5",
        )
        .or_else(|_| {
            db.prepare(
                "SELECT content FROM messages WHERE session_id=? AND role='user' AND content IS NOT NULL AND content!='' ORDER BY id DESC LIMIT 5",
            )
        })
        .ok()?;
    let mut rows = q.query([id]).ok()?;
    while let Ok(Some(row)) = rows.next() {
        let Ok(Some(content)) = row.get::<_, Option<String>>(0) else {
            continue;
        };
        if let Some(prompt) = crate::prompt::extract_user_prompt(&content) {
            return Some(prompt);
        }
    }
    None
}

pub fn hermes_prompt_from_home(home: &Path, id: &str) -> Option<crate::prompt::PromptPreview> {
    let path = home.join("state.db");
    if !path.is_file() {
        return None;
    }
    let db = read_db(&path).ok()?;
    hermes_last_prompt(&db, id)
}

fn opencode_last_prompt_db(db: &Connection, id: &str) -> Option<crate::prompt::PromptPreview> {
    let mut q = db
        .prepare(
            "SELECT json_extract(p.data,'$.text') FROM message m JOIN part p ON p.message_id=m.id WHERE m.session_id=? AND json_extract(m.data,'$.role')='user' AND json_extract(p.data,'$.type')='text' AND coalesce(json_extract(p.data,'$.synthetic'),0)=0 ORDER BY m.time_created DESC, p.time_created DESC LIMIT 5",
        )
        .ok()?;
    let mut rows = q.query([id]).ok()?;
    while let Ok(Some(row)) = rows.next() {
        let Ok(Some(text)) = row.get::<_, Option<String>>(0) else {
            continue;
        };
        if let Some(prompt) = crate::prompt::extract_user_prompt(&text) {
            return Some(prompt);
        }
    }
    None
}

pub fn opencode_last_prompt(home: &Path, id: &str) -> Option<crate::prompt::PromptPreview> {
    let path = home.join("opencode.db");
    if !path.is_file() {
        return None;
    }
    let db = read_db(&path).ok()?;
    opencode_last_prompt_db(&db, id)
}

fn claude_project_slug(project: &str) -> String {
    project
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' {
                ch
            } else {
                '-'
            }
        })
        .collect()
}

pub(crate) fn claude_prompt_from_line(line: &[u8]) -> Option<crate::prompt::PromptPreview> {
    if line.len() > MAX_CODEX_PROMPT_LINE_BYTES {
        return None;
    }
    let Ok(text) = std::str::from_utf8(line) else {
        return None;
    };
    if !text.contains("\"user\"") {
        return None;
    }
    #[derive(Deserialize)]
    struct ClaudeContentBlock {
        #[serde(rename = "type")]
        kind: Option<String>,
        text: Option<String>,
    }
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum ClaudeContent {
        Text(String),
        Blocks(Vec<ClaudeContentBlock>),
    }
    #[derive(Deserialize)]
    struct ClaudeMessage {
        role: Option<String>,
        content: Option<ClaudeContent>,
    }
    #[derive(Deserialize)]
    struct ClaudeEntry {
        #[serde(rename = "type")]
        kind: Option<String>,
        #[serde(rename = "isMeta", default)]
        is_meta: bool,
        message: Option<ClaudeMessage>,
    }
    let entry: ClaudeEntry = serde_json::from_slice(line).ok()?;
    if entry.is_meta || entry.kind.as_deref() != Some("user") {
        return None;
    }
    let msg = entry.message?;
    if msg.role.as_deref() != Some("user") {
        return None;
    }
    match msg.content? {
        ClaudeContent::Text(text) => crate::prompt::extract_user_prompt(&text),
        ClaudeContent::Blocks(blocks) => {
            let texts: Vec<&str> = blocks
                .iter()
                .filter(|b| b.kind.as_deref() == Some("text"))
                .filter_map(|b| b.text.as_deref())
                .map(crate::prompt::strip_injected_context)
                .filter(|s| !s.is_empty())
                .collect();
            if texts.is_empty() {
                None
            } else {
                crate::prompt::sanitize(&texts.join("\n"))
            }
        }
    }
}

pub(crate) fn resolve_claude_transcript(
    home: &Path,
    project: Option<&str>,
    id: &str,
) -> Option<PathBuf> {
    let projects = home.join("projects");
    let filename = format!("{id}.jsonl");
    if let Some(path) = project
        .map(|dir| projects.join(claude_project_slug(dir)).join(&filename))
        .filter(|path| path.is_file())
    {
        return Some(path);
    }
    if let Ok(entries) = std::fs::read_dir(&projects) {
        for entry in entries.take(200).flatten() {
            let path = entry.path().join(&filename);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    None
}

fn claude_prompt_from_file(path: &Path) -> Option<crate::prompt::PromptPreview> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    const CHUNK: u64 = 2 * 1024 * 1024;
    const MAX_SCAN: u64 = 8 * 1024 * 1024;
    let floor = len.saturating_sub(MAX_SCAN);
    let mut cursor = len;
    let mut carry = Vec::new();
    let mut buf = Vec::new();
    while cursor > floor {
        let start = cursor.saturating_sub(CHUNK).max(floor);
        let size = (cursor - start) as usize;
        file.seek(SeekFrom::Start(start)).ok()?;
        buf.resize(size, 0);
        file.read_exact(&mut buf).ok()?;
        if !carry.is_empty() {
            buf.extend_from_slice(&carry);
            carry.clear();
        }
        let mut lines = buf.split_inclusive(|c| *c == b'\n');
        let first = if start > 0 {
            lines.next().map(|s| s.to_vec())
        } else {
            None
        };
        let rest: Vec<&[u8]> = lines.collect();
        for line in rest.into_iter().rev() {
            if let Some(prompt) = claude_prompt_from_line(line) {
                return Some(prompt);
            }
        }
        if let Some(partial) = first
            && partial.len() <= MAX_CODEX_PROMPT_LINE_BYTES
        {
            carry = partial;
        }
        cursor = start;
    }
    if !carry.is_empty() && floor == 0 {
        return claude_prompt_from_line(&carry);
    }
    None
}

pub fn claude_code_last_prompt(
    home: &Path,
    project: Option<&str>,
    id: &str,
) -> Option<crate::prompt::PromptPreview> {
    if !crate::discovery::valid_id(id) || id.contains("..") {
        return None;
    }
    let path = resolve_claude_transcript(home, project, id)?;
    claude_prompt_from_file(&path)
}

pub fn hermes(db: &Connection, id: &str) -> Result<Option<LocalDetails>> {
    Ok(db.query_row("SELECT model,cwd,git_branch,input_tokens,output_tokens,cache_read_tokens,last_activity_at FROM sessions WHERE id=? AND ended_at IS NULL AND coalesce(archived,0)=0 AND coalesce(hidden,0)=0",[id],|r|{
        Ok(LocalDetails{model:r.get(0)?,project:r.get(1)?,branch:r.get(2)?,input:unsigned(r,3)?,output:unsigned(r,4)?,cached:unsigned(r,5)?,activity_at:r.get::<_,Option<f64>>(6)?.map(|t|(t*1000.)as i64),
            parent_session_id: session_parent(db,"SELECT parent_session_id FROM sessions WHERE id=? AND source='subagent'",id),
            last_prompt: hermes_last_prompt(db, id),
            ..Default::default()})
    }).optional()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_reads_spawn_parent_from_both_schema_versions() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE threads(id TEXT PRIMARY KEY, source TEXT)")
            .unwrap();
        db.execute(
            "INSERT INTO threads VALUES('child', ?)",
            [r#"{"subagent":{"thread_spawn":{"parent_thread_id":"legacy-parent"}}}"#],
        )
        .unwrap();
        assert_eq!(codex_parent(&db, "child").as_deref(), Some("legacy-parent"));
        assert_eq!(codex_parent(&db, "parent"), None);
        db.execute_batch(
            "CREATE TABLE thread_spawn_edges(parent_thread_id TEXT, child_thread_id TEXT PRIMARY KEY);
             INSERT INTO thread_spawn_edges VALUES('indexed-parent','child'), ('same','same');",
        ).unwrap();
        assert_eq!(
            codex_parent(&db, "child").as_deref(),
            Some("indexed-parent")
        );
        assert_eq!(codex_parent(&db, "same"), None);
    }

    #[test]
    fn codex_metadata_does_not_copy_content_or_count_the_model_window_as_usage() {
        let mut d = LocalDetails::default();
        codex_line(br#"{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":600,"output_tokens":55},"last_token_usage":{"total_tokens":42},"model_context_window":128000},"rate_limits":{"primary":{"window_minutes":300,"used_percent":16.0}}}}"#,&mut d);
        codex_line(br#"{"type":"response_item","payload":{"type":"function_call","name":"read_file","arguments":"PRIVATE-CONTENT"}}"#,&mut d);
        codex_line(br#"{"type":"event_msg","payload":{"type":"user_message","message":"PRIVATE-CONTENT token_count"}}"#,&mut d);
        assert_eq!(
            (d.input, d.output, d.context, d.limit),
            (Some(600), Some(55), Some(42), Some(128000))
        );
        assert_eq!(d.quotas.len(), 1);
        assert_eq!(d.last_operation.as_deref(), Some("도구 호출 · read_file"));
        assert!(
            !serde_json::to_string(&d)
                .unwrap()
                .contains("PRIVATE-CONTENT")
        );
    }
    #[test]
    fn antigravity_generation_duplicates_count_once() {
        let path = std::env::temp_dir().join(format!("{}.db", uuid::Uuid::new_v4()));
        let db = Connection::open(&path).unwrap();
        db.execute("CREATE TABLE gen_metadata(idx INTEGER,data BLOB)", [])
            .unwrap();
        let usage = Usage {
            input: Some(100),
            output: Some(15),
            cached: Some(6),
            response_id: Some("same".into()),
        };
        let bytes = Generation {
            chat: Some(Chat {
                usage: Some(usage),
                context_budget: None,
                ttft: None,
                streaming_duration: None,
                model: Some("test-model".into()),
                display: None,
            }),
        }
        .encode_to_vec();
        for i in 0..2 {
            db.execute(
                "INSERT INTO gen_metadata VALUES(?,?)",
                rusqlite::params![i, &bytes],
            )
            .unwrap();
        }
        let mut cache = Cache::default();
        let d = cache.antigravity(&path).unwrap();
        assert_eq!(
            (d.input, d.output, d.cached),
            (Some(100), Some(15), Some(6))
        );
        drop(db);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn antigravity_extracts_tps_context_window_and_speed_samples() {
        let path = std::env::temp_dir().join(format!("agy-telemetry-{}.db", uuid::Uuid::new_v4()));
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE gen_metadata(idx INTEGER, data BLOB);
             CREATE TABLE steps(idx INTEGER PRIMARY KEY, step_type INTEGER, step_format INTEGER, step_payload BLOB);",
        )
        .unwrap();

        // Turn 1: 12,000 prompt tokens, 400 output, 8s total (5s TTFT + 3s streaming) => 50 tok/s
        let g0 = Generation {
            chat: Some(Chat {
                usage: Some(Usage {
                    input: Some(12_000),
                    output: Some(400),
                    cached: Some(0),
                    response_id: Some("resp-1".into()),
                }),
                context_budget: Some(ContextBudget {
                    window: Some(ContextWindowInfo {
                        used_tokens: Some(12_500),
                        max_tokens: Some(512_000),
                    }),
                }),
                ttft: Some(PbDuration {
                    seconds: Some(5),
                    nanos: Some(0),
                }),
                streaming_duration: Some(PbDuration {
                    seconds: Some(3),
                    nanos: Some(0),
                }),
                model: Some("gemini-4-neon".into()),
                display: Some("Gemini 4 Neon (High)".into()),
            }),
        }
        .encode_to_vec();

        // Turn 2: 3,000 non-cached + 15,000 cached = 18,000 latest context (NOT cumulative 30,000),
        // 1,000 output over 10s (4s TTFT + 6s streaming) => 100 tok/s.
        let g1 = Generation {
            chat: Some(Chat {
                usage: Some(Usage {
                    input: Some(3_000),
                    output: Some(1_000),
                    cached: Some(15_000),
                    response_id: Some("resp-2".into()),
                }),
                context_budget: Some(ContextBudget {
                    window: Some(ContextWindowInfo {
                        used_tokens: Some(17_800),
                        max_tokens: Some(512_000),
                    }),
                }),
                ttft: Some(PbDuration {
                    seconds: Some(4),
                    nanos: Some(0),
                }),
                streaming_duration: Some(PbDuration {
                    seconds: Some(6),
                    nanos: Some(0),
                }),
                model: Some("gemini-4-neon".into()),
                display: Some("Gemini 4 Neon (High)".into()),
            }),
        }
        .encode_to_vec();

        let s1 = AntigravityStep {
            metadata: Some(AntigravityStepMeta {
                created_at: Some(PbTimestamp {
                    seconds: Some(1_796_787_300),
                    nanos: Some(0),
                }),
                completed_at: Some(PbTimestamp {
                    seconds: Some(1_796_787_308),
                    nanos: Some(0),
                }),
                response_id: Some("resp-1".into()),
            }),
            user_input: None,
        }
        .encode_to_vec();

        let s2 = AntigravityStep {
            metadata: Some(AntigravityStepMeta {
                created_at: Some(1_796_787_310).map(|seconds| PbTimestamp {
                    seconds: Some(seconds),
                    nanos: Some(0),
                }),
                completed_at: Some(PbTimestamp {
                    seconds: Some(1_796_787_320),
                    nanos: Some(500_000_000),
                }),
                response_id: Some("resp-2".into()),
            }),
            user_input: None,
        }
        .encode_to_vec();

        db.execute(
            "INSERT INTO gen_metadata VALUES(0, ?1), (1, ?2)",
            rusqlite::params![&g0, &g1],
        )
        .unwrap();
        db.execute(
            "INSERT INTO steps VALUES(1, 15, 0, ?1), (5, 15, 0, ?2)",
            rusqlite::params![&s1, &s2],
        )
        .unwrap();

        let mut cache = Cache::default();
        let d = cache.antigravity(&path).unwrap();
        assert_eq!(d.model.as_deref(), Some("gemini-4-neon"));
        // Cumulative totals across both turns.
        assert_eq!(
            (d.input, d.output, d.cached),
            (Some(15_000), Some(1_400), Some(15_000))
        );
        // Latest turn context occupancy & authoritative window limit.
        assert_eq!(d.context, Some(18_000));
        assert_eq!(d.limit, Some(512_000));
        // Latest turn end-to-end generation TPS.
        assert!((d.output_rate.unwrap() - 100.0).abs() < 1e-6);
        assert_eq!(d.interval_ms, Some(10_000));
        // Per-generation speed history extracted from PLANNER_RESPONSE completion timestamps.
        assert_eq!(d.speed_samples.len(), 2);
        assert_eq!(d.speed_samples[0].0, 1_796_787_308_000);
        assert!((d.speed_samples[0].1 - 50.0).abs() < 1e-6);
        assert_eq!(d.speed_samples[1].0, 1_796_787_320_500);
        assert!((d.speed_samples[1].1 - 100.0).abs() < 1e-6);
        // speed_samples must never serialize into local details JSON.
        assert!(!serde_json::to_string(&d).unwrap().contains("speed_samples"));
        assert_eq!(
            antigravity_latest_model(&db).as_deref(),
            Some("gemini-4-neon")
        );

        // Model-name fallback limit lookup when context_budget is omitted.
        assert_eq!(
            antigravity_model_context_limit("models/gemini-4-neon (High)"),
            Some(512_000)
        );
        assert_eq!(
            antigravity_model_context_limit("gemini-3.8-flash"),
            Some(256_000)
        );
        assert_eq!(
            antigravity_model_context_limit("google/gemini-2.5-pro"),
            Some(1_048_576)
        );
        assert_eq!(
            antigravity_model_context_limit("anthropic/claude-sonnet-4"),
            Some(200_000)
        );
        assert_eq!(
            antigravity_model_context_limit("claude-opus-4[1m]"),
            Some(1_000_000)
        );
        assert_eq!(antigravity_model_context_limit("gpt-5.4"), Some(400_000));
        assert_eq!(antigravity_model_context_limit("gpt-4o"), Some(128_000));
        assert_eq!(
            antigravity_model_context_limit("unknown-custom-model"),
            None
        );

        drop(db);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn antigravity_extracts_latest_user_prompt_with_items_fallback_and_no_serialization() {
        let path = std::env::temp_dir().join(format!("agy-prompt-{}.db", uuid::Uuid::new_v4()));
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE gen_metadata(idx INTEGER, data BLOB);
             CREATE TABLE steps(idx INTEGER PRIMARY KEY, step_type INTEGER, step_format INTEGER, step_payload BLOB);",
        )
        .unwrap();

        let step0 = AntigravityStep {
            metadata: None,
            user_input: Some(AntigravityUserInput {
                user_response: Some("첫 번째 질문입니다".into()),
                items: vec![],
            }),
        }
        .encode_to_vec();
        let step5 = AntigravityStep {
            metadata: None,
            user_input: Some(AntigravityUserInput {
                user_response: Some(
                    "You are working inside Orca, a multi-agent IDE.\n---\n\n=== TASK ===\n각 세션 제목 하단에 마지막 프롬프트 표시"
                        .into(),
                ),
                items: vec![],
            }),
        }
        .encode_to_vec();
        let step8 = AntigravityStep {
            metadata: None,
            user_input: Some(AntigravityUserInput {
                user_response: None,
                items: vec![
                    AntigravityUserInputItem {
                        text: Some("[Orca: reminder]".into()),
                    },
                    AntigravityUserInputItem {
                        text: Some("아이템 기반 최신 프롬프트 🚀".into()),
                    },
                ],
            }),
        }
        .encode_to_vec();
        // A later system-only step should be skipped in favor of the last real user input.
        let step9 = AntigravityStep {
            metadata: None,
            user_input: Some(AntigravityUserInput {
                user_response: Some("[Orca: status ping only]".into()),
                items: vec![],
            }),
        }
        .encode_to_vec();

        db.execute(
            "INSERT INTO steps VALUES(0, 14, 0, ?1), (5, 14, 0, ?2)",
            rusqlite::params![&step0, &step5],
        )
        .unwrap();

        let mut cache = Cache::default();
        let details = cache.antigravity(&path).unwrap();
        assert_eq!(
            details.last_prompt.as_ref().map(|p| p.text.as_str()),
            Some("각 세션 제목 하단에 마지막 프롬프트 표시")
        );
        assert!(
            !serde_json::to_string(&details)
                .unwrap()
                .contains("마지막 프롬프트")
        );

        db.execute(
            "INSERT INTO steps VALUES(8, 14, 0, ?1), (9, 14, 0, ?2)",
            rusqlite::params![&step8, &step9],
        )
        .unwrap();
        assert_eq!(
            antigravity_last_prompt(&db)
                .as_ref()
                .map(|p| p.text.as_str()),
            Some("아이템 기반 최신 프롬프트 🚀")
        );

        drop(db);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn codex_extracts_and_retains_latest_user_prompt_across_completion_and_large_tail() {
        let dir = std::env::temp_dir().join(format!("codex-prompt-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("sessions")).unwrap();
        let rollout = dir.join("sessions/rollout.jsonl");
        let db = Connection::open(dir.join("state_5.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE threads(id TEXT PRIMARY KEY, rollout_path TEXT, cwd TEXT, model TEXT, git_branch TEXT, tokens_used INTEGER, preview TEXT, first_user_message TEXT);",
        )
        .unwrap();
        let id = "01a24b27-b292-7c11-a505-d43547f5dae5";
        db.execute(
            "INSERT INTO threads VALUES(?1, ?2, '/repo', 'gpt-5', 'main', 1200, 'DB 폴백 프롬프트', 'DB 첫 프롬프트')",
            rusqlite::params![id, rollout.to_str().unwrap()],
        )
        .unwrap();

        let mut content = String::new();
        // System-only user message at start must be ignored.
        content.push_str(
            r##"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"# AGENTS.md instructions for /repo"},{"type":"input_text","text":"<environment_context><cwd>/repo</cwd></environment_context>"}]}}"##,
        );
        content.push('\n');
        // Real user prompt with <orca_context> prefix and image wrapper tags.
        content.push_str(
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<orca_context>meta</orca_context>\n첫 번째 진짜 프롬프트"},{"type":"input_text","text":"<image name=[Image #1] path=\"/tmp/a.png\">"},{"type":"input_image","image_url":"data:image/png;base64,AAAA"},{"type":"input_text","text":"</image>"}]}}"#,
        );
        content.push('\n');
        // Pad > 2.2 MiB of non-user lines so the initial 2 MiB tail skips past the prompt above,
        // exercising `codex_backscan_prompt`!
        let filler = format!(
            "{{\"type\":\"response_item\",\"payload\":{{\"type\":\"reasoning\",\"summary\":\"{}\"}}}}\n",
            "x".repeat(4096)
        );
        for _ in 0..600 {
            content.push_str(&filler);
        }
        content.push_str(
            r#"{"timestamp":"2026-12-06T12:00:00Z","type":"event_msg","payload":{"type":"task_complete"}}"#,
        );
        content.push('\n');
        std::fs::write(&rollout, &content).unwrap();

        let mut cache = Cache::default();
        let details = cache.codex(&dir, id).unwrap();
        assert_eq!(details.state, Some(crate::AgentState::Done));
        assert_eq!(
            details.last_prompt.as_ref().map(|p| p.text.as_str()),
            Some("첫 번째 진짜 프롬프트")
        );
        assert!(
            !serde_json::to_string(&details)
                .unwrap()
                .contains("첫 번째 진짜 프롬프트")
        );

        // Append a second turn with [Orca: ...] preamble and verify it replaces the prior prompt.
        use std::io::Write;
        std::fs::OpenOptions::new()
            .append(true)
            .open(&rollout)
            .unwrap()
            .write_all(
                concat!(
                    r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"[Orca: status update]"},{"type":"input_text","text":"두 번째 턴 프롬프트"}]}}"#,
                    "\n",
                    r#"{"timestamp":"2026-12-06T12:05:00Z","type":"event_msg","payload":{"type":"task_complete"}}"#,
                    "\n",
                )
                .as_bytes(),
            )
            .unwrap();
        let updated = cache.codex(&dir, id).unwrap();
        assert_eq!(
            updated.last_prompt.as_ref().map(|p| p.text.as_str()),
            Some("두 번째 턴 프롬프트")
        );

        // Empty rollout falls back to SQLite `threads.preview`.
        std::fs::write(&rollout, b"").unwrap();
        let fallback = cache.codex(&dir, id).unwrap();
        assert_eq!(
            fallback.last_prompt.as_ref().map(|p| p.text.as_str()),
            Some("DB 폴백 프롬프트")
        );

        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn hermes_opencode_and_claude_code_extract_last_user_prompts() {
        let dir = std::env::temp_dir().join(format!("providers-prompt-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        // Hermes state.db
        let hermes_dir = dir.join("hermes");
        std::fs::create_dir_all(&hermes_dir).unwrap();
        let hdb = Connection::open(hermes_dir.join("state.db")).unwrap();
        hdb.execute_batch(
            "CREATE TABLE messages(id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT, role TEXT, content TEXT, active INTEGER, display_kind TEXT);
             INSERT INTO messages(session_id, role, content, active, display_kind) VALUES
               ('h1', 'user', '이전 Hermes 질문', 1, NULL),
               ('h1', 'assistant', '응답', 1, NULL),
               ('h1', 'user', '최신 Hermes 프롬프트', 1, NULL),
               ('h1', 'user', '내부 알림', 1, 'internal_notification');",
        )
        .unwrap();
        assert_eq!(
            hermes_prompt_from_home(&hermes_dir, "h1")
                .as_ref()
                .map(|p| p.text.as_str()),
            Some("최신 Hermes 프롬프트")
        );
        drop(hdb);

        // OpenCode opencode.db
        let oc_dir = dir.join("opencode");
        std::fs::create_dir_all(&oc_dir).unwrap();
        let odb = Connection::open(oc_dir.join("opencode.db")).unwrap();
        odb.execute_batch(
            "CREATE TABLE message(id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, data TEXT);
             CREATE TABLE part(id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT, time_created INTEGER, data TEXT);
             INSERT INTO message VALUES
               ('m1', 'oc1', 100, '{\"role\":\"user\"}'),
               ('m2', 'oc1', 200, '{\"role\":\"user\"}');
             INSERT INTO part VALUES
               ('p1', 'm1', 'oc1', 100, '{\"type\":\"text\",\"text\":\"OpenCode 최신 프롬프트\"}'),
               ('p2', 'm2', 'oc1', 200, '{\"type\":\"text\",\"synthetic\":true,\"text\":\"합성 시스템 텍스트\"}');",
        )
        .unwrap();
        assert_eq!(
            opencode_last_prompt(&oc_dir, "oc1")
                .as_ref()
                .map(|p| p.text.as_str()),
            Some("OpenCode 최신 프롬프트")
        );
        drop(odb);

        // Claude Code transcript JSONL
        let claude_dir = dir.join("claude");
        let proj_dir = claude_dir.join("projects/-tmp-sample");
        std::fs::create_dir_all(&proj_dir).unwrap();
        std::fs::write(
            proj_dir.join("sess-1.jsonl"),
            concat!(
                "{\"type\":\"user\",\"isMeta\":false,\"message\":{\"role\":\"user\",\"content\":\"첫 Claude 프롬프트\"}}\n",
                "{\"type\":\"user\",\"isMeta\":true,\"message\":{\"role\":\"user\",\"content\":\"메타 프롬프트\"}}\n",
                "{\"type\":\"user\",\"isMeta\":false,\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"tool_result\",\"content\":\"ignored\"}]}}\n",
                "{\"type\":\"user\",\"isMeta\":false,\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"<system-reminder>skip</system-reminder>최신 Claude 블록 프롬프트\"}]}}\n"
            ),
        )
        .unwrap();
        assert_eq!(
            claude_code_last_prompt(&claude_dir, Some("/tmp/sample"), "sess-1")
                .as_ref()
                .map(|p| p.text.as_str()),
            Some("최신 Claude 블록 프롬프트")
        );

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cache_invalidates_on_db_wal_file_git_branch_and_clear() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("cache-inval-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut cache = Cache::default();

        // 1. Antigravity conversation DB in WAL mode + in-place step append within same second.
        let agy_db_path = dir.join("conv-1.db");
        let agy_db = Connection::open(&agy_db_path).unwrap();
        agy_db
            .execute_batch(
                "PRAGMA journal_mode=WAL;
                 CREATE TABLE gen_metadata(idx INTEGER, data BLOB);
                 CREATE TABLE steps(idx INTEGER PRIMARY KEY, step_type INTEGER, step_format INTEGER, step_payload BLOB);",
            )
            .unwrap();
        let step1 = AntigravityStep {
            metadata: None,
            user_input: Some(AntigravityUserInput {
                user_response: Some("첫 번째 WAL 프롬프트".into()),
                items: vec![],
            }),
        }
        .encode_to_vec();
        agy_db
            .execute("INSERT INTO steps VALUES(1, 14, 0, ?1)", [&step1])
            .unwrap();
        assert_eq!(
            cache
                .antigravity_prompt(&agy_db_path)
                .as_ref()
                .map(|p| p.text.as_str()),
            Some("첫 번째 WAL 프롬프트")
        );
        // Immediate update in WAL mode must invalidate cache even within same mtime second.
        let step2 = AntigravityStep {
            metadata: None,
            user_input: Some(AntigravityUserInput {
                user_response: Some("두 번째 WAL 프롬프트".into()),
                items: vec![],
            }),
        }
        .encode_to_vec();
        agy_db
            .execute("INSERT INTO steps VALUES(2, 14, 0, ?1)", [&step2])
            .unwrap();
        assert_eq!(
            cache
                .antigravity_prompt(&agy_db_path)
                .as_ref()
                .map(|p| p.text.as_str()),
            Some("두 번째 WAL 프롬프트")
        );
        drop(agy_db);

        // 2. Antigravity conversation_summaries.db status transition invalidation.
        let agy_home = dir.join("agy-home");
        std::fs::create_dir_all(&agy_home).unwrap();
        let sum_db = Connection::open(agy_home.join("conversation_summaries.db")).unwrap();
        sum_db
            .execute_batch(
                "CREATE TABLE conversation_summaries(conversation_id TEXT PRIMARY KEY, status TEXT, killed INTEGER);
                 INSERT INTO conversation_summaries VALUES('c1', 'CASCADE_RUN_STATUS_RUNNING', 0);",
            )
            .unwrap();
        assert_eq!(
            cache.antigravity_summary(&agy_home, "c1"),
            Some(crate::AgentState::Working)
        );
        sum_db
            .execute(
                "UPDATE conversation_summaries SET status='CASCADE_RUN_STATUS_IDLE' WHERE conversation_id='c1'",
                [],
            )
            .unwrap();
        assert_eq!(
            cache.antigravity_summary(&agy_home, "c1"),
            Some(crate::AgentState::Done)
        );
        drop(sum_db);

        // 3. OpenCode DB update invalidation.
        let oc_home = dir.join("opencode");
        std::fs::create_dir_all(&oc_home).unwrap();
        let odb = Connection::open(oc_home.join("opencode.db")).unwrap();
        odb.execute_batch(
            "CREATE TABLE session(id TEXT PRIMARY KEY, parent_id TEXT);
             CREATE TABLE message(id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, data TEXT);
             CREATE TABLE part(id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT, time_created INTEGER, data TEXT);
             INSERT INTO session VALUES('oc1', NULL);
             INSERT INTO message VALUES('m1', 'oc1', 100, '{\"role\":\"user\"}');
             INSERT INTO part VALUES('p1', 'm1', 'oc1', 100, '{\"type\":\"text\",\"text\":\"초기 OpenCode\"}');",
        )
        .unwrap();
        assert_eq!(
            cache.opencode(&oc_home, "oc1").1.map(|p| p.text),
            Some("초기 OpenCode".into())
        );
        odb.execute(
            "INSERT INTO message VALUES('m2', 'oc1', 200, '{\"role\":\"user\"}')",
            [],
        )
        .unwrap();
        odb.execute(
            "INSERT INTO part VALUES('p2', 'm2', 'oc1', 200, '{\"type\":\"text\",\"text\":\"갱신된 OpenCode\"}')",
            [],
        )
        .unwrap();
        assert_eq!(
            cache.opencode(&oc_home, "oc1").1.map(|p| p.text),
            Some("갱신된 OpenCode".into())
        );
        drop(odb);

        // 4. Hermes state.db update + cached route entries with expires_at evaluated dynamically.
        let hermes_home = dir.join("hermes");
        std::fs::create_dir_all(&hermes_home).unwrap();
        let hdb = Connection::open(hermes_home.join("state.db")).unwrap();
        hdb.execute_batch(
            "CREATE TABLE sessions(id TEXT PRIMARY KEY, model TEXT, cwd TEXT, git_branch TEXT, input_tokens INTEGER, output_tokens INTEGER, cache_read_tokens INTEGER, last_activity_at REAL, ended_at INTEGER, archived INTEGER, hidden INTEGER, parent_session_id TEXT, source TEXT);
             CREATE TABLE messages(id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT, role TEXT, content TEXT, active INTEGER, display_kind TEXT);
             CREATE TABLE gateway_routing(entry_json TEXT);
             CREATE TABLE session_turn_leases(conversation_id TEXT, expires_at REAL);
             INSERT INTO sessions VALUES('h1','claude','/repo','main',10,5,0,1700000000.0,NULL,0,0,NULL,'cli');
             INSERT INTO messages(session_id, role, content, active, display_kind) VALUES('h1','user','Hermes 1',1,NULL);
             INSERT INTO gateway_routing VALUES('{\"session_id\":\"h1\",\"platform\":\"telegram\",\"expiry_finalized\":0,\"suspended\":0}');
             INSERT INTO session_turn_leases VALUES('h1', 1700000100.0);",
        )
        .unwrap();
        assert_eq!(
            cache
                .hermes_prompt(&hermes_home, "h1")
                .as_ref()
                .map(|p| p.text.as_str()),
            Some("Hermes 1")
        );
        let routes = cache.hermes_routes_cached(&hermes_home).unwrap();
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].id, "h1");
        assert_eq!(routes[0].lease_expires_at, Some(1700000100.0));
        // Update message & lease in DB -> cache invalidates and reads updated values.
        hdb.execute(
            "INSERT INTO messages(session_id, role, content, active, display_kind) VALUES('h1','user','Hermes 2',1,NULL)",
            [],
        )
        .unwrap();
        hdb.execute(
            "UPDATE session_turn_leases SET expires_at=1700000500.0 WHERE conversation_id='h1'",
            [],
        )
        .unwrap();
        assert_eq!(
            cache
                .hermes_prompt(&hermes_home, "h1")
                .as_ref()
                .map(|p| p.text.as_str()),
            Some("Hermes 2")
        );
        let routes2 = cache.hermes_routes_cached(&hermes_home).unwrap();
        assert_eq!(routes2[0].lease_expires_at, Some(1700000500.0));
        drop(hdb);

        // 5. Claude Code JSONL append invalidation.
        let claude_home = dir.join("claude");
        let proj_dir = claude_home.join("projects/-tmp-cache");
        std::fs::create_dir_all(&proj_dir).unwrap();
        let transcript = proj_dir.join("sess-c.jsonl");
        std::fs::write(
            &transcript,
            "{\"type\":\"user\",\"isMeta\":false,\"message\":{\"role\":\"user\",\"content\":\"Claude 1\"}}\n",
        )
        .unwrap();
        assert_eq!(
            cache
                .claude_code_prompt(&claude_home, Some("/tmp/cache"), "sess-c")
                .as_ref()
                .map(|p| p.text.as_str()),
            Some("Claude 1")
        );
        std::fs::OpenOptions::new()
            .append(true)
            .open(&transcript)
            .unwrap()
            .write_all(
                b"{\"type\":\"user\",\"isMeta\":false,\"message\":{\"role\":\"user\",\"content\":\"Claude 2\"}}\n",
            )
            .unwrap();
        assert_eq!(
            cache
                .claude_code_prompt(&claude_home, Some("/tmp/cache"), "sess-c")
                .as_ref()
                .map(|p| p.text.as_str()),
            Some("Claude 2")
        );

        // 6. Git HEAD branch switch invalidation + Cache::clear().
        let repo = dir.join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        assert_eq!(
            cache.git_branch(repo.to_str().unwrap()).as_deref(),
            Some("main")
        );
        std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/feat/perf\n").unwrap();
        assert_eq!(
            cache.git_branch(repo.to_str().unwrap()).as_deref(),
            Some("feat/perf")
        );

        cache.clear();
        assert_eq!(
            cache.git_branch(repo.to_str().unwrap()).as_deref(),
            Some("feat/perf")
        );

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn antigravity_summary_reads_modified_time_killed_and_falls_back_on_legacy_schema() {
        let dir = std::env::temp_dir().join(format!("aitm-agy-sum-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("conversation_summaries.db");
        let db = Connection::open(&db_path).unwrap();
        db.execute_batch(
            "CREATE TABLE conversation_summaries(
                conversation_id TEXT PRIMARY KEY,
                status TEXT NOT NULL,
                killed NUMERIC NOT NULL DEFAULT 0,
                last_modified_time DATETIME NOT NULL
            );
            INSERT INTO conversation_summaries VALUES
                ('idle-ok', 'CASCADE_RUN_STATUS_IDLE', 0, '2026-12-06 12:19:15.116375+00:00'),
                ('idle-zero', 'CASCADE_RUN_STATUS_IDLE', 0, '0001-01-01 00:00:00+00:00'),
                ('running', 'CASCADE_RUN_STATUS_RUNNING', 0, '2026-12-06 12:20:00+00:00'),
                ('killed-conv', 'CASCADE_RUN_STATUS_RUNNING', 1, '0001-01-01 00:00:00+00:00');",
        )
        .unwrap();

        let mut cache = Cache::default();
        let idle = cache.antigravity_summary_entry(&dir, "idle-ok").unwrap();
        assert_eq!(idle.state, Some(crate::AgentState::Done));
        assert!(!idle.killed);
        assert!(idle.modified_at.is_some_and(|ms| ms > 1_700_000_000_000));

        let zero = cache.antigravity_summary_entry(&dir, "idle-zero").unwrap();
        assert_eq!(zero.state, Some(crate::AgentState::Done));
        assert_eq!(zero.modified_at, None);

        let running = cache.antigravity_summary_entry(&dir, "running").unwrap();
        assert_eq!(running.state, Some(crate::AgentState::Working));
        assert!(!running.killed);

        let killed = cache
            .antigravity_summary_entry(&dir, "killed-conv")
            .unwrap();
        assert_eq!(killed.state, Some(crate::AgentState::Done));
        assert!(killed.killed);
        assert_eq!(killed.modified_at, None);
        drop(db);

        // Legacy schema without last_modified_time degrades gracefully.
        let legacy_dir = dir.join("legacy");
        std::fs::create_dir_all(&legacy_dir).unwrap();
        let legacy_db = Connection::open(legacy_dir.join("conversation_summaries.db")).unwrap();
        legacy_db
            .execute_batch(
                "CREATE TABLE conversation_summaries(conversation_id TEXT, status TEXT, killed INTEGER);
                 INSERT INTO conversation_summaries VALUES('c1', 'CASCADE_RUN_STATUS_IDLE', 0);",
            )
            .unwrap();
        let legacy = cache.antigravity_summary_entry(&legacy_dir, "c1").unwrap();
        assert_eq!(legacy.state, Some(crate::AgentState::Done));
        assert_eq!(legacy.modified_at, None);
        drop(legacy_db);

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn orca_domain_reader_parses_handles_outcomes_and_handles_missing_or_altered_schemas() {
        let dir = std::env::temp_dir().join(format!("aitm-orca-dom-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut cache = Cache::default();

        // Missing file -> graceful None.
        assert!(cache.orca_domain(&dir.join("missing.db")).is_none());

        // Altered schema without agent_session_records -> graceful None.
        let wrong_path = dir.join("wrong.db");
        {
            let db = Connection::open(&wrong_path).unwrap();
            db.execute("CREATE TABLE unrelated(id TEXT)", []).unwrap();
        }
        assert!(cache.orca_domain(&wrong_path).is_none());

        // Schema without virtual adopted_native_id column still falls back to providerHandleChain.
        let fallback_path = dir.join("fallback.db");
        {
            let db = Connection::open(&fallback_path).unwrap();
            db.execute_batch(
                "CREATE TABLE agent_session_records(session_id TEXT PRIMARY KEY, record_json TEXT NOT NULL);",
            )
            .unwrap();
            db.execute(
                "INSERT INTO agent_session_records VALUES(?1, ?2)",
                rusqlite::params![
                    "0d734bf9-02c0-4b44-ad8c-2da1c06c079c",
                    serde_json::json!({
                        "provider": "antigravity",
                        "providerHandleChain": [
                            {"handle": {"nativeId": "98388975-71f8-4ae1-965b-d7776f550e82"}}
                        ],
                        "lastTurn": {"state": "settled", "outcome": "success", "at": 1796569499934i64}
                    })
                    .to_string()
                ],
            )
            .unwrap();
            db.execute(
                "INSERT INTO agent_session_records VALUES(?1, ?2)",
                rusqlite::params![
                    "077a4570-df5e-4e97-9352-117847466cb7",
                    serde_json::json!({
                        "provider": "codex",
                        "providerHandleChain": [
                            {"handle": {"threadId": "01a23067-6e2f-7a92-886a-e84b5c8c36e1"}}
                        ],
                        "lastTurn": {"state": "settled", "outcome": "cancellation", "at": 1796108443755i64}
                    })
                    .to_string()
                ],
            )
            .unwrap();
            db.execute(
                "INSERT INTO agent_session_records VALUES(?1, ?2)",
                rusqlite::params![
                    "fail-orca-id",
                    serde_json::json!({
                        "provider": "codex",
                        "lastTurn": {"state": "settled", "outcome": "failure", "at": 1796108555000i64}
                    })
                    .to_string()
                ],
            )
            .unwrap();
            db.execute(
                "INSERT INTO agent_session_records VALUES(?1, ?2)",
                rusqlite::params![
                    "open-orca-id",
                    serde_json::json!({
                        "provider": "antigravity",
                        "lastTurn": {"state": "open", "outcome": null, "at": 1796108666000i64}
                    })
                    .to_string()
                ],
            )
            .unwrap();
            // Invalid JSON row must be ignored without breaking valid rows.
            db.execute(
                "INSERT INTO agent_session_records VALUES('bad', '{not-json')",
                [],
            )
            .unwrap();
        }

        let snap = cache.orca_domain(&fallback_path).unwrap();
        assert_eq!(
            snap.native_id_for_orca("Antigravity", "0d734bf9-02c0-4b44-ad8c-2da1c06c079c"),
            Some("98388975-71f8-4ae1-965b-d7776f550e82")
        );
        assert_eq!(
            snap.orca_id_for_native("Antigravity", "98388975-71f8-4ae1-965b-d7776f550e82"),
            Some("0d734bf9-02c0-4b44-ad8c-2da1c06c079c")
        );
        assert_eq!(
            snap.get_by_orca("Antigravity", "0d734bf9-02c0-4b44-ad8c-2da1c06c079c")
                .unwrap()
                .last_turn_settled,
            Some(OrcaTurnEnd {
                at: 1796569499934,
                outcome: Outcome::Completed
            })
        );
        assert_eq!(
            snap.get_by_orca("Codex", "077a4570-df5e-4e97-9352-117847466cb7")
                .unwrap()
                .last_turn_settled,
            Some(OrcaTurnEnd {
                at: 1796108443755,
                outcome: Outcome::Interrupted
            })
        );
        assert_eq!(
            snap.get_by_orca("Codex", "fail-orca-id")
                .unwrap()
                .last_turn_settled,
            Some(OrcaTurnEnd {
                at: 1796108555000,
                outcome: Outcome::Failed
            })
        );
        assert_eq!(
            snap.get_by_orca("Antigravity", "open-orca-id")
                .unwrap()
                .last_turn_settled,
            None
        );

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn git_branch_resolves_worktree_gitdir_files_and_invalidates() {
        let dir = std::env::temp_dir().join(format!("aitm-worktree-git-{}", uuid::Uuid::new_v4()));
        let main_git = dir.join("repo/.git/worktrees/feat-a");
        let other_git = dir.join("repo/.git/worktrees/feat-b");
        let wt_abs = dir.join("workspaces/feat-a");
        let wt_rel = dir.join("workspaces/feat-rel");
        let wt_bad = dir.join("workspaces/feat-bad");
        std::fs::create_dir_all(&main_git).unwrap();
        std::fs::create_dir_all(&other_git).unwrap();
        std::fs::create_dir_all(&wt_abs).unwrap();
        std::fs::create_dir_all(&wt_rel).unwrap();
        std::fs::create_dir_all(&wt_bad).unwrap();

        std::fs::write(main_git.join("HEAD"), "ref: refs/heads/feat/worktree-a\n").unwrap();
        std::fs::write(other_git.join("HEAD"), "ref: refs/heads/feat/worktree-b\n").unwrap();
        std::fs::write(
            wt_abs.join(".git"),
            format!("gitdir: {}\n", main_git.display()),
        )
        .unwrap();
        std::fs::write(
            wt_rel.join(".git"),
            "gitdir: ../../repo/.git/worktrees/feat-a\r\n",
        )
        .unwrap();
        std::fs::write(wt_bad.join(".git"), "not-a-gitdir-line\n").unwrap();

        let mut cache = Cache::default();
        assert_eq!(
            cache.git_branch(wt_abs.to_str().unwrap()).as_deref(),
            Some("feat/worktree-a")
        );
        assert_eq!(
            cache.git_branch(wt_rel.to_str().unwrap()).as_deref(),
            Some("feat/worktree-a")
        );
        assert_eq!(cache.git_branch(wt_bad.to_str().unwrap()), None);

        // Switching branches inside the worktree HEAD must invalidate the cache.
        std::fs::write(
            main_git.join("HEAD"),
            "ref: refs/heads/feat/worktree-switched\n",
        )
        .unwrap();
        assert_eq!(
            cache.git_branch(wt_abs.to_str().unwrap()).as_deref(),
            Some("feat/worktree-switched")
        );

        // Repointing the `.git` file to another worktree dir must also invalidate the cache.
        std::fs::write(
            wt_abs.join(".git"),
            format!("gitdir: {} \n", other_git.display()),
        )
        .unwrap();
        assert_eq!(
            cache.git_branch(wt_abs.to_str().unwrap()).as_deref(),
            Some("feat/worktree-b")
        );

        // Detached HEAD returns None cleanly.
        std::fs::write(
            other_git.join("HEAD"),
            "0123456789abcdef0123456789abcdef01234567\n",
        )
        .unwrap();
        assert_eq!(cache.git_branch(wt_abs.to_str().unwrap()), None);

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn codex_line_tracks_custom_tool_call_last_operation() {
        let mut d = LocalDetails::default();
        codex_line(
            br#"{"timestamp":"2026-12-09T10:00:05Z","type":"response_item","payload":{"type":"custom_tool_call","name":"exec","call_id":"c1","input":"SECRET_COMMAND_PAYLOAD"}}"#,
            &mut d,
        );
        assert_eq!(d.last_operation.as_deref(), Some("도구 호출 · exec"));
        assert!(d.activity_at.is_some());
        assert!(
            !serde_json::to_string(&d)
                .unwrap()
                .contains("SECRET_COMMAND_PAYLOAD")
        );
    }
}
