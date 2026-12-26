# macOS Dynamic Island & Notch Panel

The notch, floating capsule, menu bar and expanded panel show the current **Running** count. Open Explorer for input requests and results. Open **Doctor** in the main toolbar for connection details.

## Display Modes

| Mode | Placement & Behavior |
| --- | --- |
| **Auto** | Shows the running status and count on either side of the built-in camera housing. Click either side to expand. The menu icon stays available when there are no running sessions or the notch geometry is unavailable. |
| **Floating Capsule** | Opens at your chosen position on the display containing most of the active window. If no window can be identified, it uses the pointer’s display or the primary display. The capsule stays on that display until hidden or disconnected and chooses again when shown. |
| **Menu Bar** | Shows the running count beside the AITM icon. Click to expand the panel. |
| **Off** | Default. Hides the Top Bar UI. |

## Settings → Top Bar

All Top Bar controls live in a dedicated **Settings → Top Bar** tab (macOS only), keeping **Settings → General** uncluttered. Clicking the gear icon in the expanded Top Bar panel or choosing **Top Bar Settings** from the menu bar right-click menu navigates straight to this page.

- **Top Bar Preview** shows the selected mode, current running count and expanded panel.
- **Display Mode**: `Auto`, `Floating Capsule`, `Menu bar`, or `Off`.
- **Capsule position** appears when **Floating Capsule** is selected. Pick one of nine positions in the grid. The check mark and text show the current choice, which takes effect immediately on the same display and survives restarts. The default is **Top center**, 8 points below the menu bar or camera safe area. The capsule and expanded panel stay inside the usable area, clear of the Dock.
- **Maximum running sessions** (`3 / 4 / 6 / 8`, default **4**): Caps how many running session rows appear in the expanded panel before showing an overflow link to Explorer.
- **Show live TPS & context** (default **On**): Toggles the right-side live metric (`tok/s`, context `%`, or recent activity age) on each running session row.
- **Expand notch on hover** (default **On**): Expands the panel after hovering beside the notch or over the floating capsule for `240ms`.

Preferences are persisted in `top-bar-prefs.json` inside `AITM_HOME` while remaining backward-compatible with legacy `top-bar` and `top-bar-hover` preference files. Click to expand, and click outside or press `Esc` to dismiss. Enabling Reduce Motion in macOS or AITM switches panel dimensions instantaneously. The panel keeps updating even after the main window is closed. Right-clicking the menu bar icon offers **Open Explorer**, **Top Bar Settings**, and **Quit AITM**.

## Visuals & Interaction

The left wing shows the running or connection state. The right wing shows the running count and expand chevron. Paused sources and sessions whose current state is unavailable contribute no running rows.

The expanded panel places the AITM label and count to the left of the camera housing and **Explorer**, **Top Bar Settings** and **Collapse** to the right. Running sessions appear in activity order with project, source, branch, model and optional metrics. The footer links to Explorer when the count exceeds the row limit. Only the session list scrolls when the panel reaches the available screen height.

## Data Flow & Display Geometry

```text
aitm-daemon → collector::subscribe → App-level Feed
                                        ├─ GPUI Board
                                        └─ Running-only Summary → AppKit NSPanel / NSStatusItem
Top-bar session click     → Verified (source, session) → GPUI Session Detail
Top-bar settings action   → Route::TopBarSettings      → GPUI Settings → Top Bar
```

The [shared feed](../apps/desktop/src/feed.rs) and [Top Bar](../apps/desktop/src/top_bar.rs) use Explorer’s live classification, independent of search and timeline position. A collector outage hides the running count and shows **Status unavailable**. Explorer keeps the last snapshot for reference. Old indicator preferences are ignored. A legacy action opens Doctor without changing Explorer filters.

AppKit panel positioning is calculated in global point coordinates. The collapsed panel spans the inner edges of `auxiliaryTopLeftArea` and `auxiliaryTopRightArea` and matches the camera housing height. The expanded panel also anchors to the very top of the screen while keeping top-row content outside the camera's flanking safe-area margins. In macOS 27 `Auto` mode, AITM checks both the official hardware model identifier and the built-in display's live safe area insets. Geometry recalculates whenever display topology or Spaces change, or after waking from sleep. [AppKit Safe Area Insets](https://developer.apple.com/documentation/appkit/nsscreen/safeareainsets) · [Apple Model Identifiers](https://support.apple.com/en-us/108052) · [AppKit Panel Implementation](../apps/desktop/src/macos/top_bar.m)

## System Dynamic Island

Apple places Live Activities in the system Dynamic Island on PROLED XDR MacBook Pro models, while the concurrently announced 14-inch M6 MacBook Pro retains a physical notch. Native Mac apps creating their own Live Activities via ActivityKit require macOS 27.3 or newer. The current app's `Floating Capsule` is an AppKit window positioned below the system safe area. [PROLED XDR Announcement](https://www.apple.com/newsroom/2026/10/apple-unveils-groundbreaking-macbook-pro-with-proled-xdr-display/) · [M6 Environmental Report](https://images.apple.com/mideast/environment/pdf/products/notebooks/MacBook_Pro_14-inch_M6_PER_Oct2026.pdf) · [WidgetKit Platform Support](https://developer.apple.com/documentation/widgetkit/developing-a-widgetkit-strategy)

For system integration, AITM will pass only the running count from the live summary into ActivityKit, letting a WidgetKit extension render minimal, compact, and expanded presentations. The app will maintain a single Activity instance and wire **Open Explorer** into the existing window route. Feature availability, user opt-in, system dismissal, background cold start, and extension signing will be validated against the macOS 27.3 SDK on PROLED XDR hardware. [ActivityKit Lifecycle & Display](https://developer.apple.com/documentation/activitykit/displaying-live-data-with-live-activities)
