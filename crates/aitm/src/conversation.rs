//! Read public text directly from the selected local session. No transcript is
//! serialized into snapshots, the event store, diagnostics or model requests.
use crate::{Session, prompt, telemetry};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

const WINDOW: u64 = 1024 * 1024;
const MAX_TEXT: usize = 32768;
const PAGE: usize = 30;

#[derive(Clone, PartialEq, Eq)]
pub struct Source {
    home: PathBuf,
    id: String,
    codex: bool,
    project: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    Unavailable,
    Changed,
    Cancelled,
    Read,
}
impl From<std::io::Error> for Error {
    fn from(_: std::io::Error) -> Self {
        Self::Read
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Operation {
    Read,
    Search,
    Edit,
    Run,
    Other,
}
#[derive(Clone, PartialEq, Eq)]
pub enum Content {
    Text {
        user: bool,
        body: String,
        truncated: bool,
    },
    Call {
        id: String,
        operation: Operation,
    },
    Result {
        id: String,
        failed: bool,
    },
}
#[derive(Clone, PartialEq, Eq)]
pub struct Entry {
    pub start: u64,
    pub end: u64,
    pub part: usize,
    pub time: Option<i64>,
    pub content: Content,
    // A provider can mirror the same utterance in two adjacent event families.
    event: Option<bool>,
    native: Option<String>,
}
impl Entry {
    pub fn speech(&self) -> bool {
        matches!(self.content, Content::Text { .. })
    }
    pub fn mirror(&self, other: &Self) -> bool {
        match (&self.content, &other.content) {
            (Content::Text { .. }, Content::Text { .. }) => {
                (self.event.is_some()
                    && other.event.is_some()
                    && self.event != other.event
                    && self.content == other.content)
                    || (self.native.is_some()
                        && self.native == other.native
                        && self.part == other.part)
            }
            (Content::Call { id, .. }, Content::Call { id: other, .. }) => id == other,
            _ => false,
        }
    }
}
#[derive(Clone, PartialEq, Eq)]
pub struct Cursor {
    path: PathBuf,
    identity: (u64, u64),
    size: u64,
    pub offset: u64,
    partial: bool,
    guard: [u8; 32],
}
impl Cursor {
    pub fn at(&self, offset: u64) -> Self {
        Self {
            offset,
            partial: false,
            ..self.clone()
        }
    }
}
#[derive(Clone)]
pub enum Query {
    Latest,
    Before(Cursor),
    After(Cursor),
}
pub struct Page {
    pub entries: Vec<Entry>,
    pub before: Cursor,
    pub after: Cursor,
    pub more_newer: bool,
}

fn fingerprint(file: &mut File, end: u64) -> Result<[u8; 32], Error> {
    Ok(Sha256::digest(read(file, end.saturating_sub(64), end)?).into())
}

fn read(file: &mut File, start: u64, end: u64) -> Result<Vec<u8>, Error> {
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = vec![0; (end - start) as usize];
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

impl Source {
    pub fn is_codex(&self) -> bool {
        self.codex
    }
    pub fn new(s: &Session) -> Option<Self> {
        let codex = match s.source.as_str() {
            "Codex" => true,
            "Claude Code" => false,
            _ => return None,
        };
        let local = s.local.as_ref()?;
        // Older collectors only advertised a profile for summary-capable sessions.
        // codex_home alone is sticky and may outlive its discovery evidence.
        let home = local
            .conversation_profile
            .as_ref()
            .or(local.summary_profile.as_ref())?;
        // A wrapper-only identity cannot establish which local account is active.
        if !home.is_absolute()
            || local.summary_owner_required
            || local.summary_profile.as_ref().is_some_and(|p| p != home)
            || s.observers.get("local-discovery") != Some(&true)
            || uuid::Uuid::parse_str(&s.id).ok()?.to_string() != s.id
            || (codex && local.codex_home.as_ref() != Some(home))
        {
            return None;
        }
        Some(Self {
            home: home.clone(),
            id: s.id.clone(),
            codex,
            project: local.project.clone(),
        })
    }

    fn path(&self) -> Result<PathBuf, Error> {
        let home = self.home.canonicalize()?;
        let (root, path) = if self.codex {
            let state = home.join("state_5.sqlite").canonicalize()?;
            if state.parent() != Some(home.as_path()) {
                return Err(Error::Unavailable);
            }
            let db = telemetry::read_db(&state).map_err(|_| Error::Read)?;
            let path:String = db.query_row("SELECT rollout_path FROM threads WHERE id=? AND archived=0 AND model_provider='openai'",[&self.id],|r|r.get(0)).map_err(|_|Error::Read)?;
            (home.join("sessions"), PathBuf::from(path))
        } else {
            let path =
                telemetry::resolve_claude_transcript(&home, self.project.as_deref(), &self.id)
                    .ok_or(Error::Read)?;
            (home.join("projects"), path)
        };
        let path = path.canonicalize()?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or(Error::Unavailable)?;
        let expected = format!("{}.jsonl", self.id);
        if root.canonicalize()? != root
            || !path.starts_with(root)
            || !(name == expected || (self.codex && name.ends_with(&format!("-{expected}"))))
            || !path.is_file()
        {
            return Err(Error::Unavailable);
        }
        Ok(path)
    }

    pub fn page(&self, query: Query, cancel: &AtomicBool) -> Result<Page, Error> {
        let check = || {
            if cancel.load(Ordering::Relaxed) {
                Err(Error::Cancelled)
            } else {
                Ok(())
            }
        };
        check()?;
        let path = self.path()?;
        let mut file = File::open(&path)?;
        let meta = file.metadata()?;
        let size = meta.len();
        #[cfg(unix)]
        let identity = {
            use std::os::unix::fs::MetadataExt;
            (meta.dev(), meta.ino())
        };
        #[cfg(not(unix))]
        let identity = (
            0,
            meta.created()?
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos() as u64,
        );
        let forward = matches!(query, Query::After(_));
        let latest =
            matches!(query, Query::Latest) || matches!(&query,Query::After(c) if c.size==0);
        let (edge, partial) = match query {
            Query::Latest => (size, false),
            Query::Before(c) | Query::After(c) => {
                if c.path != path
                    || c.identity != identity
                    || size < c.size
                    || c.offset > c.size
                    || fingerprint(&mut file, c.size)? != c.guard
                {
                    return Err(Error::Changed);
                }
                (c.offset, c.partial)
            }
        };
        if self.codex && size > 0 && latest {
            use std::io::BufRead;
            file.rewind()?;
            let mut first = Vec::new();
            std::io::BufReader::new((&mut file).take(WINDOW)).read_until(b'\n', &mut first)?;
            let first = first.as_slice();
            let meta: Value = serde_json::from_slice(first).map_err(|_| Error::Read)?;
            if meta["type"] != "session_meta"
                || meta["payload"]["id"] != self.id
                || meta["payload"]["model_provider"] != "openai"
            {
                return Err(Error::Unavailable);
            }
        }
        let guard = fingerprint(&mut file, size)?;
        let cursor = |offset, partial| Cursor {
            path: path.clone(),
            identity,
            size,
            offset,
            partial,
            guard,
        };
        let (start, end) = if forward {
            (edge, size.min(edge + WINDOW))
        } else {
            (edge.saturating_sub(WINDOW), edge)
        };
        let bytes = read(&mut file, start, end)?;
        check()?;
        let mut entries: Vec<Entry> = Vec::new();
        let mut count = 0;
        let mut from = start;
        let mut to = end;
        let mut skip = false;
        let mut more_newer = false;
        // Never parse fragments at a window boundary or a writer's unfinished line.
        let lo = if (forward && partial)
            || (!forward && start > 0 && read(&mut file, start - 1, start)? != b"\n")
        {
            bytes
                .iter()
                .position(|b| *b == b'\n')
                .map_or(bytes.len(), |i| i + 1)
        } else {
            0
        };
        let hi = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
        if forward {
            if hi == 0 && (partial || end < size || end - start == WINDOW) {
                skip = true;
            } else {
                to = start + hi as u64;
            }
            more_newer = end < size;
        } else {
            if lo < bytes.len() {
                from = start + lo as u64;
            }
            if edge == size {
                to = start + hi as u64;
                if hi == 0 && start > 0 {
                    to = end;
                    skip = true;
                }
            }
        }
        if hi > lo {
            let lines = bytes[lo..hi].split_inclusive(|b| *b == b'\n');
            let mut pos = if forward {
                start + lo as u64
            } else {
                start + hi as u64
            };
            let iter: Box<dyn Iterator<Item = &[u8]>> = if forward {
                Box::new(lines)
            } else {
                Box::new(lines.rev())
            };
            for line in iter {
                check()?;
                let len = line.len() as u64;
                let offset = if forward { pos } else { pos - len };
                let mut parts = self.parse(line, offset)?;
                if !forward {
                    parts.reverse();
                }
                if (count >= PAGE || entries.len() >= 256)
                    && parts
                        .first()
                        .is_some_and(|p| !entries.last().is_some_and(|e| e.mirror(p)))
                {
                    if forward {
                        to = pos;
                        more_newer = true;
                    } else {
                        from = pos;
                    }
                    break;
                }
                for item in parts {
                    if let Some(last) = entries.last_mut().filter(|e| e.mirror(&item)) {
                        last.start = last.start.min(item.start);
                        last.end = last.end.max(item.end);
                        last.event = None;
                        continue;
                    }
                    count += usize::from(item.speech());
                    entries.push(item);
                }
                if forward {
                    pos += len;
                } else {
                    pos -= len;
                }
            }
        }
        if !forward {
            entries.reverse();
        }
        if file.metadata()?.len() < size || fingerprint(&mut file, size)? != guard {
            return Err(Error::Changed);
        }
        Ok(Page {
            entries,
            before: cursor(from, false),
            after: cursor(to, skip),
            more_newer,
        })
    }
}

fn public_text(user: bool, raw: &str) -> Option<Content> {
    let text = if user {
        prompt::strip_injected_context(raw)
    } else {
        raw.trim()
    };
    if text.is_empty()
        || text
            .chars()
            .any(|c| prompt::is_disruptive_char(c) && c != '\r')
        || text.starts_with(['─', '<'])
        || text.starts_with("[Agent ")
        || text.starts_with("You are working ")
    {
        return None;
    }
    let lower = text.to_lowercase();
    if [
        "-----begin",
        "private key",
        "password",
        "passwd",
        "passphrase",
        "secret",
        "client_id=",
        "token=",
        "token:",
        "token =",
        "token\":",
        "--token",
        "basic ",
        "--key ",
        "authorization:",
        "access key",
        "ssh-rsa",
        "/users/",
        "/home/",
        "api_key",
        "api-key",
        "apikey",
        "api key",
        "access_key",
        "access token",
        "access_token",
        "refresh_token",
        "authorization",
        "bearer ",
        "cookie:",
        "sk-",
        "ghp_",
        "github_pat_",
        "akia",
        "xoxb-",
        "eyj",
        "비밀번호",
        "암호",
        "密钥",
        "密码",
        "パスワード",
        "<system-reminder",
        "<environment_context",
        "<instructions>",
        "<developer>",
        "<analysis>",
        "<thinking>",
        "<tool_result",
        "<permissions instructions>",
        "<user_instructions>",
        "<subagent_notification>",
        "<command-",
        "<local-command-",
    ]
    .iter()
    .any(|s| lower.contains(s))
        || text.lines().any(|line| {
            line.split_whitespace().any(|token| token.len() > 4096)
                || line.split_whitespace().any(|token| {
                    crate::tool_calls::redact_summary(token, 4096)
                        .is_some_and(|s| s.contains("[REDACTED]"))
                })
        })
        || text
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|w| w.len() >= 32 && w.bytes().any(|c| c.is_ascii_digit()))
    {
        return None;
    }
    let truncated = text.len() > MAX_TEXT;
    let body = text[..text.floor_char_boundary(MAX_TEXT.min(text.len()))]
        .chars()
        .filter(|&c| !prompt::is_disruptive_char(c))
        .collect::<String>();
    (!body.trim().is_empty()).then_some(Content::Text {
        user,
        body,
        truncated,
    })
}

fn identifier(v: &Value) -> Option<String> {
    v.as_str()
        .filter(|id| {
            !id.is_empty()
                && id.len() <= 160
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_:.".contains(&b))
        })
        .map(str::to_owned)
}
fn call(id: &Value, name: &Value) -> Option<Content> {
    let operation = match name.as_str()? {
        "Read" | "read_file" => Operation::Read,
        "Grep" | "Glob" | "search" | "web_search" => Operation::Search,
        "Edit" | "Write" | "apply_patch" => Operation::Edit,
        "Bash" | "exec_command" | "shell" => Operation::Run,
        _ => Operation::Other,
    };
    Some(Content::Call {
        id: identifier(id)?,
        operation,
    })
}
impl Source {
    fn parse(&self, line: &[u8], start: u64) -> Result<Vec<Entry>, Error> {
        let Ok(v) = serde_json::from_slice::<Value>(line) else {
            return Ok(vec![]);
        };
        let time = v["timestamp"]
            .as_str()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|d| d.timestamp_millis());
        let kind = v["type"].as_str().unwrap_or("");
        let mut items = Vec::new();
        let mut add = |part: usize, content: Option<Content>| {
            if let Some(content) = content
                && items.len() < 64
            {
                items.push(Entry {
                    start,
                    end: start + line.len() as u64,
                    part,
                    content,
                    time,
                    event: Some(kind == "event_msg"),
                    native: identifier(&v["uuid"]),
                });
            }
        };
        if self.codex {
            let p = &v["payload"];
            match (kind, p["type"].as_str().unwrap_or("")) {
                ("session_meta", _) if p["id"] != self.id => return Err(Error::Changed),
                ("event_msg", "user_message" | "agent_message")
                    if p["phase"].is_null()
                        || matches!(p["phase"].as_str(), Some("commentary" | "final_answer")) =>
                {
                    add(
                        0,
                        p["message"]
                            .as_str()
                            .and_then(|s| public_text(p["type"] == "user_message", s)),
                    );
                }
                ("response_item", "message") => {
                    let user = p["role"] == "user";
                    if user
                        || (p["role"] == "assistant"
                            && matches!(p["phase"].as_str(), Some("commentary" | "final_answer")))
                    {
                        let wanted = if user { "input_text" } else { "output_text" };
                        let text = p["content"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter(|b| b["type"] == wanted)
                            .filter_map(|b| b["text"].as_str())
                            .collect::<Vec<_>>()
                            .join("\n");
                        add(0, public_text(user, &text));
                    }
                }
                ("response_item", "function_call" | "custom_tool_call") => {
                    add(0, call(&p["call_id"], &p["name"]))
                }
                ("response_item", "function_call_output" | "custom_tool_call_output") => {
                    let output = &p["output"];
                    let code = output["metadata"]["exit_code"]
                        .as_i64()
                        .or_else(|| output["exit_code"].as_i64())
                        .or_else(|| {
                            output
                                .as_str()?
                                .lines()
                                .take(6)
                                .take_while(|line| !line.starts_with("Output:"))
                                .find_map(|line| {
                                    line.strip_prefix("Process exited with code ")
                                        .or_else(|| line.strip_prefix("Exit code: "))?
                                        .trim()
                                        .parse::<i64>()
                                        .ok()
                                })
                        });
                    if let Some(failed) = p["is_error"].as_bool().or_else(|| code.map(|c| c != 0)) {
                        add(
                            0,
                            identifier(&p["call_id"]).map(|id| Content::Result { id, failed }),
                        );
                    }
                }
                _ => {}
            }
        } else if matches!(kind, "user" | "assistant")
            && v["isSidechain"] != true
            && v["isMeta"] != true
            && v["isCompactSummary"] != true
        {
            if v["sessionId"] != self.id {
                return Err(Error::Changed);
            }
            let m = &v["message"];
            if m["role"] != kind || m["model"] == "<synthetic>" {
                return Ok(vec![]);
            }
            let user = kind == "user";
            if let Some(s) = m["content"].as_str() {
                add(0, public_text(user, s));
            }
            if let Some(blocks) = m["content"].as_array() {
                // Text blocks belonging to one Claude message are a single utterance.
                let mut sent_text = false;
                let tool_return = user && blocks.iter().any(|b| b["type"] == "tool_result");
                for (i, b) in blocks.iter().enumerate() {
                    match b["type"].as_str() {
                        Some("text") if !tool_return && !sent_text => {
                            sent_text = true;
                            let text = blocks
                                .iter()
                                .filter(|b| b["type"] == "text")
                                .filter_map(|b| b["text"].as_str())
                                .collect::<Vec<_>>()
                                .join("\n");
                            add(i, public_text(user, &text));
                        }
                        Some("tool_use") if !user => add(i, call(&b["id"], &b["name"])),
                        Some("tool_result") if user => add(
                            i,
                            identifier(&b["tool_use_id"]).map(|id| Content::Result {
                                id,
                                failed: b["is_error"] == true,
                            }),
                        ),
                        _ => {}
                    }
                }
            }
        }
        Ok(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{
        fs::{self, OpenOptions},
        io::Write,
        time::Instant,
    };
    const ID: &str = "00000000-0000-0000-0000-000000000001";
    fn fixture(codex: bool) -> (tempfile::TempDir, Source, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let source = Source {
            home: home.clone(),
            id: ID.into(),
            codex,
            project: None,
        };
        let path = home
            .join(if codex { "sessions" } else { "projects/test" })
            .join(format!("{ID}.jsonl"));
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        if codex {
            let db = rusqlite::Connection::open(home.join("state_5.sqlite")).unwrap();
            db.execute_batch("CREATE TABLE threads(id TEXT,rollout_path TEXT,archived INTEGER,model_provider TEXT)").unwrap();
            db.execute(
                "INSERT INTO threads VALUES(?,?,0,'openai')",
                [ID, path.to_str().unwrap()],
            )
            .unwrap();
            fs::write(
                &path,
                format!(
                    "{}\n",
                    json!({"type":"session_meta","payload":{"id":ID,"model_provider":"openai"}})
                ),
            )
            .unwrap();
        } else {
            File::create(&path).unwrap();
        }
        (dir, source, path)
    }
    fn page(s: &Source, q: Query) -> Page {
        s.page(q, &AtomicBool::new(false)).unwrap()
    }
    #[test]
    fn ten_thousand_messages_have_exclusive_boundaries_during_appends() {
        let (_d, s, path) = fixture(true);
        let mut file = OpenOptions::new().append(true).open(path).unwrap();
        for n in 0..10_000 {
            writeln!(file,"{}",json!({"type":"event_msg","payload":{"type":"user_message","message":format!("Check order {n}")}})).unwrap();
        }
        let start = Instant::now();
        let latest = page(&s, Query::Latest);
        assert_eq!(latest.entries.len(), 30);
        let first = start.elapsed();
        let mut seen = latest.entries;
        let mut cursor = latest.before;
        write!(
            file,
            "{}",
            json!({"type":"event_msg","payload":{"type":"agent_message","message":"Still working"}})
        )
        .unwrap();
        let partial = page(&s, Query::After(latest.after));
        assert!(partial.entries.is_empty());
        writeln!(file).unwrap();
        let update = page(&s, Query::After(partial.after));
        assert_eq!(update.entries.len(), 1);
        assert!(page(&s, Query::After(update.after)).entries.is_empty());
        let mut pages = 1;
        while cursor.offset > 0 {
            let older = page(&s, Query::Before(cursor.clone()));
            assert!(older.before.offset < cursor.offset);
            assert!(older.entries.len() <= 30);
            cursor = older.before;
            seen.extend(older.entries);
            pages += 1;
        }
        seen.sort_by_key(|e| e.start);
        assert_eq!(seen.len(), 10_000);
        for (i, e) in seen.iter().enumerate() {
            assert!(
                matches!(&e.content,Content::Text{body,..} if body==&format!("Check order {i}"))
            );
        }
        eprintln!(
            "10000 entries, {pages} pages, first {first:?}, all {:?}",
            start.elapsed()
        );
    }
    #[test]
    fn only_public_blocks_and_confirmed_tools_survive() {
        let (_d, s, path) = fixture(false);
        let rows = [
            json!({"sessionId":ID,"type":"user","message":{"role":"user","content":"<environment_context>private</environment_context>Visible"}}),
            json!({"sessionId":ID,"type":"assistant","message":{"role":"assistant","content":[{"type":"thinking","thinking":"private"},{"type":"tool_use","id":"A","name":"Read","input":"private"},{"type":"text","text":"Finished"}]}}),
            json!({"sessionId":ID,"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"A","is_error":true,"content":"private"},{"type":"text","text":"private"}]}}),
            json!({"sessionId":ID,"type":"user","isMeta":true,"message":{"role":"user","content":"private"}}),
            json!({"sessionId":ID,"type":"user","isSidechain":true,"message":{"role":"user","content":"private"}}),
            json!({"sessionId":ID,"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"password = private"}]}}),
        ];
        fs::write(
            &path,
            rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
        )
        .unwrap();
        let batch = page(&s, Query::Latest);
        assert_eq!(batch.entries.len(), 4);
        assert!(
            matches!(&batch.entries[0].content,Content::Text{body,user:true,..} if body=="Visible")
        );
        assert!(matches!(
            &batch.entries[1].content,
            Content::Call {
                operation: Operation::Read,
                ..
            }
        ));
        assert!(
            matches!(&batch.entries[2].content,Content::Text{body,user:false,..} if body=="Finished")
        );
        assert!(matches!(
            &batch.entries[3].content,
            Content::Result { failed: true, .. }
        ));
        fs::write(path,b"{\"sessionId\":\"other\",\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"private\"}}\n").unwrap();
        assert!(matches!(
            s.page(Query::Latest, &AtomicBool::new(false)),
            Err(Error::Changed)
        ));
    }
    #[test]
    fn pairs_mirrors_without_losing_repeated_turns_and_rejects_stale_files() {
        let (_d, s, path) = fixture(true);
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        for _ in 0..3 {
            writeln!(file,"{}",json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Again"}]}})).unwrap();
            writeln!(
                file,
                "{}",
                json!({"type":"event_msg","payload":{"type":"user_message","message":"Again"}})
            )
            .unwrap();
        }
        writeln!(file,"{}",json!({"type":"response_item","payload":{"type":"message","role":"assistant","phase":"analysis","content":[{"type":"output_text","text":"private"}]}})).unwrap();
        let latest = page(&s, Query::Latest);
        assert_eq!(latest.entries.len(), 3);
        assert!(matches!(
            s.page(Query::Latest, &AtomicBool::new(true)),
            Err(Error::Cancelled)
        ));
        fs::write(&path, b"{}\n").unwrap();
        assert!(matches!(
            s.page(Query::After(latest.after), &AtomicBool::new(false)),
            Err(Error::Changed)
        ));
        assert!(matches!(
            s.page(Query::Latest, &AtomicBool::new(false)),
            Err(Error::Unavailable)
        ));
    }
    #[test]
    fn rejects_cross_profile_paths_and_unverified_sessions() {
        let (_d, s, _path) = fixture(true);
        let outsider = s.home.join(format!("{ID}.jsonl"));
        fs::write(&outsider, "private").unwrap();
        rusqlite::Connection::open(s.home.join("state_5.sqlite"))
            .unwrap()
            .execute(
                "UPDATE threads SET rollout_path=?",
                [outsider.to_str().unwrap()],
            )
            .unwrap();
        assert!(matches!(
            s.page(Query::Latest, &AtomicBool::new(false)),
            Err(Error::Unavailable)
        ));
        let mut session = Session {
            source: "Codex".into(),
            id: ID.into(),
            local: Some(telemetry::LocalDetails {
                summary_profile: Some(s.home.clone()),
                codex_home: Some(s.home.clone()),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(Source::new(&session).is_none());
        session.observers.insert("local-discovery".into(), true);
        assert!(Source::new(&session).is_some());
        session.local.as_mut().unwrap().summary_profile = None;
        // Display metadata may survive a sparse discovery tick.
        assert!(Source::new(&session).is_none());
        session.local.as_mut().unwrap().conversation_profile = Some(s.home.clone());
        assert!(Source::new(&session).is_some());
        session.local.as_mut().unwrap().summary_profile = Some(s.home.join("other"));
        assert!(Source::new(&session).is_none());
        session.local.as_mut().unwrap().summary_profile = None;
        session.local.as_mut().unwrap().summary_owner_required = true;
        assert!(Source::new(&session).is_none());
        for value in [
            "Bearer abc",
            "secret=private",
            "<analysis>hidden",
            "https://demo:private@example.test",
            "private\u{202e}txt",
        ] {
            assert!(public_text(true, value).is_none());
        }
    }
}
