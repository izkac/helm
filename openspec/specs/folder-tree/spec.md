# folder-tree Specification

## Purpose
TBD - created by archiving change folder-tree. Update Purpose after archive.

## Requirements

### Requirement: Core owns one tree store and per-view tree state
`quickthorn-core` SHALL own one folder tree store per workspace, holding loaded folder nodes keyed by serving mount and `VPath`, and SHALL hold separate view state for each visible tree: `Shared`, `Side(left|right)` and `Tab(tab_id)` for an in-pane tree. View state SHALL consist of the root, the expanded nodes, the tree cursor and the followed pane or tab. Views SHALL read nodes from the shared store, so one folder is read at most once for all views that show it. The store SHALL be created when the first tree view becomes visible and SHALL perform no reads and hold no nodes while no tree view exists. Focus in a tree SHALL NOT change which pane is active.

#### Scenario: Two views share one read
- **WHEN** the layout is `per_pane`, both panes are in `/work`, and both trees show `/work`
- **THEN** a counting `FakeVfs` records exactly one list call for `/work`, and both views report its subfolders

#### Scenario: Tree off does no tree work
- **WHEN** `ui.folder_tree` is `off`, no tab is in tree mode, no tree has focus, and the panes navigate through ten folders
- **THEN** the counting provider records only the panes' own list calls, and the workspace holds no tree store

#### Scenario: Tree focus keeps the active pane
- **WHEN** the left pane is active and `tree.focus` moves focus to the shared tree
- **THEN** the workspace still reports the left pane as active, and pane commands dispatched after focus returns apply to the left pane

### Requirement: Folder contents are read only on demand
A node's subfolders SHALL be read only when (a) the node is expanded by a command, (b) the node is reloaded by a command, or (c) the node is the tree root or a strict ancestor of the followed folder and is not loaded yet. The followed folder itself SHALL NOT be read by the tree on reveal; it SHALL stay collapsed until expanded. The tree MUST NOT read the contents of siblings, of children of a newly loaded node, or of any node that is not expanded or on the reveal path. Each read SHALL be a listing-engine enumeration of that one folder under the budget `listing-deadlines` selects, keeping only entries the listing reports as directories or as links to directories, and MUST NOT issue per-entry metadata calls.

#### Scenario: Expanding reads exactly one folder
- **WHEN** a loaded node `/proj` shows subfolders `a`, `b` and `c`, and `tree.expand` runs on `a`
- **THEN** the counting provider records one list call, for `/proj/a`, and `b` and `c` remain `not_loaded`

#### Scenario: Reveal reads only missing ancestors
- **WHEN** the tree root is `/`, nothing is loaded, and the followed pane navigates to `/home/u/proj/src`
- **THEN** the provider records list calls for `/`, `/home`, `/home/u` and `/home/u/proj` only, and `/home/u/proj/src` is shown collapsed with the tree cursor on it

#### Scenario: Already loaded ancestors are not read again
- **WHEN** the reveal above has completed and the followed pane navigates to `/home/u/proj/docs`
- **THEN** the provider records no tree list call, and the cursor moves to `docs`

#### Scenario: Files and unresolved links are not nodes
- **WHEN** a folder contains a file, a subfolder, a link reported as pointing to a directory, and a link whose target kind is not reported
- **THEN** only the subfolder and the directory link become nodes, and no metadata call is made for the other link

### Requirement: Node loads are scheduled, bounded and cancellable
The store SHALL run at most 4 node loads at a time per workspace and at most 2 per serving mount. Expand and reload of the node under a tree cursor SHALL start before reveal loads, and reveal loads before other queued loads. Collapsing a node whose load is queued or running SHALL cancel that load, and a reveal load SHALL be cancelled when the followed folder no longer lies under the node. A cancelled load SHALL leave the node `not_loaded` and record no error. A provider call that a cancelled load already started SHALL keep counting toward both limits until it returns, so cancelling never lets more provider calls run than the limits allow. Node loads MUST NOT run on, wait for, or delay any pane's listing session.

#### Scenario: Collapse cancels a stalled load
- **WHEN** a node's provider stalls past the stall threshold on the test clock and the node is collapsed
- **THEN** the load is cancelled and the node reports `not_loaded` with no error; the stalled provider call holds its slot until it returns, and the next queued load starts after that

#### Scenario: Concurrency stays bounded
- **WHEN** ten nodes on one mount are expanded while their provider is delayed
- **THEN** at most 2 loads for that mount are running at any time and the rest are queued

#### Scenario: Pane listing is not delayed by tree loads
- **WHEN** four tree loads are stalled and the followed pane navigates to a new folder
- **THEN** the pane's listing session opens and lands batches exactly as it does with the tree off

### Requirement: Tree memory and windows are bounded
The store SHALL keep at most 10,000 subfolders per node, choosing the first 10,000 in tree order while streaming, and SHALL report the node as `truncated` with the omitted count. The store SHALL hold at most 100,000 retained tree nodes per workspace, counting each loaded node and each subfolder row it keeps; beyond that it SHALL evict, least recently used first, collapsed branches that no view displays and that lie on no reveal path. An evicted node SHALL return to `not_loaded` and load again on its next expand. When displayed and reveal-path nodes leave too little room for a finished load, the node SHALL keep the subfolders that fit in tree order and report `truncated` with the omitted count. A tree window query SHALL return at most 256 rows.

#### Scenario: Huge folder is truncated with a count
- **WHEN** a folder with 12,000 subfolders is expanded
- **THEN** the node holds 10,000 children in tree order and reports `truncated` with 2,000 omitted

#### Scenario: Eviction never removes visible nodes
- **WHEN** the node limit is exceeded while a view shows an expanded branch
- **THEN** only collapsed, undisplayed branches are evicted and every visible row remains

#### Scenario: Window respects its bound
- **WHEN** 5,000 rows are visible and a window of 1,000 is requested
- **THEN** the result holds at most 256 rows and reports the total of 5,000

### Requirement: Nodes report provider state truthfully
Every node SHALL report one state: `not_loaded`, `loading` with phase `streaming`, `slow` or `stalled`, `expanded`, `collapsed`, `no_subfolders`, `truncated`, `failed` with a typed error, or `unavailable` with a typed reason. Slow and stalled phases SHALL follow `listing-deadlines` on the injected clock. A node under a remote connection that is disconnected or a mount that no longer exists SHALL report `unavailable`. The tree MUST NOT connect a remote, mount an archive, or schedule retries of its own; a failed or unavailable node SHALL load again only through expand or reload.

#### Scenario: Failed load is typed and retryable
- **WHEN** `FakeVfs` injects a permission error for `/srv/locked` and the node is expanded
- **THEN** the node reports `failed` with the typed permission error, and a later `tree.reload` after the fault is cleared loads it

#### Scenario: Disconnected remote is unavailable, not retried
- **WHEN** the followed pane's remote connection drops while tree nodes under it are loaded
- **THEN** expanding one of them reports `unavailable` with the typed reason, and no provider call or reconnect is made by the tree

#### Scenario: Empty folder has no subfolders
- **WHEN** a node whose folder contains only files finishes loading
- **THEN** the node reports `no_subfolders`

### Requirement: The tree is rooted at the followed location and follows its folder
A view's root SHALL be the place the followed tab's breadcrumb trail starts, decided from the cached Location registry without probing: a Network or Remote Location's root when one covers the route, otherwise the enclosing mount's root. Where the breadcrumb's first entry is not a listable folder (the Windows drive list `/`), the root SHALL be the followed route's drive. A shared view SHALL follow the active pane's active tab, a side view its own pane's active tab, and a tab view its own tab. When the followed folder changes, the view SHALL reveal it by expanding the root and its ancestors and moving the tree cursor to it. When the followed route is inside an opened archive, the archive file SHALL appear as a node on the reveal path only, with children read through the existing archive mount. A followed route that is not a folder route (for example the network catalogue) SHALL show a typed `no_folder_tree` state. Ancestors of the followed folder SHALL be shown even when hidden; other hidden folders SHALL be shown only when the followed tab shows hidden entries. Children SHALL be ordered by the listing engine's natural, case-insensitive name order.

#### Scenario: Shared tree follows the active pane
- **WHEN** the left pane is in `C:\work` and the right pane in `D:\media`, and the active pane switches from left to right
- **THEN** the shared view's root becomes `D:\` and its cursor is on `media`

#### Scenario: Remote root is the connection
- **WHEN** the followed pane is in `/var/log` on a saved SFTP connection
- **THEN** the root row is the connection's Location label and no row names a path above the connection root

#### Scenario: Hidden ancestor stays visible
- **WHEN** hidden entries are off and the followed pane is in `/home/u/.config/app`
- **THEN** `.config` is shown as an ancestor, and other hidden folders in `/home/u` are not

#### Scenario: Archive on the reveal path
- **WHEN** the followed pane has entered `/data/backup.zip/photos`
- **THEN** the tree shows `data`, then `backup.zip` as an archive node, then `photos`, and reads `backup.zip`'s children from the existing mount without mounting again

### Requirement: Loaded nodes reconcile from events core already has
Loaded nodes SHALL be updated without provider reads from (a) a completed pane listing of the same folder, whose folder rows replace the node's children, and (b) watch patches of a pane listing for that folder that add, remove or rename folders. When a Quickthorn operation job creates, renames, moves or deletes a folder under a loaded node, that node SHALL be marked stale and reloaded if it is expanded and displayed, otherwise on its next expand. The tree SHALL NOT register OS file watchers of its own.

#### Scenario: Pane watch patch updates the tree
- **WHEN** the followed pane shows `/proj`, `/proj` is loaded in the tree, and a folder `new` appears through the pane's watch stream
- **THEN** `new` appears under `/proj` in the tree and the provider records no tree list call

#### Scenario: Quickthorn mkdir updates an expanded node
- **WHEN** `/proj` is expanded in the tree and a Quickthorn job creates `/proj/build`
- **THEN** `/proj` reloads once and `build` appears

### Requirement: Tree commands drive navigation and focus
The command registry SHALL provide `tree.panel_cycle`, `tree.pane_toggle`, `tree.focus`, `tree.unfocus`, `tree.cursor` (moves `up`, `down`, `home`, `end`, `page_up`, `page_down`, `parent`), `tree.expand`, `tree.collapse`, `tree.open` with `target` `default` or `other`, and `tree.reload`. Node commands SHALL accept an optional view and an optional node id or `path` and otherwise act on the focused view's cursor node. `tree.expand` on an expanded node SHALL move the cursor to its first child; `tree.collapse` on a collapsed node SHALL move the cursor to its parent. Moving the tree cursor MUST NOT navigate any pane.

#### Scenario: Right then Left
- **WHEN** the cursor is on collapsed `src` and `tree.expand` runs twice after its load completes, then `tree.collapse` runs twice
- **THEN** the cursor moves to `src`'s first child, then back to `src`, and `src` ends collapsed

#### Scenario: Cursor moves never navigate
- **WHEN** the tree cursor moves over five folders
- **THEN** no pane's path changes and no pane listing is opened

### Requirement: Opening a node uses shared folder activation
`tree.open` SHALL capture the node's route and the target pane and tab and activate it through shared folder activation, with its failure, same-folder and stale-intent rules. Target `default` SHALL be the followed pane for a tree panel and the other pane for an in-pane tree; target `other` SHALL be the opposite. Opening from an in-pane tree into its own tab SHALL leave tree mode. Opening from a temporary tree shown by `tree.focus` SHALL close that tree and return focus to the target pane. A node inside a mount that no longer exists SHALL fail with a typed unavailable error and change no tab.

#### Scenario: Open in the other pane keeps the source
- **WHEN** the shared tree follows the left pane, which has two selected files, and `tree.open {"target":"other"}` runs on `/proj/docs`
- **THEN** the right pane opens `/proj/docs`, and the left pane's path, selection and active state are unchanged

#### Scenario: Missing local folder leaves the pane alone
- **WHEN** a loaded node's folder was deleted outside Quickthorn and `tree.open` runs on it
- **THEN** activation fails with the typed not-found error, the target tab keeps its path and history, and the node is marked stale

### Requirement: The tree is drivable headless
`quickthorn-cli workspace` SHALL provide `query tree <shared|left|right|tab:ID> [--offset N] [--len N]`, printing one `tree: <json>` window, and `wait-tree`, which waits until no node load is queued or running. Every tree command SHALL be reachable with `exec tree.* [<json>]` and through the typed `FolderTree` query and command path, so a script can expand, open and observe the tree without a frontend.

#### Scenario: Script explores and opens a folder
- **WHEN** a script sets the layout to `shared`, expands `/proj/a` by path, runs `wait-tree`, queries the tree, and opens `/proj/a/x` in the other pane
- **THEN** the tree JSON lists `x` under `a` with `b` still `not_loaded`, and `query path right` prints `/proj/a/x`
