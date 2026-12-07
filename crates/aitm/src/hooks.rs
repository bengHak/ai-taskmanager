use crate::*;
use anyhow::{Result, ensure};
use chrono::Utc;
use serde::Deserialize;
use uuid::Uuid;

// Unknown fields (including transcripts and tool arguments) are discarded at stdin.
// `prompt` is kept strictly in memory by the daemon on `UserPromptSubmit` and never enters SQLite.
#[derive(Deserialize, serde::Serialize)]
pub struct Hook {
    #[serde(default)]
    pub process: Option<ProcessKey>,
    pub session_id: String,
    pub hook_event_name: String,
    pub tool_use_id: Option<String>,
    pub turn_id: Option<String>,
    pub notification_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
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
