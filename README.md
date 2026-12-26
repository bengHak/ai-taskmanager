# AITM · AI Task Manager

AITM brings terminal agents, Chrome chats, local models and bots into one desktop window. See which sessions need an answer, jump back to the original tab or terminal, and trace a spike in token usage to the sessions behind it.

[Install on macOS](#macos-release) · [Install on Windows](#windows-release) · [Find your first session](#first-launch) · [Connect Chrome](#chrome) · [Usage history](#local-usage-history) · [Subscription limits](#subscription-limits)

[![AITM demo showing how to open a local Codex conversation, find the peak hour in the 3D Usage Skyline and check a subscription reset](https://raw.githubusercontent.com/bengHak/ai-taskmanager/102ec540f809419890727cdc36688e94c9ebf0f6/docs/media/aitm-intro.gif)](https://cdn.jsdelivr.net/gh/bengHak/ai-taskmanager@102ec540f809419890727cdc36688e94c9ebf0f6/docs/media/aitm-intro.mp4)

[Watch the 33-second demo (1080p MP4)](https://cdn.jsdelivr.net/gh/bengHak/ai-taskmanager@102ec540f809419890727cdc36688e94c9ebf0f6/docs/media/aitm-intro.mp4) · Silent · AITM v0.1.126 with sample data

![Session Explorer groups 12 sessions by project, with 10 running and two waiting for a response](https://raw.githubusercontent.com/bengHak/ai-taskmanager/102ec540f809419890727cdc36688e94c9ebf0f6/docs/screens/gpui/monitor.png)

[Local conversation](docs/screens/gpui/inspector.png) · [Performance](docs/screens/gpui/performance.png) · [Daily token usage](docs/screens/usage/overview.png) · [3D Skyline](docs/screens/usage/skyline.png) · [Subscription limits](docs/screens/usage/subscriptions.png)

## Running

The [latest release](https://github.com/bengHak/ai-taskmanager/releases/latest) includes the desktop app, the local collector and the tools for reading usage. Both packages start the collector automatically and run without Rust or Python. You can try nine sample sessions without connecting an account.

### macOS release

On an Apple silicon Mac, download [AITM-macos-arm64.zip](https://github.com/bengHak/ai-taskmanager/releases/latest/download/AITM-macos-arm64.zip). Find its **SHA-256** on the [release page for the same version](https://github.com/bengHak/ai-taskmanager/releases).

In Terminal, from the folder containing the ZIP, run this command before unzipping it.

```sh
shasum -a 256 AITM-macos-arm64.zip
```

Compare the first value printed with the published SHA-256. If they differ, stop.

Once the checksum matches, unzip the archive, drag **AITM.app** into **Applications** (or `~/Applications`), and open it from there to avoid App Translocation.

The macOS app has an ad hoc signature. Apple has not notarized it. If macOS blocks the first launch because it cannot verify the developer or cannot check AITM for malicious software, dismiss the alert. In **System Settings → Privacy & Security**, scroll down to **Security**, click **Open Anyway** for AITM, then confirm **Open**. This adds an exception for AITM only. If macOS says AITM is damaged, contains malware, or will damage your computer, stop. [Apple Support: Safely open apps on your Mac](https://support.apple.com/en-us/102445)

Keep the extracted `AITM/extension/` folder if you plan to [connect Chrome](#chrome). For a preview, open `AITM Demo.command`. To end the demo, right-click the AITM menu bar icon and choose **Quit AITM**. You can set up the [Top Bar and floating capsule](#macos-top-bar-and-needs-attention) after launch.

### Windows release

Download [AITM-windows-x64.zip](https://github.com/bengHak/ai-taskmanager/releases/latest/download/AITM-windows-x64.zip). The Windows executables are unsigned. Find the ZIP’s **SHA-256** on the [release page for the same version](https://github.com/bengHak/ai-taskmanager/releases).

Open PowerShell in the folder where your browser saved the ZIP and run the following command before extracting it.

```powershell
(Get-FileHash -LiteralPath '.\AITM-windows-x64.zip' -Algorithm SHA256).Hash
```

Compare the result with the **SHA-256** in the `AITM-windows-x64.zip` row on that same version's release page. Uppercase and lowercase letters are equivalent. If the values differ or PowerShell cannot read the file, stop before extracting or running it.

Once the values match, extract the entire ZIP into one folder and run `Start AITM.cmd` from that folder. The package includes AITM, local observation and usage collection tools, the Chrome extension, the Hermes plugin, and the connection configuration helper.

To try the sample sessions, run `Preview AITM Monitor.cmd` from the extracted folder and select **Session Explorer**. Close the preview window to remove its temporary profile.

### First launch

1. Follow **Getting Started** and choose **Open Session Explorer** on the last step. The initial view groups sessions **By project** and shows **Running** sessions. Clear the status filters to see idle or waiting sessions too.
2. Start a [supported client](#connecting-live-sources) on the same computer. For example, [send a message in Claude Code](#find-your-first-session-from-a-release-zip) and keep the terminal open for the next discovery scan, about eight seconds. Web chats need a [one-time Chrome setup](#chrome).
3. Select a row to inspect its model, recent actions and results in **Session Detail**. For Codex and Claude Code, you can also opt into [local conversation history](#local-conversations-and-ai-work-summaries). If a session is missing, open [Doctor](#connection-doctor) to check the connection.
4. Open [Usage](#token-usage) to explore local token counts and costs. To check an account limit, choose [Subscriptions](#subscription-limits).

Reopen the guide under **Settings → General → Getting Started → Open guide**.

AITM follows your system language and falls back to English. Choose English, Korean, Japanese, Simplified Chinese, Traditional Chinese, Spanish, German or French under **Settings → General → Language**. You can also set `AITM_LOCALE` to a language code such as `ja` or `zh-TW`, or to `auto`. This also applies to `aitm demo`.

### Update AITM

When a new GitHub release is available, review the notes and update from the banner in the main window or **Settings → General → Updates**. On macOS, the newer app replaces an older collector using the same data directory. Existing sessions and acknowledged results stay in the local database. If you use [Chrome](#chrome), update the unpacked extension and reload it too.

For a check without installing anything, use the CLI bundled with your release. In later examples, replace `aitm` with the executable path below. On Windows, open PowerShell in the extracted folder containing `aitm.exe` and `Start AITM.cmd`.

| Installation | Check for updates |
| --- | --- |
| macOS, AITM.app in `/Applications` | `"/Applications/AITM.app/Contents/MacOS/aitm" update --check` |
| macOS, AITM.app in `~/Applications` | `"$HOME/Applications/AITM.app/Contents/MacOS/aitm" update --check` |
| Windows, PowerShell in the extracted folder | `.\aitm.exe update --check` |

Append `--json` to the check command for machine-readable output. Keep `--check` for a check-only run. To apply an available update, run the same command with `--check` removed. AITM downloads the package, verifies its SHA-256 digest, and starts installation.

From a [source checkout](#build-from-source), run `cargo run --locked --bin aitm -- update --check` from the repository root. On macOS, in-app and CLI updates can install the verified release into `/Applications/AITM.app` or `~/Applications/AITM.app` when launched from a development build (`target/`), App Translocation, or a read-only volume. The source checkout stays untouched. When no writable install target is available, such as a Windows development build or a read-only Windows folder, AITM gives you the release page URL for a manual update.

### Build from source

To run from source on macOS or Windows with the repository's pinned Rust toolchain (via rustup) and Python 3 installed, run from the repository root:

```sh
python3 scripts/start.py --demo
```

This opens a temporary SQLite database with 9 sample sessions (prefix with `AITM_LOCALE=en` to launch the demo in English). The two Codex sample rows each receive a separate output token stream. Select the **Test hardening** row to inspect its performance and recent steps in the right-side detail sidebar, or expand sources under **Performance**. Closing the window cleans up the demo collector and temporary DB.

```sh
python3 scripts/start.py
```

Normal runs store data in the user's application data directory. On Windows, you can use `py` instead of `python3` in the commands above. To run the collector and desktop app in separate terminals, use `cargo run --bin aitm-daemon` and `cargo run --bin aitm-desktop`, respectively. Setting `AITM_HOME` connects processes that share the same directory.

### Connection Doctor

Open **Doctor** in the main toolbar or **Settings → Doctor** for a read-only check. Choose **Source Doctor** beside a source or **Doctor** in Session Detail to narrow the scope. Review the scope beside the heading before choosing a repair.

Doctor checks the collector, version and build, source discovery, and source and session connectivity. Connection history shows interruptions, their source, evidence, possible next steps and the next confirmed state where available. For Chrome it checks host registration separately from a profile response, matching tab, and observed traffic. Older extensions can answer a profile ping without identifying a tab. **Copy report** copies the same redacted fields as CLI JSON, including timestamps in Unix milliseconds.

Run the read-only Doctor command for your installation. On Windows, open PowerShell in the extracted ZIP folder containing `aitm.exe` and `Start AITM.cmd`.

| Installation | Command |
| --- | --- |
| macOS, AITM.app in `/Applications` | `"/Applications/AITM.app/Contents/MacOS/aitm" doctor` |
| macOS, AITM.app in `~/Applications` | `"$HOME/Applications/AITM.app/Contents/MacOS/aitm" doctor` |
| Windows, PowerShell in the extracted folder | `.\aitm.exe doctor` |

For a [source build](#build-from-source), run `cargo build --workspace` from the repository root, then run `./target/debug/aitm doctor` on macOS or `.\target\debug\aitm.exe doctor` in PowerShell from that same directory.

Append the options below to the command for your installation. For example, in the extracted Windows folder, run `.\aitm.exe doctor --source Codex --session SESSION_ID --json` with your session ID.

| To do this | Append these options |
| --- | --- |
| Run safe automatic repairs across all non-paused sources | `--fix` |
| Run safe automatic repairs for one source | `--source Codex --fix` |
| Diagnose a Codex session and print JSON | `--source Codex --session SESSION_ID --json` |
| Repair an Antigravity session | `--source Antigravity --session SESSION_ID --fix` |
| Resync an open ChatGPT conversation | `--source 'ChatGPT · PROFILE8' --session CONVERSATION_ID --repair resync` |
| Show all options | `--help` |

Use the exact source from the app, including the eight-character profile suffix for a Chrome source. Plain diagnosis leaves preferences and history untouched and can read saved history with the collector offline.

In the desktop app, review the target, changes and impact before choosing **Apply changes**. Cancel or press Esc to keep the current state. The app rechecks the plan before applying it. A changed plan requires another diagnosis. Collector restart and Chrome registration are separate global actions. A desktop batch only touches the listed sessions.

The CLI runs **Doctor Fix** (`--fix`) directly in the requested scope. Doctor checks local sessions against saved provider records and requests snapshots from matching Chrome tabs that are already open. Global and source checks can also restart an offline or replaceable collector and re-register the Chrome host when a relevant extension ID is known. The repair summary shows verified results, unchanged or failed attempts, and remaining session issues. A batch exits with status 0 if at least one repair was verified, even when other issues remain. It exits with status 2 if none were verified.

Doctor Fix never resumes paused sources, clears failed runs, or opens browser tabs. A newer, authoritative idle record can confirm that work is idle while keeping its connection history. A confirmed completion or failure keeps its own outcome. Missing tabs, quiet hooks, and missing files cannot establish what happened during a gap.

For a newly created `codex exec --json` thread whose stream to `aitm codex` ends early, Doctor can verify the original run's completion from its local Codex rollout. The rollout must establish a single, matching turn that completed after the stream disconnected. Repair preserves the run and its Gap history.

Choose `--repair rescan` to run local discovery and verify the selected session afterward. `--repair restart` uses the bundled collector's platform-specific reconnect/start controls. `--repair resume` explicitly enables the selected paused source. `--repair register-host` reuses an existing extension ID when available. For first-time registration or to open a conversation, use the existing Connections or session controls. A repair exits with status 0 after verification and 2 when the action is unavailable or recovery cannot be verified. The report states what was verified, such as a resumed preference, a responding collector, a fresh observer signal, or a persisted session outcome.

### Command Usage

Open **Tool Calls → By Command** to compare command volume and elapsed time. Select **1h**, **24h**, or **7d** for the rolling period and its equally long predecessor. The top value in each cell is the current period. **All** shows lifetime counts, including calls without a start time. The source selector and the session scope from **Open in Tool Calls** apply to both periods. Sort by **Calls**, **Call change**, or **Total elapsed**. Call change ranks by the size of the increase or decrease.

Each eligible shell call contributes its leading recognized executable and, when available, a fixed subcommand such as `git status` or `git diff`. Input, status, and polling tools that continue an earlier command stay in **By Tool**. Command analytics store fixed labels and observation fields. Across providers, aliases, compound commands, unknown executables, and call inputs retained only as a title can limit coverage.

| Source | Command evidence | Outcome evidence |
| --- | --- | --- |
| Claude Code | Tool input from hooks and JSONL tool uses, or older saved command previews | Hook and transcript tool results |
| Codex | Stream command items, rollout argument objects and local shell argv, and structured rollout `CommandExecution` items for AI-launched commands. Older command previews can contribute when unambiguous. | Structured execution outcomes, explicit stream exit/error, and newly indexed rollout exit metadata or exit headers |
| OpenCode | SQLite tool input, independent of the display title | Explicit persisted tool state |
| Hermes | SQLite assistant tool-call arguments or older saved command previews | Newly indexed structured result flags, errors, or exit codes |
| Copilot CLI | Execution-start arguments or older saved command previews | Newly indexed explicit execution success/failure |
| Cursor IDE and OpenClaw | Local JSONL tool arguments in supported Anthropic/OpenAI-shaped records, including OpenClaw's `exec` input. Older records contribute if their command previews were saved. | Newly indexed explicit result error/success flags when present |
| Antigravity CLI and IDE extension | SQLite step arguments and fallback JSONL tool arguments, or older saved command previews | Newly indexed SQLite tool step outcomes. Fallback transcript status can cover the whole step. |

Browser chat observations and other sources that only report session activity or tool names contribute no command inputs. Existing indexed records are reused automatically. Codex history with structured command events is filled in through a bounded rollout pass. Code-mode wrapper records stay under **By Tool**. Their JavaScript and tool output are excluded from command analytics. The collector deduplicates updates by source, session, and call ID. Sources that expose the same invocation with different IDs can contribute separate observations.

**Timed** shows how many calls have a usable observed start/result span. Total elapsed sums those samples and mean elapsed uses the same sample set. Observed elapsed can include queueing, approval, or response delivery and parallel spans can overlap. **Failed** displays failures among known outcomes, with **—** when there are no outcome samples. The **Coverage** control explains gaps for the selected scope.

#### Command statistics from the CLI

In the desktop app, **Commands with failures** matches command outcomes in either comparison period. Opening a command keeps the matching period and failed command outcomes. An interrupted call can have a failed command outcome. Use **Interrupted** to see these calls. **Failed** matches only the call status. The failure denominator in command statistics excludes unknown command outcomes. Use **Back**, Alt+Left, or ⌘[ to return to the command list with its filters and sort order.

With the matching collector running, use `aitm tool-calls --stats --by-command` to compare shell commands across the full filtered set. For example, these commands show the last 24 hours for Codex in text and JSON.

```sh
aitm tool-calls --stats --by-command --source Codex --since 24h
aitm tool-calls --stats --by-command --source Codex --since 24h --json
```

Use `--source S`, `--session ID`, `--since 1h|24h|7d|30d|all` and `--search TEXT` together or separately. Include the source when session IDs overlap across clients. The default `all` includes undated calls. Rolling periods use the start time. Future starts are excluded. Search matches the same fields as tool statistics, including saved previews, models and command labels. The report header shows the period and active filters without printing session IDs, search terms or uncatalogued source names.

To see which models account for a command's failures and measured time, add `--by-model`. The first example compares all providers over the last hour. The second also shows how much time went to successful and failed calls in each group.

```sh
aitm tool-calls --stats --by-command --by-model --since 1h
aitm tool-calls --stats --by-command --by-model --outcomes --since 1h --json
aitm tool-calls --source Codex --since 1h --model gpt-5.3-codex --status failed --json
```

Each command's `by_model` rows show the same metrics for each provider and exact, case-sensitive model recorded on the calls. A model change within one session can produce multiple rows. Missing or blank models appear as `unreported` (`null` in JSON). Uncatalogued providers and unsafe model labels get separate aliases such as `Other #1` and `Hidden #1`, valid only within that report. Use `--by-model` separately from `--failure-streaks`.

To see which model recorded occasional long waits for the same command, run `aitm tool-calls --stats --by-command --by-model --latency --since 1h` with optional `--json`. For example, two models can each average 100 ms across 100 timed calls while their P95 values are 100 ms and 550 ms. Compare each row’s `timed` count with `calls` to see how many measurements are missing. These observations cannot establish that a model caused a delay or failure.

To inspect a group, use its source and model as in the last example. `--model NAME` matches the exact, case-sensitive model recorded on each call. It excludes calls with no observed model and combines with the other filters before paging or aggregation in list mode and all statistics modes. Without `--source`, the same name matches across providers. Unknown names return no matches. Command reports mark the model filter as `filtered`. Only `--by-model` displays observed model labels. Use the matching collector because the CLI rejects unconfirmed model filters and breakdowns. The last example lists failed tool calls. A command can also fail inside an interrupted call.

To choose a session to inspect, add `--by-session`. For example, compare sessions that ran `cargo test` under the same provider and model in the last hour. Use the ID from a row to inspect its calls.

```sh
aitm tool-calls --stats --by-command --by-session --source Codex --model gpt-5.3-codex --since 1h --search "cargo test"
aitm tool-calls --stats --by-command --by-session --source Codex --model gpt-5.3-codex --since 1h --outcomes --json
aitm tool-calls --source Codex --session SESSION_ID --model gpt-5.3-codex --since 1h --search "cargo test"
```

Each command's `by_session` rows group calls by provider and exact session ID across the selected models. Rows with more failures come first, then those with more cumulative measured milliseconds. Overlapping calls each contribute their full span, so the total can exceed wall time. Compare the mean and timed count to distinguish slower calls from more calls. Use `--by-session` separately from `--by-model`, `--latency` and `--failure-streaks`.

Only this command breakdown displays session IDs. Alphanumeric IDs of up to 32 characters with optional hyphens and UUIDs appear as `session_id`. Other IDs, recognized credentials and IDs from uncatalogued sources use the same source-specific `session_ref` as `snapshot --waiting-sessions`. A reference cannot be used as a `--session` filter. Blank IDs share an `unreported` row per provider (`session_id: null` in JSON). Review IDs before sharing a report.

The summary and each `by_command` row show `calls`, `known_outcomes`, `failed`, `timed`, `total_elapsed_ms` and `mean_elapsed_ms`. Only observed command outcomes contribute to failures. Only terminal calls with a valid observed start and end contribute to elapsed time, including zero-length spans. The mean divides total milliseconds by the timed count and drops fractional milliseconds. With no relevant samples, failures or elapsed values read `unavailable` in text and `null` in JSON. A measured zero stays `0`.

Rows are sorted by call count descending, then by command name. Unrecognized shell calls share the `Unclassified` row. Command labels omit arguments, paths and output. Omit `--by-command` for the usual tool breakdown, or use `--canonical` instead for canonical tool names. `--by-command` requires `--stats` and conflicts with `--canonical` and `--ingest`. The list options `--tool`, `--status`, `--limit`, `--offset` and `--oldest` cannot be used with `--stats`.

To decide whether to inspect failures or slow successes, run `aitm tool-calls --stats --by-command --outcomes --source Codex --since 1h` with optional `--json`. For example, four failures out of 202 known results might account for 18,200 ms or just 200 ms of the same 37,800 ms total. Check the timed counts alongside the sums. A failure without a valid span still counts as a failure.

The summary and each command add `outcomes`. Both `succeeded` and `failed` show `calls`, `timed` and `total_elapsed_ms`. Each measured span contributes its full duration, including overlaps. These sums cannot establish wall time, cause or potential savings. Calls without a known command result appear in `unknown_calls` and contribute to neither outcome. Their valid terminal spans still count in the ordinary total, so the two sums can differ from that total. Use `--outcomes` separately from `--latency` and `--failure-streaks`.

To compare typical calls with slower ones, run `aitm tool-calls --stats --by-command --latency --source Codex --since 1h` with optional `--json`. Two commands can both average 1,000 ms while one has a P50 of 100 ms and a P95 of 15,100 ms and the other has both at 1,000 ms. Use `--session ID` to narrow the comparison, then inspect individual calls by dropping `--stats --by-command --latency`.

Each command and, with `--by-model`, each model row adds `p50_elapsed_ms` and `p95_elapsed_ms`. For each group, take all `n = timed` elapsed values after filtering and before pagination. In ascending order, the nearest rank for percentile `p` is `ceil(p*n/100)`, counting from 1. This includes measured zeros and skips missing timings. With no timed calls, both percentiles are `unavailable` in text and `null` in JSON. The summary and row order stay unchanged. Use `--latency` only with `--stats --by-command` and separately from `--failure-streaks`.

To find which commands failed repeatedly in a session, run `aitm tool-calls --stats --by-command --failure-streaks --since 24h` with optional `--json`. This ranks commands by calls in streaks, then all matching calls (both descending), then name. Ordinary totals stay intact. The summary and each command add `failure_streaks` with the number of distinct `runs`, their `calls`, the `timed` subset and its summed `total_elapsed_ms`. Two failures measured at 9,000 ms each count as one run, two calls and 18,000 ms. With no measured spans the sum is unavailable.

A run is a maximal sequence of at least two known failures of the same recognized label, ordered by start within one source and session in the selected period. A success, unknown result, other tool or label, unclassified call or call excluded by search or model breaks the sequence. Tied starts and calls with observed overlaps are excluded from runs and break them. Undated calls have no place in the sequence. A missing end leaves timing unknown. Labels can cover different arguments, and a streak alone establishes no retry, cause or potential savings.

### Token Usage

**Usage → Overview** opens on the last seven local calendar days, including today. Select a day to inspect its hours, then choose a model or agent to find the contributing sessions. You can browse and export local usage without signing in to a provider.

#### Local usage history

On first collection, AITM reads supported logs and caches available on this computer. After a restart, Usage shows the saved report while the collector checks for changes in the background. The collector imports changes, reuses unchanged session data and saves updates together with its scan progress. Choose **Recollect** in Overview to request a scan, for example after restoring logs or adding Antigravity CLI conversations in Orca’s per-session folders.

Collected usage survives log truncation, rotation or replacement, temporary loss of access and worktree deletion. An empty source leaves earlier observations intact. If a refresh fails, the last successful report and its collection time stay visible. AITM cannot recover activity that disappeared before collection, or rebuild missing history if both the local database and the source records are gone. Warp balances are snapshots.

The collector saves token counts, costs, timestamps, filtered identifiers, project labels and fingerprints in `events.sqlite3` in AITM’s local data directory (`AITM_HOME` if set). Usage history excludes prompts, replies and credentials.

Pausing a source stops new observations and keeps earlier usage. To disable dashboard collection and hide saved usage without erasing it, set `AITM_TOKSCALE=0` and restart the collector.

**Delete saved dashboard history.** To clear only the current profile, run `aitm usage dashboard --clear-history --yes` while the collector is running and no scan is in progress. This leaves source logs, Session Explorer sessions and subscription quota history intact. Automatic dashboard collection stays off across restarts until you choose **Recollect** or run `aitm usage dashboard --refresh`. Either action can import records still present in the source logs.

#### Explore the report

The 24-hour profile combines the same wall-clock hour across dates. The timeline distinguishes repeated hours by UTC offset. The Activity calendar covers the latest twelve months. **Models** groups responses by provider and model ID, so Gemini 4 Neon High and XHigh appear together as `gemini-4-neon` when both report that ID.

Hover over a bar or use **Tab** and the arrow keys to read the exact time, tokens, cost and session count. A hollow circle marks an observed zero, a triangle marks a positive bar shorter than one pixel, and a dash or gap means no records. The summary counts sessions observed in the selected period. The footer counts sessions in Session Explorer.

The chart sits beside a sortable table that scrolls independently. Drag the divider or focus it and press **← / →** to resize the panes. Double-click the divider or press **Enter** while it has focus to reset the split. **Jump to table** moves keyboard focus to the table controls. In a narrow window, select **Table** or a chart view to switch between them. The back arrow above the tabs names the view you will return to.

Choose **3D** in Overview to see usage by local date and hour. In Models and Agents, the third axis identifies the category. A one-day selection shows local hours. Longer selections use daily or wider intervals across the whole period. The numbered key pages through six categories at a time in name order, on a common scale. Select a key to find its row, or click a bar to see the sessions for that category and interval. The chart total covers the page in view. Undated records and account totals stay outside the time axis. **2D** returns to the trend or the Agents table with its inline token charts.

[![3D Usage Skyline with token counts by date and local hour. The tallest bar marks 461.5k tokens at 14:00 on December 24.](https://raw.githubusercontent.com/bengHak/ai-taskmanager/102ec540f809419890727cdc36688e94c9ebf0f6/docs/screens/usage/skyline-detail.png)](docs/screens/usage/skyline.png)

In **3D Skyline**, the nearest corner marks today's current hour in the report's time zone. Earlier hours recede from that corner, wrapping at midnight within each date. An empty outline means there is no record for that slot. For a past period, the latest recorded slot comes first. **Chart limit** sets the size of each date-by-hour page. Use the older and newer range controls to browse the rest of the report without changing the table. Drag to rotate, scroll to zoom and choose **Reset** to restore the initial view.

For longer periods, **Zoom recent range** opens the latest segment. Use the overview strip or the older and newer range buttons to move through the timeline on the same scale. **Full trend** restores the overview. Dense overviews show the peak observation in each displayed interval.

The heatmap marks a positive peak with a filled diamond, an observed zero with a ring, and a missing observation with an empty cell. A cross marks an unavailable value. Series numbers identify chart entries across table sorts. Cost coverage counts usage records by pricing status. Usage totals cover the selected period, while Session Explorer shows the collector’s current snapshot.

Client, model and provider filters apply across views. Search narrows the current table and the corresponding 3D view. Choose **Export report** for CSV or JSON. Both formats include every matching row and preserve the reporting zone and cost coverage. Session detail shows the selected period's model breakdown and opens Session Explorer when the source and native ID match. Press **T** for today, **⌘K / Ctrl+K** to search, **↑ / ↓** to select a row, **Enter** to open it and **Esc** to return.

Both release bundles include Tokscale 4.23.1 and an offline companion built from the same parser revision. Sources that synchronize separately appear after their local cache is populated. Missing prices and token counters display as **—**. Warp reports account or workspace requests and spend in All time because its cache omits the start of the billing period. Reconstructed daily estimates are excluded. Codex and Claude transcript times that coincide with a possible file-modification fallback remain undated.

#### Subscription limits

In **Usage → Subscriptions**, select Codex, Claude, Antigravity, Grok or GitHub Copilot and choose the provider’s check button, such as **Check Codex**. Each check requires the corresponding provider login or local service. After a check, **15m auto-track** can repeat checks while Subscriptions is open. The provider reports account limits and reset times. Local token shares can help explain activity on this computer, but cannot tell you how much of the account quota a project used.

Codex uses the installed app-server and a managed ChatGPT login. It shows [reported quota windows](https://learn.chatgpt.com/docs/app-server) and available banked resets, including expiries when supplied. Claude uses the bundled helper for quota checks. The helper cannot report Claude reset credits or their expiry dates. Check **Settings → Usage** in Claude. See [Claude usage limits](https://support.claude.com/en/articles/11647753-how-do-usage-and-length-limits-work).

Select the [priority shortcut](docs/live-permissions-and-limits.md#find-a-limit-and-inspect-local-activity) to inspect the reached limit or earliest supported forecast. **Top local sessions** ranks observed tokens across accounts within that window. A linked session opens in place. Close its detail to return to the selected limit.

Subscription charts and provider details scroll separately. Select the provider name to find its matching section in the other pane, or select a limit to change that provider’s chart. The same divider controls resize the panes. Narrow windows keep each chart with its limits and local breakdown. The chart shows verified quota observations. A dashed estimate and the optional local activity overlay are separate from those observations.

#### Check Codex limits from the CLI

Run `aitm usage subscriptions --provider codex` with the collector running. Look for `next banked reset expiry: 2026-12-27 09:00:00 +09:00 · 2 (#2, #4)`. In this example, credits #2 and #4 expire first, together at 09:00 local time. Check their types in the numbered list. This summary covers the whole account even with `--window 5h` or `--window weekly`.

In JSON, `reported.next_banked_expiry` gives `status: "upcoming"`, `expires_at` in Unix seconds, `count` and one-based `credit_numbers` pointing into `reported.credits`. A confirmed zero gives `none`. Stale readings give `stale`. Missing counts, unknown upcoming dates or a count that disagrees with the details give `unavailable`.

Under each scheduled reset, `banked resets expiring before reset: 1 (#2)` means the second listed credit is the only one due to expire between now and that reset. A credit expiring at 23:55 counts toward a 00:05 reset the next day. A credit expiring exactly at 00:05 does not. The same credit can appear under both 5h and weekly, so don't add those counts together.

The report keeps the provider’s banked count and shows the last check and individual expiry dates in local time with UTC offsets. The comparison shows `unavailable` for stale readings, missing or elapsed resets, unknown upcoming expiry dates or a mismatch between the upcoming credits and the provider count. This date comparison neither checks eligibility nor spends credits. Check [Codex usage](https://chatgpt.com/codex/settings/usage) before relying on a credit. Extra balances and local activity do not affect the comparison.

Check again with `aitm usage subscriptions --provider codex` to see which quota moved. If both windows now show 60% used, a 5h reading of `+15 pp over 30 min (from 45% used)` and a weekly reading of `0 pp over 30 min (from 60% used)` mean only the 5h quota rose. The interval is the time between provider checks. Local token counts play no part in this comparison.

Compare checks of different lengths using the interval average in percentage points per hour (pp/h). A rise from 45% to 60% averages `30 pp/h` over 30 minutes or `10 pp/h` over 90 minutes. An unchanged reading gives `0 pp/h`. For intervals under 30 minutes, AITM shows the change and elapsed time but marks the average as unavailable. Waiting at least 30 minutes limits the effect of a one-point rounding step to 2 pp/h. The average describes the past interval only.

The first verified CLI check automatically saves a local baseline for each selected window and shows `unavailable`. AITM keeps only the latest reading per matching account, workspace, plan, limit and window under a salted key in the local quota store. The same 90-day history cleanup applies. A reset change, an ambiguous or stale reading, or an inaccessible store leaves the comparison unavailable. Desktop history and rollout logs cannot establish a CLI baseline. In JSON, each reported window’s `observed_change` is `null` or gives `previous_checked_at` in Unix seconds, `previous_used_percent`, `elapsed_seconds`, `percentage_points` and `percentage_points_per_hour`. The last field is `null` for intervals under 30 minutes.

If Codex identifies your account and the quota request fails, AITM stops there so another installation cannot substitute its login or limits. Retry the check. The desktop shows the failed attempt time beside the warning and labels any previous reading for that account as stale. An elapsed 5-hour window does not prove that usage has returned to 0%. The CLI reports `status: request` and the failure time. In JSON, `request_failed_at` is in Unix seconds and `reported` is null until a check succeeds.

Use `--window 5h` or `--window weekly` to narrow the quota windows. The account’s banked resets remain visible. A short account label identifies the account only within that report. In `--json`, `checked_at`, `resets_at` and `expires_at` use Unix seconds.

Run `aitm usage subscriptions --provider codex --by folder --basis tokens --window 5h` to see where local activity occurred. Choose `repo`, `folder` or `worktree` and a basis of `cost` or `tokens`. A folder with all 520 observed tokens has 100% of local activity even if the provider reports 40% quota used. When the provider omits a reset, the CLI labels the rolling local window.

Check **local collection** separately from the provider check. A ready snapshot shows the last successful collection time. During refresh or after failure, the report labels any previous snapshot and retains its original time. Wait for an active scan or retry with `--refresh --wait 30`. This exits nonzero with empty stdout if collection fails, is unavailable or times out. If collection is disabled, enable it with `AITM_TOKSCALE=1` and restart the collector. If helpers are unavailable, restore both and restart.

In JSON version 1, each `local_window_activity[]` entry adds `collection`. Its `status` and `collected_at_ms` repeat the top-level collector state and last success in Unix milliseconds. Its `snapshot` is `ready`, `previous` or `unavailable`. Read `bounds.used_rolling_fallback` and `bounds.elapsed` for the window timing. Existing measured totals and shares keep their shape, including zero tokens for `no_local_activity` in a collected window. Consumers must allow null `local_totals` and record counts with empty breakdowns for `collection_unavailable`, `snapshot_before_window`, `duration_unavailable` and `scope_unmappable`. Earlier versions could emit zero placeholders for missing data.

#### Read the dashboard from the CLI

For a source build, run `python3 scripts/install_tokscale.py target/debug` to install both helpers before starting the collector. Restart it if it is already running. `AITM_TOKSCALE_BIN` selects a matching Tokscale executable with the companion beside it. `aitm usage` retains the original CLI report. `aitm usage dashboard --all` reads the dashboard report from the local daemon. Use `--query '{"period":"All","group":"Agent","clients":["codex"]}'` to report all-time Codex usage. Omitted fields use their defaults. Unknown fields cause the command to exit with an error and no report.

For scripts that need a fresh report, run `aitm usage dashboard --all --refresh --wait 30`. `--wait` requires `--refresh` and accepts 1 to 240 whole seconds for collection and snapshot retrieval. The command prints one complete JSON report with status `ready` after collection succeeds. If collection fails, is unavailable, or exceeds the deadline, the command exits nonzero with a diagnostic on stderr and empty stdout. With a compatible daemon, `--refresh` alone returns immediately with the current status and any cached report.

#### Compare model token usage from the CLI

Run `aitm usage dashboard --compare-models` to see which model had the largest increase in observed tokens over the last seven local dates, including today. The previous period covers the seven dates immediately before them. To narrow both periods to Codex or choose an inclusive date range, use the dashboard query.

```sh
aitm usage dashboard --compare-models --query '{"clients":["codex"]}'
aitm usage dashboard --compare-models --json --query '{"period":{"Custom":["2026-12-10","2026-12-11"]},"clients":["codex"]}'
```

The second command compares December 10–11 with December 8–9 in the displayed time zone. Both periods use one snapshot. Add `--refresh --wait 30` to wait for fresh data. All-time periods and date-specific scope filters are incompatible with comparison.

Each row groups one provider and model. The largest signed change comes first, even when another model used more tokens. For example, if A goes from 3,000 to 2,800 and B goes from 1,000 to 1,700, B ranks first at +700 and the overall change is +500. The comparison sets grouping and order. Client, provider, model, scope and model-label search filters apply to both rows and totals. The output lists scope types and whether a search was used, omitting private scope values and search text.

In JSON, `previous_dates` and `current_dates` give the inclusive bounds. Each entry in `report.rows` and the overall `report.total` contain `previous`, `current` and `delta` in tokens. A dash (`null`) means no observation. A missing side contributes zero to the change, while two missing sides leave the change unavailable. A measured zero stays 0. A null `report` means no snapshot is available. These local observations cannot establish quota use or explain why activity changed.

#### Find the sessions behind a model's token change

Choose one known provider/model pair from the model report and keep the same dates and client filters. For example, to compare Codex sessions using OpenAI's `gpt-5` over the two periods above, run

```sh
aitm usage dashboard --compare-sessions --query '{"period":{"Custom":["2026-12-10","2026-12-11"]},"clients":["codex"],"models":[["openai","gpt-5"]]}'
```

Add `--json` for scripts. The session with the largest signed increase appears first. If one rises from 600 to 1,200 and another falls from 1,400 to 1,300, the first ranks higher at +600, even though its current count is smaller. The model total rises by 500. The same date and missing-count rules apply as above. Search now matches session labels, including the original ID and client. All filters apply to both periods and the total.

Each row shows the client and a stable `session_ref`. To match a session privately, take the first 24 hexadecimal digits of the SHA-256 hash of the compact UTF-8 JSON pair `[client,session_id]` from the ordinary Session dashboard. Use the original ID for search. Identical IDs from different clients stay separate. When a client or session cannot be identified, its observed tokens appear in `report.unattributed` and the total, outside the ranking. This field is omitted when all observed tokens are attributed. Account aggregates without measured tokens are excluded.

#### Compare session counts, typical usage and the largest session for one model

Use the same provider/model pair, local dates and session filters as `--compare-sessions`. The command compares your selected dates with the immediately preceding period of equal length in local calendar days.

```sh
aitm usage dashboard --compare-session-averages --query '{"period":{"Custom":["2026-12-10","2026-12-11"]},"clients":["codex"],"models":[["openai","gpt-5"]]}'
```

Both examples show a rise from 2,000 to 2,500 attributed tokens.

| Distinct sessions | Mean tokens per session | What to inspect next |
| --- | --- | --- |
| 4 → 5 | 500 → 500 | Look for newly observed sessions in `--compare-sessions`. |
| 4 → 4 | 500 → 625 | Check which sessions had the largest token increases. |

Even when the mean stays flat, the distribution can change. In this example, both periods have four sessions, 2,500 attributed tokens and a mean of 625.

| Period | Tokens in each session | Median tokens | Largest session share |
| --- | --- | --- | --- |
| Previous | 625, 625, 625, 625 | 625 | 25% |
| Current | 500, 500, 500, 1,000 | 500 | 40% |

Here the median fell by 125 while the largest share rose by 15 percentage points. Inspect the large session first. If the median rises while the largest share stays steady, review work common to several sessions. Check the sample size before drawing conclusions. A single positive session always has a 100% share. These observations cannot establish a cause or measure provider quota.

Each period totals matching records by client and session ID across days and projects. The same session can count once in each period. Equal counts can represent different sessions. Tokens without a usable client or session ID appear separately and are excluded from all calculations.

Add `--json` for the following fields under `report`. Each has `previous`, `current` and `delta`. Changes require both values and use unrounded figures. Text shows means, medians and percentages to two decimal places. Neither format lists session IDs or references.

| Field | Meaning |
| --- | --- |
| `sessions` | Number of distinct attributed sessions with measured tokens |
| `attributed_tokens` | Sum of those sessions’ token totals |
| `tokens_per_session` | Attributed tokens divided by the session count |
| `median_tokens_per_session` | Middle session total in sorted order, or the mean of the two middle totals |
| `largest_session_share_percent` | Largest single session total divided by attributed tokens, multiplied by 100. The delta is in percentage points (`pp`). |
| `unattributed_tokens` | Measured tokens excluded from the comparison |

A measured zero counts toward the mean and median. With zero attributed tokens the share is undefined. A period with only unattributed usage has zero attributed sessions and tokens, with no mean, median or share. Missing or undefined values appear as dashes (`null`). A period without matching measurements has no values. A missing snapshot leaves `report` null.

#### Compare fresh input, cache reads and output for one model

After spotting an increase, keep the same period and select one known provider/model pair. Run

```sh
aitm usage dashboard --compare-components --query '{"period":{"Custom":["2026-12-10","2026-12-11"]},"clients":["codex"],"models":[["openai","gpt-5"]]}'
```

For example, a rise from 2,000 to 2,500 tokens could include 400 more fresh input tokens and 100 more output tokens, with cache reads and reasoning unchanged. In that case, check prompt context first. If the changes switch, check response length first. When both changes are available, the larger signed change appears first. The same model-label search, scope and filters apply to both periods.

The total counts each normalized token once. Fresh input excludes cache reads and writes. Output excludes separately reported reasoning. The three remaining rows show those counters separately. For example, Codex can report 100 input tokens including 20 cached reads, and 30 output tokens including 8 reasoning tokens. That contributes 80 fresh input, 22 output, 20 cache reads and 8 reasoning tokens to a total of 130.

If input stays flat while fresh input rises, check the **cache read share** before reviewing repeated prompt context. Suppose the selected model used 1,000 input tokens in each of December 8–9 and December 10–11 in the local time zone. Fresh input rose from 200 to 600 while cache reads fell from 800 to 400. The share fell from 80% to 40%, a change of −40 percentage points (`pp`). This can help you decide what to review without establishing why the share changed.

For each period, AITM divides total cache reads by total eligible input tokens (fresh input plus cache reads) and multiplies by 100. This requires a positive denominator and complete input and read counts across all matching Codex records. A fully cached input counts as zero fresh tokens. The normalized data cannot distinguish an omitted read count from zero reads. Either leaves the share unavailable, as do any cache writes, other clients or missing records for the period.

In `--json`, `report.eligible_input_tokens` gives the previous and current denominators and their token delta. `report.cache_read_share` gives `previous_percent`, `current_percent` and `delta_percentage_points`. The change uses both unrounded percentages. Unavailable values appear as a dash in text and `null` in JSON.

Add `--json` to read `report.total` and `report.rows` with `previous`, `current` and `delta`. Each row identifies its `component` and gives `previous_coverage` and `current_coverage` across matching local records. A complete count covers every record for that period. A partial count sums only the known values. Missing counts appear as a dash (`null`). Component changes require complete counts on both sides. A period without records also leaves the total change unavailable.

Coverage describes the normalized records in this snapshot. Some clients omit counters or combine cached and fresh input. Input without a known cache split stays in the total but is excluded from fresh input. When the parser cannot distinguish zero from an omitted counter, the comparison leaves that count unavailable. A fully cached Codex input or an output consisting entirely of reported reasoning establishes a zero remainder. These observations cannot establish a cause or measure provider quota.

## Viewing Already-Running Sessions

Open **Session Explorer** to see local sessions and sessions observed through Orca. Select **Needs Response**, **Unread Results** or **Running** to filter the list. Clear all three to include idle, paused, failed and unavailable sessions. AITM remembers your grouping and status filters across restarts. The collector keeps working after you close the main window.

Search by project name, model or Git branch. Press `⌘K` on macOS or `Ctrl+K` on Windows to search, `↓` to jump to the first match and `Enter` to open [Session Detail](docs/screens/gpui/inspector.png). Check **Local session tracking** for the project, model, last action or token counts reported by the client. For unread results, **Mark matching results as read** respects the current search and source filters. **Undo** restores just that batch.

Handle approvals and input in the original session using the shortcut when available. On macOS you can also [connect a live Claude Code permission hook](docs/live-permissions-and-limits.md) to review a supported request once in Session Detail. This opt-in requires signed native Claude Code in manual (`default`) mode. Claude must already require a decision.

**Status unavailable** means AITM cannot verify the current task. Check its last confirmed state and time. Select **Diagnose** on the row to check that session without starting a repair. **Tracking paused** means AITM has stopped collecting from that source. The task may continue in the original app. When the collector is unreachable, dashes replace live counts and confirmed results and failures stay available. See [session status and connections](docs/session-status.md).

Switch from **By project** to **By bot** to follow Orca and Hermes work on the same time axis. Search, time range and the clock position stay in place. Each grouping keeps its own folded groups and selection. Open **Bot activity** to filter by provider or profile, **Needs you** for pending requests, or **History** for older work. Select a task or worker to inspect its source, delegation or runs. Use **N** to return to Now and **+** or **−** to zoom.

### Local conversations and AI work summaries

For a verified local Codex or Claude Code session, open **Session Detail → Conversation** and choose **Show local conversations**. This is off by default. Keep the source connected, tracking active and **Show Last Prompt** on. Scroll up or select **Load earlier messages**. The viewer reads local history into memory without uploading messages, calling a model or saving message bodies in the event database. Turn it off under **Settings → General → Show local conversations**.

[AI work summaries](docs/work-summaries.md) are a separate opt-in. With **Show Last Prompt** on, enable **Settings → General → AI work summary**. Choose **Generate summary** in Session Detail or opt into **Refresh summaries automatically**. For eligible live Codex and Claude Code sessions, AITM sends short request and public reply excerpts and the kind of action to the session’s model. This uses your signed-in plan and may cost extra.

### macOS Top Bar and Needs Attention

Under **Settings → Top Bar → Display Mode**, choose **Auto** for the notch, **Menu bar** or **Floating Capsule** to see running sessions even with the main window closed. The default is **Off**. The demo starts in **Auto**.

With **Floating Capsule** selected, pick one of nine positions in **Capsule position**. The default is **Top center**. Changes apply immediately on the same display and persist across restarts. When shown, the capsule chooses the display containing most of the active window. If it cannot identify a window, it tries the pointer’s display, then the primary display. Switching focus leaves it in place until you hide it or disconnect the display. See [macOS Top Bar](docs/macos-top-bar.md).

Press **Control+Option+Command+A** to open **Needs Attention** for pending requests, unvisited web sessions and other unread results. This works with the main window closed. Disable it under **Settings → General → Global Attention Shortcut**.

- Use `↑`/`↓` or `j`/`k` and press `Enter` to return to the matching Chrome tab, Terminal.app tab or tmux pane. The first jump to Terminal may request macOS Automation permission. If a jump fails, open Session Detail from the list.
- In Unread Results, press `R` to acknowledge the latest listed result or `Shift+Enter` to review individual results in Session Detail.
- Press `Esc` or click **×** to close the list. **Clear all** hides the listed events until AITM quits. New events still appear. Your tabs, sessions, history, acknowledgements and approval requests stay unchanged.

### How AITM detects sessions

Codex, OpenCode and Hermes sessions with a parent ID show **Parent session** in Session Explorer and **Needs Attention**. If AITM has observed the parent, select its name in Session Detail to jump to it. Otherwise, AITM shows its ID.

- **Codex** matches open rollouts against thread IDs to show context usage percentage, input/output/cache tokens, account limits, and reset times.
- **Antigravity** aggregates per-response usage from open conversation databases while deduplicating repeated records for the same response.
- **Hermes** displays sessions registered with the current Gateway connection. When an active turn can be confirmed, it is shown as running; otherwise, the last activity timestamp and status verification state are shown.
- **Copilot CLI, Gemini CLI, Cursor IDE, Droid, Pi, Qwen CLI, Grok Build, and others** are detected from session files correlated with running client processes. For clients that only keep files open briefly, AITM checks session files updated within the last 2 minutes after process startup. A file alone provides no proof of an active turn. Such sessions display **Status unavailable**.
- When **Orca** reports a client's sessions and task states, AITM displays them in Session Explorer under that client's name, distinguishes running from waiting states, and reflects termination signals for already-observed sessions.
- When a single process can be attributed to a single session, AITM displays its PID, child processes, and listening TCP ports. Resource usage for shared processes is shown per source in [Performance](docs/screens/gpui/performance.png).

The collector re-scans roughly every 8 seconds. Local counter-based tok/s measures the actual output token increase between two observations. For finer-grained tool and approval events, combine auto-discovery with the hooks or streams below. Demo mode shows only sample sessions from a separate DB.

### Running and waiting sessions from the CLI

Use `--live-sessions` to see which session needs a response while others run the same model. The rows and counts come from one collector snapshot, so a session changing state between commands cannot appear in both lists.

```sh
aitm snapshot --live-sessions
aitm snapshot --live-sessions --json
aitm snapshot --live-sessions --provider Codex --model fixture-mini
```

```text
Live sessions now: 2  running=1  waiting=1  approval=1 input=0 other=0 unreported=0
  status=waiting  Codex  model="fixture-mini"  session="sample-B"  reason=approval
  status=running  Codex  model="fixture-mini"  session="sample-A"
```

Search Session Explorer for `sample-B` to review the approval. Waiting sessions appear first, followed by running sessions. Each group is sorted by provider, current model and identifier. JSON includes `scope` (`now`), `running_sessions`, `waiting_sessions`, counts by wait reason in `reasons`, and a `sessions` array. Each row has a `status`. Only waiting rows include a `reason`. Inactivity alone never establishes a wait.

With `--live-sessions`, use `--provider` or `--model` alone or together. Both match the displayed names exactly, including case. For example, the last command excludes `fixture-mini-plus` and sessions using `fixture-mini` on other providers. The rows and all counts reflect only the matches, including in JSON. A session leaves the selection when its current model changes. Missing or hidden models never match `--model`. A successful search with no matches prints zero counts. If the collector is unavailable, the command exits nonzero without printing counts.

Use `--running-sessions` to see only running sessions.

```sh
aitm snapshot --running-sessions
aitm snapshot --running-sessions --json
```

```text
Running sessions now: 1
  Codex  model="fixture-mini"  session="sample-A"
```

Search Session Explorer for `sample-A` under Codex. If that session goes idle and `sample-B` starts running the same model, the count stays at one and the ID changes to `sample-B`. JSON includes `scope` (`now`), `running_sessions` and a `sessions` array ordered by provider, current model and identifier.

Use `--waiting-sessions` to decide where to respond first.

```sh
aitm snapshot --waiting-sessions
aitm snapshot --waiting-sessions --json
```

```text
Waiting sessions now: 2
  Codex  model="fixture-mini"  session="sample-A"  reason=approval
  Codex  model="fixture-mini"  session="sample-B"  reason=input
```

Search Session Explorer for `sample-A` under Codex to review the approval request, or `sample-B` to answer the question. JSON includes `scope` (`now`), `waiting_sessions` and a `sessions` array ordered by provider, model and identifier. Each row includes a normalized `reason`.

All three session lists show a complete `session_id` for alphanumeric IDs of up to 32 characters with optional hyphens and for UUIDs. They use `ref` (`session_ref` in JSON) for other IDs, recognized credentials and sources grouped under a common provider, such as browser profiles. A reference lets you track the same session across snapshots. Session Explorer search requires the original ID. To match it privately, take the first 24 hex digits of the SHA-256 hash of the compact UTF-8 JSON pair `[source,id]` from the full snapshot. The lists hide unsafe provider and model labels as `Other` and `unreported`. Keep identifiers and model names free of sensitive text.

For totals by provider and current model, use one of the grouped reports.

```sh
aitm snapshot --waiting-models
aitm snapshot --waiting-models --json
aitm snapshot --running-models
aitm snapshot --running-models --json
```

Choose one report per command. Each counts live, unpaused sessions **now**, once per source and session ID even when runs overlap. A missing model appears as `unreported` in text and `null` in JSON.

Waiting sessions follow Session Explorer’s Needs Response group. For example, `2  Codex  model="alpha"  approval=1 input=1 other=0 unreported=0` means one session needs approval and another needs input. Only the current run’s explicit `approval`, `input` or `user_input` reason identifies the request. Other nonempty reasons count as `other` without revealing their text. Missing or blank reasons and blocked agents count as `unreported`. Idle agents and resolved waits are excluded.

Running sessions follow Session Explorer’s Running group, which excludes idle, waiting, ended and stale sessions. All five reports show zero when no sessions match. If the snapshot is unavailable, they exit nonzero with a diagnostic on stderr and no counts. Plain `aitm snapshot` still returns the full JSON snapshot.

### Connecting External Client Session State

Use the CLI bundled with your ZIP to list the supported client IDs and their display names, then send session events from an existing `events.jsonl` file. Start AITM normally to run the collector before replaying events. Run the commands from the folder containing `events.jsonl`.

If `AITM.app` is in `/Applications`, run these commands in Terminal.

```sh
"/Applications/AITM.app/Contents/MacOS/aitm" monitor-clients
"/Applications/AITM.app/Contents/MacOS/aitm" replay --client cline < events.jsonl
```

If `AITM.app` is in `~/Applications`, run these commands in Terminal.

```sh
"$HOME/Applications/AITM.app/Contents/MacOS/aitm" monitor-clients
"$HOME/Applications/AITM.app/Contents/MacOS/aitm" replay --client cline < events.jsonl
```

On Windows, open PowerShell in the extracted ZIP folder and put `events.jsonl` beside `aitm.exe`.

```powershell
.\aitm.exe monitor-clients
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

From a [source checkout](#build-from-source), run `cargo build --workspace` from the repository root. Use `./target/debug/aitm` in Terminal or `.\target\debug\aitm.exe` in PowerShell in place of the bundled executable.

Write one [session event](protocol/event-v1.schema.json) per line. The `--client` option sets `source_id` to the selected client's display name, so the file can omit that field. Without `--client`, each event must provide its own `source_id`. For example, save this line in `events.jsonl` and update `observed_at` to the current UTC time before replaying it.

```json
{"schema_version":1,"event_id":"example-1","session_id":"example-session","request_id":"example-request","run_id":"example-run","observer_id":"example-observer","epoch":1,"seq":1,"observed_at":"2026-12-14T00:00:00Z","evidence":"local observer","kind":"generation.started"}
```

After replaying, look for the session under **Cline** in **Session Explorer**. Replace `cline` with another listed client ID to use that client's display name. Sources that only provide usage summaries require separate session events to appear in Session Explorer.

## Connecting Live Sources

| Source | Connection Method | Observation Scope |
| --- | --- | --- |
| ChatGPT | Chrome extension and native host | Generation and completion of standard text conversations, tab binding, and observation gaps. Recognizes both the current ChatGPT layout and the previous turn layout. |
| Gemini and Grok Web | Chrome extension and native host | Detects new and existing standard chats, submission, generation, and per-response completion controls where present. Separate from Gemini CLI and Grok Build. |
| Claude Web | Chrome extension and native host | Experimental response detection using streaming signals and copy controls. |
| Claude Code | Auto-discovery on macOS and Windows. Optional AITM hooks for detailed events. | Auto-discovery looks for local sessions tied to running Claude Code processes. Hooks cover submissions, tools, approvals, responses, and session end. When the PID, start time, and single-session attribution of the native Claude process running the hook are verified, CPU and RAM are displayed on that row. You can copy a session-resume command for an existing terminal from the panel. |
| Codex CLI | macOS auto-discovery. Optionally pipe `codex exec --json …` output to `aitm codex` | Thread, command, and turn success/failure, completion usage, and per-collection-window response average. Live receive-rate measurement requires actual output token events. |
| Antigravity CLI | Auto-discovery on macOS | Conversation ID, status, model, input/output/cache tokens, and dedicated process info for running CLI instances. |
| Ollama | Pipe JSONL output from `/api/chat` or `/api/generate` into `aitm ollama SESSION` | Estimated live receive TPS for streaming text using `cl100k_base`, plus engine TPS, request average, and token usage from the final chunk. Tokenization runs in-memory inside the adapter. |
| OpenClaw | Run `aitm openclaw` in an environment with a configured OpenClaw CLI | Calls the read-only Gateway `sessions.list` RPC every 5 seconds. Reads service connectivity, session list, and provider-exposed active run IDs. |
| Hermes | Gateway is auto-discovered. For detailed events, install and enable `adapters/hermes/aitm-observer` from the release bundle in your user plugins folder | Queries currently routed sessions, model/usage, and active turns. Collects session, turn, model call, tool, and human-input states from the optional observer hook. Set `AITM_BIN` to the absolute path of the `aitm` executable. |
| Orca | `aitm orca`, or `aitm orca --worktree "path:$PWD"` to scope to a specific workspace | Reads sessions and running, waiting, and ended states from the local Orca CLI. |
| OpenCode | Auto-discovery in release bundles | Status, model, and usage of sessions attached to running processes. |
| Local Processes | Daemon's OS process sampler | CPU and resident memory for identifiable executables. |

For a source checkout, use `target/debug/aitm` (or `target/debug/aitm.exe` on Windows). See the [Verification Log](docs/verification.md) for integration and test coverage.

### Chrome

#### From a release ZIP

1. Keep the `extension/` folder from the ZIP that matches the version of AITM you're running. On macOS, keep `AITM/extension/` from the extracted ZIP after moving `AITM.app` to Applications, then open the app. On Windows, extract the entire ZIP, keep `extension/` beside `Start AITM.cmd`, and run that launcher.
2. In Chrome, open `chrome://extensions`, turn on **Developer mode**, and click **Load unpacked**. Select the extracted `extension/` folder and copy the 32-character ID from the AITM extension card.
3. Select **Chrome Web Chats** in **Getting Started** or open **Settings → Connections → How to Connect Chrome**. Paste the ID into **Chrome extension ID (32 chars)** and click **Register now** to connect the extension to AITM’s native host.
4. Open or reload a ChatGPT, Gemini, Claude or Grok conversation in Chrome. Look for the conversation title and provider in AITM's **Session Explorer**.

To update, replace the unpacked extension files with the matching release folder, click **Reload** in `chrome://extensions`, and refresh open chats. If Chrome assigns a new extension ID, register it again in AITM. Check site access for the services you use on `chatgpt.com`, `gemini.google.com`, `claude.ai` (experimental) and `grok.com`.

Gemini supports `/app` and `/u/N/app` on `gemini.google.com`. Grok supports the homepage and `/chat` on `grok.com`, plus existing `/c/ID` and `/chat/ID` conversations. A blank composer creates no session. A rendered turn without a permanent URL has a temporary tab-specific binding until the service assigns its ID or the tab disconnects. Only permanent conversations can be reopened by URL. Detection depends on the visible page structure. A missing completion control or a quiet tab alone cannot establish that a response finished. The extension reads no Gemini or Grok message bodies.

The extension also attaches to already-open conversation tabs. Historical responses discovered on initial attach are recorded as already acknowledged. The Chrome guide shows **Chat tab detected** with the provider and title of the most recently observed live conversation. Click **Test opening original tab** to verify that Chrome focuses the tab. **Open Chrome tab** in Session Detail activates the tab in the observed profile. If the tab cannot be found, an option appears to open the URL in your default browser.

**Unvisited web sessions** counts each ChatGPT, Gemini or Grok conversation once when a new answer finishes in the background. Viewing it in the active tab of a focused Chrome window removes it from this group. A later answer can bring it back. Visiting a tab and acknowledging a result in Session Detail are independent.

With **Show Last Prompt** enabled, opening Session Detail for a ChatGPT session reads the current or most recent prompt from that tab. The preview is limited to 512 grapheme clusters and 2 KiB. AITM keeps the text in memory and never saves it to the event database or extension storage.

#### Remove Chrome native host registration

Use the CLI bundled with the release. Python is optional for setup and is unnecessary for removal.

| Installation | Command |
| --- | --- |
| macOS, AITM.app in `/Applications` | `"/Applications/AITM.app/Contents/MacOS/aitm" chrome unregister` |
| macOS, AITM.app in `~/Applications` | `"$HOME/Applications/AITM.app/Contents/MacOS/aitm" chrome unregister` |
| Windows, from PowerShell in the extracted folder | `.\aitm.exe chrome unregister` |

In `chrome://extensions`, remove the AITM extension if you're finished with it. If you register the host again, reload the extension and open or reload a conversation.

#### From a source checkout

From the repository root, run `cargo build --workspace`. Follow step 2 with the checkout's `extension/` folder, which already contains compiled JavaScript. To register the native host from the terminal, replace `EXTENSION_ID` with the ID you copied and run the command for your platform.

```sh
python3 scripts/configure.py chrome --binary target/debug/aitm --extension-id EXTENSION_ID --register
```

On Windows, use `py scripts/configure.py chrome --binary target/debug/aitm.exe --extension-id EXTENSION_ID --register`.

Start AITM using the source commands under [Running](#running), then follow step 4 to check the conversation. You can also register in the app as in step 3. When the guide finds the checkout's extension folder, **Copy extension path** copies its path.

The setup helper prints the manifest path. On macOS, it installs the bridge executed by Chrome under your user Application Support directory. To remove registration using a source build, run `target/debug/aitm chrome unregister` (or `.\target\debug\aitm.exe chrome unregister` in PowerShell). When developing adapters, rebuild the scripts with `cd extension && npm ci && npm run build`.

### Claude Code

#### Find your first session from a release ZIP

1. Start AITM normally using the [macOS](#macos-release) or [Windows](#windows-release) instructions. Open **Session Explorer** and clear the status filters so you can also see idle sessions.
2. In a local terminal on the same machine, run `claude` in your project. Send a message in the interactive Claude Code session and leave it open.
3. Give AITM about eight seconds for a discovery scan, then look for the **Claude Code** session in **Session Explorer**. AITM looks for a running `claude` process (`claude.exe` on Windows) and session metadata it can match to that process. The release bundle handles discovery without Python, Rust, a source checkout, or Claude Code hooks.

#### Optional hooks from a release ZIP

Use Python 3 and the `configure.py` from the same ZIP as your running AITM. The helper writes a separate settings file for detailed hook events.

**macOS.** In Terminal, change to the extracted `AITM` folder that contains `configure.py` and set the output path.

```sh
AITM_HOOK_SETTINGS="$PWD/aitm-hooks.json"
```

Run the command for your installed app location.

```sh
# /Applications
python3 configure.py claude --binary "/Applications/AITM.app/Contents/MacOS/aitm" --output "$AITM_HOOK_SETTINGS"

# ~/Applications
python3 configure.py claude --binary "$HOME/Applications/AITM.app/Contents/MacOS/aitm" --output "$AITM_HOOK_SETTINGS"
```

In the same Terminal, change to your project and start Claude Code with the absolute settings path.

```sh
claude --settings "$AITM_HOOK_SETTINGS"
```

**Windows.** In Command Prompt (`cmd.exe`), change to the extracted folder containing `configure.py`, `aitm.exe`, and `Start AITM.cmd`. Use the Python 3 launcher to generate the file.

```bat
set "AITM_HOOK_SETTINGS=%CD%\aitm-hooks.json"
py configure.py claude --binary "%CD%\aitm.exe" --output "%AITM_HOOK_SETTINGS%"
```

In the same Command Prompt, change to your project and start Claude Code with the absolute settings path.

```bat
claude --settings "%AITM_HOOK_SETTINGS%"
```

The Windows helper generates a command with Windows command-line quoting. If Claude Code's hook shell cannot parse it, its exec form accepts the absolute path to `aitm.exe` as `command` and `["hook"]` as `args`. [Claude Code hook command formats](https://code.claude.com/docs/en/hooks#exec-form-and-shell-form)

#### Optional hooks from a source checkout

```sh
python3 scripts/configure.py claude --binary target/debug/aitm --output aitm-hooks.json
claude --settings ./aitm-hooks.json
```

The generated settings file embeds the absolute path to the `aitm` binary. When launching Claude Code from another directory, pass the absolute path to the settings file as well. Hook events can include status, timestamps, identifiers, numeric metrics, command labels and redacted tool targets or error summaries. AITM does not store raw hook payloads in the event database.

## Development and Verification

To build macOS or Windows release bundles from source, follow the release build, helper installation, and OS-specific packaging steps in the verification workflow. [Release Build Workflow](.github/workflows/verify.yml)

Signing and notarizing macOS releases requires a Developer ID Application certificate, a `notarytool` keychain profile, and Python 3.11 or newer. On a Mac with compiled release binaries, run the following command to produce a signed and notarized ZIP. The packaging script verifies both the app signature and the notarization ticket. [Apple Notarization Documentation](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution)

```sh
python3 scripts/package_macos.py --abtop target/helper/bin/abtop \
  --sign-identity 'Developer ID Application: …' --notary-profile AITM
```

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace
python3 tests/integration.py
```

- [Architecture and Event Contract](docs/design.md) · [Event JSON Schema generated from Rust types](protocol/event-v1.schema.json) (`aitm schema`)
- [Original design mockups](docs/reference/)
- [Verification Log](docs/verification.md) · [Replayable Event Fixture](fixtures/session.jsonl)

Project source code is licensed under the MIT License. Licenses for bundled components are included in each release package. User-provided UI mockups are design reference materials.
