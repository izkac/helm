# Capability: performance-settings

## Requirements

### Requirement: Performance settings section with safe defaults
Quickthorn SHALL expose a `[performance]` settings section with:
- `performance.write_mode`: `"safe"` (default) or `"fast"`.
- `performance.ntfs_mft_scan`: `false` (default) or `true`.

Both settings MUST persist in `settings.toml` with backward-compatible defaults (`#[serde(default)]`), be inspectable and editable through Desktop Settings, TUI Settings, and `quickthorn-cli settings show/set` (with `--json` and `--dry-run`), and support Reset to default.

#### Scenario: Missing performance section loads safe defaults
- **WHEN** an existing `settings.toml` has no `[performance]` table
- **THEN** `performance.write_mode` loads as `"safe"` and `performance.ntfs_mft_scan` loads as `false`.

#### Scenario: CLI validates invalid write_mode with actionable fix
- **WHEN** a user runs `quickthorn-cli settings set performance.write_mode turbo --dry-run --json`
- **THEN** the command fails with a clear error naming the valid values (`safe`, `fast`) and writes nothing.

### Requirement: Opt-in fast direct write applies only to brand-new unverified files
When `performance.write_mode` is `"fast"` (or `--fast` is passed to `quickthorn-cli copy` / `quickthorn-cli unpack`):
- Brand-new destination files (`no_replace == true`) without `--verify` SHALL be created directly at the destination path via exclusive creation (`create_new` / `COPY_FILE_FAIL_IF_EXISTS`) without `.quickthorn-staging.*` staging, rename, or per-file BLAKE3 undo proofs.
- Overwriting an existing file (`no_replace == false`) MUST still use atomic `.quickthorn-staging.*` staging and rename.
- Verified transfers (`verify == true`) MUST still use staged atomic publication.
- An existing occupant at the destination MUST be refused atomically with `AlreadyExists` without modifying or removing the occupant.
- An error or cancellation during a direct write MUST remove any partial file created by that attempt.
- Copy and unpack mutations created in fast write mode SHALL be recorded as irreversible (`fast write mode skips per-file undo proofs`).

#### Scenario: Fast mode creates brand-new files directly without staging or renaming
- **WHEN** a local file copy or ZIP unpack runs with `fast_write: true` into an empty destination directory
- **THEN** the destination files match source bytes, no `.quickthorn-staging.*` file is created, and no rename event is recorded.

#### Scenario: Fast mode refuses existing occupant without clobbering it
- **WHEN** a local file copy runs with `fast_write: true` and `no_replace: true` targeting an existing file
- **THEN** the call returns `VfsError::AlreadyExists` and the existing file's bytes remain unchanged.

#### Scenario: Fast mode still stages overwrites atomically
- **WHEN** a local file copy runs with `fast_write: true` and `ConflictPolicy::Overwrite` targeting an existing file
- **THEN** the overwrite stages into a `.quickthorn-staging.*` file and publishes via atomic rename.

### Requirement: Opt-in NTFS MFT scan setting
When `performance.ntfs_mft_scan` is `true` (or `QUICKTHORN_NTFS_MFT_SCAN=1` is set), Windows NTFS volume space-usage scans MAY attempt the elevated in-process USN/MFT volume enumeration (ADR-0196) and MUST fall back transparently to the parallel directory walker whenever unprivileged, non-NTFS, or non-Windows.
