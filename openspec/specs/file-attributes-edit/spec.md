# file-attributes-edit Specification

## Purpose
Allows users to batch-modify file and directory timestamps, Windows attributes, and POSIX permissions (`file.change_attributes`), optionally recursively, through capable VFS providers and the operation engine.

## Requirements

### Requirement: ChangeAttributes mutates only requested fields across capable providers
Quickthorn SHALL expose `file.change_attributes` backed by `JobRequest::ChangeAttributes` accepting target paths, optional `recursive: bool`, and tri-state attribute patches (`mtime`, `atime`, Windows `read_only`/`hidden`/`archive`, POSIX `mode`). Omitted fields MUST remain unchanged. When a provider does not support a requested attribute (such as POSIX mode on Windows or any attribute write on an archive), the item SHALL fail with a typed `Unsupported` error rather than silently ignoring the request.

#### Scenario: Updating mtime preserves other attributes
- **WHEN** `file.change_attributes` sets `mtime = T` on a selected file with all other patch fields omitted
- **THEN** the file's modification time becomes `T` and its permissions and contents remain unchanged

#### Scenario: Recursive attribute change walks subdirectories with cancellation
- **WHEN** `file.change_attributes` runs with `recursive = true` on a directory containing nested files
- **THEN** all descendant entries receive the requested patch, progress is reported, and cancellation halts remaining items cleanly

#### Scenario: Unsupported provider fails honestly
- **WHEN** `file.change_attributes` targets an archive member
- **THEN** the job records a typed `Unsupported` per-item error and leaves the archive unmodified
