# macOS Dynamic Island & Notch Panel

AITM's Top Bar UI is dedicated to live **Running** sessions, keeping the screen edge calm and predictable while you work. Both the collapsed bar and the expanded panel always show **Running** sessions only—never filling the session list or replacing the lead status with Needs Response, Unread Results, or Observation Issue rows. Unacknowledged **Observation Issues** appear strictly as a compact red indicator, and clicking that indicator in the expanded panel jumps directly to Explorer filtered to Observation Issues.

## Display Modes

| Mode | Placement & Behavior |
| --- | --- |
| **Auto** | Aligns horizontally with the built-in display's physical notch, showing the Running status on the left and the running count, optional red observation-issue indicator, and expand chevron on the right. Clicking either side expands the running-session panel downward from the top edge. Falls back to the menu bar if notch geometry cannot be confirmed, and keeps only the menu icon when no running tasks and no visible observation-issue indicator exist. |
| **Floating Capsule** | Renders a standalone Dynamic Island-style pill beneath the primary display's safe area, showing the Running status, running count badge, and optional compact red issue indicator. Available on external monitors and models with a system Dynamic Island. |
| **Menu Bar** | Shows the running count and optional compact red observation-issue indicator (`●N`) beside the AITM menu bar icon; clicking opens the same running-only panel. |
| **Off** | Default. Hides the Top Bar UI. |

## Settings → Top Bar

All Top Bar controls live in a dedicated **Settings → Top Bar** tab (macOS only), keeping **Settings → General** uncluttered. Clicking the gear icon in the expanded Top Bar panel or choosing **Top Bar Settings** from the menu bar right-click menu navigates straight to this page.

- **Top Bar Preview**: Live miniature preview of the selected display mode, collapsed indicator, and expanded running-only panel reflecting your active settings and real-time running/issue counts.
- **Display Mode**: `Auto`, `Floating Capsule`, `Menu bar`, or `Off`.
- **Show observation issue indicator** (default **On**): Shows a compact red indicator when unacknowledged observation issues exist on unpaused sources. Turning this off hides the indicator everywhere in the Top Bar.
- **Maximum running sessions** (`3 / 4 / 6 / 8`, default **4**): Caps how many running session rows appear in the expanded panel before showing an overflow link to Explorer.
- **Show live TPS & context** (default **On**): Toggles the right-side live metric (`tok/s`, context `%`, or recent activity age) on each running session row.
- **Expand notch on hover** (default **On**): Expands the panel after hovering beside the notch or over the floating capsule for `240ms`.

Preferences are persisted in `top-bar-prefs.json` inside `AITM_HOME` while remaining backward-compatible with legacy `top-bar` and `top-bar-hover` preference files. Click to expand, and click outside or press `Esc` to dismiss. Enabling Reduce Motion in macOS or AITM switches panel dimensions instantaneously. The panel keeps updating even after the main window is closed. Right-clicking the menu bar icon offers **Open Explorer**, **Top Bar Settings**, and **Quit AITM**.

## Visuals & Interaction

When collapsed, the physical notch and flanking status readouts merge into one continuous black panel: the left wing displays the Running (or Idle / Paused / Collector offline) state, while the right wing displays the green running count, an optional compact red observation-issue indicator (`● N`), and the expand chevron. Needs Response, Unread Results, and Observation Issues never override the collapsed lead.

In the expanded panel, the top row places the AITM label and running count to the left of the camera housing and **Explorer**, **Top Bar Settings**, and **Collapse** controls to the right. Directly below sits a single running-sessions status strip with a clickable red **Observation Issues** indicator pill on the right whenever unacknowledged issues exist and the indicator toggle is enabled. Clicking the red indicator opens AITM cleared of prior filters and focused directly on Observation Issues. Below the strip sit **Running** session rows only, ordered by recency/activity, each showing the project-qualified session title, source/branch/model metadata, active phase in mint green, and (when enabled) live TPS or context percentage. When more running sessions exist than the configured row limit, the footer links directly to Explorer. Long project/session names and metadata wrap cleanly; if the panel reaches available screen height, only the session list scrolls.

## Data Flow & Display Geometry

```text
aitm-daemon → collector::subscribe → App-level Feed
                                        ├─ GPUI Board
                                        └─ Running-only Summary + Issue Count → AppKit NSPanel / NSStatusItem
Top-bar session click     → Verified (source, session) → GPUI Session Detail
Top-bar issue indicator   → Route::ObservationIssues   → GPUI Explorer (Observation Issues filter)
Top-bar settings action   → Route::TopBarSettings      → GPUI Settings → Top Bar
```

Monitor and the Top Bar share session classification (`monitor::category`), sorting, pause filtering, issue acknowledgement (`has_unacknowledged_issue`), and collector connectivity state. The Top Bar selects strictly Running sessions (`category == 1`) for its lead and rows, and counts unacknowledged Observation Issues (`category == 3`) separately for the indicator metadata without applying Monitor's search query or historical timeline offset. If connectivity to the collector is lost, cached sessions are cleared and the panel reports the collector connection state. [App Collector Subscription](../apps/desktop/src/feed.rs) · [Top-bar Summary & Routing](../apps/desktop/src/top_bar.rs)

AppKit panel positioning is calculated in global point coordinates. The collapsed panel spans the inner edges of `auxiliaryTopLeftArea` and `auxiliaryTopRightArea` and matches the camera housing height. The expanded panel also anchors to the very top of the screen while keeping top-row content outside the camera's flanking safe-area margins. In macOS 27 `Auto` mode, AITM checks both the official hardware model identifier and the built-in display's live safe area insets. Geometry recalculates whenever display topology or Spaces change, or after waking from sleep. [AppKit Safe Area Insets](https://developer.apple.com/documentation/appkit/nsscreen/safeareainsets) · [Apple Model Identifiers](https://support.apple.com/en-us/108052) · [AppKit Panel Implementation](../apps/desktop/src/macos/top_bar.m)

## System Dynamic Island

Apple places Live Activities in the system Dynamic Island on PROLED XDR MacBook Pro models, while the concurrently announced 14-inch M6 MacBook Pro retains a physical notch. Native Mac apps creating their own Live Activities via ActivityKit require macOS 27.3 or newer. The current app's `Floating Capsule` is an AppKit window positioned below the system safe area. [PROLED XDR Announcement](https://www.apple.com/newsroom/2026/10/apple-unveils-groundbreaking-macbook-pro-with-proled-xdr-display/) · [M6 Environmental Report](https://images.apple.com/mideast/environment/pdf/products/notebooks/MacBook_Pro_14-inch_M6_PER_Oct2026.pdf) · [WidgetKit Platform Support](https://developer.apple.com/documentation/widgetkit/developing-a-widgetkit-strategy)

For system integration, AITM will pass only running and issue-indicator counts from the live summary into ActivityKit, letting a WidgetKit extension render minimal, compact, and expanded presentations. The app will maintain a single Activity instance and wire **Open Explorer** into the existing window route. Feature availability, user opt-in, system dismissal, background cold start, and extension signing will be validated against the macOS 27.3 SDK on PROLED XDR hardware. [ActivityKit Lifecycle & Display](https://developer.apple.com/documentation/activitykit/displaying-live-data-with-live-activities)
