# Operations redesign

September 8, 2026 (design). Order 5 is **implemented, finishing docs/evidence** —
not archived. The desktop band, Active/History drawer and transfer-details
dialog are in the product. Archive (task 7.3) remains open.

Live captures, geometry/contrast notes and environment records are under
evidence/workspace-operations-redesign.
`comparison.md` in that directory was rewritten from the 10.1 recapture;
remaining mockup differences are accepted written-spec corrections, not pixel
goldens. The four mockups remain proposal-level visual targets. Original
approved shell/settings/pane images are unchanged.

Implementation is tracked by
[workspace-operations-redesign](../../openspec/changes/archive/2026-09-09-workspace-operations-redesign/proposal.md):
[technical design](../../openspec/changes/archive/2026-09-09-workspace-operations-redesign/design.md),
[capability deltas](../../openspec/changes/archive/2026-09-09-workspace-operations-redesign/specs/queue-ui/spec.md)
and [tasks](../../openspec/changes/archive/2026-09-09-workspace-operations-redesign/tasks.md).
It follows archived
[workspace-shell-redesign](../../openspec/changes/archive/2026-09-08-workspace-shell-redesign/proposal.md)
as order 5 in [PLAN.md](PLAN.md). The checklist below remains the design
acceptance map; the OpenSpec task list is the implementation tracker.

Downstream [workspace-network-recovery](../../openspec/changes/archive/2026-09-19-workspace-network-recovery/proposal.md)
will add provider-owned retry observation and location links to these same
bands/queue/details after the browser and connections changes. This keeps one
operation queue and truthful job outcomes; it adds no tasks to this change.

## Direction

Keep current work visible, make every control belong to one operation, and let
users inspect a long transfer without losing their place in the workspace.
Use the existing Daylight/Night palette, system type, Phosphor controls, compact
dividers and brass keyboard focus. This is an operating surface: progress and
the next useful action take priority over decoration.

The supplied screenshots show history before active work, controls dropping
below sparse labels, missing per-operation tracks, and a multiple-operation bar
that removes useful information. Replace that structure with a compact activity
band, an active-first drawer, and a dedicated details dialog.

## Mockups

| View | Image | What it demonstrates |
| --- | --- | --- |
| One operation | Single transfer | Overall progress, current filename, useful transfer metrics and direct controls |
| Two operations | Two transfers | Two separately labelled rows with individual progress and actions |
| Several operations, expanded | Active queue | Attention, running, paused and waiting work; history in its own tab |
| Long operation details | Transfer details | Overall and current-file progress, paths, speed, time and file outcomes |

These are generated concepts with illustrative data, not runtime evidence.
Written state rules and truthful data take precedence over accidental image
labels, arithmetic or omitted controls. Retain the approved shell outside the
operation surfaces. Night, neutral Dark and System inherit this composition
through existing semantic colors; capture each during implementation.

## Closed activity band

Place it between the pane footers and shortcut bar. Keep a labelled Queue
disclosure and global Undo at the right edge. Queue opens the drawer; the
operation title and Details open that operation's dialog. These are separate
buttons, with no nested clickable controls or ambiguous whole-row action.

| Unfinished operations | Presentation |
| --- | --- |
| None | One quiet line: “No active operations”, History access, and global Undo. Retain a visible issue summary when failures remain unreviewed. |
| One | Two-line band: operation and destination, state and aligned Details/Pause/Cancel; below, current filename, overall track, transferred bytes, speed and estimated time. |
| Two | Two compact stacked rows, each with its own label, state, track and addressed controls. Shared header says “1 running · 1 queued”, for example. |
| Three or more | One featured operation row plus state counts and “Queue N”. Choose attention first, then running, paused/recovered, then the next queued job. No rotating carousel. |

For three or more, the featured row's percentage belongs only to its named
operation. Do not show one blended “Queue 21%”: mixing waiting transfers,
different sizes and item-based work hides what is happening. “Active” means
unfinished, including paused, recovered and waiting for a decision; display
Running and Queued distinctly. Counts never silently include old successes.

Label the compact band's track “Overall”, especially when the current filename
sits beside it. File-specific progress belongs to the separately labelled
Current file track in Details.

Current idle geometry (September 13 refinement): 39px with 30px controls and
4px vertical padding. Suggested working geometry at 1280×800: 76–88px single band, and
120–136px for two rows including the shared header. Labels are 13–14px, metadata
12–13px and tracks 5–6px high with percentages outside. Use 28–32px-high controls
on consistent baselines; keep Cancel separated from Pause and Details. These are
design targets to verify, not a change to listing density.

## Expanded queue

Open at the top of **Active** while work remains; the idle History button opens
**History** directly. Choose the tab only when opening, preserving the user’s
selection during updates. Use a
sticky header with `Active N`, `History N`, an attention count, and Collapse.
Opening from an attention summary reveals the first relevant job. Show useful
file panes above a resizable drawer; default to roughly 40% of the client height
and cap it to preserve navigation and several listing rows.

Active ordering is: needs decision, recovered awaiting resume, running, paused,
then queued in execution order. Break ties by stable submission sequence, never
by changing percentages. Pin the header and keep ordinary progress updates from
moving rows. When a state change requires regrouping, retain focus by job ID and
preserve the user's scroll anchor; a completion must not move another job's
Cancel button underneath an in-progress pointer gesture.

Each row has three aligned regions: operation/state/path on the left, a flexible
progress region in the middle, and an action column on the right. Give every
unfinished operation a track: known progress fills it; fresh queued work has an
empty track labelled “Not started”; unknown totals have a clearly labelled
indeterminate track. Never imply a recovered queued job has lost its progress.

Keep action slots fixed: Details, then Pause/Resume/Review when available, then
Cancel. Leave an unused middle slot empty for queued work; do not shift Cancel
left. The generated references approximate these slots, but the implementation
must enforce the same columns across all rows.

History is a separate, newest-finished-first list of completed, cancelled and
failed work. Show outcome, destination when known, finish time and Details;
history rows need no full progress controls. Failed and completed-with-errors
outcomes also produce an attention link in Active until reviewed, so a failure
cannot disappear into History. Empty Active says “No active operations” and
links to History; do not automatically switch tabs on the last completion.

Use bounded history pages with a visible loaded/total count, not the latest N
jobs treated as the whole queue. Fetch unfinished jobs independently of history
so an old running job cannot fall outside a recent-history limit. Keep a
visible “N active” header while scrolling; support a direct return to the top.
~~No automatic history deletion or new retention setting is part of this design.~~
(Superseded December 6 by `history-tab-improvements`: History now removes old
finished jobs according to two user settings, `history.keep_days` and
`history.keep_jobs`.)

## Controls and states

| State | Progress and text | Actions besides Details |
| --- | --- | --- |
| Preparing / unknown total | “Preparing files…” or “Size unknown”; indeterminate, no invented percentage | Only controls actually supported by this phase |
| Running | Bytes if known, otherwise explicitly labelled items; current filename and measured rate when available | Pause, Cancel |
| Queued | “Queued · Up next” only when execution order is known; otherwise “Queued” | Cancel |
| Paused | Freeze track; “Paused”; suppress live speed and ETA | Resume, Cancel |
| Awaiting decision | Retain track; amber icon and readable reason, e.g. “notes.txt already exists” | Review, Cancel |
| Recovered | “Interrupted · Resume required”; preserve known progress | Resume through the recovery command, Cancel |
| Completed | “Completed”; final outcome counts | Existing supported follow-up actions only |
| Completed with errors | “Finished with 2 errors”; separate copied/skipped/failed counts | View issues |
| Failed | “Failed” and actionable reason; never a success checkmark | View issues |
| Cancelled | “Cancelled”; retain actual outcome counts | No Pause or Resume |

Keep existing conflict resolution and recovery flows. Review opens the existing
conflict dialog for the addressed job. Do not add unsupported Retry, Run now,
queue reordering, Pause all or Cancel all as attractive but nonfunctional
buttons. After sending a command, show pending state until acknowledged and
display any error next to that operation; never optimistically claim it paused.

## Transfer details dialog

Details is available immediately, not hidden behind a duration threshold.
Clicking the title/current-file summary or Details opens a centred dialog for
the stable job ID. Closing it or pressing Escape leaves the operation running
and restores focus to its invoking control (or Queue if that control vanished).
Keep the dialog open when the operation completes, with its final outcome.

Use a roughly 920–980px-wide dialog with five clearly separated regions:

1. Header: operation, destination nickname, state and close button.
2. Route: labelled From and To paths, provider/location identity and accessible
   Copy path controls. Wrap or middle-truncate long paths, exposing full text on
   focus and in the accessible name; omit embedded credentials.
3. Overall progress: its own track, bytes completed/total, and separately labelled
   file outcomes. Below it: measured speed, approximate remaining time and elapsed
   time, using tabular numbers. “Calculating…” and “Unavailable” are real states.
4. Current file: filename/relative path, a separate file track and file bytes.
   A file at 55% may belong to an operation at 64%; never reuse the overall value.
   During finalization show the actual phase rather than a frozen filename.
5. Files / Issues tabs: a bounded table with filename, state and transferred
   bytes. Keep the currently transferring file visible above the independently
   scrollable outcome list. Show loaded/total counts and page controls; do not
   materialize a recursive file tree in the webview.

Footer: a separated Cancel operation action, Pause/Resume when valid and Close.
The helper text says “Closing this window keeps the copy running.” Cancellation
uses the existing safety contract and must not imply rollback of copied files.
The Files tab distinguishes copied, transferring, waiting, skipped and failed;
Issues uses the existing bounded error information and conflict flow.

For move, delete, trash, rename and folder creation, use the real phase and units.
A same-filesystem rename must not invent byte throughput. When a transfer has
finished its byte writes but still needs finalization, retain that phase and do
not announce completion until the engine does. No speed graph is needed.

## Truthful progress and required data

Those contracts now exist: `Query::QueueSummary` / `QueueWindow` / `TransferDetail` /
`FileOutcomeWindow` and `Command::AcknowledgeIssues`, with existing `Jobs` /
`Job` / `JobErrors` unchanged. File-outcome row bytes stay engine-owned; the
frontend must not infer a row's bytes from the current item. The table below
is the original requirement map.

| Needed information | Implementation requirement |
| --- | --- |
| Job label and route | Core-owned operation description and bounded source summary plus destination; never infer from today's pane paths or a conflict target |
| Work unit and phase | Explicit known/unknown totals, byte/item basis and transfer/finalization phase; zero-byte work is not unknown by default |
| Current file | Stable identity, relative path, known/unknown file size and transferred bytes; optional when the provider cannot report it |
| Speed / elapsed / estimate | Monotonic core timing; recent transferred-byte rate, excluding paused time from the rate; documented elapsed-time semantics and approximate remaining time |
| File outcomes | Windowed query with total count and generation, bounded retention and explicit unavailable/expired state; no full job plan over the API |
| Queue/history | Complete unfinished-job access independent of terminal-history pages; stable submission and completion ordering, attention acknowledgement |

The [OpenSpec design](../../openspec/changes/archive/2026-09-09-workspace-operations-redesign/design.md)
sets 128-row windows, capped session outcome retention, timing and acknowledgement
semantics. Select concrete API names alongside typed-contract tests; keep missing
or expired detail explicit rather than inventing file outcomes.
Coalesce progress notifications within existing budgets; subscribe to detailed
file state only while Details is open. Re-read authoritative snapshots after
events and reconnects. An unavailable field gets a plain fallback, never a
frontend estimate based on guessed paths or cumulative bytes divided by time
since the dialog opened.

Do not derive “files copied” from `items_done` without checking whether that
counter includes skipped, failed or directory items. Show separate truthful
outcome counts. Unknown denominators have no percent; known empty work can
finish successfully. Hide ETA while paused, blocked, stale or rate is unknown;
after resuming, collect fresh samples. Bytes remaining/rate is an estimate,
not a promise, and must not count paused time as transfer work.

## Keyboard, layout and themes

The drawer is non-modal and never steals focus when a job starts or finishes.
Queue uses `aria-expanded` and `aria-controls`; its toggle is reachable in the
existing command/focus flow. Details follows the existing modal focus trap.
Tab reaches each named action; Enter activates the focused action and Escape
closes the topmost overlay. Preserve global Undo and all working shortcuts.

At 1024×768, put a row's track under its label while keeping its own controls
aligned right. Hide secondary speed/ETA before truncating the operation title
or removing Details. Constrain the dialog to the viewport with a scrolling
body and fixed header/footer. Long paths, localization, 200% text scaling and
two simultaneous jobs must not overlap controls or create horizontal page scroll.

Use text and icons as well as color for every state, visible focus indicators,
accessible progress names and numeric values where known. Announce meaningful
state changes without announcing every byte event. No moving file rows or
animated regrouping; respect reduced motion for indeterminate tracks. Use
existing theme tokens and verify Daylight, Night, Dark and System contrasts.

## Delivery and acceptance

Shared observation contracts, the adaptive band, Active/History drawer and
details dialog have landed. Keep the archived shell's completed tasks intact;
its former aggregate-only multiple-job rule is replaced. Remaining OpenSpec
work is archive (7.3). The 10.1 comparison rewrite is in
evidence/workspace-operations-redesign.

The checklist below is the original design acceptance map, not the live task
tracker.

- [ ] Regress the supplied failure: after 100 completed jobs plus running and
  queued jobs, opening Active shows current work without scrolling.
- [ ] Verify zero, one, two and many unfinished jobs; each track and action stays
  attached to its ID through completion, regrouping, history paging and refresh.
- [ ] Prove Pause/Resume/Cancel, recovery and conflicts still use the existing
  addressed commands; clicking controls must not also open Details.
- [ ] Test known/unknown totals, zero-byte files, skipped/errors, finalization,
  stale data and differing overall/current-file percentages.
- [ ] Test sampled rate/ETA with the stepped clock, pause/resume and stalls;
  assert work counts and payload bounds, not wall-clock timing.
- [ ] Drive long copy and cancellation through quickthorn-cli, asserting file outcomes
  and the same detail queries; update core/ops/API/CLI/TUI consumers and snapshots.
- [ ] Through the existing desktop harness, open Queue and Details, inspect a
  current file, pause/resume, dismiss the dialog and verify the transfer continues.
- [ ] Capture single, two, many and detail views at 1280×800 and 1024×768 in
  Daylight and Night; verify other themes, focus, reduced motion and large text.
- [ ] Record scoped tests, native evidence, visual comparison, any required ADR,
  and archive the implementation change only after all tasks pass.

Design-pass e2e outcome: **notApplicable — documentation and generated mockups
only; no runtime behavior changed.** Runtime verification above is planned, not
completed. Source review covered desktop queue controls, aggregate/targeting
logic, generated API fields and the operation-engine summary. CLI and TUI are
named downstream obligations for the proposed data change, not tested consumers
in this design pass.

Proposal review: an independent reviewer inspected this document, all four new
images, and the approved Daylight/Appearance references. Verdict: **ship at
proposal scope**, with no blocking design gap. The review's explicit Overall
label and fixed action-column corrections are recorded above. It did not
verify runtime behavior, accessibility or performance.
