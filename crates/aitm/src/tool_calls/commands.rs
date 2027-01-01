//! Command analytics use a closed vocabulary. Provider arguments are inspected in memory.
use super::{TimeWindow, ToolCallOrigin, ToolCategory};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

mod streaks;
pub use streaks::FailureStreaks;
pub(crate) use streaks::StreakTracker;

const MAX_COMMAND_BYTES: usize = 8_192;
const MAX_WORDS: usize = 24;
const EXECUTABLES: &[(&str, &[&str])] = &[
    ("aitm", &["doctor", "rescan", "tools"]),
    ("awk", &[]),
    ("bash", &[]),
    ("bat", &[]),
    ("bun", &["add", "build", "install", "run", "test", "x"]),
    (
        "cargo",
        &[
            "bench", "build", "check", "clippy", "doc", "fmt", "install", "nextest", "run", "test",
        ],
    ),
    ("cat", &[]),
    ("cd", &[]),
    ("chmod", &[]),
    ("cmd", &[]),
    ("cp", &[]),
    ("curl", &[]),
    ("diff", &[]),
    (
        "docker",
        &[
            "build", "compose", "exec", "inspect", "logs", "ps", "pull", "run",
        ],
    ),
    ("du", &[]),
    ("echo", &[]),
    ("fd", &[]),
    ("find", &[]),
    ("fish", &[]),
    (
        "git",
        &[
            "add",
            "branch",
            "checkout",
            "clone",
            "commit",
            "diff",
            "fetch",
            "grep",
            "log",
            "ls-files",
            "merge",
            "pull",
            "push",
            "rebase",
            "remote",
            "restore",
            "rev-parse",
            "show",
            "stash",
            "status",
            "switch",
            "tag",
            "worktree",
        ],
    ),
    (
        "gh",
        &[
            "api", "auth", "issue", "pr", "release", "repo", "run", "workflow",
        ],
    ),
    (
        "go",
        &["build", "fmt", "get", "list", "mod", "run", "test", "vet"],
    ),
    ("grep", &[]),
    ("head", &[]),
    ("jq", &[]),
    ("ls", &[]),
    ("make", &[]),
    ("mkdir", &[]),
    ("mv", &[]),
    ("node", &[]),
    (
        "npm",
        &["ci", "exec", "install", "outdated", "run", "test", "view"],
    ),
    ("npx", &[]),
    (
        "orca",
        &[
            "automation",
            "bot",
            "computer",
            "orchestration",
            "session",
            "terminal",
        ],
    ),
    ("pip", &["check", "freeze", "install", "list", "show"]),
    ("pnpm", &["add", "build", "exec", "install", "run", "test"]),
    ("powershell", &[]),
    ("pwsh", &[]),
    ("pwd", &[]),
    ("python", &[]),
    ("python3", &[]),
    ("pytest", &[]),
    ("rg", &[]),
    ("rm", &[]),
    ("sed", &[]),
    ("sh", &[]),
    ("sleep", &[]),
    ("sort", &[]),
    ("sqlite3", &[]),
    ("ssh", &[]),
    ("tail", &[]),
    ("tar", &[]),
    ("uv", &["add", "pip", "run", "sync"]),
    ("wc", &[]),
    ("which", &[]),
    ("xargs", &[]),
    ("yarn", &["add", "build", "install", "run", "test"]),
    ("zsh", &[]),
];

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Command {
    executable: &'static str,
    subcommand: Option<&'static str>,
}

impl Command {
    fn new(executable: &'static str, subcommand: Option<&'static str>) -> Self {
        Self {
            executable,
            subcommand,
        }
    }

    pub(crate) fn label(self) -> String {
        match self.subcommand {
            Some(subcommand) => format!("{} {subcommand}", self.executable),
            None => self.executable.to_owned(),
        }
    }
}

fn executable(value: &str) -> Option<(&'static str, &'static [&'static str])> {
    if value.len() > MAX_COMMAND_BYTES
        || value.contains(['$', '`', '*', '?', '[', ']', '{', '}', '\'', '"', '~'])
        || value.chars().any(char::is_control)
    {
        return None;
    }
    let windows_path =
        matches!(value.as_bytes(), [drive, b':', b'\\' | b'/', ..] if drive.is_ascii_alphabetic());
    let basename = if windows_path {
        value.rsplit(['/', '\\']).next()?
    } else if value.contains('\\') {
        return None;
    } else {
        value.rsplit('/').next()?
    };
    let windows_exe = basename
        .rsplit_once('.')
        .filter(|(_, extension)| extension.eq_ignore_ascii_case("exe"));
    let name = windows_exe.map_or(basename, |(stem, _)| stem);
    EXECUTABLES.iter().copied().find(|(exe, _)| {
        *exe == name || ((windows_path || windows_exe.is_some()) && exe.eq_ignore_ascii_case(name))
    })
}

pub(crate) fn parse_label(label: &str) -> Option<Command> {
    let (name, subcommand) = label.split_once(' ').unwrap_or((label, ""));
    let (exe, subcommands) = EXECUTABLES.iter().copied().find(|(exe, _)| *exe == name)?;
    if subcommand.is_empty() && name == label {
        return Some(Command::new(exe, None));
    }
    let sub = subcommands.iter().copied().find(|sub| *sub == subcommand)?;
    Some(Command::new(exe, Some(sub)))
}

pub(crate) fn stored_command(
    source: &str,
    tool: &str,
    origin: &str,
    label: Option<&str>,
    summary: Option<&str>,
) -> Option<Command> {
    match label {
        Some(label) => parse_label(label),
        None => from_legacy_summary(source, tool, origin, summary?),
    }
}

pub(crate) fn matches_search(
    command: Option<Command>,
    source: &str,
    tool: &str,
    search: &str,
) -> bool {
    search.is_empty()
        || command.is_some_and(|command| command.label().contains(search))
        || [source, tool]
            .iter()
            .any(|name| name.to_lowercase().contains(search))
}

pub(crate) fn captures_command(source: &str, tool_name: &str, category: ToolCategory) -> bool {
    (category == ToolCategory::Shell
        || (source == "OpenClaw" && tool_name.eq_ignore_ascii_case("exec")))
        && !["write_stdin", "command_status", "send_command_input"]
            .iter()
            .any(|name| tool_name.eq_ignore_ascii_case(name))
}

/// Consume only the leading shell words. A list separator, comment, redirection,
/// or unsupported quoting ends the prefix. Quoted literals are borrowed intact.
fn shell_word<'a>(input: &mut &'a str) -> Option<&'a str> {
    *input = input.trim_start_matches([' ', '\t']);
    let first = input.chars().next()?;
    let separator = |c: char| {
        matches!(
            c,
            ' ' | '\t' | '\n' | '&' | '|' | ';' | '<' | '>' | '(' | ')'
        )
    };
    if separator(first) || first == '#' {
        return None;
    }
    if matches!(first, '\'' | '"') {
        let rest = &input[1..];
        let end = rest.find(first)?;
        let (word, tail) = (&rest[..end], &rest[end + 1..]);
        if !tail.chars().next().is_none_or(separator)
            || (first == '"' && word.contains(['$', '`', '\\']))
        {
            return None;
        }
        *input = tail;
        return Some(word);
    }
    let end = input.find(separator).unwrap_or(input.len());
    let (word, tail) = input.split_at(end);
    if word.contains(['\'', '"', '\\']) {
        return None;
    }
    *input = tail;
    Some(word)
}

fn assignment(word: &str) -> bool {
    let Some((name, value)) = word.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && !name.as_bytes()[0].is_ascii_digit()
        && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        && !value.contains(['$', '`'])
}

fn from_words<'a>(
    mut words: impl Iterator<Item = &'a str>,
    shell: bool,
    unwrap_shell: bool,
) -> Option<Command> {
    let mut words = words.by_ref().take(MAX_WORDS);
    let first = if shell {
        words.find(|word| !assignment(word))?
    } else {
        words.next()?
    };
    let (name, subcommands) = executable(first)?;
    let bare = Command::new(name, None);
    if unwrap_shell {
        let script = match name {
            "bash" | "fish" | "sh" | "zsh" => {
                matches!(words.next(), Some("-c" | "-lc" | "-ic" | "-lic"))
                    .then(|| words.next())
                    .flatten()
            }
            "powershell" | "pwsh" => {
                let flag = words.by_ref().find(|flag| {
                    !["-NoLogo", "-NoProfile", "-NonInteractive"]
                        .iter()
                        .any(|option| flag.eq_ignore_ascii_case(option))
                });
                flag.is_some_and(|flag| {
                    flag.eq_ignore_ascii_case("-Command") || flag.eq_ignore_ascii_case("-c")
                })
                .then(|| words.next())
                .flatten()
            }
            "cmd" => {
                let flag = words.by_ref().find(|flag| {
                    !["/d", "/s", "/q"]
                        .iter()
                        .any(|option| flag.eq_ignore_ascii_case(option))
                });
                flag.is_some_and(|flag| flag.eq_ignore_ascii_case("/c"))
                    .then(|| words.next())
                    .flatten()
            }
            _ => None,
        };
        if let Some(label) = script.and_then(|value| from_text(value, false)) {
            return Some(label);
        }
    }
    while let Some(word) = words.next() {
        if name == "git" {
            match word {
                "-C" | "-c" | "--git-dir" | "--work-tree" => {
                    if words.next().is_none() {
                        break;
                    }
                    continue;
                }
                "--no-pager" | "--paginate" | "-p" | "-P" | "--no-optional-locks" => continue,
                _ if ["--git-dir=", "--work-tree="]
                    .iter()
                    .any(|p| word.starts_with(p)) =>
                {
                    continue;
                }
                _ => {}
            }
        }
        let subcommand = subcommands.iter().copied().find(|sub| *sub == word);
        return Some(Command::new(name, subcommand));
    }
    Some(bare)
}

fn from_text(mut text: &str, unwrap_shell: bool) -> Option<Command> {
    if text.len() > MAX_COMMAND_BYTES {
        return None;
    }
    text = text.trim_start_matches([' ', '\t', '\n']);
    from_words(
        std::iter::from_fn(|| shell_word(&mut text)),
        true,
        unwrap_shell,
    )
}

pub(super) fn capture(value: &Value) -> String {
    let command = match value {
        Value::String(text) => from_text(text, true),
        Value::Array(argv) => from_words(argv.iter().map_while(Value::as_str), false, true),
        _ => None,
    };
    command.map(Command::label).unwrap_or_default()
}

pub(crate) fn from_input(input: &Value) -> String {
    ["command", "cmd", "CommandLine", "script"]
        .iter()
        .find_map(|field| input.get(field).filter(|v| v.is_string() || v.is_array()))
        .map(capture)
        .unwrap_or_default()
}

pub(crate) fn from_legacy_summary(
    source: &str,
    tool: &str,
    origin: &str,
    summary: &str,
) -> Option<Command> {
    let known_command_preview = matches!(
        (source, origin),
        ("Claude Code", "hook" | "transcript")
            | ("Codex", "stream" | "transcript")
            | (
                "Copilot CLI"
                    | "Cursor IDE"
                    | "OpenClaw"
                    | "Antigravity"
                    | "Antigravity IDE Extension",
                "transcript"
            )
            | (
                "Hermes" | "Antigravity" | "Antigravity IDE Extension",
                "sqlite"
            )
            | (_, "demo")
    );
    // OpenCode saved a freeform title first. Codex local_shell_call flattened argv.
    if !known_command_preview || tool == "local_shell_call" {
        return None;
    }
    // A word ending at the clipping marker is incomplete. Earlier full words still count.
    from_text(summary, true)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandMetrics {
    pub calls: u64,
    pub timed: u64,
    pub total_elapsed_ms: Option<i64>,
    pub mean_elapsed_ms: Option<i64>,
    pub known_outcomes: u64,
    pub failed: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure_streaks: Option<FailureStreaks>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency: Option<CommandLatency>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub threshold: Option<LatencyThreshold>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcomes: Option<Box<CommandOutcomes>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandOutcomes {
    pub succeeded: OutcomeMetrics,
    pub failed: OutcomeMetrics,
    pub unknown_calls: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutcomeMetrics {
    pub calls: u64,
    pub timed: u64,
    pub total_elapsed_ms: Option<i64>,
}

impl CommandOutcomes {
    fn observe(&mut self, elapsed: Option<i64>, failed: Option<bool>) {
        let bucket = match failed {
            Some(false) => &mut self.succeeded,
            Some(true) => &mut self.failed,
            None => {
                self.unknown_calls += 1;
                return;
            }
        };
        bucket.calls += 1;
        if let Some(ms) = elapsed {
            bucket.timed += 1;
            bucket.total_elapsed_ms = Some(bucket.total_elapsed_ms.unwrap_or(0).saturating_add(ms));
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LatencyThreshold {
    pub at_least_ms: i64,
    // None until a duration is measured. A measured miss counts as zero.
    pub calls: Option<u64>,
    // Require the key even when null so an older collector cannot mimic an untimed report.
    #[serde(deserialize_with = "Option::deserialize")]
    pub total_elapsed_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcomes: Option<ThresholdOutcomes>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThresholdOutcomes {
    pub known_outcomes: u64,
    pub failed: Option<u64>,
    // Require a matching collector even when no qualifying outcome is known.
    #[serde(deserialize_with = "Option::deserialize")]
    pub failed_elapsed_ms: Option<i64>,
    pub unknown_calls: u64,
}

impl LatencyThreshold {
    fn observe(&mut self, elapsed: i64, failed: Option<bool>) {
        let calls = self.calls.get_or_insert(0);
        let total = self.total_elapsed_ms.get_or_insert(0);
        if elapsed < self.at_least_ms {
            return;
        }
        *calls += 1;
        *total = total.saturating_add(elapsed);
        if let Some(outcomes) = &mut self.outcomes {
            if let Some(failed) = failed {
                outcomes.known_outcomes += 1;
                *outcomes.failed.get_or_insert(0) += u64::from(failed);
                let failed_total = outcomes.failed_elapsed_ms.get_or_insert(0);
                if failed {
                    *failed_total = failed_total.saturating_add(elapsed);
                }
            } else {
                outcomes.unknown_calls += 1;
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandLatency {
    pub p50_elapsed_ms: Option<i64>,
    pub p95_elapsed_ms: Option<i64>,
}

impl CommandLatency {
    pub(crate) fn from_samples(samples: &mut [i64]) -> Self {
        Self {
            p50_elapsed_ms: super::percentile_mut(samples, 50),
            p95_elapsed_ms: super::percentile_95_mut(samples),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandRow {
    pub name: String,
    pub current: CommandMetrics,
    pub previous: CommandMetrics,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandFilter {
    pub name: String,
    pub previous: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CommandCoverage {
    pub shell_calls: u64,
    pub identified_calls: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CommandStats {
    pub rows: Vec<CommandRow>,
    pub current: CommandCoverage,
    pub previous: Option<CommandCoverage>,
    pub undated_calls: u64,
    pub future_calls: u64,
}

/// Single-period CLI response containing only allowlisted labels and aggregate metrics.
#[derive(Debug, Serialize, Deserialize)]
pub struct CommandReport {
    pub summary: CommandMetrics,
    pub by_command: Vec<(String, CommandMetrics)>,
    // Presence confirms that the collector supports grouping, even for an empty result.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by_model: Option<BTreeMap<String, Vec<ModelMetrics>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by_session: Option<BTreeMap<String, Vec<SessionMetrics>>>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SessionMetrics {
    pub provider: String,
    pub identifier: super::SessionIdentifier,
    pub metrics: CommandMetrics,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ModelMetrics {
    pub provider: String,
    pub model: Option<String>,
    pub metrics: CommandMetrics,
}

// Assign report-local aliases to private names without combining distinct identities
// or sending those names across IPC. Reuse aliases across commands.
#[derive(Default)]
pub(crate) struct ReportLabels {
    sources: BTreeMap<String, String>,
    models: BTreeMap<String, String>,
}

impl ReportLabels {
    pub(crate) fn provider(&mut self, source: &str) -> String {
        use crate::monitor_clients::{client_id, source as catalog_name};
        if let Some(name) = client_id(source).and_then(catalog_name) {
            return name.to_owned();
        }
        let next = self.sources.len() + 1;
        self.sources
            .entry(source.to_owned())
            .or_insert_with(|| format!("Other #{next}"))
            .clone()
    }

    pub(crate) fn model(&mut self, name: String) -> String {
        // Accept model slugs (including namespaces and version tags), never
        // absolute paths, traversal, terminal controls or credential segments.
        if name.len() <= 256
            && !name.contains(":/")
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || "._-+:/@".contains(c))
            && name.split(['/', ':', '@']).all(|part| {
                !matches!(part, "" | "." | "..")
                    && super::redact_summary(part, 256).as_deref() == Some(part)
            })
        {
            return name;
        }
        let next = self.models.len() + 1;
        self.models
            .entry(name)
            .or_insert_with(|| format!("Hidden #{next}"))
            .clone()
    }
}

/// Source/status pairs for already indexed records where the result is explicit.
pub(crate) fn legacy_outcome(source: &str, origin: &str, status: &str) -> Option<bool> {
    let trusted = matches!(
        (source, origin),
        ("Claude Code", "hook" | "transcript") | ("OpenCode", "sqlite")
    ) || origin == ToolCallOrigin::Demo.as_str();
    if !trusted {
        return None;
    }
    match status {
        "failed" => Some(true),
        "completed" => Some(false),
        _ => None,
    }
}

#[derive(Default)]
pub(crate) struct Observation {
    calls: u64,
    timed: u64,
    elapsed_ms: i128,
    known_outcomes: u64,
    failed: u64,
    outcomes: Option<Box<CommandOutcomes>>,
    // Only latency reports retain individual elapsed times.
    samples: Option<Vec<i64>>,
    threshold: Option<LatencyThreshold>,
}

impl Observation {
    pub(crate) fn new(outcomes: bool, latency: bool, at_least_ms: Option<i64>) -> Self {
        Self {
            outcomes: outcomes.then(Box::default),
            samples: latency.then(Vec::new),
            threshold: at_least_ms.map(|at_least_ms| LatencyThreshold {
                at_least_ms,
                calls: None,
                total_elapsed_ms: None,
                outcomes: outcomes.then(ThresholdOutcomes::default),
            }),
            ..Self::default()
        }
    }

    pub(crate) fn observe(&mut self, elapsed: Option<i64>, failed: Option<bool>) {
        self.calls += 1;
        if let Some(elapsed) = elapsed {
            self.timed += 1;
            self.elapsed_ms += i128::from(elapsed);
            if let Some(samples) = &mut self.samples {
                samples.push(elapsed);
            }
            if let Some(threshold) = &mut self.threshold {
                threshold.observe(elapsed, failed);
            }
        }
        if let Some(failed) = failed {
            self.known_outcomes += 1;
            self.failed += u64::from(failed);
        }
        if let Some(outcomes) = &mut self.outcomes {
            outcomes.observe(elapsed, failed);
        }
    }

    pub(crate) fn metrics(self) -> CommandMetrics {
        CommandMetrics {
            calls: self.calls,
            timed: self.timed,
            total_elapsed_ms: (self.timed > 0)
                .then(|| i64::try_from(self.elapsed_ms).unwrap_or(i64::MAX)),
            mean_elapsed_ms: (self.timed > 0)
                .then(|| (self.elapsed_ms / i128::from(self.timed)) as i64),
            known_outcomes: self.known_outcomes,
            failed: self.failed,
            failure_streaks: None,
            latency: self
                .samples
                .map(|mut samples| CommandLatency::from_samples(&mut samples)),
            threshold: self.threshold,
            outcomes: self.outcomes,
        }
    }
}

#[derive(Default)]
pub(crate) struct CommandAggregation {
    stats: CommandStats,
    observations: BTreeMap<Command, [Observation; 2]>,
    cutoff: Option<i64>,
    now: i64,
}

impl CommandAggregation {
    pub(crate) fn new(window: TimeWindow, now: i64) -> Self {
        let cutoff = window.cutoff_ms(now);
        Self {
            stats: CommandStats {
                previous: cutoff.map(|_| CommandCoverage::default()),
                ..CommandStats::default()
            },
            cutoff,
            now,
            ..Self::default()
        }
    }

    pub(crate) fn observe(
        &mut self,
        command: Option<Command>,
        start: Option<i64>,
        elapsed: Option<i64>,
        failed: Option<bool>,
    ) {
        if start.is_some_and(|at| at > self.now) {
            self.stats.future_calls += 1;
            return;
        }
        if start.is_none() {
            self.stats.undated_calls += 1;
            if self.cutoff.is_some() {
                return;
            }
        }
        let (coverage, period) = if let (Some(start), Some(cutoff)) = (start, self.cutoff)
            && start < cutoff
        {
            (
                self.stats
                    .previous
                    .as_mut()
                    .expect("fixed window has comparison"),
                1,
            )
        } else {
            (&mut self.stats.current, 0)
        };
        coverage.shell_calls += 1;

        let Some(command) = command else { return };
        coverage.identified_calls += 1;
        self.observations.entry(command).or_default()[period].observe(elapsed, failed);
    }

    pub(crate) fn finish(mut self) -> CommandStats {
        self.stats.rows = self
            .observations
            .into_iter()
            .map(|(command, [current, previous])| CommandRow {
                name: command.label(),
                current: current.metrics(),
                previous: previous.metrics(),
            })
            .collect();
        self.stats
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn threshold_totals_require_measurements_and_a_matching_collector() {
        for (minimum, sample, calls, total) in [
            (0, None, None, None),
            (0, Some(0), Some(1), Some(0)),
            (1000, Some(999), Some(0), Some(0)),
            (1000, Some(1000), Some(1), Some(1000)),
        ] {
            let mut observed = Observation::new(false, true, Some(minimum));
            observed.observe(sample, None);
            let threshold = observed.metrics().threshold.unwrap();
            assert_eq!(
                (threshold.calls, threshold.total_elapsed_ms),
                (calls, total)
            );
            let mut wire = serde_json::to_value(&threshold).unwrap();
            assert_eq!(
                serde_json::from_value::<LatencyThreshold>(wire.clone()).unwrap(),
                threshold
            );
            wire.as_object_mut().unwrap().remove("total_elapsed_ms");
            assert!(serde_json::from_value::<LatencyThreshold>(wire).is_err());
        }
    }

    #[test]
    fn threshold_outcomes_require_both_a_qualifying_duration_and_a_known_result_for_failures() {
        let mut observed = Observation::new(true, true, Some(1000));
        observed.observe(None, Some(true));
        observed.observe(Some(999), Some(true));
        observed.observe(Some(1000), None);
        observed.observe(Some(1000), Some(false));
        observed.observe(Some(1001), Some(true));
        let metrics = observed.metrics();
        assert_eq!(metrics.failed, 3);
        let threshold = metrics.threshold.unwrap();
        assert_eq!(threshold.calls, Some(3));
        assert_eq!(threshold.total_elapsed_ms, Some(3001));
        assert_eq!(
            threshold.outcomes.unwrap(),
            ThresholdOutcomes {
                known_outcomes: 2,
                failed: Some(1),
                failed_elapsed_ms: Some(1001),
                unknown_calls: 1,
            }
        );
    }

    #[test]
    fn outcome_timing_keeps_unknown_terminal_spans_only_in_the_ordinary_total() {
        let mut observed = Observation::new(true, false, None);
        observed.observe(Some(350), None);
        observed.observe(None, Some(true));
        observed.observe(Some(0), Some(false));
        let metrics = observed.metrics();
        assert_eq!(metrics.total_elapsed_ms, Some(350));
        assert_eq!(metrics.timed, 2);
        let outcomes = metrics.outcomes.unwrap();
        assert_eq!(outcomes.unknown_calls, 1);
        assert_eq!(outcomes.failed.calls, 1);
        assert_eq!(outcomes.failed.timed, 0);
        assert_eq!(outcomes.failed.total_elapsed_ms, None);
        assert_eq!(outcomes.succeeded.calls, 1);
        assert_eq!(outcomes.succeeded.timed, 1);
        assert_eq!(outcomes.succeeded.total_elapsed_ms, Some(0));
    }

    #[test]
    fn command_latency_selects_observed_values_at_nearest_ranks() {
        for n in [0, 1, 2, 3, 19, 20, 21, 39, 40, 41, 200, 211] {
            let mut samples: Vec<_> = (0..n).rev().collect();
            let latency = CommandLatency::from_samples(&mut samples);
            assert_eq!(latency.p50_elapsed_ms, (n > 0).then_some((n - 1) / 2));
            assert_eq!(latency.p95_elapsed_ms, (n > 0).then_some(n - n / 20 - 1));
        }
        let ties = CommandLatency::from_samples(&mut [i64::MAX, 0, i64::MAX, 0]);
        assert_eq!(ties.p50_elapsed_ms, Some(0));
        assert_eq!(ties.p95_elapsed_ms, Some(i64::MAX));
    }

    #[test]
    fn labels_use_only_fixed_executable_and_subcommand_names() {
        let examples = [
            (json!("git status --porcelain=2"), "git status"),
            (json!("git diff -- /private/file"), "git diff"),
            (
                json!([
                    "/bin/zsh",
                    "-lc",
                    "git -C '/private/path' --no-pager diff --stat"
                ]),
                "git diff",
            ),
            (
                json!("/bin/bash -lc 'git status; printf fixture'"),
                "git status",
            ),
            (
                json!("KEY=fixture /usr/bin/git -c alias.secret=fixture status"),
                "git status",
            ),
            (
                json!(["git", "--work-tree", "/private/file", "status"]),
                "git status",
            ),
            (json!("git --no-pager show"), "git show"),
            (json!("npm run secret-script-name"), "npm run"),
            (json!(r#"python3 -c 'print("private payload")'"#), "python3"),
            (json!("prog-fixture --token=secret"), ""),
            (json!("echo fixture && git status"), "echo"),
            (json!("$(printf git) status"), ""),
            (json!("git -C /private/path secret-action"), "git"),
            (json!("git status…"), "git"),
            (json!({"command": "git diff"}), ""),
            (
                json!([r"C:\Program Files\Git\bin\GIT.EXE", "status", "--short"]),
                "git status",
            ),
            (
                json!([
                    r"C:\Program Files\PowerShell\7\pwsh.exe",
                    "-NoProfile",
                    "-Command",
                    "git diff --stat"
                ]),
                "git diff",
            ),
            (json!(["cmd.exe", "/d", "/C", "git status"]), "git status"),
            (json!("x".repeat(MAX_COMMAND_BYTES + 1)), ""),
        ];
        for (input, label) in examples {
            assert_eq!(capture(&input), label);
        }
        assert!(captures_command("OpenClaw", "exec", ToolCategory::Other));
        assert!(!captures_command("Codex", "exec", ToolCategory::Other));
        assert!(parse_label("git status private-argument").is_none());
        assert!(parse_label("/private/git status").is_none());
        assert!(parse_label("git secret-action").is_none());
        assert!(parse_label("git ").is_none());
    }
}
