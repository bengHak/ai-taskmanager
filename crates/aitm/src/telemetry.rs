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
    #[serde(skip)]
    pub codex_turn_end: Option<CodexTurnEnd>,
    #[serde(skip)]
    pub last_prompt: Option<crate::prompt::PromptPreview>,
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

pub(crate) fn codex_parent_from_home(home: &Path, id: &str) -> Option<String> {
    codex_parent(&read_db(&home.join("state_5.sqlite")).ok()?, id)
}

pub(crate) fn opencode_parent(home: &Path, id: &str) -> Option<String> {
    let db = read_db(&home.join("opencode.db")).ok()?;
    session_parent(&db, "SELECT parent_id FROM session WHERE id=?", id)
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
    [
        b"\"user_message\"".as_slice(),
        b"\"role\":\"user\"",
        b"\"role\": \"user\"",
    ]
    .iter()
    .any(|tag| line.windows(tag.len()).any(|w| w == *tag))
}

fn codex_prompt_from_line(line: &[u8]) -> Option<crate::prompt::PromptPreview> {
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
    while cursor > floor {
        let start = cursor.saturating_sub(CHUNK).max(floor);
        let len = (cursor - start) as usize;
        if file.seek(SeekFrom::Start(start)).is_err() {
            return None;
        }
        let mut buf = vec![0u8; len];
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
    let maybe_prompt = line.len() <= MAX_CODEX_PROMPT_LINE_BYTES && line_has_codex_prompt_tag(line);
    if !maybe_prompt
        && ![
            b"\"token_count\"".as_slice(),
            b"\"turn_context\"",
            b"\"function_call\"",
            b"\"task_started\"",
            b"\"task_complete\"",
            b"\"turn_aborted\"",
        ]
        .iter()
        .any(|tag| line.windows(tag.len()).any(|w| w == *tag))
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
        ("response_item", Some("function_call")) => p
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

struct Tail {
    path: PathBuf,
    offset: u64,
    updated: SystemTime,
    details: LocalDetails,
}
#[derive(Default)]
pub struct Cache {
    codex: BTreeMap<String, Tail>,
    agy: BTreeMap<PathBuf, (Stamp, LocalDetails)>,
}
type Stamp = (Option<(u64, SystemTime)>, Option<(u64, SystemTime)>);
fn stamp(p: &Path) -> Option<(u64, SystemTime)> {
    let m = p.metadata().ok()?;
    Some((m.len(), m.modified().ok()?))
}
impl Cache {
    pub fn retain_live(&mut self, ids: &BTreeSet<String>) {
        self.codex.retain(|id, _| ids.contains(id));
        self.agy.retain(|p, _| {
            p.file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|id| ids.contains(id))
        });
    }
    pub fn codex(&mut self, home: &Path, id: &str) -> Result<LocalDetails> {
        let db = read_db(&home.join("state_5.sqlite"))?;
        let (path, project, model, branch, total): (
            String,
            String,
            Option<String>,
            Option<String>,
            Option<u64>,
        ) = db.query_row(
            "SELECT rollout_path,cwd,model,git_branch,tokens_used FROM threads WHERE id=?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, unsigned(r, 4)?)),
        )?;
        let d = LocalDetails {
            project: Some(project),
            model,
            branch,
            total,
            parent_session_id: codex_parent(&db, id),
            codex_home: Some(home.to_path_buf()),
            ..Default::default()
        };
        let path = PathBuf::from(path);
        if !(path.starts_with(home.join("sessions"))
            || path.starts_with(home.join("archived_sessions")))
            || path.extension().and_then(|s| s.to_str()) != Some("jsonl")
        {
            return Ok(d);
        }
        let Ok(mut f) = File::open(&path) else {
            return Ok(d);
        };
        let meta = f.metadata()?;
        let len = meta.len();
        let modified = meta.modified()?;
        let entry = self.codex.entry(id.into()).or_insert_with(|| Tail {
            path: path.clone(),
            offset: 0,
            updated: SystemTime::UNIX_EPOCH,
            details: d.clone(),
        });
        if entry.path != path
            || len < entry.offset
            || (len == entry.offset && modified != entry.updated)
        {
            entry.offset = 0;
            entry.path = path;
            entry.details = d.clone();
        }
        if entry.updated != modified || entry.offset < len {
            // Bound first attachment and catch-up after a long absence. Keep partial lines for the next tick.
            let from = entry.offset.max(len.saturating_sub(2 * 1024 * 1024));
            f.seek(SeekFrom::Start(from))?;
            let mut bytes = Vec::new();
            f.by_ref().take(len - from).read_to_end(&mut bytes)?;
            let mut end = from;
            for line in bytes.split_inclusive(|c| *c == b'\n') {
                if !line.ends_with(b"\n") {
                    break;
                }
                let partial = end == from && from > entry.offset;
                end += line.len() as u64;
                if !partial {
                    codex_line(line, &mut entry.details);
                }
            }
            entry.offset = end;
            entry.updated = modified;
            if entry.details.last_prompt.is_none() && from > 0 {
                entry.details.last_prompt = codex_backscan_prompt(&mut f, from);
            }
        }
        let mut recorded = entry.details.clone();
        if recorded.last_prompt.is_none() {
            recorded.last_prompt = codex_db_fallback_prompt(&db, id);
        }
        if entry.offset < len {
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
        let ver = (
            stamp(path),
            stamp(&PathBuf::from(format!("{}-wal", path.display()))),
        );
        if let Some((prev, d)) = self.agy.get(path)
            && *prev == ver
        {
            return Ok(d.clone());
        }
        let db = read_db(path)?;
        let mut q = db.prepare("SELECT data FROM gen_metadata ORDER BY idx")?;
        let mut cursor = q.query([])?;
        let mut seen = BTreeSet::new();
        let mut d = LocalDetails::default();
        while let Some(r) = cursor.next()? {
            let data = r.get_ref(0)?.as_blob()?;
            ensure!(
                data.len() <= 32 * 1024 * 1024,
                "oversized generation metadata"
            );
            let Some(chat) = Generation::decode(data)?.chat else {
                continue;
            };
            let Some(u) = chat.usage else {
                continue;
            };
            if let Some(id) = u.response_id
                && !id.is_empty()
                && !seen.insert(id)
            {
                continue;
            }
            if let Some(model) = chat.model.or(chat.display) {
                d.model = Some(model);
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
        }
        d.last_prompt = antigravity_last_prompt(&db);
        self.agy.insert(path.to_owned(), (ver, d.clone()));
        Ok(d)
    }
}
// GeneratorMetadata field numbers documented by Tokscale's Antigravity CLI format notes.
#[derive(Message)]
struct Generation {
    #[prost(message, optional, tag = "1")]
    chat: Option<Chat>,
}
#[derive(Message)]
struct Chat {
    #[prost(message, optional, tag = "4")]
    usage: Option<Usage>,
    #[prost(string, optional, tag = "19")]
    model: Option<String>,
    #[prost(string, optional, tag = "21")]
    display: Option<String>,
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

// Antigravity conversation step protobuf fields for USER_INPUT (step_type = 14).
#[derive(Message)]
struct AntigravityStep {
    #[prost(message, optional, tag = "19")]
    user_input: Option<AntigravityUserInput>,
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

pub fn opencode_last_prompt(home: &Path, id: &str) -> Option<crate::prompt::PromptPreview> {
    let path = home.join("opencode.db");
    if !path.is_file() {
        return None;
    }
    let db = read_db(&path).ok()?;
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

fn claude_prompt_from_line(line: &[u8]) -> Option<crate::prompt::PromptPreview> {
    if line.len() > MAX_CODEX_PROMPT_LINE_BYTES
        || !line.windows(b"\"user\"".len()).any(|w| w == b"\"user\"")
    {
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

pub fn claude_code_last_prompt(
    home: &Path,
    project: Option<&str>,
    id: &str,
) -> Option<crate::prompt::PromptPreview> {
    if !crate::discovery::valid_id(id) || id.contains("..") {
        return None;
    }
    let projects = home.join("projects");
    let filename = format!("{id}.jsonl");
    let mut candidate = project
        .map(|dir| projects.join(claude_project_slug(dir)).join(&filename))
        .filter(|path| path.is_file());
    if candidate.is_none()
        && let Ok(entries) = std::fs::read_dir(&projects)
    {
        for entry in entries.take(200).flatten() {
            let path = entry.path().join(&filename);
            if path.is_file() {
                candidate = Some(path);
                break;
            }
        }
    }
    let path = candidate?;
    let mut file = File::open(&path).ok()?;
    let len = file.metadata().ok()?.len();
    const CHUNK: u64 = 2 * 1024 * 1024;
    const MAX_SCAN: u64 = 8 * 1024 * 1024;
    let floor = len.saturating_sub(MAX_SCAN);
    let mut cursor = len;
    let mut carry = Vec::new();
    while cursor > floor {
        let start = cursor.saturating_sub(CHUNK).max(floor);
        let size = (cursor - start) as usize;
        file.seek(SeekFrom::Start(start)).ok()?;
        let mut buf = vec![0u8; size];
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
    fn antigravity_extracts_latest_user_prompt_with_items_fallback_and_no_serialization() {
        let path = std::env::temp_dir().join(format!("agy-prompt-{}.db", uuid::Uuid::new_v4()));
        let db = Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE gen_metadata(idx INTEGER, data BLOB);
             CREATE TABLE steps(idx INTEGER PRIMARY KEY, step_type INTEGER, step_format INTEGER, step_payload BLOB);",
        )
        .unwrap();

        let step0 = AntigravityStep {
            user_input: Some(AntigravityUserInput {
                user_response: Some("첫 번째 질문입니다".into()),
                items: vec![],
            }),
        }
        .encode_to_vec();
        let step5 = AntigravityStep {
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
}
