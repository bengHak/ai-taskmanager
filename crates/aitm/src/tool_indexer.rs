//! Incremental, non-blocking local file and SQLite tool-call indexers.
//! All external file/DB I/O and parsing execute strictly outside `Store`'s writer lock.
mod codex_code_mode;
mod codex_oversized;

use self::codex_oversized::{
    CodexOversizedScanner, MAX_OVERSIZED_CODEX_LINE_BYTES, classify_codex_output,
};
use crate::{
    Session,
    store::Store,
    telemetry::{self, Cache, DbStamp, db_stamp, read_db},
    tool_calls::{
        self, IndexState, ToolCallOrigin, ToolCallRecord, ToolCallStatus, ToolCategory, classify,
        extract_target_summary, redact_error_summary, redact_summary, sanitize_tool_name,
    },
};
use anyhow::Result;
use chrono::DateTime;
use directories::BaseDirs;
use prost::Message;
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
    /// Keyed by `(source, session_id, db_path)` so sessions sharing a single SQLite database
    /// (such as OpenCode's `opencode.db` or Hermes's `state.db`) track DB updates independently.
    db_stamps: BTreeMap<(String, String, PathBuf), DbStamp>,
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
        let mut pass_db_stamps = BTreeMap::<PathBuf, DbStamp>::new();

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
                        if forced
                            || (pass_start.elapsed() < MAX_PASS_DURATION
                                && pass_bytes < MAX_PASS_BYTES)
                        {
                            pass_bytes +=
                                self.repair_codex_running_outputs(db, &session.id, &path, forced);
                        }
                        if forced
                            || (pass_start.elapsed() < MAX_PASS_DURATION
                                && pass_bytes < MAX_PASS_BYTES)
                        {
                            pass_bytes += self.index_codex_command_history(
                                db,
                                &session.id,
                                &path,
                                mdl,
                                subagent,
                            );
                        }
                        if pass_bytes < MAX_PASS_BYTES
                            && (forced || pass_start.elapsed() < MAX_PASS_DURATION)
                        {
                            pass_bytes += self.repair_codex_code_mode(db, &session.id, &path);
                        }
                    }
                }
                "OpenCode" => {
                    if let Some(home) = opencode_home.as_deref() {
                        let db_path = home.join("opencode.db");
                        self.index_sqlite_opencode(
                            db,
                            &db_path,
                            session,
                            project,
                            subagent,
                            &mut pass_db_stamps,
                        );
                    }
                }
                "Hermes" => {
                    if let Some(home) = hermes_home.as_deref() {
                        let db_path = home.join("state.db");
                        self.index_sqlite_hermes(
                            db,
                            &db_path,
                            session,
                            project,
                            subagent,
                            &mut pass_db_stamps,
                        );
                    }
                }
                "Antigravity" => {
                    let recorded = session
                        .local
                        .as_ref()
                        .and_then(|d| d.antigravity_home.as_ref());
                    let db_path = recorded
                        .into_iter()
                        .chain(agy_homes.iter())
                        .map(|h| h.join("conversations").join(format!("{}.db", session.id)))
                        .find(|p| p.is_file());
                    if let Some(db_path) = db_path {
                        self.index_sqlite_antigravity(
                            db,
                            &db_path,
                            session,
                            project,
                            subagent,
                            &mut pass_db_stamps,
                        );
                    } else if let Some(transcript) = recorded
                        .into_iter()
                        .chain(agy_homes.iter())
                        .map(|h| {
                            h.join("brain")
                                .join(&session.id)
                                .join(".system_generated")
                                .join("logs")
                                .join("transcript.jsonl")
                        })
                        .find(|p| p.is_file())
                    {
                        pass_bytes += self.index_jsonl_session(
                            db,
                            &session.source,
                            &session.id,
                            &transcript,
                            project,
                            session_model,
                            subagent,
                            JsonlFormat::AntigravityTranscript,
                            forced,
                        );
                    }
                }
                "Antigravity IDE Extension" => {
                    let recorded = session
                        .local
                        .as_ref()
                        .and_then(|d| d.antigravity_home.as_ref());
                    let db_path = recorded
                        .into_iter()
                        .chain(agy_ext_home.iter())
                        .chain(agy_homes.iter())
                        .map(|h| h.join("conversations").join(format!("{}.db", session.id)))
                        .find(|p| p.is_file());
                    if let Some(db_path) = db_path {
                        self.index_sqlite_antigravity(
                            db,
                            &db_path,
                            session,
                            project,
                            subagent,
                            &mut pass_db_stamps,
                        );
                    } else if let Some(transcript) = recorded
                        .into_iter()
                        .chain(agy_ext_home.iter())
                        .chain(agy_homes.iter())
                        .map(|h| {
                            h.join("brain")
                                .join(&session.id)
                                .join(".system_generated")
                                .join("logs")
                                .join("transcript.jsonl")
                        })
                        .find(|p| p.is_file())
                    {
                        pass_bytes += self.index_jsonl_session(
                            db,
                            &session.source,
                            &session.id,
                            &transcript,
                            project,
                            session_model,
                            subagent,
                            JsonlFormat::AntigravityTranscript,
                            forced,
                        );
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
        let mut code_mode = codex_code_mode::Scan::default();
        let Ok(Some((records, next_state, read_bytes))) = scan_jsonl_incremental_inner(
            source,
            session_id,
            path,
            prev.as_ref(),
            budget,
            project,
            &mut active_model,
            subagent,
            format,
            None,
            (format == JsonlFormat::Codex).then_some(&mut code_mode),
        ) else {
            return 0;
        };
        if let Some(model) = active_model {
            self.last_models.insert(key, model);
        }
        let mut store = db.lock().unwrap();
        if store.upsert_tool_calls(&records).is_ok()
            && store
                .remove_codex_code_mode_duplicates(session_id, &code_mode.duplicates)
                .is_ok()
            && store.set_tool_call_index_state(&next_state).is_ok()
            && format == JsonlFormat::Codex
        {
            if prev.is_none() {
                // New artifacts index structured commands in the live pass from byte zero.
                let mut history = next_state.clone();
                history.artifact_path = codex_history_key(&artifact);
                history.watermark_int = -1;
                let _ = store.set_tool_call_index_state(&history);
                history.artifact_path = codex_code_mode_repair_key(&artifact);
                let _ = store.set_tool_call_index_state(&history);
            }
            let reset_from_start = prev.as_ref().is_none_or(|st| {
                st.byte_offset < 0
                    || next_state.file_len < st.byte_offset
                    || (next_state.inode.is_some()
                        && st.inode.is_some()
                        && next_state.inode != st.inode)
            });
            if reset_from_start {
                // Fresh or rotated artifacts scan oversized tool outputs in the live pass.
                let mut repair = next_state;
                repair.artifact_path = codex_output_repair_key(&artifact);
                repair.watermark_int = -1;
                let _ = store.set_tool_call_index_state(&repair);
            }
        }
        read_bytes
    }

    fn repair_codex_running_outputs(
        &self,
        db: &Mutex<Store>,
        session_id: &str,
        path: &Path,
        forced: bool,
    ) -> usize {
        let artifact = path.to_string_lossy();
        let repair_key = codex_output_repair_key(&artifact);
        let (previous, live, running_ids) = {
            let store = db.lock().unwrap();
            let previous = store
                .get_tool_call_index_state("Codex", session_id, &repair_key)
                .ok()
                .flatten();
            if previous.as_ref().is_some_and(|st| st.watermark_int < 0) {
                return 0;
            }
            let live = store
                .get_tool_call_index_state("Codex", session_id, &artifact)
                .ok()
                .flatten();
            let running_ids = store
                .running_tool_call_ids("Codex", session_id)
                .unwrap_or_default();
            (previous, live, running_ids)
        };

        let Some(live_state) = live.filter(|st| st.byte_offset > 0) else {
            return 0;
        };

        if running_ids.is_empty() {
            let mut done = previous.unwrap_or(live_state);
            done.artifact_path = repair_key;
            done.watermark_int = -1;
            let mut store = db.lock().unwrap();
            let _ = store.set_tool_call_index_state(&done);
            return 0;
        }

        let end = previous
            .as_ref()
            .map_or(live_state.byte_offset, |st| st.watermark_int);
        let offset = previous.as_ref().map_or(0, |st| st.byte_offset);
        let Some((inode, file_len, mtime_ns)) = file_meta_stamp(path) else {
            return 0;
        };
        let rotated = previous.as_ref().is_some_and(|st| {
            st.byte_offset < 0
                || file_len < st.byte_offset
                || (inode.is_some() && st.inode.is_some() && inode != st.inode)
        });
        if rotated || offset >= end {
            let done = IndexState {
                source: "Codex".into(),
                session_id: session_id.to_owned(),
                artifact_path: repair_key,
                inode,
                byte_offset: end.min(file_len),
                file_len,
                mtime_ns,
                watermark_int: -1,
            };
            let mut store = db.lock().unwrap();
            let _ = store.set_tool_call_index_state(&done);
            return 0;
        }

        let budget = if forced {
            MAX_BYTES_PER_FILE_PER_TICK * 4
        } else {
            MAX_BYTES_PER_FILE_PER_TICK
        };
        let remaining = usize::try_from(end - offset).unwrap_or(usize::MAX);
        let mut remaining_ids = running_ids;
        let mut model = None;
        let Ok(Some((records, mut state, read_bytes))) = scan_jsonl_incremental_inner(
            "Codex",
            session_id,
            path,
            previous.as_ref(),
            remaining.min(budget),
            None,
            &mut model,
            false,
            JsonlFormat::CodexOutputRepair,
            Some(&mut remaining_ids),
            None,
        ) else {
            return 0;
        };
        state.artifact_path = repair_key;
        let clamped_end = end.min(state.file_len);
        let stalled_at_unchanged = state.byte_offset <= offset
            && previous
                .as_ref()
                .is_some_and(|st| st.file_len == state.file_len && st.mtime_ns == state.mtime_ns);
        let done =
            remaining_ids.is_empty() || state.byte_offset >= clamped_end || stalled_at_unchanged;
        state.watermark_int = if done { -1 } else { clamped_end };
        let mut store = db.lock().unwrap();
        let upsert_ok = records.is_empty() || store.upsert_tool_calls(&records).is_ok();
        if upsert_ok {
            let _ = store.set_tool_call_index_state(&state);
        }
        read_bytes
    }

    fn index_codex_command_history(
        &self,
        db: &Mutex<Store>,
        session_id: &str,
        path: &Path,
        model: Option<&str>,
        subagent: bool,
    ) -> usize {
        let artifact = path.to_string_lossy();
        let history_key = codex_history_key(&artifact);
        let (previous, end) = {
            let store = db.lock().unwrap();
            let previous = store
                .get_tool_call_index_state("Codex", session_id, &history_key)
                .ok()
                .flatten();
            let end = match &previous {
                Some(state) if state.watermark_int < 0 => return 0,
                Some(state) => state.watermark_int,
                None => store
                    .get_tool_call_index_state("Codex", session_id, &artifact)
                    .ok()
                    .flatten()
                    .map_or(0, |state| state.byte_offset),
            };
            (previous, end)
        };
        let offset = previous.as_ref().map_or(0, |state| state.byte_offset);
        if offset >= end {
            return 0;
        }

        // The independent cursor stops at the old indexed prefix. Existing tool rows
        // and the live cursor remain in place while structured events are filled in.
        let remaining = usize::try_from(end - offset).unwrap_or(usize::MAX);
        let mut model = model.map(str::to_owned);
        let mut code_mode = codex_code_mode::Scan::default();
        let Ok(Some((records, mut state, read_bytes))) = scan_jsonl_incremental_inner(
            "Codex",
            session_id,
            path,
            previous.as_ref(),
            remaining.min(MAX_BYTES_PER_FILE_PER_TICK),
            None,
            &mut model,
            subagent,
            JsonlFormat::CodexCommandHistory,
            None,
            Some(&mut code_mode),
        ) else {
            return 0;
        };
        state.artifact_path = history_key;
        let end = end.min(state.file_len);
        state.watermark_int = if state.byte_offset >= end { -1 } else { end };
        let mut store = db.lock().unwrap();
        if store.upsert_tool_calls(&records).is_ok()
            && store
                .remove_codex_code_mode_duplicates(session_id, &code_mode.duplicates)
                .is_ok()
        {
            let _ = store.set_tool_call_index_state(&state);
        }
        read_bytes
    }

    fn repair_codex_code_mode(&self, db: &Mutex<Store>, session_id: &str, path: &Path) -> usize {
        let artifact = path.to_string_lossy();
        let repair_key = codex_code_mode_repair_key(&artifact);
        let (previous, live) = {
            let mut store = db.lock().unwrap();
            let Ok(previous) = store.get_tool_call_index_state("Codex", session_id, &repair_key)
            else {
                return 0;
            };
            if previous
                .as_ref()
                .is_some_and(|state| state.watermark_int < 0)
                || store.is_paused("Codex")
            {
                return 0;
            }
            let Ok(Some(live)) = store.get_tool_call_index_state("Codex", session_id, &artifact)
            else {
                return 0;
            };
            if live.byte_offset <= 0 {
                return 0;
            }
            match store.has_codex_code_mode_wrappers(session_id) {
                Ok(true) => (previous, live),
                Ok(false) => {
                    let mut done = live;
                    done.artifact_path = repair_key;
                    done.watermark_int = -1;
                    let _ = store.set_tool_call_index_state(&done);
                    return 0;
                }
                Err(_) => return 0,
            }
        };

        // Keep the upper bound fixed across ticks. The live index handles later appends.
        let resume = previous
            .as_ref()
            .filter(|state| state.inode == live.inode && state.watermark_int <= live.byte_offset);
        let end = resume.map_or(live.byte_offset, |state| state.watermark_int);
        let offset = resume.map_or(0, |state| state.byte_offset);
        let budget = usize::try_from(end - offset)
            .unwrap_or(0)
            .min(MAX_BYTES_PER_FILE_PER_TICK);
        if budget == 0 {
            return 0;
        }
        let mut code_mode = codex_code_mode::Scan::default();
        let Ok(Some((_, mut state, read_bytes))) = scan_jsonl_incremental_inner(
            "Codex",
            session_id,
            path,
            resume,
            budget,
            None,
            &mut None,
            false,
            JsonlFormat::CodexCodeModeRepair,
            None,
            Some(&mut code_mode),
        ) else {
            return 0;
        };
        if state.inode != live.inode
            || state.file_len < end
            || file_meta_stamp(path) != Some((state.inode, state.file_len, state.mtime_ns))
        {
            return read_bytes;
        }
        state.artifact_path = repair_key;
        // A legacy cursor may stop within a discarded oversized line.
        state.watermark_int = if state.byte_offset >= end || state.byte_offset == offset {
            -1
        } else {
            end
        };
        let mut store = db.lock().unwrap();
        if !store.is_paused("Codex")
            && store
                .get_tool_call_index_state("Codex", session_id, &state.artifact_path)
                .is_ok_and(|current| current == previous)
            && store
                .remove_codex_code_mode_duplicates(session_id, &code_mode.duplicates)
                .is_ok()
        {
            let _ = store.set_tool_call_index_state(&state);
        }
        read_bytes
    }

    fn pass_db_stamp(pass_db_stamps: &mut BTreeMap<PathBuf, DbStamp>, db_path: &Path) -> DbStamp {
        if let Some(&ver) = pass_db_stamps.get(db_path) {
            return ver;
        }
        let ver = db_stamp(db_path);
        pass_db_stamps.insert(db_path.to_path_buf(), ver);
        ver
    }

    fn index_sqlite_opencode(
        &mut self,
        db: &Mutex<Store>,
        db_path: &Path,
        session: &Session,
        project: Option<&str>,
        subagent: bool,
        pass_db_stamps: &mut BTreeMap<PathBuf, DbStamp>,
    ) {
        let ver = Self::pass_db_stamp(pass_db_stamps, db_path);
        if !ver.exists() {
            self.db_stamps.retain(|(_, _, p), _| p != db_path);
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
        let stamp_key = (
            session.source.clone(),
            session.id.clone(),
            db_path.to_path_buf(),
        );
        if prev.is_some() && self.db_stamps.get(&stamp_key) == Some(&ver) {
            return;
        }
        let watermark = prev.as_ref().map_or(0, |s| s.watermark_int);
        let Ok((records, next_wm)) =
            read_opencode_tool_calls(db_path, &session.id, watermark, project, subagent)
        else {
            return;
        };
        self.db_stamps.insert(stamp_key, ver);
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
        pass_db_stamps: &mut BTreeMap<PathBuf, DbStamp>,
    ) {
        let ver = Self::pass_db_stamp(pass_db_stamps, db_path);
        if !ver.exists() {
            self.db_stamps.retain(|(_, _, p), _| p != db_path);
            return;
        }
        let artifact = db_path.to_string_lossy().into_owned();
        let backfill_key = hermes_outcome_backfill_key(&artifact);
        let (prev, backfill) = {
            let store = db.lock().unwrap();
            let prev = store
                .get_tool_call_index_state(&session.source, &session.id, &artifact)
                .ok()
                .flatten();
            let backfill = store
                .get_tool_call_index_state(&session.source, &session.id, &backfill_key)
                .ok()
                .flatten();
            (prev, backfill)
        };
        let model = session.local.as_ref().and_then(|d| d.model.as_deref());

        // One-time bounded backfill for Hermes sessions indexed prior to exit-code / status
        // and command_failed outcome classification so existing rows recover true failures.
        if let Some(prev_state) = prev.as_ref()
            && prev_state.watermark_int > 0
            && backfill.as_ref().is_none_or(|st| st.watermark_int >= 0)
        {
            let start_id = backfill.as_ref().map_or(0, |st| st.byte_offset);
            let end_id = backfill
                .as_ref()
                .map(|st| st.watermark_int)
                .unwrap_or(prev_state.watermark_int);
            if start_id < end_id
                && let Ok((records, last_id, reached_end)) = read_hermes_tool_calls_range(
                    db_path,
                    &session.id,
                    start_id,
                    Some(end_id),
                    Some(HERMES_BACKFILL_BATCH_ROWS),
                    project,
                    model,
                    subagent,
                )
            {
                let done = reached_end || last_id >= end_id || last_id <= start_id;
                let backfill_state = IndexState {
                    source: session.source.clone(),
                    session_id: session.id.clone(),
                    artifact_path: backfill_key.clone(),
                    inode: None,
                    byte_offset: last_id.max(start_id),
                    file_len: 0,
                    mtime_ns: 0,
                    watermark_int: if done { -1 } else { end_id },
                };
                let mut store = db.lock().unwrap();
                let upsert_ok = records.is_empty() || store.upsert_tool_calls(&records).is_ok();
                if upsert_ok {
                    let _ = store.set_tool_call_index_state(&backfill_state);
                }
            } else if start_id >= end_id {
                let backfill_state = IndexState {
                    source: session.source.clone(),
                    session_id: session.id.clone(),
                    artifact_path: backfill_key.clone(),
                    inode: None,
                    byte_offset: end_id,
                    file_len: 0,
                    mtime_ns: 0,
                    watermark_int: -1,
                };
                let mut store = db.lock().unwrap();
                let _ = store.set_tool_call_index_state(&backfill_state);
            }
        }

        let stamp_key = (
            session.source.clone(),
            session.id.clone(),
            db_path.to_path_buf(),
        );
        if prev.is_some() && self.db_stamps.get(&stamp_key) == Some(&ver) {
            return;
        }
        let watermark = prev.as_ref().map_or(0, |s| s.watermark_int);
        let Ok((records, next_wm)) =
            read_hermes_tool_calls(db_path, &session.id, watermark, project, model, subagent)
        else {
            return;
        };
        self.db_stamps.insert(stamp_key, ver);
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
        let upsert_ok = records.is_empty() || store.upsert_tool_calls(&records).is_ok();
        if upsert_ok && store.set_tool_call_index_state(&next_state).is_ok() && prev.is_none() {
            // New sessions index with full outcome classification from message ID 0.
            let done_backfill = IndexState {
                source: session.source.clone(),
                session_id: session.id.clone(),
                artifact_path: backfill_key,
                inode: None,
                byte_offset: next_state.watermark_int,
                file_len: 0,
                mtime_ns: 0,
                watermark_int: -1,
            };
            let _ = store.set_tool_call_index_state(&done_backfill);
        }
    }

    fn index_sqlite_antigravity(
        &mut self,
        db: &Mutex<Store>,
        db_path: &Path,
        session: &Session,
        project: Option<&str>,
        subagent: bool,
        pass_db_stamps: &mut BTreeMap<PathBuf, DbStamp>,
    ) {
        let ver = Self::pass_db_stamp(pass_db_stamps, db_path);
        if !ver.exists() {
            self.db_stamps.retain(|(_, _, p), _| p != db_path);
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
        let stamp_key = (
            session.source.clone(),
            session.id.clone(),
            db_path.to_path_buf(),
        );
        if prev.is_some() && self.db_stamps.get(&stamp_key) == Some(&ver) {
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
        self.db_stamps.insert(stamp_key, ver);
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
    CodexCommandHistory,
    CodexOutputRepair,
    CodexCodeModeRepair,
    CopilotCli,
    AntigravityTranscript,
    GenericTranscript,
}

impl JsonlFormat {
    const fn supports_oversized_codex_output(self) -> bool {
        matches!(self, Self::Codex | Self::CodexOutputRepair)
    }
}

const HERMES_BACKFILL_BATCH_ROWS: usize = 500;

fn codex_history_key(artifact_path: &str) -> String {
    // Real rollout paths are absolute. The prefix identifies a separate cursor
    // on the same artifact in the existing index-state table.
    format!("codex-command-history:{artifact_path}")
}

fn codex_output_repair_key(artifact_path: &str) -> String {
    // Independent one-time bounded repair cursor for pre-indexed Codex rollouts
    // that still have Running rows whose matching oversized outputs were dropped.
    format!("codex-output-repair:{artifact_path}")
}

fn codex_code_mode_repair_key(artifact_path: &str) -> String {
    format!("codex-code-mode-repair:{artifact_path}")
}

fn hermes_outcome_backfill_key(artifact_path: &str) -> String {
    // Independent one-time backfill cursor for Hermes sessions indexed before
    // exit-code / approval outcome classification.
    format!("hermes-outcome-backfill:{artifact_path}")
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
    scan_jsonl_incremental_inner(
        source,
        session_id,
        path,
        prev,
        byte_budget,
        project,
        active_model,
        subagent,
        format,
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn scan_jsonl_incremental_inner(
    source: &str,
    session_id: &str,
    path: &Path,
    prev: Option<&IndexState>,
    byte_budget: usize,
    project: Option<&str>,
    active_model: &mut Option<String>,
    subagent: bool,
    format: JsonlFormat,
    mut filter_call_ids: Option<&mut BTreeSet<String>>,
    mut code_mode: Option<&mut codex_code_mode::Scan>,
) -> Result<Option<(Vec<ToolCallRecord>, IndexState, usize)>> {
    let Some((inode, file_len, mtime_ns)) = file_meta_stamp(path) else {
        return Ok(None);
    };
    let artifact_path = path.to_string_lossy().into_owned();
    let (mut offset, mut seq) = match prev {
        Some(st) => {
            let rotated = st.byte_offset < 0
                || file_len < st.byte_offset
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
    let overlapped = if let Some(scan) = code_mode.as_deref_mut().filter(|_| offset > 0) {
        scan.seed(&mut file, offset)?
    } else {
        0
    };
    let mut discard_line = false;
    if offset > 0 {
        file.seek(SeekFrom::Start((offset - 1) as u64))?;
        let mut prev_byte = [0u8; 1];
        match file.read_exact(&mut prev_byte) {
            Ok(()) => {
                // If offset does not immediately follow '\n' (continuing past an oversized
                // line across ticks or healing a previously misaligned offset), discard
                // bytes until the next '\n' instead of attempting to parse a mid-line fragment.
                discard_line = prev_byte[0] != b'\n';
            }
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                // File shrank concurrently between stat and open; retry on the next tick.
                return Ok(None);
            }
            Err(e) => return Err(e.into()),
        }
    }

    let effective_budget = if format == JsonlFormat::CodexCodeModeRepair {
        byte_budget
    } else {
        byte_budget.max(MAX_TOOL_LINE_BYTES).max(JSONL_CHUNK_BYTES)
    };
    let to_read_total = ((file_len - offset) as usize).min(effective_budget);
    let supports_oversized = format.supports_oversized_codex_output();
    let mut records = Vec::new();
    let mut read_so_far = 0usize;
    let mut carry = Vec::<u8>::new();
    let mut line_len = 0i64;
    let mut chunk_buf = Vec::new();
    let mut oversized: Option<CodexOversizedScanner> = None;
    let mut early_done = false;

    let push_filtered = |rec: ToolCallRecord,
                         records: &mut Vec<ToolCallRecord>,
                         filter_ids: &mut Option<&mut BTreeSet<String>>| {
        if let Some(ids) = filter_ids.as_deref_mut() {
            if ids.remove(&rec.call_uid) {
                records.push(rec);
            }
        } else {
            records.push(rec);
        }
    };

    while read_so_far < to_read_total && !early_done {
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
                let total_len = line_len + slice.len() as i64;
                let line_offset = offset;
                offset += total_len;
                if (discard_line || total_len > MAX_TOOL_LINE_BYTES as i64)
                    && let Some(scan) = code_mode.as_deref_mut()
                {
                    scan.interrupt();
                }
                if let Some(mut sc) = oversized.take() {
                    sc.feed(slice);
                    if let Some(rec) = sc.finish(source, session_id) {
                        push_filtered(rec, &mut records, &mut filter_call_ids);
                    }
                } else if !discard_line && total_len <= MAX_TOOL_LINE_BYTES as i64 {
                    let before_len = records.len();
                    let line = if carry.is_empty() {
                        slice
                    } else {
                        carry.extend_from_slice(slice);
                        &carry
                    };
                    if let Some(scan) = code_mode.as_deref_mut() {
                        scan.observe(line, line_offset);
                    }
                    parse_jsonl_line(
                        format,
                        line,
                        source,
                        session_id,
                        project,
                        active_model,
                        subagent,
                        &mut seq,
                        &mut records,
                    );
                    if let Some(ids) = filter_call_ids.as_deref_mut()
                        && records.len() > before_len
                    {
                        let mut write = before_len;
                        for read in before_len..records.len() {
                            if ids.remove(&records[read].call_uid) {
                                if write != read {
                                    records.swap(write, read);
                                }
                                write += 1;
                            }
                        }
                        records.truncate(write);
                    }
                } else if !discard_line && supports_oversized {
                    // Line crossed MAX_TOOL_LINE_BYTES and terminated in the same chunk.
                    let mut sc = CodexOversizedScanner::new();
                    sc.feed(&carry);
                    sc.feed(slice);
                    if let Some(rec) = sc.finish(source, session_id) {
                        push_filtered(rec, &mut records, &mut filter_call_ids);
                    }
                }
                carry.clear();
                line_len = 0;
                discard_line = false;
                start = idx + 1;
                if filter_call_ids.as_ref().is_some_and(|ids| ids.is_empty()) {
                    early_done = true;
                    break;
                }
            }
        }
        if !early_done && start < chunk_buf.len() {
            let rem = &chunk_buf[start..];
            line_len += rem.len() as i64;
            if let Some(sc) = oversized.as_mut() {
                sc.feed(rem);
                if sc.should_discard() || line_len > MAX_OVERSIZED_CODEX_LINE_BYTES as i64 {
                    oversized = None;
                    discard_line = true;
                }
            } else if !discard_line {
                // Any line with >= MAX_TOOL_LINE_BYTES non-newline bytes will exceed
                // MAX_TOOL_LINE_BYTES once '\n' arrives. For Codex tool outputs, switch to
                // the O(1)-memory streaming extractor; otherwise discard without buffering.
                if line_len >= MAX_TOOL_LINE_BYTES as i64 {
                    if supports_oversized {
                        let mut sc = CodexOversizedScanner::new();
                        sc.feed(&carry);
                        sc.feed(rem);
                        carry.clear();
                        carry.shrink_to(0);
                        if sc.should_discard() || line_len > MAX_OVERSIZED_CODEX_LINE_BYTES as i64 {
                            discard_line = true;
                        } else {
                            oversized = Some(sc);
                        }
                    } else {
                        discard_line = true;
                        carry.clear();
                    }
                } else {
                    carry.extend_from_slice(rem);
                }
            }
        }
    }

    if let Some(mut sc) = oversized.take() {
        // Finish streaming an active, relevant oversized Codex tool-output line to '\n'
        // with O(1) memory, capped at MAX_OVERSIZED_CODEX_LINE_BYTES.
        loop {
            chunk_buf.resize(JSONL_CHUNK_BYTES, 0);
            let n = file.read(&mut chunk_buf)?;
            if n == 0 {
                // Reached EOF without '\n'. Wait one tick if the file just changed (active
                // write); if unchanged since the previous tick, advance past the truncated tail.
                let unchanged_eof = prev.is_some_and(|st| {
                    st.file_len == file_len && st.mtime_ns == mtime_ns && st.byte_offset == offset
                });
                if unchanged_eof {
                    offset += line_len;
                }
                break;
            }
            chunk_buf.truncate(n);
            read_so_far += n;
            if let Some(idx) = chunk_buf.iter().position(|&b| b == b'\n') {
                let slice = &chunk_buf[..=idx];
                let total_len = line_len + slice.len() as i64;
                offset += total_len;
                sc.feed(slice);
                if let Some(rec) = sc.finish(source, session_id) {
                    push_filtered(rec, &mut records, &mut filter_call_ids);
                }
                line_len = 0;
                break;
            }
            line_len += n as i64;
            sc.feed(&chunk_buf);
            if sc.should_discard() || line_len > MAX_OVERSIZED_CODEX_LINE_BYTES as i64 {
                discard_line = true;
                break;
            }
        }
    }

    // When already discarding an oversized or misaligned line without hitting '\n' in this
    // tick's budget, advance offset across the discarded bytes. The byte at `offset - 1` is
    // guaranteed not to be '\n', so the next tick resumes in discard mode and skips until '\n'
    // without deadlocking or corrupting byte_offset.
    if discard_line && line_len > 0 {
        offset += line_len;
    }

    let state = IndexState {
        source: source.to_owned(),
        session_id: session_id.to_owned(),
        artifact_path,
        inode,
        byte_offset: offset,
        file_len: file_len.max(offset),
        mtime_ns,
        watermark_int: seq,
    };
    Ok(Some((records, state, read_so_far + overlapped)))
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
        JsonlFormat::CodexCommandHistory => {
            if let Some(record) =
                codex_command_event(text, source, session_id, active_model.as_deref(), subagent)
            {
                out.push(record);
            }
        }
        JsonlFormat::CodexOutputRepair => {
            if let Some(record) = parse_codex_output_jsonl_line(text, source, session_id) {
                out.push(record);
            }
        }
        JsonlFormat::CodexCodeModeRepair => {}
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
        JsonlFormat::AntigravityTranscript => parse_antigravity_transcript_line(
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
                rec.capture_input(&block["input"], project);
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
                let result = block["is_error"].as_bool();
                let is_err = result.unwrap_or(false);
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
                rec.command_failed = result;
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
    if let Some(record) =
        codex_command_event(text, source, session_id, active_model.as_deref(), subagent)
    {
        out.push(record);
        return;
    }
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
            rec.capture_value_input(&payload["arguments"], project);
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
            rec.capture_value_input(&payload["input"], project);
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
            let (failed, err_summary, command_failed) = classify_codex_output(&payload["output"]);
            rec.command_failed = command_failed;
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
            rec.capture_command(&payload["action"]["command"]);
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

fn codex_command_event(
    text: &str,
    source: &str,
    session_id: &str,
    model: Option<&str>,
    subagent: bool,
) -> Option<ToolCallRecord> {
    if !text.contains("\"item_completed\"") || !text.contains("\"CommandExecution\"") {
        return None;
    }
    let record: Value = serde_json::from_str(text).ok()?;
    let payload = &record["payload"];
    let item = &payload["item"];
    if record["type"].as_str() != Some("event_msg")
        || payload["type"].as_str() != Some("item_completed")
        || item["type"].as_str() != Some("CommandExecution")
        || !matches!(
            item["source"].as_str(),
            Some("agent" | "unified_exec_startup")
        )
    {
        return None;
    }
    let status = match item["status"].as_str()? {
        "completed" => ToolCallStatus::Completed,
        "failed" => ToolCallStatus::Failed,
        _ => return None,
    };
    let id = item["id"].as_str()?.trim();
    if id.is_empty() || id.len() > 160 {
        return None;
    }
    let mut call = ToolCallRecord::new(
        source,
        session_id,
        id,
        "command_execution",
        ToolCallOrigin::Transcript,
    )?;
    call.provider_call_id = Some(id.to_owned());
    call.model = model.map(str::to_owned);
    call.subagent = subagent;
    call.started_at = payload["started_at_ms"].as_i64().filter(|&at| at > 0);
    call.ended_at = payload["completed_at_ms"].as_i64().filter(|&at| at > 0);
    let exit_code = item["exit_code"].as_i64();
    call.command_failed =
        Some(status == ToolCallStatus::Failed || exit_code.is_some_and(|code| code != 0));
    call.status = if call.command_failed == Some(true) {
        ToolCallStatus::Failed
    } else {
        status
    };
    if call.status == ToolCallStatus::Failed {
        call.error_summary = exit_code
            .filter(|&code| code != 0)
            .map(|code| format!("exit code {code}"))
            .or_else(|| Some("command failed".into()));
    }
    call.capture_command(&item["command"]);
    call.compute_duration();
    Some(call)
}

fn parse_codex_output_jsonl_line(
    text: &str,
    source: &str,
    session_id: &str,
) -> Option<ToolCallRecord> {
    if !text.contains("\"function_call_output\"") && !text.contains("\"custom_tool_call_output\"") {
        return None;
    }
    let val = serde_json::from_str::<Value>(text).ok()?;
    if val["type"].as_str() != Some("response_item") {
        return None;
    }
    let payload = &val["payload"];
    if !matches!(
        payload["type"].as_str(),
        Some("function_call_output" | "custom_tool_call_output")
    ) {
        return None;
    }
    let call_id = payload["call_id"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let mut rec = ToolCallRecord::new(
        source,
        session_id,
        call_id,
        "tool",
        ToolCallOrigin::Transcript,
    )?;
    rec.provider_call_id = Some(call_id.to_owned());
    rec.ended_at = parse_timestamp_ms(&val["timestamp"]);
    let (failed, err_summary, command_failed) = classify_codex_output(&payload["output"]);
    rec.command_failed = command_failed;
    rec.status = if failed {
        ToolCallStatus::Failed
    } else {
        ToolCallStatus::Completed
    };
    rec.error_summary = err_summary;
    Some(rec)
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
            rec.capture_value_input(&data["arguments"], project);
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
            let success = data["success"].as_bool();
            rec.command_failed = success.map(|ok| !ok);
            let ok = success.unwrap_or(true);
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
            rec.capture_value_input(args, project);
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
            rec.command_failed = msg["is_error"].as_bool();
            let is_err = rec.command_failed.unwrap_or(false);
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
        let mut status = state["status"]
            .as_str()
            .and_then(ToolCallStatus::parse)
            .unwrap_or(ToolCallStatus::Unknown);
        let exit_code = state["metadata"]["exit"]
            .as_i64()
            .or_else(|| state["metadata"]["exit_code"].as_i64());
        if rec.category == ToolCategory::Shell
            && status == ToolCallStatus::Completed
            && exit_code.is_some_and(|code| code != 0)
        {
            status = ToolCallStatus::Failed;
        }
        rec.status = status;
        rec.command_failed = match rec.status {
            ToolCallStatus::Failed => Some(true),
            ToolCallStatus::Completed => Some(false),
            _ => None,
        };
        let time = &state["time"];
        rec.started_at = parse_timestamp_ms(&time["start"]).or(created);
        rec.ended_at = parse_timestamp_ms(&time["end"]);
        rec.compute_duration();

        rec.capture_command_input(&state["input"]);
        rec.target_summary = state["title"]
            .as_str()
            .and_then(|t| redact_summary(t, tool_calls::MAX_TARGET_SUMMARY_CHARS))
            .or_else(|| {
                extract_target_summary(&rec.tool_name, rec.category, &state["input"], project)
            });
        if rec.status == ToolCallStatus::Failed {
            rec.error_summary = extract_error_from_value(&state["error"]).or_else(|| {
                exit_code
                    .filter(|&code| code != 0)
                    .map(|code| format!("exit code {code}"))
            });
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

#[allow(clippy::too_many_arguments)]
fn read_hermes_tool_calls_range(
    db_path: &Path,
    session_id: &str,
    after_id: i64,
    max_id: Option<i64>,
    limit: Option<usize>,
    project: Option<&str>,
    model: Option<&str>,
    subagent: bool,
) -> Result<(Vec<ToolCallRecord>, i64, bool)> {
    let db = read_db(db_path)?;
    read_hermes_tool_calls_conn_range(
        &db, session_id, after_id, max_id, limit, project, model, subagent,
    )
}

pub fn read_hermes_tool_calls_conn(
    db: &Connection,
    session_id: &str,
    watermark: i64,
    project: Option<&str>,
    model: Option<&str>,
    subagent: bool,
) -> Result<(Vec<ToolCallRecord>, i64)> {
    let (records, next_wm, _) = read_hermes_tool_calls_conn_range(
        db, session_id, watermark, None, None, project, model, subagent,
    )?;
    Ok((records, next_wm))
}

#[allow(clippy::too_many_arguments)]
fn read_hermes_tool_calls_conn_range(
    db: &Connection,
    session_id: &str,
    watermark: i64,
    upper_id: Option<i64>,
    limit: Option<usize>,
    project: Option<&str>,
    model: Option<&str>,
    subagent: bool,
) -> Result<(Vec<ToolCallRecord>, i64, bool)> {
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
        return Ok((Vec::new(), watermark, true));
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
    let upper_clause = if upper_id.is_some() {
        " AND id <= ?3"
    } else {
        ""
    };
    let limit_clause = match limit {
        Some(n) => format!(" LIMIT {n}"),
        None => String::new(),
    };
    let sql = format!(
        "SELECT id, role, {tool_calls_expr}, {tool_call_id_expr}, {tool_name_expr}, content, {ts_expr}
         FROM messages
         WHERE session_id = ?1 AND id > ?2{upper_clause}
         ORDER BY id ASC{limit_clause}"
    );
    let mut stmt = db.prepare(&sql)?;
    let mut rows = if let Some(max_allowed) = upper_id {
        stmt.query(rusqlite::params![session_id, watermark, max_allowed])?
    } else {
        stmt.query(rusqlite::params![session_id, watermark])?
    };
    let mut out = Vec::new();
    let mut max_id = watermark;
    let mut row_count = 0usize;

    while let Some(r) = rows.next()? {
        row_count += 1;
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
                rec.capture_value_input(args, project);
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
                rec.model = model.map(str::to_owned);
                rec.subagent = subagent;
                let (status, err, command_failed) = classify_hermes_tool_result(content.as_deref());
                if status.is_terminal() {
                    rec.ended_at = ts_ms;
                }
                rec.command_failed = command_failed;
                rec.status = status;
                rec.error_summary = err;
                out.push(rec);
            }
        }
    }
    let reached_end = limit.is_none_or(|n| row_count < n);
    Ok((out, max_id, reached_end))
}

fn classify_hermes_tool_result(
    content: Option<&str>,
) -> (ToolCallStatus, Option<String>, Option<bool>) {
    let Some(raw) = content.map(str::trim).filter(|s| s.starts_with('{')) else {
        return (ToolCallStatus::Completed, None, None);
    };
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return (ToolCallStatus::Completed, None, None);
    };
    let error = val["error"].as_str().filter(|s| !s.trim().is_empty());
    let success = val["success"].as_bool();
    let ok = val["ok"].as_bool();
    let exit_code = val["exit_code"].as_i64();
    let status = val["status"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let approval_pending = val["approval_pending"].as_bool() == Some(true)
        || matches!(
            status.as_deref(),
            Some("pending_approval" | "waiting_approval")
        );

    if approval_pending && error.is_none() && success != Some(false) && ok != Some(false) {
        return (ToolCallStatus::WaitingApproval, None, None);
    }

    if matches!(
        status.as_deref(),
        Some("interrupted" | "cancelled" | "canceled" | "aborted")
    ) {
        return (ToolCallStatus::Interrupted, None, None);
    }

    let failed_status = matches!(
        status.as_deref(),
        Some("error" | "failed" | "blocked" | "timeout" | "timed_out")
    );
    if error.is_some() || success == Some(false) || ok == Some(false) || failed_status {
        let summary = error
            .and_then(redact_error_summary)
            .or_else(|| {
                exit_code
                    .filter(|&code| code != 0)
                    .map(|code| format!("exit code {code}"))
            })
            .or_else(|| {
                matches!(status.as_deref(), Some("timeout" | "timed_out"))
                    .then(|| "timeout".to_owned())
            })
            .or_else(|| Some("tool error".into()));
        return (ToolCallStatus::Failed, summary, Some(true));
    }

    if let Some(code) = exit_code
        && code != 0
    {
        return (
            ToolCallStatus::Failed,
            Some(format!("exit code {code}")),
            Some(true),
        );
    }

    let command_failed = exit_code
        .map(|code| code != 0)
        .or_else(|| success.or(ok).map(|v| !v));
    (ToolCallStatus::Completed, None, command_failed)
}

const MAX_AGY_STEP_BYTES: usize = 32 * 1024 * 1024;

#[derive(Message)]
struct AgyPbTimestamp {
    #[prost(int64, optional, tag = "1")]
    seconds: Option<i64>,
    #[prost(int32, optional, tag = "2")]
    nanos: Option<i32>,
}

impl AgyPbTimestamp {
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
struct AgyToolStep {
    #[prost(int32, optional, tag = "4")]
    status: Option<i32>,
    #[prost(message, optional, tag = "5")]
    metadata: Option<AgyStepMetadata>,
    #[prost(message, optional, tag = "31")]
    error: Option<AgyStepError>,
    #[prost(message, optional, tag = "140")]
    generic: Option<AgyGenericStep>,
}

#[derive(Message)]
struct AgyStepMetadata {
    #[prost(message, optional, tag = "1")]
    created_at: Option<AgyPbTimestamp>,
    #[prost(message, optional, tag = "4")]
    tool_call: Option<AgyToolCall>,
    #[prost(message, optional, tag = "6")]
    viewable_at: Option<AgyPbTimestamp>,
    #[prost(message, optional, tag = "7")]
    queued_at: Option<AgyPbTimestamp>,
    #[prost(message, optional, tag = "8")]
    completed_at: Option<AgyPbTimestamp>,
    #[prost(message, optional, tag = "32")]
    execution_started_at: Option<AgyPbTimestamp>,
}

#[derive(Message)]
struct AgyToolCall {
    #[prost(string, optional, tag = "1")]
    id: Option<String>,
    #[prost(string, optional, tag = "2")]
    name: Option<String>,
    #[prost(string, optional, tag = "3")]
    arguments_json: Option<String>,
}

#[derive(Message)]
struct AgyStepError {
    #[prost(string, optional, tag = "2")]
    short_error: Option<String>,
    #[prost(string, optional, tag = "3")]
    full_error: Option<String>,
}

#[derive(Message)]
struct AgyGenericStep {
    #[prost(message, optional, tag = "2")]
    output: Option<AgyGenericOutput>,
}

#[derive(Message)]
struct AgyGenericOutput {
    #[prost(string, optional, tag = "1")]
    text: Option<String>,
}

fn antigravity_shell_exit_error(text: &str) -> Option<String> {
    for line in text.trim_start().lines().take(4) {
        let l = line.trim();
        for prefix in [
            "Command exited with code ",
            "Process exited with code ",
            "Exit code: ",
            "exit code: ",
        ] {
            if let Some(rest) = l.strip_prefix(prefix)
                && let Some(code_str) = rest.split_whitespace().next()
                && let Ok(code) = code_str.trim_end_matches(['.', ',', ';']).parse::<i64>()
            {
                return (code != 0).then(|| format!("exit code {code}"));
            }
        }
    }
    None
}

fn decode_antigravity_pb_step(
    bytes: &[u8],
    idx: i64,
    source: &str,
    session_id: &str,
    project: Option<&str>,
    model: Option<&str>,
    subagent: bool,
) -> Option<ToolCallRecord> {
    let step = AgyToolStep::decode(bytes).ok()?;
    let meta = step.metadata?;
    let tc = meta.tool_call?;
    let raw_name = tc.name.as_deref()?.trim();
    if raw_name.is_empty() {
        return None;
    }
    let call_id = tc.id.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let uid = call_id
        .map(str::to_owned)
        .unwrap_or_else(|| format!("agy-step:{idx}"));
    let mut rec = ToolCallRecord::new(source, session_id, uid, raw_name, ToolCallOrigin::Sqlite)?;
    rec.provider_call_id = call_id.map(str::to_owned);
    rec.seq = idx;
    rec.model = model.map(str::to_owned);
    rec.subagent = subagent;
    rec.started_at = meta
        .execution_started_at
        .as_ref()
        .and_then(AgyPbTimestamp::as_millis)
        .or_else(|| meta.queued_at.as_ref().and_then(AgyPbTimestamp::as_millis))
        .or_else(|| {
            meta.viewable_at
                .as_ref()
                .and_then(AgyPbTimestamp::as_millis)
        })
        .or_else(|| meta.created_at.as_ref().and_then(AgyPbTimestamp::as_millis));
    rec.ended_at = meta
        .completed_at
        .as_ref()
        .and_then(AgyPbTimestamp::as_millis);
    rec.compute_duration();

    let step_error = step.error.as_ref().and_then(|err| {
        err.short_error
            .as_deref()
            .and_then(redact_error_summary)
            .or_else(|| err.full_error.as_deref().and_then(redact_error_summary))
    });
    let shell_exit_err = if rec.category == ToolCategory::Shell {
        step.generic
            .as_ref()
            .and_then(|g| g.output.as_ref())
            .and_then(|o| o.text.as_deref())
            .and_then(antigravity_shell_exit_error)
    } else {
        None
    };

    rec.status = match step.status {
        Some(1 | 2) => ToolCallStatus::Running,
        Some(3) => {
            if step_error.is_some() || shell_exit_err.is_some() {
                ToolCallStatus::Failed
            } else {
                ToolCallStatus::Completed
            }
        }
        Some(4 | 7) => ToolCallStatus::Failed,
        Some(5) => {
            if step_error.is_some() || shell_exit_err.is_some() {
                ToolCallStatus::Failed
            } else {
                ToolCallStatus::Completed
            }
        }
        Some(6) => ToolCallStatus::Interrupted,
        Some(8) => ToolCallStatus::WaitingApproval,
        _ => {
            if step_error.is_some() || shell_exit_err.is_some() {
                ToolCallStatus::Failed
            } else if rec.ended_at.is_some() {
                ToolCallStatus::Completed
            } else {
                ToolCallStatus::Unknown
            }
        }
    };
    rec.command_failed = match (step.status, rec.status) {
        (Some(3 | 5), ToolCallStatus::Completed) => Some(false),
        (_, ToolCallStatus::Failed) => Some(true),
        _ => None,
    };
    if rec.status == ToolCallStatus::Failed {
        rec.error_summary = step_error
            .or(shell_exit_err)
            .or_else(|| Some("tool error".into()));
    }
    if let Some(args) = tc.arguments_json.as_deref() {
        rec.capture_json_input(args, project);
    }
    Some(rec)
}

fn decode_antigravity_json_step(
    bytes: &[u8],
    idx: i64,
    source: &str,
    session_id: &str,
    project: Option<&str>,
    model: Option<&str>,
    subagent: bool,
) -> Option<ToolCallRecord> {
    if bytes.len() > MAX_TOOL_LINE_BYTES {
        return None;
    }
    let val = serde_json::from_slice::<Value>(bytes).ok()?;
    let raw_name = val["tool_name"]
        .as_str()
        .or_else(|| val["toolCall"]["name"].as_str())?;
    let call_id = val["call_id"]
        .as_str()
        .or_else(|| val["toolCall"]["id"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let uid = call_id
        .map(str::to_owned)
        .unwrap_or_else(|| format!("agy-step:{idx}"));
    let mut rec = ToolCallRecord::new(source, session_id, uid, raw_name, ToolCallOrigin::Sqlite)?;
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
    if rec.status == ToolCallStatus::Failed {
        rec.error_summary = val["error"]
            .as_str()
            .and_then(redact_error_summary)
            .or_else(|| Some("tool error".into()));
    }
    rec.command_failed = match rec.status {
        ToolCallStatus::Completed => Some(false),
        ToolCallStatus::Failed => Some(true),
        _ => None,
    };
    let input = if !val["input"].is_null() {
        &val["input"]
    } else {
        &val["toolCall"]["arguments"]
    };
    rec.capture_value_input(input, project);
    let (_, cat) = classify(&rec.tool_name);
    rec.category = cat;
    Some(rec)
}

#[allow(clippy::too_many_arguments)]
fn parse_antigravity_transcript_line(
    text: &str,
    source: &str,
    session_id: &str,
    project: Option<&str>,
    active_model: &mut Option<String>,
    subagent: bool,
    seq: &mut i64,
    out: &mut Vec<ToolCallRecord>,
) {
    if !text.contains("\"tool_calls\"") && !text.contains("\"model\"") {
        return;
    }
    let Ok(val) = serde_json::from_str::<Value>(text) else {
        return;
    };
    if let Some(m) = val["model"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        *active_model = Some(m.to_owned());
    }
    let Some(calls) = val["tool_calls"].as_array() else {
        return;
    };
    let step_idx = val["step_index"].as_i64().unwrap_or(*seq);
    let ts = parse_timestamp_ms(&val["created_at"]);
    let status = val["status"]
        .as_str()
        .and_then(ToolCallStatus::parse)
        .unwrap_or(ToolCallStatus::Unknown);
    let err_summary = if status == ToolCallStatus::Failed {
        val["error"].as_str().and_then(redact_error_summary)
    } else {
        None
    };
    for (pos, call) in calls.iter().enumerate() {
        let Some(raw_name) = call["name"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let call_id = call["id"].as_str().map(str::trim).filter(|s| !s.is_empty());
        let uid = call_id
            .map(str::to_owned)
            .unwrap_or_else(|| format!("agy-tr:{step_idx}:{pos}"));
        let Some(mut rec) = ToolCallRecord::new(
            source,
            session_id,
            uid,
            raw_name,
            ToolCallOrigin::Transcript,
        ) else {
            continue;
        };
        *seq += 1;
        rec.provider_call_id = call_id.map(str::to_owned);
        rec.seq = step_idx.saturating_mul(100).saturating_add(pos as i64);
        rec.model = active_model.clone();
        rec.subagent = subagent;
        rec.started_at = ts;
        rec.status = status;
        rec.error_summary = err_summary.clone();
        let args = &call["args"];
        rec.capture_value_input(args, project);
        out.push(rec);
    }
}

/// Antigravity `steps` extractor supporting both native binary protobuf steps
/// (`step_format = 0`, carrying `metadata.tool_call`) and JSON step payloads (`step_format = 1`).
/// Holds the watermark back before the earliest in-flight (non-terminal) step so live
/// tool calls update cleanly once completed or failed.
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
    let fallback_model = if model.is_none() {
        telemetry::antigravity_latest_model(&db)
    } else {
        None
    };
    let resolved_model = model.or(fallback_model.as_deref());
    let Ok(mut stmt) = db.prepare(
        "SELECT idx, step_type, step_format, step_payload FROM steps WHERE idx > ?1 AND step_type != 14 ORDER BY idx ASC",
    ) else {
        return Ok((Vec::new(), watermark));
    };
    let mut rows = stmt.query([watermark])?;
    let mut out = Vec::new();
    let mut max_idx = watermark;
    let mut first_open_idx: Option<i64> = None;
    while let Some(r) = rows.next()? {
        let idx: i64 = r.get(0)?;
        max_idx = max_idx.max(idx);
        let step_type: i64 = r.get(1).unwrap_or(0);
        let fmt: i64 = r.get(2).unwrap_or(0);
        // PLANNER_RESPONSE (step_type = 15) in protobuf format declares calls that execute
        // in their own tool steps (step_type = 132) with authoritative timing and status.
        if fmt == 0 && step_type == 15 {
            continue;
        }
        let Ok(raw_ref) = r.get_ref(3) else {
            continue;
        };
        let bytes = match raw_ref {
            rusqlite::types::ValueRef::Text(b) | rusqlite::types::ValueRef::Blob(b)
                if b.len() <= MAX_AGY_STEP_BYTES =>
            {
                b
            }
            _ => continue,
        };
        let rec = match fmt {
            0 => decode_antigravity_pb_step(
                bytes,
                idx,
                source,
                session_id,
                project,
                resolved_model,
                subagent,
            ),
            1 => decode_antigravity_json_step(
                bytes,
                idx,
                source,
                session_id,
                project,
                resolved_model,
                subagent,
            ),
            _ => None,
        };
        if let Some(rec) = rec {
            if !rec.status.is_terminal() && first_open_idx.is_none() {
                first_open_idx = Some(idx);
            }
            out.push(rec);
        }
    }
    let next_wm = first_open_idx
        .map(|open| open.saturating_sub(1).max(watermark))
        .unwrap_or(max_idx);
    Ok((out, next_wm))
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
    fn codex_structured_history_backfills_without_rewriting_existing_index() {
        use crate::tool_calls::{StatsQuery, TimeWindow};
        use serde_json::json;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rollout.jsonl");
        let artifact = path.to_string_lossy();
        let db = Mutex::new(Store::open(Path::new(":memory:")).unwrap());
        let now = 1_750_000_000_000i64;
        let make_event = |id: &str, source: &str, status: &str, argv: Value, code: i64| {
            json!({
                "type": "event_msg", "payload": {
                    "type": "item_completed", "started_at_ms": now - 500, "completed_at_ms": now - 100,
                    "item": {
                        "type": "CommandExecution", "id": id, "source": source, "status": status,
                        "command": argv, "exit_code": code,
                        "aggregated_output": "PRIVATE_OUTPUT", "cwd": "/fixture/private",
                    }
                }
            })
        };
        let status = make_event(
            "status",
            "unified_exec_startup",
            "completed",
            json!(["/bin/zsh", "-lc", "git status --short"]),
            0,
        );
        let diff = make_event(
            "diff",
            "agent",
            "failed",
            json!(["git", "diff", "/fixture/private"]),
            3,
        );
        let user = make_event(
            "user",
            "user_shell",
            "completed",
            json!(["git", "status"]),
            0,
        );
        let poll = make_event(
            "poll",
            "unified_exec_interaction",
            "completed",
            json!(["git", "status"]),
            0,
        );
        let decline = make_event(
            "decline",
            "unified_exec_startup",
            "declined",
            json!(["git", "status"]),
            0,
        );
        let wrapper = json!({"type":"response_item", "payload":{
            "type":"custom_tool_call", "name":"exec","call_id":"wrapper",
            "input":"const private = await tools.exec_command({cmd:'git status'})"
        }});
        let content = [wrapper.clone(), status.clone(), diff, user, poll, decline]
            .iter()
            .map(|v| format!("{v}\n"))
            .collect::<String>();
        std::fs::write(&path, &content).unwrap();

        let baseline =
            ToolCallRecord::new("Codex", "s", "wrapper", "exec", ToolCallOrigin::Transcript)
                .unwrap();
        let (inode, len, mtime) = file_meta_stamp(&path).unwrap();
        let legacy_cursor = IndexState {
            source: "Codex".into(),
            session_id: "s".into(),
            artifact_path: artifact.to_string(),
            inode,
            byte_offset: len,
            file_len: len,
            mtime_ns: mtime,
            watermark_int: 1,
        };
        {
            let mut store = db.lock().unwrap();
            store.upsert_tool_calls(&[baseline]).unwrap();
            store.set_tool_call_index_state(&legacy_cursor).unwrap();
        }
        let mut indexer = ToolIndexer::default();
        assert!(indexer.index_codex_command_history(&db, "s", &path, None, false) > 0);
        assert_eq!(
            indexer.index_codex_command_history(&db, "s", &path, None, false),
            0
        );
        {
            let store = db.lock().unwrap();
            assert_eq!(
                store
                    .get_tool_call_index_state("Codex", "s", &artifact)
                    .unwrap(),
                Some(legacy_cursor)
            );
            let stats = store
                .tool_call_stats(
                    &StatsQuery {
                        include_commands: true,
                        window: TimeWindow::All,
                        ..Default::default()
                    },
                    now,
                )
                .unwrap();
            assert_eq!(stats.summary.total_calls, 3);
            let commands = stats.commands.unwrap();
            assert_eq!(commands.current.shell_calls, 2);
            assert_eq!(commands.current.identified_calls, 2);
            assert_eq!(commands.rows[0].name, "git diff");
            assert_eq!(commands.rows[0].current.failed, 1);
            assert_eq!(commands.rows[0].current.total_elapsed_ms, Some(400));
            assert_eq!(commands.rows[1].name, "git status");
            assert_eq!(commands.rows[1].current.known_outcomes, 1);
            assert_eq!(commands.rows[1].current.calls, 1);
        }

        use std::io::Write;
        // Replay the same terminal record and add a distinct live item with the normal scanner.
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        writeln!(f, "{status}").unwrap();
        writeln!(
            f,
            "{}",
            make_event(
                "live",
                "unified_exec_startup",
                "completed",
                json!(["git", "diff"]),
                0
            )
        )
        .unwrap();
        assert!(
            indexer.index_jsonl_session(
                &db,
                "Codex",
                "s",
                &path,
                None,
                None,
                false,
                JsonlFormat::Codex,
                false
            ) > 0
        );
        assert_eq!(
            indexer.index_codex_command_history(&db, "s", &path, None, false),
            0
        );
        let store = db.lock().unwrap();
        let report = store
            .tool_call_stats(
                &StatsQuery {
                    include_commands: true,
                    ..Default::default()
                },
                now,
            )
            .unwrap();
        assert_eq!(report.summary.total_calls, 4);
        let serialized = serde_json::to_string(&report).unwrap();
        for private_text in [
            "PRIVATE_OUTPUT",
            "/fixture/private",
            "--short",
            "const private",
        ] {
            assert!(!serialized.contains(private_text));
        }
    }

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

    #[test]
    fn antigravity_protobuf_steps_extract_tool_calls_timings_errors_and_live_watermark() {
        let dir = std::env::temp_dir().join(format!("aitm-agy-tools-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("conv-agy.db");
        let db = Connection::open(&db_path).unwrap();
        db.execute_batch(
            "CREATE TABLE gen_metadata(idx INTEGER, data BLOB);
             CREATE TABLE steps(idx INTEGER PRIMARY KEY, step_type INTEGER, step_format INTEGER, step_payload BLOB);",
        )
        .unwrap();

        let fake_tok = format!("{}{}", "sk-", "antigravitytest9876543210");
        let ts = |s: i64, ns: i32| AgyPbTimestamp {
            seconds: Some(s),
            nanos: Some(ns),
        };

        // Step 0: USER_INPUT (step_type = 14) -> ignored
        db.execute("INSERT INTO steps VALUES(0, 14, 0, X'080e')", [])
            .unwrap();
        // Step 1: PLANNER_RESPONSE (step_type = 15) -> ignored in protobuf mode
        db.execute("INSERT INTO steps VALUES(1, 15, 0, X'080f')", [])
            .unwrap();
        // Step 2: Completed run_command with secret token in CommandLine + distinct queued vs execution start
        let step2 = AgyToolStep {
            status: Some(3),
            metadata: Some(AgyStepMetadata {
                created_at: Some(ts(1_796_787_310, 0)),
                tool_call: Some(AgyToolCall {
                    id: Some("call_run_ok".into()),
                    name: Some("run_command".into()),
                    arguments_json: Some(
                        serde_json::json!({"CommandLine": format!("API_KEY={fake_tok} cargo test")})
                            .to_string(),
                    ),
                }),
                viewable_at: Some(ts(1_796_787_311, 0)),
                queued_at: Some(ts(1_796_787_311, 0)),
                execution_started_at: Some(ts(1_796_787_312, 100_000_000)),
                completed_at: Some(ts(1_796_787_313, 350_000_000)),
            }),
            error: None,
            generic: Some(AgyGenericStep {
                output: Some(AgyGenericOutput {
                    text: Some("Command exited with code 0.\nok".into()),
                }),
            }),
        }
        .encode_to_vec();
        // Step 3: Shell command with pb_status=3 but non-zero exit code in output header -> Failed
        let step3 = AgyToolStep {
            status: Some(3),
            metadata: Some(AgyStepMetadata {
                created_at: Some(ts(1_796_787_314, 0)),
                tool_call: Some(AgyToolCall {
                    id: Some("call_run_fail".into()),
                    name: Some("run_command".into()),
                    arguments_json: Some(r#"{"CommandLine":"false"}"#.into()),
                }),
                viewable_at: None,
                queued_at: None,
                execution_started_at: Some(ts(1_796_787_314, 0)),
                completed_at: Some(ts(1_796_787_314, 200_000_000)),
            }),
            error: None,
            generic: Some(AgyGenericStep {
                output: Some(AgyGenericOutput {
                    text: Some("Command exited with code 2.\nfailure".into()),
                }),
            }),
        }
        .encode_to_vec();
        // Step 4: Explicit ERROR step (status = 7) with error message
        let step4 = AgyToolStep {
            status: Some(7),
            metadata: Some(AgyStepMetadata {
                created_at: Some(ts(1_796_787_315, 0)),
                tool_call: Some(AgyToolCall {
                    id: Some("call_read_err".into()),
                    name: Some("read_file".into()),
                    arguments_json: Some(r#"{"Path":"/repo/src/missing.rs"}"#.into()),
                }),
                viewable_at: None,
                queued_at: None,
                execution_started_at: Some(ts(1_796_787_315, 0)),
                completed_at: Some(ts(1_796_787_315, 50_000_000)),
            }),
            error: Some(AgyStepError {
                short_error: Some("file does not exist".into()),
                full_error: None,
            }),
            generic: None,
        }
        .encode_to_vec();
        // Step 5: Interrupted/cancelled step (status = 6)
        let step5 = AgyToolStep {
            status: Some(6),
            metadata: Some(AgyStepMetadata {
                created_at: Some(ts(1_796_787_316, 0)),
                tool_call: Some(AgyToolCall {
                    id: Some("call_cancel".into()),
                    name: Some("run_command".into()),
                    arguments_json: Some(r#"{"CommandLine":"sleep 60"}"#.into()),
                }),
                viewable_at: None,
                queued_at: None,
                execution_started_at: Some(ts(1_796_787_316, 0)),
                completed_at: Some(ts(1_796_787_317, 0)),
            }),
            error: None,
            generic: None,
        }
        .encode_to_vec();
        // Step 6: Corrupt protobuf bytes -> gracefully skipped
        // Step 7: In-flight Running edit_file (status = 2, no completed_at yet)
        let step7_running = AgyToolStep {
            status: Some(2),
            metadata: Some(AgyStepMetadata {
                created_at: Some(ts(1_796_787_318, 0)),
                tool_call: Some(AgyToolCall {
                    id: Some("call_edit_live".into()),
                    name: Some("edit_file".into()),
                    arguments_json: Some(r#"{"Path":"/repo/src/lib.rs"}"#.into()),
                }),
                viewable_at: None,
                queued_at: None,
                execution_started_at: Some(ts(1_796_787_318, 0)),
                completed_at: None,
            }),
            error: None,
            generic: None,
        }
        .encode_to_vec();
        // Step 8: Parallel search_web that finished before step 7
        let step8 = AgyToolStep {
            status: Some(3),
            metadata: Some(AgyStepMetadata {
                created_at: Some(ts(1_796_787_318, 0)),
                tool_call: Some(AgyToolCall {
                    id: Some("call_web_done".into()),
                    name: Some("search_web".into()),
                    arguments_json: Some(r#"{"query":"rust prost decode"}"#.into()),
                }),
                viewable_at: None,
                queued_at: None,
                execution_started_at: Some(ts(1_796_787_318, 100_000_000)),
                completed_at: Some(ts(1_796_787_318, 600_000_000)),
            }),
            error: None,
            generic: None,
        }
        .encode_to_vec();

        for (idx, blob) in [
            (2i64, step2.as_slice()),
            (3, step3.as_slice()),
            (4, step4.as_slice()),
            (5, step5.as_slice()),
            (6, &[0xff, 0xff, 0xff][..]),
            (7, step7_running.as_slice()),
            (8, step8.as_slice()),
        ] {
            db.execute(
                "INSERT INTO steps VALUES(?1, 132, 0, ?2)",
                rusqlite::params![idx, blob],
            )
            .unwrap();
        }

        // Pass 1: extracts all 6 valid tool calls, holds watermark at 6 (before in-flight step 7).
        let (recs1, wm1) = read_antigravity_tool_calls(
            &db_path,
            "Antigravity",
            "agy-s1",
            -1,
            Some("/repo"),
            Some("gemini-4-neon"),
            false,
        )
        .unwrap();
        assert_eq!(recs1.len(), 6);
        assert_eq!(wm1, 6);

        let mut store = Store::open(Path::new(":memory:")).unwrap();
        store.upsert_tool_calls(&recs1).unwrap();

        let ok_rec = recs1.iter().find(|r| r.call_uid == "call_run_ok").unwrap();
        assert_eq!(ok_rec.status, ToolCallStatus::Completed);
        assert_eq!(ok_rec.duration_ms, Some(1250));
        assert_eq!(ok_rec.category, ToolCategory::Shell);
        assert_eq!(ok_rec.command_label.as_deref(), Some("cargo test"));
        assert_eq!(ok_rec.command_failed, Some(false));
        assert!(
            ok_rec
                .target_summary
                .as_deref()
                .unwrap()
                .contains("[REDACTED]")
        );
        assert!(
            !ok_rec
                .target_summary
                .as_deref()
                .unwrap()
                .contains(&fake_tok)
        );

        let fail_shell = recs1
            .iter()
            .find(|r| r.call_uid == "call_run_fail")
            .unwrap();
        assert_eq!(fail_shell.status, ToolCallStatus::Failed);
        assert_eq!(fail_shell.command_failed, Some(true));
        assert_eq!(fail_shell.error_summary.as_deref(), Some("exit code 2"));

        let err_read = recs1
            .iter()
            .find(|r| r.call_uid == "call_read_err")
            .unwrap();
        assert_eq!(err_read.status, ToolCallStatus::Failed);
        assert_eq!(
            err_read.error_summary.as_deref(),
            Some("file does not exist")
        );
        assert_eq!(err_read.target_summary.as_deref(), Some("src/missing.rs"));

        let cancelled = recs1.iter().find(|r| r.call_uid == "call_cancel").unwrap();
        assert_eq!(cancelled.status, ToolCallStatus::Interrupted);

        let live_edit = recs1
            .iter()
            .find(|r| r.call_uid == "call_edit_live")
            .unwrap();
        assert_eq!(live_edit.status, ToolCallStatus::Running);
        assert_eq!(live_edit.duration_ms, None);

        // Step 7 completes in place -> rescan from held watermark updates step 7 without duplicates.
        let step7_done = AgyToolStep {
            status: Some(3),
            metadata: Some(AgyStepMetadata {
                created_at: Some(ts(1_796_787_318, 0)),
                tool_call: Some(AgyToolCall {
                    id: Some("call_edit_live".into()),
                    name: Some("edit_file".into()),
                    arguments_json: Some(r#"{"Path":"/repo/src/lib.rs"}"#.into()),
                }),
                viewable_at: None,
                queued_at: None,
                execution_started_at: Some(ts(1_796_787_318, 0)),
                completed_at: Some(ts(1_796_787_318, 900_000_000)),
            }),
            error: None,
            generic: None,
        }
        .encode_to_vec();
        db.execute(
            "UPDATE steps SET step_payload = ?1 WHERE idx = 7",
            rusqlite::params![&step7_done],
        )
        .unwrap();

        let (recs2, wm2) = read_antigravity_tool_calls(
            &db_path,
            "Antigravity",
            "agy-s1",
            wm1,
            Some("/repo"),
            Some("gemini-4-neon"),
            false,
        )
        .unwrap();
        assert_eq!(wm2, 8);
        store.upsert_tool_calls(&recs2).unwrap();

        let page = store
            .list_tool_calls(
                &tool_calls::ListQuery {
                    source: Some("Antigravity".into()),
                    session_id: Some("agy-s1".into()),
                    ..Default::default()
                },
                0,
            )
            .unwrap();
        assert_eq!(page.total, 6);
        let updated_edit = page
            .items
            .iter()
            .find(|r| r.call_uid == "call_edit_live")
            .unwrap();
        assert_eq!(updated_edit.status, ToolCallStatus::Completed);
        assert_eq!(updated_edit.duration_ms, Some(900));
        assert_eq!(updated_edit.target_summary.as_deref(), Some("src/lib.rs"));

        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn antigravity_indexer_falls_back_from_stale_home_and_reads_transcript_jsonl() {
        let dir = std::env::temp_dir().join(format!("aitm-agy-fallback-{}", uuid::Uuid::new_v4()));
        let stale_home = dir.join("stale-cli-home");
        let orca_home = dir.join("orca-session-home");
        let tr_home = dir.join("transcript-only-home");
        std::fs::create_dir_all(stale_home.join("conversations")).unwrap();
        std::fs::create_dir_all(orca_home.join("conversations")).unwrap();
        let sid_db = uuid::Uuid::new_v4().to_string();
        let sid_tr = uuid::Uuid::new_v4().to_string();

        // DB lives in orca_home even though session.local.antigravity_home points to stale_home.
        let db_path = orca_home.join("conversations").join(format!("{sid_db}.db"));
        let conv = Connection::open(&db_path).unwrap();
        conv.execute_batch(
            "CREATE TABLE steps(idx INTEGER PRIMARY KEY, step_type INTEGER, step_format INTEGER, step_payload BLOB);",
        )
        .unwrap();
        let step = AgyToolStep {
            status: Some(3),
            metadata: Some(AgyStepMetadata {
                created_at: None,
                tool_call: Some(AgyToolCall {
                    id: Some("call_orca_1".into()),
                    name: Some("read_file".into()),
                    arguments_json: Some(r#"{"Path":"/proj/Cargo.toml"}"#.into()),
                }),
                viewable_at: None,
                queued_at: None,
                execution_started_at: Some(AgyPbTimestamp {
                    seconds: Some(1_796_787_400),
                    nanos: Some(0),
                }),
                completed_at: Some(AgyPbTimestamp {
                    seconds: Some(1_796_787_400),
                    nanos: Some(120_000_000),
                }),
            }),
            error: None,
            generic: None,
        }
        .encode_to_vec();
        conv.execute(
            "INSERT INTO steps VALUES(2, 132, 0, ?1)",
            rusqlite::params![&step],
        )
        .unwrap();
        drop(conv);

        // Transcript-only session with no SQLite DB.
        let tr_path = tr_home
            .join("brain")
            .join(&sid_tr)
            .join(".system_generated")
            .join("logs")
            .join("transcript.jsonl");
        std::fs::create_dir_all(tr_path.parent().unwrap()).unwrap();
        std::fs::write(
            &tr_path,
            concat!(
                r#"{"step_index":1,"type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-09T03:35:01Z","model":"gemini-4-neon-high","tool_calls":[{"name":"run_command","args":{"CommandLine":"git status"}}]}"#,
                "\n"
            ),
        )
        .unwrap();

        let store = Mutex::new(Store::open(Path::new(":memory:")).unwrap());
        {
            let mut s = store.lock().unwrap();
            let now = chrono::Utc::now();
            s.inventory(&crate::inventory::Inventory {
                source: "Antigravity".into(),
                observer: "local-discovery".into(),
                service: "Antigravity".into(),
                evidence: "test".into(),
                epoch: now.timestamp_millis(),
                complete: true,
                rows: Some(vec![
                    crate::inventory::InventoryRow {
                        id: sid_db.clone(),
                        orca_id: None,
                        state: Some(crate::AgentState::Done),
                        active_runs: None,
                        label: Some("orca-session".into()),
                        details: Some(telemetry::LocalDetails {
                            antigravity_home: Some(stale_home.clone()),
                            project: Some("/proj".into()),
                            model: Some("gemini-4-neon".into()),
                            ..Default::default()
                        }),
                    },
                    crate::inventory::InventoryRow {
                        id: sid_tr.clone(),
                        orca_id: None,
                        state: Some(crate::AgentState::Done),
                        active_runs: None,
                        label: Some("tr-session".into()),
                        details: Some(telemetry::LocalDetails {
                            antigravity_home: Some(tr_home.clone()),
                            ..Default::default()
                        }),
                    },
                ]),
            })
            .unwrap();
        }

        let mut indexer = ToolIndexer::default();
        let mut cache = Cache::default();
        indexer.index_sessions(&store, &mut cache, &[], &[orca_home, tr_home], true);

        let guard = store.lock().unwrap();
        let db_page = guard
            .list_tool_calls(
                &tool_calls::ListQuery {
                    source: Some("Antigravity".into()),
                    session_id: Some(sid_db),
                    ..Default::default()
                },
                0,
            )
            .unwrap();
        assert_eq!(db_page.total, 1);
        assert_eq!(db_page.items[0].tool_name, "read_file");
        assert_eq!(db_page.items[0].duration_ms, Some(120));
        assert_eq!(
            db_page.items[0].target_summary.as_deref(),
            Some("Cargo.toml")
        );

        let tr_page = guard
            .list_tool_calls(
                &tool_calls::ListQuery {
                    source: Some("Antigravity".into()),
                    session_id: Some(sid_tr),
                    ..Default::default()
                },
                0,
            )
            .unwrap();
        assert_eq!(tr_page.total, 1);
        assert_eq!(tr_page.items[0].tool_name, "run_command");
        assert_eq!(
            tr_page.items[0].model.as_deref(),
            Some("gemini-4-neon-high")
        );
        assert_eq!(
            tr_page.items[0].target_summary.as_deref(),
            Some("git status")
        );

        drop(guard);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn oversized_jsonl_lines_advance_cleanly_across_normal_and_forced_ticks() {
        let dir = std::env::temp_dir().join(format!("aitm-oversized-idx-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        let call_before = concat!(
            r#"{"timestamp":"2026-12-09T10:00:00Z","type":"response_item","payload":{"type":"function_call","call_id":"call-before","name":"read_file","arguments":"{\"path\":\"/repo/a.rs\"}"}}"#,
            "\n"
        );
        let call_between = concat!(
            r#"{"timestamp":"2026-12-09T10:00:05Z","type":"response_item","payload":{"type":"function_call","call_id":"call-between","name":"edit_file","arguments":"{\"path\":\"/repo/b.rs\"}"}}"#,
            "\n"
        );
        let call_after = concat!(
            r#"{"timestamp":"2026-12-09T10:00:10Z","type":"response_item","payload":{"type":"function_call","call_id":"call-after","name":"exec_command","arguments":"{\"cmd\":\"cargo check\"}"}}"#,
            "\n"
        );

        let huge_6m_output = format!(
            "{{\"timestamp\":\"2026-12-09T10:00:01Z\",\"type\":\"response_item\",\"payload\":{{\"type\":\"function_call_output\",\"call_id\":\"call-before\",\"output\":\"{}\"}}}}\n",
            "A".repeat(6_500_000)
        );
        let huge_9m_nontool = format!(
            "{{\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"content\":\"{}\"}}}}\n",
            "B".repeat(9_200_000)
        );

        // 1. Multi-tick normal budget (4 MiB == MAX_TOOL_LINE_BYTES): must never deadlock,
        //    must still resolve oversized tool outputs, and must skip oversized non-tool lines.
        let rollout = dir.join("rollout-normal.jsonl");
        {
            let mut f = File::create(&rollout).unwrap();
            f.write_all(call_before.as_bytes()).unwrap();
            f.write_all(huge_6m_output.as_bytes()).unwrap();
            f.write_all(call_between.as_bytes()).unwrap();
            f.write_all(huge_9m_nontool.as_bytes()).unwrap();
            f.write_all(call_after.as_bytes()).unwrap();
        }
        let expected_len = std::fs::metadata(&rollout).unwrap().len() as i64;
        let mut store = Store::open(Path::new(":memory:")).unwrap();
        let mut model = None;
        let mut state: Option<IndexState> = None;
        let mut ticks = 0usize;
        loop {
            ticks += 1;
            assert!(
                ticks <= 10,
                "scan_jsonl_incremental deadlocked on oversized lines"
            );
            let prev_offset = state.as_ref().map_or(-1, |s| s.byte_offset);
            let res = scan_jsonl_incremental(
                "Codex",
                "s-normal",
                &rollout,
                state.as_ref(),
                MAX_BYTES_PER_FILE_PER_TICK,
                Some("/repo"),
                &mut model,
                false,
                JsonlFormat::Codex,
            )
            .unwrap();
            let Some((recs, next, _)) = res else {
                break;
            };
            assert!(
                next.byte_offset > prev_offset,
                "byte_offset failed to advance: prev={prev_offset}, next={}",
                next.byte_offset
            );
            store.upsert_tool_calls(&recs).unwrap();
            let done = next.byte_offset == expected_len;
            state = Some(next);
            if done {
                break;
            }
        }
        assert_eq!(state.as_ref().unwrap().byte_offset, expected_len);
        // Once caught up, an unchanged file returns Ok(None) with zero re-reads.
        assert!(
            scan_jsonl_incremental(
                "Codex",
                "s-normal",
                &rollout,
                state.as_ref(),
                MAX_BYTES_PER_FILE_PER_TICK,
                Some("/repo"),
                &mut model,
                false,
                JsonlFormat::Codex,
            )
            .unwrap()
            .is_none()
        );
        let page = store
            .list_tool_calls(
                &tool_calls::ListQuery {
                    source: Some("Codex".into()),
                    session_id: Some("s-normal".into()),
                    order: tool_calls::SortOrder::OldestFirst,
                    ..Default::default()
                },
                0,
            )
            .unwrap();
        let ids: Vec<&str> = page.items.iter().map(|r| r.call_uid.as_str()).collect();
        assert_eq!(ids, vec!["call-before", "call-between", "call-after"]);
        assert_eq!(page.items[0].status, ToolCallStatus::Completed);
        assert_eq!(page.items[0].duration_ms, Some(1000));

        // 2. Single forced tick (16 MiB budget) across an oversized tool output and an oversized
        //    non-tool line must keep byte_offset exact.
        let rollout_forced = dir.join("rollout-forced.jsonl");
        {
            let mut f = File::create(&rollout_forced).unwrap();
            f.write_all(call_before.as_bytes()).unwrap();
            f.write_all(huge_6m_output.as_bytes()).unwrap();
            f.write_all(huge_9m_nontool.as_bytes()).unwrap();
            f.write_all(call_after.as_bytes()).unwrap();
        }
        let forced_len = std::fs::metadata(&rollout_forced).unwrap().len() as i64;
        let (forced_recs, forced_state, _) = scan_jsonl_incremental(
            "Codex",
            "s-forced",
            &rollout_forced,
            None,
            MAX_BYTES_PER_FILE_PER_TICK * 4,
            Some("/repo"),
            &mut model,
            false,
            JsonlFormat::Codex,
        )
        .unwrap()
        .unwrap();
        assert_eq!(forced_state.byte_offset, forced_len);
        store.upsert_tool_calls(&forced_recs).unwrap();
        let forced_page = store
            .list_tool_calls(
                &tool_calls::ListQuery {
                    source: Some("Codex".into()),
                    session_id: Some("s-forced".into()),
                    order: tool_calls::SortOrder::OldestFirst,
                    ..Default::default()
                },
                0,
            )
            .unwrap();
        let forced_ids: Vec<&str> = forced_page
            .items
            .iter()
            .map(|r| r.call_uid.as_str())
            .collect();
        assert_eq!(forced_ids, vec!["call-before", "call-after"]);
        assert_eq!(forced_page.items[0].status, ToolCallStatus::Completed);
        assert_eq!(forced_page.items[0].duration_ms, Some(1000));

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn misaligned_offset_and_unterminated_oversized_line_recover_cleanly() {
        let dir = std::env::temp_dir().join(format!("aitm-misalign-idx-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        // 1. Pre-existing corrupted mid-line offset self-heals without parsing mid-line fragments.
        let rollout = dir.join("misaligned.jsonl");
        let embedded = r#"{"timestamp":"2026-12-09T10:00:01Z","type":"response_item","payload":{"type":"function_call","call_id":"call-corrupt-frag","name":"read_file","arguments":"{}"}}"#;
        let line1 = format!(
            "{{\"type\":\"response_item\",\"payload\":{{\"type\":\"note\",\"data\":\"{}{}\"}}}}\n",
            "X".repeat(128),
            embedded
        );
        let line2 = concat!(
            r#"{"timestamp":"2026-12-09T10:00:05Z","type":"response_item","payload":{"type":"function_call","call_id":"call-recovered","name":"read_file","arguments":"{\"path\":\"/repo/ok.rs\"}"}}"#,
            "\n"
        );
        std::fs::write(&rollout, format!("{line1}{line2}")).unwrap();
        let (inode, file_len, mtime_ns) = file_meta_stamp(&rollout).unwrap();
        // Point prev.byte_offset directly at the start of the embedded fragment inside line 1.
        let mid_offset = line1.find(embedded).unwrap() as i64;
        let corrupted = IndexState {
            source: "Codex".into(),
            session_id: "s-heal".into(),
            artifact_path: rollout.to_string_lossy().into_owned(),
            inode,
            byte_offset: mid_offset,
            file_len,
            mtime_ns,
            watermark_int: 0,
        };
        let mut model = None;
        let (recs, healed, _) = scan_jsonl_incremental(
            "Codex",
            "s-heal",
            &rollout,
            Some(&corrupted),
            MAX_BYTES_PER_FILE_PER_TICK,
            Some("/repo"),
            &mut model,
            false,
            JsonlFormat::Codex,
        )
        .unwrap()
        .unwrap();
        assert_eq!(healed.byte_offset, file_len);
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].call_uid, "call-recovered");

        // 2. Oversized line without '\n' yet advances to EOF without spinning, then resumes after '\n'.
        let growing = dir.join("growing.jsonl");
        let prefix_4_5m = format!(
            "{{\"type\":\"response_item\",\"payload\":{{\"type\":\"output\",\"data\":\"{}",
            "Z".repeat(4_600_000)
        );
        std::fs::write(&growing, &prefix_4_5m).unwrap();
        let len_partial = prefix_4_5m.len() as i64;
        let (_, st1, _) = scan_jsonl_incremental(
            "Codex",
            "s-grow",
            &growing,
            None,
            MAX_BYTES_PER_FILE_PER_TICK,
            Some("/repo"),
            &mut model,
            false,
            JsonlFormat::Codex,
        )
        .unwrap()
        .unwrap();
        assert_eq!(st1.byte_offset, MAX_TOOL_LINE_BYTES as i64);
        let (_, st2, _) = scan_jsonl_incremental(
            "Codex",
            "s-grow",
            &growing,
            Some(&st1),
            MAX_BYTES_PER_FILE_PER_TICK,
            Some("/repo"),
            &mut model,
            false,
            JsonlFormat::Codex,
        )
        .unwrap()
        .unwrap();
        assert_eq!(st2.byte_offset, len_partial);
        assert!(
            scan_jsonl_incremental(
                "Codex",
                "s-grow",
                &growing,
                Some(&st2),
                MAX_BYTES_PER_FILE_PER_TICK,
                Some("/repo"),
                &mut model,
                false,
                JsonlFormat::Codex,
            )
            .unwrap()
            .is_none()
        );
        // Finish the oversized line and append a real tool call.
        std::fs::OpenOptions::new()
            .append(true)
            .open(&growing)
            .unwrap()
            .write_all(format!("\"}}}}\n{line2}").as_bytes())
            .unwrap();
        let (recs_after, st3, _) = scan_jsonl_incremental(
            "Codex",
            "s-grow",
            &growing,
            Some(&st2),
            MAX_BYTES_PER_FILE_PER_TICK,
            Some("/repo"),
            &mut model,
            false,
            JsonlFormat::Codex,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            st3.byte_offset,
            std::fs::metadata(&growing).unwrap().len() as i64
        );
        assert_eq!(recs_after.len(), 1);
        assert_eq!(recs_after[0].call_uid, "call-recovered");

        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn shared_sqlite_db_indexes_all_opencode_and_hermes_sessions_across_updates() {
        let dir = std::env::temp_dir().join(format!("aitm-shared-db-idx-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Mutex::new(Store::open(Path::new(":memory:")).unwrap());

        // Set up shared OpenCode DB with 2 sessions.
        let oc_db_path = dir.join("opencode.db");
        let oc_db = Connection::open(&oc_db_path).unwrap();
        oc_db
            .execute_batch(
                "CREATE TABLE message(id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, data TEXT);
                 CREATE TABLE part(id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT, time_created INTEGER, time_updated INTEGER, data TEXT);
                 INSERT INTO message VALUES('m1','oc-1',1750000001000,'{\"modelID\":\"claude-opus-4\"}');
                 INSERT INTO message VALUES('m2','oc-2',1750000001000,'{\"modelID\":\"claude-opus-4\"}');
                 INSERT INTO part VALUES('p1','m1','oc-1',1750000001000,1750000001500,'{\"type\":\"tool\",\"tool\":\"read\",\"callID\":\"oc-1-call-1\",\"state\":{\"status\":\"completed\",\"title\":\"a.rs\",\"time\":{\"start\":1750000001000,\"end\":1750000001400}}}');
                 INSERT INTO part VALUES('p2','m2','oc-2',1750000001000,1750000001500,'{\"type\":\"tool\",\"tool\":\"read\",\"callID\":\"oc-2-call-1\",\"state\":{\"status\":\"completed\",\"title\":\"b.rs\",\"time\":{\"start\":1750000001000,\"end\":1750000001400}}}');",
            )
            .unwrap();

        // Set up shared Hermes DB with 2 sessions.
        let h_db_path = dir.join("state.db");
        let h_db = Connection::open(&h_db_path).unwrap();
        h_db.execute_batch(
            "CREATE TABLE messages(id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT, role TEXT, tool_calls TEXT, tool_call_id TEXT, tool_name TEXT, content TEXT, timestamp REAL);
             INSERT INTO messages(session_id, role, tool_calls, timestamp) VALUES('h-1','assistant','[{\"id\":\"h-1-call-1\",\"function\":{\"name\":\"web_search\",\"arguments\":\"{\\\"query\\\":\\\"one\\\"}\"}}]',1700000000.0);
             INSERT INTO messages(session_id, role, tool_calls, timestamp) VALUES('h-2','assistant','[{\"id\":\"h-2-call-1\",\"function\":{\"name\":\"web_search\",\"arguments\":\"{\\\"query\\\":\\\"two\\\"}\"}}]',1700000000.0);",
        )
        .unwrap();

        let mk_session = |source: &str, id: &str| Session {
            source: source.into(),
            id: id.into(),
            ..Default::default()
        };
        let oc1 = mk_session("OpenCode", "oc-1");
        let oc2 = mk_session("OpenCode", "oc-2");
        let h1 = mk_session("Hermes", "h-1");
        let h2 = mk_session("Hermes", "h-2");

        let mut indexer = ToolIndexer::default();

        // Pass 1: index all 4 sessions initially.
        let mut pass1 = BTreeMap::new();
        indexer.index_sqlite_opencode(&store, &oc_db_path, &oc1, None, false, &mut pass1);
        indexer.index_sqlite_opencode(&store, &oc_db_path, &oc2, None, false, &mut pass1);
        indexer.index_sqlite_hermes(&store, &h_db_path, &h1, None, false, &mut pass1);
        indexer.index_sqlite_hermes(&store, &h_db_path, &h2, None, false, &mut pass1);

        // Now add new tool calls ONLY to the 2nd session in each shared DB (oc-2 and h-2).
        // Previously, running oc-1/h-1 first updated db_stamps[db_path] and caused oc-2/h-2
        // to return early without ever reading the updated database.
        oc_db
            .execute(
                "INSERT INTO part VALUES('p3','m2','oc-2',1750000002000,1750000002500,'{\"type\":\"tool\",\"tool\":\"edit\",\"callID\":\"oc-2-call-2\",\"state\":{\"status\":\"completed\",\"title\":\"c.rs\",\"time\":{\"start\":1750000002000,\"end\":1750000002400}}}')",
                [],
            )
            .unwrap();
        h_db.execute(
            "INSERT INTO messages(session_id, role, tool_calls, timestamp) VALUES('h-2','assistant','[{\"id\":\"h-2-call-2\",\"function\":{\"name\":\"terminal\",\"arguments\":\"{\\\"command\\\":\\\"cargo test\\\"}\"}}]',1700000005.0)",
            [],
        )
        .unwrap();

        // Pass 2: run 1st session then 2nd session with the same ToolIndexer.
        let mut pass2 = BTreeMap::new();
        indexer.index_sqlite_opencode(&store, &oc_db_path, &oc1, None, false, &mut pass2);
        indexer.index_sqlite_opencode(&store, &oc_db_path, &oc2, None, false, &mut pass2);
        indexer.index_sqlite_hermes(&store, &h_db_path, &h1, None, false, &mut pass2);
        indexer.index_sqlite_hermes(&store, &h_db_path, &h2, None, false, &mut pass2);

        let guard = store.lock().unwrap();
        let oc2_page = guard
            .list_tool_calls(
                &tool_calls::ListQuery {
                    source: Some("OpenCode".into()),
                    session_id: Some("oc-2".into()),
                    order: tool_calls::SortOrder::OldestFirst,
                    ..Default::default()
                },
                0,
            )
            .unwrap();
        let oc2_ids: Vec<&str> = oc2_page.items.iter().map(|r| r.call_uid.as_str()).collect();
        assert_eq!(oc2_ids, vec!["oc-2-call-1", "oc-2-call-2"]);

        let h2_page = guard
            .list_tool_calls(
                &tool_calls::ListQuery {
                    source: Some("Hermes".into()),
                    session_id: Some("h-2".into()),
                    order: tool_calls::SortOrder::OldestFirst,
                    ..Default::default()
                },
                0,
            )
            .unwrap();
        let h2_ids: Vec<&str> = h2_page.items.iter().map(|r| r.call_uid.as_str()).collect();
        assert_eq!(h2_ids, vec!["h-2-call-1", "h-2-call-2"]);

        drop(guard);
        drop(oc_db);
        drop(h_db);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn hermes_exit_codes_approvals_and_historical_backfill_preserve_outcome_integrity() {
        use crate::tool_calls::{ListQuery, SortOrder, StatsQuery, TimeWindow};

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("state.db");
        let h_db = Connection::open(&db_path).unwrap();
        h_db.execute_batch(
            "CREATE TABLE messages(id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT, role TEXT, tool_calls TEXT, tool_call_id TEXT, tool_name TEXT, content TEXT, timestamp REAL);
             INSERT INTO messages(session_id, role, tool_calls, timestamp) VALUES
               ('h-out','assistant','[{\"id\":\"c-nz\",\"function\":{\"name\":\"terminal\",\"arguments\":\"{\\\"command\\\":\\\"git diff --exit-code\\\"}\"}}]',1750000000.0),
               ('h-out','tool',NULL,1750000001.0),
               ('h-out','assistant','[{\"id\":\"c-ok\",\"function\":{\"name\":\"terminal\",\"arguments\":\"{\\\"command\\\":\\\"git status\\\"}\"}}]',1750000002.0),
               ('h-out','tool',NULL,1750000003.0),
               ('h-out','assistant','[{\"id\":\"c-wait\",\"function\":{\"name\":\"terminal\",\"arguments\":\"{\\\"command\\\":\\\"rm -rf /fixture\\\"}\"}}]',1750000004.0),
               ('h-out','tool',NULL,1750000005.0),
               ('h-out','assistant','[{\"id\":\"c-blocked\",\"function\":{\"name\":\"terminal\",\"arguments\":\"{\\\"command\\\":\\\"curl https://example.test\\\"}\"}}]',1750000006.0),
               ('h-out','tool',NULL,1750000007.0),
               ('h-out','assistant','[{\"id\":\"c-exec-err\",\"function\":{\"name\":\"execute_code\",\"arguments\":\"{}\"}}]',1750000008.0),
               ('h-out','tool',NULL,1750000009.0),
               ('h-out','assistant','[{\"id\":\"c-timeout\",\"function\":{\"name\":\"process_manage\",\"arguments\":\"{}\"}}]',1750000010.0),
               ('h-out','tool',NULL,1750000011.0),
               ('h-out','assistant','[{\"id\":\"c-cancel\",\"function\":{\"name\":\"terminal\",\"arguments\":\"{\\\"command\\\":\\\"cargo test\\\"}\"}}]',1750000012.0),
               ('h-out','tool',NULL,1750000013.0);
             UPDATE messages SET tool_call_id='c-nz', tool_name='terminal', content='{\"exit_code\":1,\"output\":\"diff\",\"error\":null}' WHERE id=2;
             UPDATE messages SET tool_call_id='c-ok', tool_name='terminal', content='{\"exit_code\":0,\"output\":\"clean\",\"error\":null}' WHERE id=4;
             UPDATE messages SET tool_call_id='c-wait', tool_name='terminal', content='{\"status\":\"pending_approval\",\"approval_pending\":true,\"exit_code\":-1,\"error\":null}' WHERE id=6;
             UPDATE messages SET tool_call_id='c-blocked', tool_name='terminal', content='{\"status\":\"blocked\",\"exit_code\":-1,\"error\":\"Blocked dangerous command\"}' WHERE id=8;
             UPDATE messages SET tool_call_id='c-exec-err', tool_name='execute_code', content='{\"status\":\"error\",\"output\":\"traceback\"}' WHERE id=10;
             UPDATE messages SET tool_call_id='c-timeout', tool_name='process_manage', content='{\"status\":\"timeout\"}' WHERE id=12;
             UPDATE messages SET tool_call_id='c-cancel', tool_name='terminal', content='{\"status\":\"cancelled\"}' WHERE id=14;",
        )
        .unwrap();

        // 1. Fresh indexing classifies every outcome accurately without contradictions.
        let store = Mutex::new(Store::open(Path::new(":memory:")).unwrap());
        let session = Session {
            source: "Hermes".into(),
            id: "h-out".into(),
            ..Default::default()
        };
        let mut indexer = ToolIndexer::default();
        let mut stamps = BTreeMap::new();
        indexer.index_sqlite_hermes(&store, &db_path, &session, None, false, &mut stamps);

        {
            let guard = store.lock().unwrap();
            let page = guard
                .list_tool_calls(
                    &ListQuery {
                        source: Some("Hermes".into()),
                        session_id: Some("h-out".into()),
                        order: SortOrder::OldestFirst,
                        ..Default::default()
                    },
                    1_750_000_020_000,
                )
                .unwrap();
            assert_eq!(page.total, 7);
            let by_id = |id: &str| {
                page.items
                    .iter()
                    .find(|r| r.call_uid == id)
                    .unwrap()
                    .clone()
            };

            let nz = by_id("c-nz");
            assert_eq!(nz.status, ToolCallStatus::Failed);
            assert_eq!(nz.error_summary.as_deref(), Some("exit code 1"));
            assert_eq!(nz.duration_ms, Some(1000));

            let ok = by_id("c-ok");
            assert_eq!(ok.status, ToolCallStatus::Completed);
            assert_eq!(ok.error_summary, None);

            // Pending approval uses sentinel exit_code=-1; must be WaitingApproval, not Failed/Completed.
            let wait = by_id("c-wait");
            assert_eq!(wait.status, ToolCallStatus::WaitingApproval);
            assert_eq!(wait.ended_at, None);
            assert_eq!(wait.duration_ms, None);
            assert_eq!(wait.error_summary, None);

            let blocked = by_id("c-blocked");
            assert_eq!(blocked.status, ToolCallStatus::Failed);
            assert_eq!(
                blocked.error_summary.as_deref(),
                Some("Blocked dangerous command")
            );

            let exec_err = by_id("c-exec-err");
            assert_eq!(exec_err.status, ToolCallStatus::Failed);
            assert_eq!(exec_err.error_summary.as_deref(), Some("tool error"));

            let timeout = by_id("c-timeout");
            assert_eq!(timeout.status, ToolCallStatus::Failed);
            assert_eq!(timeout.error_summary.as_deref(), Some("timeout"));

            let cancel = by_id("c-cancel");
            assert_eq!(cancel.status, ToolCallStatus::Interrupted);
            assert_eq!(cancel.error_summary, None);

            // Verify By Tool and By Command agree on shell failures.
            let stats = guard
                .tool_call_stats(
                    &StatsQuery {
                        source: Some("Hermes".into()),
                        session_id: Some("h-out".into()),
                        window: TimeWindow::All,
                        include_commands: true,
                        ..Default::default()
                    },
                    1_750_000_020_000,
                )
                .unwrap();
            assert_eq!(stats.summary.failed_count, 4);
            assert_eq!(stats.summary.waiting_count, 1);
            let cmds = stats.commands.unwrap();
            let find_cmd = |name: &str| cmds.rows.iter().find(|r| r.name == name).unwrap();
            assert_eq!(find_cmd("git diff").current.failed, 1);
            assert_eq!(find_cmd("git diff").current.known_outcomes, 1);
            assert_eq!(find_cmd("git status").current.failed, 0);
            assert_eq!(find_cmd("git status").current.known_outcomes, 1);
            assert_eq!(find_cmd("rm").current.failed, 0);
            assert_eq!(find_cmd("rm").current.known_outcomes, 0);
            assert_eq!(find_cmd("curl").current.failed, 1);
            assert_eq!(find_cmd("curl").current.known_outcomes, 1);
        }

        // 2. Legacy Hermes database (pre-indexed up to id=4 with misclassified Completed row and
        // missing command_failed) recovers true failure & error_summary via one-time backfill.
        let legacy_store = Mutex::new(Store::open(Path::new(":memory:")).unwrap());
        let artifact = db_path.to_string_lossy().into_owned();
        {
            let mut st = legacy_store.lock().unwrap();
            let mut old_row = ToolCallRecord::new(
                "Hermes",
                "h-out",
                "c-nz",
                "terminal",
                ToolCallOrigin::Sqlite,
            )
            .unwrap();
            old_row.started_at = Some(1_750_000_000_000);
            old_row.ended_at = Some(1_750_000_001_000);
            old_row.status = ToolCallStatus::Completed;
            st.upsert_tool_calls(&[old_row]).unwrap();
            st.set_tool_call_index_state(&IndexState {
                source: "Hermes".into(),
                session_id: "h-out".into(),
                artifact_path: artifact.clone(),
                inode: None,
                byte_offset: 0,
                file_len: 0,
                mtime_ns: 0,
                watermark_int: 4,
            })
            .unwrap();
        }
        let mut legacy_indexer = ToolIndexer::default();
        let mut legacy_stamps = BTreeMap::new();
        legacy_indexer.index_sqlite_hermes(
            &legacy_store,
            &db_path,
            &session,
            None,
            false,
            &mut legacy_stamps,
        );
        {
            let guard = legacy_store.lock().unwrap();
            let backfill_cursor = guard
                .get_tool_call_index_state(
                    "Hermes",
                    "h-out",
                    &hermes_outcome_backfill_key(&artifact),
                )
                .unwrap()
                .unwrap();
            assert_eq!(backfill_cursor.watermark_int, -1);

            let page = guard
                .list_tool_calls(
                    &ListQuery {
                        source: Some("Hermes".into()),
                        session_id: Some("h-out".into()),
                        ..Default::default()
                    },
                    1_750_000_020_000,
                )
                .unwrap();
            let nz = page.items.iter().find(|r| r.call_uid == "c-nz").unwrap();
            assert_eq!(nz.status, ToolCallStatus::Failed);
            assert_eq!(nz.error_summary.as_deref(), Some("exit code 1"));
        }
    }

    #[test]
    fn codex_command_events_and_opencode_shell_exit_codes_record_failure_summaries() {
        use serde_json::json;

        // Codex structured CommandExecution failure populates privacy-safe exit code summary.
        let codex_failed = json!({
            "type": "event_msg",
            "payload": {
                "type": "item_completed",
                "started_at_ms": 1_750_000_000_000i64,
                "completed_at_ms": 1_750_000_000_420i64,
                "item": {
                    "type": "CommandExecution",
                    "id": "cmd-fail-1",
                    "source": "unified_exec_startup",
                    "status": "failed",
                    "command": ["/bin/zsh", "-lc", "cargo test --nocapture"],
                    "exit_code": 101,
                    "aggregated_output": "PRIVATE_STDOUT_PAYLOAD",
                    "cwd": "/private/workspace"
                }
            }
        })
        .to_string();
        let rec = codex_command_event(&codex_failed, "Codex", "s-codex", None, false).unwrap();
        assert_eq!(rec.status, ToolCallStatus::Failed);
        assert_eq!(rec.command_failed, Some(true));
        assert_eq!(rec.error_summary.as_deref(), Some("exit code 101"));
        assert_eq!(rec.command_label.as_deref(), Some("cargo test"));
        let serialized = serde_json::to_string(&rec).unwrap();
        assert!(!serialized.contains("PRIVATE_STDOUT_PAYLOAD"));
        assert!(!serialized.contains("/private/workspace"));
        assert!(!serialized.contains("--nocapture"));

        // Failed status without exit_code falls back to a static summary.
        let codex_no_code = json!({
            "type": "event_msg",
            "payload": {
                "type": "item_completed",
                "started_at_ms": 1_750_000_001_000i64,
                "completed_at_ms": 1_750_000_001_200i64,
                "item": {
                    "type": "CommandExecution",
                    "id": "cmd-fail-2",
                    "source": "agent",
                    "status": "failed",
                    "command": ["git", "push"]
                }
            }
        })
        .to_string();
        let rec2 = codex_command_event(&codex_no_code, "Codex", "s-codex", None, false).unwrap();
        assert_eq!(rec2.status, ToolCallStatus::Failed);
        assert_eq!(rec2.command_failed, Some(true));
        assert_eq!(rec2.error_summary.as_deref(), Some("command failed"));

        // OpenCode shell part with non-zero metadata.exit promotes Completed -> Failed and sets command_failed.
        let dir = tempfile::tempdir().unwrap();
        let oc_path = dir.path().join("opencode.db");
        let oc_db = Connection::open(&oc_path).unwrap();
        oc_db
            .execute_batch(
                "CREATE TABLE message(id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, data TEXT);
                 CREATE TABLE part(id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT, time_created INTEGER, time_updated INTEGER, data TEXT);
                 INSERT INTO message VALUES('m1','oc-s',1750000001000,'{\"modelID\":\"claude-opus-4\"}');
                 INSERT INTO part VALUES
                   ('p1','m1','oc-s',1750000001000,1750000001500,'{\"type\":\"tool\",\"tool\":\"bash\",\"callID\":\"oc-fail\",\"state\":{\"status\":\"completed\",\"input\":{\"command\":\"git diff --exit-code\"},\"metadata\":{\"exit\":2},\"time\":{\"start\":1750000001000,\"end\":1750000001450}}}'),
                   ('p2','m1','oc-s',1750000002000,1750000002500,'{\"type\":\"tool\",\"tool\":\"bash\",\"callID\":\"oc-ok\",\"state\":{\"status\":\"completed\",\"input\":{\"command\":\"git status\"},\"metadata\":{\"exit\":0},\"time\":{\"start\":1750000002000,\"end\":1750000002300}}}');",
            )
            .unwrap();
        let (recs, _) = read_opencode_tool_calls(&oc_path, "oc-s", 0, None, false).unwrap();
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0].call_uid, "oc-fail");
        assert_eq!(recs[0].status, ToolCallStatus::Failed);
        assert_eq!(recs[0].command_failed, Some(true));
        assert_eq!(recs[0].error_summary.as_deref(), Some("exit code 2"));
        assert_eq!(recs[1].call_uid, "oc-ok");
        assert_eq!(recs[1].status, ToolCallStatus::Completed);
        assert_eq!(recs[1].command_failed, Some(false));
        assert_eq!(recs[1].error_summary, None);
    }

    #[test]
    fn codex_oversized_function_call_output_resolves_running_calls_and_repairs_stale_rows() {
        use crate::tool_calls::{ListQuery, SortOrder};

        let dir = tempfile::tempdir().unwrap();
        let codex_home = dir.path().join("codex-home");
        let sessions_dir = codex_home.join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        let rollout = sessions_dir.join("rollout-oversized-wait.jsonl");

        let img_payload = "A".repeat(4_600_000);
        let big_stdout = "S".repeat(4_600_000);
        let call_wait = concat!(
            r#"{"timestamp":"2026-12-09T10:00:00.000Z","type":"response_item","payload":{"type":"function_call","call_id":"call-wait-img","name":"wait","status":"completed","arguments":"{\"timeout_ms\":30000}"}}"#,
            "\n"
        );
        let out_wait = format!(
            "{{\"timestamp\":\"2026-12-09T10:00:00.250Z\",\"type\":\"response_item\",\"payload\":{{\"type\":\"function_call_output\",\"call_id\":\"call-wait-img\",\"output\":[{{\"type\":\"input_text\",\"text\":\"agent finished\"}},{{\"type\":\"input_image\",\"image_url\":\"data:image/png;base64,{img_payload}\"}},{{\"type\":\"input_text\",\"text\":\"done\"}}]}}}}\n"
        );
        let call_fail = concat!(
            r#"{"timestamp":"2026-12-09T10:00:01.000Z","type":"response_item","payload":{"type":"function_call","call_id":"call-fail-img","name":"exec_command","status":"completed","arguments":"{\"cmd\":\"cargo test\"}"}}"#,
            "\n"
        );
        let out_fail = format!(
            "{{\"timestamp\":\"2026-12-09T10:00:01.400Z\",\"type\":\"response_item\",\"payload\":{{\"type\":\"function_call_output\",\"call_id\":\"call-fail-img\",\"output\":[{{\"type\":\"input_image\",\"image_url\":\"data:image/png;base64,{img_payload}\"}},{{\"type\":\"input_text\",\"text\":\"{{\\\"exit_code\\\":2,\\\"output\\\":\\\"failed\\\"}}\"}}]}}}}\n"
        );
        let call_str_fail = concat!(
            r#"{"timestamp":"2026-12-09T10:00:02.000Z","type":"response_item","payload":{"type":"function_call","call_id":"call-str-fail","name":"exec_command","arguments":"{\"cmd\":\"git diff --exit-code\"}"}}"#,
            "\n"
        );
        let out_str_fail = format!(
            "{{\"timestamp\":\"2026-12-09T10:00:02.300Z\",\"type\":\"response_item\",\"payload\":{{\"type\":\"function_call_output\",\"call_id\":\"call-str-fail\",\"output\":\"{{\\\"output\\\":\\\"{big_stdout}\\\",\\\"metadata\\\":{{\\\"exit_code\\\":1}}}}\"}}}}\n"
        );
        let call_env_fail = concat!(
            r#"{"timestamp":"2026-12-09T10:00:03.000Z","type":"response_item","payload":{"type":"function_call","call_id":"call-env-fail","name":"exec_command","arguments":"{\"cmd\":\"cargo clippy\"}"}}"#,
            "\n"
        );
        let out_env_fail = format!(
            "{{\"timestamp\":\"2026-12-09T10:00:03.150Z\",\"type\":\"response_item\",\"payload\":{{\"type\":\"function_call_output\",\"call_id\":\"call-env-fail\",\"output\":\"Chunk ID: c1\\nProcess exited with code 3\\nOutput:\\n{big_stdout}\"}}}}\n"
        );
        let call_reordered = concat!(
            r#"{"timestamp":"2026-12-09T10:00:04.000Z","type":"response_item","payload":{"type":"function_call","call_id":"call-reordered","name":"wait","arguments":"{}"}}"#,
            "\n"
        );
        // 2026-12-09T10:00:04.500Z == 1796810404500 ms
        let out_reordered = format!(
            "{{\"payload\":{{\"output\":[{{\"type\":\"input_image\",\"image_url\":\"data:image/png;base64,{img_payload}\"}}],\"call_id\":\"call-reordered\",\"type\":\"function_call_output\"}},\"type\":\"response_item\",\"timestamp\":1796810404500}}\n"
        );
        let call_custom = concat!(
            r#"{"timestamp":"2026-12-09T10:00:05.000Z","type":"response_item","payload":{"type":"custom_tool_call","call_id":"call-custom-img","name":"exec","status":"in_progress","input":"{\"cmd\":\"echo ok\"}"}}"#,
            "\n"
        );
        let out_custom = format!(
            "{{\"timestamp\":\"2026-12-09T10:00:05.200Z\",\"type\":\"response_item\",\"payload\":{{\"type\":\"custom_tool_call_output\",\"call_id\":\"call-custom-img\",\"output\":[{{\"type\":\"input_image\",\"image_url\":\"data:image/png;base64,{img_payload}\"}},{{\"type\":\"input_text\",\"text\":\"{{\\\"exit_code\\\":0}}\"}}]}}}}\n"
        );
        let call_ongoing = concat!(
            r#"{"timestamp":"2026-12-09T10:00:06.000Z","type":"response_item","payload":{"type":"function_call","call_id":"call-ongoing","name":"wait","arguments":"{}"}}"#,
            "\n"
        );
        let task_done = concat!(
            r#"{"timestamp":"2026-12-09T10:00:07.000Z","type":"event_msg","payload":{"type":"task_complete"}}"#,
            "\n"
        );

        {
            let mut f = File::create(&rollout).unwrap();
            for line in [
                call_wait,
                &out_wait,
                call_fail,
                &out_fail,
                call_str_fail,
                &out_str_fail,
                call_env_fail,
                &out_env_fail,
                call_reordered,
                &out_reordered,
                call_custom,
                &out_custom,
                call_ongoing,
                task_done,
            ] {
                f.write_all(line.as_bytes()).unwrap();
            }
        }

        // 1. Fresh multi-tick indexing resolves every oversized output with exact timing and
        //    explicit provider status, while leaving ongoing and pending-approval calls intact.
        let expected_len = std::fs::metadata(&rollout).unwrap().len() as i64;
        let mut store = Store::open(Path::new(":memory:")).unwrap();
        let mut approval_rec = ToolCallRecord::new(
            "Codex",
            "s-oversized",
            "call-approval",
            "exec_command",
            ToolCallOrigin::Transcript,
        )
        .unwrap();
        approval_rec.provider_call_id = Some("call-approval".into());
        approval_rec.started_at = Some(1_796_810_406_500);
        approval_rec.status = ToolCallStatus::WaitingApproval;
        store.upsert_tool_calls(&[approval_rec]).unwrap();

        let mut model = None;
        let mut state: Option<IndexState> = None;
        for _ in 0..20 {
            let Some((recs, next, _)) = scan_jsonl_incremental(
                "Codex",
                "s-oversized",
                &rollout,
                state.as_ref(),
                MAX_BYTES_PER_FILE_PER_TICK,
                Some("/repo"),
                &mut model,
                false,
                JsonlFormat::Codex,
            )
            .unwrap() else {
                break;
            };
            store.upsert_tool_calls(&recs).unwrap();
            let done = next.byte_offset == expected_len;
            state = Some(next);
            if done {
                break;
            }
        }
        assert_eq!(state.as_ref().unwrap().byte_offset, expected_len);
        let fetch_map = |st: &Store, sid: &str| {
            st.list_tool_calls(
                &ListQuery {
                    source: Some("Codex".into()),
                    session_id: Some(sid.into()),
                    order: SortOrder::OldestFirst,
                    ..Default::default()
                },
                0,
            )
            .unwrap()
            .items
            .into_iter()
            .map(|r| (r.call_uid.clone(), r))
            .collect::<BTreeMap<_, _>>()
        };
        let items = fetch_map(&store, "s-oversized");
        assert_eq!(items.len(), 8);
        assert_eq!(items["call-wait-img"].status, ToolCallStatus::Completed);
        assert_eq!(items["call-wait-img"].canonical_name, "agent");
        assert_eq!(items["call-wait-img"].duration_ms, Some(250));
        assert_eq!(items["call-fail-img"].status, ToolCallStatus::Failed);
        assert_eq!(
            items["call-fail-img"].error_summary.as_deref(),
            Some("exit code 2")
        );
        assert_eq!(items["call-fail-img"].duration_ms, Some(400));
        assert_eq!(items["call-str-fail"].status, ToolCallStatus::Failed);
        assert_eq!(
            items["call-str-fail"].error_summary.as_deref(),
            Some("exit code 1")
        );
        assert_eq!(items["call-str-fail"].duration_ms, Some(300));
        assert_eq!(items["call-env-fail"].status, ToolCallStatus::Failed);
        assert_eq!(
            items["call-env-fail"].error_summary.as_deref(),
            Some("exit code 3")
        );
        assert_eq!(items["call-env-fail"].duration_ms, Some(150));
        assert_eq!(items["call-reordered"].status, ToolCallStatus::Completed);
        assert_eq!(items["call-reordered"].duration_ms, Some(500));
        assert_eq!(items["call-custom-img"].status, ToolCallStatus::Completed);
        assert_eq!(items["call-custom-img"].duration_ms, Some(200));
        // Ongoing call without matching provider output stays Running with no invented timing.
        assert_eq!(items["call-ongoing"].status, ToolCallStatus::Running);
        assert_eq!(items["call-ongoing"].ended_at, None);
        assert_eq!(items["call-ongoing"].duration_ms, None);
        // Pending approval call remains WaitingApproval.
        assert_eq!(
            items["call-approval"].status,
            ToolCallStatus::WaitingApproval
        );

        let stats = store
            .tool_call_stats(
                &tool_calls::StatsQuery {
                    source: Some("Codex".into()),
                    session_id: Some("s-oversized".into()),
                    window: tool_calls::TimeWindow::All,
                    include_commands: true,
                    ..Default::default()
                },
                1_796_810_420_000,
            )
            .unwrap();
        assert_eq!(stats.summary.failed_count, 3);
        assert_eq!(stats.summary.running_count, 1);
        assert_eq!(stats.summary.waiting_count, 1);
        let cmds = stats.commands.unwrap();
        let find_cmd = |name: &str| cmds.rows.iter().find(|r| r.name == name).unwrap();
        assert_eq!(find_cmd("cargo test").current.failed, 1);
        assert_eq!(find_cmd("git diff").current.failed, 1);
        assert_eq!(find_cmd("cargo clippy").current.failed, 1);

        // 2. Delayed provider output after turn resumption resolves the previously ongoing call.
        let resumed_out = format!(
            "{{\"timestamp\":\"2026-12-09T10:00:11.000Z\",\"type\":\"response_item\",\"payload\":{{\"type\":\"function_call_output\",\"call_id\":\"call-ongoing\",\"output\":[{{\"type\":\"input_image\",\"image_url\":\"data:image/png;base64,{img_payload}\"}}]}}}}"
        );
        let resumed_turn = format!(
            "{}\n{resumed_out}\n{}\n",
            r#"{"timestamp":"2026-12-09T10:00:10.000Z","type":"event_msg","payload":{"type":"task_started"}}"#,
            r#"{"timestamp":"2026-12-09T10:00:12.000Z","type":"event_msg","payload":{"type":"task_complete"}}"#,
        );
        std::fs::OpenOptions::new()
            .append(true)
            .open(&rollout)
            .unwrap()
            .write_all(resumed_turn.as_bytes())
            .unwrap();
        let resumed_len = std::fs::metadata(&rollout).unwrap().len() as i64;
        let mut st_after_resume = state;
        for _ in 0..5 {
            let Some((delayed_recs, next, _)) = scan_jsonl_incremental(
                "Codex",
                "s-oversized",
                &rollout,
                st_after_resume.as_ref(),
                MAX_BYTES_PER_FILE_PER_TICK,
                Some("/repo"),
                &mut model,
                false,
                JsonlFormat::Codex,
            )
            .unwrap() else {
                break;
            };
            store.upsert_tool_calls(&delayed_recs).unwrap();
            let done = next.byte_offset == resumed_len;
            st_after_resume = Some(next);
            if done {
                break;
            }
        }
        assert_eq!(st_after_resume.as_ref().unwrap().byte_offset, resumed_len);
        let items_resumed = fetch_map(&store, "s-oversized");
        assert_eq!(
            items_resumed["call-ongoing"].status,
            ToolCallStatus::Completed
        );
        assert_eq!(items_resumed["call-ongoing"].duration_ms, Some(5_000));
        assert_eq!(
            items_resumed["call-approval"].status,
            ToolCallStatus::WaitingApproval
        );

        // Replaying the rollout from byte 0 is idempotent and never downgrades explicit failures.
        let rev_before_replay = store.tool_calls_revision();
        let mut replay_state: Option<IndexState> = None;
        for _ in 0..20 {
            let Some((recs, next, _)) = scan_jsonl_incremental(
                "Codex",
                "s-oversized",
                &rollout,
                replay_state.as_ref(),
                MAX_BYTES_PER_FILE_PER_TICK,
                Some("/repo"),
                &mut model,
                false,
                JsonlFormat::Codex,
            )
            .unwrap() else {
                break;
            };
            assert_eq!(store.upsert_tool_calls(&recs).unwrap(), 0);
            let done = next.byte_offset == resumed_len;
            replay_state = Some(next);
            if done {
                break;
            }
        }
        assert_eq!(store.tool_calls_revision(), rev_before_replay);
        assert_eq!(
            fetch_map(&store, "s-oversized")["call-fail-img"].status,
            ToolCallStatus::Failed
        );

        // 3. Safe, bounded repair of pre-existing stale Running rows in an already-indexed
        //    finished Codex session via ToolIndexer::index_sessions.
        let clean_rollout = sessions_dir.join("rollout-clean.jsonl");
        std::fs::write(
            &clean_rollout,
            concat!(
                r#"{"timestamp":"2026-12-09T10:00:00.000Z","type":"response_item","payload":{"type":"function_call","call_id":"clean-1","name":"read_file","arguments":"{\"path\":\"/repo/lib.rs\"}"}}"#,
                "\n",
                r#"{"timestamp":"2026-12-09T10:00:00.100Z","type":"response_item","payload":{"type":"function_call_output","call_id":"clean-1","output":"ok"}}"#,
                "\n",
            ),
        )
        .unwrap();
        let codex_db = Connection::open(codex_home.join("state_5.sqlite")).unwrap();
        codex_db
            .execute_batch(
                "CREATE TABLE threads (id TEXT PRIMARY KEY, rollout_path TEXT, cwd TEXT, model TEXT, git_branch TEXT, tokens_used INTEGER);",
            )
            .unwrap();
        codex_db
            .execute(
                "INSERT INTO threads VALUES(?1,?2,'/repo','gpt-5-codex','main',100)",
                rusqlite::params!["s-legacy-stale", rollout.to_string_lossy().as_ref()],
            )
            .unwrap();
        codex_db
            .execute(
                "INSERT INTO threads VALUES(?1,?2,'/repo','gpt-5-codex','main',50)",
                rusqlite::params!["s-legacy-clean", clean_rollout.to_string_lossy().as_ref()],
            )
            .unwrap();
        drop(codex_db);

        let legacy_store = Mutex::new(Store::open(Path::new(":memory:")).unwrap());
        let (stale_inode, stale_len, stale_mtime) = file_meta_stamp(&rollout).unwrap();
        let (clean_inode, clean_len, clean_mtime) = file_meta_stamp(&clean_rollout).unwrap();
        {
            let mut st = legacy_store.lock().unwrap();
            let now = chrono::Utc::now().timestamp_millis();
            st.inventory(&crate::inventory::Inventory {
                source: "Codex".into(),
                observer: "local-discovery".into(),
                service: "Codex".into(),
                evidence: "test".into(),
                epoch: now,
                complete: true,
                rows: Some(vec![
                    crate::inventory::InventoryRow {
                        id: "s-legacy-stale".into(),
                        orca_id: None,
                        state: Some(crate::AgentState::Done),
                        active_runs: None,
                        label: Some("stale".into()),
                        details: Some(telemetry::LocalDetails {
                            codex_home: Some(codex_home.clone()),
                            project: Some("/repo".into()),
                            ..Default::default()
                        }),
                    },
                    crate::inventory::InventoryRow {
                        id: "s-legacy-clean".into(),
                        orca_id: None,
                        state: Some(crate::AgentState::Done),
                        active_runs: None,
                        label: Some("clean".into()),
                        details: Some(telemetry::LocalDetails {
                            codex_home: Some(codex_home.clone()),
                            project: Some("/repo".into()),
                            ..Default::default()
                        }),
                    },
                ]),
            })
            .unwrap();

            let mk_row = |sid: &str, uid: &str, tool: &str, status: ToolCallStatus, start: i64| {
                let mut r =
                    ToolCallRecord::new("Codex", sid, uid, tool, ToolCallOrigin::Transcript)
                        .unwrap();
                r.provider_call_id = Some(uid.into());
                r.started_at = Some(start);
                r.status = status;
                r
            };
            st.upsert_tool_calls(&[
                mk_row(
                    "s-legacy-stale",
                    "call-wait-img",
                    "wait",
                    ToolCallStatus::Running,
                    1_796_810_400_000,
                ),
                mk_row(
                    "s-legacy-stale",
                    "call-fail-img",
                    "exec_command",
                    ToolCallStatus::Running,
                    1_796_810_401_000,
                ),
                mk_row(
                    "s-legacy-stale",
                    "call-still-live",
                    "wait",
                    ToolCallStatus::Running,
                    1_796_810_406_000,
                ),
                mk_row(
                    "s-legacy-stale",
                    "call-pending",
                    "exec_command",
                    ToolCallStatus::WaitingApproval,
                    1_796_810_406_500,
                ),
                mk_row(
                    "s-legacy-clean",
                    "clean-1",
                    "read_file",
                    ToolCallStatus::Completed,
                    1_796_810_400_000,
                ),
            ])
            .unwrap();

            // Simulate v0.1.18 having already scanned both rollouts to EOF.
            for (sid, art, inode, len, mtime) in [
                (
                    "s-legacy-stale",
                    rollout.to_string_lossy().into_owned(),
                    stale_inode,
                    stale_len,
                    stale_mtime,
                ),
                (
                    "s-legacy-clean",
                    clean_rollout.to_string_lossy().into_owned(),
                    clean_inode,
                    clean_len,
                    clean_mtime,
                ),
            ] {
                st.set_tool_call_index_state(&IndexState {
                    source: "Codex".into(),
                    session_id: sid.into(),
                    artifact_path: art.clone(),
                    inode,
                    byte_offset: len,
                    file_len: len,
                    mtime_ns: mtime,
                    watermark_int: 10,
                })
                .unwrap();
                st.set_tool_call_index_state(&IndexState {
                    source: "Codex".into(),
                    session_id: sid.into(),
                    artifact_path: codex_history_key(&art),
                    inode,
                    byte_offset: len,
                    file_len: len,
                    mtime_ns: mtime,
                    watermark_int: -1,
                })
                .unwrap();
            }
        }

        let mut indexer = ToolIndexer::default();
        let mut cache = Cache::default();
        // Run bounded normal ticks until both legacy repair cursors complete.
        for _ in 0..25 {
            indexer.index_sessions(
                &legacy_store,
                &mut cache,
                std::slice::from_ref(&codex_home),
                &[],
                false,
            );
            let done = {
                let guard = legacy_store.lock().unwrap();
                let stale_done = guard
                    .get_tool_call_index_state(
                        "Codex",
                        "s-legacy-stale",
                        &codex_output_repair_key(&rollout.to_string_lossy()),
                    )
                    .unwrap()
                    .is_some_and(|st| st.watermark_int < 0);
                let clean_done = guard
                    .get_tool_call_index_state(
                        "Codex",
                        "s-legacy-clean",
                        &codex_output_repair_key(&clean_rollout.to_string_lossy()),
                    )
                    .unwrap()
                    .is_some_and(|st| st.watermark_int < 0);
                stale_done && clean_done
            };
            if done {
                break;
            }
        }
        {
            let guard = legacy_store.lock().unwrap();
            let clean_cursor = guard
                .get_tool_call_index_state(
                    "Codex",
                    "s-legacy-clean",
                    &codex_output_repair_key(&clean_rollout.to_string_lossy()),
                )
                .unwrap()
                .unwrap();
            assert_eq!(clean_cursor.watermark_int, -1);

            let stale_cursor = guard
                .get_tool_call_index_state(
                    "Codex",
                    "s-legacy-stale",
                    &codex_output_repair_key(&rollout.to_string_lossy()),
                )
                .unwrap()
                .unwrap();
            assert_eq!(stale_cursor.watermark_int, -1);

            let repaired = fetch_map(&guard, "s-legacy-stale");
            assert_eq!(repaired.len(), 4);
            assert_eq!(repaired["call-wait-img"].status, ToolCallStatus::Completed);
            assert_eq!(repaired["call-wait-img"].duration_ms, Some(250));
            assert_eq!(repaired["call-fail-img"].status, ToolCallStatus::Failed);
            assert_eq!(
                repaired["call-fail-img"].error_summary.as_deref(),
                Some("exit code 2")
            );
            assert_eq!(repaired["call-fail-img"].duration_ms, Some(400));
            // Unmatched running call stays Running (no invented timing or fake completion).
            assert_eq!(repaired["call-still-live"].status, ToolCallStatus::Running);
            assert_eq!(repaired["call-still-live"].ended_at, None);
            assert_eq!(repaired["call-still-live"].duration_ms, None);
            // WaitingApproval stays WaitingApproval.
            assert_eq!(
                repaired["call-pending"].status,
                ToolCallStatus::WaitingApproval
            );
        }

        // Resuming the previously clean session with a new oversized output resolves via the live pass.
        let clean2_out = format!(
            "{{\"timestamp\":\"2026-12-09T10:05:00.350Z\",\"type\":\"response_item\",\"payload\":{{\"type\":\"function_call_output\",\"call_id\":\"clean-2\",\"output\":[{{\"type\":\"input_image\",\"image_url\":\"data:image/png;base64,{img_payload}\"}}]}}}}"
        );
        let resumed_clean = format!(
            "{}\n{clean2_out}\n",
            r#"{"timestamp":"2026-12-09T10:05:00.000Z","type":"response_item","payload":{"type":"function_call","call_id":"clean-2","name":"wait","arguments":"{}"}}"#,
        );
        std::fs::OpenOptions::new()
            .append(true)
            .open(&clean_rollout)
            .unwrap()
            .write_all(resumed_clean.as_bytes())
            .unwrap();
        for _ in 0..4 {
            indexer.index_sessions(
                &legacy_store,
                &mut cache,
                std::slice::from_ref(&codex_home),
                &[],
                false,
            );
        }
        {
            let guard = legacy_store.lock().unwrap();
            let clean_items = fetch_map(&guard, "s-legacy-clean");
            assert_eq!(clean_items["clean-2"].status, ToolCallStatus::Completed);
            assert_eq!(clean_items["clean-2"].duration_ms, Some(350));
        }

        // 4. Unterminated oversized function_call_output waits during active write, resolves once
        //    terminated, and never spins if permanently truncated.
        let growing = dir.path().join("growing-codex-output.jsonl");
        let start_call = concat!(
            r#"{"timestamp":"2026-12-09T10:10:00.000Z","type":"response_item","payload":{"type":"function_call","call_id":"call-grow","name":"wait","arguments":"{}"}}"#,
            "\n"
        );
        let partial_out = format!(
            "{{\"timestamp\":\"2026-12-09T10:10:00.500Z\",\"type\":\"response_item\",\"payload\":{{\"type\":\"function_call_output\",\"call_id\":\"call-grow\",\"output\":\"{img_payload}"
        );
        std::fs::write(&growing, format!("{start_call}{partial_out}")).unwrap();
        let mut grow_store = Store::open(Path::new(":memory:")).unwrap();
        // Tick 1 indexes `start_call` and parks at the start of `partial_out`.
        let (r1, g1, _) = scan_jsonl_incremental(
            "Codex",
            "s-grow-out",
            &growing,
            None,
            MAX_BYTES_PER_FILE_PER_TICK,
            None,
            &mut model,
            false,
            JsonlFormat::Codex,
        )
        .unwrap()
        .unwrap();
        grow_store.upsert_tool_calls(&r1).unwrap();
        assert_eq!(g1.byte_offset, start_call.len() as i64);
        // Simulate active write still flushing more bytes without '\n' yet -> Tick 2 waits.
        std::fs::OpenOptions::new()
            .append(true)
            .open(&growing)
            .unwrap()
            .write_all(&vec![b'A'; 4096])
            .unwrap();
        let (r1b, g1b, _) = scan_jsonl_incremental(
            "Codex",
            "s-grow-out",
            &growing,
            Some(&g1),
            MAX_BYTES_PER_FILE_PER_TICK,
            None,
            &mut model,
            false,
            JsonlFormat::Codex,
        )
        .unwrap()
        .unwrap();
        assert!(r1b.is_empty());
        assert_eq!(g1b.byte_offset, start_call.len() as i64);
        assert_eq!(
            fetch_map(&grow_store, "s-grow-out")["call-grow"].status,
            ToolCallStatus::Running
        );

        // Finish writing the oversized output line -> resolves cleanly on the next tick.
        std::fs::OpenOptions::new()
            .append(true)
            .open(&growing)
            .unwrap()
            .write_all(b"\"}}\n")
            .unwrap();
        let (r2, g2, _) = scan_jsonl_incremental(
            "Codex",
            "s-grow-out",
            &growing,
            Some(&g1b),
            MAX_BYTES_PER_FILE_PER_TICK,
            None,
            &mut model,
            false,
            JsonlFormat::Codex,
        )
        .unwrap()
        .unwrap();
        grow_store.upsert_tool_calls(&r2).unwrap();
        assert_eq!(
            g2.byte_offset,
            std::fs::metadata(&growing).unwrap().len() as i64
        );
        let grown = fetch_map(&grow_store, "s-grow-out");
        assert_eq!(grown["call-grow"].status, ToolCallStatus::Completed);
        assert_eq!(grown["call-grow"].duration_ms, Some(500));

        // Permanently truncated oversized output advances past the tail once unchanged across
        // ticks without spinning and without emitting a bogus completion.
        let truncated = dir.path().join("truncated-codex-output.jsonl");
        std::fs::write(&truncated, format!("{start_call}{partial_out}")).unwrap();
        let trunc_len = std::fs::metadata(&truncated).unwrap().len() as i64;
        let (_, t1, _) = scan_jsonl_incremental(
            "Codex",
            "s-trunc-out",
            &truncated,
            None,
            MAX_BYTES_PER_FILE_PER_TICK,
            None,
            &mut model,
            false,
            JsonlFormat::Codex,
        )
        .unwrap()
        .unwrap();
        assert_eq!(t1.byte_offset, start_call.len() as i64);
        let (tr2, t2, _) = scan_jsonl_incremental(
            "Codex",
            "s-trunc-out",
            &truncated,
            Some(&t1),
            MAX_BYTES_PER_FILE_PER_TICK,
            None,
            &mut model,
            false,
            JsonlFormat::Codex,
        )
        .unwrap()
        .unwrap();
        assert!(tr2.is_empty());
        assert_eq!(t2.byte_offset, trunc_len);
        assert!(
            scan_jsonl_incremental(
                "Codex",
                "s-trunc-out",
                &truncated,
                Some(&t2),
                MAX_BYTES_PER_FILE_PER_TICK,
                None,
                &mut model,
                false,
                JsonlFormat::Codex,
            )
            .unwrap()
            .is_none()
        );
    }
}
