use anyhow::{Result, ensure};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(schemars::JsonSchema, Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    #[schemars(range(min = 1, max = 1))]
    pub schema_version: u8,
    #[schemars(length(min = 1, max = 256))]
    pub event_id: String,
    #[schemars(length(min = 1, max = 256))]
    pub source_id: String,
    #[schemars(length(min = 1, max = 256))]
    pub session_id: String,
    #[schemars(length(min = 1, max = 256))]
    pub observer_id: String,
    #[schemars(range(min = 0))]
    pub epoch: i64,
    #[schemars(range(min = 0))]
    pub seq: i64,
    pub observed_at: DateTime<Utc>,
    #[serde(default)]
    pub request_id: String,
    #[serde(default)]
    pub run_id: String,
    #[serde(default)]
    pub call_id: String,
    #[schemars(length(min = 1, max = 256))]
    pub evidence: String,
    #[serde(flatten)]
    pub change: Change,
}
#[derive(schemars::JsonSchema, Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", content = "payload")]
pub enum Change {
    #[serde(rename = "process.bound")]
    Bound(ProcessKey),
    #[serde(rename = "span.observed")]
    Span(Span),
    #[serde(rename = "run.active")]
    Active,
    #[serde(rename = "run.inactive")]
    Inactive,
    #[serde(rename = "request.submitted")]
    Submitted,
    #[serde(rename = "generation.started")]
    Generating,
    #[serde(rename = "tool.started")]
    Tool,
    #[serde(rename = "input.required")]
    Waiting { reason: String },
    #[serde(rename = "response.ready")]
    Ready {
        result_id: String,
        #[serde(default)]
        historical: bool,
    },
    #[serde(rename = "run.ended")]
    Ended { outcome: Outcome },
    #[serde(rename = "observer.snapshot")]
    Snapshot,
    #[serde(rename = "agent.state")]
    AgentState { state: AgentState },
    #[serde(rename = "observer.turn_snapshot")]
    TurnSnapshot(BrowserTurn),
    #[serde(rename = "observer.heartbeat")]
    Heartbeat,
    #[serde(rename = "observer.lost")]
    Lost,
    #[serde(rename = "metrics.received")]
    Metrics {
        #[serde(default)]
        tokens: u32,
        #[serde(default)]
        estimated: bool,
        context: Option<u64>,
        limit: Option<u64>,
        input_total: Option<u64>,
        output_total: Option<u64>,
        engine_tps: Option<f64>,
        response_tps: Option<f64>,
    },
}
#[derive(schemars::JsonSchema, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    Working,
    Blocked,
    Waiting,
    Done,
    #[serde(other)]
    Unknown,
}
impl AgentState {
    pub fn phase(self) -> Phase {
        match self {
            Self::Working => Phase::Active,
            Self::Blocked => Phase::Blocked,
            Self::Waiting => Phase::AgentWaiting,
            Self::Done => Phase::Inactive,
            Self::Unknown => Phase::Discovered,
        }
    }
}
#[derive(schemars::JsonSchema, Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum BrowserTurn {
    Submitted {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        viewed: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    Generating {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        viewed: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    Ready {
        result_id: String,
        historical: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        viewed: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
}
impl BrowserTurn {
    fn viewed(&self) -> Option<bool> {
        match self {
            Self::Submitted { viewed, .. }
            | Self::Generating { viewed, .. }
            | Self::Ready { viewed, .. } => *viewed,
        }
    }
    fn title(&self) -> Option<&str> {
        match self {
            Self::Submitted { title, .. }
            | Self::Generating { title, .. }
            | Self::Ready { title, .. } => title.as_deref(),
        }
    }
}
#[derive(schemars::JsonSchema, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Completed,
    Failed,
    Interrupted,
}
#[derive(
    schemars::JsonSchema, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default,
)]
pub enum Phase {
    #[default]
    Discovered,
    AgentWaiting,
    Blocked,
    Active,
    Inactive,
    Submitted,
    Generating,
    Tool,
    Waiting,
    Ready,
    Completed,
    Failed,
    Interrupted,
    Gap,
}
impl Phase {
    pub(crate) fn from_outcome(outcome: Outcome) -> Self {
        match outcome {
            Outcome::Completed => Self::Completed,
            Outcome::Failed => Self::Failed,
            Outcome::Interrupted => Self::Interrupted,
        }
    }
    fn work_in_progress(self) -> bool {
        matches!(
            self,
            Self::Active
                | Self::Submitted
                | Self::Generating
                | Self::Tool
                | Self::Waiting
                | Self::Blocked
        )
    }
    pub fn label(self) -> &'static str {
        self.label_for(crate::locale::current())
    }
    pub fn label_for(self, locale: crate::locale::Locale) -> &'static str {
        use crate::locale::{CoreMsg, core_tr_for};
        let msg = match self {
            Self::Active => CoreMsg::PhaseActive,
            Self::Inactive => CoreMsg::PhaseInactive,
            Self::AgentWaiting => CoreMsg::PhaseAgentWaiting,
            Self::Blocked => CoreMsg::PhaseBlocked,
            Self::Discovered => CoreMsg::PhaseDiscovered,
            Self::Submitted => CoreMsg::PhaseSubmitted,
            Self::Generating => CoreMsg::PhaseGenerating,
            Self::Tool => CoreMsg::PhaseTool,
            Self::Waiting => CoreMsg::PhaseWaiting,
            Self::Ready => CoreMsg::PhaseReady,
            Self::Completed => CoreMsg::PhaseCompleted,
            Self::Failed => CoreMsg::PhaseFailed,
            Self::Interrupted => CoreMsg::PhaseInterrupted,
            Self::Gap => CoreMsg::PhaseGap,
        };
        core_tr_for(locale, msg)
    }
    pub fn ended(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Interrupted | Self::Inactive
        )
    }
    pub fn settled(self) -> bool {
        self.ended() || self == Self::Ready
    }
}
impl Event {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.schema_version == 1 && self.seq >= 0 && self.epoch >= 0,
            "unsupported envelope"
        );
        for s in [
            &self.event_id,
            &self.source_id,
            &self.session_id,
            &self.observer_id,
            &self.evidence,
        ] {
            ensure!(!s.is_empty() && s.len() <= 256, "invalid identifier");
        }
        if !matches!(
            self.change,
            Change::Heartbeat
                | Change::Snapshot
                | Change::Lost
                | Change::Bound(_)
                | Change::AgentState { .. }
        ) {
            ensure!(
                !self.run_id.is_empty() && !self.request_id.is_empty(),
                "missing run or request"
            );
        }
        if let Change::Span(span) = &self.change {
            ensure!(
                !self.call_id.is_empty()
                    && !span.name.is_empty()
                    && span.name.len() <= 160
                    && span.parents.len() <= 64
                    && span.end.is_none_or(|end| end >= span.start),
                "invalid observed span"
            );
        }
        if let Change::TurnSnapshot(turn) = &self.change
            && let Some(title) = turn.title()
        {
            ensure!(
                !title.trim().is_empty()
                    && title.chars().count() <= 120
                    && !title.chars().any(char::is_control),
                "invalid browser conversation title"
            );
        }
        if let Change::Ready { result_id, .. }
        | Change::TurnSnapshot(BrowserTurn::Ready { result_id, .. }) = &self.change
        {
            ensure!(!result_id.is_empty(), "missing result id");
        }
        Ok(())
    }
}
#[derive(schemars::JsonSchema, Debug, Clone, Serialize, Deserialize)]
pub struct Span {
    pub name: String,
    #[serde(default)]
    pub parents: Vec<String>,
    pub start: i64,
    pub end: Option<i64>,
    pub phase: Phase,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Run {
    #[serde(default)]
    pub spans: BTreeMap<String, Span>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_reason: Option<String>,
    pub request: String,
    pub phase: Phase,
    pub at: i64,
    pub calls: BTreeMap<String, Phase>,
    pub samples: Vec<Sample>,
    pub context: Option<u64>,
    pub limit: Option<u64>,
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub rates: BTreeMap<String, Rate>,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Rate {
    pub engine: Option<f64>,
    pub completed: Option<f64>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sample {
    pub at: i64,
    pub tokens: u32,
    pub estimated: bool,
    pub call: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Mark {
    pub at: i64,
    pub phase: Phase,
    pub run: String,
    pub call: String,
    pub evidence: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResultObservation {
    /// None for legacy observations and clients without foreground evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_visited: Option<bool>,
    pub at: i64,
    pub evidence: String,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueKind {
    ObservationLost,
    Failed,
}
impl IssueKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::ObservationLost => "observation_lost",
            Self::Failed => "failed",
        }
    }
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value {
            "observation_lost" => Some(Self::ObservationLost),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueMarker {
    pub kind: IssueKind,
    pub mark_count: usize,
    pub at: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub run_id: String,
    #[serde(default)]
    pub last_observed: i64,
}
/// Case-insensitive substring check where `lowercase_needle` is already lowercased.
/// Avoids heap allocations when both inputs are ASCII.
pub fn contains_lowercase(haystack: &str, lowercase_needle: &str) -> bool {
    if lowercase_needle.is_empty() {
        return true;
    }
    if haystack.is_ascii() && lowercase_needle.is_ascii() {
        let h = haystack.as_bytes();
        let n = lowercase_needle.as_bytes();
        if n.len() > h.len() {
            return false;
        }
        let first = n[0];
        let limit = h.len() - n.len();
        let mut i = 0;
        while i <= limit {
            if h[i].to_ascii_lowercase() == first && h[i..i + n.len()].eq_ignore_ascii_case(n) {
                return true;
            }
            i += 1;
        }
        return false;
    }
    haystack.to_lowercase().contains(lowercase_needle)
}

/// Monitor assigns one group per session, even when several runs overlap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonitorGroup {
    NeedsResponse,
    Running,
    Unread,
    Issue,
    Idle,
}

pub const OBSERVER_LEASE_MS: i64 = 45_000;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Session {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local: Option<crate::telemetry::LocalDetails>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovered_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub agent_state: Option<AgentState>,
    #[serde(default)]
    pub agent_state_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovered_outcome: Option<Outcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acknowledged_issue: Option<IssueMarker>,
    #[serde(default)]
    pub process: Option<ProcessKey>,
    pub source: String,
    pub id: String,
    pub runs: BTreeMap<String, Run>,
    pub results: BTreeMap<String, bool>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub result_observations: BTreeMap<String, ResultObservation>,
    pub observers: BTreeMap<String, bool>,
    #[serde(default)]
    pub observed: BTreeMap<String, i64>,
    /// Positive evidence retained separately because Lost also advances the event clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_confirmed_at: Option<i64>,
    #[serde(default)]
    pub speeds: Vec<(i64, f64)>,
    pub last: i64,
    pub progress: i64,
    pub marks: Vec<Mark>,
    pub since: i64,
}
impl Session {
    pub fn current_model(&self) -> Option<&str> {
        self.local
            .as_ref()?
            .model
            .as_deref()
            .map(str::trim)
            .filter(|model| !model.is_empty())
    }
    pub fn monitor_group(&self) -> MonitorGroup {
        if self.has_unacknowledged_issue() {
            MonitorGroup::Issue
        } else if self.connected() && matches!(self.phase(), Phase::Waiting | Phase::Blocked) {
            MonitorGroup::NeedsResponse
        } else if self.unread() {
            MonitorGroup::Unread
        } else if self.connected()
            && matches!(
                self.phase(),
                Phase::Active | Phase::Submitted | Phase::Generating | Phase::Tool
            )
        {
            MonitorGroup::Running
        } else {
            MonitorGroup::Idle
        }
    }
    /// A snapshot can arrive between lease expiry and the collector's next sweep.
    /// Event-driven hooks and streams can be quiet for an entire turn.
    pub fn live_signal_at(&self, now: i64) -> Option<i64> {
        let browser = self.browser_site().is_some();
        self.observers
            .iter()
            .filter_map(|(id, live)| {
                if !live {
                    return None;
                }
                let at = *self.observed.get(id)?;
                let leased = browser
                    || matches!(id.as_str(), "local-discovery" | "gateway" | "agent-list")
                    || id.starts_with("agent-list/");
                (at > 0 && at <= now && (!leased || now - at <= OBSERVER_LEASE_MS)).then_some(at)
            })
            .max()
    }
    pub fn has_live_observer_at(&self, now: i64) -> bool {
        self.live_signal_at(now).is_some()
    }
    pub fn name(&self) -> &str {
        self.title
            .as_deref()
            .or(self.discovered_name.as_deref())
            .unwrap_or_else(|| self.browser_site().unwrap_or(&self.id))
    }
    pub fn parent_id(&self) -> Option<&str> {
        self.local
            .as_ref()?
            .parent_session_id
            .as_deref()
            .filter(|id| *id != self.id && crate::discovery::valid_id(id))
    }
    pub fn browser_site(&self) -> Option<&str> {
        let (site, profile) = self.source.split_once(" · ")?;
        (matches!(site, "ChatGPT" | "Claude" | "Gemini" | "Grok")
            && profile.len() == 8
            && profile.bytes().all(|b| b.is_ascii_hexdigit()))
        .then_some(site)
    }
    pub fn matches_search(&self, lowercase: &str) -> bool {
        if lowercase.is_empty() {
            return true;
        }
        [
            Some(self.name()),
            Some(self.id.as_str()),
            Some(self.source.as_str()),
            self.local.as_ref().and_then(|d| d.project.as_deref()),
            self.local.as_ref().and_then(|d| d.model.as_deref()),
            self.local.as_ref().and_then(|d| d.branch.as_deref()),
        ]
        .into_iter()
        .flatten()
        .any(|s| contains_lowercase(s, lowercase))
    }
    /// A disconnect, a poll of cached data, or an acknowledgement is never a
    /// confirmation. For older projections only use attributable positive evidence.
    pub fn confirmed_at(&self) -> Option<i64> {
        let phase = self.phase();
        if matches!(phase, Phase::Discovered | Phase::Gap) {
            return None;
        }
        self.observed
            .iter()
            .filter(|(id, _)| self.observers.get(*id) == Some(&true))
            .map(|(_, &at)| at)
            .chain(self.last_confirmed_at)
            .chain(self.current().filter(|r| r.phase == phase).map(|r| r.at))
            .chain(
                self.agent_state
                    .filter(|state| state.phase() == phase)
                    .map(|_| self.agent_state_at),
            )
            .chain(
                self.marks
                    .iter()
                    .rev()
                    .find(|m| m.phase == phase && m.at > 0)
                    .map(|m| m.at),
            )
            .filter(|&at| at > 0)
            .max()
    }

    pub(crate) fn remember_confirmation(&mut self) {
        if self.connected() {
            self.last_confirmed_at = self.confirmed_at();
        }
    }

    pub fn connected(&self) -> bool {
        self.observers.values().any(|v| *v)
    }
    pub fn observation_lost(&self) -> bool {
        !self.connected() && self.has_unsettled_work()
    }
    pub fn has_unsettled_work(&self) -> bool {
        self.phase().work_in_progress() || self.runs.values().any(|r| r.phase.work_in_progress())
    }
    pub fn current_issue(&self) -> Option<IssueMarker> {
        if self.observation_lost() {
            let mut mark_count = 0usize;
            let mut at = self.last;
            for m in &self.marks {
                if m.phase == Phase::Gap {
                    mark_count += 1;
                    at = m.at;
                }
            }
            return Some(IssueMarker {
                kind: IssueKind::ObservationLost,
                mark_count,
                at,
                run_id: String::new(),
                last_observed: self.since.max(self.progress),
            });
        }
        if self.phase() == Phase::Failed {
            let mut mark_count = 0usize;
            let mut last_failed_at = None;
            for m in &self.marks {
                if m.phase == Phase::Failed {
                    mark_count += 1;
                    last_failed_at = Some(m.at);
                }
            }
            let (run_id, at) = self
                .runs
                .iter()
                .max_by_key(|(_, r)| (!r.phase.ended(), r.phase == Phase::Waiting, r.at))
                .filter(|(_, r)| r.phase == Phase::Failed)
                .map_or_else(
                    || (String::new(), last_failed_at.unwrap_or(self.agent_state_at)),
                    |(id, r)| (id.clone(), r.at),
                );
            return Some(IssueMarker {
                kind: IssueKind::Failed,
                mark_count,
                at,
                run_id,
                last_observed: 0,
            });
        }
        None
    }
    pub fn issue_acknowledged(&self) -> bool {
        let Some(ack) = self.acknowledged_issue.as_ref() else {
            return false;
        };
        match ack.kind {
            IssueKind::ObservationLost if !self.observation_lost() => return false,
            IssueKind::Failed if self.observation_lost() || self.phase() != Phase::Failed => {
                return false;
            }
            _ => {}
        }
        self.current_issue().as_ref() == Some(ack)
    }
    pub fn has_unacknowledged_issue(&self) -> bool {
        if self.acknowledged_issue.is_none() {
            return self.observation_lost() || self.phase() == Phase::Failed;
        }
        self.current_issue()
            .is_some_and(|issue| self.acknowledged_issue.as_ref() != Some(&issue))
    }
    pub fn activity_marks(&self) -> impl DoubleEndedIterator<Item = (usize, &Mark)> {
        // Hide legacy automatic gaps that followed no known active work.
        // Keep the stored events for historical inspection.
        let automatic_only = self.runs.is_empty()
            && self.observers.len() == 1
            && self.observers.contains_key("local-discovery");
        self.marks.iter().enumerate().filter(move |(i, mark)| {
            !(automatic_only
                && mark.phase == Phase::Gap
                && *i > 0
                && !self.marks[*i - 1].phase.work_in_progress())
        })
    }
    pub fn current(&self) -> Option<&Run> {
        self.current_run().map(|(_, run)| run)
    }
    pub(crate) fn current_run(&self) -> Option<(&String, &Run)> {
        self.runs
            .iter()
            .max_by_key(|(_, r)| (!r.phase.ended(), r.phase == Phase::Waiting, r.at))
    }
    pub fn phase(&self) -> Phase {
        if let Some(run) = self.current() {
            if run.phase.ended()
                && self.agent_state_at > run.at
                && let Some(
                    state @ (AgentState::Working | AgentState::Waiting | AgentState::Blocked),
                ) = self.agent_state
            {
                return state.phase();
            }
            return run.phase;
        }
        self.recovered_outcome
            .map(Phase::from_outcome)
            .or_else(|| self.agent_state.map(AgentState::phase))
            .unwrap_or_default()
    }
    pub fn unread(&self) -> bool {
        self.results.values().any(|ack| !*ack)
    }
    pub fn tps(&self, now: i64) -> Option<(f64, bool)> {
        if !self.connected() || !matches!(self.phase(), Phase::Generating | Phase::Submitted) {
            return None;
        }
        let mut sum = 0u64;
        let mut found = false;
        let mut estimated = false;
        for sample in self
            .runs
            .values()
            .flat_map(|r| &r.samples)
            .filter(|s| s.at > now - 5000 && s.at <= now && s.at >= self.since)
        {
            sum += u64::from(sample.tokens);
            found = true;
            estimated |= sample.estimated;
        }
        let ms = (now - self.since).min(5000);
        if ms <= 0 {
            return None;
        }
        found.then_some((sum as f64 * 1000. / ms as f64, estimated))
    }
    pub fn call_rates(&self, now: i64) -> BTreeMap<(String, String), f64> {
        let mut rates = BTreeMap::new();
        let elapsed = (now - self.since).clamp(0, 5000) as f64 / 1000.;
        if !self.connected() || elapsed == 0. {
            return rates;
        }
        for (id, run) in &self.runs {
            for sample in run
                .samples
                .iter()
                .filter(|s| s.at > now - 5000 && s.at >= self.since && s.at <= now)
            {
                *rates.entry((id.clone(), sample.call.clone())).or_default() +=
                    f64::from(sample.tokens) / elapsed;
            }
        }
        rates
    }
    pub fn apply(&mut self, e: &Event) {
        let Change::TurnSnapshot(turn) = &e.change else {
            self.apply_change(e, &e.change);
            return;
        };
        let recovered = self.last > 0 && !self.connected();
        if let Some(title) = turn
            .title()
            .filter(|_| e.observed_at.timestamp_millis() >= self.last)
        {
            self.discovered_name = Some(title.to_owned());
        }
        self.apply_change(e, &Change::Snapshot);
        let phase = self.runs.get(&e.run_id).map(|run| run.phase);
        let track_visits = matches!(self.browser_site(), Some("ChatGPT" | "Gemini" | "Grok"));
        // A visit covers earlier completed answers in the same conversation.
        // A visit while generating cannot mark the upcoming answer as seen.
        if track_visits && turn.viewed() == Some(true) {
            let at = e.observed_at.timestamp_millis();
            for result in self.result_observations.values_mut() {
                if result.at <= at && result.web_visited == Some(false) {
                    result.web_visited = Some(true);
                }
            }
        }
        match turn {
            BrowserTurn::Submitted { .. } if phase.is_none() => {
                self.apply_change(e, &Change::Submitted)
            }
            BrowserTurn::Generating { .. } if phase != Some(Phase::Generating) => {
                self.apply_change(e, &Change::Generating)
            }
            BrowserTurn::Ready {
                result_id,
                historical,
                viewed,
                ..
            } => {
                let fresh = !self.results.contains_key(result_id);
                if fresh {
                    self.apply_change(
                        e,
                        &Change::Ready {
                            result_id: result_id.clone(),
                            historical: *historical,
                        },
                    );
                    if recovered
                        && let Some(mark) = self.marks.last_mut().filter(|m| {
                            m.phase == Phase::Ready && m.at == e.observed_at.timestamp_millis()
                        })
                    {
                        mark.evidence = "화면 관측 · 재연결 시 발견".into();
                    }
                }
                if fresh
                    && track_visits
                    && self.results.get(result_id) == Some(&false)
                    && let Some(result) = self.result_observations.get_mut(result_id)
                {
                    result.web_visited = *viewed;
                }
                if phase != Some(Phase::Completed) {
                    self.apply_change(
                        e,
                        &Change::Ended {
                            outcome: Outcome::Completed,
                        },
                    );
                }
            }
            _ => {}
        }
    }
    fn apply_change(&mut self, e: &Event, change: &Change) {
        let at = e.observed_at.timestamp_millis();
        self.source.clone_from(&e.source_id);
        self.id.clone_from(&e.session_id);
        if let Change::Bound(key) = change {
            self.process = Some(*key);
            return;
        }
        if matches!(
            change,
            Change::AgentState {
                state: AgentState::Unknown
            }
        ) {
            // An explicit absence of state is not a new work phase.
            if self.has_unsettled_work() {
                if self.observers.get(&e.observer_id) == Some(&true) {
                    self.apply_change(e, &Change::Lost);
                }
                return;
            }
            if self.phase().settled() {
                self.apply_change(e, &Change::Heartbeat);
                return;
            }
        }
        let connected = self.connected();
        if matches!(change, Change::Lost) && self.observers.get(&e.observer_id) == Some(&true) {
            self.remember_confirmation();
        }
        self.observers
            .insert(e.observer_id.clone(), !matches!(change, Change::Lost));
        self.observed.insert(e.observer_id.clone(), at);
        self.last = self.last.max(at);
        if !connected && self.connected() {
            self.since = at;
        }
        let p = match change {
            Change::AgentState { state } => {
                let changed = self.agent_state != Some(*state);
                if !changed && connected {
                    return;
                }
                self.agent_state = Some(*state);
                self.agent_state_at = at;
                if *state != AgentState::Done {
                    self.recovered_outcome = None;
                }
                if changed {
                    self.progress = self.progress.max(at);
                }
                self.recovered_outcome
                    .map_or_else(|| state.phase(), Phase::from_outcome)
            }

            Change::Lost if connected && self.observation_lost() => Phase::Gap,
            Change::Lost | Change::Heartbeat | Change::Snapshot
                if connected == self.connected() =>
            {
                return;
            }
            Change::Heartbeat | Change::Snapshot => self.phase(),
            Change::Lost => return,
            change => {
                let r = self.runs.entry(e.run_id.clone()).or_default();
                r.request.clone_from(&e.request_id);
                if let Change::Ready {
                    result_id,
                    historical,
                } = change
                {
                    let discovered_completed = *historical
                        && matches!(r.phase, Phase::Discovered | Phase::Ready | Phase::Completed);
                    self.results
                        .entry(result_id.clone())
                        .or_insert(discovered_completed);
                    self.result_observations
                        .entry(result_id.clone())
                        .or_insert_with(|| ResultObservation {
                            web_visited: None,
                            at,
                            evidence: e.evidence.clone(),
                        });
                }
                if let Change::Span(span) = change {
                    if r.spans
                        .get(&e.call_id)
                        .is_none_or(|old| old.end.is_none() || span.end >= old.end)
                    {
                        r.spans.insert(e.call_id.clone(), span.clone());
                    }
                    return;
                }
                // A newer browser snapshot can correct an earlier completion of
                // the same turn. Incremental events still cannot reopen a run.
                let resumed_browser_turn = r.phase == Phase::Completed
                    && at > r.at
                    && matches!(
                        e.change,
                        Change::TurnSnapshot(BrowserTurn::Generating { .. })
                    );
                if at < r.at
                    || (r.phase.ended()
                        && !(r.phase == Phase::Inactive && matches!(change, Change::Active))
                        && !resumed_browser_turn)
                {
                    return;
                }
                r.at = at;
                self.progress = self.progress.max(at);
                match change {
                    Change::Active => r.phase = Phase::Active,
                    Change::Inactive => r.phase = Phase::Inactive,
                    Change::Submitted => r.phase = Phase::Submitted,
                    Change::Generating => r.phase = Phase::Generating,
                    Change::Tool => r.phase = Phase::Tool,
                    Change::Waiting { reason } => {
                        r.phase = Phase::Waiting;
                        r.waiting_reason = Some(reason.clone());
                    }
                    Change::Ready { .. } => {
                        if r.phase != Phase::Tool {
                            r.phase = Phase::Ready
                        }
                    }
                    Change::Ended { outcome } => r.phase = Phase::from_outcome(*outcome),
                    Change::Metrics {
                        tokens,
                        estimated,
                        context,
                        limit,
                        input_total,
                        output_total,
                        engine_tps,
                        response_tps,
                    } => {
                        if *tokens > 0 {
                            r.samples.retain(|s| s.at > at - 5000);
                            r.samples.push(Sample {
                                at,
                                tokens: *tokens,
                                estimated: *estimated,
                                call: e.call_id.clone(),
                            });
                        }
                        if context.is_some() {
                            r.context = *context;
                            r.limit = *limit;
                        }
                        if input_total.is_some() {
                            r.input = *input_total
                        }
                        if output_total.is_some() {
                            r.output = *output_total
                        }
                        let rate = r.rates.entry(e.call_id.clone()).or_default();
                        if engine_tps.is_some() {
                            rate.engine = *engine_tps
                        }
                        if response_tps.is_some() {
                            rate.completed = *response_tps
                        }
                        if *tokens > 0
                            && let Some((v, _)) = self.tps(at)
                        {
                            self.speeds.retain(|(ts, _)| *ts > at - 300_000);
                            if self
                                .speeds
                                .last()
                                .is_some_and(|(ts, _)| ts / 1000 == at / 1000)
                            {
                                self.speeds.pop();
                            }
                            self.speeds.push((at, v));
                        }
                        return;
                    }
                    _ => unreachable!(),
                }
                if r.phase != Phase::Waiting {
                    r.waiting_reason = None;
                }
                if !e.call_id.is_empty() {
                    r.calls.insert(e.call_id.clone(), r.phase);
                }
                r.phase
            }
        };
        self.marks.push(Mark {
            at,
            phase: p,
            run: e.run_id.clone(),
            call: e.call_id.clone(),
            evidence: e.evidence.clone(),
        });
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Resource {
    #[serde(default)]
    pub history: Vec<(i64, f32, u64)>,
    pub name: String,
    pub cpu: Option<f32>,
    pub memory: u64,
    pub count: usize,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Snapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync: Option<SessionSync>,
    #[serde(default)]
    pub paused: Vec<String>,
    #[serde(default)]
    pub processes: Vec<Dedicated>,
    #[serde(default)]
    pub services: Vec<Service>,
    pub sessions: Vec<Session>,
    pub resources: Vec<Resource>,
    pub cpu: f32,
    pub memory: u64,
    pub total: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscoveryState {
    Idle,
    Observing,
    Partial,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Service {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovery: Option<DiscoveryState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub name: String,
    pub connected: bool,
    pub sessions: usize,
    pub at: i64,
}

impl Service {
    pub fn source_name(&self) -> &str {
        self.source.as_deref().unwrap_or_else(|| {
            self.name
                .strip_suffix(" · 자동 감지")
                .or_else(|| self.name.strip_suffix(" · Auto-discovered"))
                .unwrap_or(&self.name)
        })
    }
}

#[derive(
    schemars::JsonSchema, Debug, Clone, Copy, PartialEq, Eq, Ord, PartialOrd, Serialize, Deserialize,
)]
pub struct ProcessKey {
    pub pid: u32,
    pub start: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Dedicated {
    pub source: String,
    pub session: String,
    pub usage: Resource,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Cursor {
    pub instance: String,
    pub revision: i64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSync {
    pub cursor: Cursor,
    pub full: bool,
    pub removed: Vec<(String, String)>,
}

impl Snapshot {
    /// Replace volatile machine metrics each tick and keep unmodified session projections.
    pub fn merge(&mut self, mut next: Snapshot) {
        if let Some(sync) = &next.sync
            && !sync.full
        {
            if next.sessions.is_empty() && sync.removed.is_empty() {
                next.sessions = std::mem::take(&mut self.sessions);
            } else {
                let mut sessions: BTreeMap<_, _> = self
                    .sessions
                    .drain(..)
                    .chain(next.sessions.drain(..))
                    .map(|s| ((s.source.clone(), s.id.clone()), s))
                    .collect();
                for key in &sync.removed {
                    sessions.remove(key);
                }
                next.sessions = sessions.into_values().collect();
            }
        }
        *self = next;
    }
    pub fn dedicated(&self, s: &Session) -> Option<&Resource> {
        self.processes
            .iter()
            .find(|p| p.source == s.source && p.session == s.id)
            .map(|p| &p.usage)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::locale::Locale;

    #[test]
    fn phase_labels_support_korean_default_and_english_locale() {
        let all = [
            (Phase::Active, "실행 중", "Running"),
            (Phase::Inactive, "활성 실행 없음", "No active run"),
            (Phase::AgentWaiting, "에이전트 대기", "Agent waiting"),
            (Phase::Blocked, "진행 차단", "Blocked"),
            (Phase::Discovered, "관측됨", "Observed"),
            (Phase::Submitted, "요청 제출", "Submitted"),
            (Phase::Generating, "응답 생성", "Generating"),
            (Phase::Tool, "도구 실행", "Running tool"),
            (Phase::Waiting, "확인 대기", "Waiting"),
            (Phase::Ready, "결과 준비", "Result ready"),
            (Phase::Completed, "완료", "Completed"),
            (Phase::Failed, "실패", "Failed"),
            (Phase::Interrupted, "중단", "Interrupted"),
            (Phase::Gap, "관측 공백", "Observation gap"),
        ];
        for (phase, ko, en) in all {
            assert_eq!(phase.label_for(Locale::Ko), ko);
            assert_eq!(phase.label_for(Locale::En), en);
            for loc in Locale::ALL {
                let label = phase.label_for(loc);
                assert!(!label.is_empty(), "empty phase label for {loc:?}");
                if loc != Locale::Ko {
                    assert!(
                        !label
                            .chars()
                            .any(|c| ('\u{AC00}'..='\u{D7A3}').contains(&c)),
                        "hangul in {loc:?} phase label: {label}"
                    );
                }
            }
        }
    }

    #[test]
    fn service_source_name_strips_korean_and_english_auto_discovery_suffixes() {
        let ko = Service {
            discovery: None,
            source: None,
            name: "Codex · 자동 감지".into(),
            connected: true,
            sessions: 1,
            at: 0,
        };
        let en = Service {
            discovery: None,
            source: None,
            name: "Codex · Auto-discovered".into(),
            connected: true,
            sessions: 1,
            at: 0,
        };
        assert_eq!(ko.source_name(), "Codex");
        assert_eq!(en.source_name(), "Codex");
    }
}
