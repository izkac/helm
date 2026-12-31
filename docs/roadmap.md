# Quickthorn roadmap: first stable release and beyond

Updated: **2026-12-26**. The release-readiness review
([§9](#9-release-readiness-review-2026-12-18)) dates from 2026-12-18. The priorities below date from
**2026-09-05**, after the networking share-controls and release assessments.
Status: **the release-essential features are delivered; the open work is release
evidence and the release pipeline**.
Each substantial feature needs its own OpenSpec proposal and acceptance criteria.
This replaces the earlier post-V2 assessment without silently amending the
historical decisions in [V2-PLAN.md](V2-PLAN.md).

R16/R17 were delivered in [Desktop file tools](../openspec/changes/archive/2026-09-05-desktop-file-tools/proposal.md),
together with file-type icons and the Ext column. That is not a claim that
release acceptance is complete.

“First stable release” means a public release confidently recommended for daily
work. The first public release is `0.9.0`, because `1.0` would promise a stable
product (owner decision, 2026-12-27; [§9](#9-release-readiness-review-2026-12-18)).
Implementation milestones, version numbers, and release evidence are separate facts.

## 1. Direction, audience, and strengths

The recommended first audience is **keyboard-oriented users managing local files,
large directories, NAS shares, and SSH servers**. Quickthorn has enough core functionality
to aim for a stable release; the immediate priority is completing everyday
workflows and proving them on supported machines.

**Fast navigation through large directories is a core product strength.** The
user's experience of Quickthorn as exceptionally fast is a reason to choose it, not
merely an internal engineering detail. Pair that speed with understandable
operations and safe recovery: **navigate large directories quickly, understand
what will happen, and recover safely when something goes wrong**.

Protect this strength as the product grows. Git status, custom columns,
thumbnails, document previews, and network metadata must stay bounded and run
outside the critical navigation path. Test responsiveness while listings arrive,
filters change, keys repeat, and background transfers run; do not measure only
the time to produce a finished listing.

Make speed visible in release material through a reproducible large-directory
demo and benchmark. Compare equivalent workloads on the same hardware, storage,
cache conditions, and display environment; report first usable view, navigation,
filter/sort response, and resource usage. Quickthorn's fast large-directory behavior is
an observed strength; a claim that most competitors are slower needs comparative
evidence rather than inference from implementation or CI tests.

Desktop integration and release hardening come first, fast folder jumping next,
and comparison is the next major feature. Broad feature parity with every
established manager is not the release criterion.

## 2. Current implementation

This inventory uses current code, capability specs, and archived changes.
“Implemented” does not mean every platform has passed fresh release acceptance.
See the [user guide](user-guide.md) for behavior and limits.

| Area | Implemented now | Remaining boundary |
|---|---|---|
| Large-directory navigation | Windowed listings, virtualized rendering, filter/sort budgets, and responsive keyboard navigation; user-observed fast large-directory browsing | Preserve responsiveness under added metadata work; collect comparable real-machine evidence before publishing relative speed claims |
| Pane file details | Name/Ext/Size/Modified columns, existing core extension sorting, exact full-name labels, and deferred bundled file-type icons over visible rows | Native application-specific icons and thumbnails remain outside this feature; no filesystem probes are added to listing |
| Navigation and interface | Dual panes, tabs, TC-style selection, hotlist/history, quick filter, fuzzy command palette, configurable keys, themes, mouse controls, internal drag-and-drop, and OS drag-out / external drops | Remote and archive recents are not kept across restarts; OS drag is verified by real gestures on Linux only — Windows and macOS compile and are unit-tested, with no runtime verification |
| File operations | Copy, move, rename, create, trash/permanent delete, in-Quickthorn Trash browsing and no-overwrite restore/purge/empty (Windows fixed volumes, Linux freedesktop local volumes, macOS Finder handoff), queue progress, conflicts, pause/resume/cancel, and durable recovery machinery | Current real-machine and failure-path acceptance remains a release responsibility (Trash native loop verified on Windows CLI and WebView2 desktop; Linux and macOS native runs remain host-dependent) |
| Undo | A durable workspace-global undo list through `file.undo` (last 20 steps by default, bounded by `ops.undo_max_steps` and `ops.undo_backup_max_mb`), redo through `file.redo` (Ctrl+Y / Ctrl+Shift+Z) for moves, renames and new folders, permanent delete as an explicit barrier, and supported overwrite restoration | Redo cannot recreate what undo removed (copies, new files, archives, overwrites, trash); provider proofs and exact trash receipts govern availability |
| Archives | Browse, unpack, test and pack ZIP, 7z and TAR, including TAR compressed with gzip, xz, Zstandard and bzip2. Browse and copy files out of ISO 9660 images. Browse and unpack RAR with the optional `unrar` feature. Read encrypted ZIP and 7z, and create AES-256 ZIP | Encrypted 7z creation, UDF and Rock Ridge support remain open. ISO and RAR integrity tests and creation are unavailable. See the [archive guide](user-guide.md#archives). |
| Search and preview | Name/content find, regex name matching, results in a pane, F3/Ctrl+Q text, hex, image, Markdown, and CSV/TSV previews, desktop PDF pages, and single-line literal or regex search | Office files use a document summary. PDF text search is deferred |
| Batch rename | Live preview, literal and regex replacement, counters, case conversion, metadata tokens, saved presets, an external-editor name list, and supported global undo | No R5 item is recorded as open |
| Networking | Built-in SFTP and credential/host-key handling, saved connections, discovery, local-first restore with retained unavailable remotes, exact SMB identity, persistent server browsing, and per-share controls | SMB credentials/mounts remain OS-owned; discovery cannot guarantee every server is reachable or discoverable; SFTP retry vs explicit SMB remount; no SMB offset-resume promise |
| Network setup | Address-first Connect to server, preserved protocol drafts, explicit saving, invoking-pane continuity, share browsing/manual entry, selected-share disconnect | Linux disconnect covers supported GVfs mounts; Windows disconnect is mapped-drive-only; macOS share enumeration is unsupported |
| Frontends | Desktop, CLI, and a TUI with browsing, operations, viewer, search, connection manager, and quick filter over shared core capabilities | Shared core does not establish identical presentation or live platform coverage |
| Distribution | Installer workflow, CLI/native UI harnesses, fault/recovery tests, and performance instruments | Signing deployment, clean-machine acceptance, GPU coverage, and fresh release-window soak need separate evidence |

Corrections to the previous roadmap:

- **Undo already exists.** R1 extended it to a multi-step list with redo.
  Trash reversal is conditional, not trivial; see
  [ADR-0084](adr/0084-global-undo-is-one-durable-operation-slot.md).
- **R3 adds document presentation.** Markdown and delimited tables use
  bounded core answers. Desktop PDFs scroll through a three-page window
  backed by one-page render requests.
- **LAN discovery, SFTP reconnect-before-restore (Slice 7 / ADR-0091), and SMB share management have
  progressed beyond the old blanket deferrals.** Workspace-refresh recovery (2026-09-19)
  amends that restore to local-first Unavailable remotes; see [ADR-0095](adr/0095-os-assisted-smb-lifecycle-uses-exact-share-identity.md)
  for exact identity and OS capability limits.
- **The TUI is no longer just a skeleton.** Desktop release acceptance still needs
  desktop-specific evidence.
- Earlier claims of superior reliability, an unoccupied market niche, or features
  competitors “never will” implement were not demonstrated and are not product claims.

## 3. Competitive reference points

The September assessment used official product documentation and Quickthorn's code,
not a fresh hands-on test of every product. Priorities are product judgments;
there is no completed comparative performance ranking in this assessment.

| Reference | Relevant capabilities | Lesson for Quickthorn |
|---|---|---|
| [Total Commander](https://www.ghisler.com/) | File comparison, directory synchronization, advanced rename, custom columns, thumbnails, extensive archive support | Comparison/sync is a major missing workflow for experienced TC users |
| [Double Commander](https://doublecmd.github.io/doc/en/about.html) | Cross-platform dual panes, synchronization, configurable tools, TC plugin support | Cross-platform TC-style browsing alone is not a unique reason to switch |
| [Directory Opus](https://www.gpsoft.com.au/) | Configurable actions, metadata tools, duplicate finding, synchronization, external-tool integration | Users value completing a whole workflow inside their file manager |
| [Dolphin](https://apps.kde.org/dolphin/) | Desktop integration, multiple views, custom actions, remote locations, integrated terminal | Ordinary desktop interactions deserve attention alongside power features |
| [Yazi](https://yazi-rs.github.io/docs/quick-start/) | Folder jumping through fzf/zoxide, file information, shell commands, link creation | Fast navigation and useful tool integration create daily value |

Quickthorn's combination of large-directory speed, keyboard-oriented dual panes,
desktop/terminal access, and recovery-aware operations is the proposed reason
to switch. Validate that positioning with outside users and matched benchmarks.

Keep adjacent tools in view: Beyond Compare for comparison, fzf/zoxide for
navigation, ripgrep/bat for search/preview, and rclone for remote integration.
These are design references or possible integrations, not selected dependencies
or promises to replace them.

## 4. Recommended priority order

Existing R1–R15 identifiers are retained; their numbers no longer indicate
priority. R16–R18 are additions from the release assessment. Scope notes identify
complexity, not delivery estimates.

| Priority | Candidate | User value and initial scope | Scope considerations |
|---|---|---|---|
| 1 — release essential | **R16: Desktop file interchange** — implemented in [desktop-file-tools](../openspec/changes/archive/2026-09-05-desktop-file-tools/proposal.md) | Copy/cut/paste files between Quickthorn and the system manager; drag into an editor/upload window and accept supported external drops | Native formats, copy/move behavior and remote-file limits are specified and proved on Linux with real gestures and a real GTK peer. Windows and macOS adapters compile and are unit-tested but have no runtime verification |
| 2 — release essential | **R17: File information and external tools** — implemented in [desktop-file-tools](../openspec/changes/archive/2026-09-05-desktop-file-tools/proposal.md) | Useful Properties, reliable Copy Path/Names, Open With, permissions and link targets where relevant | Metadata is read on request only, never during listing; unavailable fields stay unavailable rather than becoming 0. No permission mutation or elevation was added |
| 3 — highest daily productivity gain | **R2: One fast Go to search** — delivered as Ctrl+D Favorites & folders; gaps closed by the go-to-search change ([folder-navigation spec](../openspec/specs/folder-navigation/spec.md)) | Jump among recent folders, favorites, tabs, project places and saved servers by typing part of a name; recent local folders survive restarts; loose letters-in-order matches appear below direct ones | No global index. Usage-based ranking stays the opt-in learned-folders feature (gate failed, ADR-0131). Find-result handoff and remote/archive recents remain candidates |
| 4 — highest-value major feature | **R6: File/folder comparison, then explicit sync** | Answer “What differs between this folder and Atheneum?” with left-only, right-only, changed, identical, and unreadable states | Start read-only. Distinguish content-verified equality from metadata-based similarity; add mutation in separate stages |
| 5 — bounded workflow improvement | **R5: Better batch rename** — delivered by [multi-rename-presets-and-metadata](../openspec/changes/archive/2026-12-02-multi-rename-presets-and-metadata/proposal.md) and [multi-rename-workflow](../openspec/changes/archive/2026-12-18-multi-rename-workflow/proposal.md) | Live preview, reusable presets, substring and metadata tokens, and an external-editor name list | Shared collision checks and one undoable job per batch. [Batch rename guide](user-guide.md#renaming-one-item-and-renaming-many) |
| 6 — audience dependent | **R3: Richer document previews** | Markdown and CSV/TSV previews in desktop and terminal viewers, scrolling desktop PDFs, and single-line regex search in raw text | Text and hex remain available for inspection. PDF text search and Office rendering remain follow-ups |

R16 and R17 are approved additions to the stable-release work. Their new change
defines supported OS handoffs explicitly; this does not retroactively rewrite
V2's historical exclusions. Outside testing may identify a recurring
blocker that warrants adjusting this order.

### R6 comparison and synchronization

[Compare Directories](user-guide.md#navigation) (**Shift+F2**) marks unique and
newer files in the two loaded listings. [Compare Files by Content and Compare
Directory Trees](user-guide.md#compare-files-and-synchronize-folders) are
available from Commands in the desktop and terminal.

1. **Read-only comparison is implemented.** File comparison shows aligned text
   or hex windows. Directory comparison supports recursion, metadata or
   content checks, cancellation, and explicit unreadable and type-conflict
   results.
2. **Reviewed synchronization is implemented.** Users can override individual
   actions and approve a preview before queueing copies, overwrites or
   left-to-right mirror deletions. Partial or unreadable scans cannot authorize
   mirror deletions.
3. **Saved synchronization plans remain future work.**
4. **Automatic two-way sync remains future work.** Conflict history, concurrent
   edits, and deletion propagation need a separate design.

**R13 operation preview** belongs alongside the mutating stages: counts, sizes
where known, conflicts, and destructive effects before execution. A journal alone
does not prove that a synchronization plan or inverse is safe.

## 5. Stable-release readiness gates

These are proposed criteria and evidence to collect, not assertions that every
item currently fails. Existing release rules remain binding; completed feature
tests do not replace release acceptance.

| Gate | Evidence required |
|---|---|
| **G1: Defined support promise** | Publish supported OS versions, architectures, and capability limits. Test install, upgrade, launch, file operations, and networking on every advertised stable platform. A proven Linux stable release with Windows/macOS previews is an option if support capacity warrants it, not a platform decision already made |
| **G2: Fresh reliability and performance evidence** | Meet the full release-window [soak rule](soak.md#release-rule), record failures/skips honestly, and verify the documented GPU/scrolling gate on suitable hardware. Exercise interruption, disk-full, permission errors, cancellation, and recovery. Add a reproducible large-directory performance showcase and matched competitor measurements before making relative speed claims |
| **G3: Installation and updates** | Verify actual artifacts, signing/notarization where applicable, clean-machine launch, uninstall behavior, and upgrades preserving settings/saved locations. Provide a dependable documented update path; automatic updating is an option, not the only path. Audit deployed signing rather than inferring it from optional-secret support in [packaging.md](packaging.md) |
| **G4: Usability and security** | Exercise keyboard-only workflows, focus restoration, scaling/high DPI, screen-reader names/navigation, and actionable recovery UI. Review previews, archives, credentials, external-tool arguments, and desktop command access for security. Fix reproduced defects; test count alone is not usability/security evidence |
| **G5: Outside daily use** | Recruit a small mix of TC users and ordinary desktop users. Record the task, why they returned to another manager, severity/frequency, and acceptable workarounds. Use recurring blockers to choose final additions and retest the same workflows after fixes |

The networking change passed workspace/scoped checks and isolated native UI and
headless lifecycle tests. It did not establish live Windows/macOS SMB coverage or
a fresh full release soak. [Soak records](soak.md), [MVP history](MVP-PLAN.md), and
the [V2 GPU decision](V2-PLAN.md) distinguish prior runs, waivers, and hardware gaps;
they are not automatically current release clearance.

**R18: Release hardening** coordinates G1–G5: track evidence, resolve observed
defects, reconcile stale documentation, and define the release/support statement.
New external test infrastructure needs separate scope. This roadmap does not
authorize provisioning services or publishing a release.

## 6. Retained follow-up candidates

Choose these against observed needs; do not automatically bundle them into a release.

| ID | Candidate | Value and constraints |
|---|---|---|
| R1 | Multi-step undo and redo — delivered by [multi-step-undo-and-redo](../openspec/changes/archive/2026-12-09-multi-step-undo-and-redo/proposal.md) | A bounded undo list (step and backup-space limits), redo for moves, renames and new folders, permanent delete as a barrier, and `quickthorn-cli undo --list` / `quickthorn-cli redo`. See [Global undo](user-guide.md#global-undo). Redo of copies, new files, archives, overwrites and trash would need saved copies of removed files and was left out |
| R4 | Git-aware listings — delivered ([git-status-badges](../openspec/changes/archive/2026-12-04-git-status-badges/proposal.md), [vcs-pane-status-badges](../openspec/changes/archive/2026-12-10-vcs-pane-status-badges/proposal.md)), named by the **Git** column set ([thumbnails-and-custom-columns](../openspec/changes/archive/2026-12-18-thumbnails-and-custom-columns/proposal.md)) | Optional status and branch markers from a shared background scan; listing never waits for it. The wider Git and SVN work is tracked in the [developer tools plan](developer-tools-plan.md) |
| R7 | User commands and optional configurable toolbar | Implemented (`user-commands-and-command-bar`): user-owned `commands.toml` with shell-free argv substitution, Command Dock capture drawer integration, `user_command.run` keybindings, and optional `ui.pinned_commands` toolbar pins |
| R8 | Checksums and duplicate finding | Verification and cleanup; may share bounded work with R6. Finding duplicates does not authorize deletion |
| R9 | Custom columns — built-in sets delivered by [thumbnails-and-custom-columns](../openspec/changes/archive/2026-12-18-thumbnails-and-custom-columns/proposal.md) | Standard, Media (Dimensions, lazy header reads for visible local rows), Permissions (listing flags, no reads) and Git. User-defined columns and content plugins remain out of scope |
| R10 | Terminal image/media preview | Supported terminal protocols with readable fallbacks. Investigate terminal/SSH constraints first |
| R11 | Branch view | Flatten recursive results for cross-directory operations. Define identities, target paths, and stale-result behavior |
| R12 | Cloud/remote provider expansion | FTP, explicit and implicit FTPS, and WebDAV use built-in providers. Cloud object stores and a possible OpenDAL or rclone bridge remain separate candidates. |
| R13 | General operation preview/dry-run | Extend comparison/sync preview to operations where it helps a meaningful user decision |
| R14 | Plugin layer | Investigate Lua/WASM or another boundary after concrete extension needs emerge. Isolation, compatibility, packaging, and support are substantial work |
| R15 | Thumbnail/grid browsing — delivered by [thumbnails-and-custom-columns](../openspec/changes/archive/2026-12-18-thumbnails-and-custom-columns/proposal.md) | `Ctrl+Shift+F1` grid with core-owned arrow navigation; bounded background decoding of visible local images and a memory-only cache (`ui.thumbnail_cache_max_mb`). Remote thumbnails and video frames are not included |
| R31 | Marks for important folders | Help the eye find known folders in a long list, after the first public release. Favorite folders show the path bar's star in the pane, on by default with one switch; **Highlight this folder** colours one exact folder through a [file colour rule](user-guide.md#file-colours) | Core sets the favorite flag on returned rows from memory: literal folders only, no I/O, also in `quickthorn-cli ls --json`. Extend colour rules with an exact-folder condition; no second list of marked folders. No automatic marks from visit statistics: they would shift without user action and expose habits on a shared screen. Choose the star position from a mockup, and test with hundreds of favorites before fixing the default |

Other strategic candidates remain: Quickthorn Index, Ask Quickthorn, watched-folder Rules,
Quickthorn Send, remote core over SSH, tags/collections, and portable mode. An internal
editor and broader protocols are optional future work. AI features, a plugin
marketplace, cloud-provider breadth, and an internal editor should not delay the
first stable release.

### Folder view backlog

Quickthorn already offers [Details, Compact, Tiles, Thumbnails, Timeline, Grouped and Space usage](user-guide.md#folder-views-and-column-sets).
The following ideas are candidates for later work. Start with **Gallery**, then
**Columns** and **Treemap**. Branch
and Developer have separate plans to build on.

| View | What it would let you do | Implementation starting point |
|---|---|---|
| Gallery | Browse photos, screenshots and documents in a large preview above a thumbnail strip. Keep the opposite pane free for file operations. | Reuse [Quick view](../openspec/specs/quick-view/spec.md) for the selected file and [Thumbnails](../openspec/specs/thumbnail-view/spec.md) for the visible strip. Cancel stale previews when the cursor moves. |
| Columns | Follow a folder hierarchy across adjacent columns within one pane. Selecting a folder shows its children to the right. | Give each visible level a bounded listing window. Define how Left and Right move between levels and which folder receives file operations. |
| Treemap | Spot large files and folders by area, then drill down into a folder or return to its parent. | Reuse the [Space usage scan](../openspec/specs/space-usage/spec.md). Identify partial totals and keep a keyboard route to the same entries. |
| Branch (R11) | Browse files from a whole subtree or selected folders in one flat list. | Continue the [Branch View proposal](../openspec/changes/branch-view/proposal.md). Show relative paths so same-named files stay distinguishable during transfers. |
| Developer | See Git or SVN status, changes and file types together while browsing a project. | Build a preset around the existing Git column set and [version control markers](developer-tools-plan.md). Reuse background status results and let users filter to changed files. |

Related picker ideas include **Remember for this folder**, **Set as default**
and **Icon size**. Keep automatic selection opt-in. Possible rules include
Downloads in Tiles grouped by date and repositories in Details with Git columns.
Automatic selection should never start a recursive scan.

## 7. Proposed sequence and decision boundaries

The sequence below is the September plan. Steps 1 and 2 are delivered except for
the release evidence in [§9](#9-release-readiness-review-2026-12-18); the order
proposed for work after the public release is in
[§8](#after-the-public-release-december-18-review).

The workspace-refresh delivery has a concrete
[operations redesign change](../openspec/changes/archive/2026-09-09-workspace-operations-redesign/proposal.md)
after archived workspace-shell-redesign in
[its delivery plan](../design/workspace-refresh/PLAN.md). It covers active-first
queue/history, individually actionable progress and core-backed file-transfer
details. That work is **implemented, finishing docs/evidence** (not archived;
tasks 7.3 and 10.1 still open). It is not a release commitment.

The same plan now schedules three networking changes after operations:
[workspace-network-browser](../openspec/changes/archive/2026-09-13-workspace-network-browser/proposal.md)
for compact Locations and Network/server routes,
[workspace-network-connections](../openspec/changes/archive/2026-09-14-workspace-network-connections/proposal.md)
for shared attempts, stable saved records and unified setup, then
[workspace-network-recovery](../openspec/changes/archive/2026-09-19-workspace-network-recovery/proposal.md)
for retained remote tabs, local startup readiness and provider-aware job recovery.
Their artifacts are complete: browser is archived (2026-09-13, ADR-0112) and
connections is archived (2026-09-14, ADR-0113/ADR-0114); recovery is
**implemented with native evidence recorded 2026-09-19** (Linux WebKitGTK, 4
passed, 18 captures, no golden accepted; N13 not natively captured; archive
ADR-0115 accepted; archived 2026-09-19). Find (8a) still depends on 8 completing. Each includes shared
core/API/CLI work and desktop acceptance; SFTP and OS-assisted SMB remain the
provider split. This follows the shipped networking baseline without reopening it
or assigning a release number.

1. **Complete everyday use and release hardening:** R16, essential R17 actions,
   and R18/G1–G5. Fix outside-user blockers, document support, and demonstrate
   large-directory speed without introducing navigation regressions.
2. **Make navigation a reason to stay:** R2, with R5 as a bounded companion where
   it fits. Begin with known-folder jumping instead of a new indexing service.
3. **Build on reviewed synchronization:** pair saved one-way plans with R13.
   R8 follows if shared work and demand justify it.
4. **Choose the next focus from evidence:** R3 for document-heavy use, R4/R7 for
   developer/tool workflows, or another candidate supported by feedback.

Assign release numbers only after scope and evidence are agreed. Retain one major
feature per release. Changes to historical V2 exclusions need a written amendment
if a release is explicitly scoped as V2.

Keep the headless core, shared commands, bounded frontend data, and failure/recovery
requirements. SMB stays OS-assisted under ADR-0038/ADR-0095; this roadmap proposes
no in-process SMB provider. Dependency, architecture, platform-support, and
publication decisions remain explicit work, not implications of a candidate list.

## 8. Distinctive candidates (December 2026 review)

A December 2026 review compared Quickthorn's specs, in-flight changes and this roadmap
with competitor documentation (Total Commander, Directory Opus, XYplorer, Finder,
Explorer, Dolphin, yazi, Beyond Compare, WizTree, OffShoot and others). Its
competitor gaps are tracked as separate OpenSpec changes:
[link creation](../openspec/changes/archive/2026-12-12-link-creation/proposal.md) (local symbolic links, hard links and Windows junctions, with guarded Undo),
[trash-browse-and-restore](../openspec/changes/archive/2026-12-07-trash-browse-and-restore/proposal.md),
[elevated-operation-retry](../openspec/changes/archive/2026-12-12-elevated-operation-retry/proposal.md),
[file-color-rules](../openspec/changes/archive/2026-12-06-file-color-rules/proposal.md) and
[cloud-storage-access](../openspec/changes/cloud-storage-access/proposal.md).

[Retry with administrator rights](user-guide.md#when-quickthorn-is-not-allowed-to-change-a-file)
targets installed Windows and Debian builds. Release verification still needs
native consent checks on both systems. macOS support is deferred.

Windows CLI checks cover compressed TAR, ISO browsing, encrypted ZIP and 7z reads,
and AES-256 ZIP creation. Native desktop checks cover unlocking and unpacking.
Terminal interaction tests cover password prompts, Quick View, and retention settings.
[ADR-0188](adr/0188-reuse-archive-codecs-and-own-bounded-iso-reads.md) records why encrypted 7z creation remains deferred.

[Folder tree](../openspec/changes/archive/2026-12-05-folder-tree/proposal.md) is
done (ADR-0172); see the [user guide](user-guide.md#folder-tree). It includes shared, per-pane, in-pane and temporary
trees, with on-demand reads. The CLI, terminal and Windows desktop paths have
verification coverage. Release numbers are in [benchmarks](benchmarks.md#folder-tree).

Transfer filters, verify and speed limits are done (ADR-0176). See
[Copy and move options](user-guide.md#copy-and-move-options-filter-verify-speed-limit).
Copy and Move accept a Total Commander style filter that never enters excluded
folders. They can verify each file by reading it back before publishing, and
they can be limited per job and globally. The CLI, terminal and desktop all
drive these options. Uncached read-back, which would bypass the memory cache, is
deferred.

[Indexed name search](../openspec/changes/archive/2026-12-04-indexed-name-search/proposal.md) is
done (ADR-0166). The CLI search and the Windows desktop app passed end to end
with a fixture index. The Everything, Spotlight and locate backends are tested
against recorded output only; none has been run against a live indexer yet.

[File colour rules](user-guide.md#file-colours) are implemented in core, the CLI,
the terminal UI and the desktop (row colours and the Settings editor).

The candidates below had no equivalent in the reviewed file managers' documentation.
That is a documentation review, not a claim that no product offers them. Each
needs user evidence, its own proposal and acceptance criteria; none is scheduled.

| ID | Candidate | User value and initial scope | Scope considerations |
|---|---|---|---|
| R19 | **Operation plans with destination preflight** | Stage several moves, renames, copies, deletes and unpacks as one reviewable plan; see the resulting tree, conflicts and byte totals; untick items; apply as one journaled job. The preflight lists what the destination cannot represent: names that collide only by case, files over its size limit, permissions, streams or timestamps that will not survive | Generalizes R13 and the reviewed-sync `plan_digest`. Distinguish proven loss from unknown provider support. A plan file is also a safe hand-off point for scripts and coding agents: they propose, a person approves. `quickthorn-cli plan create/diff/apply` |
| R20 | **Aligned compare panes** | Both panes scroll in lockstep with gap rows for one-sided entries and same/different/newer markers; entering a folder enters it on both sides; F3–F8 keep working | Builds on directory-compare. Paired projection over two bounded listings; no extra recursion beyond the visible level. Define behavior when one side is slow or unavailable |
| R21 | **Folder checkpoints** | One key records a folder's state; later diff or restore single files even after external tools, scripts or agents changed it | Use reflink/CoW clones where the filesystem supports them (the local fast-copy path already detects this), with bounded retention otherwise. Undo history stops at external edits; checkpoints cover that gap for non-Git folders |
| R22 | **Collecting basket** | Gather entries from local folders, archives and remote servers without copying, then copy, move, pack or rename them together; save the basket | Virtual listing of exact paths; staleness and missing-entry behavior must be explicit. Relates to the "tags/collections" candidate |
| R23 | **Recorded workflows as CLI recipes** | Record a sequence of Quickthorn commands in the desktop or TUI and save it as a readable, parameterized recipe that `quickthorn-cli` can replay, with a dry run | Records typed `quickthorn-api` commands, not keystrokes. Coordinate with user-commands-and-command-bar; recipes need the same argument-safety rules |
| R24 | **Lock and origin inspector** | Answer "which process is holding this file?" when a delete or move fails, and "where did this come from?" from download marks and Quickthorn's own transfer history | On demand only, off the listing path (ADR-0096). Reuse the open-file probe planned for managed cleanup. Platform coverage differs and must be stated |
| R25 | **Structure-aware compare** | Compare JSON/YAML/TOML by keys, CSV/TSV by rows and columns, and images side by side with a difference overlay | Extends file-diff windows. Canonicalization must stay bounded for large inputs; fall back to text/hex |
| R26 | **Reclaimable space for a selection** | Show how much deleting the selection would actually free, accounting for surviving hard links and for trash on the same volume | On-demand query next to space-usage, which deliberately counts logical bytes. Report snapshots and shared blocks as unknown rather than guessing |
| R27 | **Verified offload to several destinations** | Copy a card or folder to two destinations, re-read each copy, resume after interruption, and keep a receipt of which files are verified where | Builds on the transfer queue and checksum work (duplicates-and-checksums, transfer verify). The receipt reports verification only; erasing the source stays a user action |
| R28 | **Data files as browsable folders** | Open SQLite, Parquet or XLSX files like archives: tables or sheets become entries you can preview, export with F5 or compare | Read-only providers with bounded reads. New parser dependencies need tech-stack review. Audience-dependent |
| R29 | **Link-impact check before moving** | Before reorganizing a folder, list symbolic links under a chosen root that would break, and preview relative-target repairs | Read-only walk of an explicit root first; repairs later. Pairs with link creation and link-target navigation |
| R30 | **Encrypted structured vault** | A dedicated encrypted folder unlocked inside Quickthorn on demand (passphrase or OS credential / Windows Hello), browsed like a normal pane, auto-locking on idle or exit, with optional per-file versioning for recovery and diff without Git | Implement as a bounded `VfsProvider` over standard authenticated per-file encryption (AEAD + Argon2id; no custom crypto). Must handle F4 external edits safely so decrypted temp copies are never leaked or left behind. Future roadmap item — not scheduled yet |

Recommended first candidate: **R19**, because it extends Quickthorn's stated reason to
switch: understand what will happen, and recover safely.

### After the public release (December 18 review)

Three models (Fable 5.2, Astra 6.3 and Gemini 4 Neon) each proposed features
independently, then critiqued the merged list. All three chose **R19** first.
The review added four candidates. Like the rest of this section, they are
proposals without a schedule, and "none found" means none found in the
documentation the reviewers read.

| ID | Candidate | User value and initial scope | Scope considerations |
|---|---|---|---|
| R32 | **Agent change review** | After a coding agent or script has worked in a folder, see every file it changed, created or deleted, including ignored build output, and restore selected files | Not a separate engine: an agent proposes an R19 plan file that a person approves, and an R21 checkpoint taken before the run shows what actually changed. Report net differences inside the checkpointed folder only; a diff cannot say which process made a change |
| R33 | **Worktree retirement review** | For each Git worktree, show whether it is merged, unpushed, dirty or in use, and how much space removing it would really free; remove it recoverably | Builds on `vcs-git-worktrees`, `cleanup-plan`, `folder-quarantine` and R26. Git checks must fail closed: an unreadable or unpushed worktree is never offered for removal |
| R34 | **Secret check before pack or upload** | Before packing a folder or copying it to a server, list likely credentials (`.env` files, private keys) and offer to leave them out | Best effort and labelled as such; it must not read as a guarantee. Masking secrets in the viewer is a different problem and stays a separate candidate |
| R35 | **Remote core over SSH** | Run Quickthorn's headless core on the server so listing, search and packing a large remote folder happen there and the panes receive only visible rows | [ADR-0004](adr/0004-remote-core-topology-ssh-stdio.md) accepts the topology; [ADR-0081](adr/0081-static-musl-packaging-and-ssh-acceptance-gate-tui-releases.md) proves static packaging for the terminal UI only. Needs a versioned protocol and a plan for hosts that forbid running a binary; SFTP stays for those |

Comparing build outputs needs no new candidate: it is the proposed
[archive-content-compare](../openspec/changes/archive-content-compare/proposal.md)
change together with R25.

**Proposed order, one major feature per release:** R19, then R21, then R32. Two
reviewers put R32 third because it costs little once plans and checkpoints
exist; the third preferred R35. R20, R24 and R33 are the strongest smaller
candidates.

**Considered and declined:**

- **Containers and pods as pane locations.** Minimal container images and
  restricted pods often cannot run a helper or even `ls`, and a copy-only
  adapter cannot back a trustworthy pane. WSL distributions are already
  reachable through their Windows path. This confirms the earlier decision in
  the [developer tools plan](developer-tools-plan.md#rejected-or-deferred).
- **An MCP server that exposes Quickthorn's operations to agents.** Agents would keep
  changing files through the shell, so Quickthorn's journal would cover only part of
  the work while adding a second authorization surface. R19 plan files are the
  hand-off point instead.
- An internal editor, a Git client, a plugin marketplace and a chat sidebar stay
  out of scope.

### Quickthorn-to-Quickthorn sharing (planned after 1.0)

| ID | Feature | First version | Scope considerations |
|---|---|---|---|
| R36 | **Quickthorn-to-Quickthorn sharing** | Share a folder with another Quickthorn on the same network, without Samba or a cloud service. Quickthorn lists the other Quickthorns it finds, or you type an address; it remembers the ones you used. The other person approves the first connection. They can take files and, if you allow it, add new ones | Off until you turn it on. Only the chosen folder is reachable. Changing or deleting files on the other computer comes later. Preferred approach: a small built-in SFTP server that allows nothing but file transfer, so Quickthorn's existing SFTP support does the rest. Pairing needs a security review before it ships. Many small files are still slow over SFTP ([ADR-0222](adr/0222-sftp-sends-ahead-and-keeps-unconfirmed-bytes.md) sped up large ones) |

## 9. Release readiness review (2026-12-18)

The same review compared this roadmap with the code, specs, archived changes and
the GitHub workflow history. The features this roadmap called release-essential
are delivered. What remains is the evidence for gates G1–G5 and a release
pipeline that has not yet worked. The states below were read on 2026-12-18;
check them again before relying on them.

### Close before the public release

| Item | State on 2026-12-18 | Smallest acceptable close |
|---|---|---|
| Continuous integration | The `CI` workflow is disabled in GitHub and its push and pull-request triggers are commented out in `.github/workflows/ci.yml`. Its last run on `master` was 2026-07-30 | Restore the triggers, enable the workflow and get one green run on `master` |
| Release workflow | No tag run has succeeded. The runs for `v2.0.0`–`v2.2.0` never started because of an Actions billing block. The `v2.3.0` run failed on all three systems in the build step; the reported cause, a missing frontend lockfile, is fixed but the workflow has not been run since | One successful rehearsal of the tag path for every system the support statement names |
| Published files | The `v2.3.0` release holds a Windows installer, a Debian package and a Windows terminal UI build, uploaded by hand. There is no macOS build, no AppImage and no static Linux terminal UI build | Build and test each file the release advertises, or leave it out of the support statement |
| Version number | Decided 2026-12-27: the first public release is `0.9.0`, and the manifests say so. Older 2.x builds were never public | Do not reuse the 2.x numbers before the project gets there |
| Repository contents | Scanned 2026-12-27: no passwords or keys in the history, and every shipped library's licence fits GPLv3. Raw test evidence was removed | Keep raw test evidence out, as `AGENTS.md` says |
| G1 support statement | Not published. Not yet run on real machines: Windows and macOS drag to and from other programs, Linux and macOS Trash, administrator retry on installed Windows and Debian builds, live Everything, Spotlight and locate indexes, Windows and macOS SMB | Publish the supported systems; call a system a preview where its checks have not been run |
| G2 soak | The last full-profile run is from 2026-08-11, with one scenario skipped under an operator waiver. Nothing covers the work since | A full-profile run that meets the [release rule](soak.md#release-rule) |
| G3 installation | Installers are unsigned. Since 2026-12-31 the desktop app says when a newer version is out ([ADR-0228](adr/0228-quickthorn-says-when-a-newer-version-exists.md)); it does not install it | A clean-machine install, upgrade and uninstall by someone other than the author; document the manual update path and the unsigned-installer warning |
| G4 safety review | Done 2026-12-26: the findings that could lose data, expose credentials or misuse administrator rights are fixed; the rest concern speed, checks on other systems or development tools | Fix findings that can lose data, expose credentials or misuse administrator rights; defer the rest in writing |
| Secrets and licences | Not yet recorded | Scan the full Git history for secrets and check dependency licences against GPL-3.0-only before the repository becomes public. The `unrar` feature stays off in distributed builds ([ADR-0031](adr/0031-rar-behind-default-off-unrar-feature.md)) |

### Should close before the public release

- ~~**Online-only cloud files.**~~ Done 2026-12-26
  ([ADR-0219](adr/0219-never-download-cloud-files-unasked.md)): Quick View,
  Find in file contents and compare-by-content skip them and say so. Not yet
  tried with a real OneDrive or iCloud folder. The rest of
  [cloud-storage-access](../openspec/changes/cloud-storage-access/proposal.md)
  waits until after the release.
- ~~**Stale documents.**~~ Done 2026-12-26: README, user guide, developer tools
  plan, packaging, architecture and repository guides match what Quickthorn does now.
- **G5 outside use.** No outside trial is recorded.
- **Speed claims.** Measured on one Windows computer in
  [the speed comparison](reports/speed-comparison-2026-12-24.html); repeat it on
  other hardware before making general claims.

### Not release blockers

Six proposed changes wait: `archive-content-compare`,
`branch-view` (R11), `cloud-storage-access` (R12), `duplicates-and-checksums`
(R8), `jsonl-viewer-and-link-targets` and `viewer-log-follow`. R10, R13,
R14 and R19–R36 are also unscheduled. None of these blocks the release.
