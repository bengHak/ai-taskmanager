# AITM setup and CLI

[Install and find your first session](../README.md#install) · [Connections](#updates-and-connections) · [Doctor](#connection-doctor) · [Usage history](#local-usage-history) · [Source builds](#build-from-source)

## Verify your download

Open the [release for your version](https://github.com/bengHak/ai-taskmanager/releases) and find the SHA-256 beside your ZIP. Run the command below in the download folder. Compare the entire hash, ignoring letter case. Only extract the ZIP if the values match.

### macOS Terminal

```sh
shasum -a 256 AITM-macos-arm64.zip
```

### Windows PowerShell

```powershell
(Get-FileHash -LiteralPath '.\AITM-windows-x64.zip' -Algorithm SHA256).Hash
```

## Updates and connections

Check **Settings → General → Updates**. If you use [Chrome](../README.md#chrome), replace the unpacked extension files with those from the new ZIP, click **Reload** in `chrome://extensions` and refresh your chats. Register again if the extension ID changes. To disconnect, run `aitm chrome unregister` using the [bundled CLI](#use-the-bundled-cli) and remove the extension in Chrome.

AITM looks for running clients and matching local session records. A file alone can’t confirm that work is still running. Claude Code works on both platforms without hooks. On macOS, AITM also discovers local Codex CLI and Antigravity CLI sessions. For other sources, check **Settings → Connections**.

- **Orca** — Run `aitm orca` to follow sessions and task states from the local Orca CLI.
- **Ollama** — Pipe the JSON lines from a streaming chat or generation request into `aitm ollama SESSION`. Replace `SESSION` with a unique name.
- **OpenClaw** — Run `aitm openclaw` with a configured OpenClaw CLI to follow Gateway sessions.
- **Hermes** — For detailed events, enable the bundled `adapters/hermes/aitm-observer` plugin in your user plugins folder. Set `AITM_BIN` to the absolute path of the CLI.

### Optional Claude Code hooks

For detailed tool and approval events, use Python 3 and the matching ZIP’s `configure.py`. The helper writes a separate settings file. To [review a live permission request on macOS](live-permissions-and-limits.md), use the dedicated in-app setup instead.

In Terminal, start in the extracted folder containing the helper. Adjust the app path if you installed in `~/Applications`.

```sh
AITM_HOOK_SETTINGS="$PWD/aitm-hooks.json"
python3 configure.py claude --binary "/Applications/AITM.app/Contents/MacOS/aitm" --output "$AITM_HOOK_SETTINGS"
```

In the same terminal, change to your project and run `claude --settings "$AITM_HOOK_SETTINGS"`.

On Windows, start in the extracted folder in Command Prompt.

```bat
set "AITM_HOOK_SETTINGS=%CD%\aitm-hooks.json"
py configure.py claude --binary "%CD%\aitm.exe" --output "%AITM_HOOK_SETTINGS%"
```

Change to your project in that window and run `claude --settings "%AITM_HOOK_SETTINGS%"`.

## Use the bundled CLI

Start AITM normally. In the examples, replace `aitm` with the executable for your installation.

- macOS Terminal — `"/Applications/AITM.app/Contents/MacOS/aitm"` or `"$HOME/Applications/AITM.app/Contents/MacOS/aitm"`
- Windows PowerShell — `.\aitm.exe` in the extracted folder

Run `aitm snapshot --live-sessions` to list running and waiting sessions. Use `aitm tool-calls --help` for command statistics and `aitm usage dashboard --help` for report filters and comparisons.

### See which models are running or waiting for you

Run `aitm snapshot --live-models` to compare providers and current models in one collector snapshot. For example, both requests below are on model B. Run `aitm snapshot --waiting-sessions --provider Codex --model B` to find the sessions that need a response.

```text
Live sessions now: 4  running=2  waiting=2  approval=1 input=1 other=0 unreported=0
  Codex  model="A"  running=2  waiting=0  approval=0 input=0 other=0 unreported=0
  Codex  model="B"  running=0  waiting=2  approval=1 input=1 other=0 unreported=0
```

Each live, unpaused session counts once, even with overlapping runs. A current wait takes priority over running work. Quiet time alone never indicates a wait. The waiting count includes approvals, input requests (including `user_input`), other reasons and unreported reasons such as a blocked agent with no current request.

Add `--json` for `running_sessions`, `waiting_sessions` and `reasons` both overall and in each entry of `groups`. Missing or hidden models appear as `unreported` (JSON `null`). An empty snapshot gives zeros and no groups. If the snapshot is unavailable, the command exits with an error and prints no counts.

### Find approvals that have waited five minutes

Run `aitm snapshot --live-models --min-wait-seconds 300`. Both models below have an approval open and another session running. Only A has an approval at least five minutes old. To list only qualifying approvals, run `aitm snapshot --waiting-sessions --provider Codex --model A --wait-reason approval --min-wait-seconds 300 --wait-age`.

```text
Live sessions now: 4  running=2  waiting=2  approval=2 input=0 other=0 unreported=0  at least 300s: approval=1 input=0
  Codex  model="A"  running=1  waiting=1  approval=1 input=0 other=0 unreported=0  at least 300s: approval=1 input=0
  Codex  model="B"  running=1  waiting=1  approval=1 input=0 other=0 unreported=0  at least 300s: approval=0 input=0
```

The live totals and threshold counts use one snapshot and one clock reading. The minimum includes the exact boundary. Missing timing evidence (`unknown`) and inconsistent or future timestamps (`invalid`) appear beside the affected count and never qualify, even at zero seconds. Only approvals and input requests have wait timing.

With `--json`, the report and each group include `wait_threshold` with `min_wait_ms` and separate `approval` and `input` counts. Each has `at_least`, `unknown` and `invalid` fields.

### Find which models added the most fresh input or output

Run `aitm usage dashboard --compare-model-components` to decide whether to review context size or answer length first. Two models can each add 1,000 tokens while one adds 900 fresh input tokens and the other adds 900 output tokens. The two tables rank provider/model pairs independently by signed token change. Follow the leading pair into the session comparison below.

```sh
aitm usage dashboard --compare-model-components --query '{"clients":["codex"],"period":{"Custom":["2026-12-10","2026-12-11"]}}' --json
```

This compares December 10–11 with December 8–9 in the displayed time zone. Both periods use the same snapshot, client, provider, model and scope filters, and model search. Omit `--json` for text. Fresh input excludes cache reads and writes. Output excludes separately counted reasoning. Each of `report.fresh_input` and `report.output` marks all ties for the largest positive change in `rows`. Verified zeros count. Missing or incomplete measurements on either side leave that component unranked in `unavailable` with a null change. Records without a known pair are counted separately.

### Find which sessions added the most fresh input or output

When two sessions each grow by 500 tokens, one might add 400 fresh input tokens and 100 output tokens while the other adds 100 fresh input and 400 output. To see which context or responses to review first, compare one provider and model from Usage.

```sh
aitm usage dashboard --compare-session-components --query '{"clients":["codex"],"models":[["openai","gpt-5.1"]],"period":{"Custom":["2026-12-10","2026-12-11"]}}'
```

This compares December 10–11 with December 8–9 in the displayed time zone. Omit `period` for seven local dates through today and the seven before them. Both periods use the same filters and snapshot. Add `--refresh --wait 30` to collect first.

Each table shows previous and current token counts and their signed change, largest first. Fresh input excludes cache reads and writes. Output excludes separately counted reasoning. Every session tied for the largest positive change is marked. If all comparable changes are zero or negative, none is marked. Match `ref=` with `--compare-sessions` to check total growth. These changes alone cannot establish a cause.

Add `--json` for `report.fresh_input` and `report.output`. Each has ranked `rows` with a `largest_increase` flag and an `unavailable` list. A component needs complete measurements in both periods. An incomplete or missing side and its change appear as — or JSON `null`, even if the other component can be ranked. Verified zeros count, including when all Codex input was cached or all output was reasoning. Codex fresh input requires a measured cache split, including a verified zero when there were no reads. Records without reliable session attribution are counted separately.

### Find a drop in cache reads by model

Run `aitm usage dashboard --compare-model-cache` to see which Codex provider and model to inspect first. The largest percentage-point drop comes first. Follow up with the session comparison below for that pair.

Each period’s share is the sum of cache reads divided by the sum of fresh input and cache reads. If two models each process 1,000 input tokens and both start at 80%, a pooled share of 50% can hide one model dropping to 20% (−60 percentage points) while the other stays at 80%.

The default compares seven local dates through today with the previous seven. Use `--query` to filter both periods by provider, model pairs, session scope or model label search. Only Codex records count. With `--json`, `report.rows` includes both token breakdowns and `delta_percentage_points`. A measured zero counts. Missing or incomplete cache measurements, absent periods and zero denominators put a pair in `report.unavailable` with a null change. Records without a known pair are counted separately.

### Find a drop in cache reads by session

When fresh input rises, compare Codex sessions for one exact provider and model. Replace `openai` and `gpt-5` with the pair shown in Usage.

```sh
aitm usage dashboard --compare-session-cache --query '{"clients":["codex"],"models":[["openai","gpt-5"]]}'
```

The default compares the last seven local dates through today with the preceding seven. Add `"period":{"Custom":["2026-12-10","2026-12-11"]}` to the query to compare December 10–11 with December 8–9. Both periods use the same filters. Add `--refresh --wait 30` to wait for a new snapshot.

The largest drop comes first. Each share is total cache reads divided by eligible input (fresh input plus cache reads) for that session and period. With 1,000 input tokens in each period, a fall from 800 cache reads to a measured zero is 80% to 0%, or −80 percentage points. Check the token counts alongside the change to decide which context to inspect.

Match `ref=` with the same private reference in `--compare-sessions`. To check a known session, add a distinctive part of its ID as the query’s `search` value and compare references. The report omits the search text, session IDs and prompts. References cannot serve as raw session IDs.

With `--json`, `report.rows` contains ranked changes in `delta_percentage_points`. Each side lists `fresh_input`, `cache_read`, `eligible_input_tokens` and `cache_read_percent`. Sessions without complete Codex input and a positive denominator on both sides appear in `report.unavailable`. A zero counts when the collector can verify it against an explicit cache counter in a matching Codex JSONL `last_token_usage` event. Saved measurements survive restarts. Omitted counters, ambiguous matches and older zeros without that evidence leave the affected share and change unavailable (— or JSON `null`), even when other records have readings. Measured zero fresh input and a change of 0 pp remain numeric. Records without a reliable session are counted separately.

### Find approvals and input requests

To review only outstanding approvals for one provider and model, run `aitm snapshot --waiting-sessions --provider Codex --model MODEL_NAME --wait-reason approval --wait-age`. Replace `MODEL_NAME` with the exact model shown in the list. Use `--wait-reason input` for requests for input, including those reported as `user_input`.

Use the reason filter with `--waiting-sessions` or `--waiting-models`. It matches only the displayed reason of the current wait. Older waits in the same session, other reasons and unreported reasons are excluded. Provider and model filters are optional and case-sensitive. Text and JSON count only matching sessions. If nothing matches, the count is zero. If the collector is unavailable, the command exits with an error and no count.

### Count and list requests waiting at least five minutes

Run `aitm snapshot --waiting-models --wait-reason approval --min-wait-seconds 300`. Approvals open for 299, 300 and 301 seconds give a count of two. Use `--wait-reason input` for input requests or omit the reason to count both. Narrow the report with `--provider` and `--model`.

To find the individual sessions, keep the same filters and switch to `--waiting-sessions`. For example, this command lists the 301-second and 300-second approvals, oldest first, and leaves out the 299-second approval.

```sh
aitm snapshot --waiting-sessions --wait-reason approval --min-wait-seconds 300 --wait-age
```

Omit `--wait-age` to keep the usual session order and hide individual durations. Each command takes a fresh snapshot, so requests can change or cross the threshold between calls.

The minimum accepts whole seconds, including zero. AITM compares elapsed milliseconds at one instant. Only measured waits at or above the minimum appear in the total, model groups or session list. **Before minimum wait** shows timing coverage for the selected provider, model and reason, even when nothing matches. For example, `measured=3/6 unknown=1 invalid=2` means three requests could be timed and three were excluded because their start times were missing or unreliable.

With `--json`, read `waiting_sessions` for the count, `wait_filter.min_wait_ms` for the minimum and `wait_filter.before` for coverage. Add `--wait-age` to rank matching groups by oldest wait.

### Find requests with missing or invalid wait times

Run `aitm snapshot --waiting-models --unmeasured-wait-only` to see only providers and models with requests that cannot be timed. Add `--wait-reason approval` to check approvals alone. If model A has one approval with a missing start and one measured approval, and model B has only measured approvals, the report shows just A with one approval and `unknown=1 invalid=0`. JSON groups give the same counts in `wait_age.unknown` and `wait_age.invalid`.

To find the affected approvals on Codex model A, run

```sh
aitm snapshot --waiting-sessions --provider Codex --model A --wait-reason approval --unmeasured-wait-only
```

Each row shows `wait=unknown` for missing or ambiguous evidence or `wait=invalid` for an inconsistent, nonpositive or future timestamp. Search Monitor by session ID. Use `--wait-reason input` for input requests. Omitting the reason also includes other and unreported waits, which have unknown ages.

The filter excludes every measured wait, including zero. Omit `--min-wait-seconds`. Both reports show timing status with or without `--wait-age`. JSON session rows contain `wait_age_status` and omit `wait_ms`.

### Compare waits across models

Run `aitm snapshot --waiting-models --wait-reason approval --wait-age` to put the provider and current model with the oldest measured approval first. For example, `oldest=900.000s measured=2/4 unknown=1 invalid=1` means two of four approvals have usable request times. The oldest measured approval has been open for 15 minutes. Either untimed request could be older.

Use `--wait-reason input` to compare input requests. Omit the reason filter to count all waits and compare measured approvals and input requests together. Narrow either report with `--provider` and `--model`. To find the individual requests, switch to `--waiting-sessions` with the same filters.

With `--json`, each group's `wait_age` contains `oldest_wait_ms` in milliseconds and counts for `measured`, `unknown` and `invalid`. Zero is a measured duration. Groups without a measurement appear last with `oldest=unavailable` (`null` in JSON). Ties follow provider and model order. Omit `--wait-age` for counts alone.

### Find the longest wait

Run `aitm snapshot --waiting-sessions --wait-age` to see the oldest measured approval or input request first. For example, `reason=approval  wait=900.000s` means the request has been open for 15 minutes. To include running sessions after the waits and narrow the list, use `aitm snapshot --live-sessions --provider Codex --model MODEL_NAME --wait-age`. Provider and model names match exactly.

Each report measures all waits at one instant, using the latest request for the run that supplies the displayed reason. A new request restarts the clock. Metrics and recent activity do not. AITM shows `unknown` for missing or ambiguous evidence, blocked agents and other reasons, and `invalid` for inconsistent, nonpositive or future request timestamps.

Add `--json` for `wait_age_status` (`measured`, `unknown` or `invalid`). Only measured waits include `wait_ms` in milliseconds, which can be zero. Running rows have neither field. Omit `--wait-age` to keep the original order and fields.

### Connection Doctor

Run `aitm doctor` for a read-only check or `aitm doctor --source Codex --session SESSION_ID --json` for one session. Use the exact source name shown in AITM. See [session states](session-status.md) to interpret gaps.

To review changes before applying them, use **Doctor Fix** in the app. The CLI’s `--fix` applies repairs directly within the chosen scope and may restart the collector or register the Chrome host. Check each result, even if the command succeeds. Run `aitm doctor --help` for individual repairs.

### Command statistics from the CLI

With the matching collector running, use `aitm tool-calls --stats --by-command --since 1h` to compare commands in the last hour. Add `--json` for structured results. Filter by source and exact model name to narrow the report.

- **Slow calls** — Run `aitm tool-calls --stats --by-command --by-model --latency --since 1h` to compare median (P50) and P95 durations in milliseconds across models. Omit `--by-model` for command totals. Check each row’s `timed` count. Missing durations are excluded and measured zeros count.
- **How often a command runs slowly** — Add `--at-least-ms 1000` to the latency report to count calls lasting at least one second. For example, two models can both average 120 ms with a P95 of 100 ms. If one shows `slow(>=1000ms)=2/100` and the other shows `1/100`, inspect the first model’s calls for that command. Choose any nonnegative whole number of milliseconds. JSON reports `threshold.at_least_ms` and `threshold.calls` alongside the `timed` denominator. With no timed calls, the count is unavailable (`null` in JSON).
- **Which model to investigate first** — Run `aitm tool-calls --stats --by-command --by-model --latency --at-least-ms 1000 --since 1h`. If both models show `total=7000ms` and `slow(>=1000ms)=3/7` for the same command, compare `slow_total=5000ms` with `slow_total=6000ms`. Start with the second model’s slow calls. Each row sums the full duration of every measured call at or above the threshold (`threshold.total_elapsed_ms` in JSON). Timed calls with no matches give `0ms`. Without timed calls the sum is `unavailable` (`null` in JSON). Overlapping calls count separately, so the sum can exceed wall time and does not predict time savings.
- **How many slow calls failed** — Run `aitm tool-calls --stats --by-command --latency --at-least-ms 1000 --outcomes --since 1h`. Add `--by-model` or `--by-session` to narrow the investigation. If you see `slow_failed=2/3 slow_unknown=1`, two slow calls failed, one succeeded and one has no known result. Start with the errors. If most slow calls succeeded, inspect their durations and inputs. JSON lists `failed`, `known_outcomes` and `unknown_calls` under `threshold.outcomes`. With no known slow results, the failure count is unavailable (`null` in JSON). The separate `outcomes` totals still cover all calls in scope.
- **Which model spent more time on failed slow calls** — Add `--by-model` to the preceding command. For the same command and hour, two models may each show one failure among two slow calls totaling 6 seconds. Compare `slow_failed_total=1000ms` with `slow_failed_total=5000ms` to decide which failures to inspect first. The sum includes the full duration of confirmed failures at or above the threshold, counting overlapping calls separately. Faster failures appear only in the overall failure breakdown. With known slow results and no failures the sum is `0ms`. With no known slow results it is `unavailable` (`null` in JSON at `threshold.outcomes.failed_elapsed_ms`). The difference alone cannot establish a cause or predict savings.
- **Sessions** — Run `aitm tool-calls --stats --by-command --by-session --latency --since 1h` to compare P50 and P95 across sessions. Add `--source Codex --model MODEL_NAME` to inspect one model. Two sessions can each average 200 ms across 20 timed calls. If one records 20 calls at 200 ms and the other records 18 at 100 ms and two at 1,100 ms, their P95 values are 200 ms and 1,100 ms. By default, sessions rank by failures and then total measured time. Use `--by-session` separately from `--by-model` and `--failure-streaks`. Review IDs before sharing. A masked reference cannot be used as a session filter.
- **Which command to investigate first** — Run `aitm tool-calls --stats --by-command --latency --at-least-ms 1000 --outcomes --rank-failed-time --limit 1 --since 1h`. If two commands each have one failure and one success totaling six seconds, the command with the five-second failure ranks above the one with the one-second failure. Omit `--limit 1` to compare all commands. Text and JSON rank by descending failed slow milliseconds, with measured zero before unavailable. Ties use more calls first, then command name. Filters apply before ranking. A positive limit applies only to command rows, including their nested breakdowns. The summary and JSON `command_count` cover the full filtered set.
- **Which session to inspect first** — Run `aitm tool-calls --stats --by-command --by-session --latency --at-least-ms 1000 --outcomes --since 1h --source Codex --model MODEL_NAME`. Within each command, text and JSON list sessions by descending `slow_failed_total`. If two sessions each have one failure and one success totaling six seconds, the session with a five-second failure comes before the one with a one-second failure. Known zero comes before unavailable. Ties retain the default session order. Use `--session ID` with a searchable ID to inspect the calls.
- **Failures** — Add `--outcomes` to the basic command report to split successful and failed calls. Use `--failure-streaks` on its own with `--stats --by-command` to find consecutive failures of the same command within a session.

Each timed call contributes its full duration, so overlapping calls can add up to more than the elapsed wall time. A slow call alone can’t explain the cause of a delay.

### Compare Codex usage with the time left

Run `aitm usage subscriptions --provider codex` twice at least 30 minutes apart, before the same reset. Each check saves a new baseline for the selected windows. Use `--window 5h` or `--window weekly` to check just one.

Before starting a long task, check the **limit outlook**. A verified window already at 100% is shown as reached, even on the first check. Otherwise, the CLI shows the earliest estimated time to 100% **if the observed pace continues**. It lists every window tied at that second, each with its own reset. Times are local with a UTC offset.

For example, both windows are 60% used with at least 4 hours 15 minutes left until each resets. Over the last 30 minutes, the 5h window rose by 10 percentage points and the weekly window by 5. At those rates, the **5h** window could reach 100% in **2 hours** and the weekly window in 4. Swap the increases and **weekly** comes first in **2 hours**. A different workload could change the outcome.

Each window also shows the **estimated gap from 100% to reset** at its own observed pace, even when another window reaches its limit first. With 40% remaining and a pace of 20 pp/h, both windows would reach 100% in two hours. If the 5h window resets in three hours and the weekly window in four, their gaps are **one hour** and **two hours**. Consider deferring a long job until the later reset. Actual access depends on the provider and your workload. The estimate assumes no credit redemption.

In `--json`, read `providers[].reported.windows[].reset_gap`. For `estimated`, `seconds` is the difference between the window’s scheduled reset (`resets_at`) and its estimated crossing (`estimated_at`). Both timestamps use Unix seconds. Compare `estimated_at_local` and `resets_at_local` in the outlook’s time zone. A flat pace or a crossing at or after reset gives `no_crossing_before_reset` and zero seconds. A limit already `reached` has no known crossing time. Both `reached` and `unavailable` give `null` seconds.

The outlook counts banked resets expiring after the report time through that earliest estimate, inclusive. With a 2-hour estimate, expiries in 1 and 3 hours give **1**. Move the second expiry to 90 minutes and the count becomes **2**. Each credit counts once across tied windows. Changing `--window` can change the estimate and count. Scheduled resets stay separate.

Each window also counts banked resets expiring by **its own estimated time to 100%**. With 5h and weekly limits projected in 2 and 4 hours, credits expiring in 1 and 3 hours give counts of **1 and 2**. Move the second expiry to 5 hours and the counts become **1 and 1**. The earliest outlook still shows **1**. The same credit can appear in both windows, so do not add the counts.

In `--json`, read `providers[].reported.windows[].reset_gap.banked_resets_expiring_by_estimate` for each window and `providers[].reported.limit_outlook.banked_resets_expiring_by_estimate` for the earliest estimate. Each count is `0` when no credit expires in that interval and `null` without an estimate or a complete, fresh credit inventory. Only the provider can confirm whether you can redeem a reset.

Check how many selected windows were assessed. Missing or stale data, an ambiguous account or limit, a changed plan or reset, or too short an interval can leave a window out. The estimate compares only assessed windows. A flat rate or a crossing at or after reset produces no forecast. The CLI reports no crossing before reset only when it can assess every selected window.

In `--json`, `providers[].reported.limit_outlook` gives `status` (`reached`, `estimated`, `no_crossing_before_reset` or `unavailable`), `assessed_windows`, `selected_windows`, `timezone` and `checked_at_local`. Only estimates include `basis` (`observed_pace`), `estimated_at` (Unix seconds), `estimated_at_local` and `seconds_from_check` relative to the provider’s `checked_at`. The `windows` list links each reached or earliest estimated limit to its `window_key` and reset time. A reached limit was already at 100% when checked. Its exact crossing time is unknown.

The **even budget** divides the remaining percentage points by the hours until reset at the provider check. A rise from 45% to 60% used in one hour averages **15 percentage points per hour (pp/h)**. With 40% remaining and two hours left, that is below the **20 pp/h** budget. With four hours left, the same average is above **10 pp/h**. Check both windows before starting a long task. The budget is arithmetic only. It neither predicts task usage nor sets a provider limit.

In `--json`, each window under `providers[].reported.windows[]` pairs `observed_change` with `even_budget`. The latter gives `seconds_until_reset`, `percentage_points_per_hour` and `observed_vs_budget` (`below`, `equal` or `above`) before rounding. A measured zero counts. The comparison is unavailable (`null`) without two matching, fresh provider readings at least 30 minutes apart in the same live window. Local tokens and costs never enter the calculation.

### Codex banked resets

Run `aitm usage subscriptions --provider codex` to see the next expiry in local time with its UTC offset and how many banked resets expire in the next 24 hours. If three resets expire in 1, 23 and 25 hours, the count is **2**. Each credit counts once, even when several expire together. The count covers the account and stays the same with `--window 5h` or `--window weekly`.

Add `--json` to read `providers[].reported.banked_resets_expiring_next_24h`. The interval starts just after the report time and includes exactly 24 hours ahead. A zero means no credits expire in that interval. A stale reading, missing count, unknown upcoming expiry or mismatch with the reported balance gives `unavailable` (`null` in JSON). The count uses provider data only. It does not establish whether you can redeem a reset.

Each window lists the credit numbers that expire **before its scheduled reset** and flags any that expire **exactly at reset**, even on the first check. For resets in 2 and 4 hours, credits expiring in 1 and 2 hours give one early expiry and one tie for the first window. Both expire early for the second window. The same credit can appear in multiple windows.

In `--json`, `providers[].reported.windows[].scheduled_reset_expiries` contains `before_reset` and `at_reset` arrays. Each number refers to a row in the same report’s `credits` list, starting at 1. An empty array means zero matches. The whole comparison is `null` for a stale reading, incomplete inventory, unmeasured window or missing or elapsed reset. These times come from the provider and are independent of the estimated time to 100%.

### Local usage history

The collector saves counts, costs, timestamps, project labels and filtered identifiers in `events.sqlite3` in AITM’s data directory (`AITM_HOME` if set). **Usage → Overview → Recollect** scans for changes after you restore logs. AITM can’t recover activity lost before collection or rebuild history if both the database and source records are gone.

- **Pause** a source to stop new observations and keep past usage. To hide saved dashboard usage and disable collection, set `AITM_TOKSCALE=0` and restart the collector.
- **Delete** this profile’s dashboard history with `aitm usage dashboard --clear-history --yes` while the collector is running and no scan is active. Source logs, Session Explorer and subscription history stay intact. Automatic dashboard collection stays off across restarts until you choose **Recollect** or run `aitm usage dashboard --refresh`. Either can import remaining logs again.

### External client events

Run `aitm monitor-clients` for client IDs. Save one [session event](../protocol/event-v1.schema.json) per line in a UTF-8 `events.jsonl` file. The client ID supplies the source name. For example, to see sessions under **Cline**, run `aitm replay --client cline < events.jsonl` in Terminal.

In Windows PowerShell, put the file beside `aitm.exe` and preserve UTF-8 during replay.

```powershell
& {
    $previousInputEncoding = [Console]::InputEncoding
    $OutputEncoding = [System.Text.UTF8Encoding]::new($false)
    try {
        [Console]::InputEncoding = $OutputEncoding
        Get-Content -Encoding UTF8 .\events.jsonl | .\aitm.exe replay --client cline
    } finally {
        [Console]::InputEncoding = $previousInputEncoding
    }
}
```

## Build from source

Install Python 3 and the pinned Rust toolchain via rustup. From the repository root on macOS or Windows, run `python3 scripts/start.py --demo` for temporary sample sessions or `python3 scripts/start.py` for normal use. On Windows, you can use `py` in place of `python3`.

Run `cargo build --locked --workspace` to build the CLI under `target/debug/`. See the [architecture](design.md) and [verification workflow](../.github/workflows/verify.yml) for tests and packaging.
