# AITM · AI Task Manager

AITM shows which AI agents are running, which need your input and which have finished. Follow Claude Code, Codex and web chats in one desktop window. Jump back to the right terminal or tab, or trace a spike in token usage to a single session.

**Download** [macOS (Apple silicon)](https://github.com/bengHak/ai-taskmanager/releases/latest/download/AITM-macos-arm64.zip) · [Windows (x64)](https://github.com/bengHak/ai-taskmanager/releases/latest/download/AITM-windows-x64.zip) · [Release notes and checksums](https://github.com/bengHak/ai-taskmanager/releases/latest)

[Install](#install) · [Find your first session](#first-launch) · [Connect Chrome](#chrome) · [Watch the 40-second demo (1080p MP4)](https://cdn.jsdelivr.net/gh/bengHak/ai-taskmanager@33c1c9649ab4da5669d6a291ad59165299a0b5c4/docs/media/aitm-intro.mp4)

[![Open a local conversation, drag to rotate the 3D Usage Skyline and check a subscription reset. Silent demo with sample data.](https://raw.githubusercontent.com/bengHak/ai-taskmanager/33c1c9649ab4da5669d6a291ad59165299a0b5c4/docs/media/aitm-intro.gif)](https://cdn.jsdelivr.net/gh/bengHak/ai-taskmanager@33c1c9649ab4da5669d6a291ad59165299a0b5c4/docs/media/aitm-intro.mp4)

<a name="running"></a>

## Install

[Check the ZIP’s SHA-256](docs/setup-and-cli.md#verify-your-download) against the matching release before extracting it. Stop if it differs.

<a name="macos-release"></a>

- **macOS** — Move `AITM.app` to **Applications** and open it there. The app is ad hoc signed and hasn’t been notarized. If macOS can’t verify the developer, see [Apple’s guidance](https://support.apple.com/en-us/102445). Stop if macOS reports damage or malware.
- <a name="windows-release"></a>**Windows** — Extract the entire ZIP and run `Start AITM.cmd` from that folder. The executables are unsigned.

Want to try sample sessions first? Open `AITM Demo.command` on macOS or `Preview AITM Monitor.cmd` on Windows.

<a name="viewing-already-running-sessions"></a>
<a name="connecting-live-sources"></a>
<a name="claude-code"></a>
<a name="find-your-first-session-from-a-release-zip"></a>

## First launch

1. Finish **Getting Started** and choose **Open Session Explorer**.
2. Send a message in Claude Code on this computer and leave the terminal open for about eight seconds. For web chats, [connect Chrome](#chrome) first.
3. Select the session to see its model and recent activity. Clear the **Running** filter if the reply has already arrived.

<a name="connection-doctor"></a>

Missing a session? Open **Doctor** for a read-only check. See [session states](docs/session-status.md) and [repair options](docs/setup-and-cli.md#connection-doctor).

![Session Explorer showing ten running sessions and two waiting for a response, grouped by project](https://raw.githubusercontent.com/bengHak/ai-taskmanager/102ec540f809419890727cdc36688e94c9ebf0f6/docs/screens/gpui/monitor.png)

<details>
<summary>More screenshots · conversation, performance, usage and subscriptions</summary>

[Local conversation](docs/screens/gpui/inspector.png) · [Performance](docs/screens/gpui/performance.png) · [Daily usage](docs/screens/usage/overview.png) · [Subscriptions](docs/screens/usage/subscriptions.png)

[![3D Skyline showing token usage by date and hour. Open the full Usage window.](https://raw.githubusercontent.com/bengHak/ai-taskmanager/102ec540f809419890727cdc36688e94c9ebf0f6/docs/screens/usage/skyline-detail.png)](docs/screens/usage/skyline.png)

</details>

<a name="from-a-release-zip"></a>

## Chrome

For ChatGPT, Gemini, Grok or Claude (experimental), keep the matching ZIP’s `extension/` folder.

1. Open `chrome://extensions`, enable **Developer mode** and choose **Load unpacked**. Select that folder and copy the extension ID.
2. In AITM, go to **Settings → Connections → How to Connect Chrome**. Paste the ID and choose **Register now**.
3. Allow site access for the chats you use, then reload a conversation.

<a name="token-usage"></a>

## What to check

- **Needs Response** shows where you need to answer or approve a request. **Unread Results** lists replies you haven’t reviewed.
- <a name="macos-top-bar-and-needs-attention"></a>On macOS, [Top Bar](docs/macos-top-bar.md) shows the running count. Jumping to Terminal may require Automation permission.
- <a name="explore-the-report"></a>In **Usage → Overview**, select a day to explore hourly activity. Switch to **3D** and drag to rotate the chart.
- If fresh input grows while total input stays flat, compare Codex cache read shares [by model](docs/setup-and-cli.md#find-a-drop-in-cache-reads-by-model) and then [by session](docs/setup-and-cli.md#find-a-drop-in-cache-reads-by-session).
- <a name="subscription-limits"></a>In **Usage → Subscriptions**, [check limits and reset times](docs/live-permissions-and-limits.md#find-a-limit-and-inspect-local-activity) with your provider. Local token counts alone can’t tell you how much quota remains.

<a name="local-usage-history"></a>

## Privacy and history

The collector keeps running when you close the window. Usage shows saved totals while it checks for changes. Collected counts survive restarts, log replacement and worktree deletion. Usage history excludes prompts, replies and credentials. [Manage or clear saved usage](docs/setup-and-cli.md#local-usage-history).

<a name="local-conversations-and-ai-work-summaries"></a>

**Session Detail → Conversation** can show local Codex and Claude Code messages in memory. This is off by default and requires **Show Last Prompt**. Separately, optional [AI work summaries](docs/work-summaries.md) send excerpts to the session’s model and may cost extra.

<a name="development-and-verification"></a>
<a name="build-from-source"></a>
<a name="update-aitm"></a>
<a name="command-usage"></a>
<a name="command-statistics-from-the-cli"></a>
<a name="connecting-external-client-session-state"></a>
<a name="remove-chrome-native-host-registration"></a>
<a name="optional-hooks-from-a-release-zip"></a>

## More help

[Updates and connections](docs/setup-and-cli.md#updates-and-connections) · [CLI](docs/setup-and-cli.md#use-the-bundled-cli) · [Command statistics](docs/setup-and-cli.md#command-statistics-from-the-cli) · [Build from source](docs/setup-and-cli.md#build-from-source) · [Verification](.github/workflows/verify.yml) · [MIT license](LICENSE)
