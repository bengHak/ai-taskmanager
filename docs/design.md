# AITM Architecture & Design

Just as you inspect running processes in Windows Task Manager, AITM lets you find delegated AI tasks and decide what needs your attention next. You should be able to verify independently whether a persistent bot is healthy, which sessions are running on it, and which requests are waiting for your response. Baseline observation requires no model calls.

## Desktop Workflow

| Screen | What the User Checks | Interactions & Results |
| --- | --- | --- |
| Session Explorer | Default tree shows session, tool/branch, status, and recent activity. Collapsed parent sessions show their total child count and how many child sessions need attention. | Filter at the top by Needs Response, Unread Results, Observation Issues, or Running. Open Session Detail or the original source from the footer for the selected task. In Timeline view, inspect historical ranges and click **Now** to resume live tracking. |
| Session Detail | Inspects execution attempts per request, recent events and evidence, parent-child relationships between tools and sub-calls, and first/last observation timestamps. Only steps with a parent identifier are linked by edges. | Select a row in the list to open Detail and expand requests or calls. Closing Detail restores search query, filters, time range, and list scroll position. |
| Performance | Source rows display CPU, RAM, active session count, and the highest context utilization among measurable active sessions. Expanding a row shows each session's TPS, context usage, and time-series charts. | When calls overlap, expand **2 parallel calls** to inspect each call's measurement method and window. Shared processes are aggregated once in a separate row. |
| Attention & Recovery | Approval waits surface **Open original**; new results surface **Open result** and **Acknowledge**; observation issues (lost observation or failures) show the last task state, observation time, and connection reason. | Both result acknowledgements and observation-issue acknowledgements (individual **Acknowledge issue** and bulk **Acknowledge all**) are reversible while preserving gap and failure history. Depending on the cause, users can immediately run **Resume observation**, **Restart collector**, Chrome bridge re-registration, **Refresh snapshot**, **Reopen conversation** for verified URLs, or local **Rescan**, and inspect source diagnostics via **Check connection**. |

The top bar navigates between Session Explorer, Performance, Usage, History, and Settings. Inside Settings, choose General, Top Bar (macOS), Connections, or Observation on the left. On the right, reduce motion, configure the running-only macOS Top Bar and its observation-issue indicator, check for and install the latest GitHub release, review connection instructions, or pause observation per source. When a new release is detected, a single-line update banner appears at the top of Session Explorer/Monitor so you can update immediately, open the release page, view details (**Settings → General**), or dismiss that version; the banner reappears when a newer release is published. The desktop app and the `aitm update [--check] [--json] [--yes]` CLI share a single update engine in `crates/aitm/src/update.rs`. Update checks allow only trusted GitHub HTTPS hosts, validate SHA-256 digests, guard against ZIP path traversal, verify platform bundle structure, and replace the installation safely via a detached helper. On development builds or read-only paths, automatic replacement is skipped and the verified release page URL is presented instead. In test environments (`AITM_HOME` or `AITM_DISABLE_UPDATE_CHECK=1`), startup auto-checks are disabled unless `AITM_UPDATE_API_URL` is explicitly set. Clicking **Check connection** in Monitor opens Observation settings for that source. Services can show `Connected · 0 active tasks`. Before any source is connected, AITM shows source setup guidance; when search yields no matches, it offers a one-click filter reset. Task statuses pair text labels with icons, and numeric columns use tabular alignment.

The default row in Monitor is a session. When requests overlap within one session, the row displays the representative status and active request count and expands to let you select individual requests. Each session appears once. In Session Explorer, if a matching child session's parent is excluded by search or status filters, the parent is rendered as context and its matching children are expanded. Timeline view groups sessions by status. Runs where observation was lost before confirming completion or where execution failed are classified as Observation Issues. When a user acknowledges a current observation issue, it leaves the Observation Issues group without deleting gap/failure history or assuming completion, and resurfaces if a new observation gap or new failed run occurs. When a session confirmed as completed or idle leaves the discovery list, it retains its last task status. All other sessions take their representative group in priority order: Waiting for User Input, Unread Results, then Running. Selecting multiple status filters shows the union of the selected groups. Header counts reflect sessions in each group after applying the current search query and source filter. Timeline bar lengths are proportional to observed elapsed time, and observation gaps are drawn with hatching and their time range.

Per-session last user prompt previews (memory-only; never written to SQLite or ordinary snapshots) follow [Current Request Preview Design](current-request.md).

macOS top-bar status display and background behavior after closing the window follow [Dynamic Island and Notch Panel Design](macos-top-bar.md).

First-run guidance and initial source setup follow [Onboarding UX Design](onboarding.md).

## Runtime Architecture & Cargo Workspace

```text
Chrome content script → Extension worker → Rust native host ─┐
Claude Code hook → Rust hook receiver ───────────────────────┤
                                                             ↓
Process sampler / Bot adapters ───────────────────────→ aitm-daemon → SQLite
                                                             ↕ Local IPC
                                                        aitm-desktop
```

| Proposed Path | Responsibilities & Boundaries |
| --- | --- |
| crates/protocol | Serde event, snapshot, and command types plus versioning rules. Exports the JSON Schema for external adapters from the same types. |
| crates/state | Pure Rust state transitions taking events and prior state to produce new state. Verified with replay tests covering transitions, observation gaps, and metric calculations. |
| crates/daemon | Tokio-based ingestion, adapter connection lifecycle, command validation, queries, and subscriptions. Runs as a single per-user instance. |
| crates/store | `rusqlite`-backed SQLite writes and migrations. Persists events, projected state, and consumer offsets within a single transaction. |
| crates/process | Reports OS process samples and attribution evidence behind a `sysinfo`-based abstraction. |
| crates/bridge | Stdio host for Chrome Native Messaging and CLI hook ingestion entrypoint. Normalizes inputs and forwards them to the daemon. |
| apps/desktop | GPUI-based Rust UI. Plots observed spans on the timeline and receives computed state from the daemon. Collection continues after the window closes. |
| extension/ | Manifest V3 + TypeScript. Reads service-specific DOM signals on allowed domains and forwards them from the extension worker to the native host. |
| adapters/, fixtures/ | Per-service input mappings, supported versions, capability declarations, and anonymized DOM/event fixtures. Applies the same contract to Rust adapters and external JSON event producers. |

The desktop app renders with GPUI and receives changed sessions from the collector over local IPC. Initial bring-up verifies Korean font rendering, keyboard navigation, high-DPI tabular numeric alignment, and long timeline scrolling first. The primary target environment is Windows 11 + Chrome, scoped to a per-user named pipe for IPC; macOS and Linux ports bind the same contract over a Unix domain socket.

## Identifiers & Event Contract

A **source** is a connected instance (e.g., ChatGPT in a specific Chrome profile), a **session** is a conversation or CLI thread, a **request** is one user submission, and a **run** is one execution attempt for that request. A **call** is a model or tool invocation inside a run. Retries receive a new `run_id`, and new prompt submissions receive a new `request_id`. Tab ID represents the current location; observations from two tabs are merged only when a stable upstream conversation/request ID is confirmed, keeping ambiguous bindings separate.

Below is an example of a normalized v1 event emitted by the daemon when a hook observes an approval request (IDs and timestamp are illustrative):

```json
{
  "schema_version": 1,
  "event_id": "evt-42",
  "source_id": "claude-code-local",
  "observer_id": "hook-session-17",
  "epoch": 3,
  "seq": 42,
  "session_id": "s17",
  "request_id": "q4",
  "run_id": "r4a",
  "call_id": "tool-2",
  "observed_at": "2026-11-28T08:10:00Z",
  "evidence": "hook",
  "kind": "input.required",
  "payload": { "reason": "approval" }
}
```

Service heartbeats do not require task IDs. Request events require `session_id` and `request_id`; run events additionally require `run_id`. During adapter registration, adapters negotiate protocol version, supported modes, available metrics, evidence types, and supported return-to-origin or control capabilities. Upstream timestamps and daemon receipt timestamps are tracked separately, and durations are computed from the same observer's monotonic clock.

| Input | State Update |
| --- | --- |
| `request.submitted` / `generation.started` / `tool.started` / `input.required` | Transitions the run phase to submitted, generating, tool running, or waiting for input, while preserving per-call state. |
| `response.ready` | Creates an unread state for the result ID. In-flight child work continues to be tracked. Historical results discovered in the initial connection snapshot are excluded from notifications. |
| `run.ended` | Records the explicit success, failure, or abort reason. Late output for the same run cannot revert a terminal state. |
| `observer.heartbeat` / `observer.lost` | Updates the last observation timestamp and connection status. Last progress timestamp advances only on meaningful work events. |
| `observer.snapshot` | Reconciles the reconnected observer's live sessions and runs. Results completed during a gap are marked as "discovered on reconnect". |
| `result.acknowledged` / `result.unacknowledged` | Toggles only the panel acknowledgement state for that result. New results do not erase prior acknowledgement records. |

Runs discovered mid-flight after installation are recorded starting from first observation. Stalled output, frozen tabs, closed tabs, or process liveness alone never finalize a run outcome. When two tabs observe the same task, remaining observation evidence determines connectivity.

## Storage, Synchronization & Fault Recovery

- The daemon assigns a monotonically increasing local cursor to each event. SQLite stores `events`, `observer_offsets`, `sessions`, `requests`, `runs`, `calls`, `results`, `observation_intervals`, and `metric_samples`. Unique constraints on `event_id` and `(observer_id, epoch, seq)` ensure idempotency, and acknowledgements are sent only after commit.
- Establishing a connection issues an observation epoch. Replays within the same epoch preserve their original IDs and sequence numbers. Sequence gaps trigger a retransmission request; if unrecoverable, a gap is recorded and synchronized via snapshot. Late events from older epochs cannot overwrite the current projection.
- The UI receives its initial snapshot and cursor within a single read transaction, then subscribes to deltas past that cursor. Resubscribing replays from the last applied cursor; cursors outside the retention window are replaced with a fresh snapshot.
- SQLite uses WAL mode and a single writer queue. Under queue backpressure, resource samples for the same window are coalesced and drops are recorded. Completion, approval, and acknowledgement events are retried until committed, and storage failures are surfaced in the UI. Upstream tool hooks enforce a wait timeout and resync on the next connection if delivery fails.
- On collector restart, persisted result acknowledgements and observation-issue acknowledgements (`issue_acknowledgements`) are restored, and last observation timestamps remain visible until each connection delivers its first snapshot. Notifications are deduplicated per new result ID.

## Measurement Rules

| Metric | Calculation & Display |
| --- | --- |
| Live Receive TPS | Output token delta received within the last 5 seconds for a session divided by 5s. During the first 5 seconds, actual observed elapsed time is used as the denominator and the window is shown. Duplicate event redeliveries are excluded. Text-based estimates tokenize per-call cumulative text with a consistent tokenizer to reduce chunk-boundary drift and are prefixed with `≈`. |
| Engine TPS | Engine-generated output tokens for a call divided by engine generation seconds, shown alongside its provenance and window. |
| Completed Response Average | Output tokens of a completed call divided by confirmed elapsed response seconds. When the generation span is unknown, the metric explicitly notes that it covers request-to-completion elapsed time. |
| Parallelism, Waiting & Missing Data | A session's live receive rate may sum per-call token increases over the same window. Engine averages and last-response averages are shown per call. Source rows do not display TPS values. Tool execution and approval waits show their phase name, unmeasured metrics show `—`, and disconnected values show their last observation timestamp. |
| Context | Confirmed context tokens of the latest request divided by the model/mode limit; if the limit is unknown, only token count is shown. Cumulative session input/output tokens are maintained in separate counters. |
| CPU & RAM | Processes are identified by `(host, PID, process start time)`. CPU is delta CPU time divided by elapsed time, with 1 core = 100%; RAM is resident memory of accessible processes. Per-session attribution is allowed only for session-dedicated processes. Chrome and shared runtimes are grouped separately to prevent double-counting. |

For example, if two sessions under the same source receive 210 and 90 output tokens over the same 5-second window, their rows display `42 tok/s` and `18 tok/s`, respectively. If one session loses connectivity mid-window, live TPS across that gap is treated as unmeasured.

## Adapters & Rollout Scope

| Target | Initial Connection Method & Scope | Phase |
| --- | --- | --- |
| ChatGPT Web | Observes submission, generation, and per-response completion UI in the DOM for standard text chats. Displays "Adapter check needed" if the DOM structure changes. | First live integration |
| Claude Code | Maps request, tool, user-wait, and response-end signals from hooks in the installed version. Signal availability is validated via fixtures and live runs. | First live integration |
| Gemini Web, OpenClaw | DOM adapter for standard Gemini chats and a read-only Gateway adapter for OpenClaw. Tracks bot service liveness and session activity separately. | Public alpha expansion |
| Claude & Grok Web, Codex & Gemini CLI, Hermes | Mode-aware web observation, structured output from managed runs, or official hooks/observers. An event table per installed version is documented first. | Follow-up |
| Orca | Reads per-workspace sessions, native aliases, and completion status from the local CLI and read-only session domain store. Displays waiting and ended states exactly as reported by the source, and reconciles previously lost observations once completion is confirmed after a collector restart while preserving gap history. | Live-verified |

Permissions are restricted to per-user IPC and user-selected service domains. Default persisted fields are limited to identifiers, timestamps, states, numeric metrics, and evidence. Raw hook payloads and DOM text are stripped to required fields before storage, and diagnostic logs enforce the same boundary. OpenClaw authentication reuses the local CLI's existing configuration. Return-to-origin is restricted to verified locations on registered sources. Alpha control capabilities are limited to return-to-origin, result acknowledgement, and observation management. Future cancellation actions will be exposed only on supporting adapters and will re-verify target run, state version, and command expiry, logging cancellation requests and upstream confirmations as distinct events.

## Implementation Sequence & Acceptance Criteria

1. **Rust State Core & Replayer.** Replay anonymized JSON events covering generation → tool → approval → result → end. Submitting the same prompt twice must create two requests; sending the same completion event twice must produce one result. Verify late post-end output, post-response sub-tasks, and parallel-call TPS independently.
2. **Vertical Integration.** Connect one live ChatGPT tab and one Claude Code session to the real daemon and SQLite, viewing both simultaneously in the GPUI list. Return to origin from an approval wait, acknowledge a completed result, and restart both daemon and UI to confirm acknowledgement persistence.
3. **Monitor & Performance Views.** Display the 42 / 18 tok/s example from the same source in independent rows. Confirm shared Chrome resources are counted once and unmeasured context never displays as `0%`. Confirm opening and closing Detail from a historical timeline range preserves filters and scroll position.
4. **Recovery & Packaging.** Reproduce a 5-minute output stall, frozen tab, extension restart, machine sleep, and disk write failure. Ensure AITM reports last observation and gaps without false completions or duplicate alerts. Validate Windows native host registration/unregistration, first-run permissions, and background collection while the desktop window is closed before expanding to Gemini and OpenClaw.

Exit evidence for the first milestone consists of a screenshot showing two live sources simultaneously, anonymized fixtures reproducing the same state transitions, and identical acknowledgement state before and after restart. Per-service support claims are published strictly by verified version and mode.

## Initial Implementation Architecture

The daemon, native host, and CLI are separate binaries inside `crates/aitm`, sharing protocol types, state transitions, SQLite persistence, and IPC as modules in a single Rust library crate. The desktop app lives in `apps/desktop`, and the Chrome adapter lives in `extension`. On initial connect, the UI fetches a full snapshot and cursor, then polls changed sessions and live resource readings once per second. If the daemon instance changes, the UI fetches a fresh full snapshot. The SQLite event log and per-session projections update in a single transaction. Custom session display names edited in Session Detail are stored locally and indexed by search.

The Chrome extension reports current turn status on initial attach and every 15 seconds, distinguishing newly completed fast responses from historical responses present on initial connect. Receiving the same state again after a user acknowledges a result preserves the acknowledged status. The Orca and OpenClaw adapters operate through their local CLIs. External event producers can obtain the v1 JSON Schema via `aitm schema`.

## GPUI Board

Sessions are grouped on a dark board. The bright current-time badge and vertical hairline on the shared timeline align every visible row to the same instant. Thin lines beneath each row indicate execution, generation, and tool activity, and bars depict the exact intervals observed by AITM.

Window background uses `#10141a`, board surface uses `#141920`, and selected rows use `#1c3439`. Teal indicates selection and primary actions, violet indicates tools, green indicates running, amber indicates waiting for response, sky blue indicates results, and red indicates observation gaps and failures. Statuses are displayed with Korean or English labels alongside color. Clicking a session row or timeline span in Explorer opens the right-side Session Detail sidebar alongside the Explorer list, with inline expansion for full event history. Below `1020px` window width, Session Detail occupies the central pane. The global attention list orders groups by Needs Response, Observation Issues, and Unread Results. Rows with a resolvable origin jump straight to it on `Enter`, while rows without a known location open Session Detail. Pressing `R` acknowledges the latest result (showing the remaining result count) or acknowledges the current observation issue when focused on an issue item.
