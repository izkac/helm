## Why

Total Commander ships two cleanup and integrity staples that power users rely on daily: finding duplicate files directly from `Alt+F7` (grouped results fed to a pane so the user can review and mark extras safely) and creating/verifying `CRC32` (`.sfv`), `MD5` (`.md5`), and `SHA-256` (`.sha256`) checksum files (`docs/roadmap.md` R8).

## What Changes

- **Duplicate File Finder in `find-files` (`Alt+F7`):**
  - Extend Find criteria with `duplicates` mode allowing matching by `same_name`, `same_size`, and/or `same_content` (staged pipeline: group by size → partial head/tail hash → full streaming SHA-256 so unique-size files are never read).
  - Surface results in grouped duplicate sets (`duplicate_group_id`) via the existing bounded Find result window and Feed-to-listbox overlay.
  - Add safe selection helpers (`select.duplicates_keep_oldest`, `select.duplicates_keep_newest`, `select.duplicates_keep_first`) that only toggle selection marks and NEVER auto-delete files.
- **Checksum Create & Verify (`file.checksum_create`, `file.checksum_verify`):**
  - First-class cancellable `quickthorn-ops` jobs supporting `CRC32` (`.sfv`), `MD5` (`.md5`), and `SHA-256` (`.sha256`) over any readable VFS provider (local, archive, SFTP).
  - Create writes either one combined checksum manifest (with relative paths) or one checksum file per source file atomically via `atomic_publish`.
  - Verify parses standard `.sfv`, `.md5`, and `.sha256` files safely (rejecting path traversal outside the manifest directory), streams target bytes, and produces a bounded per-entry verification report (`Ok`, `Mismatch`, `Missing`, `Unreadable`, `InvalidPath`).
- **Headless CLI, Desktop, and TUI support:** `quickthorn-cli find --duplicates ...`, `quickthorn-cli checksum create`, `quickthorn-cli checksum verify`, plus Desktop/TUI Find duplicate options and Checksum dialogs.

## Capabilities

### New Capabilities

- `checksum-tools`: Streaming CRC32/MD5/SHA-256 checksum file creation and verification through the operation engine, CLI, and frontends.

### Modified Capabilities

- `find-files`: add bounded, cancellable duplicate-file discovery criteria, grouped result metadata, and non-destructive duplicate selection helpers.
- `operation-engine`: add `CreateChecksum` and `VerifyChecksum` engine jobs with byte progress, cancellation, and atomic manifest publish.
- `frontend-api`: additive duplicate-find criteria/group fields, checksum commands, and bounded verification result snapshots.

## Impact

- `crates/quickthorn-ops`: streaming `CRC32` / `MD5` / `SHA-256` hasher helpers (evaluate pure-Rust `crc32fast`, `md-5`, `sha2` against `docs/tech-stack.md` before adding), `JobRequest::CreateChecksum`, `JobRequest::VerifyChecksum`.
- `crates/quickthorn-core`: staged duplicate finder in `FindSession`, duplicate group selection helpers, `file.checksum_create`, `file.checksum_verify`, command registry & `quickthorn-api` snapshots.
- `apps/quickthorn-cli`, `apps/quickthorn-desktop`, `apps/quickthorn-tui`: CLI commands, Find duplicate controls & group visuals, Checksum create/verify dialogs.
- Docs: update `docs/user-guide.md` and `docs/roadmap.md` (R8).
