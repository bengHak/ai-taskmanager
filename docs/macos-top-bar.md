# macOS Dynamic Island & Notch Panel

AITM's Top-bar Task Status surfaces sessions that need attention along with new results. The collapsed panel shows the highest-priority status icon and count, while the expanded panel displays counts for all four status groups and up to four sessions. Selecting a status filter narrows the list to that group, and clicking a session opens it directly in Monitor.

## Display Modes

| Mode | Placement & Behavior |
| --- | --- |
| **Auto** | Aligns horizontally with the built-in display's physical notch, showing the status on the left and the count plus expand indicator on the right. Clicking either side expands the detail panel downward from the top edge of the screen. Falls back to the menu bar if notch geometry cannot be confirmed, and keeps only the menu icon when no active tasks are observed. |
| **Floating Capsule** | Renders a standalone pill-shaped capsule beneath the primary display's safe area. Available on external monitors and models with a system Dynamic Island. |
| **Menu Bar** | Opens the same task panel when you click the AITM menu bar icon, which displays the badge count for the highest-priority status. |
| **Off** | Default. Hides Top-bar Task Status. |

Switch modes under **Settings → General → Top-bar Task Status**. Click to expand, and click outside or press `Esc` to dismiss. In `Auto` mode, you can optionally enable expanding after a `240ms` hover. Enabling Reduce Motion in macOS or AITM switches panel dimensions instantaneously. The panel keeps updating even after the main window is closed. Right-clicking the menu bar icon offers Monitor, Settings, and Quit AITM.

## Visuals & Interaction

When collapsed, the physical notch and flanking status readouts merge into one continuous black panel. If tasks needing attention or recovery coexist with running tasks, the right side also shows the running count. In the expanded panel, the top row places the session count to the left of the camera housing and Monitor, Settings, and Collapse controls to the right. Below the camera sit horizontal status filters followed by session rows. Each row shows the project-qualified session title, source, latest status, and any available context percentage, token speed, or activity time. When additional rows exist, the panel shows the remaining count and a link to Monitor. Needs Attention uses amber, Observation Issues uses pink, New Results uses sky blue, and Running uses mint. Clicking the active filter a second time returns to global priority ordering.

The collapsed width adapts to the rendered text width of the status label and count. In the expanded panel, full filter labels are always displayed, wrapping into two rows when space is tight. Long project/session names and source/branch/model metadata wrap cleanly and expand row height accordingly. If the panel reaches the available screen height, only the session list scrolls.

## Data Flow & Display Geometry

```text
aitm-daemon → collector::subscribe → App-level Feed
                                        ├─ GPUI Board
                                        └─ Summary → AppKit NSPanel / NSStatusItem
Top-bar session selection → Verified (source, session) → GPUI Detail
```

Monitor and the top-bar panel share session classification, sorting, and collector connectivity state. Panel priority order is **Needs Attention → Observation Issues → New Results → Running**. Counts are computed from live data without applying Monitor's search query or historical timeline offset. If connectivity to the collector is lost, the panel shows a connection error. Top-bar data is limited to statuses, counts, and the session titles and sources required for rendering. Opening a result routes to the existing Session Detail view, where acknowledgement is handled. [App Collector Subscription](../apps/desktop/src/feed.rs) · [Top-bar Summary & Routing](../apps/desktop/src/top_bar.rs)

AppKit panel positioning is calculated in global point coordinates. The collapsed panel spans the inner edges of `auxiliaryTopLeftArea` and `auxiliaryTopRightArea` and matches the camera housing height. The expanded panel also anchors to the very top of the screen while keeping top-row content outside the camera's flanking safe-area margins. In macOS 27 `Auto` mode, AITM checks both the official hardware model identifier and the built-in display's live safe area insets. Geometry recalculates whenever display topology or Spaces change, or after waking from sleep. [AppKit Safe Area Insets](https://developer.apple.com/documentation/appkit/nsscreen/safeareainsets) · [Apple Model Identifiers](https://support.apple.com/en-us/108052) · [AppKit Panel Implementation](../apps/desktop/src/macos/top_bar.m)

## System Dynamic Island

Apple places Live Activities in the system Dynamic Island on PROLED XDR MacBook Pro models, while the concurrently announced 14-inch M6 MacBook Pro retains a physical notch. Native Mac apps creating their own Live Activities via ActivityKit require macOS 27.3 or newer. The current app's `Floating Capsule` is an AppKit window positioned below the system safe area. [PROLED XDR Announcement](https://www.apple.com/newsroom/2026/10/apple-unveils-groundbreaking-macbook-pro-with-proled-xdr-display/) · [M6 Environmental Report](https://images.apple.com/mideast/environment/pdf/products/notebooks/MacBook_Pro_14-inch_M6_PER_Oct2026.pdf) · [WidgetKit Platform Support](https://developer.apple.com/documentation/widgetkit/developing-a-widgetkit-strategy)

For system integration, AITM will pass only per-status counts from the live summary into ActivityKit, letting a WidgetKit extension render minimal, compact, and expanded presentations. The app will maintain a single Activity instance and wire **Open Monitor** into the existing window route. Feature availability, user opt-in, system dismissal, background cold start, and extension signing will be validated against the macOS 27.3 SDK on PROLED XDR hardware. [ActivityKit Lifecycle & Display](https://developer.apple.com/documentation/activitykit/displaying-live-data-with-live-activities)
