# Design QA

## Session Explorer Redesign · 2026-12-03

The visual baseline is [selected concept #3](target/aitm-pinterest-2026-12-03/concepts/03-session-explorer.png). In the [full comparison](target/aitm-explorer-redesign/reference-comparison.png), the mockup is placed on the left and the live GPUI render on the right. In the [table comparison](target/aitm-explorer-redesign/row-comparison.png), the mockup is on top and the live GPUI render below.

The mockup measures 1487×1058px. The macOS app was captured at window sizes of 1440×900pt and 820×540pt. Retina captures are 2880×1800px and 1640×1080px, respectively, showing app content without window chrome. Both images were scaled to matching horizontal widths: 840px each in the full comparison and 990px in the table comparison. Comparisons were captured with the session tree expanded and a child session waiting for approval selected. The dataset reproducing live observation contains more standalone sessions than the mockup.

| Review Area | Findings |
| --- | --- |
| Typography & Readability | Applied the system font, emphasized session names, and monospace styling for branches. At 820pt, long parent titles remain visible alongside collapsed child task counts. |
| Layout & Spacing | Aligned the 4-column table and footer actions. Narrow windows switch between Monitor and Session Detail, while wide windows open Detail on the right. App navigation tabs and the timeline toggle remain accessible. |
| Color & Status | Applied the slate background and teal selection styling. Waiting for response, results, running, and observation issues combine color with text labels. Context-only parent rows displayed for active filters use muted status styling. |
| Assets | Used native OS window chrome and existing GPUI icons. Verified icon alignment and stroke weights in live renders. |
| Content & Behavior | Parent status is displayed separately. Branches appear only on rows where a branch was observed. Verified expand/collapse, filter context, opening Detail with `Enter` on rows without a known origin, and remaining unread counts after acknowledging a result. |

### Post-Comparison Fixes

- Initially, the collapsed parent count badge clipped titles at 820pt. Moved the count below the title. [Collapsed view](target/aitm-explorer-redesign/review-compact/16-collapsed.png)
- Parent rows that did not directly match a filter kept their active running color. Switched them to a neutral status color and explicitly labeled them as parent context with the visible child count. [Filtered view](target/aitm-explorer-redesign/review-compact/17-filtered.png)
- On the onboarding finish step, the global attention-list entry point sat below the fold and card descriptions clipped in narrow windows. Moved the entry point up, showed the shortcut alongside it, and reduced card height. [Onboarding finish](target/aitm-explorer-redesign/review-compact/04-finish.png)
- Fixed an overlap in the popup where child session reasons collided with the parent name on a single line. Added a scrollbar when observation-issue and result groups stack, and displayed the remaining count after acknowledging a result. [Attention list](target/aitm-explorer-redesign/review-compact/14-attention-panel.png)
- Pinned Chrome's return-to-origin action into the fixed header area of narrow Session Detail views. [Result detail](target/aitm-explorer-redesign/review-compact/07-result-detail.png)
- Cleaned up overlapping guidance and connection actions on the empty state before first connection. Verified that selection remains visible after acknowledging a result in the popup and that the unread badge updates from 2 to 1. [Empty explorer](target/aitm-explorer-redesign/last-check/05-monitor-empty.png), [Result acknowledgement](target/aitm-explorer-redesign/last-check/19-result-feedback.png)

### macOS Return-to-Origin & Global Shortcut

- Launched the installed Google Chrome with a separate profile. After attaching the real extension and native bridge, verified that triggering return-to-origin from both the explorer and Session Detail activated the exact observed tab ID and brought the Chrome window to focus. Also verified targeting accuracy when two tabs had the same conversation open.
- Opened a separate test window in Terminal.app alongside the origin window and verified the selected TTY before and after returning. Both the explorer action and pressing `Enter` in the attention list returned to the original TTY. Also verified returning to the original tmux pane after activating another pane on a separate tmux server attached to Terminal.app. Fixed parent-PID traversal breaking on privileged `/usr/bin/login` processes and fixed validating the wrong window after window reordering.
- Closed the main AITM window, confirmed Terminal.app was frontmost, and injected `⌃⌥⌘A` into the macOS input queue. AITM's attention list opened and gained foreground focus. Pressing `Enter` returned to the original Terminal tab and closed the attention list.

All verification ran against isolated data, and the temporary Chrome profile and Terminal test windows were cleaned up afterward. All 48 Rust tests and macOS onboarding / local session discovery E2E tests passed. Windows GUI and VoiceOver were not tested. Windows cross-compilation check stopped due to the missing resource compiler `x86_64-w64-mingw32-windres`.

final result: passed

---

Compared the [original chat mockup](docs/reference/monitor.jpg) with the [live macOS window](docs/screens/monitor.jpg) in the same monitor state. Reflected the mockup's status-grouped session list, pinned columns, right-hand timeline axis, dark background, status colors, and bottom legend. Fixed an issue where macOS's light system theme was applied on the initial render and recaptured the screenshots. OS window chrome follows platform defaults.

Reviewed the user-provided 55.808-second, 3024×1964, 60fps reference video at 2-second intervals, then re-inspected the timeline panning, group collapsing, and path-selection segments at 6–8 frames per second.

| Reference Segment | Implemented Behavior | Verification Method |
| --- | --- | --- |
| ~2.5–5s | Session name and metric columns remain pinned. Time ticks, all session bars, and the current-time indicator pan together under one shared camera coordinate. | Clicked Zoom, Previous window, and "Now". Rust tests verifying pan targets never overshoot bounds when retargeted mid-motion. |
| ~9–13s | Hovering a bar displays status, start timestamp, and observation evidence. Clicking a segment opens that session's Execution Flow. | Navigated across session rows and Session Detail; verified evidence display. |
| ~20–24s | Group content clips cleanly as it collapses and lower groups slide up to close the gap; expanding reverses the motion. | Screen recording of live window collapsing and expanding two groups in sequence. |
| ~33.5–36s | Hovering a node keeps ancestor and descendant paths bright while dimming sibling branches. Expanding timing info shifts lower nodes and curves in the same column smoothly. Click pins the selection; `Esc` clears it. | Selected the test branch inside the demo's parallel docs/test lookup fork and verified sibling path dimming. |

Configured damping time constants to 60ms for timeline panning, 140ms for graph highlighting, 160ms for node detail expansion, and 180ms for group collapse—tuned to match the responsiveness observed in the reference frames. Supports **Reduce Motion** in Settings and the `AITM_REDUCED_MOTION` environment variable at startup. Runs where the provider supplies no dependency metadata are rendered in observed order.

Verified the core transitions across all four reference screens using native demo data. [Verification Captures and Motion Video](docs/verification.md)

## Design Review Bot Fixes and Verification

Updated Monitor, Session Detail, Execution Flow, Performance, History, and Connections guidance against all 15 findings from the first review. Live app captures and verified flows matching the original mockups are listed below.

| Flow | Verified Behavior | Native Captures |
| --- | --- | --- |
| First Connection | Chrome extension ID validation, Claude Code & CLI setup instructions, and separated display settings | [Connections](docs/screens/e2e/01-connect.png) |
| Monitor | All 9 demo sessions display as 2 Needs Attention, 4 Running, 2 New Results, and 1 Observation Issue. Enabling two status filters shows their union. Timeline bars show span and duration on hover. | [Full](docs/screens/e2e/03-monitor.png) · [820px List](docs/screens/review/compact-list.png) · [Hover](docs/screens/review/timeline-hover.png) |
| Keyboard | `Tab` enters session rows, `↓` moves to the next row, and `Shift+Enter` opens Execution Flow. In wide windows, `⌘K` → `Esc` preserves Session Detail. | [Focus ring](docs/screens/review/keyboard-focus.png) |
| Execution Flow | Verified branch selection, completed-step duration, pinned detail card, `Esc` dismissal, and returning to the originating view. | [Pinned branch](docs/screens/review/wide-pinned.png) · [820px](docs/screens/e2e/08-compact-flow.png) · [Motion video](docs/screens/motion.mp4) |
| Performance | Hierarchy expansion and resource selection operate independently. In compact windows, resource detail opens and closes full-width. | [Full](docs/screens/e2e/06-performance.png) · [820px Table](docs/screens/review/compact-performance.png) · [820px Resource Chart](docs/screens/review/compact-resource.png) |
| History & Results | Selected sessions from date-grouped history and verified result acknowledgement and undo. | [History](docs/screens/e2e/09-history.png) · [No Search Results](docs/screens/e2e/10-no-results.png) |
| Disconnection & Recovery | Displays last observation time, path, and gap reason. Users can isolate a source to pause/resume observation and return to the original session. | [Detail](docs/screens/e2e/11-loss-inspector.png) · [Paused](docs/screens/e2e/12-paused.png) |

Verified default motion, the macOS accessibility tree, and keyboard navigation. Testing on physical Windows 11 hardware and live VoiceOver speech output remains unverified.

After a second audit, Design Review Bot re-verified live hover and keyboard evidence along with 4 follow-up fixes. Final verdict: **all 15 items passed; approved for macOS internal/alpha distribution**. [Timeline Hover](docs/screens/review/timeline-hover.png) · [Keyboard Focus](docs/screens/e2e/13-keyboard.png) · [Reduced Motion Recording](docs/screens/review/reduced-motion.mp4)
