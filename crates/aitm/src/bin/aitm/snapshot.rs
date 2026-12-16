use aitm::{
    MonitorGroup, Snapshot,
    ipc::{Request, send},
};
use anyhow::{Context, Result};
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};

const HELP: &str = "Usage: aitm snapshot [--running-models] [--json]
Print the full collector snapshot as JSON by default.
  --running-models  Count sessions running now by provider and current model.
  --json            Print the counts as JSON. An unreported model is null.
An unavailable snapshot exits nonzero without printing counts.";

pub(super) fn run(args: impl Iterator<Item = String>) -> Result<()> {
    let mut running_models = false;
    let mut json = false;
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{HELP}");
                return Ok(());
            }
            "--running-models" if !running_models => running_models = true,
            "--json" if !json => json = true,
            _ => anyhow::bail!("{HELP}"),
        }
    }
    let reply = send(Request::Snapshot);
    if !running_models {
        println!("{}", serde_json::to_string_pretty(&reply?.snapshot)?);
        return Ok(());
    }

    // Keep collector errors (which can include private data) out of the report.
    let snapshot = reply
        .ok()
        .and_then(|reply| reply.snapshot)
        .context("Running sessions unavailable. Check the collector with aitm doctor.")?;
    let report = summarize(&snapshot, chrono::Utc::now().timestamp_millis());
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("Running sessions now: {}", report.running_sessions);
        for group in report.groups {
            let model = group
                .model
                .map_or_else(|| "unreported".to_owned(), |m| format!("{m:?}"));
            println!("  {}  {}  model={model}", group.sessions, group.provider);
        }
    }
    Ok(())
}

#[derive(Serialize)]
struct Report<'a> {
    scope: &'static str,
    running_sessions: usize,
    groups: Vec<Group<'a>>,
}

#[derive(Serialize)]
struct Group<'a> {
    provider: &'a str,
    model: Option<&'a str>,
    sessions: usize,
}

// Labels can come from external clients. Allow provider/model slugs, but keep
// local paths, terminal escapes and direction overrides out of both formats.
fn safe_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 256
        && !label.contains(['\\', '\u{2028}', '\u{2029}'])
        && !label.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        && !label.contains(":/")
        && !label.split_whitespace().any(|part| {
            part.starts_with(['/', '~']) || part.starts_with("./") || part.starts_with("../")
        })
}

fn summarize(snapshot: &Snapshot, now: i64) -> Report<'_> {
    let mut seen = HashSet::new();
    let mut counts = BTreeMap::new();
    for session in &snapshot.sessions {
        if snapshot.paused.contains(&session.source)
            || session.monitor_group() != MonitorGroup::Running
            || !session.has_live_observer_at(now)
            || !seen.insert((&session.source, &session.id))
        {
            continue;
        }
        let provider = session.browser_site().unwrap_or(&session.source);
        let provider = if safe_label(provider) {
            provider
        } else {
            "Other"
        };
        let model = session.current_model().filter(|m| safe_label(m));
        *counts.entry((provider, model)).or_default() += 1;
    }
    Report {
        scope: "now",
        running_sessions: seen.len(),
        groups: counts
            .into_iter()
            .map(|((provider, model), sessions)| Group {
                provider,
                model,
                sessions,
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aitm::{AgentState, Session};

    #[test]
    fn counts_unique_sessions_with_a_live_observer_at_the_snapshot_time() {
        let session = Session {
            source: "Codex".into(),
            id: "one".into(),
            agent_state: Some(AgentState::Working),
            observers: [("local-discovery".into(), true), ("lost".into(), false)].into(),
            observed: [("local-discovery".into(), 1), ("lost".into(), 45_000)].into(),
            ..Session::default()
        };
        let mut snapshot = Snapshot {
            sessions: vec![session.clone(), session],
            ..Snapshot::default()
        };
        let report = summarize(&snapshot, 45_001);
        assert_eq!(report.running_sessions, 1);
        assert_eq!(report.groups[0].sessions, 1);
        assert_eq!(summarize(&snapshot, 45_002).running_sessions, 0);
        snapshot.sessions[0].observers.insert("lost".into(), true);
        assert_eq!(summarize(&snapshot, 45_002).running_sessions, 1);
    }
}
