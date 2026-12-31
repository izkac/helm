# workspace-session Specification

## Purpose
TBD - created by archiving change phase-2a-core-ui-state. Update Purpose after archive.

## Requirements

### Requirement: Workspace holds two pane columns with independent tab strips
`quickthorn-core` SHALL provide a `Workspace` owning exactly two pane columns (left and right), each owning its own ordered tab strip and an active tab index, plus a workspace-level active side. Each tab SHALL own a typed route and bounded route history. A live File route SHALL own a `ListingSession`, cursor and selection. Network catalogue and Server routes SHALL own their catalogue cursor and query state without a fake file listing. A Trash route SHALL own its trash inventory session, row cursor and selection by item key, without a fake file listing. A Trash route is session-scoped and is not persisted. Switching tabs SHALL restore the route's full state.

#### Scenario: Each column tracks its own active tab
- **WHEN** the left column's active tab is changed while the right column has two tabs open
- **THEN** the right column's active tab is unchanged

#### Scenario: Switching active side does not change tab state
- **WHEN** the active side is toggled and then toggled back
- **THEN** both columns report the same active tab, cursor, and selection as before

#### Scenario: Trash tab keeps its own selection
- **WHEN** two Trash rows are selected in the left tab, the user switches to another tab and then back
- **THEN** the same two rows are selected and no File listing was created for the Trash tab

### Requirement: Active side toggles between columns
The workspace SHALL expose a command that moves the active side from one column to the other, and all pane-relative commands SHALL act on the active side unless given an explicit pane.

#### Scenario: Toggle moves focus
- **WHEN** the active side is left and the switch command executes
- **THEN** the active side becomes right

### Requirement: Navigation replaces the tab's listing session
Navigating a tab to a new path SHALL construct a new `ListingSession` for that
path and drop the previous one, rather than re-pointing the existing session.

For a Local target, navigation to a nonexistent, unreadable, or non-directory
path MUST leave the tab on its current path and return a typed error. The local
metadata preflight is expected to be fast and preserves the existing
fail-before-replace contract.

For a Network or Remote target, navigation MUST NOT call provider metadata
synchronously before opening the listing. It SHALL replace the tab promptly and
let the background listing report success, provider failure, Slow, or Stalled.
This split prevents an uninterruptible network metadata call from freezing the
command before observable listing state exists.

#### Scenario: Navigate changes the tab's path
- **WHEN** a tab at `/a` navigates to `/a/sub`
- **THEN** the tab's reported path is `/a/sub` and its window reflects that directory's contents

#### Scenario: Failed local navigation is non-destructive
- **WHEN** a tab at `/a` navigates to a local path that does not exist or is not a directory
- **THEN** a typed error is returned and the tab still reports `/a` with its prior contents and history

#### Scenario: Network navigation does not wait for metadata
- **WHEN** a tab navigates to a Network or Remote target whose provider metadata call would block
- **THEN** navigation returns after starting the background listing without entering provider metadata, and the listing can become Stalled and be cancelled

#### Scenario: Bad network target is an observable listing failure
- **WHEN** a Network or Remote target is missing, unreadable, or not a directory
- **THEN** navigation returns without blocking and the replacement listing reaches Failed with the provider reason rather than reporting false success

### Requirement: Navigation command set
The workspace SHALL implement navigation as named commands covering: enter the directory or archive under the cursor, go to parent, go to root, refresh the pane, swap the two panes, and open the directory under the cursor in the other pane.

Navigation SHALL place an initial cursor as soon as a suitable row is available, and settle named landings when the fresh listing completes: entering a directory lands it on the first row; returning to a parent directory lands it on the entry just exited. A landing queued this way MUST NOT override a cursor the user placed while the listing was still streaming, and the polled window query MUST apply a settled landing (a landing only the next command applied would show no cursor until the user touched a key).

#### Scenario: Parent navigation
- **WHEN** the parent command executes on a tab at `/a/b`
- **THEN** the tab navigates to `/a`

#### Scenario: Parent lands the cursor on the exited directory
- **WHEN** the parent command executes on a tab at `/a/b` and the `/a` listing settles
- **THEN** the cursor is on the `b` entry

#### Scenario: Enter lands the cursor on the first row
- **WHEN** the enter command navigates into a directory and its listing settles
- **THEN** the cursor is on the first row, including the parent of an empty non-root directory; only an empty root without a parent has no row

#### Scenario: Parent at root is a no-op
- **WHEN** the parent command executes on a tab already at the mount root
- **THEN** the tab remains at the root and no error is raised

#### Scenario: Parent at a connection root is a no-op
- **WHEN** a tab is at the root of an SFTP, FTP or WebDAV connection on a system where local folders are mounted at `/`
- **THEN** it shows no parent entry, and the parent command leaves the tab where it is

#### Scenario: Swap exchanges the columns
- **WHEN** the swap command executes with left at `/a` and right at `/b`
- **THEN** left reports `/b` and right reports `/a`

### Requirement: Per-tab directory history
Each tab SHALL maintain its own back/forward typed-route history, including File, Network and Server routes. Navigating pushes the previous route onto the back stack and clears the forward stack; going back moves the current route to the forward stack. Each stack SHALL be bounded: when a push would exceed the bound, the oldest entry is dropped. The bound exists because an unbounded stack is a memory leak proportional to navigation count (finding F76, measured by the nav-leak soak scenario at ~6-7KB retained per navigation including session-persist amplification); it SHALL be large enough that no interactive back/forward workflow observes the truncation.

#### Scenario: Back returns to the previous directory
- **WHEN** a tab navigates `/a` → `/b` → back
- **THEN** the tab reports `/a` and `/b` is available on the forward stack

#### Scenario: New navigation clears forward history
- **WHEN** a tab goes back and then navigates to a different path
- **THEN** the forward stack is empty

#### Scenario: History is bounded
- **WHEN** a tab navigates more times than the history bound
- **THEN** the back stack holds exactly the bound's most recent entries, the oldest having been dropped, and memory attributable to history does not grow further with continued navigation

### Requirement: Tab lifecycle
The workspace SHALL support opening a new tab in a column (duplicating the active tab's typed route) and closing a tab. Closing the last remaining tab in a column MUST be refused with a typed error rather than leaving the column empty.

The close command SHALL accept an optional explicit tab id: named, it closes that tab in whichever column holds it (active or not) and MUST refuse an unknown id with a typed error; omitted, it closes the active pane's active tab. The workspace SHALL also provide a close-others command that closes every tab in the active column except the active one; it MUST be infallible (the active tab is kept, so the never-empty invariant holds) and MUST NOT touch the other column.

A tab SHALL be lockable (`tab.lock_toggle`, optional tab id; omitted = the active tab), reported as `TabSnapshot.locked`. A locked tab MUST refuse to close with a typed `TabLocked` error, close-others SHALL keep it, and a navigation of a locked tab (anything but a refresh, or an Unavailable route's recovery) SHALL leave it at its route and open the destination in a new active tab directly after it. Locks are session-scoped (not persisted).

The workspace SHALL remember at most ten closed tabs (column, route and cursor name; newest last). `tab.reopen_closed` (`Ctrl+Shift+T`) SHALL reopen the most recently closed one in its column at its route with the cursor queued back onto its row; with nothing remembered it SHALL be a no-op, and a route that can no longer be opened SHALL refuse with its navigation error and drop that record.

#### Scenario: New tab inherits the current path
- **WHEN** a new tab is opened in a column whose active tab is at `/a`
- **THEN** the new tab is at `/a` and becomes the active tab

#### Scenario: Cannot close the last tab
- **WHEN** the close command executes on a column with exactly one tab
- **THEN** a typed error is returned and the tab remains open

#### Scenario: Close a tab by id
- **WHEN** the close command executes naming a background tab's id
- **THEN** that tab is closed and the active tab and active pane are unchanged

#### Scenario: Close other tabs
- **WHEN** the close-others command executes on a column with three tabs
- **THEN** only the active tab remains and the other column is untouched

#### Scenario: A locked tab stays put
- **WHEN** a locked tab at `/a` is navigated to `/a/sub`, closed, or another tab runs close-others
- **THEN** it stays at `/a`, `/a/sub` opens in a new active tab right after it, and the close is refused with `TabLocked`

#### Scenario: Reopen the last closed tab
- **WHEN** tabs at `/a/one` then `/a/two` are closed and `tab.reopen_closed` runs twice
- **THEN** `/a/two` reopens first, then `/a/one`, each in its original column

#### Scenario: Duplicate a catalogue tab
- **WHEN** a new tab is opened while the active tab shows a Server route
- **THEN** it inherits that route without creating a file listing or modifying the original tab

### Requirement: Cursor tracks a stable entry
Each live File route SHALL track a cursor identifying at most one entry by stable `EntryId`. The cursor MUST remain on the same entry across sort and filter changes when that entry is still in the active view, and SHALL be reported as absent when the entry is filtered out with no matching content available. Workspace quick-filter changes SHALL instead land on the first matching content row when the old cursor is hidden or on the parent, preserving marks.

#### Scenario: Cursor survives a re-sort
- **WHEN** the cursor is on an entry and the sort key changes
- **THEN** the cursor is still on that same entry at its new view position

#### Scenario: Filter result becomes current
- **WHEN** a workspace quick filter hides the current entry and matching content remains
- **THEN** the first matching content row becomes current, with marks unchanged

#### Scenario: Cursor absent when filtered out
- **WHEN** a filter hides the content cursor and leaves no matching content
- **THEN** the reported content cursor index is absent

### Requirement: Cursor is movable through commands
The workspace SHALL provide commands that move the cursor one row, to the first or last row, by a page, and directly to a given view index. Movement SHALL operate on the **active view** (post sort and filter), so a filtered-out entry is never reachable by stepping. Because core does not know the frontend's viewport height, paging SHALL take the page size as an argument. Moving within an empty view MUST be a no-op rather than an error or a panic, and a direct move to an out-of-range index MUST return a typed error rather than silently clamping.

Without this, `nav.enter` — which enters the directory under the cursor — cannot be driven at all, and `Insert`'s toggle-then-advance has no way to position itself.

#### Scenario: Stepping follows the active view
- **WHEN** a sort is applied that reorders entries and the cursor is moved down one row
- **THEN** the cursor lands on the next entry in view order, not in the table's insertion order

#### Scenario: Filtered-out entries are not reachable by stepping
- **WHEN** a filter hides an entry and the cursor is stepped across its position
- **THEN** the cursor never lands on the hidden entry

#### Scenario: Direct move rejects an out-of-range index
- **WHEN** the cursor is moved to an index beyond the active view
- **THEN** a typed error is returned and the cursor is unchanged

#### Scenario: Movement in an empty view is a no-op
- **WHEN** any cursor movement runs against an empty view
- **THEN** no error is raised and no cursor is reported

### Requirement: Tabs are activatable
The workspace SHALL provide commands that activate the next and previous tab within the active column, wrapping at the ends, and a command that activates a specific opaque tab id in whichever column owns it. Direct activation SHALL make the owning column the active side in the same command. Opening and closing tabs without being able to switch between them leaves the tab strip unusable.

An unknown explicit id MUST return a typed error without changing either column or active side. Activating the already-active tab SHALL succeed without disturbing tab state.

#### Scenario: Next tab advances and wraps
- **WHEN** the next-tab command runs with the last tab active
- **THEN** the first tab in that column becomes active

#### Scenario: Switching tabs does not disturb the other column
- **WHEN** the active column's tab is switched
- **THEN** the other column's active tab is unchanged

#### Scenario: Activate a background tab by id
- **WHEN** direct activation names a background tab in the inactive column
- **THEN** that tab and its owning column become active, while every tab's path, cursor, and selection remain unchanged

#### Scenario: Unknown tab activation is non-destructive
- **WHEN** direct activation names an id no column owns
- **THEN** a typed unknown-tab error is returned and active side and tabs remain unchanged

### Requirement: Workspace event bus republishes tagged events
Because `ListingSession` exposes a single-subscriber event channel, the workspace SHALL own one event bus, pump each tab's session events, and republish them tagged with the originating pane and tab. The bus SHALL also carry the operation engine's job events and the folder tree's `FolderTreeChanged` invalidations tagged with their tree view, so that a consumer has **one** stream to follow and one place to resume from.

Subscription SHALL yield an **owned handle that can be moved to another thread** and that does not borrow the workspace. A consumer SHALL be able to hold the workspace shared and pump events concurrently.

The previous shape returned a borrowed, non-`Sync`, non-cloneable receiver, which permitted a consumer to share the workspace or to pump its events but never both — a command could not run while a subscriber waited. A command-line consumer that owns the workspace on one thread does not notice; a graphical one is forced into a polling loop, and the serve loop ADR-0004 describes cannot be written at all.

#### Scenario: Events carry their origin
- **WHEN** a listing update occurs in the right column's second tab
- **THEN** the workspace bus emits an event identifying that pane and tab

#### Scenario: Multiple tabs deliver independently
- **WHEN** two tabs in different columns both receive listing updates
- **THEN** the bus emits events for both, each tagged with its own origin

#### Scenario: A subscription outlives the borrow that created it
- **WHEN** a subscription is taken and moved onto another thread
- **THEN** it continues to receive events while commands and queries run against the workspace on the original thread

#### Scenario: Events are pumped without polling
- **WHEN** a consumer waits on its subscription for the next event
- **THEN** it blocks until one arrives without holding any lock that would prevent a command or query from running

#### Scenario: Job events share the stream
- **WHEN** an operation job changes state while a listing update also occurs
- **THEN** both reach the same subscription, in one ordered stream

#### Scenario: Tree invalidations share the stream
- **WHEN** a folder tree node finishes loading while a listing update also occurs
- **THEN** both reach the same subscription, the tree event tagged with its view and new generation

### Requirement: Directory hotlist
The workspace SHALL maintain an ordered collection of stable-ID directory favorites loaded from an attached `HotlistStore`. `Query::Hotlist` SHALL expose paged ordered entries and store revision. Commands SHALL persist a captured folder immediately and navigate an explicitly addressed pane/tab to a favorite by ID. Omitted capture arguments SHALL resolve the active tab once at dispatch. Labels SHALL NOT be identity: adding the same name at another target SHALL retain both records; adding an existing typed target SHALL reveal its existing record without replacement. Legacy name-based `hotlist.go` SHALL work only for an unambiguous label and SHALL report ambiguity otherwise. `hotlist.add` MUST report success only after durable success; without a store or on failure it MUST leave the live list unchanged and return a typed error. Non-folder routes without durable identity SHALL refuse new favorites rather than saving stale underlying paths.

#### Scenario: Navigate to a hotlist entry
- **WHEN** a persisted favorite pointing at `/a/b` is activated by ID on a tab at `/x`
- **THEN** the addressed tab navigates to `/a/b` through the shared folder-navigation path

#### Scenario: Added entry survives workspace reconstruction
- **WHEN** one workspace adds its captured folder, is destroyed, and another attaches the same store
- **THEN** a fresh paged query returns that record with the same stable ID and `hotlist.go` can navigate through it

#### Scenario: Failed persistence is not false success
- **WHEN** the attached store cannot save an added folder
- **THEN** `hotlist.add` returns a typed error and both the live list and prior durable list remain unchanged

#### Scenario: No store refuses mutation
- **WHEN** `hotlist.add` is dispatched without an attached store
- **THEN** it returns a typed no-store error and does not create an in-memory-only favorite

#### Scenario: Legacy name is ambiguous
- **WHEN** `hotlist.go` is invoked by name `src` and two favorites share that label
- **THEN** the command reports ambiguity without navigating and exposes stable IDs for disambiguation

#### Scenario: Add respects an inactive pane context
- **WHEN** Add current was opened for a captured inactive pane folder and another pane is active when it is submitted
- **THEN** only the captured folder is saved, or a stale capture is refused; the other active folder is not substituted

#### Scenario: Virtual route cannot save stale content
- **WHEN** Add is invoked on a non-folder route without supported durable identity
- **THEN** the command returns typed unavailability and does not bookmark the route's hidden prior filesystem path

### Requirement: The workspace holds the operation engine
The workspace SHALL own a handle to the operation engine, so that a registered command can read the state it needs — the active pane, the other pane's directory, the current selection — and submit a job from it.

The engine SHALL NOT be given access to the workspace. It receives a plan and reports outcomes; which entries were selected and where the other pane is pointing are not its concerns, and keeping them out is what lets the engine be tested without a workspace at all.

#### Scenario: A copy command reads the panes and submits a job
- **WHEN** entries are selected in the active pane and the copy command is dispatched
- **THEN** a job is submitted whose sources are those entries and whose destination is the other pane's directory

#### Scenario: The engine is independent of the workspace
- **WHEN** the engine's public surface is inspected
- **THEN** it names no workspace, pane, tab or selection type

#### Scenario: A dispatch with nothing selected is refused clearly
- **WHEN** a file operation command is dispatched with no selection and no entry under the cursor
- **THEN** it returns a typed error naming the reason, and no job is submitted

### Requirement: Enter mounts and navigates into allowlisted archives
`nav.enter` (and open-in-other-pane when the source cursor is on an archive) SHALL treat an extension-allowlisted archive file under the cursor as enterable: sniff magic, mount the archive provider on the workspace’s shared mount table at the archive’s absolute `VPath`, and navigate the target tab to that mount root. Plain non-directory files that are not allowlisted archives remain a no-op. A sniff failure MUST return a typed actionable error, MUST NOT leave a mount registered, and MUST leave the tab on its prior path.

#### Scenario: Enter zip navigates to archive root
- **WHEN** the cursor is on a valid `.zip` file and `nav.enter` executes
- **THEN** the tab’s path is the archive file’s `VPath` and listing shows the archive’s top-level members

#### Scenario: Enter with bad magic fails cleanly
- **WHEN** the cursor is on a `.zip`-named file whose content is not a zip and `nav.enter` executes
- **THEN** a typed error is returned, the tab path is unchanged, and no archive mount remains for that path

#### Scenario: Enter on ordinary file remains no-op
- **WHEN** the cursor is on a non-directory file whose extension is not in the archive allowlist and `nav.enter` executes
- **THEN** the tab path is unchanged and no error is raised

### Requirement: Parent out of archive root unmounts when unused
When the parent command navigates from an archive mount root to the archive’s parent directory, the workspace SHALL unmount that archive prefix if no tab’s current path remains under it. Folder tree nodes under the archive SHALL NOT count as a use: when the mount is removed, the tree store SHALL drop those nodes and every view SHALL stop showing them.

#### Scenario: Parent from archive root unmounts
- **WHEN** a single tab is at a mounted archive root and parent executes
- **THEN** the tab navigates to the archive’s parent directory and the archive mount is removed

#### Scenario: Nested leave keeps outer mount
- **WHEN** a tab leaves an inner archive mount while another path still uses the outer archive mount
- **THEN** the outer mount remains registered

#### Scenario: Tree nodes do not keep an archive mounted
- **WHEN** a shared tree shows expanded folders inside `/data/backup.zip` and the only tab in that archive goes to its parent
- **THEN** the archive mount is removed, the tree no longer shows `backup.zip` or its folders, and no list call reaches the archive provider afterwards

### Requirement: Enter mounts sevenz archives
`nav.enter` (and open-in-other-pane when the source cursor is on an archive) SHALL treat a valid `.7z` file under the cursor as enterable: sniff magic, mount the sevenz provider on the shared mount table at the archive’s absolute `VPath`, and navigate to that mount root.

#### Scenario: Enter 7z navigates to archive root
- **WHEN** the cursor is on a valid `.7z` file and `nav.enter` executes
- **THEN** the tab’s path is the archive file’s `VPath` and listing shows the archive’s top-level members

### Requirement: Rar enter respects unrar feature
When the `unrar` feature is enabled, Enter SHALL mount rar archives the same way as other allowlisted archives after successful sniff. When the feature is disabled, Enter on a `.rar` file MUST NOT mount and MUST return a typed actionable error (or remain a non-archive no-op consistent with non-allowlisted files), without leaving a mount.

#### Scenario: Feature off does not mount rar
- **WHEN** the default build has no `unrar` feature, the cursor is on a `.rar` file, and `nav.enter` executes
- **THEN** no rar mount remains registered for that path and the tab does not navigate into a rar provider

### Requirement: Opening a location updates the pane path
When `locations.open` succeeds, the workspace SHALL set the target pane’s active tab path to the Location’s root and refresh listing through the normal navigation path.

#### Scenario: After open, window query shows the new path
- **WHEN** a location is opened into the left pane
- **THEN** a subsequent window/path query for that pane reports the Location root

### Requirement: UI entry-point commands succeed as no-ops

The workspace command registry SHALL dispatch `palette.open`,
`nav.history_list`, and `panel.drive_menu` successfully without mutating pane,
tab, listing, hotlist, selection, or locations state. Those commands MUST NOT
fail permanently with `CommandNotWired`. `panel.drive_menu` MUST accept
`PaneArgs` and ignore the pane for mutation purposes (the shell uses it to
target the overlay).

#### Scenario: palette.open succeeds without state change

- **WHEN** `palette.open` is dispatched on a live workspace
- **THEN** the dispatch succeeds and workspace path, tabs, and hotlist are
  unchanged

#### Scenario: nav.history_list succeeds without state change

- **WHEN** `nav.history_list` is dispatched on a live workspace
- **THEN** the dispatch succeeds and history stacks and current path are
  unchanged

#### Scenario: panel.drive_menu succeeds without state change

- **WHEN** `panel.drive_menu` is dispatched with `pane=left` on a live
  workspace
- **THEN** the dispatch succeeds and pane paths, tabs, and the locations
  registry are unchanged

### Requirement: Workspace restores from the session store on open

When a session store is provided at workspace open, the workspace SHALL
rebuild pane columns, tab strips, active tab indices, and active side from
the loaded snapshot (or defaults when the store is missing). For an invalid or unreachable local File route, that tab SHALL use the caller-provided safe local root instead of failing the whole open. A trustworthy remote File route that cannot be opened SHALL become Unavailable with its endpoint and relative-path intent retained. Local and catalogue tabs SHALL become usable without waiting for remote connection attempts. History stacks SHALL be
seeded from the snapshot. After each tab's listing is available, the
workspace SHALL rebind cursor and selection by basename; names absent from
the listing SHALL drop those selection entries, while a missing cursor SHALL fall back to the first available row when reading settles.

A tab SHALL rebind those basenames only when it opened the directory they were saved for. A tab that
fell back to the safe local root — because its saved path could not be opened, or because that path
was absent or malformed and so was never attempted — SHALL discard the saved cursor and selection
rather than resolve them against the directory it did open. The names identify entries within one
directory; resolving them against a different listing can put the cursor on an unrelated file that
happens to share a name, which a destructive command dispatched at launch would then act on.

A saved path below the core-owned `/remote/sftp` namespace SHALL be treated as a
remote-provider path. Restore MUST open it only when a currently registered remote
Location covers that path by whole segments. If no matching remote is registered or the remote open fails, the tab SHALL become Unavailable, MUST NOT open a local directory at the same VPath, and SHALL add a bounded, secret-free issue to the restore report. The same rule SHALL apply to trustworthy SMB remote descriptors even if their old mount paths now resolve locally. A legacy SFTP path whose endpoint cannot be recovered SHALL retain unresolved remote intent and require explicit location choice; it MUST NOT guess credentials or a server.

#### Scenario: Restored tabs and active side

- **WHEN** a snapshot with left tabs `/a` and `/b` (active `/b`), right tab
  `/c`, and active side right is restored from a reachable FakeVfs fixture
- **THEN** the workspace reports those paths, active tabs, and active side

#### Scenario: Unreachable path falls back per tab

- **WHEN** a snapshot local tab path cannot be opened and a sibling tab path can
- **THEN** the bad tab opens at the safe local root and the good tab keeps
  its path

#### Scenario: Cursor and selection rebind by name

- **WHEN** a restored tab's listing contains the saved cursor and selection
  basenames
- **THEN** the cursor and selection refer to those entries after rebind

#### Scenario: A tab that fell back adopts no cursor from the directory it did not open

- **WHEN** a snapshot local tab's path cannot be opened, the tab falls back to the safe local root, and
  that root contains an entry whose name matches the saved cursor name
- **THEN** the restored tab has an empty selection and uses the fallback directory's own initial cursor rule, rather than adopting the saved same-named entry

#### Scenario: An unparseable saved path is a fallback even though its open succeeded

- **WHEN** a snapshot tab's path cannot be parsed — a non-absolute string, as a session written on
  another platform or hand-edited may hold — so the tab opens the safe local root directly and that
  open succeeds, and that root contains an entry whose name matches the saved cursor name
- **THEN** the restored tab has no cursor and an empty selection

#### Scenario: Missing SFTP mount cannot collide with local data

- **WHEN** a saved tab path is below `/remote/sftp`, no registered remote Location covers it, and the local provider contains the same path and basename
- **THEN** restore retains an Unavailable remote route with no active file cursor or selection and reports the missing provider instead of opening the local collision; basename intent is retained only for a future matching remote listing

#### Scenario: Registered SFTP mount restores the saved tab

- **WHEN** a saved tab path is below a registered remote Location root and that remote directory opens
- **THEN** restore keeps the saved path and its listing comes from the registered remote provider

Note that an *absent* path does not reach the unparseable case: the store substitutes its default tab path while
loading, so the tab opens that instead and never falls back. The parse guard is what that scenario
exercises.

#### Scenario: A slow remote does not hold local restore
- **WHEN** a stepped fixture holds a saved remote connect pending while a local tab is restored
- **THEN** the local listing and commands are usable before the fixture releases the connection and the remote tab remains pending or unavailable

### Requirement: Workspace captures, debounces, and flushes session state
The workspace SHALL mark the session dirty on navigation, tab open/close, active-side change, cursor move, selection change, and history stack change. While a session store is attached, dirty state SHALL be written after a debounce of approximately 400 ms. An explicit flush (API command or workspace close) SHALL write immediately. Capture MUST record the current session-store fields from coherent workspace intent, materializing names/snapshots when writing rather than on each input. Input-path capture work SHALL remain bounded independently of a large live selection, and debounce worker count SHALL remain bounded. Deferred reads MUST preserve directory, epoch and row-replacement safety and SHALL NOT overwrite a newer explicit flush.

#### Scenario: Flush writes current state
- **WHEN** the user navigates and opens a tab, then flushes
- **THEN** `session.toml` contains the new paths and tab structure

#### Scenario: Close flushes without waiting for debounce
- **WHEN** the session is dirty and the workspace closes before the debounce fires
- **THEN** the store on disk reflects the dirty state

#### Scenario: Repeated cursor input does not materialize the full session
- **WHEN** many cursor/mark commands occur with a 135k-entry selection
- **THEN** command work does not enumerate those selected names or start an unbounded number of debounce workers, and the final write reflects coherent latest intent

#### Scenario: Replacement before a deferred write
- **WHEN** an entry slot or listing is replaced before queued intent is materialized
- **THEN** the replacement is not persisted as the user's formerly chosen entry

### Requirement: New tabs adopt the configured default sort and hidden-entry visibility

A newly created tab SHALL adopt the configured default sort key and direction,
and the configured hidden-entry visibility, rather than a hardcoded default.
Folder navigation SHALL preserve the sort key and direction last chosen for
the destination tab. When the tab has no chosen sort, its new listing SHALL
use the configured sort. Hidden-entry visibility SHALL use the configured
default on navigation. A tab restored from the session store SHALL keep the
state it was saved with:
the configured defaults apply to tabs being created, not to tabs being
restored, so restoring a session never silently rewrites the view the user left.

#### Scenario: A new tab opens at the configured sort

- **WHEN** a default sort key and direction are configured and a new tab is
  opened
- **THEN** that tab's listing is ordered by the configured key and direction

#### Scenario: Navigation without a chosen sort opens at the configured sort

- **WHEN** a default sort key and direction are configured and a tab
  navigates into another folder without having chosen a sort
- **THEN** the new folder's listing is ordered by the configured key and
  direction

#### Scenario: A tab keeps its chosen sort during folder navigation

- **WHEN** the user chooses Modified descending and opens a child folder,
  goes to the parent, or uses Back or Forward in the same tab
- **THEN** the destination's listing is ordered by Modified descending

#### Scenario: A new tab honours configured hidden-entry visibility

- **WHEN** hidden-entry visibility is configured on and a new tab is opened
- **THEN** that tab's listing includes hidden entries

#### Scenario: A restored tab keeps its saved view

- **WHEN** a session is restored whose saved tab used a sort different from
  the configured default
- **THEN** the restored tab keeps its saved sort, including during folder navigation

#### Scenario: Absent configuration keeps today's behavior

- **WHEN** no default sort is configured and a new tab is opened
- **THEN** the tab opens at the same default ordering it used before this
  change

### Requirement: Pane chrome is queryable by opaque tab
Workspace SHALL produce a bounded `PaneChromeSnapshot` for any opaque tab id containing logical path, cumulative typed breadcrumb targets, API provider kind/label, committed core sort, and committed filter. It MUST NOT contain listing rows, total, or unfiltered counts; displayed total belongs to the exact `WindowResult` whose rows/lifecycle are shown.

#### Scenario: Chrome describes an arbitrary background tab without mutation
- **WHEN** a core caller queries pane chrome for a valid opaque background tab
- **THEN** it receives that tab's path, provider, sort, and filter without activating it or reading a listing total

#### Scenario: Breadcrumb targets are cumulative and typed
- **WHEN** a tab is nested below its logical root
- **THEN** each displayed crumb carries a cumulative `VPathRepr` target produced by core, including a root target

#### Scenario: Local provider identity is refined by Location
- **WHEN** a VFS Local path falls under multiple typed Location roots
- **THEN** the longest matching Location alone refines its API kind to System, Local, or Network and supplies its label

### Requirement: Quick-filter opening is a UI entry point
Workspace SHALL accept `ui.quick_filter_open` as a successful no-op that does not mutate a tab's committed filter or listing generation.

#### Scenario: Opening the editor does not clear filtering
- **WHEN** `ui.quick_filter_open` is dispatched while a filter is committed
- **THEN** dispatch succeeds and the committed filter and listing generation remain unchanged

### Requirement: Operation intent preserves useful cursor continuity

Core SHALL capture the originating tab/listing, source scope, cursor position and user interaction revision at operation submission. Completion SHALL retain a surviving current item; when the current item is removed, it SHALL choose the surviving row at its former ordered position, otherwise the preceding survivor. If only a synthetic parent remains it SHALL be a valid cursor fallback, while a truly empty listing SHALL have no invented cursor and SHALL retain pane keyboard focus. Successful rename SHALL follow its validated destination identity into the new sort position. Newer user cursor/sort/filter/navigation changes SHALL take precedence; reconciliation SHALL NOT activate a different pane or tab. Identity resolution after rescans SHALL preserve epoch safety.

#### Scenario: Removing the tail keeps nearby focus
- **WHEN** the last two rows are moved out of six rows while the current row is in that tail
- **THEN** the last surviving row becomes current and the next Down does not restart at the first row

#### Scenario: Rename follows the new position
- **WHEN** the current item is successfully renamed and moves in the sorted order
- **THEN** the renamed item remains current at its new position

#### Scenario: Background completion does not steal focus
- **WHEN** the user changes tab, pane or cursor while work runs
- **THEN** completion updates outcomes without moving the user back

#### Scenario: Removal empties a root
- **WHEN** the last real item in a root without a parent row is deleted
- **THEN** the pane retains keyboard focus with no current item

### Requirement: Catalogue routes cannot operate on hidden file selections
Core SHALL make file-only actions unavailable on Network/Server routes, including copy/move/delete, viewer/editor, file drag/drop and file-specific queries. Existing file behavior SHALL remain unchanged on File routes. Typed primary open, route Back/Forward, tab lifecycle, filtering and row menus SHALL remain available. Asynchronous browse/open SHALL capture pane, tab and route generation and refuse stale navigation.

#### Scenario: No stale copy
- **WHEN** a File route had selected files before the tab enters Network and F5 executes
- **THEN** core refuses the file action and no job or file effect occurs

#### Scenario: Browse then file then back
- **WHEN** a user enters an SMB server, opens a share and goes Back
- **THEN** the server route and its cursor are restored without corrupting sibling tabs

#### Scenario: Late open
- **WHEN** the user navigates away while an existing share-open command is pending
- **THEN** a successful late mount updates known locations but does not replace the new route

### Requirement: Network routes restore without filesystem resolution
Versioned Network and Server routes SHALL restore their catalogue/query intent and bounded route history without opening a filesystem path, triggering authentication or automatically enumerating shares. Local File fallback rules SHALL remain intact; remote File restore SHALL follow the workspace restore requirement.

#### Scenario: Network restart
- **WHEN** a session is saved with Network on the right and a local File tab on the left
- **THEN** restart restores both route types without a fake network directory or OS sign-in

### Requirement: View presets apply once when a favorite activation arrives
When a favorite activation navigates a tab to a target that carries a preset, or creates a tab there, the workspace SHALL apply the preset's sort, filter and hidden-entry visibility to that arrival listing. This applies to a single folder, a pair side or a group entry, in any destination mode. Preset fields SHALL override the view the tab would otherwise receive on arrival, including its chosen sort or the configured defaults for a created tab. Absent fields SHALL leave that view in effect. The first listing window observed after the activation SHALL already reflect the preset.

An activation can reach a tab already at its target, either as the same-folder current tab or as a reused tab. If the target has a preset, the workspace SHALL apply the preset to that tab's live listing in place, without a new listing, history entry or selection change. If the target has no preset, the existing same-folder behavior SHALL remain a no-op.

A preset SHALL belong to the activation, not to the folder:
- Arriving at the same folder by any other means SHALL NOT apply it. Other means include typed paths, breadcrumbs, parent or child navigation, Back and Forward, and Locations.
- Navigating the tab away SHALL give the next folder the view it would have had if the preset had never been applied.
- Session restore SHALL NOT reapply presets; restored tabs keep their saved view under the existing rules.

Applying a preset SHALL NOT change settings, the favorite record or any other tab. It SHALL NOT add listing, metadata or network I/O beyond the navigation itself.

#### Scenario: Arrival uses the preset
- **WHEN** a favorite with preset sort `mtime` `desc`, filter `.log` and hidden entries shown is opened in a new tab while the configured default sort is `name` `asc`
- **THEN** the new tab's first window is ordered by modification time descending, contains only matching names, includes hidden entries, and pane chrome reports that sort and filter

#### Scenario: Leaving the folder drops the preset
- **WHEN** the user enters a subfolder from a tab that arrived through a filtering preset
- **THEN** the subfolder listing has no preset filter, and its sort and hidden visibility are what that navigation gives without a preset

#### Scenario: Other routes into the folder do not apply it
- **WHEN** the user returns to the preset folder with Back or by typing its path
- **THEN** the listing uses the ordinary view for that navigation, and no preset field is applied

#### Scenario: Re-activating in place reapplies the preset
- **WHEN** a preset favorite is activated for a tab already showing its folder, after the user changed that tab's sort and marked files
- **THEN** the preset sort is applied again, the marked files stay marked, and no history entry is added

#### Scenario: Restore does not reapply
- **WHEN** a session is saved while a tab shows a preset folder, the user later changes that tab's sort, and the session is restored
- **THEN** the restored tab keeps the saved view under the existing session rules, and the preset is not applied again

### Requirement: Newest-file landing places the cursor once the arrival listing completes
A preset with a `newest-file` landing SHALL place the cursor after the arrival listing completes. The cursor SHALL go on the visible non-folder entry with the latest modification time, after the preset's filter and hidden-entry rules have been applied. Ties SHALL resolve to the entry that comes first in the current view order. Entries without a modification time SHALL NOT be eligible. When no entry is eligible, the ordinary arrival landing SHALL apply.

The landing SHALL be computed from the listing already in memory, in one pass, with no provider calls. It SHALL NOT override a cursor the user placed while the listing was streaming. It SHALL be dropped if the tab navigates elsewhere, or if the listing fails or is cancelled before it completes.

When an activation reapplies the preset in place, the landing SHALL run against the current listing and SHALL NOT change the selection.

#### Scenario: Cursor lands on the newest file
- **WHEN** a folder with subfolders and files modified at different times is opened through a `newest-file` preset
- **THEN** after the listing completes, the cursor is on the most recently modified visible file, not on a folder

#### Scenario: User movement wins over a pending landing
- **WHEN** the user moves the cursor while the arrival listing is still streaming
- **THEN** the landing does not move the cursor once the listing completes

#### Scenario: No eligible file uses the ordinary landing
- **WHEN** the preset folder contains only folders, or the preset filter hides every file
- **THEN** the cursor uses the ordinary arrival landing, and no error is raised

#### Scenario: Failed listing leaves no stale landing
- **WHEN** a remote arrival listing fails, and the tab is later navigated to another folder
- **THEN** no newest-file landing is applied to either listing

### Requirement: Tabs observe filesystem changes and keep their state
Tabs SHALL open their listing sessions with watching enabled, so a tab reflects changes made outside Quickthorn rather than going stale until a manual refresh. Providers that do not advertise the watch capability degrade to non-watching behaviour rather than failing. A watch `Rescan` SHALL keep a live tab's cursor and the selection of every entry that still exists.

#### Scenario: An external change reaches the tab
- **WHEN** a file is created in a watched tab's directory by something other than Quickthorn
- **THEN** the workspace bus emits a listing event tagged with that tab, without a manual refresh

#### Scenario: Rescan through a live tab keeps the selection
- **WHEN** a watch `Rescan` re-enumerates a live workspace tab that has entries selected, all of which still exist
- **THEN** that tab's selection and cursor are unchanged, exercised through the workspace rather than only at the session level

#### Scenario: Non-watching providers still open
- **WHEN** a tab opens against a provider that does not support watching
- **THEN** the tab opens successfully and behaves as an unwatched listing

### Requirement: Transfer captures survive unrelated listing updates
An open scoped transfer SHALL remain current when a listing batch, watch update, rescan preserving chosen identities, sort or filter only changes the listing generation. The capture SHALL still refuse changed pane/tab/source/epoch, changed selection revision, changed cursor identity when the cursor is chosen, or changed mount routing. A removed or replaced chosen identity MUST NOT silently target its replacement.

#### Scenario: Refresh changes the view but not the chosen sources
- **WHEN** an unrelated entry changes after a transfer capture and the chosen identities remain unchanged
- **THEN** destination validation and confirmation still use the captured sources

#### Scenario: Choice or routing changes
- **WHEN** the selection, chosen cursor identity, source location or mount routing changes after capture
- **THEN** confirmation refuses the stale capture and queues nothing

### Requirement: Transfer validation shares proven folder evidence
For a scoped multi-source transfer within one uniformly routed provider into a disjoint uniformly routed directory, validation SHALL resolve/project shared folder evidence a bounded number of times independent of source count. Nested mounts, exact targets, aliases and unproven cross-provider geometry SHALL retain their safety checks. Source names SHALL retain native identity without presentation-only Row allocations.

#### Scenario: Large flat selection shares evidence
- **WHEN** one folder's selected file count increases and the destination stays a disjoint folder of the same provider
- **THEN** projection work for validation stays bounded and the transfer remains valid

#### Scenario: A nested mount cannot inherit its parent's proof
- **WHEN** a selected child or destination lies under a nested mount
- **THEN** validation uses its actual provider and refuses unsupported or stale routing

### Requirement: Confirmation consumes the current preview once
For a scoped directory transfer with proven shared-folder geometry, confirmation of a successful current preview SHALL reuse its destination observation and prepared request, fenced by capture, destination text, alias identity and validation revision. Recorded paths, exact targets, nested routing and unproven cross-provider storage SHALL retain a fresh confirmation check. Confirmation SHALL submit at most one durable job and release the capture after success. A caller without a matching preview SHALL still validate. Preparation after acceptance SHALL be represented by the job, allowing the desktop dialog to close as soon as the job id arrives.

#### Scenario: Enter after successful preview
- **WHEN** the user confirms the unchanged successful preview of a scoped directory transfer with shared-folder proof
- **THEN** no second provider validation occurs and exactly one accepted job is returned

#### Scenario: Recorded sources retain fresh kind checks
- **WHEN** a recorded source has a successful preview and is then confirmed
- **THEN** confirmation probes again so a replacement directory cannot inherit an earlier file's storage-identity exemption

#### Scenario: An edited destination cannot reuse a previous preview
- **WHEN** confirmation names text different from the last validated destination
- **THEN** the earlier prepared request is not submitted and the current destination is validated

#### Scenario: Preparation continues after dialog closure
- **WHEN** a confirmed job still needs to scan its sources
- **THEN** it is observable as Preparing and the dialog closes on receipt of its id

### Requirement: Manual refresh keeps known rows without retaining old action authority
Manual pane refresh SHALL preserve the tab's current sort key and direction for both cached and streamed rows.

Manual same-folder refresh using the same resolved provider instance and provider-relative path SHALL retain known listing rows during its replacement read while preserving the existing new-source boundary, selection/cursor reset and unchanged history stacks. Captured actions from the previous source SHALL remain stale even when numeric cached entry ids survive. Local route preflight failures SHALL leave the previous tab context untouched.

#### Scenario: Refreshing a pane sorted by date
- **WHEN** a pane sorted by descending modification time is explicitly refreshed
- **THEN** its files are ordered by descending modification time during and after the refresh

#### Scenario: A refresh is still reading
- **WHEN** a settled directory is explicitly refreshed and the new provider read is blocked
- **THEN** known rows are visible immediately, the listing reports pending completion, and its source identity differs from the superseded listing

#### Scenario: An uncached folder is opened
- **WHEN** navigation opens a different directory
- **THEN** its rows stream normally and rows from the previous directory are never shown as that destination

#### Scenario: A location is remounted
- **WHEN** the resolved provider instance changes before refresh
- **THEN** the replacement source starts without cached rows from the former provider and streams the new provider's contents

### Requirement: File tabs establish a useful cursor without an extra user key
New, restored and activated File tabs SHALL expose a cursor on an available view row, including the parent entry of an empty non-root directory. Core SHALL allow a first-row/parent landing before enumeration completes. A remembered basename SHALL be rebound when available, with a first-row fallback if absent when reading settles. Newer explicit user placement SHALL cancel automatic cursor intent. Newest-file favorite landing SHALL retain its completion-bound semantics. Initial desktop row visibility SHALL remain governed by its existing complete-reveal contract.

#### Scenario: Startup and switch need no cursor nudge
- **WHEN** a file tab starts or becomes active with available view rows
- **THEN** its next bounded observation has a usable cursor without an Arrow key

#### Scenario: Parent is available during a delayed read
- **WHEN** a non-root directory is still enumerating
- **THEN** core can place its cursor on the parent entry without waiting for completion

#### Scenario: Newer user placement wins
- **WHEN** the user places the cursor while a remembered landing is pending
- **THEN** a later batch or completion does not move it back to the remembered name

### Requirement: Successful folder creation has a guarded cursor arrival
A successful new-folder operation SHALL place the originating tab's cursor on its verified created directory once visible, provided no newer user cursor/view/navigation intent superseded it. Background completion SHALL NOT activate another tab or pane, and a replaced same-name row SHALL NOT be adopted merely by name.

#### Scenario: New folder is ready to enter
- **WHEN** a folder is successfully created and the originating view context remains current
- **THEN** its cursor lands on that folder so Enter can enter it

#### Scenario: User moves or a replacement appears
- **WHEN** newer user input supersedes creation or a different object occupies the name
- **THEN** creation completion does not steal the cursor or adopt the replacement
