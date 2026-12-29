# archive-unpack Specification

## Purpose
Provides first-class archive extraction (`Alt+F9`) and read-only archive integrity verification (`Alt+Shift+F9`) through the Quickthorn operation engine, CLI, and frontends.

## Requirements

### Requirement: Unpack job extracts one or more archives with path containment
The operation engine SHALL accept an `Unpack` job taking one or more archive source paths, a destination directory, `each_to_separate_subdir: bool`, `preserve_paths: bool`, optional member wildcard filter, and a `ConflictPolicy`. Supported archive formats SHALL match the installed archive providers (`.zip`, `.tar`, `.tar.gz`, `.tgz`, `.7z`, and `.rar` when the `unrar` feature is enabled). Every extracted member path MUST be contained within its resolved destination root; members containing path traversal (`..`), absolute/drive-qualified targets, or escaping symlinks MUST be refused as typed per-item errors without writing outside the destination.

#### Scenario: Unpack multiple archives each to its own subfolder
- **WHEN** an unpack job runs on `alpha.zip` and `beta.tar.gz` targeting `/out` with `each_to_separate_subdir = true`
- **THEN** members of `alpha.zip` are extracted under `/out/alpha/` and members of `beta.tar.gz` under `/out/beta/`

#### Scenario: Zip-slip traversal member is refused safely
- **WHEN** an unpack job encounters a member named `../../escape.txt`
- **THEN** that member fails with a typed path-traversal error, no file is written outside the destination root, and the process does not panic

#### Scenario: Existing destination file honours ConflictPolicy
- **WHEN** unpacking a member whose destination file already exists and `ConflictPolicy` is `Ask`
- **THEN** the job parks with a conflict question and honours the user's resolution (`Overwrite`, `OverwriteOlder`, `Skip`, or cancel)

### Requirement: file.unpack exposes unpack from workspace and CLI
The command registry and workspace SHALL expose `file.unpack` operating on the current selection (or cursor entry when selection is empty), defaulting destination to the inactive pane's current directory. Non-archive sources SHALL be refused cleanly with a typed error before mutating the destination. `quickthorn-cli unpack` SHALL drive the unpack job end-to-end.

#### Scenario: Unpack via quickthorn-cli extracts selected archive
- **WHEN** `quickthorn-cli unpack archive.zip --dest /out --each-subdir` runs
- **THEN** `/out/archive/` contains the extracted member files with matching bytes

### Requirement: TestArchive verifies archive integrity without extracting to disk
The operation engine and command registry SHALL expose `TestArchive` / `file.archive_test` to stream-verify one or more archives' headers, compression streams, and format checksums without writing extracted files to the destination filesystem. Encrypted, truncated, or CRC-mismatched members SHALL be reported as typed failures in a bounded verification summary.

#### Scenario: Valid archive passes integrity test
- **WHEN** `file.archive_test` runs on a valid `.zip` fixture
- **THEN** the job completes reporting all members verified with zero errors and no extracted files are written to disk

#### Scenario: Corrupted archive reports typed checksum failure
- **WHEN** `file.archive_test` runs on a zip fixture with a corrupted member byte
- **THEN** the job reports that member as failed without panicking and without writing to disk

### Requirement: Parallel random-access local ZIP extraction
When unpacking a local random-access `.zip` archive whose planned member paths are unique, `quickthorn-ops` SHALL dispatch member extractions in parallel batches up to the destination provider's `parallel_items()` width using worker-local seekable archive handles, preserving atomic staging, conflict policy, journaling, and undo proofs.

#### Scenario: Multi-file local ZIP unpacks in parallel batches
- **WHEN** a local `.zip` archive with distinct member paths is unpacked to a local destination
- **THEN** member reads and destination writes execute across parallel workers with batched journal checkpoints, while streaming or duplicate-member archives continue to use the sequential `ArchiveWalk` path.

#### Scenario: Publish a new small ZIP member on NTFS
- **WHEN** a journalled Safe extraction has decoded and validated a small member for an unoccupied local path
- **THEN** it may stage in place under an exclusive, self-deleting handle, checking the destination path and volume before writing and deriving the undo proof through the finished handle
- **AND** cancellation abandons the unfinished file and a late occupant continues through ordinary conflict handling
