# Approved workspace redesign — delivery plan

Approved by the user on September 6, 2026: “I like the proposal” and “it has to look exactly like you proposed it visually.” The three committed images are the implementation targets, not loose inspiration. [VISUAL-CONTRACT.md](VISUAL-CONTRACT.md) defines how to prove the match.

## Delivery order

| Order | OpenSpec change | Outcome | Depends on |
| --- | --- | --- | --- |
| 0 | [themed-file-icons](../../openspec/changes/archive/2026-09-06-themed-file-icons/proposal.md) | Themed icons and independent icon-size setting — **archived 2026-09-06** | Existing work |
| 1 | [workspace-visual-foundation](../../openspec/changes/archive/2026-09-07-workspace-visual-foundation/proposal.md) | Measured visual contract, shared palette/control foundation, real-webview comparison path, terminal color parity — **archived 2026-09-07** | 0 |
| 2 | [workspace-settings-redesign](../../openspec/changes/archive/2026-09-07-workspace-settings-redesign/proposal.md) | Complete reference-matched Settings, including theme previews, independent controls, live sample and working search — **archived 2026-09-07** | 1 |
| 3 | [workspace-pane-redesign](../../openspec/changes/archive/2026-09-07-workspace-pane-redesign/proposal.md) | Reference-matched panes, filenames, icons, state styling and capacity footer — **archived 2026-09-07** | 2 |
| 4 | [workspace-shell-redesign](../../openspec/changes/archive/2026-09-08-workspace-shell-redesign/proposal.md) | Toolbar, activity/shortcut bars and whole-window visual acceptance — **archived 2026-09-08** | 3 |
| 4a | [workspace-settings-menu-redesign](../../openspec/changes/archive/2026-09-08-workspace-settings-menu-redesign/proposal.md) | Grouped Settings popover, four explicit themes and read/write recovery; S01–S07 — **archived 2026-09-08** | 4 completed and synced |
| 4b | [workspace-keyboard-help-redesign](../../openspec/changes/archive/2026-09-08-workspace-keyboard-help-redesign/proposal.md) | Category/search shortcut reference, details, recovery and exact Keymap round trip; K01–K12 — **archived 2026-09-08** | 4a completed and synced |
| 5 | [workspace-operations-redesign](../../openspec/changes/archive/2026-09-09-workspace-operations-redesign/proposal.md) | Individual operation bands, active-first queue/history, core-backed transfer details and four-view acceptance — **archived 2026-09-09** | 4 completed and synced |
| 6 | [workspace-network-browser](../../openspec/changes/archive/2026-09-13-workspace-network-browser/proposal.md) | Compact Locations, typed Network/server tabs, bounded discovery/share browsing and session route migration — **archived 2026-09-13** | 5 completed and synced |
| 7 | [workspace-network-connections](../../openspec/changes/archive/2026-09-14-workspace-network-connections/proposal.md) | Stable saved IDs, shared connection attempts, unified editor, trust/sign-in and saved management — **archived 2026-09-14 (ADR-0113, ADR-0114); Linux native capture green 2026-09-14** | 6 completed and synced |
| 8 | [workspace-network-recovery](../../openspec/changes/archive/2026-09-19-workspace-network-recovery/proposal.md) | Retained unavailable remote tabs, prompt local restore, SFTP retry observation and truthful job recovery — **archived 2026-09-19 (ADR-0115)** | 7 completed and synced |
| 8a | [workspace-find-redesign](../../openspec/changes/archive/2026-09-30-workspace-find-redesign/proposal.md) | Tabbed Find workspace, everyday depth control, reusable criteria, scoped/excluded/content search, bounded result refinement/preview and Close results — **archived 2026-09-30 (ADR-0117, ADR-0118)** | 8 completed and synced |
| 8b | [workspace-favorites-navigation](../../openspec/changes/archive/2026-10-07-workspace-favorites-navigation/proposal.md) | Searchable Favorites & folders, visible GUI access, durable saved targets and explicit pane/tab navigation — **archived 2026-10-07 (ADR-0119, ADR-0120)** | 8a completed and synced (including network recovery) |
| 9 | [workspace-tui-redesign](../../openspec/changes/archive/2026-10-11-workspace-tui-redesign/proposal.md) | Modern terminal workspace, favorites picker, consistent task screens, Settings/Help and terminal visual/product acceptance — **archived 2026-10-11 (ADR-0121)** | 8b completed and synced |

Changes 0–9 are archived. Change 6 finished on September 13, 2026 (ADR-0112).
Change 7 archived 2026-09-14 (ADR-0113, ADR-0114). Change 8 archived 2026-09-19
(ADR-0115) with native evidence recorded the same day. Find (8a) archived 2026-09-30 (ADR-0117, ADR-0118) after review fixes and
user acceptance of the captured appearance and documented limits.
Predecessor contracts are synced. Route-safety regressions are in the archived
change.
Changes 6–9 (including 8a and 8b) completed their proposals, designs,
capability deltas, implementation tasks and acceptance in the table order.
The Settings/help pair follows shell directly and does not require the
operations/network chain; existing 5–8 dependencies remain unchanged. OpenSpec
artifact readiness does not waive these dependencies. Keep implementation
sequential because these changes share routes, API contracts, CSS and
main-window wiring. Read the dependency by slug under active changes or its
dated archive after it is completed.

## Favorites extension — planned September 10, 2026

[FAVORITES.md](FAVORITES.md) proposes replacing the Ctrl+D Hotlist dialog with a
searchable Favorites & folders picker, a labeled toolbar entrance and explicit
pane access. [FAVORITES-RESEARCH.md](FAVORITES-RESEARCH.md) compares official
documentation for Total Commander, Double Commander, Directory Opus, Explorer,
Finder, Dolphin and GNOME Files, alongside the current Quickthorn implementation.

The [interactive preview](favorites-preview.html) demonstrates search, pane/tab
targets, save/edit/remove/undo, quick keys and simulated recovery in Daylight and
Night. Evidence records browser
interaction checks, viewport captures and explicit simulation limits. These are
design artifacts, not native product acceptance or approved visual references.

The design includes stable saved identities, collision-safe management, direct
paths, session recents, open tabs, explicit pane/tab targets and durable remote
folder references. [workspace-favorites-navigation](../../openspec/changes/archive/2026-10-07-workspace-favorites-navigation/proposal.md)
is **order 8b, after desktop Find and network recovery, before TUI**. One change
owns the store migration, shared query/navigation service and desktop experience,
with [design](../../openspec/changes/archive/2026-10-07-workspace-favorites-navigation/design.md), six
capability deltas and [implementation tasks](../../openspec/changes/archive/2026-10-07-workspace-favorites-navigation/tasks.md).
Implementation and native evidence are tracked in the change's tasks and
evidence. Delegated production visual
acceptance, independent review and archive finished October 7: eleven CLI tests,
78 local and ten remote native checks; full non-soak Rust workspace/frontend
checks passed. Platform, timing variance and retained EPERM fixtures remain
explicit in the evidence. TUI depends on 8b and owns the terminal picker
presentation; 8b updates shared consumers without waiting for TUI. Preview images
remain proposed and do not supersede approved visual references.

The original planning e2e was `notApplicable`. Runtime implementation now has
real CLI/SFTP and Windows WebView2 product loops recorded in the evidence.

## Favorites follow-ons — planned September 29, 2026

The user settled the favorites naming, destination, suggestion and grouping
decisions and accepted a nine-change follow-on roadmap (F1–F9) in
[FAVORITES.md](FAVORITES.md#follow-on-roadmap). Each is a separate OpenSpec
change; implementation starts after 8b and 9 complete and sync, with any extra
dependency named in the roadmap. They do not change orders 0–9.

### Favorites quick access (F2)

[favorites-quick-access](../../openspec/changes/archive/2026-10-30-favorites-quick-access/proposal.md)
extends F1 with the Favorites split button, bounded saved-order quick menu,
saved-folder pane state and stable-ID workspace shortcuts. The body and Ctrl+D
keep the full picker; the chevron and unbound `hotlist.quick_menu` command open
the compact menu. Quick-key slots stay distinct from workspace chords. Bindings
persist in `keymap.toml`; `hotlist.toml` remains schema v2, and
[`hotlist.toml.example`](../../crates/quickthorn-core/hotlist.toml.example) needs no
schema change. See the [interaction contract](VISUAL-CONTRACT.md#favorites-quick-access-f2--interaction-contract),
[user guide](../../docs/user-guide.md#favorites--folders-desktop),
[CLI/keymap reference](../../docs/running-quickthorn.md#favorite-shortcuts) and
[migration guide](../../docs/tc-migration.md#directory-hotlist-quick-access).

**Status: complete, 29/29 tasks. Technical suites, formal four-step e2e and
independent technical review (no findings) verified; user visual acceptance
given 2026-10-30.** The Linux desktop receipt
records the successful default 20-test F1/F2/toolbar run. The
Windows proposal receipt
records 54 captures and 13 passing checks; the separate
final technical receipt
records 55 captures and 18 passing checks, including actual distinct bound
favorite destinations, unchanged other pane/store and Help mapping. Toolbar
body Enter/Space opens the captured-pane picker without workspace-command leakage
or cursor, selection, navigation or store changes.
Native coverage distinguishes
the assignment/confirmation/repair lifecycle, platform input and unit-level
held-intent evidence.

The successful Linux native TUI receipt
proves digit navigation, resize/Enter, shared-file Alt+Shift+H navigation and
CLI parity with nonempty logical recents. The new TUI menu/chord path has bounded
pending ownership; the pre-existing full picker's up-to-10-second synchronous
settle remains separate debt, not a whole-TUI nonblocking claim. Meta is
undeliverable at current terminal startup; no enhanced input protocol was added.
Linux desktop/window-manager interception varies and macOS runtime is absent;
the host audit has its own
narrow preview scope.

The original 54-image Windows gallery
remains the unanswered human visual-review target. The final 55-image technical gallery does
not replace that question. Both retain four matched Daylight/Night rest
comparisons with unchanged geometry and zero changed toolbar/Favorites pixels.
The 52rem/24rem narrow stages and DPR2 use renderer emulation; native Windows
minimum width is 900px and host scale was not changed. No F2 canonical goldens
exist; 80/120-cell TestBackend captures remain reviewed proposals. The
formal four-step loop
is GREEN. The current-binary 1,000-favorite observation
records p95 open 67.3ms and view update 39.4ms against proposed targets, not gates.
Technical suites and corrected frontend checks are verified. Independent
whole-session technical review is complete with no findings or implementation
blocker; its NOT READY verdict was solely for human visual approval (5.7), given
2026-10-30, and dependent completion (8.4), now done. Raw failures,
readiness corrections and exact executed bytes remain in the evidence. The change was
[archived](../../openspec/changes/archive/2026-10-30-favorites-quick-access/tasks.md)
on 2026-10-30 with [ADR-0125](../../docs/adr/0125-key-bindings-carry-validated-favorite-arguments.md).

## Desktop Find extension — updated September 9, 2026

Order 8a, [workspace-find-redesign](../../openspec/changes/archive/2026-09-30-workspace-find-redesign/proposal.md),
owns the complete Find upgrade. Keep it after network recovery (8) and before
Favorites (8b), then TUI (9); these refinements extend the existing change rather than adding another
phase. [FIND.md](FIND.md) defines behavior and [FIND-RESEARCH.md](FIND-RESEARCH.md)
records the competitor comparison and deferred capabilities.

The [interactive preview](find-preview.html) now has **Search**, **Advanced** and
**Saved searches** at the main dialog level. Search keeps file name, containing
text, search scope, **Maximum depth immediately after Search scope**, search
locations and file type on the left, beside results. Advanced and Saved use
full-width pages. Switching tabs preserves drafts and results; Search/Stop and
current status remain available in a shared footer. Depth retains Unlimited by
default and 0 for root entries only; it is not counted as an Advanced option.

The [implementation tasks](../../openspec/changes/archive/2026-09-30-workspace-find-redesign/tasks.md)
include multi-root scope, early exclusions, richer name/content/date/type
criteria, saved/recent searches, core-backed result refinement/sort/preview,
and honest skipped/partial coverage. The existing Close results restoration,
stop/hide/discard behavior and API/CLI proof remain in scope. TUI consumes shared
contracts after sync while retaining Escape-to-cancel. Indexing, duplicate
search, archive-member/document extraction and other specialized engines remain
deferred as recorded in the research; the preview does not promise those features.

The preview demonstrates F01–F15 with Daylight/Night, narrow layouts and enlarged
UI evidence.
Browser checks cover tab/state retention, off-page validation, depth placement
and behavior, criteria, saved searches and result actions. These are synthetic
design checks, not native product acceptance.

**Status, September 30, 2026:** 8a is complete, synced and archived. Core, API,
`quickthorn-cli`, desktop and TUI checks pass; four independently verified review defects
are fixed. The user accepted the captured appearance and documented departures/limits.
Native Windows evidence
and review receipts record the runs;
the Playwright find specs run on Linux only and macOS is not covered. ADR-0117 and
ADR-0118 record the lifecycle and shared-search decisions. Favorites (8b) can proceed.
Shipped on the way: desktop Escape, Close, **×** and a
repeated Alt+F7 now **hide** the dialog instead of cancelling the search (an intentional
TC deviation, recorded in [tc-migration](../../docs/tc-migration.md); the TUI still
cancels on Escape), and `find.close_results` (Commands, no default chord) returns a
results pane to its folder.

## TUI extension — September 8, 2026

The user requested a modern terminal frontend with the same level of quality
as the desktop, placed at the end of this redesign. Order 9,
[workspace-tui-redesign](../../openspec/changes/archive/2026-10-11-workspace-tui-redesign/proposal.md),
follows completed and synced Favorites (8b), transitively desktop Find (8a) and network recovery. [TUI.md](TUI.md) defines the
terminal design; [tui-preview.html](tui-preview.html) provides eight switchable
screen studies, four color treatments and wide/compact workspace variants.

The [implementation tasks](../../openspec/changes/archive/2026-10-11-workspace-tui-redesign/tasks.md)
cover terminal layout/themes, panes, dialogs, operations, find/view,
network/connections, Settings/Help, then real-terminal and visual acceptance.
The proposal inherits desktop colors and interaction quality, translating
them into terminal cells and portable keyboard controls. It consumes the
final contracts from orders 5–8b, including folder navigation; it does not reopen completed desktop work.

Implementation and acceptance completed, and the change was archived on
October 11, 2026 (ADR-0121). The preview remains synthetic design data;
the executed terminal acceptance record
documents runtime coverage and its limits. Planning e2e was `notApplicable`
because that earlier artifact phase changed no product behavior.

## Operations extension — September 8, 2026

The user requested a substantial queue redesign after reviewing the running
shell. [OPERATIONS.md](OPERATIONS.md) defines the follow-on, with
separate mockups for one operation,
two operations, the active queue,
and transfer details.

[workspace-operations-redesign](../../openspec/changes/archive/2026-09-09-workspace-operations-redesign/proposal.md)
is **archived 2026-09-09** (order 5). Archive (task 7.3) and
the final visual comparison rewrite (task 10.1) are complete. Its
[design](../../openspec/changes/archive/2026-09-09-workspace-operations-redesign/design.md) and
[tasks](../../openspec/changes/archive/2026-09-09-workspace-operations-redesign/tasks.md) cover
bounded core/API/CLI observation, compact single/two/many presentation and the
Active/History drawer, then the complete transfer dialog and product loops.
Both the queue and detailed inspection shipped. The completed shell tasks
remain completed; this follow-on replaced its aggregate-only multiple-job rule.

Live captures sit under
evidence/workspace-operations-redesign.
`comparison.md` records the final recapture and accepted corrections. Original
approved shell/settings/pane images remain intact. The four mockups stay
proposal-level visual targets, not replacements for those approved references.

## Networking extension — September 8, 2026

[NETWORKING.md](NETWORKING.md) reviews the current code and four supplied network
screenshots, then proposes a compact Locations switcher, a typed Network pane
route, one connection editor and local recovery states. Its 22 concept states
cover browsing, setup, authentication/trust, OS handoff, connected/interrupted
panes, saved records and failure states.

Three implementation changes now track this design. Each includes core/API/CLI,
desktop behavior, migration where needed, and its own product/visual acceptance:

| Change | Implementation tasks | Mockup ownership |
| --- | --- | --- |
| 6 — Network browser | [24 tasks](../../openspec/changes/archive/2026-09-13-workspace-network-browser/tasks.md) | N01–N05, N17, N19, N22 |
| 7 — Connection setup and management | [28 tasks](../../openspec/changes/archive/2026-09-14-workspace-network-connections/tasks.md) | N06–N12, N15–N16, N18, N20–N21; integrates N19 |
| 8 — Remote recovery | [27 tasks](../../openspec/changes/archive/2026-09-19-workspace-network-recovery/tasks.md) | N13–N14 and recovery variants; final N01–N22 walkthrough |

Browser first establishes typed routes and bounded navigation while keeping the
current setup path reachable. Connections then replaces setup and adds stable
records and shared attempts. Recovery consumes both and the operations detail
contract. This split keeps each change independently verifiable without splitting
core logic from its user-facing result. Native SFTP and OS-assisted SMB remain.

Artifacts are complete. Browser implementation (core/API/CLI/desktop) archived
2026-09-13 as [2026-09-13-workspace-network-browser](../../openspec/changes/archive/2026-09-13-workspace-network-browser/). Linux native
N01–N05/N17/N19/N22 capture and e2e (task 6.2) ran green (11 passed, 0 failed,
captured 2026-09-13T14:15:52.425Z). Accepted goldens are N01, N17, N19, and N22
only; N02–N05 and scoped variants stay diagnostic. Windows/macOS runtime is not
claimed. Connections (order 7) is implementation complete in core/API/CLI/desktop/
TUI with its CLI product loop and desktop native spec landed; its Linux native
capture ran green on 2026-09-14 (3 passed, 0 failed; 26 captures at 1280×800 and
1024×768 in Daylight/Night plus Dark/System for the editor) and is recorded under
evidence/workspace-network-connections.
No golden is accepted: the mockups remain proposed references, and the eight
states the native bridge cannot drive are recorded with their headless coverage.
Recovery (order 8) is implemented with native evidence recorded 2026-09-19 under
evidence/workspace-network-recovery
(Linux WebKitGTK, 4 passed, 18 captures, **no golden accepted**; N13 / Waiting
band / denied-folder are native limits covered by CLI/core). ADR-0115 accepted; archived 2026-09-19.
The 22 images remain
proposed references awaiting visual review and do not replace the original
approved shell/settings targets. No existing task is reopened or marked complete.

## Visual authority

- Settings menu/Keyboard Help follow-on: [design and behavior](SETTINGS-HELP.md),
  [screen walkthrough](SETTINGS-HELP-MOCKUPS.md), and [exact image prompts](settings-help-prompts.json).
  Proposed only; this design pass does not change existing implementation status
  or the approval of the three original references.
- [Daylight workspace](daylight-workspace.png): light surfaces, blue folders, full filenames, cobalt selected rows, brass cursor, tabs/path/filter/columns/footer, toolbar and bottom bars.
- [Night workspace](night-workspace.png): matching composition in ink/slate, bright text, colored icons and the same selection/cursor distinction.
- [Appearance settings](appearance-settings.png): centered dialog, sidebar and search, three main theme previews, compact density/icon controls, sample listing and Done footer.
- Earlier statements that these images are merely exploratory or not layout specifications are superseded by this approval. Generated factual mistakes and omitted existing controls are governed only by the enumerated corrections in the visual contract.
- Other unapproved design directories are not substitutes for these references.

## Scope decisions

Settings search is included in change 2; it is no longer optional for this delivery. Keymap, Tools and General receive the same visual language and retain their current editing behavior. No new backend settings-search API is required: search indexes existing setting labels and descriptions, not private values.

Keep the main three theme tiles as pictured; retain neutral Dark behind an accessible additional-themes disclosure. Display Daylight for the existing `light` ID and Night Quickthorn for `night-quickthorn`; preserve System behavior and the user's saved default. Do not add a redundant theme ID or change the default without a separate request.

The panes show full filenames plus Ext as pictured, changing the current basename-only display rule. All authoritative names, commands and extension sorting remain unchanged. Folder and file icons use the existing system provider and bounded fallback path, with source/size/color treatment measured and documented.

The main toolbar carries navigation, Locations, New folder, Quick view, Find files and Settings. The bottom bar carries View, Edit, Copy, Move, New folder, Delete, Terminal and Commands. Find and the overlay menu relocate into the toolbar; F8, Delete, Alt+F7 and all other working chords remain intact. Labels use short presentation names with full live-registry titles in tooltips/accessibility and live binding keys.

Global Undo stays in the activity row, even though it is absent from the images. Existing refresh, location, queue, recovery, clipboard, drag/drop, remote-provider and safety affordances must stay reachable.

## First implementation milestone

Before bulk layout work, measure the image coordinate system, key region bounds, text baselines, colors and control sizes. Produce a real-rendered row/control proof using the existing desktop harness and establish a single documented mapping between reference pixels, CSS pixels and device scale.

The measurement proof found inconsistent source row pitches. The user approved a 1:1 reference/CSS mapping and 27/33/39px compact/default/comfortable rows, normalized across both panes and the live sample. They also approved the minimum darker-brass text and cursor-outline changes needed for contrast. Apply those recorded corrections; other visible departures still require a measured explanation and user decision.

## Verification throughout

Each change adds behavior/regression tests for its scope and runs the narrow existing suites. New behavior must pass through the real desktop entry point; core-owned behavior must also be demonstrated through quickthorn-cli, using existing harnesses and asserting stored state or file outcomes.

Capture both reference themes, Settings in context, active/inactive cursor and selection combinations, and adapted 1280×800 / 1024×768 windows. Validate 25/50/75 percent splits, all theme/density/icon combinations, high DPI, keyboard navigation and reduced motion. Targeted native checks must distinguish Linux runtime proof from unavailable Windows/macOS runtime proof.

Functional tests, geometry/contrast checks, screenshot evidence and a visual comparison must all pass. Never regenerate reference images, loosen thresholds, or bless the first implementation screenshot to hide a mismatch. Establish regression goldens only after fidelity acceptance.

## Cross-cutting impact

Foundation updates the identity requirements and TUI truecolor mapping while preserving terminal layout/fallbacks. Settings and pane changes consume the icon-size work rather than defining it again. Toolbar/shortcut changes revise presentation requirements and preserve the command gateway, live registry and core keymap.

Each change updates its own capability specs, affected tests and user/developer docs. Pure presentation needs no API version change. If implementation reveals a required API/setting change, update core, CLI, desktop, TUI, snapshots and examples together before calling that task done.

An ADR accompanying the foundation implementation will amend ADR-0072's palette and icon policy, applying the user-approved 27/33/39px density correction and retaining its motion constraints. Do not allocate an ADR number in this plan; choose the next available number when the decision lands.

## Completion and handoff

For every change: finish unchecked tasks, run scoped checks, record the actual e2e outcome (not a planned pass), review the result, fix findings, commit, then archive with the repository's ADR judgment. Archive links must be updated or resolved after each dependency closes.

The final shell change must produce the three matching app-owned views plus a region comparison report and a list of any still-unresolved visual differences. Material visual drift means unfinished work. User review is of the completed, concrete result, not a request to approve an unspecified direction again.

This planning turn changes documentation and OpenSpec artifacts only. It does not implement or archive these changes.

## Measurement resolution — September 6, 2026

The first milestone measured inconsistent row pitches and produced real 22/33px
spacing proofs. The user chose 27/33/39px density, normalizing both panes and the
live sample, and approved the minimum brass contrast correction. The binding
contract records both decisions. These supersede the earlier hold on changing
18/22/26px; theme/density IDs, icon-size choices, and other visual requirements
remain unchanged.

## Settings menu and Keyboard Help extension — September 8, 2026

The supplied screenshots motivate [SETTINGS-HELP.md](SETTINGS-HELP.md): a wider,
anchored Settings popover with explicit themes, and a readable shortcut reference
with category navigation, search, unassigned filtering and details on demand.
[SETTINGS-HELP-MOCKUPS.md](SETTINGS-HELP-MOCKUPS.md) links the individual images,
including save/load recovery, Night and narrow-window states.

This is a design-only follow-on to shell/settings, independently implementable
without the pending network/operations extensions. The new menu deliberately
replaces its current theme-cycle row; the command itself remains available.
Help keeps the complete live registry and adds a contextual Keymap handoff.
Two OpenSpec changes now carry the complete implementation artifacts:

| Change | Tasks | Mockups |
| --- | --- | --- |
| [Settings menu](../../openspec/changes/archive/2026-09-08-workspace-settings-menu-redesign/proposal.md) | [17 tasks](../../openspec/changes/archive/2026-09-08-workspace-settings-menu-redesign/tasks.md) | S01–S07 |
| [Keyboard Help](../../openspec/changes/archive/2026-09-08-workspace-keyboard-help-redesign/proposal.md) | [21 tasks](../../openspec/changes/archive/2026-09-08-workspace-keyboard-help-redesign/tasks.md) | K01–K12 |

Implement the menu after shell completion/sync, then Help after menu completion/sync.
Their deltas explicitly amend the old roster, default ID/category columns, Unbound
copy and pane-only focus restoration. Shell, 4a and 4b are all archived.
Artifact readiness is not visual approval or permission to skip
dependencies.

- [x] Inspect supplied screenshots and current toolbar, Help and settings code.
- [x] Define scope, states, category mapping, keyboard behavior and persistence.
- [x] Generate individual proposed mockups and preserve exact prompts/provenance.
- [ ] Obtain visual approval of this extension; original approval does not extend automatically.
- [x] Create and strictly validate both implementation OpenSpec changes from the delivery checklist.
- [x] Implement the Settings popover (4a) with S01–S07 composition, theme persistence/recovery and product-loop proof.
- [x] Implement Keyboard Help (4b): fixed category navigation, intersecting
  search/unassigned filters, per-row details, loading/failure/empty recovery and
  the one shell-owned Help → Keymap → Help context. Live captures and measured
  geometry/contrast are in
  evidence/workspace-keyboard-help-redesign;
  K06–K08 and the missing-Keymap-target state are recorded there as runtime
  limits covered by unit tests, not as passes.

Design-pass e2e: notApplicable — only design documents and generated images change.
