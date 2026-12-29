# operation-undo Specification

## Purpose
TBD - created by archiving change global-file-operation-undo. Update Purpose after archive.

## Requirements

### Requirement: Undo is one global single-step action
Quickthorn SHALL maintain a bounded workspace-global LIFO undo stack (capped by `ops.undo_max_steps` and `ops.undo_backup_max_mb`) ordered by submission sequence of completed mutating jobs, plus a companion workspace-global redo stack. Both stacks MUST NOT depend on the active pane, cursor, tab, or frontend. Neither undo nor redo SHALL be available while any mutating job is active, parked, paused, or recovered.

#### Scenario: Focus changes do not change undo ownership
- **WHEN** a copy from the left pane to the right pane completes, followed by a rename, and focus moves to either pane
- **THEN** global undo targets the rename first, and after that undo completes, targets the copy second

#### Scenario: Concurrent jobs use submission order
- **WHEN** two mutating jobs were submitted in order and both have reached terminal states
- **THEN** the later-submitted job sits above the earlier-submitted job on the undo stack regardless of completion timing

### Requirement: Every safely reversible file effect has a semantic inverse
The slot SHALL contain inverse records for successful copy, move, rename,
multi-rename, create-file, make-directory, create-link, pack, and trash effects
when every successful mutating effect can be reversed safely. Skipped, refused,
and never-started items MUST NOT appear as effects. A batch with any successful
irreversible effect MUST be reported as unavailable rather than partly
promised as undoable.

#### Scenario: Copy is reversed
- **WHEN** a completed copy created files and directories without later changes and global undo completes
- **THEN** those created entries are removed leaf-first and unrelated entries remain untouched

#### Scenario: Move is reversed across panes
- **WHEN** a completed move has a free original path and global undo completes
- **THEN** the moved entry, including later edits inside it, is returned to its original path

#### Scenario: Overwrite restores the prior entry
- **WHEN** a completed copy, move, or pack replaced an entry and its produced result still matches the receipt
- **THEN** undo removes that result and restores the exact journal-owned backup

#### Scenario: Trash restores the exact item
- **WHEN** a trash backend returned a restorable receipt and the original path remains free
- **THEN** undo restores that exact trash item to its original path

#### Scenario: Created links are removed
- **WHEN** a completed create-link job made links whose guards still hold and global undo completes
- **THEN** exactly those link nodes are removed and their targets, including everything under a linked folder, remain unchanged

### Requirement: Irreversible actions are explicit undo barriers
Permanent delete and every other irreversible action SHALL push an explicit unavailable barrier onto the top of the undo stack naming a concise reason. Provider-delete fallback from trash, external-editor changes, and any effect without a complete safe inverse SHALL push an unavailable barrier. `file.undo` MUST NOT skip past a barrier to alter an older entry beneath it.

#### Scenario: Permanent delete cannot be undone
- **WHEN** a reversible copy completes, then `file.delete_permanent` completes, and the user invokes `file.undo`
- **THEN** Quickthorn returns a typed unavailable error stating that permanent delete cannot be undone, submits no reverse job, and does not touch the older copy

#### Scenario: Unsupported trash restore is honest
- **WHEN** trash succeeds but its backend cannot return an exact restore receipt
- **THEN** the top of the undo stack reports that in-app undo is unavailable while preserving the original trash success

### Requirement: Undo refuses stale or colliding state
Before reversing, Quickthorn SHALL check every destructive inverse against its
recorded proof and every restore/relocation destination for collision. It
MUST refuse rather than delete a changed result, replace an occupied original
path, infer identity from a filename, or offer a force-overwrite path.

#### Scenario: Changed copied file is preserved
- **WHEN** a copied output changes after the copy completes and undo is invoked
- **THEN** undo fails with a typed stale-state error and the changed output remains byte-identical

#### Scenario: Recreated source blocks move undo
- **WHEN** a new entry occupies the original source path after a move
- **THEN** undo refuses before moving the destination entry and both entries remain untouched

### Requirement: One drive never decides undo for another
Every recorded effect SHALL carry the identity of the drive its path is on, and Undo SHALL compare it with the drive that serves the path now. A drive that cannot prove its identity, is not connected or was replaced SHALL block only the steps made on it, with a plain reason. A step recorded by version 0.9.1 or older, which carries one identity for all drives together, SHALL be undone only while the same proven drives are present (ADR-0224). The step list MUST show the newest step as unavailable whenever Undo would refuse it for its drive.

#### Scenario: A FAT stick leaves undo on NTFS alone
- **WHEN** a drive that is not NTFS is connected before the program starts, or connected or removed while it runs
- **THEN** steps on NTFS drives, made before, during or after, can still be undone, and a step on the other drive is unavailable with a reason

#### Scenario: A different drive in the same place is not touched
- **WHEN** a step was made on a drive and another drive now has its place
- **THEN** Undo refuses that step and changes nothing, and works again once the first drive is back

### Requirement: Undo runs once as a journaled reverse job
`file.undo` SHALL durably pop the top ready undo entry and submit one reverse job through the ordinary operation engine. The reverse job SHALL use ordinary progress, checkpoint, error, event, crash-recovery, and listing-invalidation contracts. Upon clean completion with a provable forward inverse, the engine SHALL push a redo entry onto the global redo stack; if the reverse cannot be safely redone, redo SHALL report an honest unavailable reason. Any new ordinary mutating job SHALL clear the redo stack and reclaim redo-only backups.

#### Scenario: One command submits one reverse job
- **WHEN** `mkdir A` completes, then `copy f into A` completes, and `file.undo` runs twice
- **THEN** the first `file.undo` submits one reverse job removing `A/f` and the second `file.undo` submits one reverse job removing `A`

#### Scenario: Restart recovers an interrupted inverse
- **WHEN** the process stops after some inverse items checkpoint and the queue reopens
- **THEN** completed inverse items are not repeated and the remaining inverse work stays recovered until explicit resume

#### Scenario: Reverse independent Windows file operations
- **WHEN** a complete reverse plan passes preflight and its next items have disjoint paths
- **THEN** independent small files may share a bounded worker group without crossing a journal flush boundary
- **AND** a small plain cross-volume move without a backup may be returned through the exact handle that proved its bytes, keeping the original name exclusive and removing the checked source only after publication

### Requirement: Partial original outcomes use actual successful effects
A cancelled or `CompletedWithErrors` original job SHALL become undoable only
when it changed at least one item and every successful mutating effect has a
safe inverse. The reverse plan SHALL contain those successful effects only.

#### Scenario: Failed items add no inverse work
- **WHEN** a copy completes with one successful item and one refused item
- **THEN** undo reverses only the successful copied item and does not touch the refused source or destination

### Requirement: Unsupported inverse operations explain recovery concisely
A completed rename or trash action without safe inverse support SHALL replace Undo with an unavailable barrier and a short actionable reason. On Windows and Linux, trash without an exact receipt SHALL name Quickthorn's Trash view (the Recycle Bin on Windows) as the recovery route. On macOS it SHALL name the Finder Trash. Provider paths and internal proof terminology SHALL NOT be needed to understand the primary reason. The original action SHALL remain successful. No weaker identity proof SHALL be substituted to arm Undo.

#### Scenario: Unsupported rename remains successful
- **WHEN** a rename completes on a provider without guarded relocation support
- **THEN** the new name exists, Undo is unavailable with a concise explanation, and no older action is offered instead

#### Scenario: Windows trash returns an exact receipt when PostDeleteItem identifies the item
- **WHEN** a Windows trash job recycles one or more items via `IFileOperation` and the Recycle Bin shell item metadata is verified
- **THEN** Quickthorn returns exact restore receipts, arms global Undo, restores those exact items without overwriting any occupied destination, and detects missing or spent items if restored or purged elsewhere

#### Scenario: Windows trash without a verifiable receipt points to the Trash view
- **WHEN** a Windows trash job completes without a verifiable exact receipt
- **THEN** Undo is unavailable, and its reason says to restore the item from Trash in Quickthorn or from the Recycle Bin

### Requirement: Local undo identity is native and strong on Linux and Windows NTFS
The local provider SHALL claim strong mutation proofs, undo backups and guarded relocation only where the platform proves object identity from the file system itself: device and inode on Linux, and volume serial number plus file ID read from an open handle on Windows (ADR-0150). Proofs SHALL also cover the platform change time and either content (or a directory's direct child names) or, for a file above 64 KiB, its attributes, size and modification time read while nobody is writing to it (ADR-0218), so a same-size edit or a replacement under the same name is detected. A copy MUST NOT be slowed down or read again to prove it. A Windows relocation token SHALL be the volume serial, file ID and creation time, which survive a same-volume rename and content edits but not a replacement. A Windows volume whose file system is not NTFS, a volume that reports no file ID, a file ID wider than 64 bits or a reparse-point ancestor SHALL report the capabilities unavailable. Size and modification time alone SHALL NOT arm Undo. Any other result the provider cannot prove SHALL leave a short plain reason with no internal path or error text.

#### Scenario: Windows copy, new folder, rename, move and trash are undoable
- **WHEN** Copy, Mkdir, New file, Rename, Move (within one NTFS volume or across NTFS volumes), Multi-rename or Recycle Bin Trash completes on Windows and the user invokes global undo
- **THEN** the reverse job removes the created item, moves the entry back (restoring any overwrite backup), or restores the exact Recycle Bin item, guarded by its recorded proof, relocation token, or Recycle Bin receipt

#### Scenario: Multi-step undo chains survive OS change-time bumps on untouched files
- **WHEN** a user copies files, then trashes or renames one of those untouched files, then invokes global undo twice
- **THEN** the first undo restores or relocates the file back and refreshes the older copy receipt's proof only after verifying the entry's content and stable metadata remained identical, and the second undo reverses the copy cleanly; if the user edited the file before or after trashing/renaming it, the second undo MUST still refuse with stale state and preserve the user's edits; files above 64 KiB are read for this only up to 64 MiB per operation, beyond which the second undo refuses

#### Scenario: Copies over the same files are undone in turn
- **WHEN** the user copies files, copies them again over the first copies, and undoes twice
- **THEN** the first undo puts the earlier versions back and refreshes the older copy receipt's proof only while they are still the files the backups held, and the second undo removes them; a version edited before the overwrite or after the first undo is kept and the second undo is refused

#### Scenario: Copies of any size are undoable
- **WHEN** a copy of files above 64 KiB, new or replacing others, completes on local NTFS or Linux and the user invokes global undo
- **THEN** new copies are removed and replaced files come back, without reading the copies

#### Scenario: A large copy that was edited or is being written is kept
- **WHEN** a copied file above 64 KiB was edited with its size and modification date kept, was replaced by another file, or is open for writing in another program
- **THEN** Undo refuses and leaves the file as it is

#### Scenario: Cross-volume move undo moves files back without overwriting
- **WHEN** a move crosses volumes (expanding to copy-then-delete with strong destination proofs) and completes cleanly, and the user invokes global undo
- **THEN** Quickthorn recreates removed source directories, copies each unchanged file back to its vacant original path without overwriting, removes the destination entry guarded by its proof (restoring any overwrite backup), and removes empty destination directories leaf-first; if the destination was edited or the original path is occupied, undo refuses and leaves both sides intact

#### Scenario: Unprovable result explains itself without internals
- **WHEN** a local result is published where no strong proof can be captured
- **THEN** Undo is unavailable with a short reason that contains no provider path and no proof terminology

### Requirement: Trash-view actions are undo barriers
A completed restore-from-trash, purge-from-trash or empty-trash job SHALL publish an unavailable undo descriptor, which acts as a barrier, with a short reason:
- after a restore: restored items can be sent to Trash again;
- after a purge or an empty: permanently deleted items cannot be recovered.

`file.undo` MUST NOT skip that descriptor to alter an older action. When a restore consumes a trash item that an older receipt names, that receipt SHALL resolve as missing or spent.

#### Scenario: Undo after a restore is refused honestly
- **WHEN** a restore from the Trash view completes and `file.undo` is invoked
- **THEN** a typed unavailable error with the restore reason is returned and no reverse job is submitted

#### Scenario: Restoring the receipt's item spends the receipt
- **WHEN** an item trashed by Quickthorn with an exact receipt is restored from the Trash view, and an older undo entry for that trash is later invoked
- **THEN** undo refuses as missing or spent and changes nothing

### Requirement: Redo reverses the most recently undone step safely
Quickthorn SHALL expose `file.redo` to durably pop the top ready entry from the global redo stack and submit one journaled forward job through the operation engine, enforcing the exact same proof, staleness, and collision checks as `file.undo`. Upon clean completion, the redone action SHALL return to the top of the undo stack. Submitting any new ordinary mutating job SHALL clear the redo stack.

#### Scenario: Undo followed by redo restores the operation
- **WHEN** a local rename `a.txt -> b.txt` completes, `file.undo` restores `a.txt`, and `file.redo` runs
- **THEN** `a.txt` is renamed back to `b.txt` and `file.undo` can undo it again

#### Scenario: New mutation clears redo history
- **WHEN** a rename is undone (arming redo) and then `file.mkdir` completes
- **THEN** the redo stack is empty and `file.redo` refuses with a typed unavailable error

### Requirement: Undo stack enforces step count and backup byte budgets
Quickthorn SHALL enforce `ops.undo_max_steps` and `ops.undo_backup_max_mb` by evicting the oldest entries from the bottom of the undo stack and reclaiming their journal-owned backup files atomically. If a single job's overwrite backup exceeds `ops.undo_backup_max_mb`, the job SHALL still succeed and push a concise size-limit undo barrier rather than failing the operation or exceeding disk budgets.

#### Scenario: Oldest undo entries evict cleanly when step cap is exceeded
- **WHEN** `ops.undo_max_steps = 2` and three reversible `mkdir` jobs complete in order
- **THEN** the undo stack retains the latest two `mkdir` jobs and the oldest entry is evicted cleanly

### Requirement: Link undo removes only the guarded link node
A `LinkCreated` effect SHALL be reversed only through `VfsProvider::remove_link_guarded`, with the guard recorded when the link was created. The reverse job SHALL never use recursive delete for a link and SHALL never follow the link. When the guard no longer holds, the reverse item SHALL fail with a typed stale-state error and leave the path untouched. The guard fails when the path is no longer the same link node, a symbolic link or junction now stores another target, or a hard link is now the file's only name. A create-link job whose provider returned no guard SHALL replace the slot with an unavailable descriptor and a short plain reason, and no weaker check SHALL be substituted.

#### Scenario: Hard link whose original was deleted is kept
- **WHEN** a hard link was created, its original name was then deleted, and global undo runs
- **THEN** undo fails with a typed stale-state error and the file remains at the link path

#### Scenario: Retargeted symbolic link is kept
- **WHEN** a created symbolic link was replaced by another symbolic link at the same path to a different target, and global undo runs
- **THEN** undo fails with a typed stale-state error and the replacement link remains
