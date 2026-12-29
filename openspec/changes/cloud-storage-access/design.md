## Context

See `proposal.md` (Why) and `docs/roadmap.md` R12. Quickthorn's remote stack is protocol-agnostic above `VfsProvider`: a synchronous, object-safe trait (ADR-0005), one conformance suite with declared differences (ADR-0015), staged atomic publish where the medium allows it (ADR-0035), secrets only in the OS keychain (ADR-0037, ADR-0040), stable saved-connection IDs (ADR-0113), bounded cancellable connection attempts (ADR-0114) and reconnect before live remote listing (ADR-0115). The in-flight `additional-remote-protocols` change adds FTP/FTPS and WebDAV the same way and explicitly leaves cloud storage to a later R12 step. This is that step.

Part B builds on the Windows bulk directory reader (ADR-0163). Its `FileFullDirectoryInfo` records already carry file attributes and the reparse tag. On macOS and Linux the local provider already runs one `lstat` per entry. ADR-0096 keeps enrichment off the listing path. Part B needs no enrichment because the data is already in hand.

## Goals / Non-Goals

**Goals:**

- Browse, view, find, compare and copy to or from cloud remotes the user configured in rclone, through ordinary Locations and `quickthorn-ops` jobs, drivable end to end from `quickthorn-cli --json` (P2).
- Be truthful per remote: capabilities are obligations, and gaps are typed refusals with a fix in plain words.
- Keep listing budgets (P1): one request per remote folder, no per-object requests, and zero extra I/O for placeholder detection on local folders.
- Never download an online-only file unless the user asked for that file's content.
- Prove everything above the platform boundary with fakes (`FakeVfs`, `FakeRclone`) (P4).

**Non-Goals:**

- Creating or authorising rclone remotes inside Quickthorn (OAuth flows, `rclone config create`). Users run `rclone config`; Quickthorn links to the instructions. Deferred.
- Bundling rclone, or auto-installing and updating it.
- A promise of provider breadth. Quickthorn declares what each remote reports and tests three backend profiles with fakes. Other rclone backends work to the extent their reported features are honest. Only S3-compatible storage, Google Drive and OneDrive get manual native evidence in this change.
- Filesystem watching on cloud remotes, quota display (`operations/about`), cloud trash browsing, sharing links, version history, `rclone mount` integration and bisync.
- Delegating cloud-to-cloud or local-to-cloud transfers wholly to rclone (`sync/copy`, `operations/copyfile` with a local source). Transfers use the existing generic streaming path, except same-remote server-side copy and move.
- Using remote hashes for checksum tools without downloading. This is an opportunity for `duplicates-and-checksums` and is not built here.
- Pin ("Always keep on this device") and free-up actions for sync folders.
- Hydration progress inside Quickthorn. The OS sync client shows its own progress; Quickthorn shows that a read is in progress and can be cancelled.
- Placeholders on Linux. There is no standard. FUSE clients such as `rclone mount` or onedriver look like ordinary files.

## Decisions

### Part A — cloud remotes

1. **Bridge a user-installed rclone over `rclone rcd`; do not embed OpenDAL now.**

   | Criterion | (a) rclone `rcd` bridge | (b) OpenDAL in-process |
   | --------- | ----------------------- | ---------------------- |
   | OAuth apps | None. Remotes and tokens live in the user's `rclone.conf`; rclone refreshes tokens | Quickthorn must register and maintain Google, Microsoft and Dropbox client IDs. Google Drive full access is a restricted scope that needs a paid security assessment. Quickthorn must also own token storage and refresh |
   | Breadth and maturity | More than 70 backends with years of production use, retries, rate-limit handling, chunked uploads and name encoding for OneDrive/Drive | Strong for object stores (S3, GCS, Azure Blob, B2). Drive, OneDrive and Dropbox services are younger and need Quickthorn-owned OAuth |
   | Dependencies (tech-stack) | No new Rust crate: an HTTP/1.1 loopback client from crates already in `Cargo.lock` (reqwest/hyper through Tauri). New *optional external runtime*, like Git under ADR-0162 | A large new crate tree with per-service features compiled into every frontend, including the static musl TUI (ADR-0081) |
   | Packaging | Unchanged. Missing rclone disables cloud only | Binary size and audit surface grow for every user |
   | Process boundary | rclone crashes or hangs cannot take down Quickthorn, but Quickthorn must supervise a child process | In-process; a backend panic is Quickthorn's panic |
   | Testability | `FakeRclone` behind an `RcloneRpc` port; optional real-rclone e2e with rclone's in-memory backend | In-memory service available |

   rclone wins on the R12 criteria Quickthorn cannot satisfy cheaply itself: authentication ownership and breadth with verified semantics. It also matches `docs/roadmap.md` §3, which names rclone as the reference remote integration. `docs/networking-plan.md` open decision 3 mentions OpenDAL for a future WebDAV provider. That path now belongs to `additional-remote-protocols`, and this change updates the note. OpenDAL remains a possible later built-in path for S3 alone if users without rclone ask for it. That would need its own ADR.

2. **Opt-in, detected, never bundled.** `cloud.rclone` (default off) controls whether Quickthorn may run rclone at all. `cloud.rclone_program` (default: find `rclone` on `PATH`) and `cloud.rclone_config` (default: rclone's own default file) are optional. When disabled, Quickthorn starts no process and makes no probe. Detection runs `rclone version` only when the setting is on and the user opens cloud status or connects. Quickthorn requires a minimum version, fixed by the spike and recorded in the ADR. Older versions give a typed `RcloneTooOld { found, minimum }`.

3. **A private bridge process.** Quickthorn starts one `rclone rcd` per workspace, lazily on the first cloud connect (or on startup when a saved `rclone` record has `auto_reconnect`).
   - **Binding and secrets:** it binds `127.0.0.1` on a port Quickthorn chooses. A random per-session user and password are passed through the child's environment (`RCLONE_RC_USER`, `RCLONE_RC_PASS`), never on the command line, which other local users can read. The credential is held in memory only.
   - **Forbidden options:** never `--rc-no-auth`, `--rc-web-gui` or `--rc-allow-origin`. `--rc-serve` is enabled only so ranged reads can stream (Decision 6), behind the same credential.
   - **Allowlist:** Quickthorn calls only `core/version`, `config/listremotes`, `operations/fsinfo`, `operations/list`, `operations/stat`, `operations/mkdir`, `operations/rmdir`, `operations/deletefile`, `operations/purge`, `operations/copyfile`, `operations/movefile`, `operations/uploadfile`, `job/status`, `job/stop` and `core/quit`. It never calls `config/get`, `config/dump`, `config/create`, `config/update`, `core/command` or `options/set`, which can return or change secrets or run arbitrary commands.
   - **Supervision:** `quickthorn-platform` places the child in a Windows job object that kills it when Quickthorn's handle closes, or in its own Unix process group with Linux `PR_SET_PDEATHSIG`. The bridge stops with `core/quit` on workspace shutdown. If the child dies, mounted cloud Locations become Unavailable, and reconnect starts a new child with backoff, like SFTP.

4. **Provider shape.** `quickthorn-vfs::rclone::RcloneProvider` implements the synchronous `VfsProvider` over an `RcloneRpc` port, with a private runtime like `SftpProvider`. The production port speaks HTTP to the bridge. `quickthorn-testkit::FakeRclone` implements the same port in memory with scripted backend profiles, call counters and fault injection (latency, 429, token expiry, process death, truncated JSON). `ProviderKind::Cloud` identifies it. One mount is one `remote:root` pair.

5. **A capability matrix read once per connect.** `operations/fsinfo` returns rclone's feature flags for the remote. Core caches the mapping on the mount and exposes it to `quickthorn-cli` and the frontends:

   | Quickthorn capability | Source in rclone `fsinfo` | When absent |
   | --------------- | ------------------------- | ----------- |
   | `rename` (file, server-side) | `Move` | If `Copy` exists, file rename is a server-side copy followed by a delete, reported as `rename_atomic: false`. Otherwise `rename: false`, and the engine moves by streaming copy plus delete as for any provider |
   | Directory rename | `DirMove` | Typed `DirectoryRenameUnsupported` (it would copy every object). F6 Move still works as an ordinary job with progress |
   | `fast_copy` (same remote) | `Copy` | Generic streaming copy |
   | `mkdir` | `CanHaveEmptyDirectories` | Typed `EmptyFoldersUnsupported`. Copying an empty folder reports it as skipped with that reason |
   | `atomic_publish` | — | Always `false` in this change, so the engine shows its existing non-atomic warning. A backend may be promoted later only with conformance evidence |
   | `watch` | — | Always `false`; manual refresh, as for SFTP |
   | Case handling | `CaseInsensitive` | Conflict checks compare names case-insensitively on such remotes |
   | `mtime_precision` | `Precision` | When rclone reports no modification-time support, mtime is the upload time, marked as such; compare uses `max(user tolerance, precision)` |
   | Hash types | `Hashes` | Reported only; not used in this change |
   | Read-only remote | write calls refused with permission error | Typed `ReadOnlyRemote` after the first refusal; flags updated for the session |

   Mutation proofs are unsupported on cloud remotes. Destructive inverses are therefore unavailable, and Undo reports a barrier for overwrite and delete, as the vfs-provider contract requires. Deletes are treated as permanent for confirmation purposes (ADR-0058), even where the provider keeps its own trash, because Quickthorn cannot prove it.

6. **I/O paths.**
   - **Listing:** `operations/list` (non-recursive, no MIME types, no hashes, with modification time only where the backend's listing already includes it). For S3-style backends this means server modification time instead of a per-object metadata request. The spike verifies the exact option per profile. Quickthorn parses the JSON array incrementally into the listing stream. Prefix-only directories on object stores have `mtime: None`.
   - **Reads:** HTTP `GET` on the `--rc-serve` object URL with `Range`, so viewer windows and resumed reads do not download from the start. If the spike finds a backend where ranges are ignored, reads at an offset report `Unsupported { op: seek }`. The viewer then refuses windows past the first chunk instead of downloading silently.
   - **Writes:** streaming `operations/uploadfile`. A failed or cancelled upload deletes the destination object only if this job created it.
   - **Same-remote copy/move:** `operations/copyfile` and `movefile` run as async rclone jobs, so `job/stop` cancels them. No bytes pass through Quickthorn.

7. **Consistency and names.** Quickthorn never assumes read-after-write listing on a remote. After its own mutations it reconciles the pane from operation outcomes (existing behaviour) and does not treat "missing from the next listing" as failure. Google Drive allows two objects with the same name in one folder. Listing shows both, and any mutation addressed by that name returns `AmbiguousName`, with a pointer to `rclone dedupe`. Quickthorn does not deduplicate. rclone's name encoding stays rclone's concern. Quickthorn displays the decoded names rclone returns.

8. **Saved connections.** Kind `rclone` stores `remote` (the rclone remote name without the colon), optional `remote_root` and `auto_reconnect`. It has no host, port, username or secret. The Location id derives from the rclone configuration path digest, remote name and root, so two configuration files with the same remote name do not collide. An encrypted `rclone.conf` needs its password: explicit input, or the OS keychain under service `quickthorn.rclone` and account `<config path>`, stored only on consent and passed to the child as `RCLONE_CONFIG_PASS`. The connections schema version increases. Older Quickthorn builds refuse a store containing `rclone` records, and this downgrade limit is documented beside the loader.

### Part B — online-only files

9. **Availability comes from data the listing already holds.** `Metadata.availability: Availability { Ordinary (default), OnlineOnly, AlwaysKept }`. `Ordinary` means "no placeholder evidence", not "proven local". Decoding is a pure function in `quickthorn-platform`:
   - **Windows** (bulk record or the `read_dir` fallback's attributes): `RECALL_ON_DATA_ACCESS` (0x00400000), `RECALL_ON_OPEN` (0x00040000) or `OFFLINE` (0x00001000) give `OnlineOnly`. `PINNED` (0x00080000) without those bits gives `AlwaysKept`. On a directory, `OnlineOnly` means the folder's contents have not been fetched yet. Opening it is explicit navigation, so it is allowed and uses the existing listing progress and cancel controls.
   - **macOS:** `st_flags & SF_DATALESS` (0x40000000) from the existing `lstat` gives `OnlineOnly`. There is no cheap "always kept" signal, so it is never reported.
   - **Linux:** always `Ordinary`.
   - **Remote, archive and fake providers:** report `Ordinary`, except `FakeVfs`, which can script any value.

10. **One content-access policy in core.** Every content read declares a purpose:
    - **Explicit:** F3 open, F4 edit, system open/Open With, copy/move/pack sources across volumes, and the F3 "Download and view" confirmation.
    - **Implicit:** Quick View, thumbnails, content Find, compare and sync by content, checksums and duplicates, multi-rename metadata fields, custom columns, and file-type sniffing.

    The policy is one function: `(purpose, availability) → Proceed | Skip(OnlineOnly) | Confirm(OnlineOnly { size })`.
    - **Implicit reads:** never proceed on `OnlineOnly`. Their results carry the reason `online_only`. Find and sync count it as incomplete coverage and never as a negative or equal result.
    - **F3:** returns `Confirm`, and `view.open --download` (desktop: Enter on the prompt) proceeds.
    - **Copy, move and pack:** proceed, because downloading is the point of the action. The confirmation shows how many of the chosen rows are online-only (known from the listing) and their logical size. The job report counts online-only descendants found during the walk.
    - **No content read:** rename, same-volume move, delete and trash never read content.

    The in-flight `thumbnails-and-custom-columns` and `duplicates-and-checksums` changes consume this policy instead of inventing their own. The tasks record this as a coordination point.

11. **Stale markers fail safe.** A file can become online-only after it was listed.
    - **macOS:** implicit-read workers set the per-thread I/O policy `IOPOL_TYPE_VFS_MATERIALIZE_DATALESS_FILES = OFF` (in `quickthorn-platform`), so a read of a dataless file fails instead of downloading. Core maps that failure to `Skip(OnlineOnly)`.
    - **Windows:** an implicit read re-checks attributes on the opened handle before the first byte read (`GetFileInformationByHandleEx` with attribute-only access, which does not recall). Whether a stronger per-process or per-handle "no recall" guard exists for Cloud Files is open question 3.
    - **Cost:** both checks happen on the content path, which already does I/O, never on the listing path.

## Risks / Trade-offs

- [`file-color-rules` also modifies `vfs-provider` "Metadata carries file type and hidden flag" (adding read-only/system/executable flags)] → Whichever change archives second rebases its MODIFIED text onto the other's, keeping both the attribute flags and `availability`.
- [rclone `rc` API shapes and flags differ between versions] → A minimum version is pinned in the ADR, and `FakeRclone` fixtures are recorded from that version. The CLI cloud status reports the detected version, and a version-matrix check is part of the native evidence.
- [`--rc-serve` range support or listing options may differ per backend] → Task 1 spike verifies the S3-, Drive- and OneDrive-like profiles before provider work. Unsupported ranges degrade to a typed refusal rather than a silent full download.
- [Shared rclone client IDs for Google Drive are rate-limited] → This is rclone's and the user's configuration concern. Quickthorn maps 429/403 rate-limit errors to typed `RateLimited { retry_after }`, and the user guide links rclone's advice on using your own client ID.
- [A local user could reach the loopback bridge] → It needs the random per-session credential, which is passed by environment and never written down. The allowlist means Quickthorn itself never calls secret-returning methods, but rclone still exposes them to anyone holding the credential. The ADR states this.
- [On macOS, rclone can outlive a crashed Quickthorn (no parent-death signal)] → It remains authenticated and loopback-only. It is a documented limitation, and Quickthorn starts a fresh bridge on next launch. Killing by recorded PID is rejected because of PID reuse.
- [Very large cloud folders are listed whole inside rclone] → Quickthorn parses incrementally and keeps its existing columnar listing. The listing deadline and cancel controls apply. rclone's own memory for one huge prefix is outside Quickthorn's budget, and the user guide says so.
- [The connection kind list conflicts with `additional-remote-protocols`] → Both changes extend the same `sftp`/`smb` list. Whichever archives second merges the kind list and the schema version bump in `connection-manager`.
- [Downgrade] → An older Quickthorn fails loudly on a store containing `rclone` records, by design ("unknown kinds MUST fail"). This is documented beside the loader and in the user guide.
- [Placeholder bits from non-cloud HSM software (`OFFLINE`)] → These are treated as online-only too, which is the safe direction: no implicit recall from tape or archive tiers either.
- [Explicit F3 download blocks a read until the sync client finishes] → The read runs on the viewer worker and is cancellable from the viewer. If the OS read cannot be interrupted, cancel detaches and the result is discarded. A cancelled download may still complete in the sync client; the user guide says so.
- [No CI machine has OneDrive or iCloud] → Decoding is unit-tested from attribute values, and policy tests use `FakeVfs`. Real placeholders get manual native evidence on Windows (OneDrive) and macOS (iCloud Drive), recorded under `design/workspace-refresh/evidence/cloud-storage-access/`.

## Open Questions

1. Minimum rclone version, and whether all three profiles honour `Range` on `--rc-serve` and offer a listing option without per-object requests (task 1 spike).
2. Real-rclone e2e in CI needs a pinned rclone on the Linux runner. That is new CI infrastructure and needs the user's approval before tasks 9.2–9.3. Without it, real-rclone e2e is local and opt-in, and CI runs only `FakeRclone`.
3. Windows: is there a supported Cloud Files guard that refuses recall for a handle or thread, stronger than the attribute re-check?
4. Can the remote type (drive, s3, onedrive) be shown from a call that returns no secrets? `config/listremotes` returns names only in older versions. If not, Quickthorn shows the name and the type reported by `fsinfo`.
5. Generic `quickthorn-cli settings` `--json` output and dry run (settings-ux rule 12) are not built yet. Does this change wait for them, or land them for all keys first as a separate change? The tasks assume they arrive first.
