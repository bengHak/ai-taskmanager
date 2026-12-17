use aitm::{
    MonitorGroup, Phase, Snapshot,
    ipc::{Request, send},
};
use anyhow::{Context, Result};
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashSet},
    fmt,
};

const HELP: &str = "Usage: aitm snapshot [--running-models | --waiting-models] [--json]
Print the full collector snapshot as JSON by default.
  --running-models  Count sessions running now.
  --waiting-models  Count sessions needing a response now. Reasons are approval,
                    input (input or user_input), other, or unreported (including blocked).
  --json            Print the counts as JSON.
Each summary counts live, unpaused sessions once by provider and current model.
Missing models appear as unreported (null in JSON). An empty result reports zero.
An unavailable snapshot exits nonzero without printing counts.";

#[derive(Clone, Copy, PartialEq)]
enum View {
    Running,
    Waiting,
}

pub(super) fn run(args: impl Iterator<Item = String>) -> Result<()> {
    let mut view = None;
    let mut json = false;
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{HELP}");
                return Ok(());
            }
            "--running-models" if view.is_none() => view = Some(View::Running),
            "--waiting-models" if view.is_none() => view = Some(View::Waiting),
            "--json" if !json => json = true,
            _ => anyhow::bail!("{HELP}"),
        }
    }
    let reply = send(Request::Snapshot);
    let Some(view) = view else {
        println!("{}", serde_json::to_string_pretty(&reply?.snapshot)?);
        return Ok(());
    };

    // Keep collector errors (which can include private data) out of the report.
    let snapshot = reply
        .ok()
        .and_then(|reply| reply.snapshot)
        .context(match view {
            View::Running => "Running sessions unavailable. Check the collector with aitm doctor.",
            View::Waiting => "Waiting sessions unavailable. Check the collector with aitm doctor.",
        })?;
    let report = summarize(&snapshot, chrono::Utc::now().timestamp_millis(), view);
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        match report.totals {
            Totals::Running { running_sessions } => {
                println!("Running sessions now: {running_sessions}")
            }
            Totals::Waiting {
                waiting_sessions,
                reasons,
            } => println!("Waiting sessions now: {waiting_sessions}  {reasons}"),
        }
        for group in report.groups {
            let model = group
                .model
                .map_or_else(|| "unreported".to_owned(), |m| format!("{m:?}"));
            let row = format!("  {}  {}  model={model}", group.sessions, group.provider);
            match group.reasons {
                Some(reasons) => println!("{row}  {reasons}"),
                None => println!("{row}"),
            }
        }
    }
    Ok(())
}

#[derive(Serialize)]
struct Report<'a> {
    scope: &'static str,
    #[serde(flatten)]
    totals: Totals,
    groups: Vec<Group<'a>>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Totals {
    Running {
        running_sessions: usize,
    },
    Waiting {
        waiting_sessions: usize,
        reasons: Reasons,
    },
}

#[derive(Serialize)]
struct Group<'a> {
    provider: &'a str,
    model: Option<&'a str>,
    sessions: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasons: Option<Reasons>,
}

#[derive(Default, Serialize)]
struct Reasons {
    approval: usize,
    input: usize,
    other: usize,
    unreported: usize,
}

impl Reasons {
    fn record(&mut self, reason: Option<&str>) {
        match reason {
            Some("approval") => self.approval += 1,
            Some("input" | "user_input") => self.input += 1,
            None | Some("") => self.unreported += 1,
            Some(_) => self.other += 1,
        }
    }
}

impl fmt::Display for Reasons {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "approval={} input={} other={} unreported={}",
            self.approval, self.input, self.other, self.unreported
        )
    }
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

fn summarize(snapshot: &Snapshot, now: i64, view: View) -> Report<'_> {
    let target = match view {
        View::Running => MonitorGroup::Running,
        View::Waiting => MonitorGroup::NeedsResponse,
    };
    let mut seen = HashSet::new();
    let mut counts = BTreeMap::new();
    let mut reasons = Reasons::default();
    for session in &snapshot.sessions {
        if snapshot.paused.contains(&session.source)
            || session.monitor_group() != target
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
        let group = counts.entry((provider, model)).or_insert_with(|| Group {
            provider,
            model,
            sessions: 0,
            reasons: (view == View::Waiting).then(Reasons::default),
        });
        group.sessions += 1;
        if let Some(group_reasons) = &mut group.reasons {
            // A blocked agent can supersede an ended run. Only a current
            // Waiting run can supply a reason.
            let reason = session
                .current()
                .filter(|run| run.phase == Phase::Waiting)
                .and_then(|run| run.waiting_reason.as_deref())
                .map(str::trim);
            group_reasons.record(reason);
            reasons.record(reason);
        }
    }
    Report {
        scope: "now",
        totals: match view {
            View::Running => Totals::Running {
                running_sessions: seen.len(),
            },
            View::Waiting => Totals::Waiting {
                waiting_sessions: seen.len(),
                reasons,
            },
        },
        groups: counts.into_values().collect(),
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
        for (view, state, field) in [
            (View::Running, AgentState::Working, "running_sessions"),
            (View::Waiting, AgentState::Blocked, "waiting_sessions"),
        ] {
            for row in &mut snapshot.sessions {
                row.agent_state = Some(state);
                row.observers.insert("lost".into(), false);
            }
            let report = |snapshot: &Snapshot, now| {
                serde_json::to_value(summarize(snapshot, now, view)).unwrap()
            };
            let live = report(&snapshot, 45_001);
            assert_eq!(live[field], 1);
            assert_eq!(live["groups"][0]["sessions"], 1);
            assert_eq!(report(&snapshot, 45_002)[field], 0);
            snapshot.sessions[0].observers.insert("lost".into(), true);
            assert_eq!(report(&snapshot, 45_002)[field], 1);
        }
    }
}
