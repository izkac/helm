# Favorites: fast folder navigation

Proposed September 10, 2026 after the user reviewed the current Ctrl+D dialog.
Status: **implemented and verified; production visual acceptance pending**. The user asked
to include this work in workspace-refresh. [FAVORITES-RESEARCH.md](FAVORITES-RESEARCH.md)
contains the official-source comparison and current-code evidence.

Try the [interactive HTML preview](favorites-preview.html). It includes a sample
dual-pane workspace, keyboard and mouse navigation, Daylight/Night, a favorites
editor and six scenarios. Preview evidence and limitations
describe the synthetic checks; these captures are not approved production goldens.

## Recommendation

Make Ctrl+D a searchable **Favorites & folders** picker: saved folders first,
recent folders and open tabs when useful, and direct path entry in the same field.
Add a labeled **Favorites** toolbar button and a compact entrance in each pane's
path bar. Every folder destination can open in the invoking pane, a new tab, or
the other pane through both keyboard and visible controls.

This is an Operate surface: its job is reaching the right folder with few actions.
Retain workspace-refresh typography, colors, icons and focus language. The sketch
below describes layout and behavior; it is not a pixel reference or a replacement
for the approved workspace images.

## Everyday journeys

| Situation | Intended journey |
| --- | --- |
| Saved project | Ctrl+D → type `quickthorn` → Enter. Search already has focus. |
| Favorite used constantly | Ctrl+D → assigned quick key. No changing result position to memorize. |
| Mouse-only navigation | Favorites button → click a folder. Two clicks from the workspace. |
| Choose a copy destination | Ctrl+D → type `archive` → Open in other pane. The source keeps its selection and focus. |
| Path copied from a message | Ctrl+D → paste `/home/irena/Projects/quickthorn` → Enter. Saving is optional. |
| Two folders called `src` | Type `client-b src`; the parent path distinguishes the result. Neither favorite overwrites the other. |
| Remote project | Find by name; open through its saved connection and retain the deep folder after reconnect. |

Clicking a row already opens it in today's dialog. The improvements are finding
the entrance, finding an entry in a larger collection, and choosing the target
without extra pane switching.

## Desktop entrances

| Entrance | Behavior |
| --- | --- |
| **Favorites ▾** beside Locations in the toolbar | Opens for the active pane captured at invocation. Tooltip includes the live binding. Shipped September 29 in New folder's former slot (star, `hotlist.go`), opening today's picker retitled Favorites; 8b retargets it to the new picker rather than adding a button. |
| **Star with chevron** in each pane's path bar | Opens the same picker explicitly for that pane. Accessible label: “Favorites for left pane” or “Favorites for right pane”. |
| **Ctrl+D** | Opens for the active pane. Keep the Total Commander default. |
| Locations footer: **Favorites…** | Cross-link for users who look there first; no duplicate collection. |
| Command palette / Keyboard Help | Findable under “favorites”, “bookmarks”, “hotlist” and “go to folder”; display current bindings. |
| Folder/current-path context menu: **Add to favorites** | Saves that explicit folder, not an unrelated active selection. |

The star-and-chevron always means **open the list**. It must not switch between
saving and opening depending on current-folder state. Show “Current folder saved”
inside the picker with Edit; keep saving as a separate named action.

“Desktop GUI” here means the Quickthorn window. A desktop widget, global hotkey, tray
app or taskbar jump list is a separate deferred feature. The visible Quickthorn button
is justified immediately by the importance of folder navigation.

## Picker layout

Use a compact floating dialog below the invoking pane's path bar, including when
opened by keyboard or toolbar. Let it extend across the divider and clamp to the
window instead of squeezing paths into a narrow pane. Fall back to a centered
bounded dialog when there is insufficient room for the anchored version.

```text
Toolbar: ← → ↑ | Locations ▾  Favorites ▾  Quick view ▾  …

┌──────────────────────────────────────────────────────────────┐
│ Favorites & folders                 Opens in: Left pane   ×  │
│ [ Search names, paths, or paste a folder path…             ] │
│ All     Favorites     Recent     Open tabs                   │
├──────────────────────────────────────────────────────────────┤
│ FAVORITES                                                    │
│ ☆ Quickthorn                                     Work      Alt+1   │
│   ~/Projects/quickthorn                                            │
│ ☆ Design assets                            Work              │
│   ~/Projects/quickthorn/design                                     │
│ ☆ Server logs                              SFTP              │
│   Dev server · /var/log                                      │
│ RECENT                                                       │
│ ◷ Downloads                                                  │
│   ~/Downloads                                                │
├──────────────────────────────────────────────────────────────┤
│ + Add current folder                      Manage favorites…  │
│ ↑↓ Navigate   Enter Open   Esc Close          [Open       ▾] │
└──────────────────────────────────────────────────────────────┘
```

Search gets focus; the first eligible result is highlighted. Remove the explanatory
paragraph and heavy full-window dimming. Preserve elevation, boundary contrast and
the target pane's visibility. Use a dialog focus boundary with an editable combobox
and controlled listbox; file-operation shortcuts cannot escape to the listing.

Outside click dismisses without activating a file behind it. Escape closes and
restores prior focus; a second Ctrl+D can use that same close path. Keep search
and actions visible while results scroll. Start around 600 CSS pixels wide with
6–8 two-line rows, adapting to existing UI scale and viewport height; one favorite
should yield a compact list, not a large blank panel.

Use label/path lines and restrained group/source text rather than cards. Shorten
the home prefix to `~` for display only; retain the exact target. Preserve the
distinguishing parent when truncating duplicate names, and expose the full path
through keyboard-accessible details and Copy path. No per-row capacity meters
or guessed network-health indicators.

## Search and ordering

The initial **All** view shows favorites in user order, followed by up to five
recent destinations not already represented. Open tabs participate in search and
have a dedicated filter; they do not add another large empty-query section.
Reset the filter to All on fresh invocation so Ctrl+D stays predictable.

Match favorite labels, optional aliases, groups and path segments, plus bounded
recent-folder and open-tab records. Use case-insensitive text matching: exact
aliases/names first, prefixes and word/path-segment matches next, then fuzzy
matches (letters appearing in order). Every query word must match; an exact recent
result may outrank a weak favorite match. The preview proposes showing fuzzy
fallbacks only when no direct text matches exist, keeping a query such as `src`
focused on the folders with that name rather than loosely matching long paths.

Tie-break deterministically by match quality, favorite status, saved order for
favorites, then recency for other entries, then stable identity. Usage never
reorders unfiltered favorites. Reconcile by result identity and ignore stale
query replies; new background records must not move an established keyboard
selection under Enter.

Merge the same destination across sources using typed location identity, with
badges such as Favorite / Open in right tab. Ordinary results still mean **open
here**; an **Open tabs** result means **switch to this exact tab**, naming its pane.
Offer switching to an existing tab through the Open menu as well, without silently
changing the default action of a favorite.

Do not deduplicate by display string or lowercase every path: provider identity
and filesystem case rules matter. No filesystem canonicalization during search;
logical symlink routes can remain distinct.

## Direct paths

Recognize explicit local forms: `/…`, `~/…`, `./…`, `../…`, and Windows drive/UNC
paths on the appropriate platform. Resolve relative paths against the captured
invoking folder, never the process working directory. Show an “Open path” result
with the resolved target; ordinary text remains a search rather than becoming an
accidental relative path when a favorite does not match.

Offer bounded folder completion for the explicitly typed parent directory, sharing
the existing address-entry parser where possible. Run completion off the UI and
workspace critical path; cancel obsolete queries. Tab accepts an offered completion
and otherwise moves focus normally. IME composition and text-editing keys must
not accidentally submit navigation.

Supported remote addresses enter the shared connection workflow on explicit Open.
Typing and picker opening never initiate discovery, connections or authentication.
Remote suggestions initially use cached destinations; live remote completion is
deferred. Unsupported schemes and non-folder targets produce clear errors; no
input is executed as a shell command.

## Opening and pane identity

| Input | Proposed action |
| --- | --- |
| Enter / row click / Open | Open in the captured invoking tab and focus that pane. |
| Ctrl+Enter / Open → New tab | Create and focus a tab in the invoking pane; preserve its existing tab. |
| Alt+Enter / Open → Other pane | Navigate the other pane's captured active tab; retain invoking-pane focus and selection. |
| Open → New tab in other pane | Add a tab there, retaining source-pane focus. |
| Open tabs result → Enter | Focus that exact existing tab, including its original pane. |
| Optional assigned Alt+1…9 inside the picker | Open that fixed favorite in the invoking pane; never number filtered result positions dynamically. |

New modifier bindings are proposals, scoped to this picker and subject to shared
keymap/native-platform conflict checks. Visible Open-menu actions always remain
available. Preserve Ctrl+D, existing path entry, Alt+Down history and Alt+F1/F2
Locations; do not repurpose unrelated global shortcuts.

Capture pane and tab IDs at invocation and pass explicit targets to core. A closed
or moved target tab yields a stale-target result, not navigation into whatever
tab became active. One activation starts one attempt; repeated Enter/clicks while
pending cannot create duplicate tabs or connection attempts.

Opening the already-current destination preserves cursor, selection and history.
Successful local navigation closes the picker; local failure preserves the pane
and query for repair. Remote acceptance may close into the existing loading/recovery
pane before listing finishes: acceptance does not establish server availability.

## Saving and management

**Add current folder** saves the captured folder with a useful default label and
shows “Saved · Edit · Undo” only after persistence succeeds. Preserve the current
search. Saving the same typed target again reveals its existing favorite; different
paths can share a label and must never overwrite each other.

Each record has a stable ID independent of its name. An optional unique alias
provides an exact short search name; optional quick keys are explicitly assigned
with conflict feedback. Editing a label or group never renames a disk folder.

**Manage favorites** opens a separate editor with a searchable list and selected
entry fields: name, target, optional group, alias and quick key. Provide Add path,
Edit, Remove, Move up/down and drag reordering, with explicit Save/Cancel for
unfinished edits. Start with one level of groups; search always crosses them.

Say “Remove favorite”, never “Delete folder”, and offer Undo. Removing a group
moves entries to Ungrouped. Show validation and write failures next to their field
or action. A store-load error must not masquerade as an empty collection and invite
an overwrite.

## Durable local and remote targets

Local targets use a lossless core-owned path representation. Remote favorites
reference a stable saved-connection ID plus provider-relative path, with no
passwords or dependence on transient mount IDs. Reconnecting must reach the same
logical folder even when the operating system changes its mount point.

Saving an unsaved remote location first offers the shared Save connection flow,
then saves the deep folder; cancellation creates no half-favorite. Connection
renames preserve references. Forgetting a connection leaves a repairable favorite
with Choose connection, Edit path and Remove favorite actions.

Disconnected does not mean missing; only actual access failure establishes
unavailability. Reuse networking's sign-in, trust, reconnect and cancellation
flows, retaining the intended folder and pane. Do not scan saved servers when
opening the picker or remove favorites automatically after failures.

Use a versioned successor to the existing TOML store and ship its schema/example.
Preserve v1 names, paths and order; assign persistent IDs once and retain a
recoverable pre-migration copy before publishing v2. Retain unresolved legacy
remote targets as needing repair rather than guessing a connection or dropping them.

Keep current path resolution and `QUICKTHORN_HOTLIST_FILE`. Serialize mutations across
processes or use an equivalent conflict-detecting transaction: atomic rename alone
does not prevent lost updates. Reconcile external edits and stale editor saves.
Older builds must reject v2 clearly; legacy name-based commands must report an
ambiguous name rather than choose an arbitrary favorite.

## Recent folders and performance

Core owns a recent-destination list separate from tab Back/Forward history.
Record successful folder visits, not highlights, cancelled connections or listing
batches. Repeated visits update one record. Begin with session-only recents capped
at 200 unique locations, enabled by default for the current session. Expose Clear
recent and a typed setting to disable collection; document both in the example
configuration.

Favorites and open tabs remain usable with history disabled. Durable cross-session
recents and frequency-based ranking are deferred. The initial release should not
quietly turn favorites into a permanent activity log.

Core owns matching, ranking, deduplication and persistence. Query results use
bounded windows, initially 50 records per page with total/more information; search
covers the entire accepted collection, not only its first page. Define storage
and field bounds before implementation and report excess input rather than
silently dropping saved entries.

A warm picker/search makes no directory listing, metadata or network calls.
The frontend holds result windows rather than the entire store. Proposed p95
targets on reference hardware with 1,000 favorites: under 100 ms to open a warm
picker and under 50 ms for a warm search update. These are targets to measure,
not achieved results or changes to P1 budgets.

Regression tests count evaluations, result sizes and provider calls. Measure
latency in the benchmark/product harness with cold/warm conditions and hardware
recorded. Listing and transfer work must remain responsive during completion and
remote navigation.

## Acceptance states

| State | Required behavior |
| --- | --- |
| Empty | Add current plus usable direct paths/available recents. No fake saved defaults. |
| One / 20 / 1,000 favorites | Compact initial case, scrolling/search for larger sets, bounded rendering. |
| No match | Editable query and Clear search; Open path only for explicit path input. |
| Duplicate labels / long paths / Unicode | Distinguishing parent, accessible full target, deterministic matching and correct path bytes. |
| Already saved | Saved indicator and Edit; no duplicate or silent replacement. |
| Loading / stale response | Keep useful cached rows where available; old replies cannot replace current query/selection. |
| Store/save failure | Actual error and prior data/draft retained; no success toast or empty-state overwrite. |
| Missing folder / disconnected server | Cause-specific repair, other favorites usable. |
| Sign-in / trust / cancel | Shared connection flow retaining the deep folder and target pane. |
| External edit / target tab closed | Explicit conflict/stale-target feedback rather than overwrite or redirection. |
| Narrow window / enlarged UI | Search and actions remain reachable; window-clamped or centered fallback. |
| Keyboard / screen reader | Name, path, source and target announced; scoped shortcuts, normal editing, visible/restored focus. |

Validate Daylight/Night Quickthorn and System/neutral Dark compatibility, 1280×800 and
1024×768, 25/50/75 percent pane splits, existing density/icon settings, high DPI
and enlarged UI. Honor reduced motion and avoid row animation. Pane access must
remain reachable when toolbar labels collapse.

## Delivery within workspace-refresh

**8b — [workspace-favorites-navigation](../../openspec/changes/archive/2026-10-07-workspace-favorites-navigation/proposal.md)**
follows desktop Find (8a) and network recovery (8), before final TUI refresh (9).
Orders 7–8 provide durable connection/recovery contracts. Its
[technical design](../../openspec/changes/archive/2026-10-07-workspace-favorites-navigation/design.md),
six capability deltas and [tasks](../../openspec/changes/archive/2026-10-07-workspace-favorites-navigation/tasks.md)
are completed and archived October 7, 2026 (ADR-0119, ADR-0120).
The existing TUI change now depends on 8b and owns terminal picker presentation.

| Slice | Complete outcome | Required proof |
| --- | --- | --- |
| 1 — Reliable favorites | Stable IDs/migration, collision-safe save/edit/remove/order/group/alias/quick keys, bounded query, keyboard picker and visible GUI entrances. | Store/core tests, CLI persistence round trip, native keyboard/mouse navigation. |
| 2 — Folder navigation | Shared ranking, session recents, explicit paths/completion, open tabs and pane/tab targets. | CLI destination/selection/history assertions, stale-target/race regressions, bounded-work tests and measured latency. |
| 3 — Remote favorites | Saved-connection references, deep-path reconnect and repair through existing connection flows. | Headless fixtures and existing desktop connection harness; assert the folder reached after reconnect. |
| 4 — Finish/parity | Accessibility, themes/layouts, docs, API snapshots and compatible TUI consumption; TUI picker presentation belongs in order 9. | Native desktop/visual acceptance, shared-core/TUI checks and explicit platform coverage. |

The OpenSpec change requires updating consumers together:
`hotlist-store`, `workspace-session`, frontend API, commands/keymap/discoverability,
CLI, desktop, TUI, config examples and user guides. Trace connection/session-route
contracts as dependencies. Preserve command IDs where possible; document changed
name-based semantics and API migration deliberately.

The original planning product e2e was `notApplicable` for the synthetic preview.
Completed implementation has eleven CLI tests, 78 local and ten remote native
checks, independent review and delegated production composition acceptance.
Evidence retains measured latency
variance, platform/accessibility limits and actual cleanup outcomes. Preview
screenshots remain proposal studies, not approved pixel regression goldens.

## Decisions — September 29, 2026

The user reviewed a proposal to make favorites a first-class part of Quickthorn and
decided the following. Organizing principle: **a saved place is a core value with
a stable ID, usable wherever a path is accepted** — navigation, copy/move
destinations, drag targets, keymap, CLI and TUI — not only a menu that changes
folder.

1. **Name: Favorites.** The toolbar button, the Ctrl+D dialog and the command
   titles say Favorites (shipped September 29). Command IDs (`hotlist.*`), CLI
   grammar, `hotlist.toml` and `QUICKTHORN_HOTLIST_FILE` keep "hotlist"; typing
   "hotlist" still finds the commands through their IDs and category.
2. **Toolbar entrance.** Favorites replaced the toolbar's New folder, which
   duplicated F7 in the shortcut bar (shipped September 29, VISUAL-CONTRACT.md
   user toolbar correction). 8b retargets that button; it does not add another.
3. **Favorites as copy/move destinations** ship as their own change after 8b and
   [copy-move-dialog](../../openspec/changes/archive/2026-10-16-copy-move-dialog/proposal.md), not
   inside 8b. Order of value: the F5/F6 destination field searches favorites;
   then "Copy/Move selection here…" from the picker; then dropping files on the
   toolbar Favorites button. Choosing a favorite only fills the destination — it
   never starts an operation without the usual pre-flight confirmation. 8b's
   folder query therefore supports a **pick-only** mode that returns a typed
   destination without navigating (recorded in 8b).
4. **Learned suggestions have a measurement-gated default, with guardrails.**
   The original default-on intent was conditional on beating plain recency.
   Guardrails: folders only, never files; a visit count and last-visit day,
   not a visit log; about
   500 entries with decay-based pruning; removable, network and temp locations
   excluded by default plus user exclusions; its own file, never exported,
   shared or imported with favorites; Clear all and per-entry Forget; turning it
   off deletes the file; shown as "Suggested" and never reorders saved
   favorites. 8b keeps session-only recents. **Amendment, November 4:** the gate
   failed, so F5 ships opt-in (default off), with H = 7 days and no default-on
   follow-up. See the measurement evidence.
5. **Groups: one optional level.** Search finds favorites; groups help scanning
   and acting on a set. Search crosses groups and matches group names
   (`work src`); groups render as sections in the picker and quick menu; a group
   can open as tabs; removing a group moves its entries to Ungrouped. No nested
   groups (each level costs a step and a filing decision) and no tags.
6. **Entries only navigate.** Unlike Total Commander, where hotlist entries can
   run commands, Quickthorn favorites are typed data; commands stay in the palette and
   keymap. Learning never reorders saved entries, warm search does no I/O, and
   every capability is drivable from `quickthorn-cli`.

## Follow-on roadmap

Each follow-on is a separate OpenSpec change. Implementation starts after 8b
**and** order 9 (TUI) complete and sync, so every follow-on updates the shared
core, CLI, desktop and TUI consumers together; each change names any further
dependency. Suggested order is F1–F4, then F5–F9 as the earlier ones prove their
value. F2 technical suites and the formal four-step product loop
are verified. Independent whole-session technical review is complete with no
findings; the user accepted the visuals on 2026-10-30 and all 29 tasks are complete. F3 is implemented and verified: Windows desktop acceptance (15 of 15 native checks), the `quickthorn-cli` product loops and the Linux PTY terminal loop pass; the Linux desktop lane was not run and macOS has no lane (coverage). F5 is implemented and verified, with H = 7 days. Its measurement gate failed, so it ships opt-in (default off); no default-on follow-up is planned (evidence and verification limits). The remaining rows retain their recorded scope.

| Order | OpenSpec change | Outcome | Extra dependencies |
| --- | --- | --- | --- |
| F1 | [favorites-as-destinations](../../openspec/changes/archive/2026-10-28-favorites-as-destinations/proposal.md) | F5/F6 destination field searches favorites; picker Copy/Move selection here; drop files on the toolbar button | copy-move-dialog |
| F2 | [favorites-quick-access](../../openspec/changes/archive/2026-10-30-favorites-quick-access/proposal.md) · [tasks](../../openspec/changes/archive/2026-10-30-favorites-quick-access/tasks.md) · [status](PLAN.md#favorites-quick-access-f2) | **Complete (29/29): technical suites/formal e2e verified, independent review with no findings, visuals accepted 2026-10-30.** Toolbar body keeps the picker; chevron opens the bounded saved-order menu; saved-folder star/label; stable-ID favorite shortcuts in the shared keymap. | — |
| F3 | [favorite-places](../../openspec/changes/archive/2026-11-01-favorite-places/proposal.md) | **Archived 2026-11-01 ([ADR-0126](../../docs/adr/0126-favorites-store-writes-the-lowest-schema-version-its-contents-need.md), [ADR-0127](../../docs/adr/0127-place-activations-are-captured-two-phase-and-undoable.md)). Implemented and verified (Windows desktop, `quickthorn-cli`, Linux PTY terminal; Linux desktop lane not run).** Entries that restore a left/right pair (Open, Open in current tabs, Open swapped), a group opened as tabs (at most 16), or per-entry view (sort, filter, hidden files, newest-file cursor); Undo open; `hotlist.toml` version 3 written only when a pair or preset exists. Evidence · contract · [user guide](../../docs/user-guide.md#favorite-places-pairs-group-tabs-and-view-presets) | — |
| F4 | [favorite-alias-paths](../../openspec/changes/archive/2026-11-02-favorite-alias-paths/proposal.md) — implemented, verified and archived | `@alias/sub/path` in Favorites & folders / Go to folder, Find roots, F5/F6 destinations, TUI and `quickthorn-cli`; scenario evidence | F1 for the F5/F6 field |
| F5 | [folder-suggestions](../../openspec/changes/archive/2026-11-04-folder-suggestions/proposal.md) — implemented and verified | Durable, decayed visit ranking shown as Suggested; **H = 7 days, gate failed, shipped opt-in (default off)**. No default-on follow-up. Evidence | Measurement gate against recency (recorded fail) |
| F6 | [favorite-dynamic-targets](../../openspec/changes/archive/2026-11-07-favorite-dynamic-targets/proposal.md) | **Shipped; archived 2026-11-07.** Dynamic targets resolve at open: date templates, known folders, environment variables, newest matching child, project root. Windows CLI, desktop and TUI evidence is indexed in evidence/favorite-dynamic-targets/README.md. Release `{newest:*}` over 100,000 entries missed 150 ms on the recorded VMware guest; cached picker open/search over 1,000 dynamic favorites met 100/50 ms. Not a CI gate. Linux and macOS were not run. Native Windows Undo remains unavailable. | F4 token grammar where shared |
| F7 | [favorite-durable-identity](../../openspec/changes/archive/2026-11-15-favorite-durable-identity/proposal.md) | **Archived November 15; implementation, verification and independent security review complete.** Machine-local identity and recorded health, explicit verified relocation with Undo/Open once across CLI, desktop and TUI. Windows/Linux native evidence and measured target misses are in the coverage index; native macOS was waived, not passed. | — |
| F8 | [project-places](../../openspec/changes/archive/2026-11-08-project-places/proposal.md) — archived November 8 ([ADR-0135](../../docs/adr/0135-project-local-places-are-confined-navigation-data.md)) | `.quickthorn/places.toml` contributes confined navigation-only entries; CLI, Windows desktop and native PTY product loop passed. Evidence retains baseline failures, timing-goal misses and platform limits. | — |
| F9 | [favorites-import-export](../../openspec/changes/archive/2026-11-16-favorites-import-export/proposal.md) | **Archived November16; technically verified.** Import TC, DC, Windows Explorer Quick Access, GTK bookmarks and portable Quickthorn files; export Quickthorn and GTK. Shared core/CLI, desktop wizard and TUI refresh are wired. Finder and local Windows UNC imports remain unsupported. The 10,000-row advisory timing goals were missed (evidence and platform limits). | — |

Cross-change contracts to freeze when the second of each pair lands: F3 and F6
each raise the `hotlist.toml` version only while their features are present
(whichever lands second takes the next number); F7 keeps identity and health in
a sidecar and F5 in its own file, and F9 never exports or imports either; F1's
drop-on-toolbar menu reuses F2's quick menu; F4's `@alias` text replaces F1's
plain-word suggestions in the F5/F6 field.

Still deferred, with no change planned: a permanent favorites strip (the F2
quick menu covers one-click access without costing pane width) and OS-wide
access or cross-device sync.

The intended advantage is a consistent whole: fast recall, visible entrances,
predictable saved order, explicit targeting and durable remote folders. Demonstrate
whether it surpasses alternatives through the task comparison in the research.
