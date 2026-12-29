# Quickthorn architecture

> **Quickthorn** is a cross-platform dual-pane file manager: keyboard-first, headless core,
> swappable frontends. This document is the **conceptual architecture** for agents.
>
> **Authoritative founding detail** (principles P1–P4, budgets, keymap, reliability,
> roadmap): [ARCHITECTURE.md](ARCHITECTURE.md).
> **Repository layout / commands:** [monorepo.md](monorepo.md).
> **Locked tech choices:** [tech-stack.md](tech-stack.md).
> **Decision process:** [decisions.md](decisions.md) · ADRs under [adr/](adr/).

---

## 1. Architecture at a glance

| Piece | Role | Stack |
| ----- | ---- | ----- |
| **Core** (`crates/quickthorn-core` + `quickthorn-vfs` / `quickthorn-ops` / `quickthorn-platform`) | Product logic: session, listing, ops, keymaps, OS integration | Rust |
| **API** (`crates/quickthorn-api`) | Versioned commands, queries, events (serde + schema) | Rust |
| **CLI** (`apps/quickthorn-cli`) | Headless client — tests, benches, scripting | Rust |
| **Desktop** (`apps/quickthorn-desktop`) | First shipping UI | Tauri 2 + SolidJS + TypeScript |
| **TUI** (`apps/quickthorn-tui`) | Second frontend (ssh/servers) | ratatui (in-process core) |
| **Testkit** (`crates/quickthorn-testkit`) | Fake VFS, fault injection, fixtures | Rust |

**Core is the single source of truth.** Frontends render state, forward input, and own
presentation only. Everything a user can do is a **named command** in core; keymaps and
menus are just ways to invoke the registry.

**Rule:** authorization of filesystem effects, selection semantics, sort/filter, and
operation queue policy live in **core**. Clients never invent product rules the core
doesn’t enforce.

---

## 2. Founding principles (summary)

| ID | Name | One-liner |
| -- | ---- | --------- |
| **P1** | Performance is foundation | Budgets in CI; heavy paths in Rust; windowed listings only over IPC |
| **P2** | Headless backend, swappable frontend | `quickthorn-cli` proves every feature; API is the boundary |
| **P3** | TC keybindings by default | Deviations documented; bindings are data → command IDs |
| **P4** | Nothing regresses | `quickthorn-testkit`, failed-first bug tests, coverage gates, no panics in core |

Full consequences and numbers: [ARCHITECTURE.md](ARCHITECTURE.md) §§2–3, §7–8.

---

## 3. Layering

```
quickthorn-desktop / quickthorn-tui / quickthorn-cli
        │
        ▼
   quickthorn-api  (commands · queries · events)
        │
        ▼
   quickthorn-core  (session, listing engine, command registry, keymaps)
        │
   ┌────┴────┐
   ▼         ▼
quickthorn-vfs   quickthorn-ops
   │
   ▼
quickthorn-platform   (OS-only: mounts, trash, elevation, …)
```

**Dependency rule:** `quickthorn-api` depends on nothing internal. Core never depends on Tauri
or UI crates. Frontends speak `quickthorn-api` (in-process or IPC) — not core internals, and
not `quickthorn-vfs`. The one standing exception is `quickthorn-cli`'s `write`/`read`, which exist to
exercise the provider's streaming contract from a shell and are pinned as an exact set by
`apps/quickthorn-cli/tests/layering.rs` — see [core-guide.md](core-guide.md) § Where the rule
bends, and how far.

---

## 4. VFS and listing

- **`VfsProvider`** — one trait, many providers (local, archives, SFTP, FTP, WebDAV).
- **`VPath`** — virtual paths that can cross provider mounts (e.g. enter a zip as a directory).
- **Listings are streams** — partial results on slow providers.
- **Capabilities, not LCD** — providers declare what they support; core/UI adapt.
- **Listing engine** (in core) owns enumerate/sort/filter; frontends call
  `query_window` for a bounded page only.

Touch VFS/listing with [ARCHITECTURE.md](ARCHITECTURE.md) §5.2–5.3 and the
`vfs-provider` / `listing-engine` OpenSpec capabilities open. For the working
API — opening a session, sort/filter/watch semantics, and the test harness —
see [core-guide.md](core-guide.md).

---

## 5. Operation engine

File operations are **queued jobs** (copy, move, delete, trash, rename, mkdir, pack, …):
cancellable, pausable, conflict-aware, crash-safe. All go through VFS so
archive↔disk↔remote share one path. Fast paths (rename, reflink,
`copy_file_range`, native Windows copies) are optimizations the provider offers.

A job is pre-scanned, then executed item by
item; collisions are settled by one of five policies (`ask` parks the job until
something answers it, and a decision can be applied to the rest of the job);
progress and errors leave as events on the same bus as listing invalidations. An
append-only **journal** in a queue directory is what makes the queue outlive its
process: opening a queue discards the staging artefacts a killed one left, and
restores unfinished jobs as `queued`.

Two consequences that shape everything above it, and are easy to get wrong:

- **There is no daemon.** A job runs inside the invocation that submitted it. So
  `cancel` — terminal and journalled — means the same thing in the next process
  as in this one, while `pause` only reaches a job a live session is running. A
  reopened queue starts nothing on its own.
- **Shutting a process down is not a user cancelling.** The engine distinguishes
  *abandoned* from *cancelled*: an abandoned job journals nothing terminal, comes
  back `queued`, and its id stays redeemable. Treating the two as one made
  interrupted work permanently unfinishable.

The operation layer also owns one **durable workspace-global undo list**, ordered by
submission sequence and limited in steps and backup space (`ops.undo_max_steps`,
`ops.undo_backup_max_mb`); panes, tabs, cursors, and frontends never own or select
it. A safe undo durably consumes the newest step and submits one ordinary reverse job, so progress, errors, checkpoints,
recovery, and listing invalidation use the same queue path as the original job.

Receipts describe completed semantic effects for copy, move, rename,
multi-rename, create-file, mkdir, pack, and exactly restorable trash. They carry
strong result proofs, exact relocation paths, journal-owned overwrite backups,
or exact trash receipts as needed. Permanent delete and incomplete provider
inverses are explicit barriers. Changed outputs, occupied restore paths, active
work, stale receipts, and unsupported providers refuse without changing the
current filesystem or skipping backward to an older action.

Frontends reach all of this through `quickthorn-api` — `SubmitJob`, `PauseJob`,
`ResumeJob`, `CancelJob`, `ResolveConflict`, and the `Jobs`/`Job`/`JobErrors`
queries, plus registered `file.undo` and bounded `Query::Undo` — never by
calling `quickthorn-ops`. Desktop, TUI, and `quickthorn-cli undo --queue DIR` drive that
same global state; `JobUpdated` is only an invalidation signal, so each frontend
re-queries rather than deriving undo ownership from an event payload.

See [ARCHITECTURE.md](ARCHITECTURE.md) §5.4, `quickthorn-ops`, and
[running-quickthorn.md](running-quickthorn.md) § The operation queue for the commands.

---

## 6. Frontend API (P2 boundary)

Defined as types in `quickthorn-api`:

- **Commands** — `execute(command_id, args)`
- **Queries** — bounded reads (`query_window`, session, job status)
- **Events** — invalidations, progress, toasts/errors

Rules: versioned; no unbounded listings; transport-agnostic; **definition of done** =
exercisable via `quickthorn-cli` with tests. Schema snapshots guard breaking changes
(ADR-0002).

**API compatibility note (2026-09-13, workspace-network-browser):** a pane tab's
route became a typed union (`file` | `network` | `server`) instead of always a
directory path. This was additive on the wire — no existing variant was removed
or renamed — but file-only queries/commands now typed-refuse on the new routes.
See the `quickthorn-api` crate doc "Route union compatibility (workspace-network-browser)"
(`crates/quickthorn-api/src/lib.rs`) for the full consumer-facing narrative.

**API compatibility note (2026-09-29, workspace-find-redesign):** additive —
`find.close_results` (optional `tab`; availability enforced by the handler as a
no-op on tabs not showing results), defaulted `FindResult.outcome`/`query`
(missing → `unknown`, never "exhausted"), the row-free `Query::FindStatus`, and
the `StaleFindSession` refusal. A stop still reads `complete: true` / phase
`Complete` on the legacy fields; only `outcome` tells it from exhaustion. See the
`quickthorn-api` crate doc "Find close-results and walk outcome (workspace-find-redesign)".

**API compatibility note (2026-09-29, workspace-find-redesign — find criteria
and coverage):** `find.start` takes one typed criteria model: optional `scope`
(current pane, both panes, selected folders, custom `roots` ≤ 16 with remote
identity, no `.`/`..` segments), name modes/target and independent name/content
case flags, `content_mode` (contains, not contains, regex), extension groups,
`modified` age or local-zone calendar range, `hidden` and basename exclusions.
Omitted fields keep every legacy argument's meaning; `FindQueryInfo` grows the
same fields (defaulted). Deliberate behavior changes: criteria refusals are the
typed `InvalidFindCriteria { field, problem }` (a name regex compile error
moved there from `InvalidArguments`), unknown `find.start` keys are refused, and
at most `FIND_CONTENT_SCAN_LIMIT_BYTES` (1 GiB) of a file is inspected.
`FindResult` / `FindStatus` gain a defaulted `coverage` (`FindCoverage`:
per-root status, exclusion counts, skip counts by reason, `content_reads`,
`complete`); `outcome` keeps its contract (a failed or partial root still ends
`exhausted`; `failure` is set only when the search failed). Overlapping or
repeated roots are listed once, comparing names the way the provider does
(new `VfsProvider::case_insensitive_names`, default `false`: case-insensitive
for the local provider on Windows, exact elsewhere);
symlink/junction aliases are not resolved. New queries: `Query::FindExtensionGroups`
and `Query::FindSkipped` (paged skip reasons, ≤ 200 per page, ≤ 10 000
retained). See the `quickthorn-api` crate doc "Find criteria and coverage
(workspace-find-redesign)".

**API compatibility note (2026-09-29, workspace-find-redesign — saved
searches):** additive — registry commands `find.saved.save` / `rename` /
`delete` and `Query::SavedSearches` / `Query::SavedSearch` over a new core-owned,
versioned `saved-searches.json` (`<data_dir>`; `quickthorn_core::SavedSearchStore`,
schema on its module doc, example `crates/quickthorn-core/saved-searches.json.example`;
`quickthorn-cli workspace --saved-searches-store`, `QUICKTHORN_SAVED_SEARCHES_FILE` in the desktop and
terminal shells; the desktop Find dialog's Saved searches page drives it). ≤ 100 entries, names ≤ 120 UTF-8 bytes (trimmed, unique
case-insensitively); criteria are a `find.start` argument object validated as
`find.start` validates it, stored in the canonical `FindCriteriaDraft` form, with
custom remote roots as `RemoteRouteIdentity` (never a credential). Loading returns
a draft and never touches the find session. Writes are atomic (temp sibling +
rename); a failed write, a malformed file or a file of another schema version is a
typed refusal that leaves the file unchanged — a newer file is never overwritten.

**API compatibility note (2026-09-30, workspace-find-redesign — saved-search list and
writes):** additive — `SavedSearchInfo` (the `Query::SavedSearches` answer) gains the
optional `criteria` (`FindCriteriaDraft`), so the desktop Saved page summarizes the
list from one query rather than one `Query::SavedSearch` per entry; a client treats
an absent `criteria` as "load it to see". Store writes now take an advisory
`<file>.lock` (created exclusively for one read-modify-write; waits up to 10 s, a
lock older than 30 s is broken, by one waiter at a time under `<file>.lock.break`), write a unique `<file>.<pid>-<n>.tmp`, `sync_all`
it and rename, so two Quickthorn processes sharing one file lose no save; the recent-history
file has its own lock.

**API compatibility note (2026-09-29, workspace-find-redesign — recent
criteria):** additive — a typed setting `[find] record_recent_searches`
(`settings.toml`, default `false`; `Command::UpdateSettings.record_recent_searches`,
`SettingsSnapshot.find`), `Query::RecentSearches` / `Query::RecentSearch`, the
registry command `find.recent.clear` and `ApiErrorKind::UnknownRecentSearch`.
While on, `Workspace::start_find` records each successful submission (never a
refused one) in a history of ≤ 10 canonical `FindCriteriaDraft`s, newest first,
deduplicated (a resubmission moves to the front); pane scopes stay scopes,
custom roots carry the remote identity they resolved to (never a credential).
The history is its own versioned file beside the saved searches
(`saved-searches.recent.json`, `SavedSearchStore::recent_path`, example
`crates/quickthorn-core/saved-searches.recent.json.example`), so `saved-searches.json`
stays v1 and recording never rewrites explicit saves. Turning the setting off
clears the history before saving the setting; a failed recording never fails the
search and is reported by `RecentSearchList.record_error`.

**API compatibility note (2026-09-29, workspace-find-redesign — hit identity and
result refinement):** additive — every collected hit has a stable id within its
session (its discovery number, equal to its legacy `Query::Find` index), paired
with the session id. New `Query::FindResults` → `FindResultsPage` (bounded pages
of the complete collected set filtered/sorted in core: `FindResultSort`
discovery/name/size/modified, ties by hit id; `filtered` vs `collected` counts;
`view_generation`; result cursor by hit id), registry commands `find.refine` and
`find.set_cursor`, `find.jump` `hit`/`session`, and `ApiErrorKind::StaleFindView`.
Refinement lives in `quickthorn_core::find::results` on the `FindSession`; it never
touches a provider. Legacy index semantics are kept: `find.jump {index}`,
`Query::Find` and `FindResult.find_cursor` address the unfiltered session in
discovery order. The result cursor moved from a workspace-wide index (reset by
every feed — reconciliation C7) into the session, by hit id; a fed tab's cursor
still moves it, and feeding no longer resets it. Deliberate change: unknown
`find.jump` keys are refused. `find.feed_to_listbox` feeds the collected
session, never the refined view. See the `quickthorn-api` crate doc "Find criteria
and coverage (workspace-find-redesign)", "Hit identity and result refinement".

**API compatibility note (2026-09-30, workspace-find-redesign — hit preview):**
additive — new `Query::FindPreview {session, hit}` → `FindPreview`: one hit's
bounded text context for the Find dialog's F3 preview, read lazily when asked.
`quickthorn_core::find::preview` opens the hit through the viewer's own session
(`ViewerSession::open` mode detection, `read_text_prefix`), reads at most
`FIND_PREVIEW_SCAN_MAX_BYTES` (256 KiB) past a BOM, locates the first line the
search's own compiled content matcher (kept on the `FindSession` with the
walked provider) matches, and returns `FIND_PREVIEW_CONTEXT_LINES` (3) lines on
each side — or the first `FIND_PREVIEW_LEADING_LINES` (7) without a match —
each clipped to `FIND_PREVIEW_LINE_MAX_BYTES` with byte spans. The answer echoes
session and hit, sets `changed` when size/mtime differ from the hit, and says
why a folder / binary / image / document has no text or why a read failed
(typed `ApiError`). Nothing is listed; stale sessions and unknown ids reuse
`StaleFindSession` / `FindHitOutOfRange`. The desktop dialog drops an answer
for a hit its cursor has left (request identity in `overlays/find.ts`); the
CLI exposes `query find-preview --session S --hit H`. See the `quickthorn-api` crate
doc "Hit preview".

**API compatibility note (2026-09-30, workspace-find-redesign — fed-pane roots):**
additive — `FindResultsInfo` (the pane chrome's `find_results`) gains a defaulted
`roots` list: every root the search was submitted with, in submitted order, beside
`root` (the first, unchanged, for the badge). A fed pane names each hit relative to
the root it was found under (longest containing root wins), as the Find dialog's rows
do. An older core omits it (the desktop falls back to `[root]`); an older frontend
ignores it. Schema snapshot and generated TS updated with it. See the `quickthorn-api` crate
doc "Every submitted root on a fed pane".

**Topologies:** in-process today; **remote core over SSH stdio** (`quickthorn serve --stdio`)
is a committed post-MVP topology ([ADR-0004](adr/0004-remote-core-topology-ssh-stdio.md))
— distinct from remote VFS providers, which mount a remote filesystem into a *local*
core. Standing rule: every `quickthorn-api` addition must answer *"could this call cross a
socket?"* — no handles, no shared memory, no same-process callbacks; events stay
invalidation-shaped and resumable. Caveats (WAN input latency, reconnect semantics,
version skew) in the ADR.

---

## 7. Keybindings

Default map is Total Commander–compatible (P3). Deviations are rare and tabulated in
[ARCHITECTURE.md](ARCHITECTURE.md) §7.2. Keymaps are data; `quickthorn-tui` uses a
terminal-safe **variant** over the same command IDs. `Ctrl+Z` resolves to the
workspace-global `file.undo`; this is a documented deviation from TC's file-comment
editor binding. Command palette (`Ctrl+P`) is the discoverability backbone.

---

## 8. Testing & reliability (summary)

| Layer | Role |
| ----- | ---- |
| `quickthorn-testkit` / `FakeVfs` | Deterministic core tests + fault injection |
| `cargo test` / `proptest` / `insta` | Unit, property, API snapshots |
| `quickthorn-cli` integration | Product wiring without UI |
| Criterion + budgets | P1 regression |
| Playwright | Desktop presentation only |
| Clippy no-panic + coverage gates | P4 floors |

Full taxonomy and CI structure: [ARCHITECTURE.md](ARCHITECTURE.md) §8.

---

## 9. TL;DR

- **One monorepo, one Cargo workspace:** core crates + CLI + desktop + TUI + testkit.
- **Core owns product logic;** frontends are thin clients over a versioned API.
- **VFS + windowed listing** keep performance and IPC honest.
- **Ops are queued jobs** through VFS; crash-safety is tested.
- **TC keymap by default;** bindings → command IDs.
- **Specs in OpenSpec, decisions in `docs/decisions.md` / `docs/adr/`, founding truth in
  `ARCHITECTURE.md`.**
