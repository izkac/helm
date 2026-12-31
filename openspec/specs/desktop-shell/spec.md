# desktop-shell Specification

## Purpose
Describe how the desktop file manager renders workspace state, routes input and keeps focus as users move between panes, tools and dialogs.

## Requirements

### Requirement: The shell owns core state; the frontend renders it
The desktop shell SHALL hold exactly one `quickthorn_core::Workspace` in process state and reach it only through `quickthorn-api`'s command and query entry points. The rendering layer MUST NOT hold a second copy of any state core owns — cursor position, selection, sort, filter, tab set, or history.

Two sources of truth for a selection is not a display bug once the operation engine lands; it is a delete aimed at the wrong file. The frontend keeps only what a renderer must: scroll offset, viewport geometry, and the last window it was given.

#### Scenario: Navigation state survives a frontend reload
- **WHEN** the rendering layer is reloaded without restarting the shell process
- **THEN** the panes, tabs, cursor and selection it renders come back from core unchanged, because the frontend never held them

#### Scenario: The frontend cannot mutate state except through a command
- **WHEN** the exposed IPC surface is inspected
- **THEN** every state change goes through `handle_command`, and no entry point mutates workspace state directly

### Requirement: The shell starts, or says why
The shell SHALL open a window and render its first frame on every supported platform, and SHALL apply the WebKitGTK workaround the R9 spike identified rather than leaving it to the user.

On Linux, WebKitGTK was observed to render **nothing at all** — process alive, window never mapped, no error emitted — until `WEBKIT_DISABLE_DMABUF_RENDERER=1` was set. A toolkit that silently renders nothing reads to a user as "Quickthorn does not start", and the failure produces no message to search for.

#### Scenario: The DMABUF workaround is applied by default on Linux
- **WHEN** the shell starts on Linux and the environment does not already set `WEBKIT_DISABLE_DMABUF_RENDERER`
- **THEN** the shell sets it before the webview is created

#### Scenario: An explicit user setting is respected
- **WHEN** the environment already sets `WEBKIT_DISABLE_DMABUF_RENDERER`
- **THEN** the shell leaves that value alone

### Requirement: The IPC bridge stays thin and replaceable
The bridge between the rendering layer and `quickthorn-api` SHALL be confined to one clearly identified module, and SHALL contain no product behaviour — no key mapping, no sorting, no filtering, no path manipulation beyond what the API requires.

The escape hatch for R9 is "the same app in a different shell". That hatch is only cheap while the frontend talks to `quickthorn-api` rather than to Tauri specifics, so the thinness of this layer is a requirement rather than a preference.

#### Scenario: Product behaviour lives below the bridge
- **WHEN** the bridge module is inspected
- **THEN** every operation it exposes forwards to a `quickthorn-api` command or query, and none implements behaviour of its own

### Requirement: The shell consumes the core without changing it
This change SHALL NOT require modifications to `quickthorn-core`, `quickthorn-api` or `quickthorn-vfs` to make navigation work. Where a gap is found, it SHALL be recorded as a finding, and any resulting API addition SHALL be held to the `frontend-api` transport-neutrality requirement and its snapshot gate.

A shell that needs the core rewritten to render is evidence that P2 was not achieved; discovering that is a valuable outcome of this change and must not be smoothed over by patching the core quietly.

#### Scenario: A missing capability is surfaced, not worked around
- **WHEN** the rendering layer needs state or an operation the API does not expose
- **THEN** the gap is recorded as a finding rather than reimplemented in the frontend

### Requirement: The shell attaches one operation engine at open
`ShellState::open` SHALL resolve the desktop queue directory, open the durable queue, and attach exactly one operation engine to the shell's long-lived core session before accepting file or job commands. The shell SHALL reuse that attachment for the lifetime of the process rather than constructing an engine per command.

If attachment fails, the shell SHALL remain available for navigation, MUST expose the failure as an actionable status error, and MUST reject file and job commands with a typed unavailable-engine error rather than pretending they succeeded.

#### Scenario: A successful open enables job dispatch
- **WHEN** `ShellState::open` resolves and opens a writable queue directory
- **THEN** one engine is attached and a subsequent file command can submit a job through the ordinary bridge

#### Scenario: A failed attachment leaves navigation usable
- **WHEN** the queue cannot be opened during shell startup
- **THEN** the window and navigation workspace remain available, the error is visible, and file commands submit no job

### Requirement: The bridge forwards file and job commands without product policy
The shell bridge SHALL forward file and job commands to the same `quickthorn-api` command entry point used by other commands. It MUST NOT refuse commands solely because they belong to the File category, implement conflict prompts, compute progress, or directly resume recovered work.

#### Scenario: File dispatch follows the common path
- **WHEN** a registered file command is dispatched through the bridge with an attached engine
- **THEN** the bridge forwards it to `handle_command` without a file-category special case

#### Scenario: Recovered resume has no bridge escape hatch
- **WHEN** the desktop resumes a recovered job
- **THEN** the bridge forwards `Command::ResumeRecovered` and makes no direct operation-engine call

### Requirement: The shell no longer presents itself as navigator-only
Once the queue UI and engine attachment are available, desktop status copy SHALL describe operation state or queue availability and MUST NOT claim that the application is navigator-only.

#### Scenario: Ready status reflects write capability
- **WHEN** the desktop starts with an attached engine and no active jobs
- **THEN** its status copy does not say that file operations are unavailable or deferred to a later phase

### Requirement: The shell refresh path distinguishes cursor-only chords
After a successfully executed command, the desktop shell SHALL refresh listing windows as needed for cursor and selection changes, and SHALL NOT treat every executed command as requiring a full workspace snapshot reload. Commands that change path, tabs, or directory contents MUST still reload the workspace snapshot (or equivalent).

#### Scenario: Cursor chord avoids full workspace reload
- **WHEN** a cursor-movement command executes successfully
- **THEN** the shell updates the active panel window without a mandatory full Workspace query

#### Scenario: Parent still reloads workspace
- **WHEN** `nav.parent` executes successfully
- **THEN** the workspace snapshot is refreshed so the path header and totals match the new directory

### Requirement: Cursor/selection refresh classification lives outside the key module

The desktop shell's post-execute classifier SHALL live outside the
key-forwarding module when it decides whether a command is cursor- or
selection-only (so the shell can refresh the active panel window without a
full Workspace snapshot reload). The key-forwarding module MUST remain free
of command-id namespace string literals used as keymap or command-binding
data. Classifying an already-executed command id by namespace prefix for
refresh policy is shell orchestration, not key-to-command mapping.

#### Scenario: Classifier is not under the keys module

- **WHEN** the desktop frontend source tree is inspected for
  `isCursorOrSelectionOnly` (or equivalent)
- **THEN** that helper is not defined under the key-forwarding directory
  (`frontend/src/keys/`)

#### Scenario: Key-layer purity guard stays green

- **WHEN** the frontend unit suite runs, including the key-layer
  "contains no command ids" guard
- **THEN** the guard passes without excluding files by special-case name
  and without relaxing the forbidden namespace list

### Requirement: Shell surfaces render designed empty and failure states

Shell-level surfaces SHALL render designed states through the shared
empty-state pattern (icon, one-line title, one-line hint) instead of
placeholder one-liners: workspace load failure (actionable, not a bare
"opening…" forever or a raw error dump), the error boundary (styled, with
the error message), a pane with no active tab, and the empty job panel.

#### Scenario: Workspace load failure is actionable

- **WHEN** the initial workspace query fails
- **THEN** the shell shows a styled failure state naming the error, not an
  endless "opening…" or an unstyled `<pre>`

#### Scenario: Error boundary is styled

- **WHEN** a rendering error reaches the ErrorBoundary
- **THEN** the fallback is a designed state carrying the error message

#### Scenario: Empty job panel teaches

- **WHEN** the job panel opens with no jobs
- **THEN** it says the queue is empty and what will appear there, not just
  "No jobs"

### Requirement: The shell applies the persisted theme before first render

On startup the shell SHALL load settings and set the root `data-theme`
attribute before mounting the app, and SHALL live-update the attribute when
a settings command changes the theme.

#### Scenario: No wrong-theme frame

- **WHEN** the shell starts with a persisted `night-quickthorn` theme
- **THEN** the first rendered frame already uses Night Quickthorn tokens

#### Scenario: Theme command applies live

- **WHEN** an `UpdateSettings` command changes `ui.theme` while the shell
  runs
- **THEN** the `data-theme` attribute updates and the new theme renders
  without a restart

### Requirement: The shell reopens the window where it was closed

The desktop shell SHALL remember the main window's position, size and maximized
state in a file beside the session file, and SHALL restore them before the
window is first shown. It SHALL save them shortly after the window stops moving
and on close, and SHALL NOT record a minimized or full-screen rectangle. A window
that is not wholly on the connected monitors SHALL be moved, and shrunk if needed,
onto the monitor showing most of it, or the primary monitor when none does. Sizes
SHALL be kept in logical pixels. A missing or unreadable file MUST NOT stop startup.

#### Scenario: Reopen on a second monitor

- **WHEN** the window is closed on a second monitor and started again with that
  monitor connected
- **THEN** it opens there at the same position and size

#### Scenario: The monitor is gone

- **WHEN** the window was closed on a monitor that is no longer connected
- **THEN** it opens centered on the primary monitor, no larger than that monitor

#### Scenario: Maximized window

- **WHEN** the window is closed while maximized
- **THEN** it reopens maximized on the same monitor, and restoring it gives the
  size it had before it was maximized

#### Scenario: Crash

- **WHEN** the app is killed after the window has been still for a moment
- **THEN** the next start uses that placement

### Requirement: Shell opens overlays for UI entry-point commands

The desktop shell SHALL open the corresponding overlay after a successful
execute of `palette.open`, `nav.history_list`, or `panel.drive_menu`. After a
name-needed outcome for `hotlist.go`, the shell SHALL open the hotlist picker
rather than the generic name prompt. For `panel.drive_menu`, the shell MUST
use the execute `pane` argument when present (Alt+F1 left / Alt+F2 right) and
MUST fall back to the workspace `active_side` when pane is omitted.

#### Scenario: Successful palette.open opens palette UI

- **WHEN** `palette.open` executes successfully in the desktop shell
- **THEN** the command palette overlay is shown

#### Scenario: hotlist.go name-needed opens hotlist picker

- **WHEN** the shell would otherwise prompt for a name for `hotlist.go`
- **THEN** it shows the hotlist overlay instead of the generic name prompt

#### Scenario: Successful panel.drive_menu opens locations UI

- **WHEN** `panel.drive_menu` executes successfully with `pane=right`
- **THEN** the locations overlay is shown targeting the right pane

### Requirement: Shell prompts for Pack and pattern selection arguments

`file.pack` (Alt+F5), `select.pattern` (Num +) and `select.pattern_deselect`
(Num -) carry no argument when reached by chord, the command palette, the
function-key bar or the row menu's Pack… entry. The shell SHALL open a dialog
for each instead of dispatching nothing, and SHALL dispatch only the
confirmed argument through the workspace command gateway.

The Pack dialog SHALL prefill an archive name (the cursor row's name when
nothing is marked, else the active folder's name, with `.zip`), SHALL offer
only the formats core packs (`.zip`, `.tar.gz`, `.tar`) and SHALL show the
other pane's folder as the destination core writes to. The pattern dialog
SHALL prefill the last applied pattern, else `*.*`, with the text selected,
and SHALL offer this session's recent patterns (shared by select and
deselect). Both dialogs SHALL focus their text field, apply on Enter, cancel
on Escape, keep workspace chords from executing behind them, and return
focus to the active pane's list when closed.

#### Scenario: Num + selects by a typed pattern

- **WHEN** Num + is pressed, `*.txt` is typed and Enter is pressed
- **THEN** `select.pattern {"pattern":"*.txt"}` is dispatched once and the next Num + prefills `*.txt`

#### Scenario: Alt+F5 packs into the other pane

- **WHEN** Alt+F5 is pressed, `out` is typed with ZIP picked and Enter is pressed
- **THEN** `file.pack {"name":"out.zip"}` is dispatched once

#### Scenario: Escape cancels a prompted command

- **WHEN** Escape is pressed in the Pack or pattern dialog
- **THEN** nothing is dispatched and focus returns to the active pane's list

### Requirement: The shell restores and persists the session store

The desktop shell SHALL resolve the platform `session.toml` and `connections.toml`
stores before restoring workspace tabs. It SHALL attach the connection and credential
stores and request core session restore with silent enabled auto-reconnect attempts. Core SHALL make local and catalogue tabs usable without waiting and publish live remote listings only after their matching provider is ready. A resolve, reconnect, or remote-tab restore failure MUST NOT abort startup: invalid local paths use a safe root, trustworthy remote destinations retain Unavailable routes, and reasons remain visible. On shutdown /
orderly close, the shell SHALL flush the session store when one is attached.

#### Scenario: Restart restores last panes

- **WHEN** the shell previously flushed a session with distinct left and
  right paths and is started again with that store available
- **THEN** the workspace panes open at those restored paths (or the safe
  root for an invalid local route or an Unavailable route for a known remote destination, with a visible reason)

#### Scenario: Restart reconnects a flagged remote before restoring it

- **WHEN** a session tab belongs to a reachable saved SFTP connection whose `auto_reconnect` is true
- **THEN** core reconnects it before publishing its live remote listing and the pane opens at the saved remote path while local tabs remain usable independently

#### Scenario: Missing session store still starts

- **WHEN** no `session.toml` exists at open
- **THEN** the shell starts with default dual-pane roots and no fatal error

### Requirement: Panes expose stable presentation hooks for e2e

The desktop frontend SHALL expose stable presentation selectors (for example
`data-testid`) on the left pane, right pane, and each pane's row list so
Playwright locators do not depend on volatile CSS class names alone.

#### Scenario: Smoke can locate both panes and rows

- **WHEN** the shell has rendered a listing in both panes
- **THEN** e2e locators can resolve left pane, right pane, and at least one
  row element in each via the stable hooks

### Requirement: E2E webview bridge is feature-gated

The shell SHALL offer a Playwright real-webview bridge only when built with
an explicit e2e Cargo feature. Default interactive and release builds without
that feature MUST NOT enable the bridge.

#### Scenario: Default build has no e2e bridge

- **WHEN** `quickthorn-desktop` is built with default features
- **THEN** the e2e bridge is inactive

#### Scenario: E2E feature enables the bridge

- **WHEN** `quickthorn-desktop` is built with the e2e feature enabled
- **THEN** the bridge is available for Playwright to attach during smoke

### Requirement: The shell attaches a user keymap store

The desktop shell SHALL attach a user keymap store to its workspace at startup, resolved from the
same path policy it already uses to compose the keymap. Without it the rebind, unbind and reset
commands answer a typed "no store configured" refusal, so the Config UI's keymap editor cannot
function.

#### Scenario: A rebind from the desktop reaches the file

- **WHEN** a chord is rebound through the desktop shell
- **THEN** the override is written to the user keymap file the shell resolved, and the chord
  resolves to the new command afterwards

#### Scenario: The store honours the shell's path override

- **WHEN** the shell's keymap path override is set
- **THEN** the attached store uses that path, not the platform default

### Requirement: Config-load failures are reported to the frontend

The shell SHALL make available to the frontend the reason each of its configuration stores failed to load — queue, settings, session, connections, keymap, hotlist, and discovery. It SHALL use the same connection reason for auto-reconnect and remote-tab restore failures. A user whose configuration failed or whose remote tab is unavailable MUST see an explanation somewhere in the window rather than silent working defaults, an apparently fresh store, or an unexplained local redirect.

Configuration resolution and load failures are shell facts and SHALL remain on the shell bridge. Connection attempts and remote restore outcomes are core decisions and SHALL be exposed through the shared core API; the bridge SHALL forward them into existing diagnostics without deriving connection state. Forwarding them MUST NOT introduce any decision into the bridge, which forwards and decides nothing.

#### Scenario: A malformed settings file is explained in the window

- **WHEN** the shell starts with an unparseable settings file
- **THEN** the shell opens with working defaults, and the reason — naming the file and the problem — is available to the frontend

#### Scenario: A malformed hotlist is explained in the window

- **WHEN** the shell starts with an unparseable hotlist file
- **THEN** browsing remains available and the reason — naming the hotlist file and the problem — is available to the frontend

#### Scenario: A failed remote restore is explained in the window

- **WHEN** a saved auto-reconnect or remote session tab cannot be restored
- **THEN** local browsing remains available, a known remote tab retains an Unavailable route, and a non-secret reason naming the connection or saved path is visible through the existing diagnostics surfaces

#### Scenario: A healthy start reports no reason

- **WHEN** every configuration store loads cleanly and every enabled remote restore succeeds
- **THEN** no failure reason is reported for any of them

#### Scenario: The bridge stays a forwarder

- **WHEN** the bridge module is inspected
- **THEN** it forwards these reasons without deriving, formatting or deciding any of them

### Requirement: The shell owns splitter presentation state without owning panel domain state
The desktop shell MAY hold the live pane percentage and pointer geometry needed to render a drag, but SHALL continue to obtain paths, tabs, cursor, selection, sort, and filter from core. Splitter input SHALL update only geometry and the typed settings command; it MUST NOT mutate workspace state through a frontend-only path.

#### Scenario: Resize leaves workspace state unchanged
- **WHEN** the splitter is dragged and a fresh Workspace query is made
- **THEN** pane paths, tabs, cursor, and selection are unchanged while the rendered widths differ

#### Scenario: Domain mutation still crosses the bridge
- **WHEN** modifier selection or direct tab activation occurs beside the splitter
- **THEN** it reaches core through the common command path rather than changing a SolidJS copy

### Requirement: Pane and tab controls expose stable interaction hooks
The desktop frontend SHALL expose stable selectors and accessible names for tab activation, tab closing, and the pane separator so real-webview tests and assistive technology do not depend on volatile CSS classes.

#### Scenario: Playwright locates interaction controls
- **WHEN** the desktop renders two panes with multiple tabs
- **THEN** the separator and each tab's activate and close action can be located by stable semantics

### Requirement: One workspace-wide gateway exclusively owns product command dispatch
The desktop SHALL define exactly one workspace-wide `CoreCommandGateway` as the mandatory entry for every product core `Command` and registered `Execute` dispatch. Components and helpers SHALL NOT call the bridge command-dispatch adapter directly. A structural guard and maintained call-site inventory SHALL permit only the gateway adapter to reach bridge command dispatch and SHALL cover keyboard and confirmation follow-ups; tab-strip activate/close; pane switch and row pointer/double-click plans; palette; location/navigation/history, hotlist, viewer, find, multi-rename, connections, settings/keymap/appearance, and intro overlays; queue/job submission; shipped autoruns; and pane chrome. Queries MAY run outside the gateway but SHALL NOT dispatch commands.

Each one-off command SHALL occupy one exclusive gateway queue unit. Each addressed chrome action SHALL occupy one atomic exclusive unit spanning activation of its opaque tab, confirmation refresh, cancellation check, active-context mutation, and chrome/window refetch. No standalone command, including a context changer, MAY interleave within that unit. Per-pane latest-intent tokens SHALL serve only coalescing and stale-presentation rejection, and no addressed core mutation command SHALL be added.

#### Scenario: Standalone context changers cannot redirect addressed chrome
- **WHEN** an atomic header or filter action overlaps standalone `tab.activate`, active `tab.close` with replacement, `panel.switch`, a location/navigation/overlay action, or a keyboard/palette context changer
- **THEN** the gateway serializes the complete units, tests assert the final core state of both involved tabs, and the dispatch trace contains no interleaving inside the addressed unit

#### Scenario: Dispatch-site classification is exhaustive and guarded
- **WHEN** the desktop command call-site inventory and structural boundary test run
- **THEN** every shipped product `Command`/registered `Execute` site belongs to the single gateway, every inventoried context-changing class has a representative adversarial overlap test, and only the gateway adapter can reach bridge command dispatch

#### Scenario: Superseded same-tab filter is cancelled before mutation
- **WHEN** rapid filter intents for one tab queue before dispatch
- **THEN** cancellation is checked inside the atomic unit before mutation, so only the latest pattern reaches core and only its refetch renders

### Requirement: Keyboard routing respects editable targets
Global desktop chord routing SHALL ignore editable targets, while Ctrl+F dispatched as `ui.quick_filter_open` SHALL focus the active pane's labelled quick-filter input and that input SHALL own Escape behavior.

#### Scenario: Typing in filter does not dispatch global chords
- **WHEN** a key event originates from the quick-filter input or another editable target
- **THEN** normal text editing proceeds without global chord dispatch

### Requirement: The shell renders and applies the function-key bar without owning its domain
The shell SHALL position the function-key bar within the app chrome (below the
progress strip, above the status bar) and SHALL apply the persisted
`ui.fn_bar_hidden` preference to show or hide it, reading it at startup before
first render the same way the persisted split ratio is applied. The shell SHALL
route every fn-bar dispatch through the one workspace-wide `CoreCommandGateway`
and SHALL register those call sites in the command-boundary inventory. The shell
SHALL NOT move file-panel, registry, or keymap domain state into the bar; full accessible command titles and key bindings come from `Query::Commands`, while the typed compact presentation-title map follows desktop-discoverability.

#### Scenario: Bar is hidden when the preference is set
- **WHEN** the shell starts with `ui.fn_bar_hidden = true` in settings
- **THEN** the shell renders no function-key bar and the rest of the chrome lays out as if the bar were absent

#### Scenario: Bar dispatches only through the gateway
- **WHEN** any fn-bar button is activated
- **THEN** the command is dispatched via the `CoreCommandGateway`, and every such call site is present in the command-boundary inventory

### Requirement: Context actions use the shell's single command route
The desktop shell SHALL place the target row cursor through the existing pointer route
before publishing context-menu state. It MUST activate a chosen context action through
the same shell command-id entry point used by the command palette and function-key bar,
including existing prompt, overlay, refresh, quick-view, and error behavior. The menu
component MUST NOT send bridge commands directly or hold cursor/selection state.

#### Scenario: Prompt-backed action reuses shell handling
- **WHEN** the user chooses Rename from the context menu
- **THEN** the existing rename prompt opens and confirmation dispatches through the one workspace command gateway

#### Scenario: Overlay action reuses shell routing
- **WHEN** the user chooses View from the context menu
- **THEN** the viewer opens through the shared post-execute overlay routing path

#### Scenario: Cursor placement precedes action
- **WHEN** a context action is chosen for a non-cursor row
- **THEN** the gateway observes cursor placement before the chosen action and no frontend shadow cursor is consulted

### Requirement: Cross-pane drops commit as one identity-checked command unit
The desktop shell SHALL route an accepted in-app drop through the single workspace-wide `CoreCommandGateway`. The gateway SHALL serialize source-tab activation, source and destination identity confirmation, generation-checked source cursor placement, and the existing `file.copy` or `file.move` command as one unit that no independent command can enter between.

The shell MUST capture the source pane, source opaque tab id, rendered view index, rendered listing generation, destination pane, and destination opaque tab id. It MUST refuse the operation before cursor placement or job submission when either captured tab is no longer the active tab of its captured pane. A source index from a changed listing generation MUST be refused by core rather than redirected to another row, including when the index remains in range.

#### Scenario: Valid drop preserves command order
- **WHEN** both captured tabs remain current at commit time
- **THEN** the gateway confirms them and sends `tab.activate`, generation-checked `cursor.to`, and exactly one of `file.copy` or `file.move` in that order without interleaving

#### Scenario: Destination tab changed during the drag
- **WHEN** the destination pane's active tab differs from the captured destination tab at commit time
- **THEN** the gateway reports a stale outcome and sends neither cursor placement nor a file-operation command

#### Scenario: Source listing changed during the drag
- **WHEN** the source tab's generation differs from the rendered generation captured at drag start, even though the captured index remains in range
- **THEN** core refuses `cursor.to` with a typed generation-mismatch error and no copy or move job is submitted

#### Scenario: Gateway remains usable after refusal
- **WHEN** a drag unit is refused or fails
- **THEN** the gateway clears that unit from its queue and a later ordinary product command can execute

### Requirement: Help participates in the shared overlay lifecycle
After successful `ui.help_open` execution, the desktop shell SHALL open Keyboard
Help through the shared overlay router regardless of chord, palette or toolbar
activation. While Help is open and during transitions to/from Settings, shared
suppression SHALL prevent workspace chords from reaching core while editable
inputs accept text. Escape, X and Done SHALL use one dismissal path. Dismissal
SHALL restore the connected originating control, use the Settings trigger for
menu-originated Help, and otherwise fall back to the captured pane's file list
or the existing active-pane fallback if the origin disappeared. Help and Settings
SHALL NOT be simultaneously modal. Pane identity, cursor, selection, scroll and
ongoing operations SHALL survive these transitions.

#### Scenario: F1 opens Help without a new dispatch path
- **WHEN** the active keymap resolves F1 to `ui.help_open` and the gateway executes it successfully
- **THEN** the shell opens Help through post-execute routing and no component bypasses the gateway

#### Scenario: Search input does not feed workspace chords
- **WHEN** Help search is focused and the user types or presses a workspace-bound chord
- **THEN** the input receives editable text as appropriate and no workspace command dispatches

#### Scenario: Keyboard dismissal restores pane focus
- **WHEN** Help opened from a focused pane and the user presses Escape
- **THEN** Help closes and focus returns to that pane's file list

#### Scenario: Menu-originated Help restores a surviving control
- **WHEN** Help was opened from Settings and is dismissed
- **THEN** focus returns to the Settings trigger rather than a removed popover row

#### Scenario: Handoff does not expose the workspace
- **WHEN** the user transitions between Help and Keymap
- **THEN** only one modal is open, workspace suppression stays active and pane state remains unchanged

### Requirement: The shell attaches the persistent hotlist store
The desktop shell SHALL resolve `QUICKTHORN_HOTLIST_FILE` as a complete path override or use the core default `data_dir()/hotlist.toml`, then load and attach that store before hotlist commands become available. A missing file SHALL start with an empty hotlist. A resolution or load failure MUST NOT prevent browsing and MUST be retained as a hotlist configuration diagnostic.

#### Scenario: Override selects the complete store path
- **WHEN** `QUICKTHORN_HOTLIST_FILE` names an isolated file
- **THEN** the shell loads and writes that file rather than the platform default

#### Scenario: Broken store does not stop browsing
- **WHEN** the configured hotlist file cannot be parsed or read
- **THEN** ordinary panes remain usable, the hotlist store is not attached, and the shell retains the actionable reason

### Requirement: Held movement keys coalesce instead of shedding

Auto-repeat of a bare movement chord SHALL NOT be dropped (Up, Down, PgUp,
PgDn, Home, End, outside any pending multi-chord sequence). While a
movement dispatch is in flight, further bare movement presses SHALL be
absorbed into an ordered queue. Adjacent relative presses in the same
direction and addressed pane SHALL combine into one multi-row run (arrow
presses contribute one row and paging presses contribute the addressed pane's
current page size); a direction or pane change starts a new run. Home/End
SHALL discard earlier queued movement for the same addressed pane before the
absolute jump, while other-pane movement and movement after it remain
ordered. The queue SHALL drain
to commands whose end state equals executing the delivered presses
sequentially, including clamp behavior at list edges. Movement never
continues on a timer: the drain is bounded by presses already delivered, and
an ordinary one-direction hold stops after at most the in-flight dispatch and
one combined run.

The shell SHALL resolve a bare movement chord against core at most once per
physical key hold: the first resolution that names a command MAY be reused
for subsequent auto-repeat of the same chord until that key is released, the
window loses focus, or a non-movement key intervenes. Resolutions answering
`Pending` or `Unbound` are never cached.

Coalescing and per-hold caching SHALL apply only when core resolves the chord
to a supported cursor movement command. The frontend SHALL use the resolved
command and its normalized arguments (including an explicit page-row binding)
as the movement contribution. A named navigation key rebound to any other
command takes the ordinary path for every press and is never rewritten into a
cursor command by the frontend.

The optimistic cursor preview SHALL cover paging as well as arrow steps, and
SHALL step for absorbed presses at the moment they are absorbed, so the
rendered highlight advances at input rate while dispatches coalesce.
Each actual combined dispatch SHALL produce one post-execute notification,
not one per absorbed press, and that notification SHALL carry the normalized
row count so the pane viewport moves by the same rows as the core cursor.
Failed movement dispatches SHALL discard the preview for the addressed pane,
not whichever pane happens to be active when the failure lands.

#### Scenario: A held key advances by every press

- **WHEN** several bare movement presses of the same chord are delivered
  while one movement dispatch is in flight
- **THEN** the following same-direction run moves the cursor by their combined effect —
  no press is discarded

#### Scenario: Releasing the key stops the cursor promptly

- **WHEN** a held movement key is released after a burst of auto-repeat
- **THEN** the cursor finishes only the already-delivered queue, with an
  ordinary one-direction hold requiring at most one combined run after the
  in-flight dispatch and no timer-driven continuation

#### Scenario: One resolve round trip per hold

- **WHEN** a bare movement chord auto-repeats through a hold
- **THEN** the chord is resolved against core once for that hold and the
  cached command is reused for the repeats

#### Scenario: Paging previews immediately

- **WHEN** PgUp or PgDn is pressed
- **THEN** the optimistic preview steps by the pane's page size before the
  dispatch round trip completes

#### Scenario: Combined movement keeps cursor and viewport aligned

- **WHEN** absorbed presses flush as a multi-row page command
- **THEN** the shell refreshes once for that dispatch and scrolls the viewport
  by the command's actual normalized rows, without previewing the presses twice

#### Scenario: Multi-chord sequences and non-movement keys are untouched

- **WHEN** a movement key arrives while a multi-chord prefix is pending, or a
  non-movement chord arrives during a movement burst
- **THEN** it takes the ordinary resolve-and-execute path — never absorbed,
  never served from the hold cache

#### Scenario: A rebound navigation key keeps its mapped command

- **WHEN** a named navigation key resolves to a command outside the supported
  cursor movement set
- **THEN** every press executes that resolved command through the ordinary
  path and the frontend never substitutes a cursor command

### Requirement: Main workspace frame matches the approved reference
The desktop SHALL reproduce the app-owned toolbar, pane frame, activity strip and shortcut bar from the approved images under the visual contract. Toolbar groups SHALL expose back/forward/up, Files, Locations, Favorites, Quick view, Find files, Tools and Settings using existing commands and overlay routes. New folder SHALL remain on F7 and in Files without a standalone toolbar button. OS window decorations SHALL remain native; prototype captions and painted window controls MUST NOT ship.

#### Scenario: Both canonical workspace themes match
- **WHEN** the fixture opens in Daylight or Night at the reference frame
- **THEN** every app-owned region passes visual comparison and contains working controls rather than screenshot artwork.

#### Scenario: Toolbar action follows active context
- **WHEN** the right pane is focused and Add current is confirmed in the Favorites picker opened from the toolbar
- **THEN** the right pane's folder is saved through the existing gateway, and choosing that entry from the toolbar's Favorites with the left pane focused opens it in the left pane.

#### Scenario: Overlay entries remain available without the bottom bar
- **WHEN** fn_bar_hidden is true
- **THEN** toolbar Settings, Help/Themes menu and Find remain reachable and open through the shared overlay helper.

#### Scenario: Files commands act on the active pane
- **WHEN** a user opens Files with the keyboard or pointer
- **THEN** grouped creation, archive, transfer and information commands show live shortcuts and use the existing command routes for the active pane

#### Scenario: Junctions require an explicit choice
- **WHEN** a Windows user chooses New junction in Files
- **THEN** the link dialog starts on Junction, shows the other pane as destination and prevents submission when that kind is unavailable

### Requirement: New shell controls use the single command gateway
Every new toolbar or activity command activation SHALL go through the existing workspace-wide CoreCommandGateway or its approved job/overlay adapter. Call-site inventory and addressed serialization guarantees SHALL cover the new controls. No local component SHALL own core selection, tab, job or keymap truth.

#### Scenario: Concurrent pane action cannot redirect a toolbar operation
- **WHEN** a toolbar invocation overlaps a pane-context change
- **THEN** the existing serialized gateway preserves the intended operation context and a product test asserts the correct pane's side effect.

### Requirement: Toolbar Favorites is a split button that preserves the approved toolbar
The toolbar Favorites control SHALL consist of two adjacent native buttons inside a group named Favorites.

The body SHALL show the star icon and the word Favorites. It SHALL dispatch `hotlist.go` without arguments through the existing gateway, opening the full picker for the active pane. It SHALL keep the test hook `toolbar-hotlist-go` and the accessible name and tooltip "Favorites" with the live argument-free binding.

The chevron SHALL show the existing caret. It SHALL open the quick menu for the active pane captured at invocation. It SHALL carry the test hook `toolbar-hotlist-quick-menu`, the accessible name and tooltip "Favorites menu", `aria-haspopup="menu"`, `aria-expanded` and `aria-controls`, and a hit target of at least 24×24 CSS pixels.

At rest, the control SHALL paint the same glyphs at the same positions and the same measured width as the single labelled button it replaces, with no divider, in both themes. Each half SHALL show its own hover, focus-visible and expanded state.

In the narrowest toolbar stage, the decorative chevrons SHALL hide as before, but the Favorites chevron SHALL remain drawn and operable. The toolbar SHALL remain non-wrapping and within its breakpoints under the width model.

#### Scenario: Body still opens the picker
- **WHEN** the user clicks the Favorites word or presses Enter on the body while the right pane is active
- **THEN** the full picker opens for the right pane and no quick menu is shown

#### Scenario: Chevron opens the quick menu by keyboard
- **WHEN** focus is on the chevron and the user presses Enter, Space or ArrowDown
- **THEN** the quick menu opens, focus moves to its first item and the chevron reports `aria-expanded="true"`; ArrowUp opens it with focus on the last item

#### Scenario: Rest state matches the approved toolbar region
- **WHEN** the toolbar region is compared at rest in Daylight and Night against the approved reference under the `toolbar:chevron` correction
- **THEN** the Favorites control's glyphs, geometry and measured width match the pre-change capture

#### Scenario: Narrowest stage keeps the quick menu reachable
- **WHEN** the window is narrower than the chevron-hiding breakpoint
- **THEN** the Locations, Quick view, Find files and Settings chevrons are hidden, the Favorites chevron is visible and opens the quick menu, and the toolbar does not overflow

#### Scenario: Chords do not leak from the toolbar
- **WHEN** the chevron or an open quick menu handles ArrowDown, Enter or a digit
- **THEN** the key is not fed to the workspace keymap and no cursor or file command runs

### Requirement: The desktop renders the command dock row
The desktop SHALL render the dock as one row between the activity row and the
function-key bar, without adding height elsewhere. The row shows the pane folder
as the prompt (middle-truncated), the per-tab draft, and a mode chip: shell name
when the line will run, "Go to folder" for a navigate line, a warning chip while
a destructive line waits for its second Enter, and "No local shell" in non-local
panes. Drafts SHALL be kept per tab in memory, and switching tabs SHALL restore
each tab's draft. Plain typing in the file list SHALL keep driving quick search
and SHALL NOT move focus into the dock. All dock actions SHALL go through the
single command gateway.

#### Scenario: Prompt follows the active pane
- **WHEN** the active pane changes from `S:\tmp` to `C:\Users`
- **THEN** the dock prompt shows `C:\Users` and the other tab's draft is kept

#### Scenario: Typing in the list stays quick search
- **WHEN** the file list has focus with quick search set to typing and the user types `rep`
- **THEN** quick search receives `rep` and the dock draft is unchanged

### Requirement: Desktop dock keys follow TC and keep the draft safe
In the dock, Enter SHALL submit the line through `cmdline.run`. The first Enter
on a confirmation-required refusal SHALL arm the warning chip, and a second
Enter SHALL resubmit with confirmation. Any edit to the line SHALL disarm it.
While armed, the warning SHALL display the submitted line so the user can
inspect its target even when it extends past the input field.
Shift+Enter SHALL submit through `cmdline.run_in_terminal`. Up/Down and
Ctrl+E/Ctrl+X SHALL walk history, and moving past the newest entry SHALL restore
the unfinished draft. Tab SHALL accept or cycle completion for a nonempty
draft. When there are no matches, the input SHALL keep focus so editing can
continue. Tab on an empty draft SHALL move to the next control. Esc SHALL first close
an open popover, then return focus to the active pane with the draft intact.
Typing `>` into an empty dock SHALL open the Ctrl+P palette carrying the rest of
the typed text.

#### Scenario: Second Enter confirms a destructive line
- **WHEN** the user presses Enter on `rm -rf build`, sees the warning chip, and presses Enter again
- **THEN** the second submit carries confirmation and a run starts

#### Scenario: Esc keeps the draft
- **WHEN** the dock holds `git log --one` and the user presses Esc
- **THEN** focus returns to the active pane and refocusing the dock shows `git log --one`

### Requirement: The desktop shows runs in a bounded drawer
The desktop SHALL show the current run and its Stop action in the dock,
combining these controls when its expandable drawer is open above the panes. The
drawer renders the core output window with stdout and stderr distinguished, the
exit status, the run folder, a dropped-earlier marker, and Stop, Copy and
"Open in terminal" actions. A zero-exit run with no output SHALL show only a
brief success chip without opening the drawer. A failed run SHALL open the
drawer while the user is in the dock. When the user is browsing files, the
dock SHALL announce the exit and offer that run through Output without covering
the panes or moving focus. The drawer SHALL render a bounded, selectable window
of lines and refresh from run-updated events. On open it SHALL show the newest
output. Scrolling back SHALL preserve the user's reading position as output arrives.

#### Scenario: Failing command opens the drawer
- **WHEN** a run writes to stderr and exits 1 while the user is in the dock
- **THEN** the drawer opens showing the stderr lines and an exit-code-1 badge

#### Scenario: Silent success stays compact
- **WHEN** a run exits 0 with no output
- **THEN** a success chip with duration appears in the dock and the drawer stays closed

### Requirement: The desktop history popover is folder-ranked
Alt+F8, `cmdline.history_open`, or the dock's history button SHALL open an
upward popover listing core history for the active pane. Entries from this
folder are marked, and each entry shows its last exit code and age. Each row
SHALL offer Forget. Choosing a row SHALL place its line in the draft without
running it. While the popover is open, the arrow keys SHALL select a visible,
announced entry and Enter SHALL put it in the draft and close the popover.

#### Scenario: Choosing history does not run
- **WHEN** the user picks `cargo test` in the history popover
- **THEN** the dock draft becomes `cargo test` and no run starts

### Requirement: The desktop renders the folder tree panel from core windows
When `ui.folder_tree` is `shared`, the desktop SHALL render one tree column at the workspace's left edge; when `per_pane`, one tree column beside each pane; when `off`, none, except the temporary tree `tree.focus` shows. The shell SHALL render only rows from `FolderTree` windows sized to the visible viewport, re-query on `FolderTreeChanged`, and hold no tree data of its own beyond the current window. The tree SHALL use the accessible tree pattern (tree role, expanded state, level, roving focus) and show each node state distinctly: not loaded, loading, slow, stalled with a cancel by collapsing, no subfolders, truncated with "Open in pane", failed and unavailable with their reasons. Keys SHALL be forwarded to core for resolution. A mouse click on an expander SHALL dispatch `tree.expand` or `tree.collapse`; a click on a name SHALL dispatch `tree.open {"target":"default"}`; the context menu SHALL offer Open, Open in other pane and Reload. The tree column width SHALL be presentation state held by the shell for the session.

#### Scenario: Layout setting shows and hides columns
- **WHEN** `Ctrl+Shift+F8` is pressed three times from `off`
- **THEN** the desktop shows one tree column, then two, then none, and a fresh `Workspace` query reports unchanged pane paths, tabs, cursors and selections

#### Scenario: Slow remote node is visible and cancellable
- **WHEN** a remote node's load passes the stall threshold
- **THEN** the row shows the stalled state, and collapsing it removes the indicator and dispatches the cancel through core

#### Scenario: Temporary tree closes after opening
- **WHEN** the layout is `off`, `Alt+F10` is pressed, and `Enter` opens a node
- **THEN** the active pane navigates to the node, the temporary tree closes, and focus returns to that pane

### Requirement: Shared desktop form controls

Desktop forms SHALL share Find's theme-aware field edges, surfaces, caret, single-select chevron and thin blue focus indicator. Compound fields SHALL show one focus indicator. Validation, keyboard behavior, compact control layouts and active pane cues SHALL remain distinct. Forced colors SHALL allow the system to draw the select arrow and focus indicator.

#### Scenario: Move through Copy with the keyboard
- **WHEN** focus moves from Destination through Filter and Verify copies to Speed limit
- **THEN** each control shows the shared focus treatment and the dropdown retains a visible arrow

#### Scenario: Invalid field in a dialog
- **WHEN** a field marked invalid has keyboard focus
- **THEN** the error border and the focus indicator are both visible
