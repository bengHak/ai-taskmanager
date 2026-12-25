# Implementation Verification Log

Verified by running the Rust native desktop app and Chrome extension on macOS `arm64`. UI screenshots and live service integration checks used separate temporary data directories.

| Area | Verified Behavior | Verification Scope |
| --- | --- | --- |
| Desktop | Searchable session rows, shared timeline, group collapse/expand, historical panning, zoom in/out, return to "Now", graph navigation, branch highlighting on the existing test-lookup node, result acknowledge/undo, and Performance view | Operated the native macOS window directly and captured screenshots. |
| macOS Release Bundle | Opened `AITM.app` extracted from the ZIP via LaunchServices and confirmed the native window and automatic collector startup. After quitting the app, the collector still ingested 9 sessions. Also verified the separate demo's 9 sessions and automatic cleanup on exit. | Apple Silicon, local ad-hoc signing, and bundle integrity verification. |
| Needs Attention on macOS | `python3 tests/attention_macos.py` verifies closing, reopening, clearing, fresh results, and retention of approval requests using Accessibility actions. | Temporary collector and non-activating windows. Set `AITM_PASSIVE_CHROME_QA=1` when running the Chrome test on macOS to open the actual Gemini and Grok rows in this panel and return to their fixture tabs. Both tests sample foreground and keyboard focus during desktop interaction. |
| Chrome chat transitions | `node extension/test/native.cjs` exercises Gemini and Grok composers, ID assignment, conversation changes, historical results, exact tab return and visits after completion on ChatGPT, Gemini and Grok. | Isolated Chrome for Testing with intercepted HTML, real extension, native messaging and collector. The unfocused-window case overrides Chrome’s focus flag. The automated test uses no signed-in sessions. It covers Gemini’s delayed action toolbar and provisional question replacement, Grok’s sibling toolbar and final response ID, and stale window focus replies. |
| Live ChatGPT Page | Identified request and response IDs from a completed turn in a user-specified conversation and forwarded completion state to the collector | Read-only observation of the user conversation; prompts and response bodies were excluded from collected event data. |
| Chrome End-to-End Pipeline | Generation and completion across all four sites, historical results on initial attach, original tab activation, recovering missed completions after resuming observation, reattaching existing tabs after extension reload, replaying queued results after daemon downtime, and independent closure of two tabs | Locally served DOM fixtures in Chrome for Testing, repeatable independently from live-page DOM checks. |
| Claude Code | Received live start and stop hooks from an initialization-only run of Claude Code CLI `2.1.332` | Executed under an isolated config directory. Verified real ancestor Claude PID and start time, and viewed both Claude Code and the targeted ChatGPT session side by side in the native UI. Approval events and tool-execution transitions were additionally verified via hook fixtures. |
| Codex & Ollama | Failed turn state, plus `42 tok/s` engine TPS and `21 tok/s` completion average for 42 output tokens over 1s generation / 2s total elapsed time | Piped anonymized JSONL directly into stdin of the real collector binary. |
| Hermes | Plugin registration and Rust bridge delivery for turn, tool, human-input, result, and session-end callbacks | Tested using anonymized hook arguments. |
| OpenClaw | Local Gateway `2026.11.11` transitioning 0 → 1 session → disconnect → reconnect, plus list restoration after collector restart | Real Gateway with isolated auth and data directories; created session without making model calls. |
| Orca | Read live local sessions for the current workspace and restored them after collector restart | Read-only CLI. Rust tests confirmed that waiting states do not spuriously emit approval requests or unread results. |
| Storage & Recovery | Duplicate event redelivery, ID collisions, stale execution epochs, rollback and retry after SQLite write failures, and preservation of acknowledgements and observation gaps across restarts | Rust regression tests and multi-process integration tests. |
| Session state and recovery | Check all three filters, read and undo, verified runs, unavailable state with and without a timestamp, stable confirmation across restart, idle proof, pause, real failures, individual tool errors, independent source interruption, full disconnect and recovery. Verify scoped Doctor history and Fix review, cancel and apply. Preserve legacy CLI acknowledgements. | Rust unit and lifecycle tests, `tests/integration.py`, `tests/desktop_e2e.py` and its Doctor modes, and Chrome `extension/test/native.cjs`. |
| Auto-Update | Shared engine (`crates/aitm/src/update.rs`) SemVer & prerelease comparison, platform asset selection (`AITM-macos-arm64.zip`, `AITM-macos-x64.zip`, `AITM-windows-x64.zip`), trusted GitHub HTTPS host and redirect validation, SHA-256 integrity checks, ZIP path-traversal and symlink blocking, bundle layout checks, dev-path/quarantine/read-only guards, macOS/Windows replacement helper scripts, `aitm update [--check] [--json] [--yes]` CLI, Monitor home update banner (`1440×900` / `820×540` layout, Details navigation, per-version dismiss persistence, re-display on newer release), and startup auto-check suppression under `AITM_HOME` | Offline local HTTP mock server unit & CLI integration tests (`crates/aitm/tests/update_cli.rs`, `tests/integration.py`) and native desktop UI E2E. |
| Windows | Release cross-compilation of all three x64 PE executables and ZIP packaging with native host and extension | Physical Windows 11 testing for named pipes, HKCU registration/unregistration, initial Chrome connection, and real sleep/wake remains to be verified. |

## GPUI Migration

The current GPUI screenshots were captured against an isolated demo DB connected to the live collector. On macOS, even when the window is occluded by other windows, the real GPUI scene can be rendered offscreen to a Metal texture for inspection. Screen capture hooks are compiled only when the `visual-tests` feature is enabled.

[Monitor](screens/gpui/monitor.png) · [Detail](screens/gpui/inspector.png) · [Performance](screens/gpui/performance.png) · [History](screens/gpui/history.png) · [Connections](screens/gpui/connections.png) · [820px Monitor](screens/gpui/compact-monitor.png)

On November 28, 2026, binaries extracted from the macOS release ZIP were tested for search, keyboard navigation, renaming, result acknowledge/undo, returning from Execution Flow, and per-source pause/restart. Connecting the same build to the default DB displayed 6 Codex, 4 Antigravity, and 1 Hermes sessions in Monitor. Against a fresh temporary DB, the same three sources were discovered in `0.64s` on cold start and `0.65s` after restarting the collector.

In an `820px` window, Session Detail scrolled cleanly past charts to display events below, and the **Open original** button on an approval-waiting web session rendered cleanly on a single line in the compact list. [Detail Top](screens/gpui/compact-inspector.png) · [Scrolled Events](screens/gpui/compact-inspector-events.png) · [Web Session Action](screens/gpui/compact-browser-action.png)

```sh
cargo build --workspace --locked
cargo build -p aitm-desktop --features visual-tests --locked
python3 tests/unified_timeline_macos.py --captures /tmp/aitm-grouping-screens
AITM_QA_CAPTURE=1 python3 tests/desktop_e2e.py --timeline-only --captures /tmp/aitm-timeline-screens
AITM_QA_CAPTURE=1 python3 tests/desktop_e2e.py --local-only --captures /tmp/aitm-local-screens
python3 tests/desktop_e2e.py
```

Native Windows release builds compile shaders via the Windows SDK's `fxc.exe`. When cross-compiling from macOS with LLVM-MinGW, Cargo was invoked with `--config 'profile.release.package.gpui-pre-windows.debug-assertions=true'` to use GPUI's Direct3D runtime shader compilation path. The x64 binaries and ZIP artifact were inspected; testing on physical Windows 11 hardware and VoiceOver remains separate.

## Auto-Discovery of Already-Running Local Sessions

With agents already running on an Apple Silicon Mac, the collector was started against an empty dedicated AITM DB using a Finder-like default `PATH`. It discovered 2 Codex, 2 Antigravity CLI, and 1 Hermes Gateway routed session in `1.42s`, and reconnected in `0.80s` after a collector restart on the same DB. Verified real input/output counts for each source, Codex context utilization and account limits, and Antigravity child processes and listening ports. Whenever an active Hermes turn could not be proven, it displayed as status unverified. Discovery alone created zero synthetic runs and zero unread results. Timings and counts reflect observations on that Mac at that time.

After installing the release bundle against the existing AITM window and default user DB, Monitor showed 6 Codex, 4 Antigravity, and 1 Hermes sessions. Opening Codex Detail verified tokens, context usage, account limits, child processes, and opening the project folder while Orca-managed sessions and Hermes Gateway were active.

In release-bundle GUI tests fed with anonymized local metadata through the real daemon, verified waiting/idle filters, per-project details, output token rate and cumulative counts, Hermes unverified status, and per-source pause from disconnect diagnostics. [Tracking Detail](screens/review/local-inspector.png) · [Paused Diagnostic](screens/review/local-paused.png) · [820px Tracking Detail](screens/review/compact-local-inspector.png) · [820px Paused Diagnostic](screens/review/compact-local-paused.png)

To reproduce in the same environment, run the commands below with agents already active. The tests create a temporary DB and stop the collector on exit. Pass only the currently running sources as arguments.

```sh
python3 tests/live_discovery.py Codex Antigravity Hermes
python3 tests/desktop_e2e.py --local-only --bin-dir target/AITM.app/Contents/MacOS
```

AITM validates PIDs and agent types from helper-collector snapshots before merging session metadata. It reads Git metadata, turns, tool names, and child ports while excluding chat content, summaries, and tool arguments from storage. Verified Antigravity local usage attribution and response-ID deduplication.

## Legacy egui Build Behavior Notes

- [Monitor](screens/monitor.jpg) · [Execution Path Highlighting](screens/flow.jpg) · [Observation Loss](screens/recovery.jpg) · [Performance](screens/performance.jpg)
- [Live Native Window Motion Capture](screens/motion.mp4): 12-second recording of demo sessions covering timeline zoom, pan, return to Now, group collapse/expand, and execution graph branch selection.

```sh
cargo test --workspace
cargo build --workspace
python3 tests/integration.py
cd extension
npm ci
npm run build
CHROME_BIN="/path/to/Chrome for Testing" node test/native.cjs
```

The Chrome check ran on macOS using a temporary profile and native host registration cleaned up on exit. A CI workflow covering builds, multi-process integration tests, Chrome transport tests, and packaging on Windows and macOS is included in this repository (originally authored before remote CI runs were attached).

## Legacy Desktop Usability E2E & Screenshots

Opened the real macOS app window against an isolated data directory, walked through the flows below at default dimensions, and additionally tested Detail, Execution Flow, and search restoration at `820px` width. Captures use sample sessions and a test extension ID.

| Step | User Action | Verified Result |
| --- | --- | --- |
| 1 | Open Connections from an empty Monitor | Displays the extension folder and registration steps. Explains why an invalid ID is rejected, and enables command copying once a valid 32-character ID is entered. [Before](screens/e2e/before-connections.png) · [After](screens/e2e/01-connect.png) |
| 2 | Open History when no records exist | Displays why History is empty along with a button to open Connections. Once sessions exist, distinguishes empty search results from empty history. [Empty History](screens/e2e/02-empty-history.png) |
| 3 | Toggle List/Timeline, pan history, zoom, and search | List view hides timeline controls. Advancing the window onto the present resumes live tracking. Zooming in one step from 15 minutes displays `7m 30s`. Pressing `⌘K` from Performance searches and jumps to Monitor. [Monitor](screens/e2e/03-monitor.png) |
| 4 | Edit session name in Detail and acknowledge/undo a result | Names saved with `Enter` immediately update search results. Result acknowledgement toggles in both directions, and search remains usable while Detail is open. [Session Detail](screens/e2e/04-result.png) |
| 5 | Select a session from Performance or History → Execution Flow → Back | Restores both the selected session and the originating screen. Verified step pinning and `Esc` dismissal. [Execution Flow](screens/e2e/05-flow.png) · [Return to Performance](screens/e2e/06-performance.png) |
| 6 | Check connection from a disconnected session → pause/resume → restart app | Isolates that source and shows immediate action feedback. Custom display names and **Reduce Motion** persist across restarts. [Connection Recovery](screens/e2e/07-recovery.png) |
| 7 | Open Detail and Graph in a compact window → search | Detail uses full window width and scrolls vertically. Wide graphs show horizontal pan guidance. Pressing `⌘K` inside Detail opens search results. [820px Window](screens/e2e/08-compact-flow.png) |

To reproduce on a macOS host where Orca Computer Use can drive local app windows:

```sh
cargo build --locked --workspace
python3 tests/desktop_e2e.py
```

Pass `--captures DIR` to save per-step screenshots. With Chrome for Testing and extension dependencies installed, running `AITM_DESKTOP_E2E=1 node extension/test/native.cjs` drives return-to-origin tab switching and result acknowledgement via the **panel buttons** over the live Chrome-to-SQLite path using local web-chat fixtures. Verified macOS accessibility-tree text input and button actions; VoiceOver spoken order and physical Windows interaction are outside this test scope.

## Compatibility Scope

The Gemini, Claude, and Grok web adapters are experimental and depend on the page layout. Separate signed-in checks on macOS used Korean Chrome and an isolated collector. They covered follow-up replies in two existing test conversations and the first reply in a new conversation on each site. For the new chats, the built extension scripts were unchanged. Only automatic injection was restricted to the two composer URLs. Gemini moved from a temporary binding to its permanent URL with the same request and observer. Grok already had a permanent URL at the first generation event. Its temporary binding is covered by the automated fixture.

Each new conversation still had one unvisited result more than 45 seconds after completion. Needs Attention showed two unvisited conversations, then one and then none as each row returned to its original focused tab. The live checks did not cover every locale or a browser restart.

On Gemini, a hidden tab can pause markdown animation before the reply toolbar appears. The observer can also recognize the end of an observed generation when the same turn has a server ID and response markup, Stop is gone and the normal composer is available. On Grok the response toolbar may be a sibling of the article. Neither adapter uses a period of inactivity as evidence of completion.

Tab `freeze`/`resume` events and 5-minute signal stalls were tested via synthetic browser event injection and virtual clocks; physical machine sleep/wake remains unverified. Resource usage without provable per-session dedicated PID attribution is shown at the source level in Performance.
