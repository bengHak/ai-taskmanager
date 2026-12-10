//! Correlate narrowly recognizable Code Mode wrappers during rollout indexing.

use serde_json::Value;
use std::{
    collections::BTreeMap,
    io::{self, Read, Seek, SeekFrom},
};

use super::parse_timestamp_ms;

const MAX_WRAPPER_SPAN: i64 = 64 * 1024;

#[derive(Default)]
pub(super) struct Scan {
    open: BTreeMap<String, i64>,
    wrapper: Option<Wrapper>,
    pub duplicates: Vec<(String, String)>,
}

struct Wrapper {
    id: String,
    offset: i64,
    started_at: i64,
    command: String,
    completed: Option<Command>,
}

struct Command {
    id: String,
    ended_at: i64,
    exit_code: i64,
    output: String,
}

impl Scan {
    // An output can arrive on a later collector tick or after a restart. Recover the
    // preceding context from a small window without retaining raw commands in SQLite.
    pub fn seed(&mut self, file: &mut (impl Read + Seek), offset: i64) -> io::Result<usize> {
        // An eligible wrapper can start one span before the cursor, and another
        // wrapper could already be open when it starts. Recover both spans.
        let start = (offset - 2 * MAX_WRAPPER_SPAN).max(0);
        file.seek(SeekFrom::Start(start as u64))?;
        let mut bytes = Vec::new();
        file.take((offset - start) as u64).read_to_end(&mut bytes)?;
        let mut position = start;
        for line in bytes.split_inclusive(|&byte| byte == b'\n') {
            if (position != start || start == 0) && line.ends_with(b"\n") {
                self.observe(line, position);
            }
            position += line.len() as i64;
        }
        // Previously consumed output lines only serve to reconstruct the open state.
        self.duplicates.clear();
        Ok(bytes.len())
    }

    pub fn interrupt(&mut self) {
        self.wrapper = None;
    }

    pub fn observe(&mut self, line: &[u8], offset: i64) {
        if line.len() as i64 > MAX_WRAPPER_SPAN {
            self.interrupt();
            return;
        }
        let Ok(text) = std::str::from_utf8(line) else {
            self.interrupt();
            return;
        };
        if text.trim().is_empty() {
            return;
        }
        if self
            .wrapper
            .as_ref()
            .is_some_and(|wrapper| offset + line.len() as i64 - wrapper.offset > MAX_WRAPPER_SPAN)
        {
            self.interrupt();
        }
        if self.wrapper.is_none()
            && !text.contains("\"custom_tool_call\"")
            && (self.open.is_empty() || !text.contains("\"custom_tool_call_output\""))
        {
            return;
        }
        let Ok(record) = serde_json::from_str::<Value>(text) else {
            self.interrupt();
            return;
        };
        let payload = &record["payload"];
        match (record["type"].as_str(), payload["type"].as_str()) {
            (Some("response_item"), Some("custom_tool_call")) => {
                self.interrupt();
                if payload["name"].as_str() != Some("exec") {
                    return;
                }
                let Some(id) = payload["call_id"].as_str().filter(|id| !id.is_empty()) else {
                    return;
                };
                self.open
                    .retain(|_, start| offset - *start < MAX_WRAPPER_SPAN);
                if self.open.is_empty()
                    && let Some(started_at) = parse_timestamp_ms(&record["timestamp"])
                    && let Some(command) = payload["input"].as_str().and_then(literal_command)
                {
                    self.wrapper = Some(Wrapper {
                        id: id.to_owned(),
                        offset,
                        started_at,
                        command,
                        completed: None,
                    });
                }
                self.open.insert(id.to_owned(), offset);
            }
            (Some("response_item"), Some("custom_tool_call_output")) => {
                let id = payload["call_id"].as_str().unwrap_or_default();
                self.open.remove(id);
                if let Some(wrapper) = self.wrapper.take()
                    && let Some(command_id) = wrapper.finish(&record, id)
                {
                    self.duplicates.push((id.to_owned(), command_id));
                }
            }
            (Some("event_msg"), Some("item_completed"))
                if payload["item"]["type"].as_str() == Some("CommandExecution") =>
            {
                if let Some(wrapper) = self.wrapper.as_mut() {
                    if wrapper.completed.is_some() {
                        self.interrupt();
                    } else if let Some(command) = wrapper.match_command(payload) {
                        wrapper.completed = Some(command);
                    } else {
                        self.interrupt();
                    }
                }
            }
            (Some("turn_context" | "compacted"), _)
            | (Some("event_msg"), Some("task_started" | "task_complete" | "turn_aborted"))
            | (
                Some("response_item"),
                Some("function_call" | "function_call_output" | "local_shell_call"),
            ) => {
                self.interrupt();
            }
            _ => {}
        }
    }
}

impl Wrapper {
    fn match_command(&self, event: &Value) -> Option<Command> {
        let item = &event["item"];
        let id = item["id"].as_str()?;
        // Codex generates an independent exec-UUID for each nested call. The
        // CommandExecution item does not carry the enclosing model call ID.
        let nested_id = uuid::Uuid::parse_str(id.strip_prefix("exec-")?).ok()?;
        let started_at = event["started_at_ms"].as_i64()?;
        let ended_at = event["completed_at_ms"].as_i64()?;
        if nested_id.get_version_num() != 4
            || item["source"].as_str() != Some("unified_exec_startup")
            || !matches!(item["status"].as_str(), Some("completed" | "failed"))
            || started_at < self.started_at
            || ended_at < started_at
            || !matches_command(&self.command, &item["command"])
        {
            return None;
        }
        Some(Command {
            id: id.to_owned(),
            ended_at,
            exit_code: item["exit_code"].as_i64()?,
            output: item["aggregated_output"].as_str()?.to_owned(),
        })
    }

    fn finish(self, record: &Value, id: &str) -> Option<String> {
        let command = self.completed?;
        if id != self.id || parse_timestamp_ms(&record["timestamp"])? < command.ended_at {
            return None;
        }
        let [header, body] = record["payload"]["output"].as_array()?.as_slice() else {
            return None;
        };
        if header["type"].as_str() != Some("input_text")
            || body["type"].as_str() != Some("input_text")
            || !header["text"]
                .as_str()?
                .starts_with("Script completed\nWall time ")
        {
            return None;
        }
        let result: Value = serde_json::from_str(body["text"].as_str()?).ok()?;
        (result["session_id"].is_null()
            && result["chunk_id"].as_str().is_some_and(|id| !id.is_empty())
            && result["wall_time_seconds"].is_number()
            && result["exit_code"].as_i64() == Some(command.exit_code)
            && result["output"].as_str() == Some(&command.output))
        .then_some(command.id)
    }
}

fn matches_command(command: &str, argv: &Value) -> bool {
    let Some([shell, flag, script]) = argv.as_array().map(Vec::as_slice) else {
        return false;
    };
    let shell = shell.as_str().and_then(|path| path.rsplit('/').next());
    matches!(shell, Some("bash" | "zsh" | "sh" | "fish" | "dash"))
        && matches!(flag.as_str(), Some("-c" | "-lc"))
        && script.as_str() == Some(command)
}

fn literal_command(input: &str) -> Option<String> {
    let input = input.trim();
    let input = input.strip_suffix(';').unwrap_or(input).trim_end();
    let body = input.strip_prefix("text(")?.strip_suffix(')')?.trim();
    let body = if let Some(body) = body.strip_prefix("JSON.stringify(") {
        body.strip_suffix(')')?.trim()
    } else {
        body
    };
    let body = body
        .strip_prefix("await")?
        .strip_prefix(char::is_whitespace)?;
    let body = body
        .trim()
        .strip_prefix("tools.exec_command(")?
        .strip_suffix(')')?
        .trim();
    let mut body = body.strip_prefix('{')?.strip_suffix('}')?.trim();

    // Recognize only literal arguments. Expressions, spread, computed properties,
    // duplicate keys, and extra statements can do more than run the captured shell.
    let mut fields = BTreeMap::new();
    while !body.is_empty() {
        let (key, rest) = body.split_once(':')?;
        let key = key.trim();
        let key = key
            .strip_prefix('"')
            .and_then(|key| key.strip_suffix('"'))
            .unwrap_or(key);
        let mut tokens = serde_json::Deserializer::from_str(rest.trim_start()).into_iter::<Value>();
        let value = tokens.next()?.ok()?;
        match key {
            "cmd" | "shell" | "workdir" if value.is_string() => {}
            "login" | "tty" if value.is_boolean() => {}
            "yield_time_ms" | "max_output_tokens" if value.is_u64() => {}
            _ => return None,
        }
        if fields.insert(key, value).is_some() {
            return None;
        }
        body = rest.trim_start()[tokens.byte_offset()..].trim_start();
        if !body.is_empty() {
            body = body.strip_prefix(',')?.trim_start();
        }
    }
    fields
        .remove("cmd")?
        .as_str()
        .filter(|cmd| !cmd.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        store::Store,
        tool_calls::{ListQuery, StatsQuery, ToolCallRecord, ToolCallStatus},
        tool_indexer::{
            JsonlFormat, MAX_BYTES_PER_FILE_PER_TICK, ToolIndexer, codex_code_mode_repair_key,
            codex_history_key, scan_jsonl_incremental,
        },
    };
    use serde_json::json;
    use std::{fs::OpenOptions, io::Write, path::Path, sync::Mutex};

    const SHELL_ONLY: &str =
        r#"text(await tools.exec_command({cmd:"/bin/sleep 12",login:false,yield_time_ms:15000}))"#;
    const COMMAND_ID: &str = "exec-00000000-0000-4000-8000-000000000001";
    const OTHER_COMMAND_ID: &str = "exec-00000000-0000-4000-8000-000000000002";

    fn start(id: &str, input: &str) -> Value {
        json!({"timestamp": "2026-12-09T00:00:32.911Z", "type": "response_item", "payload": {
            "type": "custom_tool_call", "name": "exec", "call_id": id, "input": input
        }})
    }

    fn command(id: &str, code: i64) -> Value {
        json!({"type": "event_msg", "payload": {
            "type": "item_completed", "started_at_ms": 1796774433144i64, "completed_at_ms": 1796774445010i64,
            "item": {"type": "CommandExecution", "source": "unified_exec_startup",
                "id": id, "command": ["/bin/zsh", "-c", "/bin/sleep 12"],
                "status": if code == 0 { "completed" } else { "failed" },
                "exit_code": code, "aggregated_output": ""
            }
        }})
    }

    fn output(id: &str, code: i64) -> Value {
        json!({"timestamp": "2026-12-09T00:00:45.035Z", "type": "response_item", "payload": {
            "type": "custom_tool_call_output", "call_id": id, "output": [
                {"type": "input_text", "text": "Script completed\nWall time 12.1 seconds\nOutput:\n"},
                {"type": "input_text", "text": json!({"exit_code": code, "chunk_id": "ab1234",
                    "wall_time_seconds": 11.866, "output": ""
                }).to_string()}
            ]
        }})
    }

    fn append(path: &Path, rows: &[Value]) {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        for row in rows {
            writeln!(file, "{row}").unwrap();
        }
    }

    fn index(db: &Mutex<Store>, path: &Path) -> Vec<ToolCallRecord> {
        ToolIndexer::default().index_jsonl_session(
            db,
            "Codex",
            "fixture",
            path,
            None,
            None,
            false,
            JsonlFormat::Codex,
            false,
        );
        db.lock()
            .unwrap()
            .list_tool_calls(&ListQuery::default(), 0)
            .unwrap()
            .items
    }

    #[test]
    fn deduplicates_across_appends_and_indexer_restarts_with_native_timing_and_outcome() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rollout.jsonl");
        let db = Mutex::new(Store::open(Path::new(":memory:")).unwrap());

        append(&path, &[start("call_one", SHELL_ONLY)]);
        assert_eq!(index(&db, &path)[0].status, ToolCallStatus::Running);
        append(&path, &[command(COMMAND_ID, 0)]);
        assert_eq!(index(&db, &path).len(), 2);
        append(&path, &[output("call_one", 0)]);
        let rows = index(&db, &path);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].call_uid, COMMAND_ID);
        assert_eq!(rows[0].status, ToolCallStatus::Completed);
        assert_eq!(rows[0].duration_ms, Some(11866));
        let stats = db
            .lock()
            .unwrap()
            .tool_call_stats(
                &StatsQuery {
                    include_commands: true,
                    ..Default::default()
                },
                1796774445035,
            )
            .unwrap();
        assert_eq!(stats.commands.unwrap().rows[0].name, "sleep");

        // The same shell text in a separate wrapper represents a distinct execution.
        append(
            &path,
            &[
                start("call_two", SHELL_ONLY),
                command(OTHER_COMMAND_ID, 7),
                output("call_two", 7),
            ],
        );
        let rows = index(&db, &path);
        assert_eq!(rows.len(), 2);
        let failed = rows
            .iter()
            .find(|row| row.call_uid == OTHER_COMMAND_ID)
            .unwrap();
        assert_eq!(failed.status, ToolCallStatus::Failed);
        assert_eq!(failed.duration_ms, Some(11866));
        assert_eq!(failed.error_summary.as_deref(), Some("exit code 7"));
        assert_eq!(index(&db, &path).len(), 2);
    }

    #[test]
    fn preserves_mixed_ambiguous_and_prior_tool_calls() {
        let mut unrelated = start("call_other", SHELL_ONLY);
        unrelated["payload"]["name"] = json!("custom_search");
        let mut mismatched = command(COMMAND_ID, 0);
        mismatched["payload"]["item"]["command"][2] = json!("/bin/sleep 1");
        let mut different_output = command(COMMAND_ID, 0);
        different_output["payload"]["item"]["aggregated_output"] = json!("different result");
        let cases = [
            (
                vec![
                    start(
                        "call_one",
                        &format!("{SHELL_ONLY}; await tools.read_file({{}})"),
                    ),
                    command(COMMAND_ID, 0),
                    output("call_one", 0),
                ],
                2,
            ),
            (
                vec![
                    start("call_one", SHELL_ONLY),
                    start("call_two", SHELL_ONLY),
                    command(COMMAND_ID, 0),
                    command(OTHER_COMMAND_ID, 0),
                    output("call_one", 0),
                    output("call_two", 0),
                ],
                4,
            ),
            (
                vec![
                    start("call_one", SHELL_ONLY),
                    command(COMMAND_ID, 0),
                    command(OTHER_COMMAND_ID, 0),
                    output("call_one", 0),
                ],
                3,
            ),
            (
                vec![
                    start("call_one", SHELL_ONLY),
                    mismatched,
                    output("call_one", 0),
                ],
                2,
            ),
            (
                vec![
                    start("call_one", SHELL_ONLY),
                    command(COMMAND_ID, 0),
                    output("call_one", 1),
                ],
                2,
            ),
            (
                vec![start("call_one", SHELL_ONLY), output("call_one", 0)],
                1,
            ),
            (
                vec![
                    start("call_one", SHELL_ONLY),
                    different_output,
                    output("call_one", 0),
                ],
                2,
            ),
            (
                vec![unrelated, command(COMMAND_ID, 0), output("call_other", 0)],
                2,
            ),
            (
                vec![
                    json!({"type": "response_item", "payload": {"type": "function_call", "name": "exec_command", "call_id": "prior", "arguments": "{\"cmd\":\"/bin/sleep 12\"}"}}),
                    json!({"type": "response_item", "payload": {"type": "function_call_output", "call_id": "prior", "output": "Process exited with code 0"}}),
                    json!({"type": "response_item", "payload": {"type": "local_shell_call", "id": "local", "action": {"command": ["/bin/zsh", "-lc", "/bin/sleep 12"]}}}),
                ],
                2,
            ),
        ];
        let dir = tempfile::tempdir().unwrap();
        for (case, (events, expected)) in cases.into_iter().enumerate() {
            let path = dir.path().join(format!("rollout-{case}.jsonl"));
            append(&path, &events);
            let live_db = Mutex::new(Store::open(Path::new(":memory:")).unwrap());
            let rows = index(&live_db, &path);
            assert_eq!(rows.len(), expected, "case {case}: {rows:?}");

            let mut historical_store = Store::open(Path::new(":memory:")).unwrap();
            let baseline = seed_legacy_index(&mut historical_store, &path);
            let historical_db = Mutex::new(historical_store);
            ToolIndexer::default().repair_codex_code_mode(&historical_db, "fixture", &path);
            assert_eq!(index(&historical_db, &path), baseline, "case {case}");
        }
    }

    fn seed_legacy_index(store: &mut Store, path: &Path) -> Vec<ToolCallRecord> {
        // The default scanner captures both IDs, as it did before the live matcher.
        let (baseline, mut cursor, _) = scan_jsonl_incremental(
            "Codex",
            "fixture",
            path,
            None,
            MAX_BYTES_PER_FILE_PER_TICK * 2,
            None,
            &mut None,
            false,
            JsonlFormat::Codex,
        )
        .unwrap()
        .unwrap();
        assert_eq!(cursor.byte_offset, cursor.file_len);
        store.upsert_tool_calls(&baseline).unwrap();
        store.set_tool_call_index_state(&cursor).unwrap();
        cursor.artifact_path = codex_history_key(&cursor.artifact_path);
        cursor.watermark_int = -1;
        store.set_tool_call_index_state(&cursor).unwrap();
        store
            .list_tool_calls(&ListQuery::default(), 0)
            .unwrap()
            .items
    }

    #[test]
    fn historical_repair_resumes_across_a_chunk_and_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rollout.jsonl");
        let db_path = dir.path().join("events.sqlite3");
        let mut padding = vec![b' '; MAX_BYTES_PER_FILE_PER_TICK - 4096];
        *padding.last_mut().unwrap() = b'\n';
        std::fs::write(&path, padding).unwrap();
        append(
            &path,
            &[start("call_one", SHELL_ONLY), command(COMMAND_ID, 7)],
        );
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        writeln!(file, "{}", " ".repeat(4096)).unwrap();
        drop(file);
        append(&path, &[output("call_one", 7)]);

        let mut store = Store::open(&db_path).unwrap();
        let baseline = seed_legacy_index(&mut store, &path);
        assert_eq!(baseline.len(), 2);
        let key = codex_code_mode_repair_key(&path.to_string_lossy());
        let db = Mutex::new(store);
        let indexer = ToolIndexer::default();
        assert_eq!(
            indexer.repair_codex_code_mode(&db, "fixture", &path),
            MAX_BYTES_PER_FILE_PER_TICK
        );
        assert_eq!(index(&db, &path), baseline);
        let saved = db
            .lock()
            .unwrap()
            .get_tool_call_index_state("Codex", "fixture", &key)
            .unwrap()
            .unwrap();
        assert!(saved.byte_offset > 0 && saved.byte_offset < saved.watermark_int);
        drop(db);

        let db = Mutex::new(Store::open(&db_path).unwrap());
        let indexer = ToolIndexer::default();
        let native = baseline
            .iter()
            .find(|row| row.call_uid == COMMAND_ID)
            .unwrap();
        assert!(indexer.repair_codex_code_mode(&db, "fixture", &path) > 0);
        assert_eq!(index(&db, &path), std::slice::from_ref(native));
        assert_eq!(native.status, ToolCallStatus::Failed);
        assert_eq!(native.duration_ms, Some(11866));
        let stats = db
            .lock()
            .unwrap()
            .tool_call_stats(
                &StatsQuery {
                    include_commands: true,
                    ..Default::default()
                },
                1796774445035,
            )
            .unwrap();
        assert_eq!(stats.commands.unwrap().rows[0].name, "sleep");
        assert_eq!(indexer.repair_codex_code_mode(&db, "fixture", &path), 0);
    }

    #[test]
    fn resumed_matcher_remembers_a_wrapper_open_before_the_candidate() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rollout.jsonl");
        append(&path, &[start("call_first", SHELL_ONLY)]);
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        writeln!(file, "{}", " ".repeat(32 * 1024)).unwrap();
        append(
            &path,
            &[start("call_second", SHELL_ONLY), command(COMMAND_ID, 0)],
        );
        writeln!(file, "{}", " ".repeat(40 * 1024)).unwrap();
        let db = Mutex::new(Store::open(Path::new(":memory:")).unwrap());
        assert_eq!(index(&db, &path).len(), 3);
        append(&path, &[output("call_second", 0), output("call_first", 0)]);
        assert_eq!(index(&db, &path).len(), 3);
    }

    #[test]
    fn applies_during_existing_command_backfill_without_replaying_completed_history() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rollout.jsonl");
        append(
            &path,
            &[
                start("call_one", SHELL_ONLY),
                command(COMMAND_ID, 0),
                output("call_one", 0),
            ],
        );
        let db = Mutex::new(Store::open(Path::new(":memory:")).unwrap());
        let (baseline, cursor, _) = scan_jsonl_incremental(
            "Codex",
            "fixture",
            &path,
            None,
            4096,
            None,
            &mut None,
            false,
            JsonlFormat::Codex,
        )
        .unwrap()
        .unwrap();
        let indexer = ToolIndexer::default();
        {
            let mut store = db.lock().unwrap();
            store.set_tool_call_index_state(&cursor).unwrap();
            let wrappers: Vec<_> = baseline
                .iter()
                .filter(|row| row.call_uid != COMMAND_ID)
                .cloned()
                .collect();
            store.upsert_tool_calls(&wrappers).unwrap();
        }
        assert!(indexer.index_codex_command_history(&db, "fixture", &path, None, false) > 0);
        let rows = index(&db, &path);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].call_uid, COMMAND_ID);

        // Simulate an existing release that already indexed both rows and finished its backfill.
        db.lock().unwrap().upsert_tool_calls(&baseline).unwrap();
        assert_eq!(
            indexer.index_codex_command_history(&db, "fixture", &path, None, false),
            0
        );
        assert_eq!(index(&db, &path).len(), 2);
    }
}
