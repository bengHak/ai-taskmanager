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
struct Event {
    #[serde(rename = "type")]
    kind: Option<String>,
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

fn codex_line(line: &[u8], d: &mut LocalDetails) {
    // Cheap discriminator before parsing: large messages and tool results are never decoded.
    if ![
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
            f.take(len - from).read_to_end(&mut bytes)?;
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
        }
        let mut recorded = entry.details.clone();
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

pub fn hermes(db: &Connection, id: &str) -> Result<Option<LocalDetails>> {
    Ok(db.query_row("SELECT model,cwd,git_branch,input_tokens,output_tokens,cache_read_tokens,last_activity_at FROM sessions WHERE id=? AND ended_at IS NULL AND coalesce(archived,0)=0 AND coalesce(hidden,0)=0",[id],|r|{
        Ok(LocalDetails{model:r.get(0)?,project:r.get(1)?,branch:r.get(2)?,input:unsigned(r,3)?,output:unsigned(r,4)?,cached:unsigned(r,5)?,activity_at:r.get::<_,Option<f64>>(6)?.map(|t|(t*1000.)as i64),
            parent_session_id: session_parent(db,"SELECT parent_session_id FROM sessions WHERE id=? AND source='subagent'",id),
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
}
