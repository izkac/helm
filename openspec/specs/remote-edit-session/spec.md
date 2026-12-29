# remote-edit-session Specification

## Purpose
Manages temp-materialized external editing sessions for writable non-local VFS files (such as SFTP and writable archives), including save detection, conflict-checked write-back through `quickthorn-ops`, and secure temp cleanup.

## Requirements

### Requirement: Writable non-local files materialize into private tracked edit sessions
When `file.edit` targets a regular file whose provider lacks `to_os_path` but supports atomic write/publish, Quickthorn SHALL verify the file size does not exceed `tools.remote_edit_max_bytes`, stream the file into a user-private session temp directory preserving the original basename, record its initial content hash and source metadata, register an `EditSession`, and invoke the platform editor port on that local temp path. Re-invoking `file.edit` on a source with an already active session SHALL reuse the existing temp copy rather than duplicating it.

#### Scenario: F4 on an SFTP file opens a tracked local temp copy
- **WHEN** `file.edit` runs on `sftp://host/etc/app.conf` within the size cap
- **THEN** Quickthorn downloads `app.conf` into a private session directory, invokes the editor port with that local path, and `Query::EditSessions` lists the active session in `Clean` state

#### Scenario: Oversized remote file is refused before downloading
- **WHEN** `file.edit` targets a remote file larger than `tools.remote_edit_max_bytes`
- **THEN** Quickthorn fails with a typed size-limit error naming the limit and creates no temp file

### Requirement: Modified temp files trigger conflict-checked write-back
Core SHALL detect local saves to an active session's temp file (including atomic rename-saves by editors) by comparing its content hash against `last_synced_sha256`. When modified, if `tools.remote_edit_sync_mode` is `prompt` (default), the session SHALL transition to `ModifiedPendingSync` and emit an event for user confirmation; if `auto`, Quickthorn SHALL check source metadata/hash and submit a write-back job automatically only when the remote source has not changed since download. If the source changed externally, the session MUST enter `Conflict` and MUST NOT overwrite the remote/archive file without explicit user confirmation.

#### Scenario: Confirmed save-back publishes changes to the remote or archive source
- **WHEN** the local temp file for `sftp://host/etc/app.conf` is modified and `edit_session.sync` runs while the remote file is unchanged
- **THEN** a `quickthorn-ops` write job atomically publishes the new bytes to `sftp://host/etc/app.conf` and the session returns to `Clean`

#### Scenario: External remote modification triggers a conflict instead of overwriting
- **WHEN** `sftp://host/etc/app.conf` is modified remotely after download and the local temp file is also saved
- **THEN** automatic or non-forced `edit_session.sync` refuses with a `Conflict` state and preserves both the remote file and the local temp copy until explicitly resolved

### Requirement: Edit sessions can be discarded, closed, and cleaned up safely
Quickthorn SHALL expose `edit_session.sync`, `edit_session.discard`, and `edit_session.close`. Closing a `Clean` or discarded session SHALL remove its private temp file and directory. Closing a session with unsaved local changes MUST require explicit discard or sync unless `force` is passed. On workspace startup, clean leftover session directories from prior crashes SHALL be swept automatically while dirty crash leftovers SHALL be surfaced as recoverable sessions.

#### Scenario: Closing a clean session deletes its temp directory
- **WHEN** `edit_session.close` runs on a `Clean` edit session
- **THEN** the session is removed from `Query::EditSessions` and its private temp file no longer exists on disk
