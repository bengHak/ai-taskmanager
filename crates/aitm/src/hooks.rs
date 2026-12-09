use crate::*;
use anyhow::{Result, ensure};
use chrono::Utc;
use serde::Deserialize;
use uuid::Uuid;

// Unknown fields (including transcripts and oversized raw bodies) are discarded at stdin.
// `prompt` is kept strictly in memory by the daemon on `UserPromptSubmit` and never enters SQLite.
// `tool_input` is reduced to a strictly allowlisted, secret-redacted 1-line `tool_target_summary`
// before crossing IPC or entering SQLite.
#[derive(Default, Deserialize, serde::Serialize)]
pub struct Hook {
    #[serde(default)]
    pub process: Option<ProcessKey>,
    pub session_id: String,
    pub hook_event_name: String,
    #[serde(default)]
    pub tool_use_id: Option<String>,
    #[serde(default)]
    pub turn_id: Option<String>,
    #[serde(default)]
    pub notification_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_input: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_target_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_command_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_interrupt: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

impl Hook {
    /// Pre-extract redacted 1-line tool target & error summaries and drop raw `tool_input`
    /// so large payloads (e.g. file writes) never cross the IPC socket.
    pub fn sanitize_for_ipc(&mut self) {
        self.tool_command_label = None;
        let project = self.cwd.as_deref();
        if let (Some(raw_name), Some(input)) = (&self.tool_name, &self.tool_input)
            && let Some(clean_name) = tool_calls::sanitize_tool_name(raw_name)
        {
            let (_, category) = tool_calls::classify(&clean_name);
            if tool_calls::commands::captures_command("Claude Code", &clean_name, category) {
                self.tool_command_label = Some(tool_calls::commands::from_input(input));
            }
            if self.tool_target_summary.is_none() {
                self.tool_target_summary =
                    tool_calls::extract_target_summary(&clean_name, category, input, project);
            }
        }
        self.tool_input = None;
        if let Some(raw_err) = self.error.take() {
            self.error = tool_calls::redact_error_summary(&raw_err);
        }
    }
}

/// Extract a normalized `ToolCallRecord` from a Claude Code tool lifecycle hook when applicable.
pub fn extract_tool_call(h: &Hook, s: &Session, now_ms: i64) -> Option<tool_calls::ToolCallRecord> {
    if h.session_id.is_empty() {
        return None;
    }
    let event = h.hook_event_name.as_str();
    if !matches!(
        event,
        "PreToolUse" | "PostToolUse" | "PostToolUseFailure" | "PermissionRequest"
    ) {
        return None;
    }
    let call_uid = h
        .tool_use_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            (event == "PreToolUse" && h.tool_name.is_some())
                .then(|| format!("hook:{now_ms}:{}", Uuid::new_v4().simple()))
        })?;

    let raw_name = h
        .tool_name
        .as_deref()
        .and_then(tool_calls::sanitize_tool_name)
        .unwrap_or_else(|| "tool".into());
    let mut rec = tool_calls::ToolCallRecord::new(
        "Claude Code",
        &h.session_id,
        call_uid.clone(),
        &raw_name,
        tool_calls::ToolCallOrigin::Hook,
    )?;
    rec.provider_call_id = h
        .tool_use_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    rec.run_id = h.turn_id.clone().or_else(|| {
        s.runs
            .iter()
            .max_by_key(|(_, r)| r.at)
            .map(|(id, _)| id.clone())
    });
    rec.model = s.local.as_ref().and_then(|d| d.model.clone());
    rec.subagent = s.parent_id().is_some();

    let project = h
        .cwd
        .as_deref()
        .or_else(|| s.local.as_ref().and_then(|d| d.project.as_deref()));
    rec.target_summary = h
        .tool_target_summary
        .as_deref()
        .and_then(|s| tool_calls::redact_summary(s, tool_calls::MAX_TARGET_SUMMARY_CHARS))
        .or_else(|| {
            h.tool_input.as_ref().and_then(|input| {
                tool_calls::extract_target_summary(&rec.tool_name, rec.category, input, project)
            })
        });

    if let Some(input) = &h.tool_input {
        rec.capture_command_input(input);
    } else {
        rec.command_label = h.tool_command_label.clone();
    }

    match event {
        "PreToolUse" => {
            rec.status = tool_calls::ToolCallStatus::Running;
            rec.started_at = Some(now_ms);
        }
        "PermissionRequest" => {
            rec.status = tool_calls::ToolCallStatus::WaitingApproval;
        }
        "PostToolUse" => {
            rec.status = tool_calls::ToolCallStatus::Completed;
            rec.ended_at = Some(now_ms);
        }
        "PostToolUseFailure" => {
            rec.status = if h.is_interrupt == Some(true) {
                tool_calls::ToolCallStatus::Interrupted
            } else {
                tool_calls::ToolCallStatus::Failed
            };
            rec.ended_at = Some(now_ms);
            rec.error_summary = h
                .error
                .as_deref()
                .and_then(tool_calls::redact_error_summary);
        }
        _ => return None,
    }
    rec.command_failed = match rec.status {
        tool_calls::ToolCallStatus::Failed => Some(true),
        tool_calls::ToolCallStatus::Completed => Some(false),
        _ => None,
    };
    Some(rec)
}

pub fn normalize(h: Hook, s: &Session) -> Result<Vec<Event>> {
    ensure!(!h.session_id.is_empty(), "missing Claude session");
    let id = Uuid::new_v4().to_string();
    let latest = s
        .runs
        .iter()
        .max_by_key(|(_, r)| r.at)
        .map(|(id, _)| id.clone());
    let run = h.turn_id.unwrap_or_else(|| {
        if h.hook_event_name == "UserPromptSubmit" {
            id.clone()
        } else {
            latest.unwrap_or_else(|| id.clone())
        }
    });
    let mut changes = match h.hook_event_name.as_str() {
        "UserPromptSubmit" => vec![Change::Submitted],
        "PreToolUse" => vec![Change::Tool],
        "PostToolUse" | "PostToolUseFailure" => vec![Change::Generating],
        "PermissionRequest" => vec![Change::Waiting {
            reason: "approval".into(),
        }],
        "Notification" if h.notification_type.as_deref() == Some("permission_prompt") => {
            vec![Change::Waiting {
                reason: "approval".into(),
            }]
        }
        "Stop" => vec![
            Change::Ready {
                result_id: run.clone(),
                historical: false,
            },
            Change::Ended {
                outcome: Outcome::Completed,
            },
        ],
        "SessionStart" => vec![Change::Snapshot],
        "SessionEnd" => vec![Change::Lost],
        _ => vec![],
    };
    if let Some(key) = h.process
        && s.process != Some(key)
    {
        changes.insert(0, Change::Bound(key));
    }
    Ok(changes
        .into_iter()
        .enumerate()
        .map(|(index, change)| Event {
            schema_version: 1,
            event_id: format!("{id}-{index}"),
            source_id: "Claude Code".into(),
            observer_id: format!("hook-{}", h.session_id),
            session_id: h.session_id.clone(),
            epoch: 0,
            seq: 0,
            observed_at: Utc::now(),
            request_id: run.clone(),
            run_id: run.clone(),
            call_id: h.tool_use_id.clone().unwrap_or_default(),
            evidence: "hook".into(),
            change,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hook_deserializes_legacy_and_enriched_payloads_and_sanitizes_tool_input() {
        // Legacy payload without tool_name/tool_input still deserializes cleanly.
        let legacy: Hook = serde_json::from_value(json!({
            "session_id": "s-legacy",
            "hook_event_name": "PreToolUse",
            "tool_use_id": "toolu_1"
        }))
        .unwrap();
        assert_eq!(legacy.tool_name, None);
        let rec = extract_tool_call(&legacy, &Session::default(), 1_000).unwrap();
        assert_eq!(rec.call_uid, "toolu_1");
        assert_eq!(rec.tool_name, "tool");
        assert_eq!(rec.status, tool_calls::ToolCallStatus::Running);

        // Enriched payload extracts redacted summary and drops raw tool_input on sanitize_for_ipc.
        let fake_token = format!("{}{}", "sk-ant-", "testfixture1234567890");
        let mut enriched: Hook = serde_json::from_value(json!({
            "session_id": "s-new",
            "hook_event_name": "PreToolUse",
            "tool_use_id": "toolu_2",
            "tool_name": "Bash",
            "tool_input": {
                "command": format!("curl -H \"Authorization: Bearer {fake_token}\" https://api.example.com")
            }
        }))
        .unwrap();
        enriched.sanitize_for_ipc();
        assert!(enriched.tool_input.is_none());
        let target = enriched.tool_target_summary.as_deref().unwrap();
        assert!(target.contains("[REDACTED]"));
        assert!(!target.contains(&fake_token));

        // PostToolUseFailure preserves Generating phase transition while recording Failed status.
        let fail: Hook = serde_json::from_value(json!({
            "session_id": "s-new",
            "hook_event_name": "PostToolUseFailure",
            "tool_use_id": "toolu_2",
            "tool_name": "Bash",
            "error": "Command failed with exit code 101"
        }))
        .unwrap();
        let rec = extract_tool_call(&fail, &Session::default(), 2_500).unwrap();
        assert_eq!(rec.status, tool_calls::ToolCallStatus::Failed);
        assert_eq!(rec.ended_at, Some(2_500));
        assert_eq!(
            rec.error_summary.as_deref(),
            Some("Command failed with exit code 101")
        );
        let events = normalize(fail, &Session::default()).unwrap();
        assert_eq!(events.len(), 1);
        assert!(matches!(events[0].change, Change::Generating));
    }
}
