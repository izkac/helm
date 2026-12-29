# Quickthorn — MVP Implementation Plan

**Status:** Closed 2026-08-11 — kept as history (origin v1.0, 2026-07-23). For current work see [roadmap.md](roadmap.md).
**Companion to:** [ARCHITECTURE.md](ARCHITECTURE.md) — the founding principles (P1–P4), crate layout, budgets, and keymap defined there govern every phase below.

**Open gaps:** several checklist items below were reworded or deferred when the plan closed (hardware, signing secrets, or design choices recorded in ADRs). They are marked where they appear and are not met criteria.

---

## 1. What "MVP" means for Quickthorn

The MVP is the release where a daily Total Commander user can switch to Quickthorn for real work and not switch back. That bar — not a demo, not a feature checklist — decides scope.

Concretely, MVP means:

1. **The TC core loop is complete and fast**: dual panes, tabs, TC keybindings, selection model, copy/move/delete/rename with a proper background queue, quick filter, archives as directories, find files, view files.
2. **Remote filesystems are first-class, not an afterthought**: NAS shares (SMB), SFTP, and OS-mounted network locations browse and transfer through the same panes, same keybindings, same operation queue as local disks. This is Quickthorn's headline differentiator at launch — TC treats remote as a bolted-on FTP client; Quickthorn treats it as just another directory.
3. **All founding principles hold**: budgets green in CI (P1), every feature drivable via `quickthorn-cli` (P2), TC keymap contract honored (P3), harness + regression contract enforced (P4).

### MVP scope at a glance

| In MVP | Deliberately not in MVP |
|---|---|
| Dual panes, tabs, TC keymap, command palette | Plugin system / public extension API |
| Full selection model (Insert, Space, Num+/−/*, patterns) | Directory sync / compare-by-content tool |
| Copy/move/delete/rename/mkdir; queued, pausable, crash-safe | FTP (legacy; SFTP covers the need) |
| Trash integration, conflict resolution | Cloud object storage (S3, Drive, Dropbox) |
| Quick filter, directory hotlist, history, drive/mount menu | Spacedrive-style global index/library (see §6.5) |
| Archives as directories: zip/tar/gz read+write, 7z/rar read | Archive formats beyond those four |
| Find files (name + content) across any VFS location | Duplicate finder, checksum tools |
| F3 viewer (text/hex/image), Ctrl+Q quick view panel | Internal editor (F4 opens external editor) |
| **SMB/NAS + SFTP + OS mounts, discovery, credential store** | Multi-user / sync between Quickthorn instances |
| Basic multi-rename (Ctrl+M) | Regex-programmable rename scripting |
| Light/dark themes, session restore | Full theme marketplace / custom widget layouts |
| `quickthorn-tui` (Phase 3½ browse shell, and the later terminal viewer, search UI, and connection manager) | — |

---

## 2. Phase plan

Phases are sequential gates, not sprints; each has exit criteria tied to the founding principles. Effort is calibrated for one experienced developer full-time; parallelize where noted. Total honest estimate to MVP: **~7–9 months solo**, compressible with a second contributor from Phase 3 (frontend/backend split along the P2 boundary is a natural seam).

### Phase 0 — Bedrock (2–3 weeks)

The infrastructure that makes every later phase honest. Nothing here is skippable; this is P1/P2/P4 made real before feature one.

- **Monorepo** (ARCHITECTURE §5.1, decision 10): one repository, one Cargo workspace: `quickthorn-core`, `quickthorn-vfs`, `quickthorn-ops`, `quickthorn-platform`, `quickthorn-api`, `quickthorn-testkit`, `apps/quickthorn-cli`, `apps/quickthorn-desktop` (empty shell), `apps/quickthorn-tui` (empty shell).
- CI on Linux + Windows + macOS from the first commit: build, test, clippy (with the no-panic lint set for core crates), format, coverage reporting.
- `quickthorn-testkit` v0: `FakeVfs` implementing the `VfsProvider` trait, declarative fixture builder, fixture generator for the 100k-entry stress directory.
- Benchmark harness (Criterion) wired into CI with budget enforcement plumbing (budgets can be provisional numbers until Phase 1 calibrates them on reference hardware).
- `quickthorn-api` v0: command/query/event type skeleton with schema snapshot guard.

**Exit:** a trivial `quickthorn-cli ls` lists a `FakeVfs` fixture through the full core → API path on all three OSes in CI, with coverage gates and API snapshots active.

### Phase 1 — VFS + listing engine, headless (3–4 weeks)

The performance-critical heart, built and proven without any UI.

- `VfsProvider` trait finalized (streaming listings, capabilities, `VPath` with cross-provider mount points — designed now for archives and remote, implemented for local only).
- Local disk provider: enumeration, metadata, watch (`notify`), symlink handling, hostile-filename fixtures passing on all OSes.
- Listing engine: compact columnar table, incremental sort, type-to-filter, windowed queries (`query_window`), watch-driven in-place patching.
- `quickthorn-cli`: `ls`, `sort`, `filter`, `watch`, `bench` subcommands driving it all headless.
- Property tests for path resolution and sort/filter invariants; budgets calibrated and enforced: 100k enumerate < 150 ms, re-sort < 50 ms, filter keystroke < 30 ms.

**Exit:** all §3 listing budgets green in CI on real hardware; navigation and filtering fully exercised via `quickthorn-cli`; mutation testing baseline established for `quickthorn-core`/`quickthorn-vfs`.

### Phase 2 — The panel: desktop shell + TC navigation (4–6 weeks)

The first pixels — and the phase where "feels like TC, looks modern" is won or lost.

**Delivered as two tracked changes.** Most of what this phase lists is product logic,
not UI: panes, tabs, cursor, navigation, history, selection, the command registry, and
keymap resolution all belong in core under P2 and are provable through `quickthorn-cli`
without pixels. So **2A** builds that core UI-state layer headless (plus the
`quickthorn-platform` v0 drive enumeration it needs and the API rework it forces — addressing
moves from paths to opaque pane/tab IDs), and **2B** builds the Tauri/SolidJS shell
against an API that is already proven. If the shell does not turn out to be thin, that
is a core defect caught before it calcifies around one frontend — the same argument
Phase 3½ makes for the TUI, applied a phase earlier where it is cheaper. The exit
criteria below are unchanged; only the delivery is staged. The Linux webview spike (R9)
runs during 2A so 2B never starts on an unvalidated assumption.

**STATUS 2026-08-04.** 2A is archived. **2B was itself split**: `2B-i` shipped the shell
that proves the API under a render loop — Tauri window, SolidJS app, design tokens,
virtualized panel over windowed queries, dual panes and tabs, keymap wiring, live
invalidation, and an automated acceptance run. `2B-ii` carried the rest of the list below:
command palette, directory hotlist, per-pane history UI (overlays), session restore,
and the Playwright smoke suite — finished theming shipped separately, in
`phase-7-ux-polish` (below), not here: three persisted themes (dark, light, night-quickthorn,
plus a `system` mode that defers to the OS via media query), contrast-checked, with
`ui.theme_cycle` in the command registry but no default keybinding yet (tracked as
finding F23; a picker lands with the Config UI bullet below). **Session restore,
Playwright CI smoke, and Alt+F1/F2 locations/drive menu are archived.** One exit criterion remains open: the scrolling budget is measured but
unenforced until R9 has a host worth believing (see the risk register). The shell is
a navigator — and after Phase 3B it is also a file manager: the desktop attaches the
operation queue and shows progress / conflicts instead of refusing writes at the
bridge.

- Tauri 2 shell; SolidJS app skeleton; design tokens + light/dark themes from the start (retrofitting theming is misery).
- Virtualized file panel over windowed queries: 60 fps scrolling on the 100k fixture is the acceptance test, measured, on all three OSes.
- Dual panes + tabs (Ctrl+T/W), active-pane model (Tab), path breadcrumb/editor.
- TC keymap layer: command registry, keymap resolution in core, full §7.1 navigation set (Enter, Backspace, Ctrl+\, Ctrl+PgUp/PgDn, Alt+F1/F2 drive menu, Ctrl+R, Ctrl+U, Ctrl+Left/Right). Keymaps support **variant layers** from the start (ARCHITECTURE §7) so the terminal-safe alternates for `quickthorn-tui` are a data file, not a code change.
- Selection model, exactly TC's semantics: Insert advances, Space toggles + computes dir size, Num+/Num−/Num* pattern select/deselect/invert, Ctrl+A.
- Quick filter (Ctrl+F per §7.2), directory hotlist (Ctrl+D), per-pane history (Alt+Down).
- Command palette (Ctrl+P): fuzzy search over the full command registry, shows current bindings — Quickthorn's discoverability backbone.
- `quickthorn-platform` v0: drive/mount enumeration (this is also groundwork for Phase 5 — network mounts appear here).

**Exit:** a TC user can navigate blind — every §7.1 navigation/selection binding works; scrolling/sort/filter budgets green *in the real UI*; session state (panes, tabs, cursor) lives in core and restores on restart; Playwright smoke suite in CI.

### Phase 3 — Operations: the part users must trust (4–5 weeks)

The highest-stakes phase. P4's fault-injection and crash-safety machinery is not optional here — it is the feature.

**Delivered as three tracked changes, because the bullets below assume a VFS write side that
does not exist.** A scoping audit before planning found that neither `LocalProvider` nor
`FakeVfs` implements *any* write-side method — `write`, `read`, `mkdir`, `delete`, `rename` are
declared on the trait, flagged in `Capabilities`, and implemented nowhere. Phase 1 built a
thorough read path and stopped. Worse for this phase specifically, `quickthorn-testkit`'s fault
injection is a single `Fault::Error(VfsError)` per path: all-or-nothing, with no way to express
"fail on the third write" or "ENOSPC at byte N" or a torn write, and no crash simulation at all —
though ARCHITECTURE §8.1 promises all of them. Those are exactly the mechanisms that prove a
cancelled copy leaves no orphan and a killed job rolls back.

- **3A-i** — the write path and the harness that can test it: `LocalProvider` and `FakeVfs`
  write/read/mkdir/delete/rename, fault injection with call counts and byte offsets, torn
  writes, and crash-at-checkpoint simulation.
- **3A-ii** — the operation engine, built against a harness that can actually fail it.
- **3B** — the queue UI (progress strip, job panel), with the Phase 2B shell.

**STATUS 2026-07-29.** 3A-i is archived. **3A-ii is built**: the job model and pre-scan,
per-item execution with the cross-device fallback, the queue with pause/resume/cancel and
progress, the five conflict policies with parked decisions and apply-to-all, a crash-safe
append-only journal, the fault matrix, and a crash suite that kills the engine in a **child
process** with `SIGKILL` at every checkpoint. The `file.*` commands are registered and bound at
the Total Commander chords; `quickthorn-cli`'s `mkdir`/`delete`/`rename` go through the queue, and
`copy`, `move` and `queue list|show|pause|resume|cancel|resolve|recover` drive it directly, over
a queue directory that survives between invocations. The product loop is recorded end to end in
`e2e.json`, including a **progress-driven** kill mid-copy and the recovery that finishes it. CI
names the invariants: the fault matrix, the engine's kill-at-every-checkpoint suite, and the
same guarantee through the real binary each have their own step beside the `quickthorn-ops` coverage
gate.

Two corrections the phase made to itself are worth carrying forward, because both were
capabilities the plan assumed and the code did not have. **Shutting a process down is not a
user cancelling** — the engine now records an interrupted job as abandoned rather than
cancelled, so it comes back `queued` and its id stays redeemable, where before a
fire-and-forget submission was journalled terminal and its work became permanently
unfinishable. And **a job runs inside the invocation that submitted it**: there is no daemon,
so `cancel` is durable across processes while `pause` only reaches a job a live session is
running, and `queue recover --resume` waits for what it restarted.

The `file.*` commands are now dispatched as well as registered: `quickthorn-cli workspace` attaches a
queue of its own, so a script can press `F5` and see the selection land in the other pane's
directory. **Phase 3B (2026-07-30)** lifts the desktop refusal: `ShellState::open` resolves the
queue dir (`QUICKTHORN_QUEUE_DIR` or platform default), attaches the engine without auto-resume, and the
Solid UI carries the progress strip, job panel, conflict card, and name prompts. Product-loop
evidence is `QUICKTHORN_UI_AUTORUN=queue` / `queue-restart` plus `quickthorn-cli` ResumeRecovered wiring.

Still open in 3A-ii: the three-OS verification run and the closing self-audit.
**Phase 3C (`phase-3c-os-trash`)** landed OS trash via `quickthorn-platform` (freedesktop / Recycle Bin
/ macOS Trash), `file.trash` on `F8`/`Delete`, and `quickthorn-cli trash` on the same queued path;
`Shift+Delete` stays permanent. **Phase 3D (`phase-3d-shift-f4-new-file`)** lands Shift+F4
**create-only**: `file.create`, `JobRequest::CreateFile`, and `quickthorn-cli new-file` publish a
zero-byte file under Fail; create stays create-only (F4 / `file.edit` landed later
in Phase 6d). **Provider-negotiated local fast copy shipped** in
`f75-local-copy-fast-path` (LocalProvider `copy_file_range` / FICLONE attempt,
engine negotiation + silent fallback); same-device rename and other fast paths
remain follow-ups under the same provider-negotiated interface.

Sequenced this way so the engine is never written against a harness incapable of falsifying it.
Phase 2A's recurring defect was tests asserting the right property about the wrong subject; here
the equivalent mistake would be data-safety invariants resting on tests that cannot fail, which
is far more expensive to discover late.

- `quickthorn-ops` engine: job queue with pause/resume/cancel, per-job + aggregate progress, persisted queue state.
- F5 copy, F6 move, Shift+F6 inline rename, F7 mkdir, F8/Del to trash (Shift+Del permanent), Shift+F4 new file.
- Pre-scan + conflict resolution (overwrite/skip/rename/apply-to-all); never a silent overwrite.
- Data-safety invariants mechanically verified: write-to-temp + rename, no partial file at final name, cancelled jobs leave no orphans, kill-and-restart at every checkpoint resumes or rolls back (harness crash-simulation from ARCHITECTURE §8.1).
- Fast paths, provider-negotiated: **local large-file copy** via
  `copy_file_range` / reflink where available (`f75-local-copy-fast-path`);
  same-device rename and further CoW specializations remain follow-ups.
  Throughput budget ≥ 95% of `cp`/Explorer — measured green on smoke
  `soak copy-tree` after F75.
- Trash via `quickthorn-platform` (freedesktop / Recycle Bin / macOS Trash), verified recoverable.
- Queue UI: unobtrusive progress strip + expandable job panel; errors actionable (what failed, on which file, why, what now).

**Exit:** full F5/F6/F7/F8 workflows via UI *and* `quickthorn-cli`; entire fault-injection matrix (ENOSPC, EACCES, torn writes, mid-job kill) green; copy throughput budget green.

#### Phase 3½ — `quickthorn-tui` skeleton (1–2 weeks, can run in parallel) — **done (2026-07-31)**

The second frontend starts here, deliberately minimal: dual-pane browsing, TC navigation and selection, F5/F6/F7/F8 driving the Phase-3 operation queue — rendered with ratatui, consuming core in-process, using the terminal keymap variant. No viewer, no config UI, no polish.

This is cheap *because* of P2 — panes, cursor, selection, sorting, and the queue all live in core; the TUI only renders windows of rows and forwards keys — and that is exactly the point: it is the living proof that the frontend is genuinely swappable, and it becomes a daily debugging tool (run Quickthorn over ssh against the real core on any box). If the skeleton is *not* cheap to build, that is a P2 violation to fix in core, caught months before it calcifies.

**Exit:** browse + copy/move/delete on a remote server over plain ssh; every capability shared with the desktop frontend exercised through identical core code paths. **Delivered:** dual-pane ratatui shell, terminal keymap variant, F5/F7 settle tests, name prompt, conflict banner; job panel/progress strip deferred.

### Phase 4 — Archives as directories (2–3 weeks)

The first proof that the VFS abstraction earns its keep.

**STATUS 2026-08-01 — slice (i) done; slice (ii) pack/7z/rar done.** Zip / tar /
tar.gz providers list/read/write (rewrite-on-commit), workspace `nav.enter` / parent
mount lifecycle, trash-as-member-delete, `cargo-fuzz` + corpus with Linux CI
corpus-replay smoke, and product-loop e2e (enter → ls → copy out/in → parent) are
landed. **Slice (ii) landed:** pack job + `file.pack` / Alt+F5 (`.zip` / `.tar` /
`.tar.gz` / `.tgz`), 7z read-only enter + copy-out, rar behind default-off `unrar`
(R5), 7z fuzz corpus in default CI, and product-loop e2e (pack zip; enter 7z →
copy out). **Still deferred in Phase 4:** extract wizards, encrypted archives.

- Zip and tar/gz providers: browse (Enter/Ctrl+PgDn descends into the archive), read, and write (pack via Alt+F5-style command, add/delete entries where format allows).
- 7z and rar providers: read-only browse + unpack.
- Copying between an archive and anywhere else is the ordinary Phase 3 code path — zero special-casing in the UI.
- Fuzzing corpus for all archive parsers (truncated/corrupted fixtures); malformed archives fail gracefully, never panic.

**Exit:** archives indistinguishable from directories in daily use; unpack/pack drivable via `quickthorn-cli`; fuzzers running continuously in CI.

### Phase 5 — Remote & NAS: the differentiator (5–7 weeks)

Seamless remote browsing, Spacedrive-style in feel: no separate "FTP client" mode, no modal connection dialog blocking the app — remote locations appear alongside local drives and behave identically. Design details in §3 below.

- **Locations model** in core: a unified registry of browsable roots — local drives, OS network mounts, saved remote connections, discovered NAS devices — surfaced in the Alt+F1/F2 menu, hotlist, and palette.
- **Tier 1 — OS-mounted network filesystems** (**shipped in core + `quickthorn-cli`**): UNC paths on Windows, existing SMB/NFS mounts on Linux/macOS through the local provider. Location registry + `locations.list` / `locations.open`; `quickthorn-cli workspace` proves list→open with injectable drive fixtures (no real NAS required in CI). Streaming listing budgets / slow-mount detection for dead NAS (UI never blocks, spinner within 50 ms, listing streams within 200 ms of first entry) **shipped** — session deadlines, API `enumeration_phase` / `ListingTimeout`, and `quickthorn-cli workspace --hang-list` product-loop e2e. `LocationKind` includes System / Local / Network (and Remote for in-app remotes below).
- **Tier 2 — SFTP provider** (`russh`/`russh-sftp`, pure Rust): **browse + transfer + reconnect + keychain/TOFU shipped** — `SftpProvider` list/metadata/read/write (`mkdir`/`delete`/`rename`; watch Unsupported), `LocationKind::Remote`, `locations.connect` / `disconnect` / `open` via MountTable, local↔SFTP `file.copy` through the operation queue (cross-mount Engine + `quickthorn-cli` workspace dual-pane e2e via `sftp-fixture`). **Proven:** reconnect-with-backoff and mid-transfer offset resume; OS keychain password store/retrieve (`keyring` via `quickthorn-platform`); host-key TOFU with `accept_new_host_key` and typed mismatch. Still deferred in this tier: connection pooling (shared remote-connection layer remains a follow-up reused by SMB).
- **Tier 3 — NAS via assisted OS mount** (**shipped — ADR-0038 / ADR-0090 / ADR-0092**): MVP browses NAS shares the OS already mounted (SMB/CIFS/NFS, mapped/UNC) as `LocationKind::Network` through LocalProvider — same Locations list/open path as Tier 1. For an unmounted SMB candidate, Quickthorn validates an explicit server/share, shows the OS command, and **Open**s it: Linux desktop uses GIO `mount_enclosing_volume` with GTK `MountOperation` (the OS credential dialog); CLI `--open` uses the planner mount argv (`gio mount` on Linux) with inherited stdio so a TTY can prompt; success is a matching network Location in the pane (typed failure otherwise), not a Quickthorn-mounted claim. Saved `kind=smb` rows store host/share with no password; Connect at startup remounts via a silent short spawn of that argv (no GTK dialog), not an in-app SMB client. `quickthorn-cli smb-assist` / `connections save --kind smb` prove the same Open/save/reconnect path. **Not** in-app SMB and **not** GPL/`libsmbclient` in the default build. R1 spike (`spikes/smb-viability/`) found pure-Rust crates immature for shipping and rejected libsmbclient; in-app `SmbProvider` remains deferred until a pure-Rust client is clearly viable.
- **Discovery** (**shipped in core, desktop, and `quickthorn-cli`** — ADR-0039 / ADR-0086 / ADR-0089): one `LanDiscoveryProbe` concurrently merges DNS-SD for `_smb._tcp`, `_sftp-ssh._tcp`, `_afpovertcp._tcp`, `_nfs._tcp`, `_webdav._tcp`, `_webdavs._tcp`, `_ftp._tcp`, and `_device-info._tcp` with IPv4 local-link WS-Discovery for Microsoft Publication Services computers. The CLI performs one bounded browse and exits; the desktop repeats that same bounded composite for the workspace lifetime and publishes its capped cache through `LocationsChanged`. Device-info may improve an exact-host machine label but never creates a row. SFTP remains a secret-free connection prefill, correlated SMB opens its mounted Location, unmounted SMB opens explicit OS assistance, AFP/NFS/WSD say **Mount with OS**, and WebDAV/secure WebDAV/FTP say **Use external client**. Discovery does **not** auto-register, mount, authenticate, save, or reconnect Locations. Session reconnect remains a later slice.
- **Credential store**: OS keychain via `keyring` (Secret Service / Windows Credential Manager / macOS Keychain). Quickthorn never writes secrets to its own config files.
- **Connection manager** (**shipped at CLI/core** — ADR-0040; the terminal connection manager ships, and desktop connection chrome has since shipped): saved SFTP and SMB locations in `data_dir()/connections.toml` (nickname, kind, host; SFTP port/user/optional `remote_root`; SMB `share`; optional `auto_reconnect`; never a password); command ids `connections.list` / `save` / `delete` / `connect`; `quickthorn-cli connections` + workspace `--connections-store` / `--no-auto-reconnect` / `--fake-credentials`. Palette-searchable titles ("Connect saved location").
- Operation queue over remote: transfers are ordinary jobs — pausable, resumable after reconnect, with throughput display.

**Exit:** browse a real NAS (SMB) and an SFTP host in a pane next to a local disk; copy both directions through the standard queue; pull the network cable mid-transfer → job pauses and resumes cleanly on reconnect; all of it drivable via `quickthorn-cli` (`connections` / `locations.connect` / `ls` / copy); fault-injection suite extended with latency/disconnect scenarios. **Connection-manager P2 complete** (CLI/core + fixture e2e); the terminal connection manager ships, and desktop connection chrome has since shipped.

### Phase 6 — Find, view, and power tools (3–4 weeks)

The remaining daily-driver TC features, all VFS-generic so they work on archives and remote for free.

- **Slice 6a — Alt+F7 find files** (**shipped at CLI/core** — ADR-0041; UI chrome deferred): name patterns + optional UTF-8 content search, scoped to any VFS location via recursive `VfsProvider::list` walk (no global index). Hits stream into a `FindSession` virtual listing (`query_window` → `WindowResult`). Commands `find.start` / `cancel` / `jump` / `feed_to_listbox`; default binding `Alt+F7` → `find.start`; `quickthorn-cli find` + workspace `exec find.*` / `query find`. MVP feed-to-listbox selects same-directory hits only. Product loop: `openspec/changes/archive/2026-08-02-phase-6-find-files/scripts/e2e-find-files.sh`. Desktop Find chrome shipped in Phase 7-iii. The terminal Find workspace ships, and Escape there still cancels.
- **Slice 6b — F3 internal viewer** (**shipped at CLI/core and desktop** — ADR-0042; desktop chrome shipped in Phase 7-iii): streaming `ViewerSession` over any readable VFS path — text (sparse line index + re-open/skip, UTF-8 / lossy encoding report), hex dump windows, image magic + dimensions (optional small preview); best-effort window-local syntax spans for common extensions. Never full-file load (`ReadHandle` chunks only). Commands `view.open` / `close` / `set_mode` / `goto`; default binding `F3` → `view.open`; `quickthorn-cli view` (alias `viewer`) + workspace `exec view.*` / `query view`. Extended post-MVP with bounded background single-line literal text search, next/previous with optional reported wrap, and one-based `view.goto_line`; desktop uses Ctrl+F/Ctrl+G and persists `viewer.wrap_f3`. Product loop: `openspec/changes/viewer-search-and-navigation/scripts/e2e-viewer-search.sh`. The terminal viewer presents that text search and one-based goto-line.
- **Slice 6c — Ctrl+Q quick view** (**shipped at CLI/core and desktop**; desktop chrome shipped in Phase 7-iii): inactive-pane overlay preview of the active cursor file via a dedicated quick-view `ViewerSession` (independent of F3). Listings on both panes are preserved; disable clears the overlay session. Live sync on cursor move; directories keep mode on with no file preview. Command `view.quick_toggle`; default binding `Ctrl+Q`; workspace `exec view.quick_toggle` / `query quick-view`. Extended post-MVP with independent search/goto state, stale-result cancellation on retarget, Ctrl+Shift+F search (Ctrl+F remains pane filter), and separate `viewer.wrap_quick_view` persistence. Product loop: `openspec/changes/viewer-search-and-navigation/scripts/e2e-viewer-search.sh`. The terminal quick view presents that search and goto-line.
- **Slice 6d — F4 external editor** (**shipped at CLI/core**): `file.edit` resolves an attached `tools.editor`, then `VISUAL`, `EDITOR`, and the supported platform default (Windows `notepad.exe`, macOS `open -e`, Linux `xdg-open`), maps the target through `to_os_path`, and launches via platform `EditorLauncher` (does not wait for exit). One-shot `quickthorn-cli edit` has no settings store, so it starts at `VISUAL` but retains the platform fallback. Local OS paths only — remotes/archives refused with an action hint; directories refused. Default binding `F4` → `file.edit`; `Shift+F4` remains create-only (`file.create`). `quickthorn-cli edit` + workspace `exec file.edit`. No internal editor (post-MVP). Product loop: `openspec/changes/archive/2026-08-02-phase-6-external-editor/scripts/e2e-external-editor.sh`.
- **Slice 6e — Ctrl+M multi-rename** (**shipped at CLI/core**; UI chrome deferred): literal search/replace on chosen-path basenames, `[C]` counter, case transforms, live preview (`file.multi_rename.preview`), apply as one `MultiRename` op-queue job with single-slot undo (`file.multi_rename.apply` / `file.multi_rename.undo`). Default binding `Ctrl+M` → preview; `quickthorn-cli multi-rename` + workspace `exec file.multi_rename.*`. Product loop: `openspec/changes/archive/2026-08-02-phase-6-multi-rename/scripts/e2e-multi-rename.sh`.
- **Slice 6f — Space dir sizes + open terminal here** (**shipped at CLI/core** — ADR-0046): `Space` / `select.toggle_size` still toggles selection and, on directories, computes size asynchronously into the listing cache (cancel on navigate). `shell.open_terminal` (`F9`) opens a platform terminal with cwd = active pane path via `TerminalLauncher` (`QUICKTHORN_TERMINAL` override, then OS default); local `to_os_path` only — remotes/archives refused. `quickthorn-cli terminal` / `open-terminal` + workspace `exec shell.open_terminal`. Product loop: `openspec/changes/archive/2026-08-02-phase-6-dir-sizes-terminal/scripts/e2e-dir-sizes-terminal.sh`.

**Exit:** search/view/rename/edit/dir-size/terminal drivable headless (**Phase 6 P2 complete** via CLI/core); viewer handles a 2 GB log without loading it into memory (FakeVfs + bounded buffers); multi-rename undo verified by the harness. Phase 7-iii shipped the desktop chrome for find, viewer, Quick View, and multi-rename; the terminal Find, viewer, and quick view surfaces ship.

### Phase 7 — Polish, hardening, release (3–4 weeks)

- **Shipped (`phase-7-ux-polish`):** theme polish (light/dark + night-quickthorn signature theme,
  persisted, contrast-checked); a chrome motion pass (panel/UI-chrome transitions only —
  rows are deliberately excluded from motion, enforced by `check:row-motion` across 19
  violation shapes); empty states; first-run keymap intro (real dismissal, driven and
  proven against a real window via `QUICKTHORN_UI_AUTORUN=intro` — window-driven acceptance, not
  the headless `quickthorn-cli` (P2) surface). One gap: the `ui.theme_cycle` command ships
  registered but with no default keybinding and no command palette to reach it, so no
  desktop-window input can trigger a theme change today — the command is already reachable
  headless via the P2 surface (`quickthorn-cli settings set ui.theme` / `exec ui.theme_cycle` in a
  `quickthorn-cli workspace` session), and the persisted theme still applies correctly on boot; the
  live re-apply path is proven the same window-driven way, by driving
  `execute("ui.theme_cycle")` directly. **That gap is now closed** by slice 7-ii's theme
  picker (finding F23 resolved): the theme is selectable from inside the window via
  `Ctrl+P` → *Open Settings* → Appearance, and `ui.theme_cycle` is additionally bindable to
  a key now that the desktop attaches a user keymap store.
- **Shipped (`phase-7-i-config-surface`):** the configuration surface itself, at core +
  `quickthorn-cli` only — no desktop chrome yet; that projection is slice 7-ii, the Config UI
  bullet below. User-owned keybindings persist in `keymap.toml`, layered
  `default → preset → terminal variant → user` (ADR-0057), with two selectable presets
  (`quickthorn-default`, `vanilla-tc`) and `RebindKey`/`UnbindKey`/`ResetKeymap` commands —
  rebinding an occupied chord succeeds and reports what it displaced, rather than refusing.
  `Ctrl+H` → `panel.toggle_hidden` joined the snapshot-guarded default map as a reviewed,
  TC-authentic addition, and `file.copy_path` closes a documented §7.2 promise. Seven new
  settings fields ship, each wired to a real consumer: `[keymap] preset`, `[tools] editor`
  (consulted before `$VISUAL`/`$EDITOR`, then the supported platform editor fallback),
  `[viewer] default_mode`, `[panel] show_hidden` /
  `sort_key` / `sort_direction` (applied when a tab is *created*, not retroactively —
  ADR-0059), and `[safety] confirm_permanent_delete`. `file.delete_permanent`
  (`Shift+Delete`) now requires explicit confirmation by default — a typed refusal names
  the target until a caller confirms — and `quickthorn-cli delete` needs `--yes` for the same
  guarantee from a script (ADR-0058). Full `quickthorn-cli` parity: `keymap
  list|set|unset|reset|preset` (`list` doubles as the registry-generated keymap reference
  this phase's Docs bullet below asks for), extended `settings set`, `delete --yes`. Product
  loop proven end to end through the real binary: rebind → resolve → restart → resolve →
  switch preset → reset → resolve, plus a confirmed and a refused permanent delete. Three
  gaps accepted and recorded rather than silently shipped (ADR-0058): `quickthorn-cli delete
  --yes` gates on the flag alone and never consults `[safety] confirm_permanent_delete`,
  because the one-shot queue path it runs on attaches no settings store at all (same gap as
  `quickthorn-cli edit`/`view` not honouring `[tools] editor`/`[viewer] default_mode` — see
  `docs/running-quickthorn.md`); neither `quickthorn-desktop` nor `quickthorn-tui` has a confirmation dialog
  or a way to send `confirmed: true` (the desktop's Config UI is slice 7-ii), so at the
  shipped default `Shift+Delete` is dead in both GUIs with no in-app escape — the workaround
  is `quickthorn-cli settings set safety.confirm_permanent_delete false`, which both read; and the
  desktop's restored tabs (second launch onward) still don't keep a configured
  `show_hidden`/sort, because `TabSession` doesn't persist them yet.
  **Two of those three are closed by slice 7-ii** (bullet below): the desktop now prompts
  and re-issues with `confirmed: true` (F43 resolved), and `TabSession` now persists
  `sort_key`/`sort_direction`/`show_hidden`. **F39 closed 2026-08-11:** the TUI now parks
  a `ConfirmationRequired` refusal behind a y/n prompt whose `y` re-issues
  `file.delete_permanent` with `{"confirmed": true}` (`quickthorn-tui` spec: *Permanent delete
  asks for confirmation in-app*). Only `quickthorn-cli delete --yes` still gates on the flag
  alone.
- **Shipped (`phase-7-ii-config-ui`):** the desktop projection of that configuration
  surface — config format still the versioned, human-readable one from Phase 2; nothing new
  is stored, everything is now *reachable*. A Config UI overlay (native `<dialog>` +
  `showModal()`) is reached from the command palette — and through the *same* post-execute
  routing a chord would use, so binding `ui.settings_open` to a key (which the Keymap section
  itself can now do) needs no new path. No chord ships bound to it by default. Four sections
  navigated by arrow keys: **Appearance** (theme picker, applies live via `data-theme` and
  persists), **Keymap** (the command list from `Query::Commands` with every live chord,
  chord capture that transcribes the key event without feeding the resolver — so arming a
  field cannot fire the command that chord is currently bound to — rebind/unbind/reset-one/
  reset-all/preset, with what a rebind displaced reported inline and all four typed refusals
  surfaced), **Tools** (`[tools] editor`, `[viewer] default_mode`) and **General**
  (`[panel] show_hidden`/`sort_key`/`sort_direction`, `[safety] confirm_permanent_delete`).
  Every control re-queries `Query::Settings` after its write, so a value the store refused is
  never displayed as saved. `Shift+Delete` is alive in the desktop: core's typed
  `ConfirmationRequired` becomes a prompt naming the target whole, and accepting re-issues
  the same command with `confirmed: true` — the shell renders, core keeps the policy.
  Config-load failures for all four stores (queue, settings, session, keymap) now reach the
  window instead of stderr (ADR-0060). Tab view state persists across restart. Three paths
  that were live defects are proven **in a real window**, not just headless:
  `QUICKTHORN_UI_AUTORUN=config-ui` requires a fresh `Query::Settings` *and* a fresh
  `Query::ResolveChord` to reflect a theme pick and a rebind before printing `CONFIG_UI_OK`,
  and Playwright drives the theme, the rebind (chord pressed with Settings closed → the pane
  flips) and the delete prompt. Keyboard-first throughout — P3 is why two groups were
  rejected in review for shipping mouse-only lists. Findings closed: **F23, F33, F41, F43,
  F56**.
- **Shipped (`phase-7-iii-deferred-chrome`, merged 2026-08-07) — slice 7-iii, deferred
  desktop chrome** (pulled back from V2-a on 2026-08-06; V2-PLAN §2 amendment A1
  reverses decision D6): the four frontend surfaces the §5 reconciliation found blocked
  on nothing but chrome. F3 viewer window (text/hex/image) over `ViewerSession`, with
  the Ctrl+Q quick-view overlay in the inactive pane; Alt+F7 find-results panel over
  the `FindSession` virtual listing; Ctrl+M multi-rename dialog with live before→after
  preview and undo; connection manager UI over `connections.*` (list/save/delete/
  connect, keychain status, TOFU prompt surface). One correction the slice made to its
  own premise: the "pure frontend projection" framing assumed wire read surfaces that
  did not exist — `quickthorn-api` gained `Query::View`/`QuickView`/`Find`/
  `MultiRenamePreview`/`Connections` first (ADR-0061), and the chrome projects those;
  still no product logic above `bridge.rs` (the bridge-purity test stays green). Scope
  and exit criteria transferred verbatim from V2-PLAN §4 V2-a, which is retained there
  as this slice's spec seed. UI perf on the new chrome is gated *relatively* against
  the recorded VM baseline (ADR-0062, the V2 D10 precedent extended backwards) — R9
  remains the separate hardware item it already is (§4). Each surface ships with an
  autorun product-loop mode (`*_UI_OK` after fresh core re-queries) plus Playwright
  specs; two specs (multi-rename apply round-trip, quick-view cursor sync) are
  harness-flaky under Playwright and covered by the autorun loops — recorded at ship
  time in the change's verify evidence. Viewer search/navigation was added later to
  both shared preview mounts: literal single-line text, background bounded scans,
  match marks, next/previous, one-based goto, separate Wrap values, and exact
  Ctrl+F/Ctrl+Shift+F ownership; the terminal viewer and quick view present that search and goto-line.
- **Shipped (`phase-7-soak-release-gate`, merged 2026-08-08) — Soak: the release gate
  itself.** `quickthorn-cli soak {copy-tree,watch-storm,nav-leak,remote-transfer,all}` behind
  `dev-fixtures`, smoke/full profiles on one code path, `--check` exit contract with
  `QUICKTHORN_SOAK_MULTIPLIER`, JSONL reports with build provenance, `soak.yml`
  (dispatchable; cron committed-disabled until repo CI re-enables), and
  `docs/soak.md` carrying the calibration record and the release rule (a release tag
  requires a green full-profile run on reference hardware). The suite earned its keep
  before shipping: it caught and this change fixed **F73** (watch debounce
  trailing-edge starvation — `WATCH_MAX_BATCH_AGE` backstop) and **F76** (unbounded
  per-tab history — `HISTORY_CAP`), and it caught **F75** (engine large-file
  copy at ~20% of native `cp`; resolved by `f75-local-copy-fast-path`) and left
  honestly red **F77** (watch pipeline retains ~343B/event under sustained
  storms — since resolved by `f77-watch-retention-bounded`: bounded
  `WatchStream` channel + overflow `Rescan`; full-profile watch-storm green
  at ~1.8 MB RSS growth vs 128 MiB). Gate state after F75+F77: smoke and
  full-profile `watch-storm` green on the calibration host; nav-leak and the
  2-hour 138GB/40-disconnect remote-transfer both green. `copy-tree-disk-diet`
  (2026-08-09) cut the full-profile copy-tree preflight ask from ~133 GB to
  ~79 GB peak-concurrent (2× on ~39.4 GB) without loosening the 0.95 ratio.
  That first diet-binary full run exposed **F79** at **0.851** vs 0.95.
  **Resolved by `f79-full-copy-throughput`:** the Linux provider retains its
  sequential-read advice before `CopyFileRange`, and the proven false-red
  one-pair gate is now four real queue/native pairs with aggregate and both
  order groups independently gated. The latest dedicated full copy-tree run
  copied and validated 99 files / 9,986,994,078 bytes in all eight rows:
  aggregate **0.9983149829**, Q-first **0.9727699009**, N-first
  **1.0241905612**, all above the unchanged **0.95** budget. This closes F79;
  it does not claim a fresh full `soak all` release run — see [soak.md](soak.md).
- **Shipped (`phase-7-packaging`, archived 2026-08-09, ADR-0066) — Packaging:**
  installers exist via
  `bundle.active` + `.github/workflows/release.yml` (tag → draft GitHub Release;
  `workflow_dispatch` → dry-run artifacts) for Linux AppImage/deb, Windows MSI,
  and macOS app/dmg. Local path and secret table live in
  [docs/packaging.md](packaging.md). Builds are **unsigned** until signing /
  notarization secrets are configured (omit-empty path; missing secrets do not
  fail the job). Still open vs the original bullet: winget, rpm/Flatpak,
  auto-update channel, and a populated signing pipeline (secrets not landed).
- **Shipped (`phase-7-docs`) — Docs:** end-user [user-guide.md](user-guide.md) and
  TC-migration cheat sheet [tc-migration.md](tc-migration.md) ("your hands already
  know Quickthorn"); keymap reference remains `quickthorn-cli keymap list` (desktop-rendered
  reference still a later polish). Linked from [AGENT-INDEX.md](AGENT-INDEX.md);
  [running-quickthorn.md](running-quickthorn.md) points end users at those guides.
- Budget hardening pass: every §3 budget re-verified on reference hardware for all three OSes; regressions fixed, not renegotiated.

**Exit — full MVP ships when:** all budgets green on all platforms; coverage gates at target; zero known data-loss bugs; the §1 definition holds — a TC user can do a full day's work, including against their NAS, without switching back.

**MVP candidate / early release (2026-08-09):** cut with the §5 checklist items marked **DEFERRED** below left open on purpose (no Windows/macOS reference soak host here, no signing secrets, NAS auto-appear / reconnect-on-restore scoped out by ADR). Do not claim the Phase 7 exit line above until those deferrals are closed or the checklist is formally reworded.

**Closed as MVP (2026-08-11):** the checklist was formally reworded (§5), moving the undelivered parts post-MVP (§6) — the alternative this note explicitly allowed. What is still *not* claimed: the full-MVP exit line above ("all budgets green on all platforms"), which stands as the post-MVP/V2 bar. Before any `v*` tag, the release rule in [soak.md](soak.md) still applies: a fresh green `quickthorn-cli soak all --profile full --check` in the release window. The 2026-08-11 close-out run passed watch-storm, nav-leak and remote-transfer at full profile but SKIPPED copy-tree (disk guard) — recorded with the operator waiver in [soak.md](soak.md) § Calibration, so the tag gate remains knowingly unsatisfied until a rerun in a real release window.

---

## 3. Remote & NAS design notes (the §Phase-5 spec seed)

The model that keeps remote "seamless" rather than "a mode":

- **Everything is a Location.** A Location = a named, iconed, browsable root with a provider, capabilities, and optional credentials. Local drives, `smb://nas/media`, `sftp://box/home`, and OS mounts are the same concept. The drive menu, hotlist, palette, and tab-restore all operate on Locations. Adding a future provider (cloud, MTP devices) is additive.
- **Capabilities drive the UI, not provider type.** A provider without watch support gets manual-refresh affordances; one without rename gets copy+delete move semantics with a warning; permissions columns appear only where meaningful. No `if smb` branches in the frontend — the capabilities system from ARCHITECTURE §5.2 carries all of it.
- **The network is hostile; the UI is never hostage.** Every remote call has a deadline; listings stream; a stalled provider degrades its pane (spinner → partial results → actionable error) without touching the other pane or the app. This is enforced by latency fault-injection tests, not code review vigilance.
- **Reconnect is a first-class state.** Connections drop; jobs and pane state survive it. A resumed SFTP transfer continues from offset; SMB re-auths from keychain silently.
- **Trust boundaries:** remote listings are untrusted input (hostile filenames, absurd sizes, symlink games) and flow through the same hardened parsing as archive contents; credentials live only in the OS keychain; host keys (SFTP) are TOFU with a clear fingerprint prompt.

**Remote core is a different axis than remote providers ([ADR-0004](adr/0004-remote-core-topology-ssh-stdio.md)).**
Phase 5 puts a *remote filesystem into a local core* — the right model for mixed panes
and local↔remote transfer. The post-MVP remote-core topology (`quickthorn serve --stdio`
over SSH) puts the *whole core on the remote box* — the right model for managing a
headless server from a local GUI, with server-side operations that never transit the
network. They are complementary, not competing; a fully remote core cannot show a
local pane, so neither replaces the other. Nothing in Phase 5 may assume the core is
co-located with the frontend. The caveats that gate the eventual build — client-local
input handling over WAN latency, resumable invalidation-shaped events, client/server
version skew, and the fact that the payoff is GUI-specific (the TUI already covers
headless boxes over plain ssh) — are recorded in ADR-0004.

**What we take from Spacedrive, and what we don't (yet):** we take the *feel* — devices and locations appearing in one unified sidebar/menu, browsable instantly, no mode switch. We defer the *library*: Spacedrive's global content index enables cross-device search of offline locations but drags in a database, background indexers, and sync complexity that would starve the MVP. Quickthorn MVP is live-browsing; a later opt-in index (fast cross-location search, offline browsing of NAS metadata) is the natural post-MVP flagship — noted in §6.

---

## 4. Risks and de-risking spikes

Run spikes early, timeboxed, before their dependent phase commits to an approach.

| # | Risk | Impact | Spike / mitigation | When |
|---|---|---|---|---|
| R1 | **In-app SMB client viability.** Pure-Rust SMB2/3 crates are young; `libsmbclient` bindings add a native dependency and licensing (GPL) questions for distribution | Phase 5 core promise | **Decided (ADR-0038):** assisted OS mount for MVP Tier 3; spike notes in `spikes/smb-viability/`; in-app SMB deferred. Revisit when pure-Rust client is clearly production-ready | Closed for MVP; reopen as `phase-5-smb-provider` if crates mature |
| R2 | **Tauri IPC on the hot path** — windowed queries must stay < 5 ms roundtrip | Phase 2 scrolling feel | Benchmarked in Phase 0/1 plumbing with raw-payload IPC; fallback design (shared-memory ring or local socket) sketched but only built if the budget fails | Phase 1 |
| R3 | **Webview DnD and shell integration** (drag out to Finder/Explorer) is historically weak in webviews | UX completeness | ~~Timebox: in-app DnD ships in MVP; drag-out to OS is best-effort per platform, honestly documented if deferred~~ **Re-scoped 2026-08-11 (MVP candidate cut):** in-app DnD does **not** ship in MVP — no implementation exists, and [V2-PLAN.md](V2-PLAN.md) D12/§4 already commits it to slice V2-b (with drag-out-to-OS best-effort there). The MVP commitment in this row was silently reversed by that scheduling; this stamp makes the reversal explicit. The webview-DnD risk itself stands and transfers to V2-b, where the timeboxed spike now belongs | V2-b spike (moved out of MVP 2026-08-11) |
| R4 | **macOS signing/notarization + entitlements** for network volumes and keychain | Release | Set up the signing pipeline in Phase 2, not Phase 7 — first notarized dev build early | Phase 2 |
| R5 | **`unrar` licensing** (freeware license, not FOSS) | Distribution | Isolated behind default-off `quickthorn-vfs`/`quickthorn-core`/`quickthorn-cli` Cargo feature `unrar` (see `docs/running-quickthorn.md` § Entering an archive). Bundling per release channel still TBD | Phase 4 |
| R6 | **Windows long-path + hostile-name edge cases** silently corrupting operations | Data safety | Fixture library covers them from Phase 1; real-FS CI matrix on all OSes from Phase 0 | Continuous |
| R7 | **Scope creep toward TC parity** | MVP never ships | The §1 out-of-scope table is a contract; additions require removing something or a written decision-log entry | Continuous |
| R8 | **Foreclosing the remote-core topology** — an `quickthorn-api` addition that assumes same-process (handles, shared memory, callbacks, non-resumable events) silently kills the post-MVP remote core ([ADR-0004](adr/0004-remote-core-topology-ssh-stdio.md)) | Post-MVP flagship option lost | Standing review question on every API change: "could this call cross a socket?"; events stay invalidation-shaped and resumable | Continuous |
| R9 | **STATUS 2026-07-27: STILL OPEN, and no measurement from the development machine can close it.** The Phase 2B-i shell now carries a full acceptance run (`QUICKTHORN_UI_AUTORUN=1`, one command) that scrolls a virtualized list at a fixed rate and reports frame percentiles — so the instrument exists and runs in CI on every push. What is missing is a **host worth believing**: the development box is a VMware guest with a software SVGA adapter and X11 only, and GitHub runners have no accelerated graphics either, so both measure a software rasteriser rather than WebKitGTK on real hardware (`docs/benchmarks.md` rule 0). The frame budget is therefore **measured everywhere and enforced nowhere**, gated behind `QUICKTHORN_UI_TRUST_TIMING=1`, following the `QUICKTHORN_BENCH_MULTIPLIER` precedent — asserting 60 fps on a software renderer would be red every run, and an always-red gate is ignored within a week. Numbers from this host, recorded so they are not mistaken for evidence: frame p50 8–9 ms, p95 17 ms. **What would close it**: `QUICKTHORN_UI_AUTORUN=1 cargo run --release -p quickthorn-desktop -- <big dir>` on bare metal, on X11 **and** Wayland, across Intel/AMD/NVIDIA, with `QUICKTHORN_UI_TRUST_TIMING=1` set. **One finding already transfers**, and it is not encouraging: WebKitGTK **rendered nothing at all** — process alive, window never mapped, no error — until `WEBKIT_DISABLE_DMABUF_RENDERER=1` was set. The shell now applies that itself at startup and says so; a toolkit that silently renders nothing reads to users as "Quickthorn doesn't start". **Resolved alongside it**: R2 is answered — the windowed IPC roundtrip measures p50 1 ms / p95 1–2 ms against a 5 ms budget, so JSON over the Tauri boundary is not the cost that was feared. That figure is not GPU-bound and travels better than the frame numbers do. | Phase 2B feel; potentially the shell choice | The instrument is built and automated; what remains is running it on hardware. If it fails there, the escape hatch is still cheap because of P2 — the same SolidJS app in a different shell on Linux only, and the frontend talks to `quickthorn-api` rather than to Tauri precisely to keep that swap a configuration change. The swap would be an ADR per `tech-stack.md` §4. Quickthorn's panel remains unusually webview-friendly: virtualized text and icons, no canvas or WebGL | **Before 2B-ii commits to WebKitGTK**; the shell already ships behind it |

---

## 5. What ships in MVP — the checklist

The release checklist, phrased as user capabilities. **These are capabilities, not code:** an item
is checked only when a person can do it in a shipped frontend. "Works in `quickthorn-core`" and "drivable
via `quickthorn-cli`" are prerequisites, not the bar — the preamble's "each must also pass headless via
`quickthorn-cli` where applicable" is a floor beneath the capability, not a substitute for it.

**Reconciled 2026-08-05** against the archived changes and the shipped code, item by item. The
previous state (1 of 12 checked) had drifted badly enough to be useless as a release gauge, and it
was wrong in both directions: several items had been shipped for months, and one was checked while
a desktop user could not perform it.

The shape the audit found: **the core is largely done and the desktop chrome is not.** Four items
are blocked on nothing but a frontend surface over capabilities that already exist headless. Two
are blocked on release engineering, one on hardware, one on a design decision never taken.

**That surfaced a contradiction this plan and [V2-PLAN.md](V2-PLAN.md) had to resolve.** The
frontend those four items need — the F3 viewer window, the Ctrl+Q quick-view overlay, the Alt+F7
find-results panel, the Ctrl+M multi-rename dialog, the connection-manager UI — was scheduled as
**V2-a**, and V2 decision D1 says V2 starts only once every MVP exit criterion is green. So MVP
required capabilities whose only planned UI landed after MVP. **Resolved 2026-08-06: the chrome
is pulled back into this plan as Phase 7 slice 7-iii** (§2), reversing V2 decision D6 — recorded
as amendment A1 in V2-PLAN §2. **Updated 2026-08-07:** find / view / multi-rename checklist items
are checked now that 7-iii ships the desktop surfaces a user can perform; the connections-related
items stay open (manager UI alone does not close NAS auto-appear or cross-location copy/disconnect).

**Updated 2026-08-09 (MVP candidate cut):** open items below that could not close on available
hardware or without signing secrets / design reversals were stamped **DEFERRED** — explicit gaps
for an early release, not silent unfinished work (superseded by the 2026-08-11 rewording below).

**Updated 2026-08-11 (checklist formally reworded — MVP closes):** the deferral the plan's own
exit note offered as an alternative ("or the checklist is formally reworded") is now taken.
Every item below is checked against what actually ships; the undelivered parts of the old
wordings (60 fps enforcement, NAS auto-appear / in-app SMB, real-cable disconnect proof,
reconnect-on-restore, signed installers) are re-scoped **post-MVP**, each stamped inline and
collected in §6. The remaining release rule before any `v*` tag is the fresh full-profile soak
([soak.md](soak.md)).

- [x] Navigate dual panes with pure TC muscle memory (full §7.1 keymap)
- [x] Scroll a 100k-entry directory smoothly and filter it as fast as I can type —
      **filter done** (4.3 ms/100k, hard-gated in CI); scrolling is measured on every push.
      **Reworded 2026-08-11 (was: "at 60 fps"):** the 60 fps figure is unprovable on any host
      available to this cut — every one is a software rasteriser (R9, §4), and Windows/macOS
      have never been frame-timed at all — so frame-time *enforcement* moves post-MVP as a V2
      release-blocking gate (V2-PLAN D10). The instrument keeps running in CI on every push.
- [x] Copy/move/delete with a queue I can pause, resume, and trust after a crash — three-OS CI.
      One honest qualification: the SIGKILL-at-every-checkpoint suite is Unix-only by necessity;
      Windows crash-trust rests on an `abort()`-based analogue, a different mechanism.
- [x] Enter a zip like a folder; copy files in and out of it; pack a selection — zip/tar/tar.gz
      read-write. (7z and rar stay read-only and pack no archives; extract wizards and encrypted
      archives remain deferred — all documented in Phase 4, none of it this item's wording.)
- [x] Browse my NAS with a saved password from the OS keychain — **keychain done**; discovery
      yields *candidates* (ADR-0039 rejected auto-registering them as Locations), SMB shares are
      reached via OS mount (ADR-0038), SFTP connects in-app with keychain + TOFU.
      **Reworded 2026-08-11 (was: "See my NAS appear automatically"):** auto-appear and an
      in-app SMB connect path move post-MVP — the old wording described a design two ADRs
      decided against; candidates + OS-mounted Network locations + the SFTP connect path are
      what ship.
- [x] Copy from NAS → local → SFTP host through one identical workflow, resuming after a
      disconnect — core, CLI, reconnect-with-backoff and mid-transfer offset resume, all
      e2e-tested against a fixture-simulated disconnect (`SIGUSR1`); the desktop connection
      manager ships (7-iii): palette `connections.manager_open` can save/list/delete/connect
      SFTP with keychain + TOFU. **Reworded 2026-08-11 (was: "surviving a disconnect"):**
      the real-NAS / pulled-cable proof moves post-MVP — no such environment exists for this
      cut, and the fixture-simulated disconnect is the stated honesty bar.
- [x] Find files by name and content anywhere, including inside archives and remote shares —
      **desktop Alt+F7 find panel ships (7-iii)** over the existing FindSession (form, virtualized
      results, jump / feed-to-listbox / cancel). Cross-provider search remains lightly exercised
      (most coverage still FakeVfs / local trees); the user-visible chrome bar is met.
- [x] View any file instantly (text/hex/image), quick-view in the other pane with Ctrl+Q —
      **desktop F3 viewer + Ctrl+Q quick-view ship (7-iii)** over ViewerSession (windowed text/hex,
      image meta/preview, mode switch/goto; quick-view replaces the inactive pane). Text mode now
      also has bounded literal search, marked next/previous navigation, one-based goto, and
      independent saved Wrap values on both surfaces. Editing and
      independent quick-view scroll stay out of scope.
- [x] Batch-rename with live preview and single-step undo — **desktop Ctrl+M dialog ships (7-iii)**
      (live before→after preview, apply gated on preview status, single-slot undo). Regex rename
      scripting remains post-MVP.
- [x] Find any command by fuzzy name in the palette and see its keybinding — palette overlay ships,
      and every command reports **all** its live chords, not one representative.
- [x] Restore my exact panes, tabs, and view state on restart — panes, tabs, cursor,
      selection, history, sort and hidden-file visibility all restore (`TabSession`, the
      contract ADR-0059 draws), proven by an e2e script. **Reworded 2026-08-11 (was: "panes,
      tabs, and connections"):** remote reconnect-on-restore moves post-MVP — a restored tab on
      a remote path falls back to a safe local root by design until a dedicated
      reconnect-on-restore change.
- [x] Do all of the above on Linux, Windows, and macOS with installable builds — AppImage/deb,
      MSI, app/dmg via `release.yml` and local `tauri build`
      ([docs/packaging.md](packaging.md)). **Reworded 2026-08-11 (was: "signed, installable
      builds"):** signing / notarization moves post-MVP — the omit-empty unsigned path ships
      and no Apple/Windows secrets are configured; winget, rpm/Flatpak, and an auto-update
      channel go with it. Multi-OS budget and full-profile soak proof beyond the Linux
      calibration host likewise moves post-MVP (no Windows/macOS soak hardware in this cut).

---

## 6. Post-MVP horizon (direction, not commitment)

Ordered by expected value; each becomes its own planning doc when its time comes:

1. **The MVP re-scopes (2026-08-11), first call on any post-MVP release:** 60 fps frame-time
   enforcement on real hardware (already a V2 release-blocking gate per V2-PLAN D10); NAS
   auto-appear and an in-app SMB connect path (reversing or building past ADR-0038/0039);
   real-NAS / pulled-cable disconnect proof for cross-location copy; reconnect-on-restore for
   remote tabs; signed / notarized installers plus winget, rpm/Flatpak, and an auto-update
   channel. These are the parts of the original §5 wordings moved here when the checklist was
   formally reworded — closing them is what turns "MVP" into the Phase 7 full-MVP exit line
   (§2).
2. **`quickthorn-tui` daily driver:** the terminal viewer, search UI, connection manager, quick filter, and theming ship (workspace TUI redesign archived 2026-10-11, [ADR-0121](adr/0121-terminal-workspace-is-cell-composition.md); [running-quickthorn.md](running-quickthorn.md) §7).
3. **Cross-location index (the Spacedrive-inspired flagship):** opt-in background indexing of chosen Locations → instant global search, offline NAS browsing, dir-size analytics. The VFS + Locations design already leaves room for it.
4. **Remote core over SSH ([ADR-0004](adr/0004-remote-core-topology-ssh-stdio.md)):** `quickthorn serve --stdio` on a headless box, local desktop GUI as thin renderer — server-side ops that never transit the network, op queue survives the client. Launched as `ssh host quickthorn serve`; no ports, no TLS, SSH does auth. **Caveats gate the build** (all detailed in the ADR): keymap data must ship to the client so keystrokes don't cost 2×RTT; events need reconnect/resync semantics; API version skew becomes real; and the payoff is GUI-only — the TUI already covers this over plain ssh — so it waits until the desktop is solid. Distinct from, and complementary to, the Phase-5 remote providers (§3).
5. **Directory sync/compare** — TC's other killer tool, high demand among power users.
6. **Cloud providers** (S3, Drive, Dropbox) as VFS providers over the Phase-5 connection layer.
7. **Plugin/extension API** — only after internal interfaces have survived real-world churn (per ARCHITECTURE §9 phase 6).
8. **Internal editor**, checksum tools, duplicate finder, FTP if genuinely demanded.
8. **Portable mode** (config-on-a-stick) — a beloved TC trait worth honoring.
