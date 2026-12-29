## Why

ForkLift, Commander One, Directory Opus, Files and Total Commander's cloud plugins let people browse and copy to S3-compatible storage, Google Drive, OneDrive, Dropbox and B2 from the file manager. Quickthorn has built-in SFTP, OS-assisted SMB and (in flight, `additional-remote-protocols`) FTP/FTPS and WebDAV, but no cloud object or drive storage. Roadmap R12 asks for an investigation of OpenDAL or rclone that verifies each provider's authentication, capabilities, consistency and write semantics, and promises no provider breadth (`docs/roadmap.md` R12).

A second, quieter gap affects every Windows and macOS user today: OneDrive, iCloud Drive and Dropbox show "online-only" placeholder files inside ordinary local folders. Quickthorn treats them as normal files, so Quick View, content Find, compare-by-content and any future thumbnail or checksum pass can silently download gigabytes the user never asked for. Explorer and Finder mark these files and avoid downloading them in the background. Quickthorn should do the same.

## What Changes

The change has two parts with separate phases in `tasks.md`. Part B ships first because it needs no new dependency.

**Part A — cloud remotes through a user-installed rclone (new `rclone-provider`):**

- **Bridge, not a built-in SDK.** Quickthorn talks to the user's own `rclone` program over its remote-control JSON API (`rclone rcd`), started privately by Quickthorn on loopback with per-session random credentials. Quickthorn uses the remotes the user already configured with `rclone config`. Quickthorn owns no OAuth application, stores no cloud tokens, and never asks rclone for configuration secrets. OpenDAL in-process was evaluated and rejected for now (see `design.md`).
- **Off by default.** Running a third-party program that sends data off the machine is opt-in (`cloud.rclone`, settings-ux rule 4, ADR-0162 precedent for Git). If rclone is missing or too old, Quickthorn says so with a fix; nothing else changes.
- **Cloud remotes are Locations.** Saved connections gain kind `rclone` (remote name plus optional root path, no host or password). They use the existing bounded connection attempts (ADR-0114), reconnect-before-live-listing (ADR-0115), stable record IDs (ADR-0113), pane chrome identity and queued `quickthorn-ops` transfers. The connection-manager pattern follows `additional-remote-protocols`.
- **Capability matrix with typed refusals.** On connect, Quickthorn reads rclone's description of the remote (server-side copy/move/directory move, real empty folders, case sensitivity, modification-time precision, hash types) and turns it into `Capabilities` flags that are obligations (ADR-0015). Behaviour the remote cannot provide is a typed refusal, never a silent fallback. Examples: empty folders on S3, renaming a directory on S3, ambiguous duplicate names on Google Drive, expired tokens. `atomic_publish` is reported `false` for every remote until conformance evidence shows otherwise.
- **P1 listing path.** Each folder is listed with one rclone request, with options that avoid per-object metadata requests. The response is parsed incrementally. Reads stream with byte ranges and writes stream; nothing is buffered whole.

**Part B — online-only files in local sync folders (new `online-only-files`):**

- **Availability from data the listing already has.** The local provider maps Windows Cloud Files attributes (`FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS`, `FILE_ATTRIBUTE_RECALL_ON_OPEN`, `FILE_ATTRIBUTE_OFFLINE`, `FILE_ATTRIBUTE_PINNED`) from the bulk directory record (ADR-0163), and macOS `SF_DATALESS` from the `lstat` it already performs, to a per-entry availability: `ordinary`, `online_only` or `always_kept`. There is no extra I/O. Linux has no placeholder standard and always reports `ordinary`.
- **A marker in the pane.** Desktop and TUI show a quiet marker for online-only and always-kept entries. `quickthorn-cli ls --json` reports the same field.
- **One content-access policy.** Core classifies every content read as *explicit* (F3 after confirmation, F4, system open, copy/move/pack) or *implicit* (Quick View, thumbnails, content Find, compare/sync by content, checksums/duplicates, multi-rename metadata fields, custom columns). Implicit reads never touch an online-only file. They report `skipped: online-only`. F3 asks before downloading. Transfers say how many chosen items are online-only before they start.
- **Deferred:** pin ("Always keep on this device") and free-up actions. They need platform calls beyond attribute reads and are not trivial on macOS.

## Capabilities

### New Capabilities

- `rclone-provider`: Optional bridge to a user-installed rclone: private `rcd` process lifecycle and security, remote listing from the user's configuration, capability matrix with typed refusals, streaming reads and writes, server-side copy/move, consistency rules, and `quickthorn-cli` coverage.
- `online-only-files`: Per-entry availability for sync-folder placeholders taken from listing data only, plus one shared explicit/implicit content-access policy that never downloads implicitly and reports explicit skips.

### Modified Capabilities

- `vfs-provider`: `Metadata` carries an availability value; `ProviderKind` gains `Cloud`.
- `local-provider`: map placeholder attributes from the enumeration record with no extra request.
- `connection-manager`: persist kind `rclone` records (remote name, optional root, no host and no secret); the kind list and downgrade limit change.
- `remote-connect`: connect an rclone remote through the bounded attempt lifecycle.
- `credentials-keychain`: an encrypted rclone configuration password is stored only on consent; the bridge session credential is never stored.
- `locations`: cloud remotes register as remote Locations with rclone identity and unknown capacity.
- `find-files`: content search skips online-only files with an explicit reason.
- `internal-viewer`: opening an online-only file requires explicit confirmation.
- `quick-view`: Quick View never downloads online-only files.
- `directory-sync`: content comparison skips online-only sides, and timestamp comparison honours provider modification-time precision.
- `file-panel`: availability marker; cloud identity in pane chrome.
- `desktop-connections`: the Connect to Server form offers rclone remotes.
- `frontend-api`: additive availability, `ProviderKind::Cloud`, `ConnectionKind::Rclone`, cloud status and typed refusal shapes.
- `settings-store`: typed `[cloud]` settings, off by default.

## Impact

- `crates/quickthorn-platform`: placeholder attribute decoding (Windows record attributes, macOS `st_flags`), rclone child-process supervision (Windows job object, Unix process group), and the macOS per-thread "do not materialize" guard for implicit reads.
- `crates/quickthorn-vfs`: `Metadata.availability`, `ProviderKind::Cloud`, the `RcloneProvider` over an `RcloneRpc` port, and conformance profiles.
- `crates/quickthorn-testkit`: `FakeVfs` availability per entry and read counters; `FakeRclone` with backend profiles (S3-like, Drive-like, OneDrive-like) and fault injection.
- `crates/quickthorn-core`: content-access policy, connection kind `rclone`, attempts and reconnect, Locations, find/viewer/quick-view/sync wiring, and settings.
- `crates/quickthorn-ops`: copy confirmation counts online-only entries; server-side copy/move routing for same-remote jobs.
- `crates/quickthorn-api`: additive enums and fields; schema snapshots.
- `apps/quickthorn-cli`, `apps/quickthorn-desktop`, `apps/quickthorn-tui`: cloud status/remotes/connect, availability marker, F3 download prompt, connect form, settings.
- Dependencies: no new Rust crate is expected. The HTTP client for the loopback bridge must come from crates already in `Cargo.lock` (reqwest/hyper are present through Tauri). rclone itself becomes an optional external runtime. Both need an ADR and a `docs/tech-stack.md` row.
- Docs: `docs/user-guide.md`, `docs/tc-migration.md`, `docs/running-quickthorn.md`, `docs/agent-settings-guide.md`, `docs/tech-stack.md`, `docs/networking-plan.md` (open decision 3), `docs/roadmap.md` (R12), and two ADRs.
