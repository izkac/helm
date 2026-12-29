# Settings menu and Keyboard Help redesign

September 8, 2026. **Proposed extension; design and mockups only.**
The [screen walkthrough](SETTINGS-HELP-MOCKUPS.md) contains one image per defined
state. These do not replace the three approved workspace/settings references or
constitute runtime evidence. Appearance, Keymap, Tools and General keep their
existing settings screens and persistence contracts.

## Problem and direction

The supplied Settings screenshot shows three small, equally weighted text rows.
“Cycle Theme” changes appearance without showing the destination or current
choice. Keyboard Help exposes command IDs and repeats category names on every
row; the user must scan a long inventory before finding a useful shortcut.

Inherit the approved workspace identity. Use a compact anchored Settings
popover and a searchable Keyboard Help reference with category navigation.
Action names and shortcuts lead; technical identifiers sit behind a disclosure.
This is an Operate surface: find a setting, learn a shortcut, return to files.
The defining interaction is searching a familiar action, then opening its exact
Keymap entry when the user wants to customize it.

## Settings popover

Keep the labelled Settings trigger at the right of the toolbar, including its
narrow layout. The popover opens immediately below it, right aligned with a
12px minimum viewport inset. Target width is 350 CSS px, clamped to available
width; cap height to the viewport and scroll within the panel when necessary.
Use 36–40px action rows, aligned 16px icons, neutral text and one divider.
No workspace dimming for this nonmodal surface.

Place **Open Settings** and **Keyboard Help** first, routed through the existing
shared overlay helper. Show a Theme group with four explicit choices: Daylight
(`light`), Night Quickthorn (`night-quickthorn`), System (`system`), and Dark (`dark`). System
means follow the device, not a fifth palette. Finish with **More appearance
settings**, opening the existing Appearance section. Use the live command titles
and bindings for command actions; omit the shortcut column when unassigned.

Use a labelled nonmodal popover with buttons and a single-select theme group,
not `role=menu` around arbitrary form controls. Enter/Space or ArrowDown on the
trigger opens it; initial focus goes to Open Settings. Tab traverses actions and
the theme group; arrow keys move the highlighted theme without saving; Enter or
Space commits. Keep focus independent of the checked selection. Escape closes
and restores the trigger; outside click dismisses and lets the clicked target
receive focus. Tab leaving the popover dismisses without trapping or stealing
focus. An overlay action closes the popover before opening its dialog.

Read the current typed settings on open. While reading, leave navigation usable
and replace the theme group with “Loading theme…”; do not guess a default.
On read failure, use “Could not load the current theme” and Retry in the same
inline status area. S06/S07 show these read variants, with no selected value asserted. Never alter a preference merely
by focusing a row.

A theme write keeps the panel open and disables further theme writes while
showing “Saving theme…”. The pending highlight is distinct from the last saved
checkmark. Apply the acknowledged theme and checkmark together; no success toast
is needed. On failure keep the last saved theme and show “Could not save
[theme]. Your previous theme is still active.” with Retry. Retry repeats the
failed value. Closing during a write does not cancel it; existing global
settings-error handling must surface a late failure if the panel is gone.

`ui.theme_cycle` remains callable through existing bindings and the command
palette; only this menu replaces blind cycling. This deliberately changes the
current three-command menu roster. Amend the desktop discoverability and shell
specs in the implementation change instead of silently violating them.

## Keyboard Help structure

Target a 1040×720 CSS px dialog at the 1536×1024 reference viewport, clamped to
16px window margins. Header: Keyboard Help, one short explanation, labelled
search and close button. Footer: Customize shortcuts, Esc to close, Done.
Header and footer remain visible while the results scroll; the sidebar may
scroll independently at short heights. Keep normal text at least 14px and
help rows at least 40px, independent of file-list density.

Category navigation stays in the listed order; selecting a category never
moves it to the top. Show these presentation groups. The source remains the complete live
`Query::Commands { query: null }` result on every open; never maintain a second
hardcoded command catalogue. Use stable registry order within each source group.

| Visible category | Source categories |
| --- | --- |
| All commands | Every category, including future unknown categories |
| Files | File |
| Navigation | Navigation |
| Panes | Panel |
| Selection | Cursor, Selection |
| Tabs & history | Tabs, History |
| Locations | Hotlist |
| Interface | Palette, Ui |

Connection commands currently categorized Navigation stay discoverable there.
A proposed per-ID presentation override puts `connections.*` in Locations,
without changing their core category. Apply that override before category
filtering and counting; each command appears exactly once. Unknown categories
get a labelled fallback group, never disappear. Core titles remain authoritative;
shorter labels in the illustrations are conceptual copy, not registry renames.

Every row shows a readable action name, **all** current bindings, and a labelled
Details disclosure. Use separate keycaps with “or” between alternative chords.
“No shortcut” is ordinary muted text, not a fake key. Rows teach; clicking or
pressing Enter on a disclosure never executes Copy, Delete or any other command.
Keep raw command ID and raw category out of the default row. Expanded details
show them, all bindings, and Customize this shortcut. Show explanatory prose
only where maintained presentation copy exists; do not invent descriptions.

Search matches title, ID, raw category, visible category and binding strings.
Preserve the existing case-insensitive, whitespace-token AND matching and add
normalization of chord spacing (`Ctrl + U` matches `Ctrl+U`). Search and the
Without shortcuts checkbox intersect the chosen category. Category totals count
matches under the current search and checkbox; All commands counts unique
commands. Search results show their visible category once as secondary context.
Counts in mockups are illustrative and must be computed in implementation.

Changing category retains search and checkbox. Clear search removes only the
query. Empty-state recovery also offers Reset filters when category or checkbox
is restricting results; reset clears all three. Announce settled result counts
politely without moving focus, and never announce “0 commands” during loading.
Use the labelled category navigation as buttons with `aria-current`; normal Tab
moves between controls. No global arrow-key handler should steal caret movement
from search or interfere with scrolling.

## States and handoff

- **Browse/category/search (K01–K03):** show useful names and live keys, stable
  header/footer, distinct category selection and input focus.
- **Without shortcuts (K04):** retain unassigned commands with an obvious route
  to Keymap. Never imply that unassigned means unavailable.
- **No matches (K05):** retain the query, show useful examples and Clear search;
  offer Reset filters when applicable. No giant empty illustration.
- **Loading (K06):** keep close controls enabled; disable search/categories and
  customization until the registry loads. Disabled inputs have no brass focus
  outline; focus initially goes to Done, then search after success only if the
  user has not moved focus elsewhere. No made-up counts or cached defaults.
- **Load failed (K07):** concise explanation, Retry and collapsed technical
  details. Retry transitions through K06 without losing filters. A stale request
  cannot overwrite a newer retry or update a dismissed dialog.
- **Empty registry (K08):** distinguish a successful empty response from failed
  loading and an unmatched search. Offer Reload commands, keep dismissal usable.
- **Details (K09):** expand one row at a time with `aria-expanded` and a labelled
  details button. Keep focus on the disclosure; collapse restores row geometry.
- **Night/narrow (K10–K11):** preserve the same content and state model. Below
  1000px viewport width replace the sidebar with a labelled category selector;
  allow long titles/chords to wrap without horizontal scrolling. At short heights
  shrink the scrolling body, never clip search, dismiss or recovery controls.

Customize shortcuts closes Help and opens Settings → Keymap through one overlay
owner. Customize this shortcut additionally selects and scrolls to its exact
command ID. Preserve Help's query/category/filter when returning via an explicit
Back to Keyboard Help action in the Keymap header, and refresh bindings on return.
That contextual Back action appears only for a Help-originated visit and follows
Keymap's existing save/dirty-dismiss rules; it must not discard pending edits.
Done from Settings returns to the originating workspace control. Opening Help
fresh starts in All commands with an empty search and the checkbox off.

This handoff, category controls, retry and disclosure are **new planned behavior**,
not already implemented capability. The destination remains the existing Keymap
editor; editing, conflict resolution, saving and errors retain its current UI.
K12 illustrates this contextual destination. Runtime acceptance must also
capture the return path, a missing command target and pending/failed persistence.

## Accessibility and visual acceptance

Trap focus only in the modal Help/Settings dialogs. On ordinary Help dismissal,
restore the captured originating control when it still exists; otherwise use
the existing pane fallback. Menu-originated Help restores the Settings trigger,
not a now-detached menu row. Preserve active pane, independent cursor, selection,
scroll positions and ongoing jobs across every overlay transition.

Use existing theme tokens, Phosphor icons and system fonts. State needs more than
color: checks for selection, outlines for focus, text for errors and unassigned
commands. Verify text contrast ≥4.5:1, control/focus contrast ≥3:1, 200% text scale,
keyboard-only use and screen-reader labels/status. Daylight, Night Quickthorn, neutral
Dark and both System resolutions need runtime coverage. No row animations;
spinner motion respects reduced-motion preferences.

Generated images are composition references. Their incidental file names,
background spacing, theme swatches, glyphs, numeric totals and shadow intensity
are not new product contracts. Preserve the approved shell and later documented
row-density corrections. The written rules above govern any mismatch in key
labels, grouping, save state or recovery copy. Do not copy generated pixels into
production controls. Runtime geometry and contrast still require measurement.

## Delivery and verification plan

1. Implement the planned [Settings menu change](../../openspec/changes/archive/2026-09-08-workspace-settings-menu-redesign/proposal.md)
   after shell completion, then the [Keyboard Help change](../../openspec/changes/archive/2026-09-08-workspace-keyboard-help-redesign/proposal.md).
   Their proposals, designs, deltas and tasks are complete; runtime work is pending.
   Keep existing shell/settings work completed and honor each dependency.
2. Test the category mapping, complete command coverage, bindings/unassigned
   filters, chord normalization and counts with deterministic registry fixtures.
   Add regressions that fail before fixes for menu focus, modal handoff, retries,
   stale completions and failed theme persistence. Keep existing lifecycle tests.
3. Use the existing desktop harness to open the real toolbar, switch/restart a
   theme, inject save/load failures, find an actual command, follow its Keymap
   handoff, edit/save and return to refreshed Help. Assert stored settings and
   bindings, not merely labels. Assert no file action executes from Help.
4. Capture S01–S07 and K01–K12 plus successful write,
   combined-filter recovery, customized/multiple bindings, expanded error detail
   and the contextual Keymap return path. Include Daylight/Night, neutral Dark,
   System light/dark, narrow/short windows and large text using existing tools.
5. Trace consumers: toolbar/overlay routing, Help lifecycle, Settings/Keymap,
   shared theme persistence, docs/user guide and relevant OpenSpec specs. Keep
   command IDs/API shapes stable; exercise existing core-owned theme/keymap
   changes through quickthorn-cli and check TUI consumption if contracts change.

Design-pass e2e: **notApplicable — documentation and generated mockups only; no
runtime code changed.** No Rust or frontend test result is claimed by this pass.
Implementation must run affected frontend tests and existing product loops;
core changes, if needed, require their narrow Rust tests and lint checks.
