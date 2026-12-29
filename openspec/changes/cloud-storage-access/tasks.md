Phasing: **Phase 0** settles evidence and decisions for both parts. **Phase 1 (Part B, online-only files)** needs no new dependency and ships first. **Phase 2 (Part A, cloud remotes through rclone)** starts after its ADR is accepted. Each phase ends with its own product loop and docs, so Part B can be verified and merged before Part A lands. Run Cargo commands one at a time, with `--jobs 2` and `-- --test-threads=2` (AGENTS.md).

## 1. Phase 0 — Evidence and decisions

- [ ] 1.1 Run the rclone spike against the S3-like (rclone `memory` backend plus one S3-compatible endpoint), Google Drive and OneDrive profiles. Fix the minimum rclone version. Check `--rc-serve` `Range` support and the listing options that avoid per-object requests per profile. Record `operations/fsinfo` feature fields, and whether a secret-free call reports the remote type (open questions 1 and 4). Capture JSON fixtures for `FakeRclone`. Verify: notes and fixtures are recorded under `design/workspace-refresh/evidence/cloud-storage-access/rclone-spike/`, and `design.md` open questions 1 and 4 are answered.
- [ ] 1.2 Run the placeholder spike. Record the Windows attribute values and reparse tags for OneDrive online-only, locally available and always-kept files and folders. Record macOS `st_flags` for iCloud Drive dataless files. Test whether the macOS per-thread materialisation policy makes a read fail without downloading. Look for a stronger Windows no-recall guard (open question 3). Verify: values are recorded under `.../cloud-storage-access/placeholder-spike/`, and the file stays online-only after each probe.
- [ ] 1.3 Write the ADR "Bridge a user-installed rclone for cloud remotes": option table (rclone bridge vs OpenDAL), private-bridge security model and method allowlist, supervision per OS, minimum version, and the HTTP client choice from crates already in `Cargo.lock`. Add the rclone runtime and HTTP client rows to `docs/tech-stack.md` and update `docs/adr/README.md`. Verify: the ADR is indexed, and `Cargo.lock` gains no new package when the client is added in 5.2.
- [ ] 1.4 Write the ADR "Online-only files follow one content-access policy": availability sources per OS, explicit vs implicit purposes, stale-marker guards, and which consumers must use it. Verify: the ADR is indexed in `docs/adr/README.md`.
- [ ] 1.5 Ask the user about open question 2 (a pinned rclone on the Linux CI runner) and open question 5 (generic `quickthorn-cli settings --json --dry-run` first). Record the answers in `design.md`. Verify: both questions have recorded decisions before tasks 6.1 and 7.2 start.

> **Partly delivered 2026-12-26 (ADR-0219).** `VfsProvider::is_online_only` and the skips in Quick View, Find, compare by content, thumbnails, image columns and Multi-Rename photo fields are in place. Tasks 2.1, 3.2 and 3.4 build on that instead of a second check; what is left of Part B is showing availability in listings, the F3 question and the transfer counts.

## 2. Phase 1 (Part B) — Availability in platform and VFS

- [ ] 2.1 Add pure availability decoders in `quickthorn-platform`: Windows attributes to availability, macOS `st_flags` to availability, Linux constant. Write table tests for every bit combination from 1.2. Verify: `cargo test -p quickthorn-platform availability`.
- [ ] 2.2 Add `Metadata.availability` (default `Ordinary`) in `quickthorn-vfs`. Wire `LocalProvider`: the Windows bulk record and its `read_dir` fallback, and the macOS `lstat` `st_flags`. Extend the Windows bulk-vs-entry parity test with availability. Add per-entry availability plus open/read counters to `FakeVfs` in `quickthorn-testkit`. Verify: `cargo test -p quickthorn-vfs` and `cargo test -p quickthorn-testkit`.
- [ ] 2.3 Prove the listing budget is unchanged: the listing call counts with and without placeholders are equal in tests, and the local listing benchmark passes. Verify: `cargo test -p quickthorn-vfs listing` and `quickthorn-cli bench --check` for the listing scenarios.

## 3. Phase 1 (Part B) — Content-access policy in core

- [ ] 3.1 Implement the core content-access policy (`purpose × availability → Proceed | Skip | Confirm`) with a full matrix unit test. Verify: `cargo test -p quickthorn-core content_access`.
- [ ] 3.2 Route the implicit consumers through the policy: Quick View, content Find, sync compare by content, multi-rename metadata fields, file-type sniffing. Add the macOS materialisation guard to implicit-read workers and the Windows handle re-check, both in `quickthorn-platform`. Each consumer gets a `FakeVfs` test showing zero reads for online-only entries, plus a stale-availability test. Verify: `cargo test -p quickthorn-core`.
- [ ] 3.3 Add the explicit paths: the `view.open` confirmation request and `download` flag; online-only counts in copy/move/pack confirmations; the online-only descendant count in `quickthorn-ops` job reports; zero content reads for rename, same-volume move, delete and trash. Verify: `cargo test -p quickthorn-core viewer` and `cargo test -p quickthorn-ops`.
- [ ] 3.4 Coordinate the in-flight `thumbnails-and-custom-columns` and `duplicates-and-checksums` changes. Whichever lands second wires thumbnails, custom columns and checksum/duplicate passes through the policy, with an online-only `FakeVfs` test each. Verify: each of those consumers has a passing online-only skip test when both changes are in master.
- [ ] 3.5 Add the Part B `quickthorn-api` shapes (row `availability`, viewer confirmation, `online_only` skip reason, transfer counts) and update snapshots deliberately. Verify: `cargo test -p quickthorn-api`.

## 4. Phase 1 (Part B) — Frontends, product loop, docs

- [ ] 4.1 Update `quickthorn-cli`: availability in `ls --json`, the online-only skip in find/sync/checksum output, `view --download`, and the Quick View online-only state. Add a headless e2e over a `FakeVfs` placeholder fixture asserting the domain effects in the `online-only-files` spec. Verify: `cargo test -p quickthorn-cli --lib` plus the new integration target.
- [ ] 4.2 Desktop: availability markers with accessible names, the F3 "Download and view" prompt, the Quick View online-only notice, and the online-only line in transfer confirmations. Regenerate API types. Verify: Vitest, the contrast gate, the row-motion gate and `vite build`.
- [ ] 4.3 TUI: text markers, the F3 download prompt, the Quick View notice and the transfer confirmation line. Verify: `cargo test -p quickthorn-tui`.
- [ ] 4.4 Record native evidence on Windows (OneDrive) and macOS (iCloud Drive). Markers match Explorer/Finder. Quick View, content Find and compare by content leave files online-only. F3 with download opens the file. A copy confirmation shows the count. Verify: evidence is recorded under `.../cloud-storage-access/native-online-only/`, including the platform limits found.
- [ ] 4.5 Docs: add an "Online-only files" section to `docs/user-guide.md` (markers, what never downloads, what asks, platform limits including Linux, pin/free-up deferred). Add the `quickthorn-cli` flags to `docs/running-quickthorn.md` and a sync-folder note to `docs/tc-migration.md`. Verify: the docs link check passes, and every command in the docs runs as written against the fixture.

## 5. Phase 2 (Part A) — Bridge and provider

- [ ] 5.1 Add the rclone process supervisor in `quickthorn-platform`: locate and read the version, spawn `rcd` with environment-only credentials on loopback, Windows job object, Unix process group with Linux parent-death signal, and stop through `core/quit` and then kill. Test with a fake spawner, asserting argv carries no secret and environment holds it. Verify: `cargo test -p quickthorn-platform rclone`.
- [ ] 5.2 Add the `RcloneRpc` port in `quickthorn-vfs`, exposing only allowlisted methods as functions. Add the production HTTP client from the 1.3 crate choice. Add `FakeRclone` in `quickthorn-testkit` with S3-like, Drive-like and OneDrive-like profiles from the 1.1 fixtures, call recording and fault injection (latency, 429, token expiry, process death, truncated JSON). Verify: `cargo test -p quickthorn-vfs rclone_rpc` and `cargo test -p quickthorn-testkit`, plus `Cargo.lock` has no new package.
- [ ] 5.3 Implement `RcloneProvider`: incremental list, metadata, ranged reads, streaming upload with partial-object cleanup, mkdir/rmdir/delete, rename rules, same-remote server-side copy/move as cancellable jobs, capability matrix mapping, and typed refusals. Run the shared conformance suite over all three profiles, with declared differences per ADR-0015. Verify: `cargo test -p quickthorn-vfs rclone`.

## 6. Phase 2 (Part A) — Core

- [ ] 6.1 Add the `[cloud]` settings (`rclone`, `rclone_program`, `rclone_config`) with validation, plain descriptions, `--json` and dry run (following the 1.5 decision). Add entries to `docs/agent-settings-guide.md`. Verify: `cargo test -p quickthorn-core settings`, and the settings-ux rules 1–12 checklist is ticked in the PR description.
- [ ] 6.2 Add connection kind `rclone` (remote, root), the schema version bump with migration, the downgrade limit documented beside the loader, and the `quickthorn.rclone` configuration-password consent flow with `FakeCredentialStore`. Verify: `cargo test -p quickthorn-core connections`.
- [ ] 6.3 Wire attempts, `locations.connect`, disconnect, the workspace-owned bridge lifecycle, auto-reconnect (including "skipped: cloud access off"), Location ids/labels/availability and `ProviderKind::Cloud` pane chrome. Verify: `cargo test -p quickthorn-core locations` and `cargo test -p quickthorn-core connections`.
- [ ] 6.4 Engine routing: server-side copy/move on the same remote, server-side copy-then-delete file rename, the non-atomic publish warning, Undo barriers for unsupported proofs, permanent-delete confirmation, and outcome-based reconciliation under a lagging listing. Verify: `cargo test -p quickthorn-ops` and `cargo test -p quickthorn-core` with `FakeRclone`.
- [ ] 6.5 Make directory sync use the declared modification-time precision. Verify: `cargo test -p quickthorn-core sync`.
- [ ] 6.6 Add the Part A `quickthorn-api` shapes (`ConnectionKind::Rclone`, `ProviderKind::Cloud`, cloud status/remotes/info queries, typed refusals) and update snapshots deliberately. Verify: `cargo test -p quickthorn-api`.

## 7. Phase 2 (Part A) — CLI product loop

- [ ] 7.1 Add `quickthorn-cli cloud status|remotes|info`, connect/save for kind `rclone`, and `--json` everywhere. Add a headless e2e over `FakeRclone`: connect, list, upload, ranged view, server-side copy, S3-like refusals, expired token and bridge death. Verify: `cargo test -p quickthorn-cli --lib` plus the new cloud integration target.
- [ ] 7.2 Add a real-bridge e2e against rclone's in-memory backend. It runs when rclone is available, and otherwise records an explicit "rclone not installed" not-applicable reason. Enable it in CI only if 1.5 approved the runner change. Verify: it passes locally with rclone installed, and the run record names its outcome.

## 8. Phase 2 (Part A) — Desktop and TUI

- [ ] 8.1 Desktop: the "Cloud storage (rclone)" choice in Connect to Server (remote list, folder, unlock with keychain consent, plain-language refusals with actions), the Cloud breadcrumb glyph and accent, and the Settings "Cloud storage" section. Regenerate API types. Verify: Vitest, the contrast gate, `vite build`, and the Playwright connect-form smoke against a `FakeRclone`-backed bridge build.
- [ ] 8.2 TUI: the rclone kind in the Connect dialog, Cloud chrome label, Settings entries and refusal messages. Verify: `cargo test -p quickthorn-tui`.

## 9. Phase 2 (Part A) — Native evidence and docs

- [ ] 9.1 Record native evidence on Windows plus one of Linux or macOS with a real rclone, for an S3-compatible remote, Google Drive and OneDrive. Cover browse, view at an offset, copy both ways, file and folder rename per the matrix, typed refusals, expired-token message, and the bridge stopping on exit. Verify: evidence is recorded under `.../cloud-storage-access/native-cloud/`, with any matrix difference from the spike fixed in code or documented.
- [ ] 9.2 Docs. In `docs/user-guide.md`, add "Cloud storage with rclone": set up remotes with `rclone config`, turn on cloud storage, connect and save, the capability table, limits (no watching, non-atomic uploads, eventual listings, duplicate names, downgrade). In `docs/tc-migration.md`, map TC cloud plugins to rclone remotes. In `docs/running-quickthorn.md`, document the cloud commands. Update `docs/networking-plan.md` open decision 3 and the R12 status in `docs/roadmap.md`. Verify: the docs link check passes, and the documented commands run against `FakeRclone`.

## 10. Finish

- [ ] 10.1 Run the workspace gates: `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --check`, `cargo test --workspace --exclude quickthorn-cli`, then `cargo test -p quickthorn-cli --lib` and the affected non-soak CLI targets. Record the e2e outcome for both parts. Verify: all gates pass, and pre-existing failures are listed separately from regressions.
