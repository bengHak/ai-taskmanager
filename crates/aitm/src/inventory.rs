//! Read only structured lifecycle metadata from local CLI inventories.
use crate::{
    AgentState,
    ipc::{Request, send},
};
use anyhow::{Context, Result, ensure};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    process::Command,
    thread,
    time::Duration,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Inventory {
    pub source: String,
    pub observer: String,
    pub service: String,
    pub evidence: String,
    pub epoch: i64,
    pub complete: bool,
    pub rows: Option<Vec<InventoryRow>>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InventoryRow {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orca_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<crate::telemetry::LocalDetails>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub id: String,
    pub state: Option<AgentState>,
    pub active_runs: Option<BTreeSet<String>>,
}

pub fn openclaw() -> Result<()> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Listing {
        sessions: Vec<Row>,
        #[serde(default)]
        has_more: bool,
        next_offset: Option<usize>,
        total_count: Option<usize>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Row {
        session_id: Option<String>,
        key: String,
        active_run_ids: Option<BTreeSet<String>>,
    }
    poll(
        "OpenClaw",
        "gateway",
        "OpenClaw Gateway",
        "Gateway sessions.list",
        || {
            let mut offset = 0;
            let mut sessions = BTreeMap::new();
            loop {
                let params = serde_json::json!({"limit":256,"offset":offset,"includeLastMessage":false,"includeDerivedTitles":false});
                let mut cmd = Command::new("openclaw");
                cmd.args([
                    "gateway",
                    "call",
                    "sessions.list",
                    "--json",
                    "--timeout",
                    "4000",
                    "--params",
                    &params.to_string(),
                ]);
                let page: Listing = query(&mut cmd)?;
                for row in page.sessions {
                    let id = row.session_id.unwrap_or(row.key);
                    sessions.insert(
                        id.clone(),
                        InventoryRow {
                            orca_id: None,
                            label: None,
                            details: None,
                            id,
                            state: None,
                            active_runs: row.active_run_ids,
                        },
                    );
                }
                if !page.has_more {
                    let complete = page.total_count.is_none_or(|n| n == sessions.len());
                    return Ok((sessions.into_values().collect(), complete));
                }
                offset = page
                    .next_offset
                    .filter(|next| *next > offset)
                    .context("invalid Gateway pagination cursor")?;
            }
        },
    )
}

pub fn orca(worktree: Option<String>) -> Result<()> {
    #[derive(Deserialize)]
    struct Response {
        result: Listing,
    }
    #[derive(Deserialize)]
    struct Listing {
        agents: Vec<Row>,
        truncated: bool,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Row {
        orca_session_id: Option<String>,
        updated_at: Option<i64>,
        state: Option<AgentState>,
    }
    let executable = std::env::var_os("ORCA_CLI_COMMAND").unwrap_or_else(|| "orca".into());
    let observer = worktree
        .as_ref()
        .map_or_else(|| "agent-list".into(), |w| format!("agent-list/{w}"));
    let service = worktree
        .as_ref()
        .map_or_else(|| "Orca".into(), |w| format!("Orca · {w}"));
    poll("Orca", &observer, &service, "Orca agent list", || {
        let mut cmd = Command::new(&executable);
        cmd.args(["agent", "list", "--environment", "local", "--json"]);
        if let Some(scope) = &worktree {
            cmd.args(["--worktree", scope]);
        }
        let listing = query::<Response>(&mut cmd)?.result;
        let rows = listing
            .agents
            .into_iter()
            .filter_map(|r| {
                Some(InventoryRow {
                    orca_id: None,
                    label: None,
                    details: r.updated_at.map(|at| crate::telemetry::LocalDetails {
                        activity_at: Some(at),
                        ..Default::default()
                    }),
                    id: r.orca_session_id?,
                    state: r.state,
                    active_runs: None,
                })
            })
            .collect();
        Ok((rows, !listing.truncated))
    })
}

fn query<T: serde::de::DeserializeOwned>(cmd: &mut Command) -> Result<T> {
    let output = cmd.output().context("could not start source CLI")?;
    ensure!(output.status.success(), "CLI exited with {}", output.status);
    Ok(serde_json::from_slice(&output.stdout)?)
}
fn poll(
    source: &str,
    observer: &str,
    service: &str,
    evidence: &str,
    mut query: impl FnMut() -> Result<(Vec<InventoryRow>, bool)>,
) -> Result<()> {
    let epoch = Utc::now().timestamp_millis();
    loop {
        let (rows, complete) = match query() {
            Ok((rows, complete)) => (Some(rows), complete),
            Err(e) => {
                eprintln!("{service}: {e}");
                (None, false)
            }
        };
        let report = Inventory {
            source: source.into(),
            observer: observer.into(),
            service: service.into(),
            evidence: evidence.into(),
            epoch,
            complete,
            rows,
        };
        if let Err(e) = send(Request::Inventory {
            report: Box::new(report),
        }) {
            eprintln!("collector: {e}");
        }
        thread::sleep(Duration::from_secs(5));
    }
}
