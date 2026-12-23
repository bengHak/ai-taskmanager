# Session status and connections

## Find work

Choose **Needs Response**, **Unread Results** or **Running** in Session Explorer. Select multiple filters to show their union. A session contributes to one group, in that priority order. Clear the filters to review all sessions. Timeline and Performance open on Running. The macOS Top Bar follows the current Running group independently of the Explorer search.

| What you see | What to do |
| --- | --- |
| Needs Response | Open the original session to approve or supply input. |
| Unread Results | Open the result or mark matching results read. Undo restores that batch without changing later results. |
| Running | The source still confirms ongoing work. A quiet hook or stream can remain valid. |
| Idle | The source confirmed inactivity. No action is required. |
| Completed or Failed | Open Session Detail for the outcome and any reported reason. An individual tool error can be followed by a successful turn. |
| Status unavailable | Look for the last confirmed state and time. When an individual connection is interrupted, **Diagnose** opens that session’s read-only Doctor. Return to Explorer to continue from the list. |
| Tracking paused | AITM has stopped collecting from this source. The original task may still be running. Choose **Resume tracking** to collect again. |

## What a disconnect changes

An interrupted stream, a missing task state or an expired source lease removes ongoing work from the live count. Time alone never establishes idle, completion or failure. Last confirmation comes from positive source evidence. A loss event, a cached poll and a restart do not supply a new timestamp. If the prior state or time is missing, the desktop omits that line. Old records remain readable and may lack this information.

The desktop keeps confirmed outcomes and unread results. During a collector outage, **Running** and **Needs Response** show a dash because the live counts are unknown. **Unread Results** keeps the saved count. The banner says **Reconnecting** while background retries are active. A stopped connection shows the outage without promising a retry. The desktop keeps its snapshot, stops presenting cached work as live and requests a full refresh after recovery. Background checks respect source pauses. Reconnection does not open the source application or request an AI summary. See [AI work summaries](work-summaries.md) for the separate opt-in refresh policy.

## Investigate a connection

Open **Doctor** in the toolbar for all sources, next to a source for that source, or in Session Detail for one session. Read the scope, cause and suggested next step. The session check uses the same signal and expiry rules as Explorer. It distinguishes quiet event streams from expired inventory data and ignores signals from other sessions. Review connection history to see when evidence stopped and what this session confirmed next. A later confirmation cannot tell you what happened during the missing interval. Earlier records remain visible even if a previous version marked them reviewed.

The initial check is read-only. If a repair is offered, review the scope and proposed changes in **Doctor Fix** and apply or cancel. Optional integrations require setup only if you use them. The [CLI and repair options](../README.md#connection-doctor) remain available for existing workflows.
