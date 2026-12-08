//! Incremental, non-blocking local file and SQLite tool-call indexers.
//! All external file/DB I/O and parsing execute strictly outside `Store`'s writer lock.
use crate::{
    Session,
    store::Store,
    telemetry::{self, Cache, DbStamp, db_stamp, read_db},
    tool_calls::{
        self, IndexState, ToolCallOrigin, ToolCallRecord, ToolCallStatus, classify,
        extract_target_from_json_str, extract_target_summary, redact_error_summary, redact_summary,
        sanitize_tool_name,
    },
};
use anyhow::Result;
use chrono::DateTime;
use directories::BaseDirs;
use rusqlite::Connection;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant, UNIX_EPOCH},
};

const MAX_TOOL_LINE_BYTES: usize = 4 * 1024 * 1024;
const JSONL_CHUNK_BYTES: usize = 512 * 1024;
const MAX_BYTES_PER_FILE_PER_TICK: usize = 4 * 1024 * 1024;
const MAX_PASS_BYTES: usize = 16 * 1024 * 1024;
const MAX_PASS_DURATION: Duration = Duration::from_millis(60);

#[derive(Default)]
pub struct ToolIndexer {
    db_stamps: BTreeMap<PathBuf, DbStamp>,
    file_paths: BTreeMap<(String, String), Option<PathBuf>>,
    last_models: BTreeMap<(String, String), String>,
}

impl ToolIndexer {
    pub fn clear(&mut self) {
        self.db_stamps.clear();
        self.file_paths.clear();
        self.last_models.clear();
    }

    /// Incrementally index tool calls for known non-paused sessions.
    /// Executes all external file/DB reads outside `db.lock()`.
    pub fn index_sessions(
        &mut self,
        db: &Mutex<Store>,
        cache: &mut Cache,
        codex_homes: &[PathBuf],
        agy_homes: &[PathBuf],
        forced: bool,
    ) {
        if forced {
            self.clear();
        }
        let (sessions, paused) = {
            let store = db.lock().unwrap();
            let Ok(sessions) = store.sessions() else {
                return;
            };
            let paused: BTreeSet<String> = store.paused().unwrap_or_default().into_iter().collect();
            (sessions, paused)
        };
        if sessions.is_empty() {
            return;
        }
        let base_home = BaseDirs::new().map(|b| b.home_dir().to_owned());
        let claude_home = std::env::var_os("CLAUDE_CONFIG_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| base_home.as_ref().map(|h| h.join(".claude")));
        let opencode_home = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| base_home.as_ref().map(|h| h.join(".local/share")))
            .map(|p| p.join("opencode"));
        let hermes_home = std::env::var_os("HERMES_HOME")
            .map(PathBuf::from)
            .or_else(|| base_home.as_ref().map(|h| h.join(".hermes")));
        let agy_ext_home = base_home.as_ref().map(|h| h.join(".gemini/antigravity"));

        // Prioritize currently connected/active sessions before older idle sessions.
        let mut ordered: Vec<&Session> = sessions
            .iter()
            .filter(|s| !paused.contains(&s.source) && s.browser_site().is_none())
            .collect();
        ordered.sort_by_key(|s| (!s.connected(), std::cmp::Reverse(s.progress.max(s.last))));

        let pass_start = Instant::now();
        let mut pass_bytes = 0usize;

        for session in ordered {
            if !forced
                && (pass_start.elapsed() >= MAX_PASS_DURATION || pass_bytes >= MAX_PASS_BYTES)
            {
                break;
            }
            let project = session.local.as_ref().and_then(|d| d.project.as_deref());
            let session_model = session.local.as_ref().and_then(|d| d.model.as_deref());
            let subagent = session.parent_id().is_some();

            match session.source.as_str() {
                "Claude Code" => {
                    let Some(home) = claude_home.as_deref() else {
                        continue;
                    };
                    let key = (session.source.clone(), session.id.clone());
                    let path = self
                        .file_paths
                        .get(&key)
                        .and_then(|p| p.as_ref())
                        .filter(|p| p.is_file())
                        .cloned()
                        .or_else(|| {
                            let resolved =
                                telemetry::resolve_claude_transcript(home, project, &session.id);
                            self.file_paths.insert(key.clone(), resolved.clone());
                            resolved
                        });
                    if let Some(path) = path {
                        pass_bytes += self.index_jsonl_session(
                            db,
                            &session.source,
                            &session.id,
                            &path,
                            project,
                            session_model,
                            subagent,
                            JsonlFormat::ClaudeCode,
                            forced,
                        );
                    }
                }
                "Codex" => {
                    let recorded = session.local.as_ref().and_then(|d| d.codex_home.as_ref());
                    let homes = recorded.map_or(codex_homes, std::slice::from_ref);
                    let info = homes
                        .iter()
                        .find_map(|home| cache.codex_rollout_info(home, &session.id));
                    if let Some((path, meta_project, meta_model)) = info {
                        let proj = project.or(meta_project.as_deref());
                        let mdl = session_model.or(meta_model.as_deref());
                        pass_bytes += self.index_jsonl_session(
                            db,
                            &session.source,
                            &session.id,
                            &path,
                            proj,
                            mdl,
                            subagent,
                            JsonlFormat::Codex,
                            forced,
                        );
                    }
                }
                "OpenCode" => {
                    if let Some(home) = opencode_home.as_deref() {
                        let db_path = home.join("opencode.db");
                        self.index_sqlite_opencode(db, &db_path, session, project, subagent);
                    }
                }
                "Hermes" => {
                    if let Some(home) = hermes_home.as_deref() {
                        let db_path = home.join("state.db");
                        self.index_sqlite_hermes(db, &db_path, session, project, subagent);
                    }
                }
                "Antigravity" => {
                    let recorded = session
                        .local
                        .as_ref()
                        .and_then(|d| d.antigravity_home.as_ref());
                    let homes = recorded.map_or(agy_homes, std::slice::from_ref);
                    if let Some(db_path) = homes
                        .iter()
                        .map(|h| h.join("conversations").join(format!("{}.db", session.id)))
                        .find(|p| p.is_file())
                    {
                        self.index_sqlite_antigravity(db, &db_path, session, project, subagent);
                    }
                }
                "Antigravity IDE Extension" => {
                    if let Some(home) = agy_ext_home.as_deref() {
                        let db_path = home
                            .join("conversations")
                            .join(format!("{}.db", session.id));
                        if db_path.is_file() {
                            self.index_sqlite_antigravity(db, &db_path, session, project, subagent);
                        }
                    }
                }
                "Copilot CLI" => {
                    if let Some(home) = base_home.as_deref() {
                        let path = home
                            .join(".copilot/session-state")
                            .join(&session.id)
                            .join("events.jsonl");
                        if path.is_file() {
                            pass_bytes += self.index_jsonl_session(
                                db,
                                &session.source,
                                &session.id,
                                &path,
                                project,
                                session_model,
                                subagent,
                                JsonlFormat::CopilotCli,
                                forced,
                            );
                        }
                    }
                }
                "Cursor IDE" => {
                    if let Some(home) = base_home.as_deref()
                        && let Some(path) =
                            self.resolve_cached_path(&session.source, &session.id, || {
                                resolve_cursor_transcript(home, &session.id)
                            })
                    {
                        pass_bytes += self.index_jsonl_session(
                            db,
                            &session.source,
                            &session.id,
                            &path,
                            project,
                            session_model,
                            subagent,
                            JsonlFormat::GenericTranscript,
                            forced,
                        );
                    }
                }
                "OpenClaw" => {
                    if let Some(home) = base_home.as_deref()
                        && let Some(path) =
                            self.resolve_cached_path(&session.source, &session.id, || {
                                resolve_openclaw_transcript(home, &session.id)
                            })
                    {
                        pass_bytes += self.index_jsonl_session(
                            db,
                            &session.source,
                            &session.id,
                            &path,
                            project,
                            session_model,
                            subagent,
                            JsonlFormat::GenericTranscript,
                            forced,
                        );
                    }
                }
                _ => {}
            }
        }
    }

    fn resolve_cached_path(
        &mut self,
        source: &str,
        session_id: &str,
        resolver: impl FnOnce() -> Option<PathBuf>,
    ) -> Option<PathBuf> {
        let key = (source.to_owned(), session_id.to_owned());
        if let Some(cached) = self.file_paths.get(&key) {
            return cached.as_ref().filter(|p| p.is_file()).cloned();
        }
        let found = resolver();
        self.file_paths.insert(key, found.clone());
        found
    }

    #[allow(clippy::too_many_arguments)]
    fn index_jsonl_session(
        &mut self,
        db: &Mutex<Store>,
        source: &str,
        session_id: &str,
        path: &Path,
        project: Option<&str>,
        session_model: Option<&str>,
        subagent: bool,
        format: JsonlFormat,
        forced: bool,
    ) -> usize {
        let artifact = path.to_string_lossy().into_owned();
        let prev = {
            let store = db.lock().unwrap();
            store
                .get_tool_call_index_state(source, session_id, &artifact)
                .ok()
                .flatten()
        };
        let key = (source.to_owned(), session_id.to_owned());
        let mut active_model = self
            .last_models
            .get(&key)
            .cloned()
            .or_else(|| session_model.map(str::to_owned));
        let budget = if forced {
            MAX_BYTES_PER_FILE_PER_TICK * 4
        } else {
            MAX_BYTES_PER_FILE_PER_TICK
        };
        let Ok(Some((records, next_state, read_bytes))) = scan_jsonl_incremental(
            source,
            session_id,
            path,
            prev.as_ref(),
            budget,
            project,
            &mut active_model,
            subagent,
            format,
        ) else {
            return 0;
        };
        if let Some(model) = active_model {
            self.last_models.insert(key, model);
        }
        let mut store = db.lock().unwrap();
        if !records.is_empty() {
            let _ = store.upsert_tool_calls(&records);
        }
        let _ = store.set_tool_call_index_state(&next_state);
        read_bytes
    }

    fn index_sqlite_opencode(
        &mut self,
        db: &Mutex<Store>,
        db_path: &Path,
        session: &Session,
        project: Option<&str>,
        subagent: bool,
    ) {
        let ver = db_stamp(db_path);
        if !ver.exists() {
            self.db_stamps.remove(db_path);
            return;
        }
        let artifact = db_path.to_string_lossy().into_owned();
        let prev = {
            let store = db.lock().unwrap();
            store
                .get_tool_call_index_state(&session.source, &session.id, &artifact)
                .ok()
                .flatten()
        };
        if prev.is_some() && self.db_stamps.get(db_path) == Some(&ver) {
            return;
        }
        let watermark = prev.as_ref().map_or(0, |s| s.watermark_int);
        let Ok((records, next_wm)) =
            read_opencode_tool_calls(db_path, &session.id, watermark, project, subagent)
        else {
            return;
        };
        self.db_stamps.insert(db_path.to_path_buf(), ver);
        let next_state = IndexState {
            source: session.source.clone(),
            session_id: session.id.clone(),
            artifact_path: artifact,
            inode: None,
            byte_offset: 0,
            file_len: 0,
            mtime_ns: 0,
            watermark_int: next_wm.max(watermark),
        };
        let mut store = db.lock().unwrap();
        if !records.is_empty() {
            let _ = store.upsert_tool_calls(&records);
        }
        let _ = store.set_tool_call_index_state(&next_state);
    }

    fn index_sqlite_hermes(
        &mut self,
        db: &Mutex<Store>,
        db_path: &Path,
        session: &Session,
        project: Option<&str>,
        subagent: bool,
    ) {
        let ver = db_stamp(db_path);
        if !ver.exists() {
            self.db_stamps.remove(db_path);
            return;
        }
        let artifact = db_path.to_string_lossy().into_owned();
        let prev = {
            let store = db.lock().unwrap();
            store
                .get_tool_call_index_state(&session.source, &session.id, &artifact)
                .ok()
                .flatten()
        };
        if prev.is_some() && self.db_stamps.get(db_path) == Some(&ver) {
            return;
        }
        let watermark = prev.as_ref().map_or(0, |s| s.watermark_int);
        let model = session.local.as_ref().and_then(|d| d.model.as_deref());
        let Ok((records, next_wm)) =
            read_hermes_tool_calls(db_path, &session.id, watermark, project, model, subagent)
        else {
            return;
        };
        self.db_stamps.insert(db_path.to_path_buf(), ver);
        let next_state = IndexState {
            source: session.source.clone(),
            session_id: session.id.clone(),
            artifact_path: artifact,
            inode: None,
            byte_offset: 0,
            file_len: 0,
            mtime_ns: 0,
            watermark_int: next_wm.max(watermark),
        };
        let mut store = db.lock().unwrap();
        if !records.is_empty() {
            let _ = store.upsert_tool_calls(&records);
        }
        let _ = store.set_tool_call_index_state(&next_state);
    }

    fn index_sqlite_antigravity(
        &mut self,
        db: &Mutex<Store>,
        db_path: &Path,
        session: &Session,
        project: Option<&str>,
        subagent: bool,
    ) {
        let ver = db_stamp(db_path);
        if !ver.exists() {
            self.db_stamps.remove(db_path);
            return;
        }
        let artifact = db_path.to_string_lossy().into_owned();
        let prev = {
            let store = db.lock().unwrap();
            store
                .get_tool_call_index_state(&session.source, &session.id, &artifact)
                .ok()
                .flatten()
        };
        if prev.is_some() && self.db_stamps.get(db_path) == Some(&ver) {
            return;
        }
        let watermark = prev.as_ref().map_or(-1, |s| s.watermark_int);
        let model = session.local.as_ref().and_then(|d| d.model.as_deref());
        let Ok((records, next_wm)) = read_antigravity_tool_calls(
            db_path,
            &session.source,
            &session.id,
            watermark,
            project,
            model,
            subagent,
        ) else {
            return;
        };
        self.db_stamps.insert(db_path.to_path_buf(), ver);
        let next_state = IndexState {
            source: session.source.clone(),
            session_id: session.id.clone(),
            artifact_path: artifact,
            inode: None,
            byte_offset: 0,
            file_len: 0,
            mtime_ns: 0,
            watermark_int: next_wm.max(watermark),
        };
        let mut store = db.lock().unwrap();
        if !records.is_empty() {
            let _ = store.upsert_tool_calls(&records);
        }
        let _ = store.set_tool_call_index_state(&next_state);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonlFormat {
    ClaudeCode,
    Codex,
    CopilotCli,
    GenericTranscript,
}

fn file_meta_stamp(path: &Path) -> Option<(Option<i64>, i64, i64)> {
    let meta = path.metadata().ok()?;
    let len = i64::try_from(meta.len()).ok()?;
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos().min(i64::MAX as u128) as i64);
    #[cfg(unix)]
    let inode = {
        use std::os::unix::fs::MetadataExt;
        Some(meta.ino() as i64)
    };
    #[cfg(not(unix))]
    let inode = None;
    Some((inode, len, mtime_ns))
}

#[allow(clippy::too_many_arguments)]
pub fn scan_jsonl_incremental(
    source: &str,
    session_id: &str,
    path: &Path,
    prev: Option<&IndexState>,
    byte_budget: usize,
    project: Option<&str>,
    active_model: &mut Option<String>,
    subagent: bool,
    format: JsonlFormat,
) -> Result<Option<(Vec<ToolCallRecord>, IndexState, usize)>> {
    let Some((inode, file_len, mtime_ns)) = file_meta_stamp(path) else {
        return Ok(None);
    };
    let artifact_path = path.to_string_lossy().into_owned();
    let (mut offset, mut seq) = match prev {
        Some(st) => {
            let rotated = file_len < st.byte_offset
                || (inode.is_some() && st.inode.is_some() && inode != st.inode);
            if !rotated
                && st.file_len == file_len
                && st.mtime_ns == mtime_ns
                && st.byte_offset == file_len
            {
                return Ok(None);
            }
            if rotated {
                (0i64, 0i64)
            } else {
                (st.byte_offset, st.watermark_int)
            }
        }
        None => (0i64, 0i64),
    };

    if offset >= file_len {
        let state = IndexState {
            source: source.to_owned(),
            session_id: session_id.to_owned(),
            artifact_path,
            inode,
            byte_offset: file_len,
            file_len,
            mtime_ns,
            watermark_int: seq,
        };
        return Ok(Some((Vec::new(), state, 0)));
    }

    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(offset as u64))?;

    let to_read_total = ((file_len - offset) as usize).min(byte_budget.max(JSONL_CHUNK_BYTES));
    let mut records = Vec::new();
    let mut read_so_far = 0usize;
    let mut carry = Vec::<u8>::new();
    let mut chunk_buf = Vec::new();

    while read_so_far < to_read_total {
        let want = (to_read_total - read_so_far).min(JSONL_CHUNK_BYTES);
        chunk_buf.resize(want, 0);
        let n = file.read(&mut chunk_buf)?;
        if n == 0 {
            break;
        }
        chunk_buf.truncate(n);
        read_so_far += n;

        let mut start = 0usize;
        for (idx, &b) in chunk_buf.iter().enumerate() {
            if b == b'\n' {
                let slice = &chunk_buf[start..=idx];
                if carry.is_empty() {
                    offset += slice.len() as i64;
                    parse_jsonl_line(
                        format,
                        slice,
                        source,
                        session_id,
                        project,
                        active_model,
                        subagent,
                        &mut seq,
                        &mut records,
                    );
                } else {
                    if carry.len() + slice.len() <= MAX_TOOL_LINE_BYTES {
                        carry.extend_from_slice(slice);
                        offset += carry.len() as i64;
                        parse_jsonl_line(
                            format,
                            &carry,
                            source,
                            session_id,
                            project,
                            active_model,
                            subagent,
                            &mut seq,
                            &mut records,
                        );
                    } else {
                        // Oversized line: advance offset past it without decoding.
                        offset += (carry.len() + slice.len()) as i64;
                    }
                    carry.clear();
                }
                start = idx + 1;
            }
        }
        if start < chunk_buf.len() {
            let rem = &chunk_buf[start..];
            if carry.len() + rem.len() <= MAX_TOOL_LINE_BYTES {
                carry.extend_from_slice(rem);
            } else {
                // Keep tracking oversized line length without buffering megabytes of base64.
                // We only advance offset once '\n' is reached; skip buffering beyond limit.
                carry.truncate(MAX_TOOL_LINE_BYTES);
            }
        }
    }

    let state = IndexState {
        source: source.to_owned(),
        session_id: session_id.to_owned(),
        artifact_path,
        inode,
        byte_offset: offset,
        file_len,
        mtime_ns,
        watermark_int: seq,
    };
    Ok(Some((records, state, read_so_far)))
}

#[allow(clippy::too_many_arguments)]
fn parse_jsonl_line(
    format: JsonlFormat,
    line: &[u8],
    source: &str,
    session_id: &str,
    project: Option<&str>,
    active_model: &mut Option<String>,
    subagent: bool,
    seq: &mut i64,
    out: &mut Vec<ToolCallRecord>,
) {
    if line.is_empty() || line.len() > MAX_TOOL_LINE_BYTES {
        return;
    }
    let Ok(text) = std::str::from_utf8(line) else {
        return;
    };
    match format {
        JsonlFormat::ClaudeCode => parse_claude_jsonl_line(
            text,
            source,
            session_id,
            project,
            active_model,
            subagent,
            seq,
            out,
        ),
        JsonlFormat::Codex => parse_codex_jsonl_line(
            text,
            source,
            session_id,
            project,
            active_model,
            subagent,
            seq,
            out,
        ),
        JsonlFormat::CopilotCli => parse_copilot_jsonl_line(
            text,
            source,
            session_id,
            project,
            active_model,
            subagent,
            seq,
            out,
        ),
        JsonlFormat::GenericTranscript => parse_generic_jsonl_line(
            text,
            source,
            session_id,
            project,
            active_model,
            subagent,
            seq,
            out,
        ),
    }
}

fn parse_timestamp_ms(val: &Value) -> Option<i64> {
    if let Some(s) = val.as_str() {
        return DateTime::parse_from_rfc3339(s.trim())
            .ok()
            .map(|dt| dt.timestamp_millis());
    }
    if let Some(n) = val.as_i64()
        && n > 0
    {
        return Some(if n < 100_000_000_000 { n * 1000 } else { n });
    }
    if let Some(f) = val.as_f64()
        && f.is_finite()
        && f > 0.0
    {
        let ms = if f < 100_000_000_000.0 {
            (f * 1000.0) as i64
        } else {
            f as i64
        };
        return (ms > 0).then_some(ms);
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn parse_claude_jsonl_line(
    text: &str,
    source: &str,
    session_id: &str,
    project: Option<&str>,
    active_model: &mut Option<String>,
    subagent: bool,
    seq: &mut i64,
    out: &mut Vec<ToolCallRecord>,
) {
    if !text.contains("\"tool_use\"") && !text.contains("\"tool_result\"") {
        return;
    }
    let Ok(val) = serde_json::from_str::<Value>(text) else {
        return;
    };
    let ts = parse_timestamp_ms(&val["timestamp"]);
    let is_sidechain = val["isSidechain"].as_bool().unwrap_or(false) || subagent;
    let msg = &val["message"];
    if let Some(m) = msg["model"].as_str().filter(|s| !s.is_empty()) {
        *active_model = Some(m.to_owned());
    }
    let Some(blocks) = msg["content"].as_array() else {
        return;
    };
    for block in blocks {
        match block["type"].as_str() {
            Some("tool_use") => {
                let Some(raw_name) = block["name"].as_str() else {
                    continue;
                };
                *seq += 1;
                let call_id = block["id"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let uid = call_id
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("transcript:{seq}"));
                let Some(mut rec) = ToolCallRecord::new(
                    source,
                    session_id,
                    uid,
                    raw_name,
                    ToolCallOrigin::Transcript,
                ) else {
                    continue;
                };
                rec.provider_call_id = call_id.map(str::to_owned);
                rec.seq = *seq;
                rec.started_at = ts;
                rec.status = ToolCallStatus::Running;
                rec.model = active_model.clone();
                rec.subagent = is_sidechain || rec.category == tool_calls::ToolCategory::Agent;
                rec.target_summary =
                    extract_target_summary(&rec.tool_name, rec.category, &block["input"], project);
                out.push(rec);
            }
            Some("tool_result") => {
                let Some(call_id) = block["tool_use_id"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let is_err = block["is_error"].as_bool().unwrap_or(false);
                let Some(mut rec) = ToolCallRecord::new(
                    source,
                    session_id,
                    call_id,
                    "tool",
                    ToolCallOrigin::Transcript,
                ) else {
                    continue;
                };
                rec.provider_call_id = Some(call_id.to_owned());
                rec.ended_at = ts;
                rec.status = if is_err {
                    ToolCallStatus::Failed
                } else {
                    ToolCallStatus::Completed
                };
                if is_err {
                    rec.error_summary = extract_error_from_value(&block["content"]);
                }
                out.push(rec);
            }
            _ => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn parse_codex_jsonl_line(
    text: &str,
    source: &str,
    session_id: &str,
    project: Option<&str>,
    active_model: &mut Option<String>,
    subagent: bool,
    seq: &mut i64,
    out: &mut Vec<ToolCallRecord>,
) {
    if !text.contains("\"turn_context\"")
        && !text.contains("\"function_call\"")
        && !text.contains("\"function_call_output\"")
        && !text.contains("\"custom_tool_call\"")
        && !text.contains("\"custom_tool_call_output\"")
        && !text.contains("\"local_shell_call\"")
        && !text.contains("\"web_search_call\"")
    {
        return;
    }
    let Ok(val) = serde_json::from_str::<Value>(text) else {
        return;
    };
    let env_kind = val["type"].as_str().unwrap_or("");
    let ts = parse_timestamp_ms(&val["timestamp"]);
    let payload = &val["payload"];

    if env_kind == "turn_context" {
        if let Some(m) = payload["model"].as_str().filter(|s| !s.is_empty()) {
            *active_model = Some(m.to_owned());
        }
        return;
    }
    if env_kind != "response_item" {
        return;
    }
    match payload["type"].as_str() {
        Some("function_call") => {
            let Some(raw_name) = payload["name"].as_str() else {
                return;
            };
            *seq += 1;
            let call_id = payload["call_id"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let uid = call_id
                .map(str::to_owned)
                .unwrap_or_else(|| format!("codex:{seq}"));
            let Some(mut rec) = ToolCallRecord::new(
                source,
                session_id,
                uid,
                raw_name,
                ToolCallOrigin::Transcript,
            ) else {
                return;
            };
            rec.provider_call_id = call_id.map(str::to_owned);
            rec.seq = *seq;
            rec.started_at = ts;
            rec.status = ToolCallStatus::Running;
            rec.model = active_model.clone();
            rec.subagent = subagent || rec.category == tool_calls::ToolCategory::Agent;
            rec.target_summary = if let Some(args_str) = payload["arguments"].as_str() {
                extract_target_from_json_str(&rec.tool_name, rec.category, args_str, project)
            } else if payload["arguments"].is_object() {
                extract_target_summary(&rec.tool_name, rec.category, &payload["arguments"], project)
            } else {
                None
            };
            out.push(rec);
        }
        Some("custom_tool_call") => {
            let Some(raw_name) = payload["name"].as_str() else {
                return;
            };
            *seq += 1;
            let call_id = payload["call_id"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let uid = call_id
                .map(str::to_owned)
                .unwrap_or_else(|| format!("codex-custom:{seq}"));
            let Some(mut rec) = ToolCallRecord::new(
                source,
                session_id,
                uid,
                raw_name,
                ToolCallOrigin::Transcript,
            ) else {
                return;
            };
            rec.provider_call_id = call_id.map(str::to_owned);
            rec.seq = *seq;
            rec.started_at = ts;
            rec.status = payload["status"]
                .as_str()
                .and_then(ToolCallStatus::parse)
                .unwrap_or(ToolCallStatus::Running);
            rec.model = active_model.clone();
            rec.subagent = subagent;
            rec.target_summary = if let Some(input_str) = payload["input"].as_str() {
                extract_target_from_json_str(&rec.tool_name, rec.category, input_str, project)
            } else if payload["input"].is_object() {
                extract_target_summary(&rec.tool_name, rec.category, &payload["input"], project)
            } else {
                None
            };
            out.push(rec);
        }
        Some("function_call_output" | "custom_tool_call_output") => {
            let Some(call_id) = payload["call_id"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return;
            };
            let Some(mut rec) = ToolCallRecord::new(
                source,
                session_id,
                call_id,
                "tool",
                ToolCallOrigin::Transcript,
            ) else {
                return;
            };
            rec.provider_call_id = Some(call_id.to_owned());
            rec.ended_at = ts;
            let (failed, err_summary) = classify_codex_output(&payload["output"]);
            rec.status = if failed {
                ToolCallStatus::Failed
            } else {
                ToolCallStatus::Completed
            };
            rec.error_summary = err_summary;
            out.push(rec);
        }
        Some("local_shell_call") => {
            *seq += 1;
            let call_id = payload["call_id"]
                .as_str()
                .or_else(|| payload["id"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let uid = call_id
                .map(str::to_owned)
                .unwrap_or_else(|| format!("codex-shell:{seq}"));
            let Some(mut rec) = ToolCallRecord::new(
                source,
                session_id,
                uid,
                "local_shell_call",
                ToolCallOrigin::Transcript,
            ) else {
                return;
            };
            rec.provider_call_id = call_id.map(str::to_owned);
            rec.seq = *seq;
            rec.started_at = ts;
            rec.status = payload["status"]
                .as_str()
                .and_then(ToolCallStatus::parse)
                .unwrap_or(ToolCallStatus::Completed);
            rec.model = active_model.clone();
            rec.subagent = subagent;
            if let Some(cmd_arr) = payload["action"]["command"].as_array() {
                let joined: String = cmd_arr
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" ");
                rec.target_summary = redact_summary(&joined, tool_calls::MAX_TARGET_SUMMARY_CHARS);
            } else if let Some(cmd_str) = payload["action"]["command"].as_str() {
                rec.target_summary = redact_summary(cmd_str, tool_calls::MAX_TARGET_SUMMARY_CHARS);
            }
            out.push(rec);
        }
        Some("web_search_call") => {
            *seq += 1;
            let call_id = payload["call_id"]
                .as_str()
                .or_else(|| payload["id"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let uid = call_id
                .map(str::to_owned)
                .unwrap_or_else(|| format!("codex-web:{seq}"));
            let Some(mut rec) = ToolCallRecord::new(
                source,
                session_id,
                uid,
                "web_search_call",
                ToolCallOrigin::Transcript,
            ) else {
                return;
            };
            rec.provider_call_id = call_id.map(str::to_owned);
            rec.seq = *seq;
            rec.started_at = ts;
            rec.status = payload["status"]
                .as_str()
                .and_then(ToolCallStatus::parse)
                .unwrap_or(ToolCallStatus::Completed);
            rec.model = active_model.clone();
            rec.subagent = subagent;
            rec.target_summary = payload["action"]["query"]
                .as_str()
                .or_else(|| payload["query"].as_str())
                .and_then(|q| redact_summary(q, tool_calls::MAX_TARGET_SUMMARY_CHARS));
            out.push(rec);
        }
        _ => {}
    }
}

fn classify_codex_output(output: &Value) -> (bool, Option<String>) {
    let Some(raw) = output.as_str() else {
        if let Some(code) = output["metadata"]["exit_code"].as_i64()
            && code != 0
        {
            return (true, Some(format!("exit code {code}")));
        }
        return (false, None);
    };
    let trimmed = raw.trim();
    // JSON-encoded output object like `{"output":"...","metadata":{"exit_code":1}}`
    if trimmed.starts_with('{')
        && let Ok(parsed) = serde_json::from_str::<Value>(trimmed)
    {
        if let Some(code) = parsed["metadata"]["exit_code"]
            .as_i64()
            .or_else(|| parsed["exit_code"].as_i64())
        {
            if code != 0 {
                return (true, Some(format!("exit code {code}")));
            }
            return (false, None);
        }
        if let Some(err) = parsed["error"].as_str().filter(|s| !s.is_empty()) {
            return (true, redact_error_summary(err));
        }
    }
    // Plain-text shell header like `Process exited with code 1` or `Exit code: 1`
    for line in trimmed.lines().take(6) {
        let l = line.trim();
        for prefix in ["Process exited with code ", "Exit code: ", "exit code: "] {
            if let Some(rest) = l.strip_prefix(prefix)
                && let Some(code_str) = rest.split_whitespace().next()
                && let Ok(code) = code_str.trim_end_matches(['.', ',', ';']).parse::<i64>()
            {
                if code != 0 {
                    return (true, Some(format!("exit code {code}")));
                }
                return (false, None);
            }
        }
    }
    (false, None)
}

#[allow(clippy::too_many_arguments)]
fn parse_copilot_jsonl_line(
    text: &str,
    source: &str,
    session_id: &str,
    project: Option<&str>,
    active_model: &mut Option<String>,
    subagent: bool,
    seq: &mut i64,
    out: &mut Vec<ToolCallRecord>,
) {
    if !text.contains("tool.execution_") {
        return;
    }
    let Ok(val) = serde_json::from_str::<Value>(text) else {
        return;
    };
    let kind = val["type"].as_str().unwrap_or("");
    let ts = parse_timestamp_ms(&val["timestamp"]);
    let data = if val["data"].is_object() {
        &val["data"]
    } else {
        &val
    };
    let call_id = data["toolCallId"]
        .as_str()
        .or_else(|| data["call_id"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    match kind {
        "tool.execution_start" => {
            let Some(raw_name) = data["toolName"].as_str().or_else(|| data["name"].as_str()) else {
                return;
            };
            *seq += 1;
            let uid = call_id
                .map(str::to_owned)
                .unwrap_or_else(|| format!("copilot:{seq}"));
            let Some(mut rec) = ToolCallRecord::new(
                source,
                session_id,
                uid,
                raw_name,
                ToolCallOrigin::Transcript,
            ) else {
                return;
            };
            rec.provider_call_id = call_id.map(str::to_owned);
            rec.seq = *seq;
            rec.started_at = ts;
            rec.status = ToolCallStatus::Running;
            rec.model = active_model.clone();
            rec.subagent = subagent;
            rec.target_summary = if let Some(s) = data["arguments"].as_str() {
                extract_target_from_json_str(&rec.tool_name, rec.category, s, project)
            } else {
                extract_target_summary(&rec.tool_name, rec.category, &data["arguments"], project)
            };
            out.push(rec);
        }
        "tool.execution_complete" => {
            let Some(id) = call_id else { return };
            let raw_name = data["toolName"]
                .as_str()
                .or_else(|| data["name"].as_str())
                .unwrap_or("tool");
            let Some(mut rec) =
                ToolCallRecord::new(source, session_id, id, raw_name, ToolCallOrigin::Transcript)
            else {
                return;
            };
            rec.provider_call_id = Some(id.to_owned());
            rec.ended_at = ts;
            let ok = data["success"].as_bool().unwrap_or(true);
            rec.status = if ok {
                ToolCallStatus::Completed
            } else {
                ToolCallStatus::Failed
            };
            if !ok {
                rec.error_summary = extract_error_from_value(&data["error"]);
            }
            out.push(rec);
        }
        _ => {}
    }
}

/// Defensive transcript parser for Cursor IDE / OpenClaw JSONL formats supporting
/// both Anthropic (`tool_use`/`tool_result`) and OpenAI (`tool_calls`/`role: "tool"`) shapes.
#[allow(clippy::too_many_arguments)]
fn parse_generic_jsonl_line(
    text: &str,
    source: &str,
    session_id: &str,
    project: Option<&str>,
    active_model: &mut Option<String>,
    subagent: bool,
    seq: &mut i64,
    out: &mut Vec<ToolCallRecord>,
) {
    if text.contains("\"tool_use\"") || text.contains("\"tool_result\"") {
        parse_claude_jsonl_line(
            text,
            source,
            session_id,
            project,
            active_model,
            subagent,
            seq,
            out,
        );
        return;
    }
    if !text.contains("\"tool_calls\"") && !text.contains("\"tool_call_id\"") {
        return;
    }
    let Ok(val) = serde_json::from_str::<Value>(text) else {
        return;
    };
    let ts =
        parse_timestamp_ms(&val["timestamp"]).or_else(|| parse_timestamp_ms(&val["created_at"]));
    let msg = if val["message"].is_object() {
        &val["message"]
    } else {
        &val
    };
    if let Some(m) = msg["model"].as_str().filter(|s| !s.is_empty()) {
        *active_model = Some(m.to_owned());
    }
    if let Some(calls) = msg["tool_calls"].as_array() {
        for call in calls {
            let func = &call["function"];
            let Some(raw_name) = func["name"].as_str().or_else(|| call["name"].as_str()) else {
                continue;
            };
            *seq += 1;
            let call_id = call["id"].as_str().map(str::trim).filter(|s| !s.is_empty());
            let uid = call_id
                .map(str::to_owned)
                .unwrap_or_else(|| format!("generic:{seq}"));
            let Some(mut rec) = ToolCallRecord::new(
                source,
                session_id,
                uid,
                raw_name,
                ToolCallOrigin::Transcript,
            ) else {
                continue;
            };
            rec.provider_call_id = call_id.map(str::to_owned);
            rec.seq = *seq;
            rec.started_at = ts;
            rec.status = ToolCallStatus::Running;
            rec.model = active_model.clone();
            rec.subagent = subagent;
            let args = if !func["arguments"].is_null() {
                &func["arguments"]
            } else {
                &call["arguments"]
            };
            rec.target_summary = if let Some(s) = args.as_str() {
                extract_target_from_json_str(&rec.tool_name, rec.category, s, project)
            } else {
                extract_target_summary(&rec.tool_name, rec.category, args, project)
            };
            out.push(rec);
        }
    }
    if msg["role"].as_str() == Some("tool")
        && let Some(call_id) = msg["tool_call_id"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        let raw_name = msg["name"].as_str().unwrap_or("tool");
        if let Some(mut rec) = ToolCallRecord::new(
            source,
            session_id,
            call_id,
            raw_name,
            ToolCallOrigin::Transcript,
        ) {
            rec.provider_call_id = Some(call_id.to_owned());
            rec.ended_at = ts;
            let is_err = msg["is_error"].as_bool().unwrap_or(false);
            rec.status = if is_err {
                ToolCallStatus::Failed
            } else {
                ToolCallStatus::Completed
            };
            if is_err {
                rec.error_summary = extract_error_from_value(&msg["content"]);
            }
            out.push(rec);
        }
    }
}

fn extract_error_from_value(val: &Value) -> Option<String> {
    if let Some(s) = val.as_str() {
        return redact_error_summary(s);
    }
    if let Some(s) = val["message"].as_str() {
        return redact_error_summary(s);
    }
    if let Some(arr) = val.as_array() {
        for item in arr {
            if let Some(s) = item["text"].as_str()
                && let Some(clean) = redact_error_summary(s)
            {
                return Some(clean);
            }
        }
    }
    None
}

/// Read OpenCode tool parts (`part` table where `type='tool'`) incrementally from `opencode.db`.
pub fn read_opencode_tool_calls(
    db_path: &Path,
    session_id: &str,
    watermark: i64,
    project: Option<&str>,
    subagent: bool,
) -> Result<(Vec<ToolCallRecord>, i64)> {
    let db = read_db(db_path)?;
    read_opencode_tool_calls_conn(&db, session_id, watermark, project, subagent)
}

pub fn read_opencode_tool_calls_conn(
    db: &Connection,
    session_id: &str,
    watermark: i64,
    project: Option<&str>,
    subagent: bool,
) -> Result<(Vec<ToolCallRecord>, i64)> {
    let mut stmt = db
        .prepare(
            "SELECT p.id, p.data, p.time_created, COALESCE(p.time_updated, p.time_created, 0),
                    json_extract(m.data, '$.modelID')
             FROM part p
             LEFT JOIN message m ON m.id = p.message_id
             WHERE p.session_id = ?1
               AND json_extract(p.data, '$.type') = 'tool'
               AND COALESCE(p.time_updated, p.time_created, 0) >= ?2
             ORDER BY p.time_created ASC, p.id ASC",
        )
        .or_else(|_| {
            db.prepare(
                "SELECT p.id, p.data, p.time_created, COALESCE(p.time_created, 0),
                        json_extract(m.data, '$.modelID')
                 FROM part p
                 LEFT JOIN message m ON m.id = p.message_id
                 WHERE p.session_id = ?1
                   AND json_extract(p.data, '$.type') = 'tool'
                   AND COALESCE(p.time_created, 0) >= ?2
                 ORDER BY p.time_created ASC, p.id ASC",
            )
        })?;
    let mut rows = stmt.query(rusqlite::params![session_id, watermark])?;
    let mut out = Vec::new();
    let mut max_wm = watermark;
    let mut seq = 0i64;
    while let Some(r) = rows.next()? {
        let part_id: String = r.get(0)?;
        let data_raw: String = r.get(1)?;
        let created: Option<i64> = r.get(2)?;
        let updated: i64 = r.get(3)?;
        let model: Option<String> = r.get(4)?;
        max_wm = max_wm.max(updated);

        let Ok(data) = serde_json::from_str::<Value>(&data_raw) else {
            continue;
        };
        let Some(raw_name) = data["tool"].as_str().or_else(|| data["name"].as_str()) else {
            continue;
        };
        let call_id = data["callID"]
            .as_str()
            .or_else(|| data["callId"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let uid = call_id.map_or(part_id, str::to_owned);
        let Some(mut rec) = ToolCallRecord::new(
            "OpenCode",
            session_id,
            uid,
            raw_name,
            ToolCallOrigin::Sqlite,
        ) else {
            continue;
        };
        seq += 1;
        rec.provider_call_id = call_id.map(str::to_owned);
        rec.seq = seq;
        rec.model = model.filter(|s| !s.is_empty());
        rec.subagent = subagent || rec.category == tool_calls::ToolCategory::Agent;

        let state = &data["state"];
        rec.status = state["status"]
            .as_str()
            .and_then(ToolCallStatus::parse)
            .unwrap_or(ToolCallStatus::Unknown);
        let time = &state["time"];
        rec.started_at = parse_timestamp_ms(&time["start"]).or(created);
        rec.ended_at = parse_timestamp_ms(&time["end"]);
        rec.compute_duration();

        rec.target_summary = state["title"]
            .as_str()
            .and_then(|t| redact_summary(t, tool_calls::MAX_TARGET_SUMMARY_CHARS))
            .or_else(|| {
                extract_target_summary(&rec.tool_name, rec.category, &state["input"], project)
            });
        if rec.status == ToolCallStatus::Failed {
            rec.error_summary = extract_error_from_value(&state["error"]);
        }
        out.push(rec);
    }
    Ok((out, max_wm))
}

/// Read Hermes tool calls incrementally from `state.db` (`messages` table).
pub fn read_hermes_tool_calls(
    db_path: &Path,
    session_id: &str,
    watermark: i64,
    project: Option<&str>,
    model: Option<&str>,
    subagent: bool,
) -> Result<(Vec<ToolCallRecord>, i64)> {
    let db = read_db(db_path)?;
    read_hermes_tool_calls_conn(&db, session_id, watermark, project, model, subagent)
}

pub fn read_hermes_tool_calls_conn(
    db: &Connection,
    session_id: &str,
    watermark: i64,
    project: Option<&str>,
    model: Option<&str>,
    subagent: bool,
) -> Result<(Vec<ToolCallRecord>, i64)> {
    // Probe available columns in `messages` defensively so older/newer Hermes schemas work cleanly.
    let mut cols = BTreeSet::new();
    if let Ok(mut info) = db.prepare("PRAGMA table_info(messages)")
        && let Ok(mut rows) = info.query([])
    {
        while let Ok(Some(r)) = rows.next() {
            if let Ok(name) = r.get::<_, String>(1) {
                cols.insert(name);
            }
        }
    }
    if !cols.contains("id") || !cols.contains("role") {
        return Ok((Vec::new(), watermark));
    }
    let tool_calls_expr = if cols.contains("tool_calls") {
        "tool_calls"
    } else {
        "NULL"
    };
    let tool_call_id_expr = if cols.contains("tool_call_id") {
        "tool_call_id"
    } else {
        "NULL"
    };
    let tool_name_expr = if cols.contains("tool_name") {
        "tool_name"
    } else {
        "NULL"
    };
    let ts_expr = if cols.contains("timestamp") {
        "timestamp"
    } else if cols.contains("created_at") {
        "created_at"
    } else {
        "NULL"
    };
    let sql = format!(
        "SELECT id, role, {tool_calls_expr}, {tool_call_id_expr}, {tool_name_expr}, content, {ts_expr}
         FROM messages
         WHERE session_id = ?1 AND id > ?2
         ORDER BY id ASC"
    );
    let mut stmt = db.prepare(&sql)?;
    let mut rows = stmt.query(rusqlite::params![session_id, watermark])?;
    let mut out = Vec::new();
    let mut max_id = watermark;

    while let Some(r) = rows.next()? {
        let msg_id: i64 = r.get(0)?;
        max_id = max_id.max(msg_id);
        let role: Option<String> = r.get(1)?;
        let tc_json: Option<String> = r.get(2)?;
        let tc_id: Option<String> = r.get(3)?;
        let tc_name: Option<String> = r.get(4)?;
        let content: Option<String> = r.get(5)?;
        let ts_ms = r.get_ref(6).ok().and_then(|v| match v {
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
            rusqlite::types::ValueRef::Text(b) => std::str::from_utf8(b)
                .ok()
                .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
                .map(|dt| dt.timestamp_millis()),
            _ => None,
        });

        if let Some(raw_tc) = tc_json.as_deref().filter(|s| !s.trim().is_empty())
            && let Ok(Value::Array(calls)) = serde_json::from_str::<Value>(raw_tc)
        {
            for (idx, call) in calls.iter().enumerate() {
                let func = &call["function"];
                let Some(raw_name) = func["name"].as_str().or_else(|| call["name"].as_str()) else {
                    continue;
                };
                let call_id = call["id"].as_str().map(str::trim).filter(|s| !s.is_empty());
                let uid = call_id
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("hermes:{msg_id}:{idx}"));
                let Some(mut rec) = ToolCallRecord::new(
                    "Hermes",
                    session_id,
                    uid,
                    raw_name,
                    ToolCallOrigin::Sqlite,
                ) else {
                    continue;
                };
                rec.provider_call_id = call_id.map(str::to_owned);
                rec.seq = msg_id * 100 + idx as i64;
                rec.started_at = ts_ms;
                rec.status = ToolCallStatus::Running;
                rec.model = model.map(str::to_owned);
                rec.subagent = subagent;
                let args = if !func["arguments"].is_null() {
                    &func["arguments"]
                } else {
                    &call["arguments"]
                };
                rec.target_summary = if let Some(s) = args.as_str() {
                    extract_target_from_json_str(&rec.tool_name, rec.category, s, project)
                } else {
                    extract_target_summary(&rec.tool_name, rec.category, args, project)
                };
                out.push(rec);
            }
        }

        if role.as_deref() == Some("tool") {
            let call_id = tc_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
            let raw_name = tc_name
                .as_deref()
                .and_then(sanitize_tool_name)
                .unwrap_or_else(|| "tool".into());
            let uid = call_id
                .map(str::to_owned)
                .unwrap_or_else(|| format!("hermes-tool:{msg_id}"));
            if let Some(mut rec) =
                ToolCallRecord::new("Hermes", session_id, uid, &raw_name, ToolCallOrigin::Sqlite)
            {
                rec.provider_call_id = call_id.map(str::to_owned);
                rec.seq = msg_id * 100;
                rec.ended_at = ts_ms;
                rec.model = model.map(str::to_owned);
                rec.subagent = subagent;
                let (failed, err) = classify_hermes_tool_result(content.as_deref());
                rec.status = if failed {
                    ToolCallStatus::Failed
                } else {
                    ToolCallStatus::Completed
                };
                rec.error_summary = err;
                out.push(rec);
            }
        }
    }
    Ok((out, max_id))
}

fn classify_hermes_tool_result(content: Option<&str>) -> (bool, Option<String>) {
    let Some(raw) = content.map(str::trim).filter(|s| !s.is_empty()) else {
        return (false, None);
    };
    if raw.starts_with('{')
        && let Ok(val) = serde_json::from_str::<Value>(raw)
        && (val["ok"].as_bool() == Some(false)
            || val["success"].as_bool() == Some(false)
            || val["error"].as_str().is_some_and(|e| !e.is_empty()))
    {
        return (
            true,
            val["error"]
                .as_str()
                .and_then(redact_error_summary)
                .or_else(|| Some("tool error".into())),
        );
    }
    (false, None)
}

/// Defensive Antigravity `steps` extractor: decodes only verified JSON step payloads
/// (`step_format = 1` with explicit tool fields) and skips unknown binary protobuf step types
/// silently without ever affecting token/prompt extraction.
pub fn read_antigravity_tool_calls(
    db_path: &Path,
    source: &str,
    session_id: &str,
    watermark: i64,
    project: Option<&str>,
    model: Option<&str>,
    subagent: bool,
) -> Result<(Vec<ToolCallRecord>, i64)> {
    let db = read_db(db_path)?;
    let Ok(mut stmt) = db.prepare(
        "SELECT idx, step_format, step_payload FROM steps WHERE idx > ?1 AND step_type != 14 ORDER BY idx ASC",
    ) else {
        return Ok((Vec::new(), watermark));
    };
    let mut rows = stmt.query([watermark])?;
    let mut out = Vec::new();
    let mut max_idx = watermark;
    while let Some(r) = rows.next()? {
        let idx: i64 = r.get(0)?;
        max_idx = max_idx.max(idx);
        let fmt: i64 = r.get(1).unwrap_or(0);
        // Only decode verified JSON step format (step_format == 1); skip opaque protobuf steps safely.
        if fmt != 1 {
            continue;
        }
        let Ok(raw_ref) = r.get_ref(2) else {
            continue;
        };
        let bytes = match raw_ref {
            rusqlite::types::ValueRef::Text(b) | rusqlite::types::ValueRef::Blob(b)
                if b.len() <= MAX_TOOL_LINE_BYTES =>
            {
                b
            }
            _ => continue,
        };
        let Ok(val) = serde_json::from_slice::<Value>(bytes) else {
            continue;
        };
        let Some(raw_name) = val["tool_name"]
            .as_str()
            .or_else(|| val["toolCall"]["name"].as_str())
        else {
            continue;
        };
        let call_id = val["call_id"]
            .as_str()
            .or_else(|| val["toolCall"]["id"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let uid = call_id
            .map(str::to_owned)
            .unwrap_or_else(|| format!("agy-step:{idx}"));
        let Some(mut rec) =
            ToolCallRecord::new(source, session_id, uid, raw_name, ToolCallOrigin::Sqlite)
        else {
            continue;
        };
        rec.provider_call_id = call_id.map(str::to_owned);
        rec.seq = idx;
        rec.model = model.map(str::to_owned);
        rec.subagent = subagent;
        rec.started_at = parse_timestamp_ms(&val["started_at"])
            .or_else(|| parse_timestamp_ms(&val["metadata"]["createdAt"]));
        rec.ended_at = parse_timestamp_ms(&val["ended_at"])
            .or_else(|| parse_timestamp_ms(&val["metadata"]["completedAt"]));
        rec.compute_duration();
        rec.status = val["status"]
            .as_str()
            .and_then(ToolCallStatus::parse)
            .unwrap_or(ToolCallStatus::Unknown);
        let input = if !val["input"].is_null() {
            &val["input"]
        } else {
            &val["toolCall"]["arguments"]
        };
        rec.target_summary = if let Some(s) = input.as_str() {
            extract_target_from_json_str(&rec.tool_name, rec.category, s, project)
        } else {
            extract_target_summary(&rec.tool_name, rec.category, input, project)
        };
        let (_, cat) = classify(&rec.tool_name);
        rec.category = cat;
        out.push(rec);
    }
    Ok((out, max_idx))
}

fn resolve_cursor_transcript(home: &Path, id: &str) -> Option<PathBuf> {
    if !crate::discovery::valid_id(id) || id.contains("..") {
        return None;
    }
    let root = home.join(".cursor/projects");
    let file = format!("{id}.jsonl");
    let entries = std::fs::read_dir(root).ok()?;
    for entry in entries.take(200).flatten() {
        let base = entry.path().join("agent-transcripts");
        let direct = base.join(&file);
        if direct.is_file() {
            return Some(direct);
        }
        let nested = base.join(id).join(&file);
        if nested.is_file() {
            return Some(nested);
        }
    }
    None
}

fn resolve_openclaw_transcript(home: &Path, id: &str) -> Option<PathBuf> {
    if !crate::discovery::valid_id(id) || id.contains("..") {
        return None;
    }
    let file = format!("{id}.jsonl");
    for dir in [
        ".openclaw/agents",
        ".clawdbot/agents",
        ".moltbot/agents",
        ".moldbot/agents",
    ] {
        let root = home.join(dir);
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        for entry in entries.take(200).flatten() {
            let path = entry.path().join("sessions").join(&file);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn codex_incremental_jsonl_backfills_beyond_2mib_and_handles_truncation_and_partial_lines() {
        let dir = std::env::temp_dir().join(format!("aitm-codex-idx-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let rollout = dir.join("rollout.jsonl");

        // Write tool call #1 at byte 0, followed by > 4.5 MiB of reasoning filler, then tool call #2 & outputs.
        let mut content = String::new();
        content.push_str(
            r#"{"timestamp":"2026-12-08T10:00:00Z","type":"turn_context","payload":{"model":"gpt-5.3-codex"}}"#,
        );
        content.push('\n');
        content.push_str(
            r#"{"timestamp":"2026-12-08T10:00:01Z","type":"response_item","payload":{"type":"function_call","call_id":"call-early","name":"read_file","arguments":"{\"path\":\"/repo/src/lib.rs\"}"}}"#,
        );
        content.push('\n');
        content.push_str(
            r#"{"timestamp":"2026-12-08T10:00:02Z","type":"response_item","payload":{"type":"function_call_output","call_id":"call-early","output":"ok"}}"#,
        );
        content.push('\n');

        let filler = format!(
            "{{\"type\":\"response_item\",\"payload\":{{\"type\":\"reasoning\",\"summary\":\"{}\"}}}}\n",
            "x".repeat(4096)
        );
        for _ in 0..1200 {
            content.push_str(&filler);
        }
        content.push_str(
            r#"{"timestamp":"2026-12-08T10:01:00Z","type":"response_item","payload":{"type":"custom_tool_call","call_id":"call-patch","name":"apply_patch","input":"*** Begin Patch\n*** Update File: /repo/src/main.rs\n@@\n-SECRET\n*** End Patch"}}"#,
        );
        content.push('\n');
        content.push_str(
            r#"{"timestamp":"2026-12-08T10:01:03Z","type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"call-patch","output":"Process exited with code 1\nfailed"}}"#,
        );
        content.push('\n');
        // Partial trailing line without newline — must NOT be consumed yet.
        let partial = r#"{"timestamp":"2026-12-08T10:01:10Z","type":"response_item","payload":{"type":"function_call","call_id":"call-tail","name":"exec_command","arguments":"{\"cmd\":\"cargo test\"}"}}"#;
        content.push_str(&partial[..40]);
        std::fs::write(&rollout, &content).unwrap();

        let mut store = Store::open(Path::new(":memory:")).unwrap();
        let mut model = None;

        // Pass 1 (budget 4 MiB): captures early call before the 2 MiB cutoff!
        let (r1, st1, _) = scan_jsonl_incremental(
            "Codex",
            "s1",
            &rollout,
            None,
            MAX_BYTES_PER_FILE_PER_TICK,
            Some("/repo"),
            &mut model,
            false,
            JsonlFormat::Codex,
        )
        .unwrap()
        .unwrap();
        store.upsert_tool_calls(&r1).unwrap();
        store.set_tool_call_index_state(&st1).unwrap();
        assert_eq!(model.as_deref(), Some("gpt-5.3-codex"));
        assert!(st1.byte_offset < st1.file_len);

        // Pass 2: finishes remaining bytes up to (but excluding) the partial line.
        let (r2, st2, _) = scan_jsonl_incremental(
            "Codex",
            "s1",
            &rollout,
            Some(&st1),
            MAX_BYTES_PER_FILE_PER_TICK,
            Some("/repo"),
            &mut model,
            false,
            JsonlFormat::Codex,
        )
        .unwrap()
        .unwrap();
        store.upsert_tool_calls(&r2).unwrap();
        store.set_tool_call_index_state(&st2).unwrap();

        // Complete the partial line and append newline.
        std::fs::OpenOptions::new()
            .append(true)
            .open(&rollout)
            .unwrap()
            .write_all(format!("{}\n", &partial[40..]).as_bytes())
            .unwrap();
        let (r3, st3, _) = scan_jsonl_incremental(
            "Codex",
            "s1",
            &rollout,
            Some(&st2),
            MAX_BYTES_PER_FILE_PER_TICK,
            Some("/repo"),
            &mut model,
            false,
            JsonlFormat::Codex,
        )
        .unwrap()
        .unwrap();
        store.upsert_tool_calls(&r3).unwrap();
        store.set_tool_call_index_state(&st3).unwrap();

        let page = store
            .list_tool_calls(
                &tool_calls::ListQuery {
                    source: Some("Codex".into()),
                    session_id: Some("s1".into()),
                    order: tool_calls::SortOrder::OldestFirst,
                    ..Default::default()
                },
                0,
            )
            .unwrap();
        assert_eq!(page.total, 3);
        assert_eq!(page.items[0].call_uid, "call-early");
        assert_eq!(page.items[0].target_summary.as_deref(), Some("src/lib.rs"));
        assert_eq!(page.items[0].status, ToolCallStatus::Completed);
        assert_eq!(page.items[0].duration_ms, Some(1000));

        assert_eq!(page.items[1].call_uid, "call-patch");
        assert_eq!(page.items[1].target_summary.as_deref(), Some("src/main.rs"));
        assert_eq!(page.items[1].status, ToolCallStatus::Failed);
        assert_eq!(page.items[1].duration_ms, Some(3000));
        assert_eq!(page.items[1].error_summary.as_deref(), Some("exit code 1"));

        assert_eq!(page.items[2].call_uid, "call-tail");
        assert_eq!(page.items[2].target_summary.as_deref(), Some("cargo test"));
        assert_eq!(page.items[2].status, ToolCallStatus::Running);
        assert_eq!(page.items[2].duration_ms, None);

        // Truncate/rotate file -> resets offset cleanly without duplicating existing call_uids.
        std::fs::write(
            &rollout,
            concat!(
                r#"{"timestamp":"2026-12-08T10:00:01Z","type":"response_item","payload":{"type":"function_call","call_id":"call-early","name":"read_file","arguments":"{\"path\":\"/repo/src/lib.rs\"}"}}"#,
                "\n",
                r#"{"timestamp":"2026-12-08T10:02:00Z","type":"response_item","payload":{"type":"function_call","call_id":"call-after-rotate","name":"grep_search","arguments":"{\"query\":\"tool_calls\"}"}}"#,
                "\n",
            ),
        )
        .unwrap();
        let (r4, st4, _) = scan_jsonl_incremental(
            "Codex",
            "s1",
            &rollout,
            Some(&st3),
            MAX_BYTES_PER_FILE_PER_TICK,
            Some("/repo"),
            &mut model,
            false,
            JsonlFormat::Codex,
        )
        .unwrap()
        .unwrap();
        assert_eq!(st4.byte_offset, st4.file_len);
        store.upsert_tool_calls(&r4).unwrap();
        let page2 = store
            .list_tool_calls(
                &tool_calls::ListQuery {
                    source: Some("Codex".into()),
                    session_id: Some("s1".into()),
                    ..Default::default()
                },
                0,
            )
            .unwrap();
        assert_eq!(page2.total, 4);

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn claude_opencode_and_hermes_indexers_extract_complete_tool_calls() {
        let dir = std::env::temp_dir().join(format!("aitm-multi-idx-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut store = Store::open(Path::new(":memory:")).unwrap();

        // 1. Claude Code JSONL pairing tool_use + tool_result (and hook dedup)
        let fake_tok = format!("{}{}", "sk-", "testfixture1234567890");
        let claude_file = dir.join("claude-s1.jsonl");
        std::fs::write(
            &claude_file,
            format!(
                "{}\n{}\n",
                serde_json::json!({
                    "type": "assistant",
                    "timestamp": "2026-12-08T11:00:00Z",
                    "isSidechain": false,
                    "message": {
                        "model": "claude-sonnet-4",
                        "content": [{
                            "type": "tool_use",
                            "id": "toolu_abc",
                            "name": "Bash",
                            "input": {"command": format!("TOKEN={fake_tok} cargo test")}
                        }]
                    }
                }),
                r#"{"type":"user","timestamp":"2026-12-08T11:00:04Z","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_abc","is_error":true,"content":"Error: test failed"}]}}"#,
            ),
        )
        .unwrap();
        let mut model = None;
        let (recs, _, _) = scan_jsonl_incremental(
            "Claude Code",
            "claude-s1",
            &claude_file,
            None,
            MAX_BYTES_PER_FILE_PER_TICK,
            None,
            &mut model,
            false,
            JsonlFormat::ClaudeCode,
        )
        .unwrap()
        .unwrap();
        store.upsert_tool_calls(&recs).unwrap();
        let claude_page = store
            .list_tool_calls(
                &tool_calls::ListQuery {
                    source: Some("Claude Code".into()),
                    session_id: Some("claude-s1".into()),
                    ..Default::default()
                },
                0,
            )
            .unwrap();
        assert_eq!(claude_page.total, 1);
        assert_eq!(claude_page.items[0].tool_name, "Bash");
        assert_eq!(claude_page.items[0].status, ToolCallStatus::Failed);
        assert_eq!(claude_page.items[0].duration_ms, Some(4000));
        assert!(
            claude_page.items[0]
                .target_summary
                .as_deref()
                .unwrap()
                .contains("[REDACTED]")
        );
        assert!(
            !claude_page.items[0]
                .target_summary
                .as_deref()
                .unwrap()
                .contains(&fake_tok)
        );

        // 2. OpenCode SQLite
        let oc_db_path = dir.join("opencode.db");
        let oc_db = Connection::open(&oc_db_path).unwrap();
        oc_db
            .execute_batch(
                "CREATE TABLE message(id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, data TEXT);
                 CREATE TABLE part(id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT, time_created INTEGER, time_updated INTEGER, data TEXT);
                 INSERT INTO message VALUES('m1','oc-1',1750000001000,'{\"modelID\":\"claude-opus-4\"}');
                 INSERT INTO part VALUES('p1','m1','oc-1',1750000001000,1750000001500,'{\"type\":\"tool\",\"tool\":\"read\",\"callID\":\"oc-call-1\",\"state\":{\"status\":\"completed\",\"title\":\"src/main.rs\",\"time\":{\"start\":1750000001000,\"end\":1750000001450}}}');",
            )
            .unwrap();
        drop(oc_db);
        let (oc_recs, wm) = read_opencode_tool_calls(&oc_db_path, "oc-1", 0, None, false).unwrap();
        assert_eq!(wm, 1_750_000_001_500);
        assert_eq!(oc_recs.len(), 1);
        assert_eq!(oc_recs[0].duration_ms, Some(450));
        assert_eq!(oc_recs[0].model.as_deref(), Some("claude-opus-4"));

        // 3. Hermes SQLite
        let h_db_path = dir.join("state.db");
        let h_db = Connection::open(&h_db_path).unwrap();
        h_db.execute_batch(
            "CREATE TABLE messages(id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT, role TEXT, tool_calls TEXT, tool_call_id TEXT, tool_name TEXT, content TEXT, timestamp REAL);
             INSERT INTO messages(session_id, role, tool_calls, timestamp) VALUES('h1','assistant','[{\"id\":\"hc-1\",\"function\":{\"name\":\"web_search\",\"arguments\":\"{\\\"query\\\":\\\"rust sqlite wal\\\"}\"}}]',1700000000.0);
             INSERT INTO messages(session_id, role, tool_call_id, tool_name, content, timestamp) VALUES('h1','tool','hc-1','web_search','{\"ok\":true}',1700000002.5);",
        )
        .unwrap();
        drop(h_db);
        let (h_recs, h_wm) =
            read_hermes_tool_calls(&h_db_path, "h1", 0, None, Some("hermes-3"), false).unwrap();
        assert_eq!(h_wm, 2);
        store.upsert_tool_calls(&h_recs).unwrap();
        let h_page = store
            .list_tool_calls(
                &tool_calls::ListQuery {
                    source: Some("Hermes".into()),
                    session_id: Some("h1".into()),
                    ..Default::default()
                },
                0,
            )
            .unwrap();
        assert_eq!(h_page.total, 1);
        assert_eq!(h_page.items[0].tool_name, "web_search");
        assert_eq!(h_page.items[0].duration_ms, Some(2500));
        assert_eq!(h_page.items[0].status, ToolCallStatus::Completed);

        std::fs::remove_dir_all(dir).unwrap();
    }
}
