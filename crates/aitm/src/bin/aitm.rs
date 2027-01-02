use aitm::{ipc::*, *};
use anyhow::{Context, Result, ensure};
use std::io::{self, BufRead, Read, Write};

#[path = "aitm/snapshot.rs"]
mod snapshot;

const HELP: &str = "Usage: aitm doctor [--source SOURCE] [--session ID] [--json] [--fix | --repair ACTION] | chrome unregister | snapshot [--live-models [--min-wait-seconds N] | --live-sessions [--provider NAME] [--model NAME] [--wait-age] | --running-models | --running-sessions | (--waiting-models | --waiting-sessions) [--min-wait-seconds N | --unmeasured-wait-only] [--provider NAME] [--model NAME] [--wait-reason approval|input] [--wait-age]] [--json] | rescan | monitor-clients | usage [dashboard [--compare-models | --compare-model-components | --compare-model-cache | --compare-sessions | --compare-session-components | --compare-session-cache | --compare-session-averages | --compare-components] [--json] | subscriptions | --client ID] [--search TEXT] [--page N] [--refresh] | tool-calls [--help] | replay [--client ID] < events.jsonl | hook | demo | observe/unobserve SOURCE | ack/undo SOURCE SESSION RESULT | ack-issue/undo-issue SOURCE SESSION | ack-all-issues | focus/refresh-browser/reopen-browser SOURCE SESSION | update [--check] [--json] [--yes]";

#[cfg(windows)]
#[path = "aitm/windows_preview.rs"]
mod windows_preview;

const DOCTOR_HELP: &str =
    "Usage: aitm doctor [--source SOURCE] [--session ID] [--json] [--fix | --repair ACTION]
Run a read-only diagnosis of all sources, one source, or one session.
Use the exact source shown in AITM. Add --json for a redacted report.

  --fix            Apply safe repairs in scope and verify each result.
                   Never resume a paused source, clear failed runs, or open tabs.
  --repair ACTION  Choose restart, resume, rescan, resync, or register-host.
                   Rescan and resync require a session. Resume requires a source.

Exit 0 for diagnosis or at least one verified repair. Exit 2 if no repair was verified.";

const TOOL_CALLS_HELP: &str = "Usage:
  aitm tool-calls [--source S] [--session ID] [--model NAME]
                  [--since 1h|24h|7d|30d|all] [--search TEXT] [--json]
                  [--tool NAME] [--canonical] [--status ST] [--limit N] [--offset N] [--oldest]
  aitm tool-calls --stats [--canonical | --by-command [--failure-streaks | [--by-model | --by-session] [--latency [--at-least-ms N [--outcomes [--rank-failed-time [--limit N]]]] | --outcomes]]]
                  [--source S] [--session ID] [--model NAME]
                  [--since 1h|24h|7d|30d|all] [--search TEXT] [--json]
--model matches the exact, case-sensitive model recorded on each call before paging
or aggregation. Calls without a model are excluded. Use --source to select a provider.
Model filtering requires the matching collector.
List mode: --canonical matches --tool against canonical names.
Stats mode: --canonical groups by canonical tool name. --by-command groups shell calls
by recognized command or Unclassified. Both use the full filtered set (default period: all).
Command failures count only known outcomes. Total and mean elapsed time in milliseconds
use timed calls only. Missing measurements are unavailable (null in JSON).
Add --by-model to --stats --by-command for each command's provider and exact model
groups. Missing models are unreported (null in JSON). Combine with --outcomes to
split each group's measured time by result. Requires the matching collector.
Add --by-session to --stats --by-command to compare sessions within each command.
Use --source and --model to narrow the report. Each row shows the provider and a
searchable session ID, a private reference or unreported (null in JSON). Supports
--latency or --outcomes and requires the matching collector.
Add --outcomes to --stats --by-command for succeeded and failed calls, timed counts
and summed elapsed milliseconds per label and overall. Unknown outcomes are counted
separately. Totals sum measured spans, including overlaps, and can exceed wall time.
Add --latency to --stats --by-command for P50 and P95 elapsed milliseconds per label.
Combine with --by-model or --by-session for percentiles and timed counts per group.
Add --at-least-ms N to --latency to count calls lasting at least N milliseconds
out of timed calls per group, per command and overall. N is a nonnegative integer.
slow_total sums the full durations of those calls (threshold.total_elapsed_ms in JSON).
Overlapping calls each count. With timed calls but no matches the sum is 0ms.
No timed calls means unavailable (null in JSON). Requires the matching collector.
Add --outcomes to --latency --at-least-ms N to see failures among slow calls with
known results. slow_failed_total sums their failed durations in milliseconds
(threshold.outcomes.failed_elapsed_ms in JSON). Unknown results count separately.
With no known slow results, both failure metrics are unavailable (null in JSON).
Known slow results with no failures give 0ms.
Add --rank-failed-time to this combination to sort commands by slow_failed_total
descending, unavailable last. Ties use call count descending, then command name.
With this ranking, --limit N shows the first N commands (N > 0). The summary
still includes all matching calls.
With --by-session, this combination ranks sessions within each command by
slow_failed_total descending, unavailable last. Ties keep the usual session order.
These timings describe observed calls and do not establish the cause of a delay.
Use all n timed calls after filters and before pagination, including zero. Each percentile
is the value at rank ceil(p*n/100) in ascending order, starting at rank 1.
Add --failure-streaks to --stats --by-command to rank by calls in runs of 2+ consecutive
known failures of the same label per source and session, in start order. Model or search gaps,
other calls, tied starts and observed overlaps break runs. Streak time sums timed calls.";

fn doctor_command(mut args: impl Iterator<Item = String>) -> Result<()> {
    let mut target = doctor::Target::default();
    let mut action = None;
    let mut json = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{DOCTOR_HELP}");
                return Ok(());
            }
            "--source" | "--session" => {
                let value = args
                    .next()
                    .filter(|v| !v.is_empty() && !v.starts_with("--"))
                    .context("missing option value")?;
                let field = if arg == "--source" {
                    &mut target.source
                } else {
                    &mut target.session
                };
                ensure!(field.replace(value).is_none(), "duplicate selector");
            }
            "--json" => json = true,
            "--fix" | "--repair" => {
                ensure!(action.is_none(), "select one repair");
                action = Some(if arg == "--fix" {
                    doctor::Action::Fix
                } else {
                    let value = args.next().context("missing repair name")?;
                    doctor::Action::ALL
                        .into_iter()
                        .find(|a| a.flag() == value && *a != doctor::Action::Fix)
                        .context("unknown repair; see aitm doctor --help")?
                });
            }
            _ => anyhow::bail!("unknown doctor option; see aitm doctor --help"),
        }
    }
    let report = if let Some(a) = action {
        if !json {
            eprintln!("Requested {}", a.flag());
        }
        doctor::repair(target, a)?
    } else {
        doctor::diagnose(target)?
    };
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        let loc = locale::Locale::En;
        let scope = report
            .summary
            .as_ref()
            .map_or(doctor::Scope::Global, |s| s.scope);
        println!(
            "Observation Doctor · {} · app {} ({})",
            report.checked_at, report.app_version, report.app_build
        );
        if let Some(v) = &report.collector_version {
            println!(
                "Collector {} ({})",
                v,
                report.collector_build.as_deref().unwrap_or("unknown build")
            );
        }
        for c in &report.checks {
            println!(
                "{} · {}{}",
                c.component,
                c.label(loc),
                c.at.map(|at| format!(" · {at}")).unwrap_or_default()
            );
        }
        if let Some(summary) = &report.summary
            && summary.scope != doctor::Scope::Session
        {
            println!(
                "{} · {} observation issues · {} fixable · {} manual · {} paused · {} failed",
                if summary.scope == doctor::Scope::Global {
                    "Summary (all sources)"
                } else {
                    "Summary (selected source)"
                },
                summary.issue_sessions,
                summary.fixable_total,
                summary.manual_sessions,
                summary.paused_sessions,
                summary.failed_sessions
            );
            for item in &summary.items {
                if item.fixable > 0 {
                    println!(
                        "  - {} · {} · {} ({} fixable)",
                        item.component,
                        item.finding.label(loc),
                        item.count,
                        item.fixable
                    );
                } else {
                    println!(
                        "  - {} · {} · {}",
                        item.component,
                        item.finding.label(loc),
                        item.count
                    );
                }
            }
        }
        for hint in &report.guidance {
            println!("{}", hint.label(loc));
        }
        for action in &report.actions {
            println!(
                "{} · {}",
                action.label_for_scope(scope, loc),
                if *action == doctor::Action::Fix {
                    "--fix".into()
                } else {
                    format!("--repair {}", action.flag())
                }
            );
        }
        if let Some(f) = report.repair {
            println!("{}", f.label(loc));
        }
        if let Some(rs) = &report.repair_summary {
            println!(
                "Repair summary · fixed {}/{} · unchanged {} · failed {} · remaining issues {}",
                rs.fixed, rs.attempted, rs.unchanged, rs.failed, rs.remaining_issues
            );
            for item in &rs.items {
                println!(
                    "  - {} · {} · {} ({})",
                    item.component,
                    item.status.label(loc),
                    item.finding.label(loc),
                    item.count
                );
            }
        }
    }
    if report.repair.is_some_and(|f| !f.is_verified_repair()) {
        std::process::exit(2);
    }
    Ok(())
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some(kind @ ("codex" | "ollama")) => {
            let id = args
                .next()
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            aitm::streams::ingest_stream(
                if kind == "codex" { "Codex" } else { "Ollama" },
                id,
                io::stdin().lock(),
            )?;
        }
        Some("openclaw") => aitm::inventory::openclaw()?,
        Some("orca") => {
            let worktree = match args.next().as_deref() {
                None => None,
                Some("--worktree") => Some(args.next().context("missing Orca worktree selector")?),
                Some(_) => anyhow::bail!("usage: aitm orca [--worktree SELECTOR]"),
            };
            ensure!(args.next().is_none(), "unexpected Orca argument");
            aitm::inventory::orca(worktree)?;
        }
        Some("focus") => {
            send(Request::Focus {
                source: args.next().context("missing source")?,
                session: args.next().context("missing session")?,
            })?;
        }
        Some("refresh-browser") => {
            send(Request::RefreshBrowser {
                source: args.next().context("missing source")?,
                session: args.next().context("missing session")?,
            })?;
        }
        Some("reopen-browser") => {
            send(Request::ReopenBrowser {
                source: args.next().context("missing source")?,
                session: args.next().context("missing session")?,
            })?;
        }
        Some("rescan") => {
            ensure!(args.next().is_none(), "unexpected rescan argument");
            send(Request::Rescan)?;
        }
        Some("schema") => println!(
            "{}",
            serde_json::to_string_pretty(&schemars::schema_for!(Event))?
        ),
        Some("doctor") => doctor_command(args)?,
        Some("chrome") => {
            let usage = "Usage: aitm chrome unregister";
            match (args.next().as_deref(), args.next()) {
                (Some("unregister"), None) => {
                    setup::unregister_chrome_host()?;
                    println!(
                        "Cleared Chrome native host registration for {}",
                        setup::CHROME_HOST
                    );
                }
                (Some("-h" | "--help"), None) => println!("{usage}"),
                _ => anyhow::bail!("{usage}"),
            }
        }
        Some("snapshot") => snapshot::run(args)?,
        Some("usage") => {
            let mut args = args.peekable();
            if args.peek().is_some_and(|a| a == "dashboard") {
                args.next();
                return usage::dashboard::print_report(args);
            }
            if args.peek().is_some_and(|a| a == "subscriptions") {
                args.next();
                return usage::quota_attribution::print_subscriptions_report(args);
            }
            let mut query = usage::Query::default();
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "--client" => query.client = Some(args.next().context("missing client ID")?),
                    "--search" => query.search = args.next().context("missing search text")?,
                    "--page" => {
                        let page: usize = args.next().context("missing page number")?.parse()?;
                        query.page = page.checked_sub(1).context("page numbers start at 1")?;
                    }
                    "--refresh" => query.refresh = true,
                    _ => anyhow::bail!("unknown usage option {arg}"),
                }
            }
            let page = send(Request::Usage { query })?
                .usage
                .context("missing usage report")?;
            println!("{}", serde_json::to_string_pretty(&page)?);
        }
        Some("tool-calls") => run_tool_calls(args)?,
        Some("replay") => {
            let source = match args.next().as_deref() {
                None => None,
                Some("--client") => {
                    let id = args.next().context("missing client ID")?;
                    Some(
                        monitor_clients::source(&id)
                            .with_context(|| format!("unknown monitor client: {id}"))?,
                    )
                }
                _ => anyhow::bail!("usage: aitm replay [--client ID] < events.jsonl"),
            };
            ensure!(args.next().is_none(), "unexpected replay argument");
            for line in io::stdin().lock().lines() {
                let line = line?;
                if !line.trim().is_empty() {
                    let event = match source {
                        Some(source) => {
                            let mut value: serde_json::Value = serde_json::from_str(&line)?;
                            value
                                .as_object_mut()
                                .context("expected a session event object")?
                                .insert("source_id".into(), source.into());
                            serde_json::from_value(value)?
                        }
                        None => serde_json::from_str(&line)?,
                    };
                    send(Request::Ingest { event })?;
                }
            }
        }
        Some("monitor-clients") => {
            ensure!(args.next().is_none(), "unexpected monitor-clients argument");
            println!(
                "{}",
                serde_json::to_string_pretty(
                    &monitor_clients::sources().collect::<std::collections::BTreeMap<_, _>>()
                )?
            );
        }
        #[cfg(target_os = "macos")]
        Some("permission-claude") => {
            if args.next().is_none() {
                aitm::permission::run_hook();
            }
        }
        Some("hook") => {
            let mut hook: aitm::hooks::Hook =
                serde_json::from_reader(io::stdin().take(4 * 1024 * 1024))?;
            hook.prompt = if hook.hook_event_name == "UserPromptSubmit" {
                hook.prompt.map(|raw| {
                    let stripped = aitm::prompt::strip_injected_context(&raw);
                    let limit = stripped.floor_char_boundary(4096);
                    stripped[..limit].to_owned()
                })
            } else {
                None
            };
            hook.sanitize_for_ipc();
            hook.process = aitm::process::claude_ancestor();
            send(Request::Hook { hook })?;
        }
        Some("demo") => match args.next().as_deref() {
            #[cfg(windows)]
            Some("--preview") => {
                ensure!(args.next().is_none(), "usage: aitm demo --preview");
                windows_preview::run(demo_fixture(locale::current()).sessions.len())?;
            }
            flag => demo(flag == Some("--live"))?,
        },
        Some(mode @ ("observe" | "unobserve")) => {
            let source = args.next().context("missing source")?;
            send(Request::Observe {
                source,
                enabled: mode == "observe",
            })?;
        }
        Some(mode @ ("ack" | "undo")) => {
            let value = mode == "ack";
            let source = args.next().context("missing source")?;
            let session = args.next().context("missing session")?;
            let result = args.next().context("missing result")?;
            send(Request::Ack {
                source,
                session,
                result,
                value,
            })?;
        }
        Some(mode @ ("ack-issue" | "undo-issue")) => {
            let acknowledged = mode == "ack-issue";
            let source = args.next().context("missing source")?;
            let session = args.next().context("missing session")?;
            send(Request::AckIssue {
                source,
                session,
                acknowledged,
            })?;
        }
        Some("ack-all-issues") => {
            ensure!(args.next().is_none(), "unexpected ack-all-issues argument");
            send(Request::AckAllIssues { sessions: None })?;
        }
        Some("update") => run_update(args)?,
        Some("--version" | "-V") => println!("aitm {}", env!("CARGO_PKG_VERSION")),
        Some("--help" | "-h") => println!("{HELP}"),
        None => native()?,
        Some(origin) if origin.starts_with("chrome-extension://") => native()?,
        _ => anyhow::bail!("{HELP}"),
    }
    Ok(())
}
fn read_native(reader: &mut impl Read) -> Result<Option<Vec<u8>>> {
    let mut header = [0; 4];
    if reader.read(&mut header[..1])? == 0 {
        return Ok(None);
    }
    reader.read_exact(&mut header[1..])?;
    let n = u32::from_ne_bytes(header) as usize;
    ensure!(n <= 262144, "frame too large");
    let mut data = vec![0; n];
    reader.read_exact(&mut data)?;
    Ok(Some(data))
}
fn write_native(output: &mut impl Write, value: &impl serde::Serialize) -> Result<()> {
    let data = serde_json::to_vec(value)?;
    output.write_all(&(data.len() as u32).to_ne_bytes())?;
    output.write_all(&data)?;
    output.flush()?;
    Ok(())
}
#[derive(serde::Deserialize)]
#[serde(untagged)]
enum NativeInput {
    Event(Box<Event>),
    Control(NativeControl),
}
#[derive(serde::Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum NativeControl {
    Listen { profile: String },
}
fn native() -> Result<()> {
    #[cfg(unix)]
    use interprocess::local_socket::prelude::*;
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    while let Some(data) = read_native(&mut input)? {
        let result = match serde_json::from_slice::<NativeInput>(&data) {
            Ok(NativeInput::Event(event)) => send(Request::Ingest { event }).map(|_| ()),
            Ok(NativeInput::Control(NativeControl::Listen { profile })) => {
                let mut stream = connect(Request::ListenBrowser { profile })?;
                #[cfg(unix)]
                stream.set_recv_timeout(Some(std::time::Duration::from_secs(20)))?;
                loop {
                    let command: navigation::BrowserCommand = read_json(&mut stream, 8192)?;
                    write_native(&mut output, &command)?;
                    let Some(data) = read_native(&mut input)? else {
                        return Ok(());
                    };
                    write_json(
                        &mut stream,
                        &serde_json::from_slice::<navigation::BrowserAck>(&data)?,
                    )?;
                }
            }
            Err(e) => Err(e.into()),
        };
        write_native(
            &mut output,
            &serde_json::json!({"ok":result.is_ok(),"error":result.err().map(|e|e.to_string())}),
        )?;
    }
    Ok(())
}
struct DemoSession {
    source_prefix: &'static str,
    title: &'static str,
    phase: Phase,
    ctx: u64,
    prompt: Option<&'static str>,
}

struct DemoSpan {
    call: &'static str,
    label: &'static str,
    parents: &'static [&'static str],
    begin: i64,
    finish: Option<i64>,
    phase: Phase,
}

struct DemoFixture {
    source_suffix: &'static str,
    evidence: &'static str,
    graph_session: &'static str,
    sessions: [DemoSession; 9],
    spans: [DemoSpan; 7],
}

fn demo_fixture(locale: aitm::locale::Locale) -> DemoFixture {
    use aitm::locale::{CoreMsg, core_tr_for as c};
    DemoFixture {
        source_suffix: c(locale, CoreMsg::DemoSourceSuffix),
        evidence: c(locale, CoreMsg::DemoEvidence),
        graph_session: c(locale, CoreMsg::DemoSessionTestHardening),
        sessions: [
            DemoSession {
                source_prefix: "Claude Code",
                title: c(locale, CoreMsg::DemoSessionFixLogin),
                phase: Phase::Waiting,
                ctx: 71,
                prompt: Some(c(locale, CoreMsg::DemoSessionFixLoginPrompt)),
            },
            DemoSession {
                source_prefix: "OpenClaw",
                title: c(locale, CoreMsg::DemoSessionNewsBot),
                phase: Phase::Waiting,
                ctx: 0,
                prompt: None,
            },
            DemoSession {
                source_prefix: "Codex",
                title: c(locale, CoreMsg::DemoSessionTestHardening),
                phase: Phase::Generating,
                ctx: 75,
                prompt: Some(c(locale, CoreMsg::DemoSessionTestHardeningPrompt)),
            },
            DemoSession {
                source_prefix: "Codex",
                title: c(locale, CoreMsg::DemoSessionMigrationReview),
                phase: Phase::Generating,
                ctx: 50,
                prompt: None,
            },
            DemoSession {
                source_prefix: "Hermes",
                title: c(locale, CoreMsg::DemoSessionGatherMaterials),
                phase: Phase::Tool,
                ctx: 84,
                prompt: None,
            },
            DemoSession {
                source_prefix: "ChatGPT",
                title: c(locale, CoreMsg::DemoSessionMarketResearch),
                phase: Phase::Generating,
                ctx: 0,
                prompt: None,
            },
            DemoSession {
                source_prefix: "Gemini",
                title: c(locale, CoreMsg::DemoSessionDraftDocs),
                phase: Phase::Ready,
                ctx: 0,
                prompt: None,
            },
            DemoSession {
                source_prefix: "Claude",
                title: c(locale, CoreMsg::DemoSessionCodeReview),
                phase: Phase::Ready,
                ctx: 0,
                prompt: None,
            },
            DemoSession {
                source_prefix: "Grok",
                title: c(locale, CoreMsg::DemoSessionCompetitorAnalysis),
                phase: Phase::Gap,
                ctx: 0,
                prompt: None,
            },
        ],
        spans: [
            DemoSpan {
                call: "request",
                label: c(locale, CoreMsg::DemoSpanRequest),
                parents: &[],
                begin: 650,
                finish: Some(636),
                phase: Phase::Submitted,
            },
            DemoSpan {
                call: "scan",
                label: c(locale, CoreMsg::DemoSpanScan),
                parents: &["request"],
                begin: 636,
                finish: Some(510),
                phase: Phase::Tool,
            },
            DemoSpan {
                call: "tests",
                label: c(locale, CoreMsg::DemoSpanTests),
                parents: &["scan"],
                begin: 510,
                finish: Some(470),
                phase: Phase::Tool,
            },
            DemoSpan {
                call: "docs",
                label: c(locale, CoreMsg::DemoSpanDocs),
                parents: &["scan"],
                begin: 510,
                finish: Some(482),
                phase: Phase::Tool,
            },
            DemoSpan {
                call: "patch",
                label: c(locale, CoreMsg::DemoSpanPatch),
                parents: &["tests", "docs"],
                begin: 469,
                finish: Some(335),
                phase: Phase::Tool,
            },
            DemoSpan {
                call: "test",
                label: c(locale, CoreMsg::DemoSpanTest),
                parents: &["patch"],
                begin: 335,
                finish: Some(235),
                phase: Phase::Tool,
            },
            DemoSpan {
                call: "model",
                label: c(locale, CoreMsg::DemoSpanModel),
                parents: &["test"],
                begin: 235,
                finish: None,
                phase: Phase::Generating,
            },
        ],
    }
}

fn demo(live: bool) -> Result<()> {
    let fixture = demo_fixture(aitm::locale::current());
    let mut streams = Vec::new();
    let now = chrono::Utc::now();
    let epoch = now.timestamp_millis();
    for item in &fixture.sessions {
        let source = format!("{} · {}", item.source_prefix, fixture.source_suffix);
        let session = item.title;
        let phase = item.phase;
        let ctx = item.ctx;
        let run = format!("demo-{epoch}");
        let observer = format!("demo-{session}");
        let mut steps = vec![
            (650, Change::Submitted),
            (480, Change::Tool),
            (235, Change::Generating),
        ];
        if ctx > 0 {
            steps.push((
                230,
                Change::Metrics {
                    tokens: 0,
                    estimated: false,
                    context: Some(ctx * 1280),
                    limit: Some(128000),
                    input_total: Some(640000),
                    output_total: Some(28000),
                    engine_tps: None,
                    response_tps: None,
                },
            ));
        }
        match phase {
            Phase::Waiting => steps.push((
                105,
                Change::Waiting {
                    reason: "approval".into(),
                },
            )),
            Phase::Tool => steps.push((160, Change::Tool)),
            Phase::Ready => {
                steps.push((
                    45,
                    Change::Ready {
                        result_id: "result".into(),
                        historical: false,
                    },
                ));
                steps.push((
                    45,
                    Change::Ended {
                        outcome: Outcome::Completed,
                    },
                ));
            }
            Phase::Gap => steps.push((180, Change::Lost)),
            Phase::Generating if source.starts_with("Codex") => {
                let tenths = if ctx == 75 { 426 } else { 183 };
                for tick in 0..60 {
                    steps.push((59 - tick, demo_metric(tick, tenths)));
                }
                streams.push((
                    source.clone(),
                    session.to_owned(),
                    observer.clone(),
                    run.clone(),
                    tenths,
                    steps.len() as i64,
                ));
            }
            _ => {}
        }
        for (i, (ago, change)) in steps.into_iter().enumerate() {
            send(Request::Ingest {
                event: Box::new(Event {
                    schema_version: 1,
                    event_id: format!("{observer}-{epoch}-{i}"),
                    source_id: source.clone(),
                    session_id: session.into(),
                    observer_id: observer.clone(),
                    epoch,
                    seq: i as i64,
                    observed_at: now - chrono::Duration::seconds(ago),
                    request_id: run.clone(),
                    run_id: run.clone(),
                    call_id: String::new(),
                    evidence: fixture.evidence.into(),
                    change,
                }),
            })?;
        }
        if let Some(prompt_text) = item.prompt {
            let _ = send(Request::UpdatePrompt {
                source: source.clone(),
                session: session.into(),
                request: Some(run.clone()),
                text: prompt_text.into(),
            });
        }
        if session == fixture.graph_session {
            for span in &fixture.spans {
                let event = Event {
                    schema_version: 1,
                    event_id: format!("{observer}-{epoch}-{}", span.call),
                    source_id: source.clone(),
                    session_id: session.into(),
                    observer_id: format!("graph-{observer}-{}", span.call),
                    epoch,
                    seq: 1,
                    observed_at: now,
                    request_id: run.clone(),
                    run_id: run.clone(),
                    call_id: span.call.into(),
                    evidence: fixture.evidence.into(),
                    change: Change::Span(Span {
                        name: span.label.into(),
                        parents: span.parents.iter().copied().map(str::to_owned).collect(),
                        start: epoch - span.begin * 1000,
                        end: span.finish.map(|x| epoch - x * 1000),
                        phase: span.phase,
                    }),
                };
                send(Request::Ingest {
                    event: Box::new(event),
                })?;
            }
        }
    }
    let demo_tools = build_demo_tool_calls(&fixture, epoch);
    if !demo_tools.is_empty() {
        send(Request::RecordToolCalls {
            records: demo_tools,
        })?;
    }
    if live {
        let mut tick = 60;
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            for (source, session, observer, run, tenths, seq) in &mut streams {
                send(Request::Ingest {
                    event: Box::new(Event {
                        schema_version: 1,
                        event_id: format!("{observer}-{epoch}-{seq}"),
                        source_id: source.clone(),
                        session_id: session.clone(),
                        observer_id: observer.clone(),
                        epoch,
                        seq: *seq,
                        observed_at: chrono::Utc::now(),
                        request_id: run.clone(),
                        run_id: run.clone(),
                        call_id: "model".into(),
                        evidence: fixture.evidence.into(),
                        change: demo_metric(tick, *tenths),
                    }),
                })?;
                *seq += 1;
            }
            tick += 1;
        }
    }
    Ok(())
}

fn demo_metric(tick: i64, tenths: i64) -> Change {
    Change::Metrics {
        tokens: (((tick + 1) * tenths / 10) - (tick * tenths / 10)) as u32,
        estimated: true,
        context: None,
        limit: None,
        input_total: None,
        output_total: None,
        engine_tps: None,
        response_tps: None,
    }
}

#[derive(serde::Serialize)]
struct UpdateTargetJson {
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<aitm::update::UnsupportedReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason_message: Option<&'static str>,
}

impl UpdateTargetJson {
    fn from_target(target: &aitm::update::InstallTarget) -> Self {
        match target {
            aitm::update::InstallTarget::MacosAppBundle { app_path } => Self {
                kind: "macos_app_bundle",
                path: Some(app_path.display().to_string()),
                reason: None,
                reason_message: None,
            },
            aitm::update::InstallTarget::MacosApplicationsInstall { app_path } => Self {
                kind: "macos_applications_install",
                path: Some(app_path.display().to_string()),
                reason: None,
                reason_message: None,
            },
            aitm::update::InstallTarget::WindowsPortableDir { install_dir } => Self {
                kind: "windows_portable_dir",
                path: Some(install_dir.display().to_string()),
                reason: None,
                reason_message: None,
            },
            aitm::update::InstallTarget::Unsupported(reason) => Self {
                kind: "unsupported",
                path: None,
                reason: Some(*reason),
                reason_message: Some(reason.message()),
            },
        }
    }
}

#[derive(serde::Serialize)]
struct UpdateReportJson {
    status: &'static str,
    applied: bool,
    current_version: String,
    latest_version: String,
    tag_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    release_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    published_at: Option<String>,
    release_url: String,
    notes: String,
    notes_truncated: bool,
    can_self_update: bool,
    install_target: UpdateTargetJson,
    #[serde(skip_serializing_if = "Option::is_none")]
    asset: Option<aitm::update::ReleaseAsset>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    digest_verified: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
}

fn print_release_notes(notes: &str, truncated: bool) {
    if !notes.is_empty() {
        println!("릴리즈 노트 요약:");
        for line in notes.lines() {
            println!("  {line}");
        }
        if truncated {
            println!("  (전체 변경 내역은 릴리즈 페이지에서 확인하세요.)");
        }
    }
}

fn run_update(args: impl Iterator<Item = String>) -> Result<()> {
    let mut check_only = false;
    let mut json = false;
    for arg in args {
        match arg.as_str() {
            "--check" => check_only = true,
            "--json" => json = true,
            "--yes" | "-y" => {}
            "--help" | "-h" => {
                println!("usage: aitm update [--check] [--json] [--yes]");
                println!("  --check   GitHub 최신 릴리즈만 확인하고 다운로드·설치를 건너뜁니다.");
                println!("  --json    결과를 JSON 형식으로 출력합니다.");
                println!("  --yes     비대화형 업데이트 확인 플래그(기본 동작과 동일).");
                return Ok(());
            }
            _ => anyhow::bail!("usage: aitm update [--check] [--json] [--yes]"),
        }
    }

    let (api_url, policy) = aitm::update::configured_api_endpoint()?;
    let install_target = aitm::update::detect_install_target();
    let outcome = aitm::update::check_latest_release_with(
        &api_url,
        &policy,
        env!("CARGO_PKG_VERSION"),
        aitm::update::Platform::current(),
        install_target.clone(),
    )
    .map_err(|err| {
        if err.is::<aitm::update::ReleaseCheckRequestError>()
            || err.is::<aitm::update::ReleaseCheckReadError>()
        {
            // Keep the existing one-line diagnostic at the CLI boundary.
            anyhow::anyhow!("{err:#}")
        } else {
            err
        }
    })?;

    match outcome {
        aitm::update::CheckOutcome::UpToDate {
            current_version,
            latest_version,
            latest_tag,
            html_url,
            notes,
            notes_truncated,
        } => {
            if json {
                let report = UpdateReportJson {
                    status: "up_to_date",
                    applied: false,
                    current_version,
                    latest_version,
                    tag_name: latest_tag,
                    release_name: None,
                    published_at: None,
                    release_url: html_url,
                    notes,
                    notes_truncated,
                    can_self_update: false,
                    install_target: UpdateTargetJson::from_target(&install_target),
                    asset: None,
                    sha256: None,
                    digest_verified: None,
                    message: Some("이미 최신 버전입니다.".into()),
                };
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!("현재 버전: v{current_version}");
                println!("최신 버전: v{latest_version} ({latest_tag})");
                println!("상태: 최신 버전입니다 (up-to-date)");
                println!("릴리즈: {html_url}");
                print_release_notes(&notes, notes_truncated);
            }
            Ok(())
        }
        aitm::update::CheckOutcome::UpdateAvailable(update) => {
            if check_only {
                if json {
                    let report = UpdateReportJson {
                        status: "update_available",
                        applied: false,
                        current_version: update.current_version.clone(),
                        latest_version: update.latest_version.clone(),
                        tag_name: update.tag_name.clone(),
                        release_name: update.release_name.clone(),
                        published_at: update.published_at.clone(),
                        release_url: update.html_url.clone(),
                        notes: update.notes.clone(),
                        notes_truncated: update.notes_truncated,
                        can_self_update: update.can_self_update(),
                        install_target: UpdateTargetJson::from_target(&update.install_target),
                        asset: update.asset.clone(),
                        sha256: None,
                        digest_verified: None,
                        message: None,
                    };
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    println!("현재 버전: v{}", update.current_version);
                    println!(
                        "최신 버전: v{} ({})",
                        update.latest_version, update.tag_name
                    );
                    println!("상태: 새 버전 사용 가능 (update-available)");
                    println!("릴리즈: {}", update.html_url);
                    if let Some(asset) = &update.asset {
                        let size_text = asset
                            .size
                            .map(|s| format!(" ({})", aitm::update::format_bytes(s)))
                            .unwrap_or_default();
                        let digest_text = if asset.sha256.is_some() {
                            ", SHA-256 검증 가능"
                        } else {
                            ""
                        };
                        println!("패키지: {}{size_text}{digest_text}", asset.name);
                    }
                    if let Some(path) = update.install_target.install_path() {
                        if update.install_target.is_applications_install() {
                            println!("설치 대상 (응용 프로그램 폴더): {}", path.display());
                        } else {
                            println!("설치 경로: {}", path.display());
                        }
                    } else if let Some(reason) = update.install_target.unsupported_reason() {
                        println!("안내: {}", reason.message_for(aitm::locale::Locale::Ko));
                    }
                    print_release_notes(&update.notes, update.notes_truncated);
                }
                return Ok(());
            }

            if !update.can_self_update() {
                let explanation = if let Some(reason) = update.install_target.unsupported_reason() {
                    reason.message_for(aitm::locale::Locale::Ko).to_owned()
                } else {
                    let expected = aitm::update::Platform::current()
                        .expected_asset_name()
                        .unwrap_or("플랫폼 패키지");
                    format!(
                        "이 릴리즈에 현재 플랫폼용 자동 업데이트 파일({expected})이 없습니다. 릴리즈 페이지에서 직접 받아 주세요."
                    )
                };
                if json {
                    let report = UpdateReportJson {
                        status: "manual_update_required",
                        applied: false,
                        current_version: update.current_version.clone(),
                        latest_version: update.latest_version.clone(),
                        tag_name: update.tag_name.clone(),
                        release_name: update.release_name.clone(),
                        published_at: update.published_at.clone(),
                        release_url: update.html_url.clone(),
                        notes: update.notes.clone(),
                        notes_truncated: update.notes_truncated,
                        can_self_update: false,
                        install_target: UpdateTargetJson::from_target(&update.install_target),
                        asset: update.asset.clone(),
                        sha256: None,
                        digest_verified: None,
                        message: Some(explanation),
                    };
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    println!("현재 버전: v{}", update.current_version);
                    println!(
                        "최신 버전: v{} ({})",
                        update.latest_version, update.tag_name
                    );
                    println!("상태: 수동 업데이트 필요 (manual-update-required)");
                    println!("사유: {explanation}");
                    println!("릴리즈: {}", update.html_url);
                    print_release_notes(&update.notes, update.notes_truncated);
                }
                return Ok(());
            }

            let mut announced_download = false;
            let staged = aitm::update::download_and_stage_update(
                &update,
                &policy,
                &std::env::temp_dir(),
                |progress| {
                    if json {
                        return;
                    }
                    match progress {
                        aitm::update::StageProgress::Downloading { .. } => {
                            if !announced_download {
                                announced_download = true;
                                if let Some(asset) = &update.asset {
                                    eprintln!("업데이트 패키지 다운로드 중: {}", asset.name);
                                }
                            }
                        }
                        aitm::update::StageProgress::Verifying => {
                            eprintln!("SHA-256 무결성 검증 중…");
                        }
                        aitm::update::StageProgress::Extracting => {
                            eprintln!("업데이트 패키지 압축 해제 중…");
                        }
                        aitm::update::StageProgress::Validating => {
                            eprintln!("번들 및 실행 파일 구조 검증 중…");
                        }
                    }
                },
            )
            .map_err(|err| {
                if err.is::<aitm::update::PackageDownloadRequestError>() {
                    // Keep the existing one-line diagnostic at the CLI boundary.
                    anyhow::anyhow!("{err:#}")
                } else {
                    err
                }
            })?;

            if let Err(err) = aitm::update::spawn_detached_installer(&staged, false) {
                let _ = std::fs::remove_dir_all(&staged.staging_root);
                return Err(err);
            }

            let applying_message = if staged.target.is_applications_install() {
                "응용 프로그램 폴더에 백그라운드 설치를 시작했습니다. 잠시 후 새 버전이 적용됩니다."
            } else {
                "백그라운드 교체를 시작했습니다. 잠시 후 새 버전이 적용됩니다."
            };

            if json {
                let report = UpdateReportJson {
                    status: "applying",
                    applied: true,
                    current_version: update.current_version.clone(),
                    latest_version: update.latest_version.clone(),
                    tag_name: update.tag_name.clone(),
                    release_name: update.release_name.clone(),
                    published_at: update.published_at.clone(),
                    release_url: update.html_url.clone(),
                    notes: update.notes.clone(),
                    notes_truncated: update.notes_truncated,
                    can_self_update: true,
                    install_target: UpdateTargetJson::from_target(&update.install_target),
                    asset: update.asset.clone(),
                    sha256: Some(staged.sha256),
                    digest_verified: Some(staged.digest_verified),
                    message: Some(applying_message.into()),
                };
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!("현재 버전: v{}", update.current_version);
                println!(
                    "최신 버전: v{} ({})",
                    update.latest_version, update.tag_name
                );
                println!("상태: 업데이트 적용 중 (applying)");
                if let Some(path) = staged.target.install_path() {
                    if staged.target.is_applications_install() {
                        println!("설치 대상 (응용 프로그램 폴더): {}", path.display());
                    } else {
                        println!("설치 경로: {}", path.display());
                    }
                }
                println!(
                    "SHA-256: {} ({})",
                    staged.sha256,
                    if staged.digest_verified {
                        "무결성 검증 완료"
                    } else {
                        "압축 구조 검증 완료"
                    }
                );
                println!("릴리즈: {}", update.html_url);
                println!("{applying_message}");
            }
            Ok(())
        }
    }
}

const STREAK_DEFINITION: &str = "Maximal runs of 2+ consecutive known failures of one label per source and session, in start order";
const FAILED_TIME_ORDER: &str =
    "Failed slow time descending, unavailable last, then calls descending, then command name";
const STREAK_ORDER: &str = "Streak calls descending, then calls descending, then command name";

#[derive(serde::Serialize)]
struct ModelStatsLine {
    provider: String,
    model: Option<String>,
    #[serde(flatten)]
    stats: CommandStatsLine,
}

#[derive(serde::Serialize)]
struct SessionStatsLine {
    provider: String,
    #[serde(flatten)]
    identifier: tool_calls::SessionIdentifier,
    #[serde(flatten)]
    stats: CommandStatsLine,
}

#[derive(serde::Serialize)]
struct CommandLine {
    command: String,
    #[serde(flatten)]
    stats: CommandStatsLine,
    #[serde(skip_serializing_if = "Option::is_none")]
    by_model: Option<Vec<ModelStatsLine>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    by_session: Option<Vec<SessionStatsLine>>,
}

#[derive(serde::Serialize)]
struct CommandStatsLine {
    calls: u64,
    known_outcomes: u64,
    failed: Option<u64>,
    timed: u64,
    total_elapsed_ms: Option<i64>,
    mean_elapsed_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    failure_streaks: Option<tool_calls::commands::FailureStreaks>,
    #[serde(flatten)]
    latency: Option<tool_calls::commands::CommandLatency>,
    #[serde(skip_serializing_if = "Option::is_none")]
    threshold: Option<tool_calls::commands::LatencyThreshold>,
    #[serde(skip_serializing_if = "Option::is_none")]
    outcomes: Option<Box<tool_calls::commands::CommandOutcomes>>,
}

impl CommandStatsLine {
    fn new(metrics: tool_calls::commands::CommandMetrics) -> Self {
        Self {
            calls: metrics.calls,
            known_outcomes: metrics.known_outcomes,
            failed: (metrics.known_outcomes > 0).then_some(metrics.failed),
            timed: metrics.timed,
            total_elapsed_ms: metrics.total_elapsed_ms,
            mean_elapsed_ms: metrics.mean_elapsed_ms,
            failure_streaks: metrics.failure_streaks,
            latency: metrics.latency,
            threshold: metrics.threshold,
            outcomes: metrics.outcomes,
        }
    }

    fn print_metrics(&self, label: &str, indent: &str) {
        let ms =
            |value: Option<i64>| value.map_or_else(|| "unavailable".into(), |v| format!("{v}ms"));
        print!(
            "{indent}{label:<24} calls={}  known={}  failed={}  timed={}  total={}  mean={}",
            self.calls,
            self.known_outcomes,
            self.failed
                .map_or_else(|| "unavailable".into(), |v| v.to_string()),
            self.timed,
            ms(self.total_elapsed_ms),
            ms(self.mean_elapsed_ms)
        );
        if let Some(latency) = &self.latency {
            print!(
                "  p50={}  p95={}",
                ms(latency.p50_elapsed_ms),
                ms(latency.p95_elapsed_ms)
            );
        }
        if let Some(threshold) = &self.threshold {
            let count = threshold.calls.map_or_else(
                || "unavailable".into(),
                |calls| format!("{calls}/{}", self.timed),
            );
            print!(
                "  slow(>={}ms)={count}  slow_total={}",
                threshold.at_least_ms,
                ms(threshold.total_elapsed_ms)
            );
            if let Some(outcomes) = &threshold.outcomes {
                let failed = outcomes.failed.map_or_else(
                    || "unavailable".into(),
                    |n| format!("{n}/{}", outcomes.known_outcomes),
                );
                print!(
                    "  slow_failed={failed}  slow_unknown={}  slow_failed_total={}",
                    outcomes.unknown_calls,
                    ms(outcomes.failed_elapsed_ms)
                );
            }
        }
        if let Some(streaks) = self.failure_streaks {
            print!(
                "  | runs={}  streak_calls={}  streak_timed={}  streak_total={}",
                streaks.runs,
                streaks.calls,
                streaks.timed,
                ms(streaks.total_elapsed_ms)
            );
        }
        println!();
        if let Some(outcomes) = &self.outcomes {
            for (name, bucket) in [
                ("succeeded", &outcomes.succeeded),
                ("failed", &outcomes.failed),
            ] {
                println!(
                    "{indent}  {name:<22} calls={}  timed={}  total={}",
                    bucket.calls,
                    bucket.timed,
                    ms(bucket.total_elapsed_ms)
                );
            }
            println!(
                "{indent}  {:<22} calls={}",
                "unknown", outcomes.unknown_calls
            );
        }
    }
}

fn checked_tool_reply(reply: Reply, model_requested: bool) -> Result<Reply> {
    ensure!(
        !model_requested || reply.tool_model_filtered,
        "--model requires the collector from the matching AITM package"
    );
    Ok(reply)
}

fn failed_time_rank(
    metrics: &tool_calls::commands::CommandMetrics,
) -> std::cmp::Reverse<Option<i64>> {
    std::cmp::Reverse(
        metrics
            .threshold
            .as_ref()
            .and_then(|t| t.outcomes.as_ref())
            .and_then(|o| o.failed_elapsed_ms),
    )
}

fn print_command_stats(
    query: tool_calls::StatsQuery,
    json_out: bool,
    options: CommandOptions,
    rank_failed_time: bool,
    limit: Option<usize>,
) -> Result<()> {
    use tool_calls::TimeWindow;
    let CommandOptions {
        failure_streaks,
        latency,
        at_least_ms,
        outcomes,
        by_model,
        by_session,
    } = options;

    // Only echo source names from the bundled catalog. Other selectors can
    // contain arbitrary private text, even when they match no records.
    let source = match query.source.as_deref() {
        None | Some("") => "all",
        Some(name) => monitor_clients::client_id(name)
            .and_then(monitor_clients::source)
            .unwrap_or("filtered"),
    };
    let scope = |filtered| if filtered { "filtered" } else { "all" };
    let session = scope(query.session_id.as_deref().is_some_and(|id| !id.is_empty()));
    let search = scope(!query.search.trim().is_empty());
    let period = match query.window {
        TimeWindow::Hour1 => "1h",
        TimeWindow::Hours24 => "24h",
        TimeWindow::Days7 => "7d",
        TimeWindow::Days30 => "30d",
        TimeWindow::All => "all",
    };
    let model_requested = query.model.is_some();
    let reply = send(Request::CommandStats { query, options })
        .context("cannot load command stats, use the collector from the matching AITM package")?;
    let mut report = checked_tool_reply(reply, model_requested)?
        .command_stats
        .context("missing command stats report")?;
    ensure!(
        !failure_streaks || report.summary.failure_streaks.is_some(),
        "failure streaks require the collector from the matching AITM package"
    );
    ensure!(
        !latency
            || report
                .by_command
                .iter()
                .all(|(_, row)| row.latency.is_some()),
        "command latency requires the collector from the matching AITM package"
    );
    ensure!(
        !outcomes
            || (report.summary.outcomes.is_some()
                && report
                    .by_command
                    .iter()
                    .all(|(_, row)| row.outcomes.is_some())),
        "command outcomes require the collector from the matching AITM package"
    );
    ensure!(
        !by_model || report.by_model.is_some(),
        "--by-model requires the collector from the matching AITM package"
    );
    ensure!(
        !by_session || report.by_session.is_some(),
        "--by-session requires the collector from the matching AITM package"
    );
    if let Some(ms) = at_least_ms {
        // Older collectors ignore unknown options. Check the summary even with no rows.
        let complete = |row: &tool_calls::commands::CommandMetrics| {
            row.threshold.as_ref().is_some_and(|t| {
                t.at_least_ms == ms
                    && t.calls.is_some() == (row.timed > 0)
                    && t.total_elapsed_ms.is_some() == (row.timed > 0)
                    && (!outcomes || t.outcomes.is_some())
            })
        };
        ensure!(
            complete(&report.summary)
                && report.by_command.iter().all(|(_, row)| complete(row))
                && report
                    .by_model
                    .iter()
                    .flat_map(|m| m.values().flatten())
                    .all(|g| complete(&g.metrics))
                && report
                    .by_session
                    .iter()
                    .flat_map(|m| m.values().flatten())
                    .all(|g| complete(&g.metrics)),
            "--at-least-ms requires the collector from the matching AITM package"
        );
    }
    let command_count = report.by_command.len();
    if rank_failed_time {
        // Stable sort retains the collector's call count and name tie breaks.
        report
            .by_command
            .sort_by_key(|(_, metrics)| failed_time_rank(metrics));
        if let Some(n) = limit {
            report.by_command.truncate(n);
        }
    }
    let summary = CommandStatsLine::new(report.summary);
    let rows: Vec<_> = report
        .by_command
        .into_iter()
        .map(|(name, metrics)| -> Result<_> {
            let mut row = CommandLine {
                command: name,
                stats: CommandStatsLine::new(metrics),
                by_model: None,
                by_session: None,
            };
            if by_model {
                let groups = report
                    .by_model
                    .as_mut()
                    .and_then(|map| map.remove(&row.command))
                    .context("missing model breakdown for command")?;
                ensure!(
                    !groups.is_empty()
                        && (!outcomes || groups.iter().all(|g| g.metrics.outcomes.is_some()))
                        && (!latency || groups.iter().all(|g| g.metrics.latency.is_some())),
                    "incomplete model breakdown, use the collector from the matching AITM package"
                );
                row.by_model = Some(
                    groups
                        .into_iter()
                        .map(|group| ModelStatsLine {
                            provider: group.provider,
                            model: group.model,
                            stats: CommandStatsLine::new(group.metrics),
                        })
                        .collect(),
                );
            }
            if by_session {
                let mut groups = report
                    .by_session
                    .as_mut()
                    .and_then(|map| map.remove(&row.command))
                    .context("missing session breakdown for command")?;
                ensure!(
                    !groups.is_empty()
                        && (!outcomes || groups.iter().all(|g| g.metrics.outcomes.is_some()))
                        && (!latency || groups.iter().all(|g| g.metrics.latency.is_some())),
                    "incomplete session breakdown, use the collector from the matching AITM package"
                );
                if at_least_ms.is_some() && outcomes {
                    // Stable sort preserves the collector's tie breaks, including masked IDs.
                    groups.sort_by_key(|group| failed_time_rank(&group.metrics));
                }
                row.by_session = Some(
                    groups
                        .into_iter()
                        .map(|group| SessionStatsLine {
                            provider: group.provider,
                            identifier: group.identifier,
                            stats: CommandStatsLine::new(group.metrics),
                        })
                        .collect(),
                );
            }
            Ok(row)
        })
        .collect::<Result<_>>()?;
    if json_out {
        let mut output = serde_json::json!({
            "scope": {"source": source, "session": session, "search": search},
            "period": period,
            "summary": summary,
            "by_command": rows,
        });
        if model_requested {
            output["scope"]["model"] = "filtered".into();
        }
        if rank_failed_time {
            output["order"] = FAILED_TIME_ORDER.into();
            output["command_count"] = command_count.into();
        }
        if failure_streaks {
            output["streak_definition"] = STREAK_DEFINITION.into();
            output["order"] = STREAK_ORDER.into();
        }
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        let model = if model_requested {
            " | Model: filtered"
        } else {
            ""
        };
        println!(
            "By command | Source: {source} | Session: {session}{model} | Search: {search} | Period: {period}"
        );
        if failure_streaks {
            println!("{STREAK_DEFINITION}. {STREAK_ORDER}.");
        }
        if rank_failed_time {
            println!(
                "{FAILED_TIME_ORDER}. Showing {} of {command_count} commands.",
                rows.len()
            );
        }
        summary.print_metrics("All commands", "");
        for row in rows {
            row.stats.print_metrics(&row.command, "");
            for group in row.by_session.into_iter().flatten() {
                group.stats.print_metrics(
                    &format!("provider={:?} {}", group.provider, group.identifier),
                    "  ",
                );
            }
            for group in row.by_model.into_iter().flatten() {
                let model = group
                    .model
                    .as_deref()
                    .map_or_else(|| "unreported".to_owned(), |m| format!("{m:?}"));
                group.stats.print_metrics(
                    &format!("provider={:?} model={model}", group.provider),
                    "  ",
                );
            }
        }
    }
    Ok(())
}

fn run_tool_calls(mut args: impl Iterator<Item = String>) -> Result<()> {
    let mut source = None;
    let mut session_id = None;
    let mut model = None;
    let mut tool = None;
    let mut canonical = false;
    let mut status = None;
    let mut window = tool_calls::TimeWindow::All;
    let mut search = String::new();
    let mut limit = None;
    let mut offset = None;
    let mut oldest = false;
    let mut stats = false;
    let mut rank_failed_time = false;
    let mut by_command = false;
    let mut by_model = false;
    let mut by_session = false;
    let mut failure_streaks = false;
    let mut latency = false;
    let mut at_least_ms = None;
    let mut outcomes = false;
    let mut json_out = false;
    let mut ingest = false;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--source" => source = Some(args.next().context("missing --source value")?),
            "--session" => session_id = Some(args.next().context("missing --session value")?),
            "--model" => {
                ensure!(model.is_none(), "specify --model only once");
                let name = args.next().context("missing --model value")?;
                ensure!(
                    !name.trim().is_empty() && !name.starts_with("--") && name != "-h",
                    "expected a non-empty --model value"
                );
                model = Some(name);
            }
            "--tool" => tool = Some(args.next().context("missing --tool value")?),
            "--canonical" => canonical = true,
            "--status" => {
                let raw = args.next().context("missing --status value")?;
                status = Some(
                    tool_calls::ToolCallStatus::parse(&raw)
                        .with_context(|| format!("unknown tool-call status: {raw}"))?,
                );
            }
            "--since" => {
                let raw = args.next().context("missing --since value")?;
                window = tool_calls::TimeWindow::parse(&raw).with_context(|| {
                    format!("invalid --since window (use 1h|24h|7d|30d|all): {raw}")
                })?;
            }
            "--search" => search = args.next().context("missing --search value")?,
            "--limit" => {
                limit = Some(
                    args.next()
                        .context("missing --limit value")?
                        .parse()
                        .context("invalid --limit number")?,
                );
            }
            "--offset" => {
                offset = Some(
                    args.next()
                        .context("missing --offset value")?
                        .parse()
                        .context("invalid --offset number")?,
                );
            }
            "--oldest" => oldest = true,
            "--stats" => stats = true,
            "--by-command" => by_command = true,
            "--rank-failed-time" => rank_failed_time = true,
            "--by-model" => by_model = true,
            "--by-session" => by_session = true,
            "--failure-streaks" => failure_streaks = true,
            "--latency" => latency = true,
            "--at-least-ms" => {
                ensure!(at_least_ms.is_none(), "specify --at-least-ms only once");
                let value = args.next().context("missing --at-least-ms value")?;
                at_least_ms = Some(
                    value
                        .parse::<u64>()
                        .ok()
                        .and_then(|n| i64::try_from(n).ok())
                        .context("expected a nonnegative integer for --at-least-ms")?,
                );
            }
            "--outcomes" => outcomes = true,
            "--json" => json_out = true,
            "--ingest" => ingest = true,
            "--help" | "-h" => {
                println!("{TOOL_CALLS_HELP}");
                return Ok(());
            }
            other => anyhow::bail!("unknown tool-calls option {other}"),
        }
    }

    ensure!(
        !by_session || (stats && by_command),
        "--by-session requires --stats --by-command"
    );
    ensure!(
        !by_session || !(by_model || failure_streaks),
        "--by-session cannot be combined with --by-model or --failure-streaks"
    );
    ensure!(
        !by_model || (stats && by_command),
        "--by-model requires --stats --by-command"
    );
    ensure!(
        !by_model || !failure_streaks,
        "--by-model cannot be combined with --failure-streaks"
    );
    ensure!(
        !outcomes || (stats && by_command),
        "--outcomes requires --stats --by-command"
    );
    ensure!(
        !outcomes || !failure_streaks,
        "--outcomes cannot be combined with --failure-streaks"
    );
    ensure!(
        !outcomes || !latency || at_least_ms.is_some(),
        "combining --outcomes and --latency requires --at-least-ms"
    );
    ensure!(
        at_least_ms.is_none() || latency,
        "--at-least-ms requires --stats --by-command --latency"
    );
    ensure!(
        !latency || (stats && by_command),
        "--latency requires --stats --by-command"
    );
    ensure!(
        !latency || !failure_streaks,
        "--latency cannot be combined with --failure-streaks"
    );
    ensure!(
        !failure_streaks || (stats && by_command),
        "--failure-streaks requires --stats --by-command"
    );
    if rank_failed_time {
        ensure!(
            outcomes && at_least_ms.is_some(),
            "--rank-failed-time requires --stats --by-command --latency --at-least-ms N --outcomes"
        );
        ensure!(
            limit != Some(0),
            "--limit must be positive for --rank-failed-time"
        );
    }
    if by_command {
        ensure!(!ingest, "--by-command cannot be combined with --ingest");
        ensure!(stats, "--by-command requires --stats");
        ensure!(
            !canonical,
            "--by-command cannot be combined with --canonical"
        );
    }

    if ingest {
        ensure!(model.is_none(), "--model cannot be combined with --ingest");
        #[derive(serde::Deserialize)]
        struct RawIngest {
            source: String,
            session_id: String,
            call_uid: String,
            #[serde(default)]
            provider_call_id: Option<String>,
            #[serde(default)]
            seq: i64,
            #[serde(default)]
            run_id: Option<String>,
            tool_name: String,
            #[serde(default)]
            target_summary: Option<String>,
            #[serde(default)]
            status: tool_calls::ToolCallStatus,
            #[serde(default)]
            started_at: Option<i64>,
            #[serde(default)]
            ended_at: Option<i64>,
            #[serde(default)]
            duration_ms: Option<i64>,
            #[serde(default)]
            model: Option<String>,
            #[serde(default)]
            subagent: bool,
            #[serde(default)]
            origin: tool_calls::ToolCallOrigin,
            #[serde(default)]
            error_summary: Option<String>,
        }
        let mut records = Vec::new();
        for line in io::stdin().lock().lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let raw: RawIngest = serde_json::from_str(&line)?;
            if let Some(mut rec) = tool_calls::ToolCallRecord::new(
                raw.source,
                raw.session_id,
                raw.call_uid,
                &raw.tool_name,
                raw.origin,
            ) {
                rec.provider_call_id = raw.provider_call_id;
                rec.seq = raw.seq;
                rec.run_id = raw.run_id;
                rec.target_summary = raw.target_summary.as_deref().and_then(|s| {
                    tool_calls::redact_summary(s, tool_calls::MAX_TARGET_SUMMARY_CHARS)
                });
                rec.status = raw.status;
                rec.started_at = raw.started_at;
                rec.ended_at = raw.ended_at;
                rec.duration_ms = raw.duration_ms;
                rec.compute_duration();
                rec.model = raw.model;
                rec.subagent = raw.subagent;
                rec.error_summary = raw
                    .error_summary
                    .as_deref()
                    .and_then(tool_calls::redact_error_summary);
                records.push(rec);
            }
        }
        if !records.is_empty() {
            send(Request::RecordToolCalls { records })?;
        }
        return Ok(());
    }

    let model_requested = model.is_some();
    if stats {
        let list_options: Vec<_> = [
            (tool.is_some(), "--tool"),
            (status.is_some(), "--status"),
            (limit.is_some() && !rank_failed_time, "--limit"),
            (offset.is_some(), "--offset"),
            (oldest, "--oldest"),
        ]
        .into_iter()
        .filter_map(|(used, option)| used.then_some(option))
        .collect();
        ensure!(
            list_options.is_empty(),
            "--stats cannot be combined with list-only options: {}",
            list_options.join(", ")
        );
        let query = tool_calls::StatsQuery {
            source,
            session_id,
            model,
            window,
            group_by_canonical: canonical,
            search,
            include_commands: false,
            command_model: None,
        };
        if by_command {
            return print_command_stats(
                query,
                json_out,
                CommandOptions {
                    failure_streaks,
                    latency,
                    at_least_ms,
                    outcomes,
                    by_model,
                    by_session,
                },
                rank_failed_time,
                limit,
            );
        }
        let report = checked_tool_reply(send(Request::ToolCallStats { query })?, model_requested)?
            .tool_call_stats
            .context("missing tool-call stats report")?;
        if json_out {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            let s = &report.summary;
            let err_str = s
                .error_rate_pct
                .map_or_else(|| "—".into(), |r| format!("{r:.1}%"));
            let avg_str = s
                .avg_duration_ms
                .map_or_else(|| "—".into(), |ms| format!("{ms}ms"));
            let p95_str = s
                .p95_duration_ms
                .map_or_else(|| "—".into(), |ms| format!("{ms}ms"));
            println!(
                "Total: {} | Unique: {} | Sessions: {} | Error rate: {} | Avg: {} | P95: {}",
                s.total_calls, s.unique_tools, s.session_count, err_str, avg_str, p95_str
            );
            for row in &report.by_tool {
                let avg = row
                    .avg_duration_ms
                    .map_or_else(|| "—".into(), |ms| format!("{ms}ms"));
                println!(
                    "  {:<24} {:>6} ({:>5.1}%)  sessions={:<3}  err={:<3}  avg={}",
                    row.name,
                    row.call_count,
                    row.share_pct,
                    row.session_count,
                    row.error_count,
                    avg
                );
            }
        }
    } else {
        let (tool_name, canonical_name) = if canonical {
            (None, tool)
        } else {
            (tool, None)
        };
        let query = tool_calls::ListQuery {
            source,
            session_id,
            tool_name,
            canonical_name,
            category: None,
            status,
            model,
            search,
            window,
            order: if oldest {
                tool_calls::SortOrder::OldestFirst
            } else {
                tool_calls::SortOrder::NewestFirst
            },
            offset: offset.unwrap_or_default(),
            limit: limit.unwrap_or(tool_calls::DEFAULT_LIST_LIMIT),
        };
        let page = checked_tool_reply(send(Request::ToolCalls { query })?, model_requested)?
            .tool_calls
            .context("missing tool-calls list")?;
        if json_out {
            println!("{}", serde_json::to_string_pretty(&page)?);
        } else {
            println!(
                "Showing {} of {} tool calls (offset {}, has_more={})",
                page.items.len(),
                page.total,
                page.offset,
                page.has_more
            );
            for item in &page.items {
                let dur = item
                    .duration_ms
                    .map_or_else(|| "—".into(), |ms| format!("{ms}ms"));
                let target = item.target_summary.as_deref().unwrap_or("");
                println!(
                    "  [{}] {:<16} {:<18} {:>7}  {}",
                    item.status.as_str(),
                    item.source,
                    item.tool_name,
                    dur,
                    target
                );
            }
        }
    }
    Ok(())
}

fn build_demo_tool_calls(fixture: &DemoFixture, epoch_ms: i64) -> Vec<tool_calls::ToolCallRecord> {
    struct Spec {
        tool: &'static str,
        target: &'static str,
        ago_sec: i64,
        dur_ms: Option<i64>,
        status: tool_calls::ToolCallStatus,
        subagent: bool,
        error: Option<&'static str>,
    }
    use tool_calls::ToolCallStatus as St;

    let mut out = Vec::new();
    let mut push_session = |session_idx: usize, model: &str, specs: &[Spec]| {
        let item = &fixture.sessions[session_idx];
        let source = format!("{} · {}", item.source_prefix, fixture.source_suffix);
        let session_id = item.title;
        let run_id = format!("demo-{epoch_ms}");
        for (i, sp) in specs.iter().enumerate() {
            let uid = format!("demo-{session_idx}-{epoch_ms}-{i}");
            let Some(mut rec) = tool_calls::ToolCallRecord::new(
                source.clone(),
                session_id,
                uid.clone(),
                sp.tool,
                tool_calls::ToolCallOrigin::Demo,
            ) else {
                continue;
            };
            let started = epoch_ms - sp.ago_sec * 1000;
            rec.provider_call_id = Some(uid);
            rec.seq = (i + 1) as i64;
            rec.run_id = Some(run_id.clone());
            rec.target_summary =
                tool_calls::redact_summary(sp.target, tool_calls::MAX_TARGET_SUMMARY_CHARS);
            rec.status = sp.status;
            rec.started_at = Some(started);
            if let Some(dur) = sp.dur_ms {
                rec.ended_at = Some(started + dur);
                rec.duration_ms = Some(dur);
            }
            rec.model = Some(model.to_owned());
            rec.subagent = sp.subagent;
            rec.error_summary = sp.error.and_then(tool_calls::redact_error_summary);
            out.push(rec);
        }
    };

    // Session 0: Claude Code (14 calls: Read, Grep, Glob, Edit, Bash including 1 failed + 1 waiting approval)
    push_session(
        0,
        "claude-sonnet-4-20250514",
        &[
            Spec {
                tool: "Glob",
                target: "src/auth/**/*.rs",
                ago_sec: 640,
                dur_ms: Some(42),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "Read",
                target: "src/auth/oauth_callback.rs",
                ago_sec: 625,
                dur_ms: Some(18),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "Grep",
                target: "refresh_token in src/auth",
                ago_sec: 610,
                dur_ms: Some(65),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "Read",
                target: "src/auth/session_store.rs",
                ago_sec: 590,
                dur_ms: Some(21),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "Read",
                target: "tests/oauth_flow.rs",
                ago_sec: 565,
                dur_ms: Some(19),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "Bash",
                target: "cargo test oauth_callback",
                ago_sec: 540,
                dur_ms: Some(2840),
                status: St::Failed,
                subagent: false,
                error: Some("exit code 101"),
            },
            Spec {
                tool: "Edit",
                target: "src/auth/oauth_callback.rs",
                ago_sec: 480,
                dur_ms: Some(36),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "Edit",
                target: "src/auth/session_store.rs",
                ago_sec: 430,
                dur_ms: Some(28),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "Edit",
                target: "tests/oauth_flow.rs",
                ago_sec: 380,
                dur_ms: Some(31),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "Bash",
                target: "cargo test oauth_callback",
                ago_sec: 330,
                dur_ms: Some(2410),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "Grep",
                target: "redirect_uri in src/",
                ago_sec: 270,
                dur_ms: Some(54),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "Read",
                target: "src/auth/middleware.rs",
                ago_sec: 220,
                dur_ms: Some(16),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "Bash",
                target: "cargo clippy --all-targets",
                ago_sec: 165,
                dur_ms: Some(3920),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "Bash",
                target: "git diff --stat && cargo test --workspace",
                ago_sec: 105,
                dur_ms: None,
                status: St::WaitingApproval,
                subagent: false,
                error: None,
            },
        ],
    );

    // Session 2: Codex "Test hardening" (18 calls: exec_command, read_file, apply_patch, grep_search, spawn_agent)
    push_session(
        2,
        "gpt-5.3-codex",
        &[
            Spec {
                tool: "exec_command",
                target: "git status --short",
                ago_sec: 635,
                dur_ms: Some(120),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "grep_search",
                target: "session_changes in crates/aitm/src",
                ago_sec: 615,
                dur_ms: Some(74),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "read_file",
                target: "crates/aitm/src/store.rs",
                ago_sec: 595,
                dur_ms: Some(25),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "read_file",
                target: "crates/aitm/src/model.rs",
                ago_sec: 575,
                dur_ms: Some(22),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "read_file",
                target: "crates/aitm/tests/lifecycle.rs",
                ago_sec: 550,
                dur_ms: Some(29),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "spawn_agent",
                target: "Codebase Researcher: verify reconnect gap invariants",
                ago_sec: 520,
                dur_ms: Some(6400),
                status: St::Completed,
                subagent: true,
                error: None,
            },
            Spec {
                tool: "read_file",
                target: "crates/aitm/src/discovery.rs",
                ago_sec: 485,
                dur_ms: Some(31),
                status: St::Completed,
                subagent: true,
                error: None,
            },
            Spec {
                tool: "grep_search",
                target: "Phase::Gap in crates/",
                ago_sec: 460,
                dur_ms: Some(58),
                status: St::Completed,
                subagent: true,
                error: None,
            },
            Spec {
                tool: "apply_patch",
                target: "crates/aitm/tests/lifecycle.rs",
                ago_sec: 425,
                dur_ms: Some(44),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "exec_command",
                target: "cargo test -p aitm --test lifecycle",
                ago_sec: 395,
                dur_ms: Some(4120),
                status: St::Failed,
                subagent: false,
                error: Some("exit code 101"),
            },
            Spec {
                tool: "read_file",
                target: "crates/aitm/src/store.rs",
                ago_sec: 355,
                dur_ms: Some(19),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "apply_patch",
                target: "crates/aitm/src/store.rs",
                ago_sec: 330,
                dur_ms: Some(39),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "apply_patch",
                target: "crates/aitm/tests/lifecycle.rs",
                ago_sec: 305,
                dur_ms: Some(37),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "exec_command",
                target: "cargo test -p aitm --test lifecycle",
                ago_sec: 280,
                dur_ms: Some(3890),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "exec_command",
                target: "cargo clippy --workspace --all-targets",
                ago_sec: 255,
                dur_ms: Some(5210),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "exec_command",
                target: "cargo fmt --all -- --check",
                ago_sec: 245,
                dur_ms: Some(410),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "read_file",
                target: "docs/verification.md",
                ago_sec: 240,
                dur_ms: Some(15),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "exec_command",
                target: "git diff --stat",
                ago_sec: 236,
                dur_ms: Some(95),
                status: St::Completed,
                subagent: false,
                error: None,
            },
        ],
    );

    // Session 3: Codex "Migration review" (9 calls)
    push_session(
        3,
        "gpt-5.3-codex",
        &[
            Spec {
                tool: "exec_command",
                target: "git log -n 5 --oneline",
                ago_sec: 610,
                dur_ms: Some(110),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "read_file",
                target: "crates/aitm/src/store.rs",
                ago_sec: 560,
                dur_ms: Some(24),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "grep_search",
                target: "CREATE TABLE in crates/aitm",
                ago_sec: 510,
                dur_ms: Some(49),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "read_file",
                target: "crates/aitm/src/ipc.rs",
                ago_sec: 455,
                dur_ms: Some(18),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "grep_search",
                target: "EXPLAIN QUERY PLAN in crates/",
                ago_sec: 410,
                dur_ms: Some(46),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "exec_command",
                target: "cargo test hot_queries_use_partial_expression_indexes",
                ago_sec: 360,
                dur_ms: Some(1850),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "read_file",
                target: "tests/integration.py",
                ago_sec: 300,
                dur_ms: Some(22),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "exec_command",
                target: "python3 tests/integration.py",
                ago_sec: 265,
                dur_ms: Some(4730),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "grep_search",
                target: "PRAGMA journal_mode in crates/",
                ago_sec: 242,
                dur_ms: Some(38),
                status: St::Completed,
                subagent: false,
                error: None,
            },
        ],
    );

    // Session 4: Hermes "Research gathering" (10 calls, ending with 1 active Running call)
    push_session(
        4,
        "hermes-3-llama-70b",
        &[
            Spec {
                tool: "web_search",
                target: "sqlite wal partial index performance",
                ago_sec: 620,
                dur_ms: Some(1420),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "read_url_content",
                target: "sqlite.org/partialindex.html",
                ago_sec: 580,
                dur_ms: Some(890),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "web_search",
                target: "gpui uniform_list virtual scrolling",
                ago_sec: 530,
                dur_ms: Some(1310),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "read_url_content",
                target: "github.com/zed-industries/zed",
                ago_sec: 475,
                dur_ms: Some(1150),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "write_file",
                target: "notes/sqlite-indexing.md",
                ago_sec: 420,
                dur_ms: Some(28),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "web_search",
                target: "anthropic tool_use jsonl schema",
                ago_sec: 370,
                dur_ms: Some(1260),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "read_url_content",
                target: "docs.anthropic.com/en/docs/build-with-claude",
                ago_sec: 315,
                dur_ms: Some(980),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "write_file",
                target: "notes/provider-schemas.md",
                ago_sec: 260,
                dur_ms: Some(32),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "web_search",
                target: "codex rollout response_item function_call",
                ago_sec: 205,
                dur_ms: Some(1190),
                status: St::Completed,
                subagent: false,
                error: None,
            },
            Spec {
                tool: "read_url_content",
                target: "platform.openai.com/docs/guides/function-calling",
                ago_sec: 160,
                dur_ms: None,
                status: St::Running,
                subagent: false,
                error: None,
            },
        ],
    );

    // Web demo sessions (ChatGPT, Gemini, Claude, Grok) intentionally emit 0 tool calls.
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_tool_reply_is_only_valid_without_a_model_filter() {
        let legacy = || serde_json::from_str(r#"{"snapshot":null,"error":null}"#).unwrap();
        assert!(checked_tool_reply(legacy(), false).is_ok());
        assert!(checked_tool_reply(legacy(), true).is_err());
    }

    fn has_hangul(s: &str) -> bool {
        s.chars().any(|c| ('\u{AC00}'..='\u{D7A3}').contains(&c))
    }

    #[test]
    fn demo_fixture_preserves_korean_defaults() {
        let fixture = demo_fixture(aitm::locale::Locale::Ko);
        assert_eq!(fixture.source_suffix, "예시");
        assert_eq!(fixture.evidence, "예시 데이터");
        assert_eq!(fixture.graph_session, "테스트 보강");
        assert_eq!(fixture.sessions.len(), 9);
        assert_eq!(fixture.spans.len(), 7);
        assert_eq!(fixture.sessions[0].title, "로그인 오류 수정");
        assert_eq!(fixture.sessions[2].title, "테스트 보강");
    }

    #[test]
    fn demo_fixture_all_non_korean_locales_have_zero_hangul_and_same_structure() {
        let ko = demo_fixture(aitm::locale::Locale::Ko);
        for loc in aitm::locale::Locale::ALL {
            let fx = demo_fixture(loc);
            assert_eq!(fx.sessions.len(), ko.sessions.len());
            assert_eq!(fx.spans.len(), ko.spans.len());
            if loc == aitm::locale::Locale::En {
                assert_eq!(fx.source_suffix, "Demo");
                assert_eq!(fx.evidence, "Sample data");
                assert_eq!(fx.graph_session, "Test hardening");
            }
            if loc != aitm::locale::Locale::Ko {
                assert!(!has_hangul(fx.source_suffix), "{loc:?}");
                assert!(!has_hangul(fx.evidence), "{loc:?}");
                assert!(!has_hangul(fx.graph_session), "{loc:?}");
                for (k, s) in ko.sessions.iter().zip(fx.sessions.iter()) {
                    assert_eq!(k.source_prefix, s.source_prefix);
                    assert_eq!(k.phase, s.phase);
                    assert!(!has_hangul(s.title), "hangul in {loc:?} title: {}", s.title);
                    if let Some(prompt) = s.prompt {
                        assert!(!has_hangul(prompt), "hangul in {loc:?} prompt: {prompt}");
                    }
                }
                for span in &fx.spans {
                    assert!(
                        !has_hangul(span.label),
                        "hangul in {loc:?} span: {}",
                        span.label
                    );
                }
            }
        }
    }

    #[test]
    fn demo_tool_calls_cover_realistic_statuses_and_exclude_web_sessions() {
        for loc in aitm::locale::Locale::ALL {
            let fixture = demo_fixture(loc);
            let calls = build_demo_tool_calls(&fixture, 1_750_000_000_000);
            assert_eq!(calls.len(), 51);
            assert!(
                calls
                    .iter()
                    .any(|c| c.status == tool_calls::ToolCallStatus::Completed)
            );
            assert!(
                calls
                    .iter()
                    .any(|c| c.status == tool_calls::ToolCallStatus::Failed)
            );
            assert!(
                calls
                    .iter()
                    .any(|c| c.status == tool_calls::ToolCallStatus::WaitingApproval)
            );
            assert!(
                calls
                    .iter()
                    .any(|c| c.status == tool_calls::ToolCallStatus::Running)
            );
            assert!(calls.iter().any(|c| c.subagent));
            for web in ["ChatGPT", "Gemini", "Claude ·", "Grok"] {
                assert!(
                    !calls.iter().any(|c| c.source.starts_with(web)),
                    "web demo session {web} must have 0 tool calls"
                );
            }
            if loc != aitm::locale::Locale::Ko {
                for c in &calls {
                    assert!(!has_hangul(&c.source), "{loc:?}: {}", c.source);
                    assert!(!has_hangul(&c.session_id), "{loc:?}: {}", c.session_id);
                    assert!(!has_hangul(&c.tool_name), "{loc:?}: {}", c.tool_name);
                    if let Some(t) = &c.target_summary {
                        assert!(!has_hangul(t), "{loc:?}: {t}");
                    }
                }
            }
        }
    }
}
