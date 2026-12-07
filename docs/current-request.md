# Current Request Preview

Lets users scan the AITM Monitor at a glance to answer "What was the last request each agent received?" The latest user prompt is shown as a subtle single line directly beneath each session title in the left session column, and selecting the session displays a multi-line preview inside Session Detail. The session name identifies the project or long-running task, while the request preview updates with each turn.

## UI & Interaction

```text
Monitor · Running

byunghak · 0cb1b0d3                           Running     [──── Running ────]
Show the last prompt beneath each title…      —
Antigravity

pencilstudio-app-redesign / Test hardening    Running     [──── Tool running ────]
Find why the payment test is failing…         21%
Codex / bengHak/pencilstudio-app-redesign
```

- In both the Monitor timeline and Session Explorer tree, the latest user prompt appears directly below each session title in subtle secondary text (`11px`, single-line ellipsis). Existing source and branch metadata stay underneath, and in Timeline view the left-column row height and right-hand timeline bar alignment stay synchronized (`52px` / `66px` / `80px`) based on whether a prompt or parent session is present. If no prompt was observed, the prompt line is omitted. Even at `820px` width, text truncates cleanly without wrapping or overlapping status, metric columns, or timeline bars.
- Prompt previews are enabled by default and can be turned off at any time under **Display Settings → Show Prompt** in Monitor or **Settings → General → Show Last Prompt**. Disabling immediately hides prompt text in both Monitor and Session Detail.
- Session Detail displays the prompt body as multi-line plain text under **Current Prompt** (while in progress) or **Recent Prompt** (when completed or idle). If the capture limit was reached, it displays a `Partial prompt shown` notice.
- Prompt text is never placed in hover tooltips; users access Session Detail via row click or `Enter`. Accessibility row button labels remain focused on session name, source, status, and metrics.

| State | Monitor | Detail |
| --- | --- | --- |
| Submitted, processing, tool running, or awaiting approval | First line of input + live status | **Current Request** with preview (or `Request submitted` if only submission was observed) |
| Completed, failed, aborted, or idle | Last task status + existing metadata | Collapses the current-request section and displays the corresponding result or history |
| Active request detected, but input cannot be linked | Existing metadata | `Unable to inspect input for the current request` |
| Collection disabled for a supported source | Existing metadata | Shown only while active: `Prompt preview is off` with link to Settings |
| Source or version does not provide input | Existing metadata | Shown only while active: `This source does not provide request previews` |
| Observation lost or paused | Corresponding observation status | Connection guidance; clears previously displayed request input from screen |

When opening a run from a historical timeline bar or from History, Detail displays that run's evidence and metrics. Attachment-only inputs display `Attachment-only request` only when explicitly confirmed by the provider.

## Scope & Retention

- Last prompt preview is enabled by default and can be toggled immediately from **Display Settings → Show Prompt** in Monitor or **Settings → General → Show Last Prompt**.
- Only the user's text fragment is read. Before display, AITM strips leading/trailing whitespace, control characters, bidirectional formatting characters that could distort rendering, and injected system context such as `<environment_context>`, `# AGENTS.md`, `<orca_context>`, `<image>`, and Orca worker preambles. Truncation preserves Korean and emoji grapheme-cluster boundaries up to a maximum of 512 grapheme clusters and 2 KiB of UTF-8. Images, attachments, system instructions, response bodies, and tool arguments are out of scope.
- Preview text lives strictly in a bounded in-memory cache (up to 1024 sessions) shared by the daemon and GPUI. Prompt bodies are never written to SQLite events, sessions, or WAL files, CLI snapshots (`aitm snapshot`), exports, diagnostic logs, or browser extension retry queues.
- Each session's last prompt remains in memory even in completed or idle states. Pausing observation for a source immediately purges that source's cached prompts, and restarting the daemon clears the in-memory cache (sources backed by local session files restore previews when auto-discovery re-reads them).

## Per-Source Input Extraction

| Source | Implemented Extraction & Correlation Rules |
| --- | --- |
| Antigravity CLI / IDE Extension | Reads only the user text field (`field 19 → 2`, fallback `3.1`) from the latest `USER_INPUT` (`step_type = 14`, `step_format = 0`) row in the `steps` table of the local conversation DB (`conversations/<id>.db`). Skips media attachments and workspace context fields. |
| Codex | Extracts the latest user text from `event_msg/user_message` and `response_item/message[role=user]` (`input_text`) in the auto-discovery-verified rollout JSONL, stripping injected system context and image tags. For long turns exceeding the 2 MiB tail, uses a bounded reverse scan (up to 16 MiB) and falls back to `threads.preview` / `first_user_message` in `state_5.sqlite`. |
| Claude Code | Stores the `prompt` from the `UserPromptSubmit` hook in the memory-only cache without writing it to SQLite events. Under auto-discovery, also reads the latest non-meta user message from local session JSONL files (`projects/*/<id>.jsonl`). |
| Hermes | Reads the latest `role = 'user'` message from the `messages` table in local `state.db`, excluding internal notifications. |
| OpenCode | Reads the latest non-synthetic text part for `role = 'user'` from the `message` and `part` tables in local `opencode.db`. |
| ChatGPT Web | Connects the Chrome extension's `chatPrompt` DOM reader to the daemon's in-memory cache. When a turn changes, the previous turn's cached entry is evicted immediately and the new request's prompt refreshes asynchronously. [Current DOM Detection Logic](../extension/src/detect.ts) |

## Rust & GPUI Integration

1. Local auto-discovery attaches prompts solely through `LocalDetails`'s `#[serde(skip)]` field (`last_prompt`), structurally excluding prompt text from both the SQLite `sessions` table and `Request::Snapshot` serialization.
2. The daemon maintains a separate memory-only `PromptStore` exposed over authenticated local IPC (`Request::Prompts`, `Request::UpdatePrompt`). Both reads and writes are blocked for paused sources.
3. GPUI (`collector.rs`) queries `Request::Prompts` alongside the existing 1-second snapshot delta cycle to update `Feed.prompts`; if connected to an older collector that does not recognize this request, snapshot streaming continues uninterrupted.

## Implementation Verification

- Reproduce two consecutive requests in the same project and two distinct sessions sharing the same project name across Codex, Antigravity, and Hermes. Each row and Detail pane must show only its own session's current input, and delayed prior inputs must never overwrite the current input during retries or parallel runs.
- Keep the preview intact while a single request transitions between tool execution and approval wait. Independently test completion, abort, idle, disconnection, pause, toggling the setting off, and restarting the daemon to confirm displayed inputs clear as specified, and confirm re-enabling the setting never surfaces stale responses or past turns.
- Send unique anonymized sentinel strings through every source and assert those strings never appear in SQLite/WAL, standard IPC snapshots, logs, or browser retry queues, and never enter the preview path prior to opt-in.
- Verify long Korean text, emoji, multi-line code, attachment-only requests, and empty-body requests at both `1440px` and `820px`. Row, metric, and timeline alignments must hold, and keyboard navigation must reach Detail, expand toggles, and return-to-origin actions cleanly.
