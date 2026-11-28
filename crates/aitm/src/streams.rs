//! Read structured output on stdin. Never forward model text or tool arguments.
use crate::{
    ipc::{Request, send},
    *,
};
use anyhow::{Result, ensure};
use serde_json::Value;
use std::{io::BufRead, time::Instant};
use uuid::Uuid;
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
                evidence: "구조화 이벤트".into(),
                change,
            }),
        })?;
        Ok(())
    }
    fn finish(&mut self, success: bool) -> Result<()> {
        if success {
            self.emit(
                Change::Ready {
                    result_id: self.run.clone(),
                    historical: false,
                },
                "",
            )?;
        }
        self.emit(
            Change::Ended {
                outcome: if success {
                    Outcome::Completed
                } else {
                    Outcome::Failed
                },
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
                if row.get("error").is_some() {
                    producer.finish(false)?;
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
                producer.finish(true)?;
                ended = true;
                break;
            }
            match row["type"].as_str() {
                Some("item.started") if row["item"]["type"] == "command_execution" => {
                    producer.emit(Change::Tool, row["item"]["id"].as_str().unwrap_or(""))?
                }
                Some("item.completed") => {
                    producer.emit(Change::Generating, row["item"]["id"].as_str().unwrap_or(""))?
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
                    producer.finish(true)?;
                    ended = true;
                    break;
                }
                Some("turn.failed") => {
                    producer.finish(false)?;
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
