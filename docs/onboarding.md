# AITM Onboarding UX Design

A guided first-run experience designed so users understand AITM's observation model and local-first privacy principles within one minute, and can immediately connect their active AI tools and configure top-bar status display.

## Design Principles

1. **Show live states before abstract concepts.** Preview AITM's four priority status groups (`Needs Attention · Running · New Results · Observation Issues`) along with activity bars when Timeline mode is enabled. Communicate the core local-only, no-content-storage, zero-model-call principles right on the first screen.
2. **Diagnose the user's current machine live.** Even during onboarding, read the background collector's live snapshot directly to display collector connectivity, detected local sessions and running AI processes, and Chrome native bridge registration status immediately.
3. **Separate zero-config auto-discovery from one-time setup.** Reassure users upfront that Codex, Antigravity, Claude Code (`abtop`), OpenCode, Hermes, Cursor, Gemini CLI, Copilot CLI, and others are auto-detected without extra configuration, and present optional setup steps only for sources that require explicit linking (such as Chrome web chats, detailed Claude Code hooks, or OpenClaw).
4. **Frictionless one-time setup with immediate value.** In the Chrome connection step, provide one-click copy for `chrome://extensions`, direct opening of the `extension` folder, live extension ID validation, and Python-free one-click **Register Now** (plus a **Copy Registration Command** terminal fallback). On the final step, let macOS users turn on **Top-bar Task Status** and preview it live, and offer **View Token Usage First** so users see value from local logs even if no sessions are running right now.
5. **Skip anytime and revisit easily.** Users can jump straight into Monitor via **Later** (or **Close** when revisited) or `Esc`. Completion/skip state is persisted to `AITM_HOME/onboarding`. Onboarding can be reopened anytime from **Settings → General → Getting Started Guide** or **Reopen Getting Started Guide** on an empty Monitor screen.

## 4-Step Flow

| Step | Title | What the User Gets | Interactions |
| --- | --- | --- | --- |
| 1. Intro | AITM at a Glance | The 4 priority status groups, session list & TPS overview, and local-only privacy guarantees | Click the 4 status cards/rows in the mini-monitor to see each state's meaning and one-click action |
| 2. Environment | Detect Environment & Pick Tools | Local collector health, currently detected sessions/processes, and Chrome bridge registration status | Review auto-discovery coverage and choose optional tools to connect (`Chrome Web Chats`, `Claude Code Detailed Hooks · CLI · Bots`) |
| 3. Connect | Quick Source Setup | Step-by-step connection guide tailored to selected tools | Copy `chrome://extensions`, open the `extension` folder, enter the 32-char ID for **Register Now** or **Copy Registration Command**, and copy CLI hook/Gateway commands |
| 4. Finish | Display Mode & Launch | macOS notch/capsule/menu-bar mode selector, Reduce Motion toggle, 3 essential shortcuts, and readiness summary | Apply Top-bar Task Status immediately, then launch **Start Monitor** or **View Token Usage First** |

## Trigger Conditions & Post-Onboarding Continuity

- **Automatic launch:** First runs without an `AITM_HOME/onboarding` file open directly on `Page::Onboarding`. `AITM_ONBOARDING=1` forces onboarding; `AITM_SKIP_ONBOARDING=1` skips it. Demo runs (`scripts/start.py --demo`, `AITM Demo.command`) pre-write the onboarding marker so users go straight to the sample sessions.
- **Enhanced empty Monitor state:** Even after finishing onboarding, if zero sessions are detected, Monitor shows quick-start cards for **Local Session Auto-Discovery**, **Connect Chrome Web Chats**, and **View Token Usage** alongside a **Reopen Getting Started Guide** button instead of a bare empty notice.
- **Shared Settings implementation:** The Chrome bridge status badge, **Open Extension Folder**, and **Register Now** controls in onboarding share the exact same implementation as **Settings → Connections**.
- **Responsiveness & Accessibility:** Works cleanly from compact `820×540` windows up to `1440×900` and wider using vertical scrolling with a pinned header and footer. All step buttons, cards, and toggles provide focus rings (`VIOLET`), semantic `Role`, `aria_label`, `aria_selected`/`aria_toggled`, and full keyboard navigation.
