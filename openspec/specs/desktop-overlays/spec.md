# desktop-overlays Specification

## Purpose

Desktop discoverability chrome: command palette, hotlist picker, and history
list overlays over core queries/commands (no second source of truth).

## Requirements

### Requirement: Command palette overlay

The desktop shell SHALL provide a command palette overlay opened when
`palette.open` executes successfully. The overlay MUST list commands from
`Query::Commands` (including current bindings), support fuzzy filtering by
title/id, execute the selected command through the normal execute path, and
dismiss on Escape or explicit cancel without executing. Workspace chords
MUST NOT reach the workspace while the palette owns focus.

The palette SHALL omit commands enumerated as `internal` and commands that
report `requires_arguments` unless the shell collects those arguments in its
own prompt (inline rename, name, pack or pattern dialogs). With an empty filter
it SHALL list commands run from the palette this session first (most recent
first), then bound commands, then the rest; a typed filter keeps core's fuzzy
rank. Rows show title, category and shortcut; the stable dot-id stays
searchable but is not displayed.

#### Scenario: Ctrl+P opens the palette

- **WHEN** the user completes the chord bound to `palette.open`
- **THEN** the palette overlay is visible and focused

#### Scenario: Selecting a command executes it

- **WHEN** the user confirms a command in the palette
- **THEN** that command is executed through the shell's normal execute path
  and the palette dismisses

#### Scenario: Plumbing commands are not offered

- **WHEN** the palette opens with an empty filter
- **THEN** no `connections.attempt.*` or `select.context_*` command is listed,
  and no row shows a raw command id

#### Scenario: Escape dismisses without executing

- **WHEN** the palette is open and the user presses Escape
- **THEN** the palette closes and no palette-initiated execute runs

### Requirement: Hotlist picker overlay
The desktop shell SHALL provide one searchable Favorites picker backed by bounded core favorite/folder queries and shared gateway commands. When `hotlist.go` requires a destination argument, including Ctrl+D, the shell SHALL open this picker rather than the generic name prompt. Search SHALL receive initial focus and the first eligible result SHALL be highlighted without moving DOM focus from the combobox. The picker SHALL always open on the Favorites view. It SHALL offer the views Favorites, Recent and Open tabs, plus Project and Suggested when those have something to show, each with its count where core reports one, and SHALL NOT offer an All view. Recent, suggested, project and open-tab folders SHALL NOT appear in the Favorites view while the search is empty. Changing the view SHALL keep the typed text. The picker SHALL support direct path entry, bounded asynchronous local completion and stable selected result identity. Workspace chords SHALL NOT execute behind it. Successful Add SHALL survive native desktop restart with the same stable identity and target.

The picker SHALL anchor to its invoking pane's path bar with window clamping or centered fallback, preserve target readability, separate result scrolling from fixed search/actions, and display names, distinguishing paths, sources and explicit pane intent. The first version SHALL preserve existing workspace-refresh typography/themes/icon conventions without treating the synthetic preview as approved pixel evidence.

#### Scenario: Ctrl+D opens the hotlist picker
- **WHEN** the user completes the chord bound to `hotlist.go` without a destination
- **THEN** the picker is visible on its Favorites view with search focused, lists only saved favorites, and no generic name prompt appears

#### Scenario: Recents are a separate view
- **WHEN** three favorites and seven recent folders exist and the picker opens
- **THEN** exactly the three favorites are listed, and choosing Recent lists the recent folders

#### Scenario: Add current then go
- **WHEN** the user adds the captured directory and selects its favorite
- **THEN** the stable-ID shared command navigates to that folder and no name collision can redirect it

#### Scenario: Added entry survives desktop restart
- **WHEN** the user adds the current directory, stops the desktop and restarts against the same store
- **THEN** the picker returns the same saved ID/label/target and can navigate there

Up, Down, PageUp, PageDown and, while the query is empty or Ctrl is held, Home and End SHALL move the highlight and scroll the highlighted result into view. A background refresh that keeps the same query and selection SHALL NOT change the user's scroll position. These keys and printable characters SHALL act on the search and results when a picker button has focus, except inside the actions menu, where the list keys move between its enabled actions. Escape SHALL step back once per press: close the actions menu, then clear a nonempty query, then close the picker. A failed Open's cause and recovery actions SHALL stay visible outside the scrolling results until the user retries, changes the query or selection, or resolves it; recording that failure SHALL NOT clear them.

#### Scenario: Highlight stays visible
- **WHEN** the user presses Down past the last visible result
- **THEN** the results scroll so the highlighted result is fully visible

#### Scenario: Escape clears the query before closing
- **WHEN** the picker has typed text and the user presses Escape twice
- **THEN** the first press clears the text and shows the unfiltered results, and the second closes the picker

#### Scenario: Failed open stays explained
- **WHEN** Enter opens a favorite whose folder is missing and core records the failure
- **THEN** the cause with its retry and repair actions remains visible in the picker

#### Scenario: Background results do not move Enter
- **WHEN** an update arrives after the user establishes a result selection
- **THEN** selection stays on that identity; if it disappears, activation is disabled until the user deliberately selects a replacement

### Requirement: History list overlay

The desktop shell SHALL provide a history overlay opened when
`nav.history_list` executes successfully. The overlay MUST show the active
tab's back and forward directory stacks from the history query, let the user
navigate to a chosen path, and dismiss on Escape. Workspace chords MUST NOT
reach the workspace while the history overlay owns focus.

#### Scenario: Alt+Down opens history

- **WHEN** the user completes the chord bound to `nav.history_list`
- **THEN** the history overlay is visible with the active tab's stacks

#### Scenario: Picking a history entry navigates

- **WHEN** the user confirms a path in the history overlay
- **THEN** the active tab navigates to that path and the overlay dismisses

### Requirement: Locations drive menu overlay

The desktop shell SHALL provide a locations overlay opened when `panel.drive_menu`
executes successfully. The desktop SHALL start the workspace continuous-discovery
lifecycle after its composite discovery probe is configured. The overlay MUST
render `Query::Locations` and saved connections without waiting for network
discovery, read the current cached discovery query, and compose network server and share rows with discovery status. While the overlay is open, each `LocationsChanged` invalidation SHALL
cause it to re-query that cache so late arrivals, changes, and removals appear
without closing the menu. Opening the menu MUST NOT start a synchronous discovery
command. Mounted rows SHALL keep kind-specific provider glyphs and honest capacity.
The network discovery status area SHALL show discovery or partial-error state, and
successful candidates MUST remain visible beside partial errors. A visible **Connect to server** action SHALL open the unified manual SFTP/SMB dialog without
navigating either pane.

An SFTP candidate SHALL open the unified add-network-location dialog in SFTP mode,
prefilled with instance-derived nickname, host, and port while leaving username and
password empty and saving nothing automatically. An SMB server candidate SHALL open the server share browser regardless of mounted shares. Connected share shortcuts SHALL open their mounted Location in the target pane; manual share entry SHALL open the unified dialog with that host prefilled; AFP, NFS, and Publication
Services OS-mount advisories SHALL remain informational with `Mount with OS` and MUST
run no command. An external-client advisory candidate SHALL remain informational with
`Use external client` and MUST run no command. Device-info SHALL improve the matching
row label and MUST NOT create its own row. Filtering SHALL include candidate label,
host, service identifier, and port while retaining stable server/share grouping. Escape/cancel
SHALL navigate nothing, and workspace chords MUST NOT reach the workspace while the
overlay owns focus.

#### Scenario: Alt+F1 opens locations for the left pane
- **WHEN** the user completes the chord bound to `panel.drive_menu` with `pane=left`
- **THEN** mounted and saved rows are visible and focused for the left pane without waiting for a discovery browse

#### Scenario: Manual add is visible
- **WHEN** the user opens either pane's Locations menu and activates **Connect to server**
- **THEN** the menu closes and the unified dialog opens without navigating either pane

#### Scenario: Late candidate appears in the open menu
- **WHEN** the Locations menu is open and continuous merged discovery publishes a changed snapshot containing new candidates
- **THEN** the menu re-queries discovered locations and renders those candidates without closing or reopening

#### Scenario: Disappeared candidate leaves the open menu
- **WHEN** a later changed snapshot no longer contains a candidate currently shown in the open menu
- **THEN** the menu re-queries and removes that candidate without changing mounted or saved rows

#### Scenario: Known capacity renders text and bar
- **WHEN** a location has known total and available bytes
- **THEN** its row shows the provider glyph, human-readable available/total text, and a bar filled by used divided by total

#### Scenario: Unknown capacity is not fabricated
- **WHEN** a Location has no capacity data
- **THEN** its row says space is unknown and renders no determinate used-space fill

#### Scenario: SFTP discovery prefills unified dialog
- **WHEN** the user confirms a discovered SFTP row
- **THEN** the Locations menu closes and the unified dialog opens in SFTP mode with nickname, host, and port prefilled but no username, password, or silent save

#### Scenario: Server and mounted share have separate actions
- **WHEN** an SMB server has a mounted share
- **THEN** its server row opens the share browser and the connected share shortcut opens that share in the overlay target pane

#### Scenario: Unmounted SMB opens share browser
- **WHEN** the user confirms an unmounted discovered SMB server row
- **THEN** its share browser opens with a manual-entry action that prefills setup for that host

#### Scenario: Other OS-mount advisories stay honest and inert
- **WHEN** the user confirms an AFP, NFS, or Publication Services computer row
- **THEN** its row says `Mount with OS` and performs no command

#### Scenario: External-client advisory is honest and inert
- **WHEN** the user confirms a WebDAV, secure WebDAV, or FTP row
- **THEN** its row says `Use external client` and performs no command

#### Scenario: Device info enriches without adding a row
- **WHEN** device-info metadata matches a supported service host
- **THEN** the supported service row uses the enriched label and the menu contains no standalone device-info row

#### Scenario: Partial discovery failure preserves useful rows
- **WHEN** either discovery backend returns candidates plus a browse error
- **THEN** mounted, saved, and successful discovered rows remain usable while the discovery status area reports the error

#### Scenario: Escape dismisses without navigating
- **WHEN** the locations overlay is open and the user presses Escape
- **THEN** the overlay closes and no open, connect, mount, or external command runs

### Requirement: Config UI overlay

The desktop shell SHALL carry a Config UI overlay alongside the palette, hotlist, history and
locations overlays, honouring the same contract they do: a native modal dialog, dismissal through
the shared close path, and chord suppression while it owns focus.

Chord suppression is named in one shared helper rather than an early return per overlay,
specifically so a missing entry is visible without a DOM. The Config UI SHALL be listed there like
every other overlay.

#### Scenario: The overlay is dismissable by the shared path

- **WHEN** the Config UI overlay is dismissed
- **THEN** it closes through the same dismissal path the other shell overlays use

#### Scenario: Chord suppression names the Config UI

- **WHEN** the shared chord-suppression state reports whether workspace chords must be withheld
- **THEN** an open Config UI is one of the states that withholds them

#### Scenario: Chord capture is not chord resolution

- **WHEN** the Config UI is capturing a chord for a rebind
- **THEN** the captured key event is transcribed without being fed to the chord resolver, so no
  pending-prefix state is created and no command executes

### Requirement: Unmounted discovered SMB opens assisted-mount dialog

The desktop Locations menu SHALL open the unified add-network-location dialog in SMB
mode when the user activates an unmounted discovered SMB candidate. The dialog SHALL
prefill the host, require an explicit share name, auto-query the assistance plan when
host and share are valid, and offer **Copy command** and **Open**. It MUST remain
keyboard-complete, keep errors visible without closing, and MUST NOT contain
credential inputs. **Open** SHALL run `locations.open_smb_assist` with the overlay
target pane. On a matching network Location the dialog SHALL close after the pane
navigates. On opener or missing-Location errors the dialog SHALL stay open and show
the typed reason. It MUST NOT claim the system file manager opened. Correlated SMB
rows SHALL retain immediate Location open; all other advisory kinds SHALL retain
their current inert behavior.

#### Scenario: Unmounted SMB requests an explicit share
- **WHEN** the user confirms an unmounted discovered SMB row
- **THEN** the Locations menu closes and the unified dialog selects SMB with the discovered host prefilled and an empty share field

#### Scenario: Copy uses core-owned command text
- **WHEN** a valid plan is visible and the user chooses **Copy command**
- **THEN** the exact returned command is written to the clipboard, success is announced, and no open or mount command runs

#### Scenario: Open navigates the pane on success
- **WHEN** host and share are valid and the user chooses **Open** and a matching network Location is listed
- **THEN** `locations.open_smb_assist` runs with that host, share, and the overlay pane, and the dialog closes after the pane shows that Location

#### Scenario: Open failure stays in the dialog
- **WHEN** Open hits an opener error or the share does not appear as a Location
- **THEN** the dialog remains open, presents the concrete error, and does not show a success line that the system file manager opened

#### Scenario: Clipboard or opener failure stays actionable
- **WHEN** copying is denied or the system opener refuses to start
- **THEN** the dialog remains open and presents the concrete error without losing host/share input

#### Scenario: Non-SMB advisory behavior is unchanged
- **WHEN** the user activates an AFP, NFS, Publication Services, WebDAV, secure WebDAV, or FTP row
- **THEN** the row remains informational and runs no assisted SMB command

### Requirement: Unified manual network-location dialog

The desktop SHALL provide one **Connect to server** dialog with an explicit SFTP or SMB selector. Both protocols SHALL offer Connect and open into the invoking pane and an explicit Save only action. Save this location SHALL default off and control persistence independently of a generated editable name; startup connection SHALL require saving. SFTP SHALL preserve keychain/password and typed host-key verification. SMB SHALL keep credentials OS-owned and offer share browsing/manual entry. Required visible fields SHALL be validated before dispatch. Switching type SHALL dispatch nothing and preserve protocol drafts. Port and Starting folder SHALL be available under Advanced; OS command details SHALL be secondary.

The dialog SHALL automatically parse explicit pasted `sftp://`, `smb://`, and UNC input into the visible
fields and select the matching type. Parsed values MUST remain editable. Input with an
unsupported scheme, missing host, invalid port, invalid encoding, extra SMB path
segments, or a URL password SHALL show an inline error and MUST dispatch nothing.

#### Scenario: Manual SFTP save uses existing persistence
- **WHEN** the user fills all required SFTP fields and chooses **Save only**
- **THEN** `connections.save` receives the visible secret-free fields and the saved connection becomes available through `Query::Connections`

#### Scenario: Manual SMB Open uses core Open sequence
- **WHEN** the user fills host and share in SMB mode and chooses **Connect and open**
- **THEN** `locations.open_smb_assist` receives that host/share and the invoking pane, with no Preview action required

#### Scenario: Explicitly saved SMB connection
- **WHEN** the user selects Save this location and fills a valid SMB endpoint and name
- **THEN** the action persists the non-secret SMB fields, with startup preference only when selected; an unsaved Connect and open creates no shortcut

#### Scenario: SFTP URL fills visible fields
- **WHEN** the user applies `sftp://alice@files.example:2222/srv/data`
- **THEN** SFTP is selected and username, host, port, and remote root are visibly editable before any save

#### Scenario: SMB and UNC input fill visible fields
- **WHEN** the user applies `smb://nas.local/Team%20Files` or `\\nas.local\Team Files`
- **THEN** SMB is selected and host/share are visibly editable before any open

#### Scenario: Secret-bearing URL is refused
- **WHEN** the user applies a URL containing a password
- **THEN** the dialog reports that passwords are not accepted in addresses and saves or opens nothing

#### Scenario: Type selector is keyboard complete
- **WHEN** focus is inside the dialog and the user operates its native controls with the keyboard
- **THEN** type selection, field entry, validation, primary actions, and close are reachable without workspace chords executing

### Requirement: Favorites have visible and pane-specific GUI entrances
The desktop SHALL expose a labeled Favorites toolbar button beside Locations, an accessible star-and-chevron entrance in each pane's path bar and folder/current-path Add to favorites context actions. The Locations menu SHALL omit the duplicate Favorites link. All entrances SHALL reuse the same picker and shared gateway. Toolbar/keyboard entrances SHALL capture the active pane; pane buttons and context actions SHALL capture their explicitly addressed pane/folder even when inactive. The star entrance SHALL always open the list, never silently toggle saving. Current-folder saved state SHALL offer explicit Edit. Command discovery and Keyboard Help SHALL include favorites/bookmarks/hotlist wording and live bindings.

#### Scenario: Mouse opens the intended inactive pane
- **WHEN** the user clicks Favorites in the right pane while the left pane is active
- **THEN** the picker names the right pane and selecting a folder opens the captured right target

#### Scenario: Saved folder does not change entrance behavior
- **WHEN** the current folder is already a favorite and its pane star is clicked
- **THEN** the picker opens and no favorite is added or removed

### Requirement: Picker actions support explicit destination modes
Enter, a single result click and Open SHALL activate the selected folder in the captured invoking tab. Visible actions SHALL also support new tab, other captured pane, new tab in other pane, existing-tab switching where available, and Copy path. Other-pane actions SHALL preserve source focus/selection. Open tabs results SHALL label their switch action and pane. Repeated activation during a pending action SHALL produce only one intent. Already-current navigation SHALL retain pane state.

#### Scenario: Mouse-only other-pane opening
- **WHEN** a selected favorite is opened using Open → Other pane
- **THEN** the other target changes and the source folder, selection and focus remain unchanged

#### Scenario: Tab result is visibly different
- **WHEN** an Open tabs result points into the right pane
- **THEN** it states that Enter switches to that exact right-pane tab instead of navigating the invoking tab

### Requirement: Favorites management is separate and preserves drafts
Add current SHALL use the captured folder, reveal duplicates by typed target and show persisted success with Edit/Undo. Manage favorites SHALL provide searchable ID-addressed label/path/group/alias/quick-key editing, Add path, keyboard and pointer reorder, group administration and Remove favorite with Undo. Opening the manager from the picker SHALL replace the picker rather than stack over it; closing the manager SHALL return to the picker, or to the pane when the manager was opened directly. The editor SHALL show Name, Path, Group and Quick key first and keep Kind, Target type, Folder type, View preset and Reload under a collapsed Advanced section (open when the favorite already uses a dynamic or saved-connection target), with Save, Cancel edits, Move and Remove in a fixed footer. The picker's row menu SHALL offer Edit favorite…, Rename… (F2, opening the manager with Name focused) and Remove favorite… (Delete when the search caret is at the end of its text) for a saved favorite; Remove SHALL ask for confirmation and offer Undo. Name/group edits and removal SHALL never mutate disk folders. Editing SHALL use explicit Save/Cancel, preserve drafts across resize/error and protect dirty drafts before switching entries or closing. Validation, load/save/conflict/limit errors SHALL be associated with their action/field. An unreadable store SHALL not be presented as an empty collection or overwritten as one.

#### Scenario: Same label remains safe
- **WHEN** the user saves two different folders named `src`
- **THEN** both appear with distinguishing parents and independent editable identities

#### Scenario: Failed save keeps the draft
- **WHEN** saving an edit fails or conflicts with an external revision
- **THEN** prior saved entries and the current draft remain, the cause/retry path is visible and no Saved feedback appears

#### Scenario: Remove is reversible metadata work
- **WHEN** a favorite is removed and immediately undone against the expected revision
- **THEN** the same record/order is restored and its actual folder was never deleted

### Requirement: Picker recovery and focus remain truthful
Empty, one-entry, large-list, no-match, loading, store failure, missing local folder, disconnected remote, forgotten connection and stale-target states SHALL expose cause-appropriate actions while preserving usable query/data. Local navigation failure SHALL keep the prior pane and picker available. Remote connection/trust/sign-in/cancel/recovery SHALL reuse the shared workflow and retain deep folder and captured intent; typing SHALL not connect. Native combobox/listbox semantics, screen-reader selected target announcement, IME/text editing, focus confinement/restoration and nested Escape ownership SHALL be preserved. Outside click SHALL dismiss without activating a background file. Tab SHALL accept an offered path completion only when applicable and otherwise traverse controls normally.

#### Scenario: Disconnected favorite prompts only on Open
- **WHEN** a disconnected remote appears in search and is then explicitly opened
- **THEN** search performs no connection work and Open enters the shared connection flow for that saved deep folder

#### Scenario: Escape preserves file work
- **WHEN** Escape closes a nested Open/recovery surface and then the picker
- **THEN** no hidden workspace command runs and focus returns to the invoking control or pane

#### Scenario: Store failure is not first-run emptiness
- **WHEN** the hotlist store fails to load
- **THEN** the picker shows the diagnostic and recovery, preserves any last valid records and cannot overwrite it through an empty-list Add path

### Requirement: Favorites redesign has native and visual acceptance
The desktop SHALL prove real entry/gateway/pane wiring and persisted effects through the existing native harness, alongside CLI proof of shared behavior. Visual acceptance SHALL cover Daylight/Night, System/neutral Dark compatibility, 1280×800 and 1024×768, 25/50/75 percent pane splits, existing density/icon settings, high DPI/enlarged UI, keyboard and screen-reader behavior and reduced motion. Search/results/actions/full paths SHALL remain reachable without horizontal overflow. Captures SHALL document provenance and comparison; synthetic browser checks SHALL not count as native e2e or final approved goldens.

#### Scenario: Native picker preserves selection
- **WHEN** the native fixture opens a favorite into the other pane from each visible entrance and the keyboard
- **THEN** exact destination listings and unchanged source selection are asserted, not only a success string

#### Scenario: Narrow layout remains usable
- **WHEN** the picker and manager run at narrow splits with enlarged UI
- **THEN** search, selected identity, full-path access and action controls remain reachable and bounded

### Requirement: The picker offers Copy and Move selection here for folder results
The Favorites & folders picker's Open menu SHALL offer Copy selection here… and Move selection here… for every folder result: favorites, recents, open-tab folders and explicit paths. Each action SHALL name its source pane. It SHALL act on the invoking pane's chosen set, recorded when the action is chosen, with the result resolved as a destination.

An action SHALL be shown disabled, with its reason, when:
- the chosen set is empty or cannot be transferred; or
- the destination is unavailable.

For a remote favorite that is not connected, the reason SHALL say that the favorite must be opened first, for example in the other pane.

Choosing an enabled action SHALL open the transfer request above the picker with the picker's query and selection kept. Cancelling the request SHALL return focus to the picker with its query and selected result unchanged. Confirming SHALL close both surfaces and return focus to the invoking pane. A refused capture SHALL keep the picker open and show the reason.

#### Scenario: Keyboard journey to a copy destination
- **WHEN** the user selects files in the left pane, presses Ctrl+D, types `archive`, and chooses Copy selection here on favorite Archive
- **THEN** the transfer request opens prefilled with Archive's path, names the left pane as the source, and no job exists

#### Scenario: Cancelling returns to the picker
- **WHEN** a transfer request opened from the picker is cancelled
- **THEN** the picker is shown again with the same query and selected result, and no job exists

#### Scenario: Disabled action explains itself
- **WHEN** the highlighted favorite is a remote whose connection is not mounted
- **THEN** Copy selection here is disabled with a reason saying to open the favorite first, and no connection attempt starts

#### Scenario: Other-pane source is honored
- **WHEN** the picker was opened from the right pane's Favorites entrance while the left pane is active
- **THEN** Copy selection here records the right pane's chosen set and the request names the right pane

### Requirement: The toolbar Favorites control accepts drops through a spring-loaded menu
During a drag that started in Quickthorn or in another application, the toolbar Favorites control SHALL be a drop target that shows feedback that holding opens the favorites.

After 600 ms of continuous hover, a drop menu SHALL open anchored to the control and clamped to the window. The 600 ms SHALL be measured as elapsed time, not counted in motion events. The menu SHALL list:
- favorites in saved order, with one-level groups as non-droppable section headings;
- each entry's label, distinguishing path and availability;
- bounded pages of 50, loaded as the list auto-scrolls when the pointer rests within 24 px of its top or bottom edge.

Hovering an available entry SHALL show the feedback a drop would produce: Copy to label… or Move to label…. The ellipsis signals that a confirmation follows. An unavailable entry SHALL refuse the drop and show its reason.

The menu SHALL close:
- 400 ms after the pointer leaves both the control and the menu;
- immediately on drop, drag end, cancellation or a drag error.

Opening and scrolling the menu SHALL perform no listing, metadata or network I/O. Hovering SHALL NOT navigate any pane or open any folder. An empty collection SHALL show that no favorites exist yet and that dropping one folder on Favorites saves it.

During the mandatory 600 ms continuous control hover, the shell MAY privately prepare one cache-only page of 50 favorites. It SHALL publish no menu, rows or entry feedback before the spring fires. Leaving before opening or replacing the gesture SHALL discard that preparation; reentry SHALL start a new full dwell and fresh observation. A slow preparation SHALL use the ordinary loading state after the spring without duplicating its query. The prepared availability is advisory at query time; actual drop SHALL resolve the current stable favorite ID and validate before writing.

#### Scenario: A held hover opens the menu
- **WHEN** a drag rests over the toolbar Favorites control for 600 ms without moving
- **THEN** the drop menu opens listing favorites in saved order with group sections

#### Scenario: A passing drag does not open the menu
- **WHEN** a drag crosses the control and leaves it in less than 600 ms
- **THEN** no drop menu opens and no feedback remains

#### Scenario: Feedback names the pending confirmation
- **WHEN** the pointer hovers favorite Archive in the drop menu with Shift held during a drag that started in Quickthorn
- **THEN** the feedback reads Move to Archive… and a drop there opens a Move transfer request

#### Scenario: Unavailable entries refuse the drop
- **WHEN** a drop lands on a favorite whose saved connection is not mounted
- **THEN** no transfer request opens, no connection attempt starts, and the reason is shown

#### Scenario: Every terminal path closes the menu
- **WHEN** a drag over the open drop menu is dropped, cancelled with Escape, ends outside the window or fails
- **THEN** the menu and all drop feedback are removed

### Requirement: Dropping one folder on the Favorites control offers to save it
A drop on the Favorites control itself, not on a menu entry, SHALL offer to save the dropped folder when exactly one folder was dropped. The offer SHALL:
- name the folder;
- place focus on Save;
- save through the ordinary favorite Add path, including its remote save-connection flow; and
- show saved feedback with Edit and Undo only after persistence succeeds.

An already-saved folder SHALL reveal its existing favorite rather than add a duplicate. Cancelling SHALL leave the store unchanged. Dropping files, several items, or a location that cannot be saved SHALL show no save offer. Instead the user SHALL be told to drop on a favorite to copy, or to drop a single folder to save it.

#### Scenario: One dropped folder is offered and saved
- **WHEN** a single folder row dragged from a Quickthorn pane is dropped on the Favorites control and the user presses Enter
- **THEN** the folder is saved as a favorite, the saved feedback appears after persistence, and a restarted desktop lists it

#### Scenario: Files are not saved
- **WHEN** two files are dropped on the Favorites control
- **THEN** no save offer appears, the store is unchanged, and the drop-target guidance is shown

#### Scenario: Cancelling the offer changes nothing
- **WHEN** the save offer for a dropped folder is cancelled
- **THEN** no favorite is added and the store revision is unchanged

### Requirement: Favorites as destinations has native and visual acceptance
Native acceptance SHALL run on the existing Linux real-webview harness with real XTest input, and each flow SHALL assert its domain outcome:
- choosing a suggestion in the destination field and then confirming;
- Enter confirming literal text without substitution;
- picker Copy and Move selection here, including cancellation returning to the picker;
- a Quickthorn-origin drag held over the control, then dropped on an entry, then confirmed;
- an external drop from the harness's foreign drag source, followed by both confirmation and cancellation;
- the dropped-folder save offer, followed by a restart.

The domain outcomes to assert are destination bytes, source presence or absence, the queue's job count and the persisted favorites. DOM-only assertions SHALL NOT satisfy these claims. Native drag on Windows and macOS SHALL be recorded as manually verified or unverified, with the platform named. It SHALL NOT be claimed as automated. New surfaces SHALL be captured in Daylight and Night at 1280×800 and 1024×768 before any golden is created.

#### Scenario: Native drop then confirm lands bytes
- **WHEN** the harness holds a native drag over the Favorites control, drops on a favorite entry and confirms the request
- **THEN** the favorite's folder contains the source bytes, the source remains for a copy, and exactly one job completed

#### Scenario: Cancelled external drop leaves everything intact
- **WHEN** the harness drops external files on a favorite and cancels the request
- **THEN** the foreign source still has its files, the destination is unchanged and no job exists

### Requirement: The Favorites quick menu is a compact accessible menu
The desktop SHALL render the core quick-menu view as a menu anchored under the invoking toolbar chevron, or under the active pane's header when invoked by command or chord. It SHALL be clamped inside the viewport, between 16rem and 28rem wide, and scroll internally when taller than the available height.

Semantics: the menu SHALL use `role="menu"`. Each section SHALL be a `role="group"` named by its section title, with separators between sections. Rows SHALL be single-line menu items showing the label, a truncated secondary path, the slot digit (exposed as `aria-keyshortcuts`) and any live favorite chord. The full target SHALL be available as the accessible description and tooltip. The captured tab's current folder, if it is a displayed favorite, SHALL carry `aria-current`.

Keyboard: the menu SHALL support ArrowUp/ArrowDown with wrap, Home/End, and Enter/Space to activate. Digits 1–9 SHALL activate slotted favorites. Other printable characters SHALL move focus to the next item whose label starts with that character and SHALL never activate. Escape SHALL close the menu and restore focus to its invoker. Tab SHALL close it and continue normal focus order. A pointer press outside SHALL close it without activating anything behind it.

Activation: Enter or a click SHALL open the destination in the captured tab and focus that pane. The picker-scoped new-tab and other-pane bindings from 8b SHALL apply with the same semantics. More… SHALL open the full picker for the same captured pane on the Favorites view with an empty query.

Lifecycle: while the menu is open, workspace chords SHALL NOT execute. The menu SHALL NOT change under the pointer when a background update arrives. An activation whose favorite has disappeared SHALL show the typed error inline and keep the menu open.

States: an empty store SHALL show a disabled "No favorites yet" item and More…. An unavailable store SHALL show a disabled diagnostic item and More…. The menu SHALL NOT list recent or suggested folders.

#### Scenario: Mouse user opens a favorite in two clicks
- **WHEN** the user clicks the Favorites chevron and then a favorite row
- **THEN** the captured pane navigates to that favorite, the menu closes and focus is in that pane

#### Scenario: Digit opens a slotted favorite beyond the cap
- **WHEN** the menu is open and the user presses 3, which is assigned to favorite 30
- **THEN** favorite 30 opens in the captured tab although its row was not displayed

#### Scenario: Letters only move focus
- **WHEN** the menu is open and the user presses `d`
- **THEN** focus moves to the next item whose label starts with `d` and nothing is activated

#### Scenario: More opens the picker for the same pane
- **WHEN** the menu was opened while the left pane was active and the user chooses More…
- **THEN** the full picker opens for the left pane on the Favorites view with an empty search

#### Scenario: Escape restores focus
- **WHEN** the menu was opened from the chevron and the user presses Escape
- **THEN** the menu closes, focus returns to the chevron and no workspace command ran

### Requirement: The favorites manager assigns a per-favorite keyboard shortcut
8b's favorites manager SHALL offer a Keyboard shortcut field for each saved favorite. The field is separate from the Quick key slot, and the manager SHALL explain the difference: a quick key works inside the Favorites menus and picker, while a shortcut works anywhere in the workspace.

Capturing a chord SHALL follow the Settings keymap capture rule: one chord, and Escape disarms. The captured chord SHALL show core's binding preview and require explicit confirmation when it displaces a binding or warns. Confirming SHALL dispatch the rebind with the favorite's ID; Remove shortcut SHALL reset that chord.

The shortcut SHALL persist immediately and independently of the favorite's Save/Cancel draft, and SHALL be disabled for a favorite that has not yet been saved. Keymap write failures SHALL be shown on the field without discarding the favorite draft.

When a favorite that has bound chords is removed, the removal feedback SHALL name those chords and state that they will not work until the removal is undone or the chords are reassigned.

#### Scenario: Assigning a shortcut with a displacement
- **WHEN** the user captures `Ctrl+F` for favorite `Quickthorn` in the manager
- **THEN** the field shows that quick filter would be displaced in desktop and terminal keymaps and writes nothing until the user confirms

#### Scenario: Shortcut and draft are independent
- **WHEN** a favorite has an unsaved label edit and the user assigns a shortcut, then cancels the draft
- **THEN** the shortcut remains bound to the favorite's ID and the label edit is discarded

#### Scenario: Removal names the affected chord
- **WHEN** a favorite with `Alt+Shift+H` is removed
- **THEN** the removal feedback names `Alt+Shift+H` alongside Undo

### Requirement: The Favorites picker presents places explicitly
Picker rows for pairs SHALL be one line showing the label and both targets, left first, and SHALL appear in their saved place among folder favorites. The detail line of a selected pair SHALL show both full targets with their Left and Right side labels and each side's preset summary. When a pair row is selected, Enter, a single click and Open SHALL run the default new-tabs activation. The Open menu SHALL also offer Open in current tabs and Open swapped. Each action SHALL name which pane receives which target before it runs.

The detail line of a selected single-folder favorite with a preset SHALL show a concise summary, for example the sort column and direction, the filter, hidden files and Newest file.

Group headings SHALL offer Open as tabs with the eligible count, and the Open menu of any favorite in a group SHALL offer the same action by group name. When more than 16 entries are eligible, the action SHALL first ask for confirmation, stating that the first 16 of the eligible count will open.

A menu beside Add current folder SHALL offer Add both panes as pair, capturing both panes' active folders at invocation.

Accessible names SHALL announce the record kind, both sides and targets, and the preset summary. No new global chord SHALL be added.

#### Scenario: Pair row states both destinations
- **WHEN** a pair appears in the picker opened from the right pane
- **THEN** its detail line, accessible name and Open menu state which folder opens in the left pane and which in the right, independent of the invoking pane

#### Scenario: Oversized group asks first
- **WHEN** Open group as tabs is chosen for a group with 23 eligible entries
- **THEN** a confirmation states that the first 16 of 23 will open, and cancelling creates no tab

### Requirement: The manager edits pairs and presets with draft protection
The Favorites manager SHALL let the user choose Folder or Pair when adding. It SHALL edit a pair's left and right targets, including an explicit Swap sides edit that changes the stored record. Each target SHALL have a View preset section with these fields:
- Sort: Keep, or a column with a direction
- Filter text
- Hidden files: Keep, Show or Hide
- Cursor: Keep or Newest file

The manager SHALL keep the existing explicit Save and Cancel, dirty-draft protection, revision conflicts and field-local validation. A failed save SHALL keep the draft. The first save that needs a v3 store SHALL succeed like any other save, and user documentation SHALL describe its downgrade consequence.

#### Scenario: Preset edit survives restart
- **WHEN** the user adds a Newest file preset in the manager, saves, and restarts the desktop against the same store
- **THEN** the favorite shows the same preset, and opening it lands on the newest file

#### Scenario: Invalid filter stays in the draft
- **WHEN** a preset filter containing a control character is saved
- **THEN** the filter field shows the typed error, the draft is kept, and no Saved feedback appears

### Requirement: Place outcomes and Undo open are visible and truthful
After a pair or group activation, the desktop SHALL show feedback that names each side or entry that failed, was skipped, is pending connection, or was reused, and SHALL offer Undo open while a receipt exists. A synchronous pair failure SHALL keep the picker open with its query and name the failing side for repair. Remote sides SHALL use the shared connection and recovery surfaces. Undo open feedback SHALL name tabs left in place because they changed.

The native desktop harness SHALL prove pair, group and preset activation. It SHALL assert destination listings, tab strips, sort and filter chrome, cursor and unchanged source selections, and not only feedback text.

#### Scenario: Partial group feedback offers Undo
- **WHEN** a group opens with one missing entry
- **THEN** feedback names the missing entry and its cause, the other tabs are open, and Undo open closes exactly those tabs

#### Scenario: Native acceptance asserts domain state
- **WHEN** the native fixture activates a pair from the toolbar and from the keyboard
- **THEN** it asserts each pane's active tab path, its listing and the unchanged prior tabs and selections

### Requirement: The picker shows alias paths before opening them
When core classifies the picker's entry text as an alias path, the Favorites & folders picker SHALL show one Open path result in place of search results. The result SHALL name the favorite's label, the typed alias path and the resolved destination, including the saved connection's name for a remote target. It SHALL be activatable through every 8b destination mode. Bounded alias completions SHALL be listed while the alias is incomplete. Tab SHALL accept the highlighted completion. Typed errors SHALL appear inline with their suggestions and the `./@name` hint, and the query SHALL be kept. Typing SHALL NOT connect or navigate. A stale resolution at Enter SHALL show the new destination and SHALL wait for another deliberate activation. The picker SHALL render core's classification and SHALL NOT parse `@` in the frontend.

#### Scenario: Open an alias sub-path in the other pane
- **WHEN** the user types `@proj/src` and chooses Open → Other pane
- **THEN** the other pane lists the resolved `src` folder, and the source pane's folder, selection and focus are unchanged

#### Scenario: Switch an alias path to an existing inactive tab
- **WHEN** a resolved alias path or selected native child matches an inactive folder tab and the user chooses Open → Switch to existing tab
- **THEN** the picker submits core's exact matching pane, tab ID and route generation with the displayed alias expectation, and core switches to that tab without creating a tab or reconstructing the target from display text; default Enter and the other four open modes retain their meanings

#### Scenario: Stale alias switch uses only current target tab matches
- **WHEN** an alias switch to target A is refused after the alias changes to B
- **THEN** the picker displays B and waits for another deliberate action; Switch and Retry use only B's typed tab observations, and no switch is submitted if B has no matching tab

#### Scenario: Literal @ folder through the escape
- **WHEN** the user types `./@types` in a pane whose folder contains `@types`
- **THEN** the picker offers 8b's ordinary Open path result for that relative folder and no alias result

### Requirement: `@` can be typed on every keyboard layout
Picker, transfer destination and Find root fields SHALL accept `@` and other printable characters produced through AltGr, dead keys or an IME as text. This SHALL hold where the platform reports AltGr as Ctrl+Alt. A composed character SHALL NOT resolve or execute a workspace chord, and composition SHALL NOT submit the field.

#### Scenario: AltGr produces @ on a Slovenian layout
- **WHEN** the user presses AltGr+V with a Slovenian layout on Windows in the picker's field
- **THEN** `@` is inserted, alias completion starts, and no Ctrl+Alt+V command runs

### Requirement: Find root shows its resolved alias
The desktop Find "Search in" field SHALL show the resolved root of an alias path before a search starts. It SHALL report typed alias errors next to the field without starting or replacing a search. For a remote alias it SHALL state that the connection is not open, without connecting.

#### Scenario: Unknown alias does not replace results
- **WHEN** a search has results and the user starts another with root `@nosuch`
- **THEN** the field shows the unknown-alias error, and the earlier search session and results remain

### Requirement: Alias paths have native desktop acceptance
Native desktop acceptance SHALL drive alias entry, completion, open in the current pane, open in a new tab, open in the other pane, the `./@name` escape, unknown-alias errors and a stale resolution through the real gateway. It SHALL assert the destination listings and unchanged source selection, not only the displayed text. Keyboard-layout entry of `@` SHALL be checked natively on Windows and recorded with its platform coverage.

#### Scenario: Native alias navigation asserts state
- **WHEN** the native fixture opens `@proj/src` from the picker and the toolbar entrance
- **THEN** the exact destination listing is asserted, and a later fresh desktop resolves the same alias identically

### Requirement: Suggested rows offer Forget, Never suggest and Add to favorites
Suggested rows SHALL offer "Forget suggestion", "Never suggest this folder" and "Add to favorites" through the picker's per-row action menu, reachable by pointer and by the keyboard menu key or Shift+F10. These actions SHALL be picker-scoped and SHALL reserve no global chord; Shift+Delete SHALL NOT be used. Forget SHALL remove the row after a successful outcome, show a transient confirmation, and follow the existing rule that a removed selection disables Enter until the user deliberately selects again. "Add to favorites" SHALL save that explicit folder through the shared favorites command, after which the row appears as a favorite rather than as Suggested. Failures SHALL be shown on the row without removing it. When activation of a Suggested-only folder fails because it is missing, the failure state SHALL offer Forget.

#### Scenario: Keyboard forget keeps Enter safe
- **WHEN** the user opens a Suggested row's action menu with the keyboard and chooses Forget suggestion
- **THEN** the row disappears, the confirmation is announced, and Enter does nothing until another row is deliberately selected

#### Scenario: Promote to favorite
- **WHEN** Add to favorites is chosen on a Suggested row
- **THEN** a favorite for that exact folder is saved, the row appears as a favorite at the end of the saved order, and it is no longer shown in Suggested

#### Scenario: Forget failure keeps the row
- **WHEN** Forget returns a busy or I/O error
- **THEN** the row remains, the error is shown on it, and no success confirmation appears

### Requirement: The picker shows dynamic favorites and their resolved paths
The Favorites & folders picker SHALL show a dynamic favorite with its label, its canonical template (tokens visually distinct from literal text) and an accessible "Dynamic" marker, without resolving it while opening or searching. For the highlighted no-I/O favorite, the detail area SHALL show the resolved path from a no-I/O resolve request. For a file-system favorite, the detail SHALL offer Show target, a keyboard and pointer action, and SHALL show the resolved path only after it is used. Pending, slow and stalled resolution SHALL show a cancellable state. Moving the selection or closing the picker SHALL cancel it. Enter SHALL send the displayed resolved destination as the expected destination. On resolution changed, the picker SHALL update the detail, keep the selection, and require another activation. Typed errors SHALL appear in the detail with cause-specific actions: Edit favorite for template and variable errors, Create folder… for creatable missing folders, and Retry after cancellation. The pane and query SHALL be preserved. Copy path SHALL copy the resolved path when one is displayed and SHALL otherwise be labeled Copy template.

#### Scenario: Date favorite shows where it goes
- **WHEN** the user highlights a `{documents}/Reports/{yyyy}/{mm}` favorite
- **THEN** the detail shows the concrete resolved path before Enter, and Enter opens exactly that folder

#### Scenario: Newest-child favorite waits for Show target
- **WHEN** the picker opens with a `{newest:release-*}` favorite as the first result
- **THEN** no listing starts, the detail offers Show target, and using Show target displays the chosen folder

#### Scenario: Error keeps the picker usable
- **WHEN** Enter on a dynamic favorite returns undefined variable
- **THEN** the detail names the variable with Edit favorite, the query and selection are kept and the pane is unchanged

### Requirement: Missing templated folders use the New folder confirmation
Create folder… on a creatable missing-folder result SHALL open the normal New folder prompt in a create-missing form. The form SHALL show the full path, the existing parent, and each folder to be created. Confirming SHALL dispatch the confirmed create-missing-folder command. Cancelling SHALL create nothing. Progress, failures and Undo SHALL appear through the normal operation surfaces. The captured pane SHALL open the created folder only after the final segment succeeds. Non-creatable results SHALL NOT offer Create folder….

#### Scenario: Confirm creates and opens
- **WHEN** the user confirms Create folder for missing `2027/01`
- **THEN** both folders appear through normal New folder operations and the captured pane opens the new folder

#### Scenario: Cancel creates nothing
- **WHEN** the user cancels the create-missing prompt
- **THEN** no folder is created and the picker returns to the missing-folder detail

### Requirement: The favorites manager edits dynamic targets
The favorites manager SHALL offer a Folder or Dynamic target type for local and saved-connection targets. The Dynamic type SHALL provide token help listing the exact token set and placement rules. It SHALL show the native-variable conversion with an explicit keep-literal choice and a live preview for no-I/O drafts. It SHALL offer Show target for file-system drafts and show typed validation errors at their position in the template. It SHALL warn, without blocking Save, when a variable is undefined on this machine. For remote targets it SHALL reject local-only tokens. Saving SHALL follow the manager's explicit Save/Cancel and draft protection.

#### Scenario: Native variable conversion is visible
- **WHEN** the user types `%USERPROFILE%\Projects` in a Dynamic target on Windows
- **THEN** the editor shows `{env:USERPROFILE}\Projects` and its preview before Save, with a keep-literal choice

#### Scenario: Invalid token is shown at its position
- **WHEN** the user types `{YYYY}`
- **THEN** Save is unavailable and the field marks that token with the suggestion `{yyyy}`

### Requirement: Project section has native acceptance
The desktop SHALL prove the Project section through the existing native harness against a fixture project: discovery after navigation, search, every Open mode, Add to favorites, invalid-file warning, link refusal and the disabled setting, asserting domain state rather than printed success. Visual acceptance SHALL cover the Project section in Daylight and Night at 1280×800 and 1024×768 with the same bounds as the favorites picker.

#### Scenario: Native project navigation
- **WHEN** the native fixture opens a project place from the picker into the other pane
- **THEN** the other pane lists the target folder and the source pane's folder, selection and focus are asserted unchanged

### Requirement: Favorites show recorded health without probing
The picker and the manager SHALL present each favorite's recorded health from the shared observation. When the latest outcome was a failure, a picker row SHALL show a short warning naming the cause, for example "Not found", and the selected row's detail line and the manager SHALL show the cause and day, for example "Couldn't open · Folder not found · 2 days ago". Otherwise the detail line and the manager SHALL show "Opened today" or the relative last-success day, picker rows SHALL show nothing, and nothing SHALL be shown when no outcome is recorded. Health SHALL be worded as a past observation, never as a live status. It SHALL NOT rely on color alone, and it SHALL be included in each row's accessible description. The manager SHALL also show the identity status: "Follows renames and moves on this volume", or the unsupported reason, or that it will be recorded on the next successful open, or that it does not apply to remote favorites. Opening the picker or the manager SHALL NOT trigger identity, file-system or network calls.

#### Scenario: Failed favorite shows its recorded cause
- **WHEN** the picker opens and a favorite's latest recorded outcome is a not-found failure from yesterday
- **THEN** its row carries a "Not found" warning, its accessible description and, when selected, the detail line state that it could not be opened yesterday because the folder was not found, and no file-system call was made

#### Scenario: Unsupported volume is explained in the manager
- **WHEN** the manager shows a favorite on a FAT-family volume
- **THEN** the favorite's details state that it cannot follow renames or moves on that file system

### Requirement: Relocation is confirmed in the picker after an explicit open
When an explicit open returns a relocation offer, the picker SHALL keep its query. When the open came from outside the picker, such as an assigned binding, the desktop SHALL open the picker for the captured pane with that favorite selected. The picker SHALL show "Moved to <full candidate path> — update favorite?" with Update and open as the primary action, plus Open once and Cancel, and it SHALL keep the existing Edit path and Remove favorite repair actions available. Each action SHALL be reachable by keyboard and pointer. Escape SHALL cancel without changes and return focus to the originating row. After Update and open succeeds, the desktop SHALL show persisted feedback with Undo. Stale-offer, conflict, in-trash, ambiguous, not-found (with any limited coverage), volume and timeout outcomes SHALL each show their own message, and none of them SHALL offer an update.

#### Scenario: Keyboard relocation
- **WHEN** the user presses Enter on a favorite whose folder was renamed and then activates Update and open
- **THEN** the captured target shows the renamed folder, the favorite's path is updated, and Undo is offered

#### Scenario: Escape declines relocation
- **WHEN** the relocation prompt is showing and the user presses Escape
- **THEN** the prompt closes, the favorite and panes are unchanged, and focus returns to the favorite's row

#### Scenario: Trash result offers no update
- **WHEN** an explicit open finds the favorite's folder in the Recycle Bin
- **THEN** the picker says that the folder is in the Recycle Bin and offers no Update action

### Requirement: Favorites manager offers an import and export wizard
The desktop favorites manager SHALL provide Import… and Export… actions. Import SHALL let the user choose a source. Explorer Quick Access SHALL appear only on Windows. File sources SHALL take a path field with bounded local path completion and a "Use selected file" action that takes the file under the active pane's cursor or selection. Default configuration locations for the chosen source MAY be suggested only when the user opens that source, and SHALL NOT be read before the user confirms. The wizard SHALL ask for an encoding or variable values only when the preview reports them as needed. It SHALL show the preview through bounded windows, grouped by status, with counts, proposed group, label, target, quick-key slot and notes per candidate. Checkboxes SHALL exist only for selectable candidates. Import SHALL apply the current selection against the preview's store revision. Success SHALL show the number of favorites imported, with Undo. A revision conflict SHALL recompute the preview and keep the user's selections for candidates that are still selectable. Export SHALL let the user choose a format and destination path, and SHALL confirm before overwriting an existing file. After export it SHALL show what was dropped. Wizard errors SHALL appear next to their field or action and SHALL keep the user's inputs. Workspace chords SHALL NOT run behind the wizard, and Escape SHALL close it and return focus to the manager.

#### Scenario: Total Commander import with Undo
- **WHEN** the user imports a TC `wincmd.ini` fixture, deselects one new candidate and confirms
- **THEN** the manager lists the imported favorites in source order under their flattened groups, the deselected folder is absent, and Undo removes every imported favorite

#### Scenario: Explorer candidates start unselected
- **WHEN** the Explorer Quick Access source is previewed on Windows
- **THEN** every candidate shows that Windows does not report its pin state and none is selected until the user selects it

#### Scenario: Conflict keeps the user's choices
- **WHEN** another process changes favorites between preview and Import
- **THEN** the wizard reports the change, shows a recomputed preview with earlier selections kept where still valid, and imports nothing until the user confirms again

### Requirement: Consistent file operation dialogs
The desktop SHALL show file operation argument prompts as centered modal dialogs above the workspace. They SHALL share a heading, legible controls, visible keyboard focus and grouped actions with transfer and delete dialogs. Running operations SHALL remain in the activity area.

#### Scenario: Preserve the listing
- **WHEN** a user opens a new file, folder, archive, link, attribute, split, combine or pattern prompt
- **THEN** the listings retain their dimensions and Escape cancels the prompt without dispatching the operation

#### Scenario: Review the output
- **WHEN** a user edits an archive name, changes its format or edits a single link name
- **THEN** the preview reflects the resulting name in the destination folder
- **AND** the source selection or link target stays distinguishable from the output

#### Scenario: Pack the active row with an existing destination
- **WHEN** no item is marked in the source pane and the other pane contains the proposed archive name
- **THEN** the active row supplies the source and both Enter and Create archive remain available
- **AND** the queue asks before replacing the existing archive

#### Scenario: Inspect options on a short screen
- **WHEN** the user reveals archive options on a short screen
- **THEN** the controls and confirmation remain reachable by keyboard without horizontal scrolling

### Requirement: Favorites are listed one line each under their groups
The picker's Favorites view SHALL render core's outline: ungrouped favorites first, then each group under a heading with its name and entry count. Every result in every view SHALL be a single line at the 28-pixel base row height, scaled with the UI, with aligned name and path columns. The path SHALL be shortened from the front so that the folder's nearest parents stay visible. At the end of the row the picker SHALL show only the alias, the assigned quick key and a warning when they exist; while text is typed it SHALL also show a favorite's group name. Rows SHALL NOT show Favorite, Recent or open-tab labels, except that a result under Not in favorites SHALL carry one label saying where it comes from and an Open tabs result SHALL name its pane.

The detail line SHALL show the selected result's full path and, where they apply, its open tab, preset and last-opened information. The dialog SHALL be only as tall as its results need, up to its existing maximum. Transfer-destination suggestions SHALL keep their existing rows.

#### Scenario: Three favorites make a small dialog
- **WHEN** the picker opens with three ungrouped favorites
- **THEN** it shows three one-line rows without headings, recents or blank filler rows

#### Scenario: Same-named folders can be told apart
- **WHEN** two favorites named `src` point into `client-a` and `client-b` and their paths are too long for the row
- **THEN** both rows still show their distinct parent folder, and the detail line shows the selected one's full path

#### Scenario: Open tab is stated once
- **WHEN** a favorite's folder is open in the right pane and its row is selected
- **THEN** the row shows no tab label and the detail line says that it is open in a right-pane tab

### Requirement: Groups fold on request and stay that way
A group heading SHALL fold or unfold its group on click. With an empty search, Left SHALL fold the group of the selected favorite and move the highlight to its heading, Right or Enter on a folded heading SHALL unfold it and highlight its first entry, and Ctrl+Up and Ctrl+Down SHALL move to the previous or next group. With text in the search field, Left and Right SHALL move the caret. Up and Down SHALL skip unfolded headings and stop on folded ones. Ctrl+Enter on a folded heading SHALL open the group as tabs. When there are two or more groups, one button SHALL offer Fold all when nothing is folded and Unfold all otherwise. The heading of the group being scrolled SHALL stay visible at the top of the list. Folding SHALL go through the shared command, and the picker SHALL never fold or unfold a group by itself.

#### Scenario: Keyboard folds and unfolds
- **WHEN** a favorite in group `Work` is selected with an empty search and the user presses Left, then Right
- **THEN** the group folds with its heading selected, then unfolds with its first favorite selected

#### Scenario: Folded groups are remembered
- **WHEN** the user folds `Media`, closes the picker, restarts the desktop and presses Ctrl+D
- **THEN** `Media` is folded and the other groups are not

#### Scenario: Arrow keys edit text while searching
- **WHEN** the search field contains `src` and the user presses Left
- **THEN** the caret moves and no group folds

### Requirement: Typing keeps unsaved folders apart from favorites
While text is typed in the Favorites view, the picker SHALL list matching favorites first and other matches under a heading reading Not in favorites. When no favorite matches but other folders do, it SHALL say so above that heading. The first highlight SHALL be the one core names. In the other views, typing SHALL filter that view only. The Open menu of a result under Not in favorites SHALL offer Add to favorites.

#### Scenario: Forgotten folder is still found
- **WHEN** `test` is typed, no favorite matches and a recent folder named `test` exists
- **THEN** the picker says that no favorite matches, lists `test` under Not in favorites, highlights it, and Enter opens it

### Requirement: Long lists scroll without pages
The picker SHALL scroll continuously through a view of any allowed size while holding no more than 200 positions at a time, and SHALL NOT show Previous and Next page buttons. The scrollbar SHALL reflect the whole view. Keyboard movement and group jumps SHALL reach positions that are not loaded yet. When the list changes underneath, the picker SHALL keep the selected result by identity and SHALL NOT move the highlight to a different folder.

#### Scenario: Jump to a group far down the list
- **WHEN** 1,000 favorites in 40 groups are listed and the user presses Ctrl+Down until the last group
- **THEN** its first favorite is highlighted and visible, and no reply held more than 200 positions

#### Scenario: Outside change keeps the highlight
- **WHEN** another process adds a favorite above the selected one while the picker is scrolled
- **THEN** the same favorite stays selected and Enter opens it

### Requirement: Suggested destinations have their own picker view
When the core query returns Suggested results, the desktop picker SHALL offer a Suggested view after its other views. While text is typed in the Favorites view, matching suggestions SHALL appear under Not in favorites with a Suggested label. Suggested rows SHALL use the picker's one-line layout. Each row's accessible name SHALL include "Suggested", the folder name and the full path. The picker SHALL NOT show scores or visit counts in rows. The Suggested view SHALL offer an accessible "Why suggested?" affordance explaining local learning, which opens the suggestion settings. When suggestions are disabled, inactive or empty, the picker SHALL show no Suggested view, label or empty placeholder. Suggested rows SHALL never appear among, or reorder, favorites.

#### Scenario: Suggestions wait in their own view
- **WHEN** the picker opens with favorites, suggestions and recents available
- **THEN** only favorites are listed, and a Suggested view lists the suggestions in rank order

#### Scenario: Disabled suggestions leave no trace
- **WHEN** suggestions are turned off and the picker opens
- **THEN** no Suggested view or label is rendered

#### Scenario: Screen reader hears the source
- **WHEN** keyboard selection moves onto a Suggested row
- **THEN** the announced name includes "Suggested", the folder name and its full path

### Requirement: Project places have their own picker view
When the invoking pane has an active project, the desktop picker SHALL offer a Project view headed with the project root folder name, with the full root path available through keyboard-accessible details. Each row SHALL show its label, its project-relative target and restrained group text, and have an accessible name that identifies it as a project place. The Project view SHALL be offered only while the invoking pane has an active or invalid project. While text is typed in the Favorites view, matching project places SHALL appear under Not in favorites with a Project label. An invalid status SHALL mark the Project view's button with a warning that does not rely on color alone, and the view SHALL show one warning row whose disclosure lists the diagnostics and offers Show places file. Rows SHALL offer the picker's Open modes, Copy path and Add to favorites. Link-refused, missing and stale errors SHALL appear next to the activated row while preserving the query and picker. Other favorites surfaces that consume the shared folder query, including the toolbar quick menu of `favorites-quick-access`, SHALL present project results as a separately labeled Project section and SHALL NOT mix them into saved favorites.

#### Scenario: Project view is labeled with its root
- **WHEN** the user chooses the Project view for a pane inside `/work/quickthorn` with a valid project file
- **THEN** the view is headed `quickthorn` and lists its places with relative targets, and the Favorites view did not list them

#### Scenario: Malformed file does not block the picker
- **WHEN** the invoking pane's project file is invalid
- **THEN** favorites, recents and open tabs work normally, the Project button carries a warning, and its view reveals the diagnostics and Show places file

#### Scenario: Refused link keeps the picker open
- **WHEN** the user activates a project place whose target traverses a symbolic link
- **THEN** the pane is unchanged, the refusal is shown next to that row and the query remains editable

#### Scenario: Add to favorites from a project row
- **WHEN** the user chooses Add to favorites on a project row
- **THEN** persisted-success feedback appears only after the favorites store saves and the folder appears in the Favorites view
