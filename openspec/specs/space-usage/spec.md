# space-usage Specification

## Purpose
Space usage answers "what takes up the most space in this folder?" inside the normal file panel. It runs one remembered, recursive scan of a local folder. Every subfolder shows live progress, each row shows its share of the folder total, and the results stay available while the user drills down. Quickthorn pays nothing for this until the user starts a scan.

## Requirements

### Requirement: A space-usage scan starts on the active local folder
Quickthorn SHALL expose `select.calculate_all_dir_sizes`. When it runs in a file listing whose folder is served by the local-disk provider, Quickthorn SHALL start a background recursive scan rooted at that folder and return without waiting on any part of the walk. The command MUST NOT change selection marks, the cursor, or the sort. When the active tab shows find results, is unavailable, or is served by any provider other than the local disk, the command SHALL refuse with a typed error and start nothing.

#### Scenario: The command returns before the walk finishes
- **WHEN** `select.calculate_all_dir_sizes` runs in a local folder whose provider blocks on its first listing
- **THEN** the command returns, and a window query issued right after it returns rows without waiting on that listing

#### Scenario: Selection, cursor and sort are untouched
- **WHEN** two entries are selected, the cursor is on a third and the view is sorted by name, and the scan runs to completion
- **THEN** the same two entries are selected, the cursor is on the same entry, and the sort is still by name

#### Scenario: Non-local folders are refused
- **WHEN** the command runs in an SFTP, SMB, archive or find-results view
- **THEN** it fails with a typed "space usage is available on local disks only" error and no scan starts

### Requirement: Per-folder progress is visible while the scan runs
While a scan covers the folder a tab shows, each directory row of that folder SHALL report one of these states:
- `queued`: not started.
- `scanning`: started; carries the bytes found so far.
- `done`: complete; carries the exact recursive total.
- `incomplete`: finished with at least one unreadable subtree; carries the bytes that could be read, as a lower bound.
- `excluded`: a symlink, a junction or another volume; not walked.
- `stale`: changed since it was scanned.

The window SHALL also report how many of the folder's direct subfolders are finished, how many there are, and whether the scan as a whole is running, finished or cancelled. Progress notifications MUST be coalesced to at most four per second per scan, and the final state MUST be signalled without that delay.

#### Scenario: A row moves from queued to done
- **WHEN** a folder has subfolders `a` and `b`, and a scan of that folder has finished `a` but not started `b`
- **THEN** a window query reports `a` as `done` with its exact total, `b` as `queued`, and 1 of 2 direct subfolders finished

#### Scenario: Bytes found so far grow while scanning
- **WHEN** a subfolder with many nested files is being walked
- **THEN** successive window queries report it as `scanning`, and its bytes found so far never decrease

#### Scenario: Progress notifications are coalesced
- **WHEN** a scan finishes 10 000 small directories within one second
- **THEN** at most four progress notifications are published for that second, and the completion notification follows the last folder without the coalescing delay

### Requirement: Totals follow documented counting rules
A `done` total SHALL equal the sum of the logical sizes of every regular file reachable under the directory without following symlinks or junctions and without entering another volume. A hard-linked file SHALL count once per directory entry. A symlink or junction SHALL NOT be followed, and SHALL be reported as `excluded` rather than as a read failure. A subtree that cannot be read SHALL make every directory above it `incomplete` rather than count as zero. Cancelling SHALL keep finished subtrees `done` and mark unfinished ones `incomplete`.

#### Scenario: Totals match a naive recursive sum
- **WHEN** a generated tree of nested directories and files is scanned to completion
- **THEN** every directory's `done` total equals the sum of the file sizes beneath it, computed independently (property test)

#### Scenario: A symlinked directory is not followed
- **WHEN** a folder contains a directory symlink or junction that points at a large tree
- **THEN** that entry is reported as `excluded`, and none of the target's bytes are added to any total

#### Scenario: An unreadable subtree makes its ancestors incomplete
- **WHEN** `/r/a/secret` cannot be listed and the rest of `/r` can
- **THEN** `/r/a` and `/r` are reported as `incomplete`, each carrying the bytes that could be read

#### Scenario: Cancelling keeps finished branches
- **WHEN** a scan is cancelled after `/r/a` finished but before `/r/b` did
- **THEN** `/r/a` stays `done` and `/r/b` is `incomplete`

### Requirement: Completed totals land on listing rows
When a directory's total becomes `done`, Quickthorn SHALL write that exact total into the `size` of every open listing row for that directory, and mark the row `dir_size_computed`. Several completions for the same listing SHALL land as one batch with one view rebuild. When a folder inside the retained tree is listed again (navigation, refresh, Rescan, or a watch re-insert), its directory rows SHALL receive their `done` totals as they land, without another walk. Directories in `stale` or `incomplete` state SHALL still supply their scanned or counted bytes as an approximate sort key for `SortKey::Size` (so large active or partially unreadable folders rank accurately instead of sinking to the bottom), while keeping `dir_size_computed = false` so the selection summary never counts them as known bytes. Totals that are `queued`, `scanning`, or `excluded` MUST NOT set `dir_size_computed` and MUST sort after sized directories in both directions.

#### Scenario: Size sort ranks scanned folders by their totals
- **WHEN** a scan of the tab's folder completes and the view is sorted by size, descending
- **THEN** the directory rows appear in descending order of their scanned totals

#### Scenario: Completions are batched
- **WHEN** 500 direct subfolders of an open folder complete within one coalescing interval
- **THEN** the listing rebuilds its view at most once for that batch, not once per subfolder (asserted by counting rebuilds)

#### Scenario: Partial totals stay out of the selection summary
- **WHEN** a selected directory is `incomplete`
- **THEN** its row reports `dir_size_computed = false`, and the selection summary counts its size as unknown

### Requirement: Rows report their share of the folder total
For a folder covered by a scan, every row except the parent entry SHALL report its share of the folder's total in basis points (0–10 000). This covers files and directories alike. The folder total SHALL include every entry, including hidden entries and entries the active filter hides. A share SHALL be absent while the folder total is still being scanned or is zero. When the folder total or a row's total is `stale` or `incomplete` (with counted bytes greater than zero), the share SHALL be reported against the counted total and flagged as approximate.

#### Scenario: A large file stands out among folders
- **WHEN** a scanned folder totals 100 GiB and holds a 40 GiB file next to several small subfolders
- **THEN** that file's row reports a share of 4 000 basis points

#### Scenario: Filtered entries still count toward the total
- **WHEN** a quick filter hides a 10 GiB subfolder of a scanned 20 GiB folder
- **THEN** each visible row's share is computed against 20 GiB

#### Scenario: No share while scanning
- **WHEN** the folder's total is still being scanned, or is zero
- **THEN** no row of that folder reports a share

#### Scenario: Incomplete folder reports approximate shares
- **WHEN** a folder finishes `incomplete` with counted bytes greater than zero
- **THEN** finished, stale, and incomplete rows report shares against the counted total with `approximate = true`, while incomplete directory rows keep `dir_size_computed = false`

### Requirement: Drilling down reuses the retained scan
Entering a folder inside the retained tree SHALL show the scan state of that folder's subfolders on the first window after enumeration, mid-scan included. This MUST NOT start a second walk of any subtree the scan has already covered or is covering. Returning to a parent folder SHALL show its totals again in the same way.

#### Scenario: Drill-down performs no extra walk
- **WHEN** a scan of `/r` completes, and the tab then enters `/r/a` and returns to `/r`
- **THEN** the provider receives no listing call for any directory under `/r/a` beyond the pane's own listing of `/r/a` and `/r` (asserted by counting provider calls)

#### Scenario: Entering a folder mid-scan shows its progress
- **WHEN** the tab enters `/r/a` while the scan is still walking `/r/a/x`
- **THEN** the window reports `/r/a/x` as `scanning`, and its finished siblings as `done`

### Requirement: Retained results track changes honestly
Quickthorn SHALL report when the retained scan finished.

A change observed by the watcher of an open folder SHALL mark the scan's affected entries stale:
- A created entry, or a modified file, marks the containing folder and all its ancestors `stale`.
- A deleted directory whose total is `done` and fresh SHALL be subtracted exactly from every ancestor, which stay fresh.
- Any other deletion marks the containing folder and its ancestors `stale`.

A watch `Modified` for a directory MUST NOT mark it stale by itself. On Windows, the scan's own walk produces such events. A watcher `Rescan` notice SHALL mark the whole watched folder and its ancestors `stale`. Changes in folders that no open tab watches are not detected; the retained results for those are best effort until a rescan. Results from a superseded rescan generation MUST NOT clear a newer `stale` mark.

#### Scenario: Deleting a scanned folder keeps the totals exact
- **WHEN** a completed scan of `/r` is retained, and a 3 GiB subfolder `/r/old` is deleted from a pane showing `/r`
- **THEN** `/r`'s total drops by exactly 3 GiB, and `/r` remains `done`

#### Scenario: A new file marks the branch stale
- **WHEN** a file is created in an open folder `/r/a/b` covered by a completed scan
- **THEN** `/r/a/b`, `/r/a` and `/r` are reported `stale`, and their rows stop reporting `dir_size_computed`

#### Scenario: The scan's own directory echoes do not mark it stale
- **WHEN** the scan walks a folder and the watcher reports `Modified` for that folder with nothing else changed
- **THEN** no entry is marked stale

#### Scenario: A late result cannot hide a newer change
- **WHEN** a rescan of `/r/a` is in flight, a watcher marks `/r/a/b` stale, and the in-flight walk then reports a total for `/r/a/b` that it read before the change
- **THEN** `/r/a/b` stays `stale`

### Requirement: Retained memory is bounded
The retained scan SHALL keep per-directory records only, and MUST NOT keep a record per file. It SHALL stop keeping detail once a fixed directory-record limit is reached. The scan SHALL still finish and report exact totals for every directory it does keep. A directory whose own children were not kept SHALL report that its detail was not retained, and MUST NOT show stale or invented child figures. Rescanning there brings the detail back.

#### Scenario: Totals stay exact past the record limit
- **WHEN** a tree has more directories than the record limit and is scanned to completion
- **THEN** the retained record count does not exceed the limit, and the root total equals the independently computed sum

#### Scenario: Unretained detail is reported as such
- **WHEN** the user enters a folder whose children were not kept
- **THEN** its subfolder rows carry no usage state, and the window reports that detail was not retained for this folder

### Requirement: Space usage costs nothing until a scan starts
Until the first `select.calculate_all_dir_sizes` of a workspace, and after the last scan is cleared, Quickthorn SHALL hold no space-usage state. Under those conditions, Quickthorn MUST NOT perform space-usage work in listing enumeration, watch handling or window queries, and no window SHALL carry a usage decoration. A running scan MUST NOT block command dispatch or window queries on its I/O. It SHALL use a fixed, small number of worker threads, independent of folder width.

#### Scenario: Idle workspaces do no usage work
- **WHEN** a workspace lists folders, applies watch events and answers window queries without ever starting a scan
- **THEN** the space-usage lookup counter stays at zero, and no window carries a usage decoration

#### Scenario: Queries stay responsive during a scan
- **WHEN** a scan is walking a provider whose listings block
- **THEN** window queries for every tab return without waiting on those listings

#### Scenario: Worker count is fixed
- **WHEN** a scan runs over a folder with 10 000 direct subfolders
- **THEN** the number of concurrent scan listings never exceeds the fixed worker count

### Requirement: Space usage is drivable headlessly
Every space-usage behavior SHALL be reachable through `quickthorn-cli workspace`: starting a scan, waiting for it to finish, navigating, querying windows with their usage decoration, rescanning and clearing.

#### Scenario: CLI drill-down product loop
- **WHEN** a `quickthorn-cli workspace` script starts a scan of a local fixture tree, waits for it to finish, enters a subfolder and queries the window
- **THEN** the window reports `done` totals for that subfolder's children that equal the fixture's file sizes, and no second walk ran

### Requirement: Independent space usage scans in both panes
Quickthorn SHALL retain at most one scan per pane and share covered results across tabs and panes until exit. A calculation inside a retained tree SHALL refresh just that subtree and propagate ancestor totals. Starting an unrelated scan SHALL preserve the tree displayed in the opposite Space usage view, transferring ownership when needed. Otherwise it SHALL replace the initiating pane's root. Navigation and focus changes MUST NOT cancel scans. The palette and CLI command `select.clear_dir_sizes` SHALL clear the visible tree, or the active pane's retained tree if outside coverage. The CLI `wait-usage` SHALL wait for both scans within one timeout.

#### Scenario: Navigating away keeps the scan running
- **WHEN** a scan is running and the tab navigates to an unrelated folder and back
- **THEN** the scan has kept making progress, and the folder shows its current progress again

#### Scenario: Rescanning inside the tree updates the ancestors
- **WHEN** a completed scan is rooted at `/r`, a file under `/r/a/b` grows by 100 bytes, and the command runs in `/r/a`
- **THEN** only `/r/a` is walked again, and the totals of `/r/a` and `/r` both grow by exactly 100 bytes

#### Scenario: Two independent trees
- **WHEN** the left pane scans /a and the right scans /b
- **THEN** both windows report their own totals and clearing or replacing the right scan leaves /a intact

#### Scenario: Leaving a shared tree
- **WHEN** both views share one scan and its original pane scans an unrelated folder
- **THEN** the opposite pane retains the shared scan and its totals

#### Scenario: Replacing a scan in the same pane
- **WHEN** the same pane starts scans of two unrelated roots in succession
- **THEN** the first scan stops and its results are discarded

#### Scenario: Clearing the last scan
- **WHEN** the last running scan is cleared
- **THEN** late completions cannot restore totals and subsequent queries have no usage decoration
