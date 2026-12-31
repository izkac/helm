# file-interchange Specification

## Purpose
Define how files move between Quickthorn and other applications through the system clipboard and drag and drop, without losing or duplicating the originals.

## Requirements

### Requirement: Native file clipboard interoperability
The desktop SHALL offer Copy, Cut and Paste for files using native file-list clipboard formats on supported desktop platforms. Selection SHALL take precedence over cursor, empty or stale sources SHALL be refused, and OS handoffs SHALL require real OS-accessible paths. Requests SHALL be bounded by count and bytes and preserve exact paths. Ctrl+C/X/V SHALL apply to files only when a text-editing control does not own the input.

#### Scenario: Copy between Quickthorn and the system file manager
- **WHEN** files are copied in either application and pasted into the other
- **THEN** the receiving application obtains the exact file paths and copies the files without deleting the sources

#### Scenario: Windows clipboard offers copy and shortcut creation
- **WHEN** a native Windows file list specifies both `DROPEFFECT_COPY` and `DROPEFFECT_LINK` as its preferred drop effect
- **THEN** Quickthorn accepts the offer as a copy and preserves the source files

#### Scenario: Cut is a deferred move
- **WHEN** Cut is invoked and paste is cancelled, refused, or fails
- **THEN** Cut itself has removed no source, successful moves are accounted for, and clipboard handling does not repeat a destructive move or overwrite a newer clipboard owner

#### Scenario: Accepted Cut cannot submit a second move
- **WHEN** a pasted Cut has returned an accepted queue job and the same offer is pasted again
- **THEN** Quickthorn refers to that job without resubmitting or automatically resuming it, including after failure, cancellation or a partial result

#### Scenario: Clipboard replacement survives completion
- **WHEN** a move completes after another application or user action has replaced the clipboard
- **THEN** reconciliation preserves that replacement; automatic clearing is allowed only where the platform can preserve ownership atomically, after completion without skipped or failed items

### Requirement: Imports use queued operations
Clipboard pastes and external file drops SHALL submit explicit sources and a captured destination through Quickthorn's existing operation engine. Conflict decisions, errors, progress and supported undo SHALL retain existing semantics. A stale destination SHALL be refused rather than silently redirected. Clipboard URLs or arbitrary text MUST NOT become shell instructions or implicit remote downloads.

#### Scenario: Paste creates a real queued copy
- **WHEN** an external file list is pasted into the active pane
- **THEN** a queued copy produces matching destination content and the normal conflict policy applies

#### Scenario: Slow source preparation does not block navigation
- **WHEN** an imported source's metadata or recursive operation scan is held pending
- **THEN** import has returned a queued job and listing queries and navigation remain available

#### Scenario: Unsupported data does no work
- **WHEN** malformed file lists, unsupported URI schemes, or invalid destinations are submitted
- **THEN** Quickthorn reports an actionable refusal and creates no mutation job

### Requirement: OS drag handoffs
Quickthorn SHALL export OS-accessible files through native file drag data and accept external OS file drops at a hovered real child directory or, over background/ordinary files, the pane's current directory. External imports SHALL default to copy when the platform does not reliably expose move intent. Export cancellation SHALL not delete sources. Existing internal copy and Shift-move behavior SHALL remain available, with temporary feedback naming the actual destination and no hover-to-open folder navigation. Synthetic parent rows SHALL refuse drops. Core SHALL validate the captured destination and refuse stale/replaced targets rather than redirecting to the pane root.

#### Scenario: Drag to another application
- **WHEN** a local file is dragged from Quickthorn into an editor or upload target
- **THEN** the target receives a native file reference, and cancellation leaves the source untouched

#### Scenario: External drop into a pane
- **WHEN** OS file paths are dropped over a pane
- **THEN** Quickthorn queues a copy to the captured hovered child directory or pane directory according to the drop position and clears drop feedback on every terminal path

#### Scenario: External drop uses the highlighted child
- **WHEN** native OS file paths are dropped on a valid child directory
- **THEN** resulting files land inside that child and retain existing import conflict and ownership semantics

### Requirement: Pending cut is visible without becoming selection state

Native Copy/Cut staging SHALL retain file marks. While Quickthorn can identify its owned Cut offer, the source rows SHALL show a pending-cut state distinct from selection, including an accessible description. Completed moved sources SHALL lose that state; outstanding sources SHALL remain identifiable until the offer is replaced or cleared. Re-pasting an accepted Cut SHALL refer to its existing job, never submit a second destructive move. Completion MUST NOT overwrite a newer clipboard owner; clearing after completion SHALL retain the existing atomic-ownership restriction.

#### Scenario: Cut does not delete or clear marks
- **WHEN** the user cuts marked files but has not pasted
- **THEN** sources remain on disk, marks remain and pending-cut state is visible

#### Scenario: Partial move is not resubmitted
- **WHEN** a pasted Cut partially succeeds and the user pastes the same offer again
- **THEN** the original job is referenced and outstanding sources remain distinguishable without another move

#### Scenario: New owner survives
- **WHEN** another application replaces the clipboard before the move finishes
- **THEN** completion leaves that replacement untouched

#### Scenario: Unpasted cut loses ownership
- **WHEN** another application replaces an owned Cut offer before Paste
- **THEN** ownership observation removes the old pending-cut indication without requiring a job to run

#### Scenario: Older observation cannot clear a newer cut
- **WHEN** an asynchronous write failure or ownership check finishes after a newer Cut has been staged
- **THEN** the old result cannot clear the newer core offer or its pending-cut indication

#### Scenario: Recycled row is not pending cut
- **WHEN** a staged source disappears and an unrelated entry reuses its listing slot within the same enumeration
- **THEN** the unrelated entry neither renders pending-cut nor becomes a source of the old offer's operation capture

#### Scenario: Partial Cut settles independently of marks and cursor
- **WHEN** a staged Cut is pasted after its marks are cleared and the cursor moves elsewhere, and the move partially succeeds before source watch events arrive
- **THEN** the proven successful sources lose pending-cut state while skipped sources retain it, independently of the current selection and cursor

### Requirement: Favorites are a drop target that never deletes sources
Drags that start in Quickthorn and external OS file drags SHALL be droppable on available favorites through the toolbar Favorites drop menu.

At drop time, Quickthorn SHALL complete the OS drag handshake as a copy handoff that never asks the source application to delete its items. This SHALL hold whatever the later transfer request outcome, and even when that request is a Move.

Dropped external paths SHALL be validated under the existing file-interchange rules and handoff bounds before any request opens. The bounds are 16,384 entries and 8 MiB of encoded paths. A drag that started in Quickthorn SHALL use the chosen set recorded when the drag started.

Hovering the drop menu SHALL NOT navigate a pane, open a folder or resolve anything beyond in-memory favorite records. Malformed, oversized or unsupported drop data SHALL be refused with an actionable reason. No transfer request SHALL open in that case.

#### Scenario: A cancelled request cannot cause source deletion
- **WHEN** files from another application are dropped on a favorite and the transfer request is then cancelled
- **THEN** the drag handshake was completed without a delete request, the source application's files remain, and no job exists

#### Scenario: A Quickthorn Shift-drop moves only after confirmation
- **WHEN** a drag that started in a Quickthorn pane is Shift-dropped on a favorite and the Move request is confirmed
- **THEN** Quickthorn's job moves the recorded items, and the OS handshake never asked any source application to delete them

#### Scenario: Invalid drop data opens nothing
- **WHEN** a drop on a favorite carries a malformed file list, an unsupported URI scheme or more entries than the handoff bound
- **THEN** an actionable refusal is shown and no transfer request or job is created

### Requirement: Windows network file imports

On Windows, clipboard paste and external file drop SHALL accept valid native UNC paths, including their extended-length form, as explicit sources. Quickthorn SHALL access them through the OS filesystem using the supplied server and share. Path conversion SHALL perform no network I/O.

#### Scenario: Copy a file from a share without a drive letter

- **WHEN** an external clipboard or drop offers an OS-accessible file at a UNC path
- **THEN** the queued copy reads the exact source, writes matching content into the captured destination and preserves the source

#### Scenario: Refuse malformed Windows network paths

- **WHEN** a source is a device path, a URL or contains a dot segment
- **THEN** Quickthorn refuses the import before submitting a mutation job

### Requirement: Clear the clipboard on request

`clipboard.clear` SHALL empty the system clipboard in the desktop, whichever application filled it, and SHALL then end a pending Cut without changing marks or files. When the system refuses, the desktop SHALL say so and keep the pending Cut. Headless clients SHALL only end the pending Cut. The terminal UI SHALL refuse the command and state that nothing was cleared.

#### Scenario: Another application's content is cleared
- **WHEN** another application filled the clipboard and the user runs Clear Clipboard
- **THEN** the clipboard is empty

#### Scenario: A pending Cut ends
- **WHEN** files are cut but not pasted and the user runs Clear Clipboard
- **THEN** the rows lose their pending-cut state, marks remain and no file changes

### Requirement: Desktop copies follow the clipboard privacy settings

Every copy the desktop makes, including text the user selects and copies, SHALL follow `clipboard.clear_after` and `clipboard.skip_history`. When `clear_after` is not `off`, the desktop SHALL clear its own copy after that time, or when it exits, and SHALL leave the clipboard alone when the copy has been replaced. A Paste in progress SHALL finish first. When `skip_history` is on, copies SHALL carry the platform's mark that asks clipboard histories not to keep them. Password fields SHALL NOT become copyable.

#### Scenario: An old copy is cleared
- **WHEN** `clear_after` is `30s`, the user copies a path and nothing else is copied for 30 seconds
- **THEN** the clipboard is empty

#### Scenario: A newer copy survives the timer
- **WHEN** another application copies something before the time is up
- **THEN** that content stays

#### Scenario: Both settings are off
- **WHEN** the user copies with the default settings
- **THEN** the copy carries no mark and stays until something replaces it
