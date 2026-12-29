# trash-browser Specification

## Purpose
TBD - created by archiving change trash-browse-and-restore. Update Purpose after archive.

## Requirements

### Requirement: Trash opens as a typed pane route
`quickthorn-core` SHALL let a tab show the current user's OS trash through a typed `Trash` pane route, opened by `trash.open` for an addressed or active pane. The Trash route SHALL own its inventory session, sort, filter, selection and row cursor by item key. It SHALL NOT own a `ListingSession`, a file cursor or a VFS path. Trash SHALL NOT be registered as a Location. The Locations switcher in each frontend SHALL offer a pinned Trash entry that dispatches `trash.open`. Back and Forward SHALL treat the Trash route like other typed routes in the tab's bounded history.

#### Scenario: Open Trash in the active pane
- **WHEN** `trash.open` is dispatched for the left pane while it shows a File route
- **THEN** the left active tab's route becomes Trash, the previous File route is pushed onto its back history, and the right pane is unchanged

#### Scenario: Back returns to the folder
- **WHEN** the user goes Back from a Trash route opened from `/home/u/docs`
- **THEN** the tab returns to the File route `/home/u/docs` and its cursor

#### Scenario: Trash is not a Location
- **WHEN** `locations.list` is queried while a Trash route is open
- **THEN** no Location with a trash kind or trash root is returned

### Requirement: The trash inventory is bounded and kept off the listing path
Core SHALL enumerate the trash only when a Trash route opens, when it is refreshed explicitly, or after a Quickthorn trash, restore or purge job settles. Enumeration SHALL run off the workspace lock and SHALL reconcile by session generation. A result that arrives after the user has left the route MUST NOT replace another route. Core SHALL hold at most 100,000 rows. When there are more items, it SHALL retain the most recently deleted ones and report `truncated` together with the total number seen. Windows SHALL default to 64 rows, SHALL allow at most 256, and SHALL answer length 0 with the count only. An oversized request SHALL return a typed bound error. Ordinary File listings, Locations queries and pane chrome MUST NOT read trash directories or the Recycle Bin.

When a Trash route first loads a large trash, core SHALL show the first rows it has read while it reads the rest, with the window still reporting `loading`. Emptying the trash SHALL be refused until loading has finished. A refresh SHALL keep the previous rows until it has finished.

#### Scenario: A large trash shows its newest rows early
- **WHEN** a trash of 5,000 items is opened and 3,000 have been read
- **THEN** the window holds those rows and reports `loading`, `trash.empty` is refused, and the full 5,000 follow under a new generation

#### Scenario: Ordinary listing performs no trash I/O
- **WHEN** a File route is listed and the Locations switcher is opened against an instrumented FakeTrash
- **THEN** the fake records zero inventory reads

#### Scenario: Stress inventory stays bounded
- **WHEN** a FakeTrash seeded with 150,000 items is opened as a Trash route
- **THEN** core retains 100,000 rows, which are the most recently deleted ones, reports `truncated` with 150,000 seen, and a window request for 257 rows returns a typed bound error

#### Scenario: Late enumeration does not hijack a route
- **WHEN** the user leaves the Trash route before its enumeration finishes and the late result arrives
- **THEN** the tab keeps its new route and no Trash rows are attached to it

### Requirement: Trash rows show origin and deletion and are addressed by item identity
Each Trash row SHALL carry the following: an opaque key minted by the platform; a display name; the original location (or unknown); the deletion time (or unknown); the size in bytes (or unknown); the item kind; and the source trash it came from. Sorting SHALL support name, original location, deleted date and size. Deleted date SHALL be the default, newest first, with unknown values last. Quick filter SHALL match the name and the original location. Actions SHALL address rows by key. Display text MUST NOT select a row. Rows that share a name or an original path SHALL remain distinct rows. Core SHALL also report the status of each source: complete, partial, timed out, unreadable or not checked.

#### Scenario: Same-name items stay distinct
- **WHEN** the trash holds two items named `report.txt` from different folders, and a third `report.txt` deleted later from the first folder
- **THEN** the window shows three rows with distinct keys, each with its own original location and deletion time

#### Scenario: Orphaned payload is shown honestly
- **WHEN** a freedesktop trash holds a payload with no matching `.trashinfo`
- **THEN** its row reports an unknown original location, and restore-to-original is unavailable for it while restore-to-folder and purge remain available

#### Scenario: A slow source does not block the view
- **WHEN** one Linux mount trash exceeds its deadline while the home trash completes
- **THEN** the home trash rows are shown and that source is reported as timed out

### Requirement: Restore returns chosen items to their original paths without overwriting
`trash.restore` SHALL submit one queued restore job for the chosen Trash rows, captured with the route's inventory generation and selection revision. Each item SHALL be restored only after its platform identity has been re-verified. An item that is missing, or whose identity changed, SHALL fail with `MissingOrSpent` and SHALL NOT change anything else. When the destination is occupied, the job SHALL park with the choices Skip (with apply-to-all), Restore with another name, and Cancel. Overwrite MUST NOT be offered, and the occupying entry MUST remain byte-identical. Missing parent folders under an existing ancestor SHALL be recreated, and the job result SHALL list them. An unavailable original volume SHALL fail the item with a typed reason.

#### Scenario: Put back an item deleted by another application
- **WHEN** an item that another application trashed (so Quickthorn holds no receipt) is restored from the Trash view
- **THEN** it reappears at its original path with identical content, and its row disappears after the refresh

#### Scenario: Occupied original path parks instead of overwriting
- **WHEN** a new file exists at the original path of a chosen item
- **THEN** the job parks with Skip, Restore with another name and Cancel; choosing Skip leaves both the new file and the trash item untouched

#### Scenario: Two twins chosen together
- **WHEN** two trashed items with the same original path are restored in one job
- **THEN** the first one is restored and the second one parks as a destination collision

#### Scenario: Restored from elsewhere meanwhile
- **WHEN** another application restores a listed item before the job reaches it
- **THEN** that item fails with `MissingOrSpent`, and the other items in the job proceed

### Requirement: Restore can target the opposite pane's folder
`trash.restore_to` SHALL restore the chosen items into a captured destination folder. By default that folder is the opposite pane's File route. The destination MUST resolve to an OS path; otherwise the command SHALL refuse with `DestinationNotLocal` and queue nothing. Collisions SHALL follow the same no-overwrite choices as `trash.restore`. Where the platform cannot move an item to the destination without copying it, the item SHALL fail with `CrossVolume` and remain in the trash.

#### Scenario: Restore into the other pane
- **WHEN** the right pane shows `/home/u/recovered` and `trash.restore_to` runs for one chosen file in the left Trash view
- **THEN** the file appears in `/home/u/recovered` under its original name and leaves the trash

#### Scenario: Remote destination refuses
- **WHEN** the opposite pane shows an SFTP folder
- **THEN** `trash.restore_to` returns `DestinationNotLocal` and no job is queued

#### Scenario: Linux cross-filesystem restore refuses
- **WHEN** a home-trash item is restored to a folder on a different Linux file system
- **THEN** the item fails with `CrossVolume`, stays in the trash, and the reason suggests restoring it to its original location first

### Requirement: Permanent delete from Trash and Empty Trash always confirm
`trash.purge` (the chosen rows) and `trash.empty` (every listed row) SHALL refuse an unconfirmed call with the typed `ConfirmationRequired` error, whose text states that the deletion is permanent and names the items or their count. Neither `safety.confirm_trash` nor `safety.confirm_permanent_delete` SHALL disable this refusal. `trash.empty` SHALL plan exactly the items in the inventory generation that was confirmed: items trashed later MUST NOT be deleted. A truncated inventory SHALL refuse `trash.empty` with `InventoryTruncated`. Each purge item SHALL re-verify identity before deleting.

#### Scenario: Unconfirmed purge deletes nothing
- **WHEN** `trash.purge` is dispatched without confirmation and with both confirmation settings off
- **THEN** a typed confirmation-required error naming the item is returned, and the item remains in the trash

#### Scenario: Empty spares later arrivals
- **WHEN** `trash.empty` is confirmed for a 3-item inventory, and a fourth item is trashed before the job runs
- **THEN** the three listed items are permanently deleted and the fourth remains

#### Scenario: Truncated inventory cannot be emptied
- **WHEN** `trash.empty` is dispatched while the inventory reports `truncated`
- **THEN** it returns `InventoryTruncated` and queues nothing

### Requirement: Delete chords in the Trash view route to confirmed permanent delete
On a Trash route, core SHALL dispatch these chords as follows:
- `file.trash` (`F8`, `Delete`) and `file.delete_permanent` (`Shift+Delete`, `Shift+F8`) SHALL dispatch `trash.purge` for the chosen rows, always under that command's mandatory confirmation rule (never deleting unconfirmed regardless of `[safety]` settings).
- `file.move` (`F6`) SHALL dispatch `trash.restore_to` for the opposite pane.
- Other file-only commands SHALL refuse with `NotFileRoute`.

Behaviour on File routes SHALL be unchanged, and the default keymap data SHALL be unchanged.

#### Scenario: F8 in Trash asks to delete permanently
- **WHEN** `F8` is resolved and dispatched unconfirmed while a Trash row is current
- **THEN** a confirmation-required refusal for `trash.purge` is returned naming the item, no job is queued, and the item remains until confirmed

#### Scenario: Shift+Delete asks to delete permanently
- **WHEN** `Shift+Delete` is dispatched unconfirmed on a Trash row
- **THEN** a confirmation-required refusal for `trash.purge` is returned, naming the item

#### Scenario: F8 on a file route is unchanged
- **WHEN** `F8` is dispatched on a File route
- **THEN** `file.trash` behaves exactly as `os-trash` specifies

### Requirement: Trash routes are session-scoped
Session capture SHALL NOT write a Trash route to `session.toml`. A tab showing Trash SHALL be persisted at the most recent File route in its history, or at the safe local root when there is none. Trash entries SHALL be omitted from the persisted history. Reopening Quickthorn SHALL NOT enumerate the trash until the user opens a Trash route.

#### Scenario: Restart restores the folder, not Trash
- **WHEN** Quickthorn is closed while the left tab shows Trash after `/home/u/docs`, and it is then reopened
- **THEN** the left tab opens `/home/u/docs` and no trash enumeration runs

### Requirement: Unsupported platforms show an honest Trash state
When the platform inventory port reports that it is unsupported, the Trash route SHALL show no rows, together with the platform's reason. On macOS that reason SHALL say that listing and restoring require Finder. The route SHALL offer an action that opens the OS trash in the system file manager through `system-open`. Restore, purge and empty SHALL refuse with a typed `Unsupported` error.

#### Scenario: macOS points to Finder
- **WHEN** a Trash route opens on macOS
- **THEN** it reports the unsupported reason and offers Open Trash in Finder, and `trash.restore` returns `Unsupported`

### Requirement: The CLI drives Trash with JSON
`quickthorn-cli` SHALL provide `trash-bin list`, `trash-bin restore`, `trash-bin purge` and `trash-bin empty`.
- `list` SHALL support offset, limit, sort and filter, and SHALL print source status and truncation.
- `restore` SHALL take item keys, an optional `--to <folder>` and `--on-conflict skip|rename|fail`.
- `purge` and `empty` SHALL refuse without `--confirm`. `empty` SHALL support `--dry-run`, which lists what would be deleted.

Every subcommand SHALL support `--json`, SHALL use the same core commands and engine as the desktop, and SHALL support `--queue` / `--wait` like other job commands. Workspace `exec trash.*` SHALL drive the same commands. The existing `quickthorn-cli trash <PATH>` SHALL be unchanged.

#### Scenario: Trash, list and restore through the CLI
- **WHEN** a fixture file is trashed with `quickthorn-cli trash`, then found in `quickthorn-cli trash-bin list --json` by its original path, then restored with `trash-bin restore <key> --wait`
- **THEN** the JSON row carried the original path and deletion time, and the file is back at its original path with identical bytes

#### Scenario: Empty without confirm refuses
- **WHEN** `quickthorn-cli trash-bin empty --json` runs without `--confirm`
- **THEN** it exits non-zero with a typed confirmation-required error and deletes nothing

#### Scenario: Dry-run empty changes nothing
- **WHEN** `quickthorn-cli trash-bin empty --dry-run --json` runs
- **THEN** it reports the item count and bounded sample that a confirmed empty would delete, and the trash is unchanged

### Requirement: Desktop and TUI present the same core Trash state
The desktop and TUI SHALL render the Trash route from core windows. Each SHALL show the columns name, original location, deleted date and size, together with source status, truncation and the unsupported state. Each SHALL offer Restore, Restore to other pane, Delete permanently and Empty Trash through the action bar or screen actions, the context menu and the palette. They SHALL show the core confirmation text and SHALL reuse the existing conflict dialog without an Overwrite choice. The function-key bar SHALL show the Trash-route meanings of `F6` and `Shift+Delete` and SHALL show `F8` as unavailable. Frontends MUST NOT sort, filter or resolve rows themselves.

#### Scenario: Same rows in desktop and CLI
- **WHEN** the desktop and `quickthorn-cli trash-bin list --json` read the same inventory generation and sort
- **THEN** the keys, order, totals and source statuses agree
