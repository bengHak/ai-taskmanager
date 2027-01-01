use aitm::{
    MonitorGroup, Phase, Session, Snapshot,
    ipc::{Request, send},
    tool_calls::{SessionIdentifier, redact_summary, session_identifier},
};
use anyhow::{Context, Result};
use serde::Serialize;
use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashSet},
    fmt,
};

const HELP: &str =
    "Usage: aitm snapshot [--live-models [--min-wait-seconds N] | --live-sessions [--provider NAME] [--model NAME] [--wait-age] | --running-models | --running-sessions | (--waiting-models | --waiting-sessions) [--min-wait-seconds N | --unmeasured-wait-only] [--provider NAME] [--model NAME] [--wait-reason approval|input] [--wait-age]] [--json]
Print the full collector snapshot as JSON by default.
  --live-models       Count running sessions, approvals and input requests
                      together by provider and current model in one snapshot.
  --live-sessions     List waiting sessions first, then running sessions, with
                      counts and wait reasons from one snapshot.
  --provider NAME     Match the exact provider in --live-sessions or waiting reports.
  --model NAME        Match the exact model in --live-sessions or waiting reports.
                      Both filters are case-sensitive and can be combined.
                      Missing models never match --model.
  --running-models    Count running sessions by provider and model.
  --running-sessions  List each running session with its provider, model and ID
                      (or private reference). Search Monitor by ID.
  --waiting-models    Count waiting sessions by provider, model and reason.
  --min-wait-seconds N
                      With --live-models, keep all counts and show approvals and
                      input requests waiting at least N seconds in each group.
                      With --waiting-models or --waiting-sessions, show only waits
                      of at least N seconds and timing coverage before filtering.
                      Only measured waits qualify, even at 0 seconds.
  --waiting-sessions  List each waiting session with its provider, model, ID
                      (or private reference) and reason. Search Monitor by ID.
  --unmeasured-wait-only
                      With --waiting-models or --waiting-sessions, include only
                      waits with unknown or invalid starts. Show counts by model
                      or the status of each request.
                      Cannot be combined with --min-wait-seconds.
  --wait-reason REASON
                      With --waiting-models or --waiting-sessions, select approval
                      or input requests. Input includes user_input.
  --wait-age          With --live-sessions or --waiting-sessions, show approval
                      and input waits oldest first, in seconds (wait_ms in JSON).
                      With --waiting-models, rank groups by oldest measured wait
                      (oldest_wait_ms in JSON) and show measured coverage.
                      Missing evidence is unknown, bad or future times invalid.
  --json              Print the selected report as JSON.
Each report counts live, unpaused sessions once, as of now. Wait reasons are
approval, input (input or user_input), other, or unreported (including blocked).
Missing models appear as unreported (null in JSON). An empty result reports zero.
An unavailable snapshot exits nonzero without printing counts.";

// The combined report lists sessions needing a response first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
enum View {
    Waiting,
    Running,
}

enum Mode {
    LiveModels,
    Models(View),
    Sessions(Option<View>),
}

#[derive(Default, PartialEq)]
struct SessionOptions {
    provider: Option<String>,
    model: Option<String>,
    wait_reason: Option<&'static str>,
    wait_age: bool,
    unmeasured_wait_only: bool,
    min_wait_ms: Option<i64>,
}

fn filter_value(args: &mut impl Iterator<Item = String>) -> Result<String> {
    args.next()
        .filter(|value| !value.trim().is_empty() && !value.starts_with("--") && value != "-h")
        .context(HELP)
}

pub(super) fn run(mut args: impl Iterator<Item = String>) -> Result<()> {
    let mut mode = None;
    let mut json = false;
    let mut scope = SessionOptions::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{HELP}");
                return Ok(());
            }
            "--live-models" if mode.is_none() => mode = Some(Mode::LiveModels),
            "--live-sessions" if mode.is_none() => mode = Some(Mode::Sessions(None)),
            "--running-models" if mode.is_none() => mode = Some(Mode::Models(View::Running)),
            "--running-sessions" if mode.is_none() => {
                mode = Some(Mode::Sessions(Some(View::Running)));
            }
            "--waiting-models" if mode.is_none() => mode = Some(Mode::Models(View::Waiting)),
            "--waiting-sessions" if mode.is_none() => {
                mode = Some(Mode::Sessions(Some(View::Waiting)));
            }
            "--provider" if scope.provider.is_none() => {
                scope.provider = Some(filter_value(&mut args)?)
            }
            "--model" if scope.model.is_none() => scope.model = Some(filter_value(&mut args)?),
            "--wait-reason" => {
                if scope.wait_reason.is_some() {
                    anyhow::bail!("Specify --wait-reason only once.\n{HELP}");
                }
                scope.wait_reason = Some(match args.next().as_deref() {
                    Some("approval") => "approval",
                    Some("input") => "input",
                    _ => anyhow::bail!("Expected --wait-reason approval or input.\n{HELP}"),
                });
            }
            "--wait-age" if !scope.wait_age => scope.wait_age = true,
            "--unmeasured-wait-only" if !scope.unmeasured_wait_only => {
                scope.unmeasured_wait_only = true;
            }
            "--min-wait-seconds" if scope.min_wait_ms.is_none() => {
                let ms = args
                    .next()
                    .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
                    .and_then(|s| s.parse::<i64>().ok())
                    .and_then(|seconds| seconds.checked_mul(1000))
                    .with_context(|| {
                        format!(
                            "Expected --min-wait-seconds from 0 to {}.\n{HELP}",
                            i64::MAX / 1000
                        )
                    })?;
                scope.min_wait_ms = Some(ms);
            }
            "--json" if !json => json = true,
            _ => anyhow::bail!("{HELP}"),
        }
    }
    let waiting = matches!(
        mode,
        Some(Mode::Sessions(Some(View::Waiting)) | Mode::Models(View::Waiting))
    );
    if scope.unmeasured_wait_only {
        if !waiting {
            anyhow::bail!(
                "--unmeasured-wait-only requires --waiting-sessions or --waiting-models.\n{HELP}"
            );
        }
        if scope.min_wait_ms.is_some() {
            anyhow::bail!(
                "--unmeasured-wait-only cannot be combined with --min-wait-seconds.\n{HELP}"
            );
        }
    }
    if scope.wait_reason.is_some() && !waiting {
        anyhow::bail!("--wait-reason requires --waiting-sessions or --waiting-models.\n{HELP}");
    }
    if scope.min_wait_ms.is_some() && !waiting && !matches!(mode, Some(Mode::LiveModels)) {
        anyhow::bail!(
            "--min-wait-seconds requires --waiting-models, --waiting-sessions or --live-models.\n{HELP}"
        );
    }
    if (scope.provider.is_some() || scope.model.is_some() || scope.wait_age)
        && !waiting
        && !matches!(mode, Some(Mode::Sessions(None)))
    {
        anyhow::bail!("{HELP}");
    }
    let reply = send(Request::Snapshot);
    let Some(mode) = mode else {
        println!("{}", serde_json::to_string_pretty(&reply?.snapshot)?);
        return Ok(());
    };

    // Keep collector errors (which can include private data) out of the report.
    let snapshot = reply
        .ok()
        .and_then(|reply| reply.snapshot)
        .context(match mode {
            Mode::Models(View::Running) | Mode::Sessions(Some(View::Running)) => {
                "Running sessions unavailable. Check the collector with aitm doctor."
            }
            Mode::Models(View::Waiting) | Mode::Sessions(Some(View::Waiting)) => {
                "Waiting sessions unavailable. Check the collector with aitm doctor."
            }
            Mode::Sessions(None) | Mode::LiveModels => {
                "Live sessions unavailable. Check the collector with aitm doctor."
            }
        })?;
    let now = chrono::Utc::now().timestamp_millis();
    let report = match mode {
        Mode::LiveModels => return live_models(&snapshot, now, scope.min_wait_ms).print(json),
        Mode::Sessions(filter) => {
            return session_report(&snapshot, now, filter, &scope).print(json);
        }
        Mode::Models(view) => summarize(&snapshot, now, view, &scope),
    };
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
            } => print_waiting(
                waiting_sessions,
                Some(&reasons),
                report.wait_filter.as_ref(),
            ),
        }
        for group in report.groups {
            let model = model_label(group.model);
            let row = format!("  {}  {}  model={model}", group.sessions, group.provider);
            match (group.reasons, group.wait_age) {
                (Some(reasons), Some(age)) => println!("{row}  {reasons}  {age}"),
                (Some(reasons), None) => println!("{row}  {reasons}"),
                _ => println!("{row}"),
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
    #[serde(skip_serializing_if = "Option::is_none")]
    wait_filter: Option<WaitFilter>,
    groups: Vec<Group<'a>>,
}

#[derive(Serialize)]
struct WaitFilter {
    min_wait_ms: i64,
    before: GroupAge,
}

impl WaitFilter {
    fn new(min_wait_ms: i64) -> Self {
        Self {
            min_wait_ms,
            before: GroupAge::default(),
        }
    }
}

fn print_waiting(count: usize, reasons: Option<&Reasons>, filter: Option<&WaitFilter>) {
    let suffix = reasons.map_or_else(String::new, |r| format!("  {r}"));
    if let Some(filter) = filter {
        println!(
            "Waiting sessions now (at least {}s): {count}{suffix}",
            filter.min_wait_ms / 1000
        );
        println!("Before minimum wait: {}", filter.before);
    } else {
        println!("Waiting sessions now: {count}{suffix}");
    }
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
    #[serde(skip_serializing_if = "Option::is_none")]
    wait_age: Option<GroupAge>,
}

#[derive(Default, Serialize)]
struct GroupAge {
    oldest_wait_ms: Option<i64>,
    measured: usize,
    unknown: usize,
    invalid: usize,
}

impl GroupAge {
    fn record(&mut self, age: WaitAge) {
        match age {
            WaitAge::Measured(Reverse(ms)) => {
                self.measured += 1;
                self.oldest_wait_ms = self.oldest_wait_ms.max(Some(ms));
            }
            WaitAge::Unknown => self.unknown += 1,
            WaitAge::Invalid => self.invalid += 1,
        }
    }
}

impl fmt::Display for GroupAge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.oldest_wait_ms {
            Some(ms) => write!(f, "oldest={}", WaitAge::Measured(Reverse(ms)))?,
            None => f.write_str("oldest=unavailable")?,
        }
        write!(
            f,
            " measured={}/{} unknown={} invalid={}",
            self.measured,
            self.measured + self.unknown + self.invalid,
            self.unknown,
            self.invalid
        )
    }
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

struct LiveSession<'a> {
    session: &'a Session,
    provider: &'a str,
    model: Option<&'a str>,
    view: View,
    reason: Option<&'static str>,
}

fn live_sessions<'a>(
    snapshot: &'a Snapshot,
    now: i64,
    filter: Option<View>,
    scope: Option<&SessionOptions>,
) -> impl Iterator<Item = LiveSession<'a>> {
    let mut seen = HashSet::new();
    snapshot.sessions.iter().filter_map(move |session| {
        let view = match session.monitor_group() {
            MonitorGroup::Running => View::Running,
            MonitorGroup::NeedsResponse => View::Waiting,
            _ => return None,
        };
        if snapshot.paused.contains(&session.source)
            || filter.is_some_and(|target| view != target)
            || !session.has_live_observer_at(now)
            || !seen.insert((&session.source, &session.id))
        {
            return None;
        }
        let provider = session.browser_site().unwrap_or(&session.source);
        // Keep legacy counts byte-compatible. Scoped reports and session lists
        // use the same stricter public labels before matching or grouping.
        let public = |label: &str| safe_label(label) && (scope.is_none() || detail_label(label));
        let provider = if public(provider) { provider } else { "Other" };
        let model = session.current_model().filter(|m| public(m));
        let reason = (view == View::Waiting).then(|| wait_reason(session));
        if let Some(scope) = scope
            && (scope.provider.as_deref().is_some_and(|p| p != provider)
                || scope.model.as_deref().is_some_and(|m| Some(m) != model)
                || scope.wait_reason.is_some_and(|r| Some(r) != reason))
        {
            return None;
        }
        Some(LiveSession {
            session,
            provider,
            model,
            view,
            reason,
        })
    })
}

// Measure each scoped wait once. The unmeasured list always distinguishes
// unknown from invalid. A minimum alone keeps the usual row fields and order.
fn filter_waits<'a>(
    rows: impl Iterator<Item = LiveSession<'a>>,
    now: i64,
    options: &SessionOptions,
    wait_filter: &mut Option<WaitFilter>,
) -> impl Iterator<Item = (LiveSession<'a>, Option<WaitAge>)> {
    let show_age = options.wait_age || options.unmeasured_wait_only;
    rows.filter_map(move |row| {
        let age = row
            .reason
            .filter(|_| show_age || wait_filter.is_some())
            .map(|reason| WaitAge::for_session(row.session, reason, now));
        if options.unmeasured_wait_only && !matches!(age, Some(WaitAge::Unknown | WaitAge::Invalid))
        {
            return None;
        }
        if let Some(filter) = wait_filter {
            let age = age?;
            filter.before.record(age);
            if !age.reaches(filter.min_wait_ms) {
                return None;
            }
        }
        Some((row, age.filter(|_| show_age)))
    })
}

fn summarize<'a>(
    snapshot: &'a Snapshot,
    now: i64,
    view: View,
    options: &SessionOptions,
) -> Report<'a> {
    let mut counts = BTreeMap::new();
    let mut reasons = Reasons::default();
    let mut total = 0;
    let mut wait_filter = options.min_wait_ms.map(WaitFilter::new);
    let scope = (*options != SessionOptions::default()).then_some(options);
    let rows = live_sessions(snapshot, now, Some(view), scope);
    for (row, age) in filter_waits(rows, now, options, &mut wait_filter) {
        let LiveSession {
            provider, model, ..
        } = row;
        total += 1;
        let group = counts.entry((provider, model)).or_insert_with(|| Group {
            provider,
            model,
            sessions: 0,
            reasons: (view == View::Waiting).then(Reasons::default),
            wait_age: age.map(|_| GroupAge::default()),
        });
        group.sessions += 1;
        if let (Some(group_reasons), Some(reason)) = (&mut group.reasons, row.reason) {
            group_reasons.record(reason);
            reasons.record(reason);
            if let (Some(summary), Some(age)) = (&mut group.wait_age, age) {
                summary.record(age);
            }
        }
    }
    let mut groups: Vec<_> = counts.into_values().collect();
    if options.wait_age {
        // Stable sort retains provider/model order for ties and untimed groups.
        groups.sort_by_key(|group| Reverse(group.wait_age.as_ref().and_then(|a| a.oldest_wait_ms)));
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
        wait_filter,
        groups,
    }
}

#[derive(Serialize)]
struct SessionReport<'a> {
    scope: &'static str,
    #[serde(flatten)]
    count: SessionCount,
    #[serde(skip_serializing_if = "Option::is_none")]
    wait_filter: Option<WaitFilter>,
    sessions: Vec<SessionRow<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum SessionCount {
    RunningSessions(usize),
    WaitingSessions(usize),
    #[serde(untagged)]
    Live(LiveCounts),
}

#[derive(Default, Serialize)]
struct LiveCounts {
    running_sessions: usize,
    waiting_sessions: usize,
    reasons: Reasons,
    #[serde(skip_serializing_if = "Option::is_none")]
    wait_threshold: Option<WaitThreshold>,
}

#[derive(Default, Serialize)]
struct WaitThreshold {
    min_wait_ms: i64,
    approval: TimedRequests,
    input: TimedRequests,
}

#[derive(Default, Serialize)]
struct TimedRequests {
    at_least: usize,
    unknown: usize,
    invalid: usize,
}

impl WaitThreshold {
    fn record(&mut self, reason: &str, age: WaitAge) {
        let counts = match reason {
            "approval" => &mut self.approval,
            "input" => &mut self.input,
            _ => return,
        };
        match age {
            WaitAge::Measured(_) => counts.at_least += usize::from(age.reaches(self.min_wait_ms)),
            WaitAge::Unknown => counts.unknown += 1,
            WaitAge::Invalid => counts.invalid += 1,
        }
    }
}

impl fmt::Display for TimedRequests {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.at_least)?;
        if self.unknown + self.invalid > 0 {
            write!(f, " (unknown={} invalid={})", self.unknown, self.invalid)?;
        }
        Ok(())
    }
}

impl LiveCounts {
    fn print_summary(&self) {
        println!(
            "Live sessions now: {}  {self}",
            self.running_sessions + self.waiting_sessions
        );
    }

    fn record(&mut self, reason: Option<&str>) {
        if let Some(reason) = reason {
            self.waiting_sessions += 1;
            self.reasons.record(reason);
        } else {
            self.running_sessions += 1;
        }
    }
}

impl fmt::Display for LiveCounts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "running={}  waiting={}  {}",
            self.running_sessions, self.waiting_sessions, self.reasons
        )?;
        if let Some(t) = &self.wait_threshold {
            write!(
                f,
                "  at least {}s: approval={} input={}",
                t.min_wait_ms / 1000,
                t.approval,
                t.input
            )?;
        }
        Ok(())
    }
}

#[derive(Serialize)]
struct LiveModels<'a> {
    scope: &'static str,
    #[serde(flatten)]
    totals: LiveCounts,
    groups: Vec<LiveGroup<'a>>,
}

#[derive(Serialize)]
struct LiveGroup<'a> {
    provider: &'a str,
    model: Option<&'a str>,
    #[serde(flatten)]
    counts: LiveCounts,
}

fn live_models(snapshot: &Snapshot, now: i64, min_wait_ms: Option<i64>) -> LiveModels<'_> {
    let counts = || LiveCounts {
        wait_threshold: min_wait_ms.map(|min_wait_ms| WaitThreshold {
            min_wait_ms,
            ..WaitThreshold::default()
        }),
        ..LiveCounts::default()
    };
    let mut totals = counts();
    let mut groups = BTreeMap::new();
    // Use the same public labels as --live-sessions, even without filters.
    let scope = SessionOptions::default();
    for row in live_sessions(snapshot, now, None, Some(&scope)) {
        let group = groups
            .entry((row.provider, row.model))
            .or_insert_with(|| LiveGroup {
                provider: row.provider,
                model: row.model,
                counts: counts(),
            });
        let timed = row
            .reason
            .filter(|_| min_wait_ms.is_some())
            .map(|reason| (reason, WaitAge::for_session(row.session, reason, now)));
        for counts in [&mut totals, &mut group.counts] {
            counts.record(row.reason);
            if let (Some(threshold), Some((reason, age))) = (&mut counts.wait_threshold, timed) {
                threshold.record(reason, age);
            }
        }
    }
    LiveModels {
        scope: "now",
        totals,
        groups: groups.into_values().collect(),
    }
}

impl LiveModels<'_> {
    fn print(&self, json: bool) -> Result<()> {
        if json {
            println!("{}", serde_json::to_string_pretty(self)?);
        } else {
            self.totals.print_summary();
            for group in &self.groups {
                println!(
                    "  {}  model={}  {}",
                    group.provider,
                    model_label(group.model),
                    group.counts
                );
            }
        }
        Ok(())
    }
}

// Derived row order puts timed waits first, with the existing public labels
// and identifiers as tie breakers. No age is attached to running rows.
#[derive(Clone, Copy, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(tag = "wait_age_status", content = "wait_ms", rename_all = "lowercase")]
enum WaitAge {
    Measured(Reverse<i64>),
    Unknown,
    Invalid,
}

impl WaitAge {
    fn reaches(self, minimum_ms: i64) -> bool {
        matches!(self, Self::Measured(Reverse(ms)) if ms >= minimum_ms)
    }

    fn for_session(session: &Session, reason: &str, now: i64) -> Self {
        let Some((id, run)) = session.current_run() else {
            return Self::Unknown;
        };
        if run.phase != Phase::Waiting || !matches!(reason, "approval" | "input") {
            return Self::Unknown;
        }
        // Metrics advance run.at without issuing a request. Only use the
        // latest transition of the same run that supplied the displayed reason.
        let mut marks = session.marks.iter().rev();
        let Some(mark) = marks.find(|m| m.run == *id && m.phase != Phase::Gap) else {
            return Self::Unknown;
        };
        // The first mark after a gap can be a heartbeat restating the phase.
        if mark.phase != Phase::Waiting || marks.next().is_some_and(|m| m.phase == Phase::Gap) {
            return Self::Unknown;
        }
        if mark.at <= 0 || mark.at > now || mark.at > run.at {
            return Self::Invalid;
        }
        Self::Measured(Reverse(now - mark.at))
    }
}

impl fmt::Display for WaitAge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Measured(Reverse(ms)) => write!(f, "{}.{:03}s", ms / 1000, ms % 1000),
            Self::Unknown => f.write_str("unknown"),
            Self::Invalid => f.write_str("invalid"),
        }
    }
}

#[derive(Serialize, PartialEq, Eq, PartialOrd, Ord)]
struct SessionRow<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<View>,
    #[serde(flatten)]
    wait_age: Option<WaitAge>,
    provider: &'a str,
    model: Option<&'a str>,
    #[serde(flatten)]
    identifier: SessionIdentifier,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'static str>,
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

fn session_report<'a>(
    snapshot: &'a Snapshot,
    now: i64,
    filter: Option<View>,
    scope: &SessionOptions,
) -> SessionReport<'a> {
    let mut wait_filter = scope.min_wait_ms.map(WaitFilter::new);
    let rows = live_sessions(snapshot, now, filter, Some(scope));
    let mut sessions: Vec<_> = filter_waits(rows, now, scope, &mut wait_filter)
        .map(|(row, wait_age)| SessionRow {
            status: filter.is_none().then_some(row.view),
            wait_age,
            provider: row.provider,
            model: row.model,
            identifier: session_identifier(
                &row.session.source,
                &row.session.id,
                row.session.source == row.provider,
            ),
            reason: row.reason,
        })
        .collect();
    sessions.sort_unstable();
    SessionReport {
        scope: "now",
        count: match filter {
            Some(View::Running) => SessionCount::RunningSessions(sessions.len()),
            Some(View::Waiting) => SessionCount::WaitingSessions(sessions.len()),
            None => {
                let mut counts = LiveCounts::default();
                for row in &sessions {
                    counts.record(row.reason);
                }
                SessionCount::Live(counts)
            }
        },
        wait_filter,
        sessions,
    }
}

impl SessionReport<'_> {
    fn print(&self, json: bool) -> Result<()> {
        if json {
            println!("{}", serde_json::to_string_pretty(self)?);
        } else {
            match &self.count {
                SessionCount::RunningSessions(n) => println!("Running sessions now: {n}"),
                SessionCount::WaitingSessions(n) => {
                    print_waiting(*n, None, self.wait_filter.as_ref())
                }
                SessionCount::Live(counts) => counts.print_summary(),
            }
            for row in &self.sessions {
                let id = &row.identifier;
                let model = model_label(row.model);
                let status = match row.status {
                    Some(View::Running) => "status=running  ",
                    Some(View::Waiting) => "status=waiting  ",
                    None => "",
                };
                let line = format!("  {status}{}  model={model}  {id}", row.provider);
                match (row.reason, &row.wait_age) {
                    (Some(reason), Some(age)) => println!("{line}  reason={reason}  wait={age}"),
                    (Some(reason), None) => println!("{line}  reason={reason}"),
                    (None, _) => println!("{line}"),
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aitm::{AgentState, Mark, Run};

    #[test]
    fn minimum_wait_counts_only_measured_requests_at_or_above_the_boundary() {
        let now = 1_000_000;
        let request = |id: &str, reason: &str, start: Option<i64>| Session {
            source: "Codex".into(),
            id: id.into(),
            observers: [("hook".into(), true)].into(),
            observed: [("hook".into(), now)].into(),
            runs: [(
                "run".into(),
                Run {
                    phase: Phase::Waiting,
                    at: now,
                    waiting_reason: Some(reason.into()),
                    ..Run::default()
                },
            )]
            .into(),
            marks: start
                .into_iter()
                .map(|at| Mark {
                    run: "run".into(),
                    at,
                    phase: Phase::Waiting,
                    call: String::new(),
                    evidence: String::new(),
                })
                .collect(),
            ..Session::default()
        };
        let mut snapshot = Snapshot {
            sessions: vec![
                request("short", "approval", Some(now - 299_000)),
                request("boundary", "approval", Some(now - 300_000)),
                request("long", "approval", Some(now - 301_000)),
                request("input", "user_input", Some(now - 900_000)),
                request("missing", "approval", None),
                request("invalid", "approval", Some(0)),
                request("future", "approval", Some(now + 1)),
            ],
            ..Snapshot::default()
        };
        let count = |snapshot: &Snapshot, min_wait_ms| {
            let scope = SessionOptions {
                wait_reason: Some("approval"),
                min_wait_ms: Some(min_wait_ms),
                ..SessionOptions::default()
            };
            let groups =
                serde_json::to_value(summarize(snapshot, now, View::Waiting, &scope)).unwrap();
            let rows = session_report(snapshot, now, Some(View::Waiting), &scope);
            assert_eq!(groups["waiting_sessions"], rows.sessions.len());
            assert_eq!(
                groups["wait_filter"],
                serde_json::to_value(rows.wait_filter).unwrap()
            );
            groups
        };
        for (age, matches) in [(300_000, 2), (298_000, 1), (299_999, 1), (300_001, 2)] {
            snapshot.sessions[1].marks[0].at = now - age;
            let report = count(&snapshot, 300_000);
            assert_eq!(report["waiting_sessions"], matches);
            assert_eq!(report["reasons"]["approval"], matches);
            assert_eq!(report["groups"][0]["sessions"], matches);
            let live = serde_json::to_value(live_models(&snapshot, now, Some(300_000))).unwrap();
            assert_eq!(live["waiting_sessions"], 7);
            let threshold = serde_json::json!({
                "min_wait_ms": 300_000,
                "approval": {"at_least": matches, "unknown": 1, "invalid": 2},
                "input": {"at_least": 1, "unknown": 0, "invalid": 0}
            });
            assert_eq!(live["wait_threshold"], threshold);
            assert_eq!(live["groups"][0]["wait_threshold"], threshold);
            assert_eq!(
                report["wait_filter"],
                serde_json::json!({
                    "min_wait_ms": 300_000,
                    "before": {"oldest_wait_ms":301_000, "measured":3, "unknown":1, "invalid":2}
                })
            );
        }
        // The count stays the same when the qualifying approval changes.
        for (a, b, id) in [(299_000, 301_000, "B"), (301_000, 299_000, "A")] {
            let mut inactive = request("inactive", "approval", Some(now - 800_000));
            let second = request("B", "approval", Some(now - b));
            inactive.observers.clear();
            let swapped = Snapshot {
                sessions: vec![
                    inactive,
                    request("A", "approval", Some(now - a)),
                    second.clone(),
                    second,
                    request("input", "user_input", Some(now - 900_000)),
                ],
                ..Snapshot::default()
            };
            let scope = SessionOptions {
                wait_reason: Some("approval"),
                wait_age: true,
                min_wait_ms: Some(300_000),
                ..SessionOptions::default()
            };
            let rows =
                serde_json::to_value(session_report(&swapped, now, Some(View::Waiting), &scope))
                    .unwrap();
            assert_eq!(rows["waiting_sessions"], 1);
            assert_eq!(rows["wait_filter"]["before"]["measured"], 2);
            assert_eq!(rows["sessions"][0]["session_id"], id);
            assert_eq!(rows["sessions"][0]["wait_ms"], 301_000);
        }
        snapshot.sessions.drain(0..4);
        let untimed = count(&snapshot, 0);
        assert_eq!(untimed["waiting_sessions"], 0);
        assert_eq!(
            untimed["wait_filter"]["before"]["oldest_wait_ms"],
            serde_json::Value::Null
        );
        snapshot
            .sessions
            .push(request("new", "approval", Some(now)));
        assert_eq!(count(&snapshot, 0)["waiting_sessions"], 1);
        let live = live_models(&snapshot, now, Some(0));
        let approval = &live.totals.wait_threshold.as_ref().unwrap().approval;
        assert_eq!(
            (approval.at_least, approval.unknown, approval.invalid),
            (1, 1, 2)
        );
        let below = count(&snapshot, 1000);
        assert_eq!(below["waiting_sessions"], 0);
        assert_eq!(below["wait_filter"]["before"]["oldest_wait_ms"], 0);

        // A request starting exactly now is measured, even before a millisecond passes.
        let scope = SessionOptions {
            unmeasured_wait_only: true,
            ..SessionOptions::default()
        };
        let rows = session_report(&snapshot, now, Some(View::Waiting), &scope);
        let grouped = summarize(&snapshot, now, View::Waiting, &scope);
        assert_eq!(grouped.groups.len(), 1);
        let group = &grouped.groups[0];
        assert_eq!(group.sessions, 3);
        let age = group.wait_age.as_ref().unwrap();
        assert_eq!((age.measured, age.unknown, age.invalid), (0, 1, 2));
        assert_eq!(age.oldest_wait_ms, None);
        let statuses: Vec<_> = rows.sessions.iter().map(|r| r.wait_age).collect();
        assert!(matches!(
            statuses.as_slice(),
            [
                Some(WaitAge::Unknown),
                Some(WaitAge::Invalid),
                Some(WaitAge::Invalid)
            ]
        ));
    }

    #[test]
    fn wait_age_uses_only_the_current_runs_unresolved_request() {
        let now = 1_000_000;
        let mark = |id: &str, at, phase| Mark {
            run: id.into(),
            at,
            phase,
            call: String::new(),
            evidence: String::new(),
        };
        let waiting = |reason: &str, at| Run {
            phase: Phase::Waiting,
            at,
            waiting_reason: Some(reason.into()),
            ..Run::default()
        };
        let mut session = Session {
            source: "Codex".into(),
            id: "sample".into(),
            observers: [("hook".into(), true)].into(),
            observed: [("hook".into(), now)].into(),
            runs: [
                ("a".into(), waiting("approval", now - 1)),
                ("b".into(), waiting("user_input", now)),
            ]
            .into(),
            marks: vec![mark("a", now - 900_000, Phase::Waiting)],
            ..Session::default()
        };
        let age = |s: &Session| WaitAge::for_session(s, wait_reason(s), now).to_string();
        assert_eq!(age(&session), "unknown");
        session.marks.push(mark("b", now - 90_000, Phase::Waiting));
        session.marks.push(mark("a", now - 1, Phase::Waiting));
        assert_eq!(age(&session), "90.000s");
        session.marks.push(mark("b", now, Phase::Generating));
        assert_eq!(age(&session), "unknown");
        for invalid in [i64::MIN, 0, now + 1, i64::MAX] {
            session.marks.push(mark("b", invalid, Phase::Waiting));
            assert_eq!(age(&session), "invalid");
        }
        session.marks.push(mark("", now, Phase::Gap));
        session.marks.push(mark("b", now, Phase::Waiting));
        assert_eq!(age(&session), "unknown");
        session.marks.push(mark("b", now, Phase::Waiting));
        assert_eq!(age(&session), "0.000s");
        let snapshot = Snapshot {
            sessions: vec![session.clone(), session],
            ..Snapshot::default()
        };
        let scope = SessionOptions {
            wait_age: true,
            ..SessionOptions::default()
        };
        let report = serde_json::to_value(session_report(&snapshot, now, None, &scope)).unwrap();
        assert_eq!(report["waiting_sessions"], 1);
        let row = &report["sessions"][0];
        assert_eq!(row["reason"], "input");
        assert_eq!(row["wait_age_status"], "measured");
        assert_eq!(row["wait_ms"], 0);
        let groups =
            serde_json::to_value(summarize(&snapshot, now, View::Waiting, &scope)).unwrap();
        assert_eq!(groups["waiting_sessions"], 1);
        assert_eq!(
            groups["groups"][0]["wait_age"],
            serde_json::json!({
                "oldest_wait_ms": 0, "measured": 1, "unknown": 0, "invalid": 0
            })
        );
    }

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
        let all = SessionOptions::default();
        let codex = SessionOptions {
            provider: Some("Codex".into()),
            ..SessionOptions::default()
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
                serde_json::to_value(summarize(snapshot, now, view, &all)).unwrap()
            };
            let live = report(&snapshot, 45_001);
            assert_eq!(live[field], 1);
            assert_eq!(live["groups"][0]["sessions"], 1);
            assert_eq!(report(&snapshot, 45_002)[field], 0);
            let rows = session_report(&snapshot, 45_001, Some(view), &all);
            assert_eq!(rows.sessions.len(), 1);
            assert_eq!(
                rows.sessions[0].reason,
                (view == View::Waiting).then_some("unreported")
            );
            assert!(
                session_report(&snapshot, 45_002, Some(view), &all)
                    .sessions
                    .is_empty()
            );
            let combined = session_report(&snapshot, 45_001, None, &all);
            assert_eq!(combined.sessions.len(), 1);
            let models = serde_json::to_value(live_models(&snapshot, 45_001, None)).unwrap();
            assert_eq!(models[field], 1);
            assert_eq!(models["groups"][0][field], 1);
            assert_eq!(
                models["groups"][0]["reasons"]["unreported"],
                usize::from(view == View::Waiting)
            );
            assert!(live_models(&snapshot, 45_002, None).groups.is_empty());
            assert_eq!(
                session_report(&snapshot, 45_001, None, &codex)
                    .sessions
                    .len(),
                1
            );
            assert!(combined.sessions[0].status == Some(view));
            assert!(
                session_report(&snapshot, 45_002, None, &all)
                    .sessions
                    .is_empty()
            );
            snapshot.sessions[0].observers.insert("lost".into(), true);
            assert_eq!(report(&snapshot, 45_002)[field], 1);
        }
    }
}
