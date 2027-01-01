# Binding visual acceptance contract

## Authority and immutable inputs

The user approved these visuals on September 6, 2026 and requested an exact visual match. The files below remain immutable acceptance inputs. Their original raster size is 1536×1024.

| View | File | SHA-256 |
| --- | --- | --- |
| Daylight main window | daylight-workspace.png | 8c3d8760c257ec6b1be755af45269ef66f7f4779b5d8c2771914b2afe7ce989d |
| Night main window | night-workspace.png | 09920a2a39b9e607f4b1d24bb83f3e6d08c0141102d44ac3456de182f2bf1931 |
| Appearance in context | appearance-settings.png | 919aaee04b9f2e92c20b914415c31818f2c667242d8891736778ddf4c4681f46 |

The approved composition, surface hierarchy, palette, typography character, file/icon proportions, selection/cursor distinction and control arrangement are binding. A visually different “inspired by” implementation fails even when it passes functional tests. Original image-generation prompts do not override the pixels the user saw.

## Measurement before implementation

The September 8 [operations extension](OPERATIONS.md) and its four mockups
are the visual targets for the operations band, queue drawer and transfer
dialog. Implementation has landed; live captures are under
evidence/workspace-operations-redesign.
The diagnostic `comparison.md` there is stale — task 10.1 rewrites it. Do not
overwrite the three original approved images or relax acceptance for unrelated
shell, pane or Settings regions. Compare single, two, many and detail states
independently, including active-first ordering, per-job tracks and controls,
unknown progress and narrow windows.

The foundation change must create `reference-manifest.json` beside this file before bulk UI work. Record image hashes, reference-to-client crop, uniform pixel/CSS scale and DPR, renderer/OS/font/icon-theme versions, color samples from flat interiors, typography metrics and measured bounds for each region below. Record all coordinates in a named coordinate system.

| View | Regions measured and reviewed separately |
| --- | --- |
| Workspace | Toolbar; left/right tabs; path/filter strips; column headers; ordinary, selected and cursor rows; pane footers; splitter; activity strip; shortcut bar |
| Settings | Dialog bounds/backdrop; sidebar/search/nav; heading/copy; theme tiles; density and icon groups; sample listing; footer/Done |

Capture reference and render at matching dimensions and compare crops side by side, with an overlay and difference image. Do not stretch either image non-uniformly, alter zoom per region, mask entire content regions, or compare only a full-page thumbnail.

Measure key edges/baselines to within one CSS pixel after the documented scale mapping; larger differences require correction or a recorded user decision. Record computed colors against sampled reference interiors; text/edge antialiasing is not a license to change type size, weight, line height or surface values. Exact numeric color tolerances must be calibrated from repeated captures of an unchanged render before comparison, not chosen after seeing the redesign's errors.

The image rows cannot automatically be equated to CSS pixels. Preserve 18/22/26px until measurement proves a consistent mapping. If the approved geometry conflicts with density or accessibility, stop only the affected implementation and present the measured conflict with rendered alternatives. No silent density/default change or unapproved visual relaxation is allowed.

## Enumerated corrections and platform boundaries

These corrections preserve product truth from the written proposal; each must be shown in the comparison report. They are not blanket exclusions from visual review.

1. Generated file counts, timestamps, sizes and progress arithmetic use deterministic, internally consistent fixture values. Name displays full filenames and Ext remains separate as pictured.
2. Capacity appears once per pane, in the footer. Remove duplicate header capacity and duplicate free-space text; retain real pending/unavailable states.
3. Appearance helper copy states “Changes apply immediately; use this sample to compare readability.” Persistence feedback must be truthful.
4. Keep the reference's three principal theme tiles; expose the omitted neutral Dark choice in a labeled additional-themes disclosure. Do not delete saved theme support. **Superseded** by “Appearance choices correction” below: all four themes are tiles.
5. Keep global Undo in the activity row and refresh access in pane chrome/menu. Integrate them with the same sizing and icon language; these are required omitted controls, not new decoration.
6. Show live shortcut bindings and truthful labels. A bound bare function key wins the cap (UX-20, 2026-11-21: the pictured `Delete Delete` cell reads `F8 Delete`, as in Total Commander); retain F8, Delete and all registry commands. No painted keys that disagree with core.
7. Native window decorations and their OS controls remain native. Compare the app-owned client area; omit the external concept caption. Never ship an image as the UI or fake OS titlebar buttons to mimic the artwork.
8. System file-type artwork can differ by host. Pin the real reference capture's icon theme and record it; retain the live resolver and fallback elsewhere. Compare icon box, scale, alignment and color distribution, and disclose any visibly different glyph. A monochrome fallback screenshot cannot stand in for the colorful canonical view.

Any further visible departure needs a concrete explanation and user agreement. Dynamic labels may be narrowly masked in subsequent regression comparisons, with mask rectangles recorded. Structural edges, selection/cursor states, whole icon columns, entire tables and missing controls must not be masked.


## User toolbar correction — September 29, 2026

The user found the toolbar's **New folder** duplicated F7 New folder in the
shortcut bar and asked for the hotlist in its place, named **Favorites** as in
the workspace-favorites-navigation plan. The toolbar now draws Locations,
Favorites, Quick view, Find files and Settings: same slot, same
labelled-button treatment (Phosphor `star`, word, chevron), dispatching
`hotlist.go`, which opens the existing picker (now titled Favorites) for the
active pane. The F2 split interaction below preserves this action on the body.
New folder stays on F7 and in the folder context menu.

This supersedes the reference's toolbar label, not its geometry; the
composition check in `e2e/visual-shell-redesign.spec.ts` cites it. The shorter
word lowers the toolbar's minimum content width
(`toolbarWidthAdaptation.source.test.ts`); the breakpoints did not move.

## Favorites quick access (F2) — interaction contract

The approved [F2 change](../../openspec/changes/archive/2026-10-30-favorites-quick-access/proposal.md)
adds interactions to the existing Favorites entrance. This section records the
required states and current source design; it does not accept a capture or
replace the immutable inputs above. Current native runtime and capture evidence
is linked below. Technical suites and the formal four-step loop are verified. Independent whole-session technical review is complete with no findings; the user accepted the 54-image gallery (5.7) on 2026-10-30, completing the change (29/29 tasks). Existing F1 evidence
retains its own scope; F2 proposals and TestBackend cell captures are not
canonical goldens.

| State | Contract |
| --- | --- |
| Toolbar at rest | Two adjacent native buttons in a Favorites group: star/word body and caret button. Preserve pre-F2 glyph positions, total width and toolbar geometry in Daylight/Night; no divider or rest-layout shift. |
| Body hover / focus / expanded | Only the body gains its own state paint. Click, Enter or Space opens the full picker for the pane active at invocation; hints use argument-free `hotlist.go` bindings. |
| Chevron hover / focus / expanded | Only the chevron gains its own state paint. Named Favorites menu, menu popup semantics and expanded/control state; at least 24×24 CSS-pixel hit target. Enter/Space/Down opens at the first item; Up opens at the last. |
| Narrow toolbar | The Favorites caret stays visible and operable at the 24rem chevron-hiding stage; other decorative carets follow the existing adaptation. No wrapping, overflow or breakpoint change. |
| Quick menu | Anchor below the chevron, or active pane header for command invocation; clamp to viewport, 16–28rem width and internal vertical scrolling. Named groups/separators; single-line label, secondary path, slot and live favorite chord, with full accessible target description. |
| Menu keyboard / dismissal | Arrows wrap; Home/End move; Enter/Space activates. Digits 1–9 resolve the complete stable slot map beyond the visible cap. Letters focus only. Escape returns to invoker; Tab continues normal order; outside press dismisses without click-through. No workspace chord leaks. |
| Saved pane entrance | Filled star and first matching favorite label, ellipsis at 12rem. At the 30rem pane-container threshold the label hides while the accessible name retains it. The entrance always opens that pane's picker, without saving/removing or adding a focus stop. Unavailable never claims unsaved/saved. |
| Shortcut capture | Saved favorites only; one chord, Escape disarms. Show desktop/terminal displacement, shorter-prefix, scoped-slot and host-advisory audit before explicit Confirm shortcut. Writes are immediate in the keymap, independent of the favorite draft. |

The quick-menu view preserves core's Ungrouped-then-groups saved order and
typed-target dedupe, with at most 12 favorite rows and five eligible recents.
More… opens All with an empty query for the same captured pane. Empty and
unavailable states remain distinct. Background updates do not move rows under
the pointer; disappeared favorites retain a typed inline refusal.

The 54-capture Windows proposal
shows both themes, separate hover/focus/expanded halves, saved/narrow entrances,
grouped and Recent sections, and empty/large/unavailable states. Its four matched
rest comparisons retain exact geometry and zero changed toolbar/Favorites
pixels. The 52rem/24rem stages and DPR2 are WebView2 renderer emulation; native
minimum width is 900px and host scale was not changed. The separate
final 55-capture technical gallery
records 18 passing checks, including real Windows Ctrl+F/Alt+Shift+H destination
navigation, Help mapping, and toolbar-body Enter/Space opening the captured-pane
picker with unchanged workspace/store and no workspace-command leakage.
The original proposal remains the unanswered human review target. Final settled
captures follow the independently approved readiness barriers. Preserved
transient picker overflow and cache-publication races are documented in the
evidence;
these captures do not claim every intermediate frame fit.

The current Linux native receipt
records 20 passing F1/F2/toolbar tests. Bound favorite commands consume their
actual folder-open receipt before success; late completion respects newer
overlay focus, typed repair opens the existing manager at the exact ID, and a
missing ID does not open a picker. Saved entrance click/Enter/Space opens the
ordinary same-pane picker with normal selection and unchanged store bytes.
Native coverage distinguishes
each platform and the unit-level held-intent checks. Native TUI evidence retains
its separate scope; terminal cell captures remain proposals. Current terminal
startup does not deliver Meta; Linux window-manager interception varies and
macOS runtime is unavailable.
See [F2 status](PLAN.md#favorites-quick-access-f2) and the scoped
host shortcut audit.


## User type-size correction — September 8, 2026

The user compared the shipped product against
[`daylight-workspace.png`](daylight-workspace.png) and judged the pane tabs and
the bottom shortcut bar too large. They chose to shrink the shared chrome type
step rather than split the chrome into two sizes.

`--text-chrome` therefore goes from 16px to 14px, and every role that reads it
moves together: pane tabs, listing column headers, the shortcut bar, the
activity strip and the toolbar. Two consequences are deliberate and must not be
reported as drift:

1. **Chrome now reads one step BELOW the listing** (14px against `--text-base`
   15px), inverting what the reference draws. Compact chrome, readable content.
2. **`--text-chrome` is no longer a distinct step** — at 14px it equals
   `--text-sm`. It is kept as a named role so the five selectors that use it
   stay legible and can move together again later, but it is excluded from the
   strict-ordering assertion in `refreshPresentation.test.ts` and its four
   fitted reference samples (tab label, fn-bar label, column header, activity
   line) are removed from that file's measurement table rather than restated at
   a size that does not reproduce their measured ink.

The shortcut bar's height comes down with the type, 45px to 36px, keeping the
cells' padding proportion.

This is a decision, not a measurement, and it supersedes the reference for these
regions. The comparison report records it as the `chrome:type-step` correction
(`e2e/helpers/foundationCompare.ts` `DISCLOSED_CONTRACT_CORRECTIONS`) — a
recorded departure, not a failing region. It does not license any other type or
spacing change: every other step in the scale still has to argue with the
measurement that fitted it.


## User type-hierarchy correction — September 8, 2026

A second review the same day found the shell's type hierarchy inverted. Measured
from the shipped stylesheet:

| surface | was | token |
| --- | --- | --- |
| file names (the content) | 13px | `--text-xs` |
| toolbar, tabs, column headers, shortcut bar, activity strip | 14px | `--text-chrome` |
| pane footer (`38 items`, `3.9 TB free of 7.2 TB`) | 15px | `--text-base` |

The listing was the smallest text in the application and a status line was the
largest — larger than the filenames it counts. The reference fits both the row
name and the pane footer at 15px, so the inversion came from the listing
shipping two steps below its fitted size, not from the footer being wrong. The
user chose to resolve it **downward**, keeping the direction of the earlier
chrome correction rather than enlarging the listing:

1. Pane footer 15px → 13px, the listing's own size.
2. Listing column header 14px → 13px. It labels the column; weight and the sort
   caret carry its role instead of size.
3. Toolbar labels 14px → 13px.

The pane-footer sample leaves `refreshPresentation.test.ts`'s fitted table for
the same reason the four chrome samples did: 13px does not reproduce the
measured 163×11 ink box, and restating the row at 13px would claim a
measurement that is false. What replaces it is a relationship assertion — no
surface that describes or acts on the listing may read larger than the listing.

Deliberately **out** of this correction: the tab strip, shortcut bar and
activity strip stay on the 14px chrome step, and the listing keeps its 13px and
its 27px row height. A future change that lowers them is a new decision, not an
extension of this one.

Several band heights came down with the type, for reasons of their own:

- **Tab strip 36px → 32px.** Its height was set by the new-tab `+` button at
  28px — not by a tab — which made the strip taller than the 32px toolbar above
  it for a control that draws one 14px glyph. The button is 24px now and the
  tabs stretch into what it leaves.
- **Idle activity strip 33px → 25px (superseded September 13).** Halved vertical padding while the queue
  is idle, Undo included. Recorded as 26px when the decision was taken and
  corrected to 25px after measurement: the idle Undo box is 24px and
  `.activity-row` carries a 1px `border-top`, so 26 was never reachable as the
  rule is written. The measured value is in
  `evidence/workspace-shell-redesign/regions.json`
  (`geometry[activity].liveHeight`) and holds at all nine density × icon-size
  pairs in `supplemental.json`. The working strip keeps its full band, so the track,
  byte counts and addressed controls lose nothing. Undo is 36×24 in the idle
  band — exactly WCAG 2.2 SC 2.5.8's minimum target and not below it. A first
  attempt left Undo out of the rule on the argument that a control this
  consequential should not sit on the floor; that left the band at 33px while
  this document already claimed 26px, because Undo's 8+16+8 box was the floor.
  The user chose the smaller Undo on 2026-09-08 once the trade was measured.
  On 2026-09-13 the user requested a roomier bar and clearer feedback. The
  current idle band is 39px: 30px controls, 4px padding above and below, and
  the 1px top border. History and Undo share a baseline and a 12px right inset;
  retained errors offer an addressed Review action. History opens History
  directly when idle. The prior 25px captures remain historical evidence.
- **Toolbar band 58px → 32px.** The largest single-band departure in the
  change, and the last one without an approved number: the toolbar was rebuilt
  here and its height fell out of its padding and content rather than being
  chosen. Measured against the other accepted compactions it is consistent —
  the path-filter strip and the listing column header were accepted at similar
  proportions under the pane redesign — and it is what every screenshot in this
  review has shown. Approved at 32px by the user on 2026-09-08 so the region
  comparison cites it rather than leaving it unaccounted.
- **Pane footer 36px → 26px**, on a follow-up request the same day. Once its
  type came down, the reference's measured 36px band was nearly three times its
  own text height. 26px matches the status bar, which is the same kind of line.
  It stays a *fixed* height — that is what stops a long capacity string or a
  wrapped summary from growing the band and shifting the listing above it — and
  the guard that used to pin the literal 36px now asserts the flex basis and
  the declared height agree, so the number can move without the guard going
  stale.
- **Capacity copy off its own step.** `.panel__capacity` was fitted at 14px
  (`128 GB free of 512 GB`, ink 142×11, residual 1.1) and now inherits the
  footer's size. It shares one line with the item count; a step between the two
  halves of a single status line reads as a mistake, and it was the last thing
  in the footer still larger than the filenames above it. Its row leaves the
  fitted table for the same reason the pane-footer row did.

Recorded here because the region comparison must cite these rather than report
them as drift.

## User-approved measurement corrections — September 6, 2026

After reviewing measured row-pitch conflicts and real 22/33px spacing proofs, the
user selected: “Use the proposal’s larger spacing: 27/33/39px densities; normalize
both panes and the live sample.” Compact/default/comfortable therefore become
27/33/39 CSS pixels. The three stored density IDs remain unchanged. Use one
reference pixel per CSS pixel for the reference frame, and normalize the
generated images' differing pane and preview row pitches to this shared grid.
This decision supersedes the earlier requirement to retain 18/22/26px in these
redesign artifacts; it does not authorize other layout departures or changes to
the independent icon-size setting.

The user also answered “YES” to: “May I use a darker brass shade for that text
and adjust cursor outlines only as needed to meet their 3:1 requirement?”
Daylight active-pane text may use the smallest darker-brass correction needed
to reach 4.5:1, and cursor outlines may be adjusted only as needed for 3:1.
Record final values and contrast calculations; preserve the other reference
colors and all unmodified visual requirements.

## Pane-redesign density correction — September 7, 2026 (evening)

After the pane chrome landed, the user compared the live product to the
workspace mockup and judged default icons, listing type and row pitch all too
large. Compact/default/comfortable therefore become 22/27/33 CSS pixels — one
step denser than the September 6 grid, same three stored density IDs. Default
listing icons are 16px (small 14 / large 20). Path-strip glyphs use a separate
14px `--chrome-icon`, so the listing icon-size axis cannot inflate breadcrumbs.
Per-pane filter is a magnifier that expands a field under the path strip rather
than a permanent 12rem input on the breadcrumb line. Network location identity
is the first breadcrumb (provider glyph + location nickname), not a separate
chip. Capacity stays in the footer only.

This supersedes the September 6 27/33/39 live defaults for the pane redesign
without replacing the approved reference images or the 1:1 mapping.

## User sign-off on the further contrast corrections — September 7, 2026

Implementing the September 6 approval surfaced three more roles whose reference
measurements sit just under the 4.5:1 text floor the existing gate enforces:
Daylight `--danger` (measured 4.47:1), Night `--danger` (4.26:1) and Night
`--action` (4.44:1). Each shipped value is the smallest OKLCH lightness step
that clears the floor, so the visible shift is 1-6/255 per channel. The user
was shown the measured-vs-shipped table and signed off on keeping the
corrections rather than shipping under-floor text with a relaxed gate. These
three now stand alongside the September 6 brass corrections as approved,
enumerated corrections; the shipped values and ratios are recorded in
`reference-manifest.json` `approvedContrastCorrection.finalColors` and in
`evidence/workspace-visual-foundation/comparison.md`. No other reference colour
is altered.

## Appearance choices correction — December 31, 2026

Approved in the `appearance-customization` change
(`openspec/changes/archive/2026-12-31-appearance-customization/design.md`, ADR-0227):

- Appearance shows four theme tiles in one group: Daylight, Dark, Night
  Quickthorn and System. The “More themes” disclosure is gone.
- Each theme also has a Soft palette, chosen by Background, and a choice of
  accent colors. Soft frames the file list with darker strips and brings dialogs
  forward with lighter panels. Daylight pairs sand with deep blue-green.
  Dark uses an evergreen list without visible row dividers, gold folder names
  and a warm gray page. File color rules and selection take priority.
  Night Quickthorn uses a plum list, indigo page and violet selection.
  Only the active pane's current tab has a sky blue fill.
  In Quick View and the full viewer, `--surface-content` matches the listing's
  lightness. Daylight Soft keeps the sand page and uses frame colors for the
  preview and function-key bars.
  Selected file icons follow the row text. Use `--action-fill` and
  `--action-fill-hover` for primary buttons, with a small change on hover.
  The Standard palettes with the Brass accent keep their approved values
  and remain the basis for image comparisons.
- One Standard value changes: Dark has a stronger inactive pane cursor outline
  (3:1 or better), and its contrast exemption is removed.
- Row, icon and folder tree settings sit in a closed group, Rows, icons and
  more.

## Network proposal scope — September 8, 2026

The [network design](NETWORKING.md) and its N01–N22 states
are additional proposed surfaces. They do not change the approval status of the
original Daylight/Night/Appearance images, the latest pane density corrections,
or completed shell/settings acceptance. Preserve existing shell geometry,
icon-only pane search, one capacity footer and independent selection/cursor
states despite incidental generated background differences.

Network acceptance, after design approval, must cover empty/partial discovery,
share errors, protocol validation, sign-in, first/changed host identity, OS
handoff, save failure after successful connection, several mounts, busy
disconnect and retained unavailable routes. Runtime state and written safety
rules override generated labels and decorative progress. No generated image
demonstrates working protocol support, accessibility or native integration.

## Deterministic evidence

Extend the existing Playwright/Tauri WebKitGTK harness, using isolated fixture files and real commands. Pin sort, paths, locale/timezone, timestamps, theme, density, icon size, pane split, focus/selection, font environment and output scale. Use fixture data representing the supplied project/backup listings rather than arbitrary three-file smoke data.

Do not freeze a percentage by overriding DOM text or shipping fake job state. Use the existing test facilities to hold a real operation at a deterministic state, or explicitly show idle plus a separate real-job capture with narrow dynamic text treatment. If the existing harness cannot drive a required surface, report the precise missing infrastructure and cost before adding it, per AGENTS.md.

Each capture records commit, binary path/build, fixture version, CSS viewport, raster size, device scale, OS/webview/font/icon environment, theme/density/icon selection, relevant state and screenshot paths. Verify the selected binary contains the current built frontend, not a stale asset bundle.

Write evidence under `design/workspace-refresh/evidence/<change>/`: captures, region crops, overlay/difference images, geometry/contrast results and `comparison.md` naming every discrepancy, resolution and approved correction. These are planned outputs, not evidence delivered by this planning change.

## Acceptance matrix

Canonical views: Daylight workspace, Night workspace and Appearance in Daylight at the measured reference frame. Also capture Appearance in Night, the neutral Dark option and System resolving to each OS preference.

Adaptation: 1280×800 (current default) and 1024×768 client viewports; 25/50/75 percent splits; 1× and 2× output scale where the native harness supports them. Check every density/icon-size combination for row geometry and every theme for contrast/state distinction. Keep both panes usable without document-level horizontal overflow. These adaptations preserve the approved hierarchy, not a stretched screenshot.

States: active/inactive pane × cursor present/absent × selected/unselected, including cursor on a selected row; hover and keyboard focus; zero/many/long-named files; remote locations; loading/stalled/cancelled/failed listings; settings pending/refused write and search no-results; idle/single/multiple/paused/conflicted/recovered/failed/indeterminate jobs; fn bar shown/hidden.

Text contrast must meet 4.5:1 and large text/non-text state indicators 3:1 through the existing gates, without enlarging legacy exemptions. Rows remain unanimated, icon enrichment remains bounded, and chrome respects existing motion tokens and reduced motion.

## Pass/fail and regression baselines

Every named region must match the approved reference within measured tolerances and enumerated corrections. No missing region, different layout, materially different palette/type/icon treatment or collapsed cursor/selection distinction is acceptable. An average image similarity score cannot override a failing region.

The implementation review must read the actual comparison captures and record a verdict for each region. Passing code tests, a clean detector, or a text claim that it “looks close” is insufficient.

After the matching live render is accepted, record its deterministic screenshots as regression goldens, with provenance back to these image hashes. Goldens govern future regressions; they never replace the original reference during this redesign. A failed comparison is fixed in code, not by moving the baseline. Do not claim pixel-identical rendering across operating systems, native decorations, fonts or icon themes that were not tested.
