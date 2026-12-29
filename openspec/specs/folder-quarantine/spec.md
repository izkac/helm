# folder-quarantine Specification

## Purpose

Move eligible managed folders into recoverable quarantine after a reviewed cleanup plan. Keep each move traceable, allow the folder to be returned, and require explicit confirmation before permanent deletion.

## Requirements

### Requirement: Apply rechecks before every move

`quickthorn-cli managed apply` SHALL refuse a plan that has expired or was made under a different configuration revision. For each folder it SHALL rerun every safety check and confirm the folder identity before moving it, and SHALL skip with a reason any folder that no longer qualifies.

#### Scenario: Folder became busy after planning

- **WHEN** a planned folder gains an open file or a live process before apply
- **THEN** apply skips it with an in-use reason and moves the others

#### Scenario: Folder replaced by a link

- **WHEN** a planned folder is replaced by a junction or symlink before apply
- **THEN** apply skips it with a link reason

### Requirement: Quarantine is reversible and on the same volume

Apply SHALL move folders into a quarantine folder inside their root with a receipt, as operation-queue jobs that can be undone. Restore SHALL return a folder to its original path and SHALL refuse when that path is occupied.

#### Scenario: Undo

- **WHEN** the user undoes an apply job
- **THEN** the folder is back at its original path with its contents unchanged

#### Scenario: Occupied destination

- **WHEN** the original path exists again and the user restores
- **THEN** restore refuses and names the occupied path

### Requirement: Permanent deletion is explicit

Only a purge command with explicit confirmation SHALL permanently delete quarantined folders. Purge to the OS trash SHALL be available and SHALL be reported as not freeing space until the trash is emptied.

#### Scenario: Purge without confirmation

- **WHEN** the user runs purge without the confirmation flag
- **THEN** nothing is deleted and Quickthorn lists what would be deleted

### Requirement: Interrupted moves are recovered

After a crash during apply, Quickthorn SHALL reconcile journaled moves by folder identity so each folder ends up either at its original path or in quarantine with a receipt.

#### Scenario: Crash during rename

- **WHEN** Quickthorn stops during an apply and starts again
- **THEN** each affected folder exists in exactly one place and the report shows where
