//! Read structured output on stdin. Never forward model text or tool arguments.
use crate::{
    ipc::{Request, send},
    *,
};
use anyhow::{Result, ensure};
use serde_json::Value;
use std::{io::BufRead, time::Instant};
use uuid::Uuid;

pub(crate) const STREAM_EVIDENCE: &str = "구조화 이벤트";

struct Producer {
    source: String,
    session: String,
    run: String,
    seq: i64,
    started: Instant,
}
impl Producer {
    fn new(source: &str, session: String) -> Self {
        Self {
            source: source.into(),
            session,
            run: Uuid::new_v4().to_string(),
            seq: 0,
            started: Instant::now(),
        }
    }
    fn emit(&mut self, change: Change, call: &str) -> Result<()> {
        self.emit_with_evidence(change, call, STREAM_EVIDENCE)
    }
    fn emit_with_evidence(&mut self, change: Change, call: &str, evidence: &str) -> Result<()> {
        self.seq += 1;
        send(Request::Ingest {
            event: Box::new(Event {
                schema_version: 1,
                event_id: format!("{}-{}", self.run, self.seq),
                source_id: self.source.clone(),
                session_id: self.session.clone(),
                observer_id: self.run.clone(),
                epoch: 0,
                seq: self.seq,
                observed_at: chrono::Utc::now(),
                request_id: self.run.clone(),
                run_id: self.run.clone(),
                call_id: call.into(),
                evidence: evidence.into(),
                change,
            }),
        })?;
        Ok(())
    }
    fn fail(&mut self, row: &Value) -> Result<()> {
        // Persist only allowlisted error categories. Provider messages can
        // contain prompts, credentials, file names, or tool output.
        let evidence = match row.pointer("/error/code").and_then(Value::as_str) {
            Some("rate_limit_exceeded") => "rate_limit_exceeded",
            Some("insufficient_quota") => "insufficient_quota",
            Some("context_length_exceeded") => "context_length_exceeded",
            Some("invalid_api_key") => "invalid_api_key",
            Some("model_not_found") => "model_not_found",
            Some("server_error") => "server_error",
            _ => STREAM_EVIDENCE,
        };
        self.emit_with_evidence(
            Change::Ended {
                outcome: Outcome::Failed,
            },
            "",
            evidence,
        )
    }
    fn complete(&mut self) -> Result<()> {
        self.emit(
            Change::Ready {
                result_id: self.run.clone(),
                historical: false,
            },
            "",
        )?;
        self.emit(
            Change::Ended {
                outcome: Outcome::Completed,
            },
            "",
        )
    }
}
pub fn ingest_stream(source: &str, session: String, reader: impl BufRead) -> Result<()> {
    let mut producer = Producer::new(source, session);
    let mut started = false;
    let mut ended = false;
    let mut text = String::new();
    let mut last_count = 0;
    let mut last_sample = Instant::now();
    let result = (|| -> Result<()> {
        for line in reader.lines() {
            let row: Value = serde_json::from_str(&line?)?;
            if source == "Codex"
                && row["type"] == "thread.started"
                && let Some(id) = row["thread_id"].as_str()
            {
                producer.session = id.to_owned();
                continue;
            }
            if !started {
                producer.emit(Change::Generating, "")?;
                started = true;
            }
            if source == "Ollama" {
                if row.get("error").is_some_and(|v| !v.is_null()) {
                    producer.fail(&row)?;
                    ended = true;
                    break;
                }
                if let Some(chunk) = row["response"]
                    .as_str()
                    .or_else(|| row["message"]["content"].as_str())
                {
                    text.push_str(chunk);
                }
                if !text.is_empty()
                    && (last_sample.elapsed().as_millis() >= 250 || row["done"] == true)
                {
                    let count = tiktoken_rs::cl100k_base_singleton().count_ordinary(&text);
                    let delta = count.saturating_sub(last_count);
                    if delta > 0 {
                        producer.emit(
                            Change::Metrics {
                                tokens: delta.try_into()?,
                                estimated: true,
                                context: None,
                                limit: None,
                                input_total: None,
                                output_total: None,
                                engine_tps: None,
                                response_tps: None,
                            },
                            "model",
                        )?;
                        last_count = count;
                    }
                    last_sample = Instant::now();
                }
                if row["done"] != true {
                    continue;
                }
                let input = row["prompt_eval_count"].as_u64();
                let out = row["eval_count"].as_u64();
                let rate = |duration: &str| -> Option<f64> {
                    let ns = row[duration].as_u64()?;
                    if ns == 0 {
                        return None;
                    }
                    Some(out? as f64 * 1e9 / ns as f64)
                };
                producer.emit(
                    Change::Metrics {
                        tokens: 0,
                        estimated: false,
                        context: input,
                        limit: None,
                        input_total: input,
                        output_total: out,
                        engine_tps: rate("eval_duration"),
                        response_tps: rate("total_duration"),
                    },
                    "model",
                )?;
                producer.complete()?;
                ended = true;
                break;
            }
            match row["type"].as_str() {
                Some("item.started") => {
                    let item = &row["item"];
                    let item_type = item["type"].as_str().unwrap_or("");
                    if matches!(
                        item_type,
                        "command_execution" | "mcp_tool_call" | "file_change" | "web_search"
                    ) {
                        let call_id = item["id"].as_str().unwrap_or("");
                        producer.emit(Change::Tool, call_id)?;
                        if let Some(rec) = stream_tool_call(
                            source,
                            &producer.session,
                            &producer.run,
                            producer.seq,
                            item,
                            true,
                        ) {
                            let _ = send(Request::RecordToolCalls { records: vec![rec] });
                        }
                    }
                }
                Some("item.completed") => {
                    let item = &row["item"];
                    let item_type = item["type"].as_str().unwrap_or("");
                    producer.emit(Change::Generating, item["id"].as_str().unwrap_or(""))?;
                    if matches!(
                        item_type,
                        "command_execution" | "mcp_tool_call" | "file_change" | "web_search"
                    ) && let Some(rec) = stream_tool_call(
                        source,
                        &producer.session,
                        &producer.run,
                        producer.seq,
                        item,
                        false,
                    ) {
                        let _ = send(Request::RecordToolCalls { records: vec![rec] });
                    }
                }
                Some("turn.completed") => {
                    let u = &row["usage"];
                    let out = u["output_tokens"].as_u64();
                    let elapsed = producer.started.elapsed().as_secs_f64();
                    producer.emit(
                        Change::Metrics {
                            tokens: 0,
                            estimated: false,
                            context: None,
                            limit: None,
                            input_total: u["input_tokens"].as_u64(),
                            output_total: out,
                            engine_tps: None,
                            response_tps: out.filter(|_| elapsed > 0.).map(|n| n as f64 / elapsed),
                        },
                        "model",
                    )?;
                    producer.complete()?;
                    ended = true;
                    break;
                }
                Some("turn.failed") => {
                    producer.fail(&row)?;
                    ended = true;
                    break;
                }
                _ => {}
            }
        }
        ensure!(ended, "stream ended without a terminal event");
        Ok(())
    })();
    if started && !ended {
        producer.emit(Change::Lost, "")?;
    }
    result
}

fn stream_tool_call(
    source: &str,
    session_id: &str,
    run_id: &str,
    seq: i64,
    item: &Value,
    started: bool,
) -> Option<tool_calls::ToolCallRecord> {
    let item_type = item["type"].as_str()?;
    let call_id = item["id"].as_str().map(str::trim).filter(|s| !s.is_empty());
    let call_uid = call_id
        .map(str::to_owned)
        .unwrap_or_else(|| format!("stream:{run_id}:{seq}"));
    let raw_name = match item_type {
        "mcp_tool_call" => {
            let server = item["server"].as_str().unwrap_or("");
            let tool = item["tool"].as_str().unwrap_or("");
            match (server.is_empty(), tool.is_empty()) {
                (false, false) => format!("mcp__{server}__{tool}"),
                (true, false) => tool.to_owned(),
                _ => "mcp_tool_call".to_owned(),
            }
        }
        other => other.to_owned(),
    };
    let mut rec = tool_calls::ToolCallRecord::new(
        source,
        session_id,
        call_uid,
        &raw_name,
        tool_calls::ToolCallOrigin::Stream,
    )?;
    rec.provider_call_id = call_id.map(str::to_owned);
    rec.seq = seq;
    rec.run_id = Some(run_id.to_owned());

    let now_ms = chrono::Utc::now().timestamp_millis();
    if started {
        rec.status = tool_calls::ToolCallStatus::Running;
        rec.started_at = Some(now_ms);
    } else {
        rec.ended_at = Some(now_ms);
        let exit_failed = item["exit_code"].as_i64().is_some_and(|code| code != 0);
        let status_failed = matches!(item["status"].as_str(), Some("failed" | "error"));
        let has_error = item.get("error").is_some_and(|v| !v.is_null());
        if item_type == "command_execution" {
            rec.command_failed = item["exit_code"].as_i64().map(|code| code != 0);
            if status_failed || has_error {
                rec.command_failed = Some(true);
            }
        }
        if exit_failed || status_failed || has_error {
            rec.status = tool_calls::ToolCallStatus::Failed;
            rec.error_summary = item["error"]
                .as_str()
                .and_then(tool_calls::redact_error_summary)
                .or_else(|| item["exit_code"].as_i64().map(|c| format!("exit code {c}")));
        } else {
            rec.status = tool_calls::ToolCallStatus::Completed;
        }
    }

    if item_type == "command_execution" {
        rec.capture_command(&item["command"]);
    }
    rec.target_summary = match item_type {
        "command_execution" => item["command"]
            .as_str()
            .and_then(|c| c.lines().map(str::trim).find(|l| !l.is_empty()))
            .and_then(|l| tool_calls::redact_summary(l, tool_calls::MAX_TARGET_SUMMARY_CHARS)),
        "file_change" => item["changes"].as_array().and_then(|arr| {
            let paths: Vec<&str> = arr
                .iter()
                .filter_map(|c| c["path"].as_str())
                .take(3)
                .collect();
            (!paths.is_empty())
                .then(|| paths.join(", "))
                .and_then(|s| tool_calls::redact_summary(&s, tool_calls::MAX_TARGET_SUMMARY_CHARS))
        }),
        "web_search" => item["query"]
            .as_str()
            .and_then(|q| tool_calls::redact_summary(q, tool_calls::MAX_TARGET_SUMMARY_CHARS)),
        "mcp_tool_call" => item.get("arguments").and_then(|args| {
            tool_calls::extract_target_summary(&rec.tool_name, rec.category, args, None)
        }),
        _ => None,
    };
    Some(rec)
}
