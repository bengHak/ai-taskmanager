use aitm::{
    MonitorGroup, Phase, Session, Snapshot,
    ipc::{Request, send},
    tool_calls::redact_summary,
    workspace::sha256_hex,
};
use anyhow::{Context, Result};
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashSet},
    fmt,
};

const HELP: &str =
    "Usage: aitm snapshot [--running-models | --waiting-models | --waiting-sessions] [--json]
Print the full collector snapshot as JSON by default.
  --running-models    Count running sessions by provider and model.
  --waiting-models    Count waiting sessions by provider, model and reason.
  --waiting-sessions  List each waiting session with its provider, model, ID
                      (or private reference) and reason. Search Monitor by ID.
  --json              Print the selected report as JSON.
Each report counts live, unpaused sessions once, as of now. Wait reasons are
approval, input (input or user_input), other, or unreported (including blocked).
Missing models appear as unreported (null in JSON). An empty result reports zero.
An unavailable snapshot exits nonzero without printing counts.";

#[derive(Clone, Copy, PartialEq)]
enum View {
    Running,
    Waiting,
}

pub(super) fn run(args: impl Iterator<Item = String>) -> Result<()> {
    let mut view = None;
    let mut by_session = false;
    let mut json = false;
    for arg in args {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{HELP}");
                return Ok(());
            }
            "--running-models" if view.is_none() => view = Some(View::Running),
            "--waiting-models" if view.is_none() => view = Some(View::Waiting),
            "--waiting-sessions" if view.is_none() => {
                view = Some(View::Waiting);
                by_session = true;
            }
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
    let now = chrono::Utc::now().timestamp_millis();
    if by_session {
        return waiting_sessions(&snapshot, now).print(json);
    }
    let report = summarize(&snapshot, now, view);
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
            let model = model_label(group.model);
            let row = format!("  {}  {}  model={model}", group.sessions, group.provider);
            match group.reasons {
                Some(reasons) => println!("{row}  {reasons}"),
                None => println!("{row}"),
            }
        }
    }
    Ok(())
}

fn model_label(model: Option<&str>) -> String {
    model.map_or_else(|| "unreported".to_owned(), |m| format!("{m:?}"))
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

fn wait_reason(session: &Session) -> &'static str {
    // A blocked agent can supersede an ended run. Only a current
    // Waiting run can supply a reason.
    match session
        .current()
        .filter(|run| run.phase == Phase::Waiting)
        .and_then(|run| run.waiting_reason.as_deref())
        .map(str::trim)
    {
        Some("approval") => "approval",
        Some("input" | "user_input") => "input",
        None | Some("") => "unreported",
        Some(_) => "other",
    }
}

impl Reasons {
    fn record(&mut self, reason: &str) {
        match reason {
            "approval" => self.approval += 1,
            "input" => self.input += 1,
            "unreported" => self.unreported += 1,
            _ => self.other += 1,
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

fn live_sessions(
    snapshot: &Snapshot,
    now: i64,
    view: View,
) -> impl Iterator<Item = (&Session, &str, Option<&str>)> {
    let target = match view {
        View::Running => MonitorGroup::Running,
        View::Waiting => MonitorGroup::NeedsResponse,
    };
    let mut seen = HashSet::new();
    snapshot.sessions.iter().filter_map(move |session| {
        if snapshot.paused.contains(&session.source)
            || session.monitor_group() != target
            || !session.has_live_observer_at(now)
            || !seen.insert((&session.source, &session.id))
        {
            return None;
        }
        let provider = session.browser_site().unwrap_or(&session.source);
        let provider = if safe_label(provider) {
            provider
        } else {
            "Other"
        };
        let model = session.current_model().filter(|m| safe_label(m));
        Some((session, provider, model))
    })
}

fn summarize(snapshot: &Snapshot, now: i64, view: View) -> Report<'_> {
    let mut counts = BTreeMap::new();
    let mut reasons = Reasons::default();
    let mut total = 0;
    for (session, provider, model) in live_sessions(snapshot, now, view) {
        total += 1;
        let group = counts.entry((provider, model)).or_insert_with(|| Group {
            provider,
            model,
            sessions: 0,
            reasons: (view == View::Waiting).then(Reasons::default),
        });
        group.sessions += 1;
        if let Some(group_reasons) = &mut group.reasons {
            let reason = wait_reason(session);
            group_reasons.record(reason);
            reasons.record(reason);
        }
    }
    Report {
        scope: "now",
        totals: match view {
            View::Running => Totals::Running {
                running_sessions: total,
            },
            View::Waiting => Totals::Waiting {
                waiting_sessions: total,
                reasons,
            },
        },
        groups: counts.into_values().collect(),
    }
}

#[derive(Serialize)]
struct WaitingReport<'a> {
    scope: &'static str,
    waiting_sessions: usize,
    sessions: Vec<WaitingSession<'a>>,
}

#[derive(Serialize, PartialEq, Eq, PartialOrd, Ord)]
struct WaitingSession<'a> {
    provider: &'a str,
    model: Option<&'a str>,
    #[serde(flatten)]
    identifier: Identifier<'a>,
    reason: &'static str,
}

#[derive(Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
enum Identifier<'a> {
    SessionId(&'a str),
    SessionRef(String),
}

fn identifier<'a>(session: &'a Session, provider: &str) -> Identifier<'a> {
    let id = session.id.as_str();
    // Only print complete, searchable IDs. Collapsed browser profiles and
    // hidden sources can share the same provider and ID.
    let slug = id.len() <= 32
        && id
            .split('-')
            .all(|part| !part.is_empty() && part.bytes().all(|c| c.is_ascii_alphanumeric()));
    let uuid = id.len() == 36 && uuid::Uuid::try_parse(id).is_ok();
    if session.source == provider && (slug || uuid) && redact_summary(id, 36).as_deref() == Some(id)
    {
        return Identifier::SessionId(id);
    }
    let pair = serde_json::to_string(&(&session.source, id)).expect("string pair serializes");
    Identifier::SessionRef(sha256_hex(&pair)[..24].to_owned())
}

// Keep recognizable credentials and shell syntax out of the session list.
// Check each segment so a model namespace cannot hide a credential prefix.
fn detail_label(label: &str) -> bool {
    label
        .chars()
        .all(|c| c.is_alphanumeric() || " ._-+:/()@·".contains(c))
        && label.split('/').all(|part| {
            !matches!(part, "." | "..") && redact_summary(part, 256).as_deref() == Some(part)
        })
}

fn waiting_sessions(snapshot: &Snapshot, now: i64) -> WaitingReport<'_> {
    let mut sessions: Vec<_> = live_sessions(snapshot, now, View::Waiting)
        .map(|(session, provider, model)| {
            let provider = if detail_label(provider) {
                provider
            } else {
                "Other"
            };
            WaitingSession {
                provider,
                model: model.filter(|m| detail_label(m)),
                identifier: identifier(session, provider),
                reason: wait_reason(session),
            }
        })
        .collect();
    sessions.sort_unstable();
    WaitingReport {
        scope: "now",
        waiting_sessions: sessions.len(),
        sessions,
    }
}

impl WaitingReport<'_> {
    fn print(&self, json: bool) -> Result<()> {
        if json {
            println!("{}", serde_json::to_string_pretty(self)?);
        } else {
            println!("Waiting sessions now: {}", self.waiting_sessions);
            for row in &self.sessions {
                let id = match &row.identifier {
                    Identifier::SessionId(id) => format!("session={id:?}"),
                    Identifier::SessionRef(hash) => format!("ref={hash}"),
                };
                println!(
                    "  {}  model={}  {id}  reason={}",
                    row.provider,
                    model_label(row.model),
                    row.reason
                );
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aitm::AgentState;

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
            if view == View::Waiting {
                let rows = waiting_sessions(&snapshot, 45_001);
                assert_eq!(rows.waiting_sessions, 1);
                assert_eq!(rows.sessions[0].reason, "unreported");
                assert!(waiting_sessions(&snapshot, 45_002).sessions.is_empty());
            }
            snapshot.sessions[0].observers.insert("lost".into(), true);
            assert_eq!(report(&snapshot, 45_002)[field], 1);
        }
    }
}
