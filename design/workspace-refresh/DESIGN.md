# Quickthorn workspace refresh — concept record

## Overview

**Status: foundation through shell (orders 0–4b) archived; operations (order 5) implemented, finishing docs/evidence — not archived.** The user approved [Daylight](daylight-workspace.png), [Night](night-workspace.png), and [Appearance](appearance-settings.png), explicitly requiring an exact visual match. [VISUAL-CONTRACT.md](VISUAL-CONTRACT.md) governs acceptance and [PLAN.md](PLAN.md) tracks delivery. The foundation change (`workspace-visual-foundation`) landed the measured tokens and recorded [ADR-0099](../../docs/adr/0099-workspace-refresh-amends-the-identity-palette-and-icon-rules.md), amending [the existing identity decision](../identity/DECISION.md). Settings, pane, shell, settings-menu and keyboard-help composition changes that consume this foundation are archived. Network, Find and TUI orders remain planned.

The direction gives files the strongest emphasis while retaining two panes, dense listings, and keyboard operation. Image color, spacing and type measurements are required foundation outputs; this record does not pretend they have already been measured.

## Colors

- Daylight pairs pale window chrome with nearly white listing surfaces and dark filenames. Night pairs slate chrome with deep ink listings and brighter neutral filenames; surface levels still need runtime validation.
- Blue folders and restrained file-type colors aid recognition. Most filename text stays neutral; extensions and dates are quieter but must remain readable.
- Blue fill marks selected files. A thin brass outline marks the independent keyboard cursor; the active pane also has a brass edge and a readable label.
- Active tabs use stronger text and a blue underline. Checked theme tiles use a border and checkmark so their state is not conveyed by color alone.
- Inactive-pane selection, inactive cursor, and a cursor on a selected row are missing from the images. Resolve and verify these combinations before implementation.

## Typography

Use the existing system-font approach and match the reference's measured type size, weight, line height and baselines in the canonical environment. Filenames, current breadcrumbs, and active tabs lead; metadata and helper copy support them. Keep numeric columns aligned with tabular numerals, and retain readable function-key labels. Platform rasterization differences must be identified under the visual contract, not used to justify a different typography hierarchy.

## Layout

- Two equal panes sit below a compact navigation toolbar. Each pane groups tabs, breadcrumb/filter, column headers, listing, and footer in that order.
- Keep one capacity readout per pane, in its footer. Remove the duplicated capacity labels shown in the concepts.
- Give the path room to remain useful. At narrow widths, move the filter to its own row and move lower-priority toolbar commands into overflow.
- A shared operation strip sits above the shortcut bar. Show progress and controls for active jobs; use a small idle status when no job exists.
- Settings use a centered dialog with section navigation on the left and grouped controls on the right. The sample listing is bounded rather than a full directory.
- Use the user-approved 27/33/39px compact/default/comfortable grid consistently in both panes and the live sample. Preserve density IDs, independent icon size and the token-driven virtualizer; VISUAL-CONTRACT.md records the approved normalization of inconsistent source rows.

## Elevation & Depth

Thin dividers and distinct surface tones organize the workspace. Match the settings reference's dimmed backdrop and soft shadow, translating measured borders, colors and elevation into existing semantic tokens. These visible properties are acceptance targets, not open aesthetic choices.

## Shapes

Match the reference's rectangular panes, gently rounded compact controls, corner radii and miniature theme-listing proportions. Implement these with native code and licensed icon assets; measure icon boxes and disclose host glyph differences under the visual contract instead of copying generated pixels into controls.

## Components

- **Find capability preview (proposed September 9):** [FIND.md](FIND.md) and
  [the competitor comparison](FIND-RESEARCH.md) extend the existing visual language.
  The [interactive preview](find-preview.html) uses main Search, Advanced and
  Saved searches tabs. Search keeps six common fields beside independently
  scrolling results on desktop; Advanced and Saved searches use full-width pages.
  The Advanced tab counts active options, while Search/Stop and current status
  remain in a shared footer. Switching tabs preserves drafts and result state;
  the results toolbar filters and sorts collected matches above an optional text
  preview, retaining the keyboard cursor when its hit remains visible. Narrow
  Search layouts switch between Criteria and Results.
  This is a proposal and fixture-based preview only; Quickthorn product implementation
  remains pending.
- **Settings menu and Keyboard Help (proposed September 8):**
  [SETTINGS-HELP.md](SETTINGS-HELP.md) extends this visual language with an
  anchored settings popover, explicit theme choices, and a category-based
  shortcut reference. Action names and live keycaps lead; technical IDs appear
  only in details. Search, unassigned commands, recovery, narrow layouts and
  the Keymap handoff are covered by the [mockup walkthrough](SETTINGS-HELP-MOCKUPS.md).
  This proposal changes the current three-command menu roster only when a
  follow-on implementation updates its specs. [Menu](../../openspec/changes/archive/2026-09-08-workspace-settings-menu-redesign/proposal.md)
  and [Help](../../openspec/changes/archive/2026-09-08-workspace-keyboard-help-redesign/proposal.md)
  are archived (orders 4a–4b). Original approved targets stand.
- **Network locations (proposed September 8):** [NETWORKING.md](NETWORKING.md)
  separates a compact known-location switcher, a Network/server pane route, one
  connection editor, saved-list details and pane-local recovery. Show one short
  status per context and fixed row actions; reserve capacity for file-pane
  footers. Keep discovered services, saved shortcuts and concrete mounts distinct
  in core. Its 22 screen states are proposed references, not runtime
  evidence or approval to replace the existing provider split. Implementation
  follows operations in three changes: [browser](../../openspec/changes/archive/2026-09-13-workspace-network-browser/proposal.md),
  [connections](../../openspec/changes/archive/2026-09-14-workspace-network-connections/proposal.md)
  and [recovery](../../openspec/changes/archive/2026-09-19-workspace-network-recovery/proposal.md).
  Their artifacts are complete; browser and connections are archived, recovery is
pending, and [PLAN.md](PLAN.md) owns sequencing and status.
- **Toolbar:** group navigation and common file tools; commands target the focused pane. Preserve the menu, command palette, and familiar shortcuts.
- **Listings:** keep cursor and selection independent in both panes. Use existing Phosphor control icons and the themed file-icon work already underway.
- **Operations:** the September 8 [operations extension](OPERATIONS.md) is implemented (finishing docs/evidence; not archived). Individually actionable single/two/many bands, an active-first Queue/History drawer, and a transfer-details dialog are in the desktop product. Each unfinished operation has its own labelled track and aligned state-valid controls. Details shows separate overall/current-file progress, paths, measured rate/time and bounded file outcomes from engine queries. Pause, cancellation, conflicts, failures, recovery and global Undo remain. Live captures: evidence/workspace-operations-redesign. The four mockups remain proposal-level visual targets; original approved shell/settings images are unchanged. `comparison.md` in the evidence directory is a diagnostic draft — task 10.1 rewrites it.
- **Settings navigation:** retain Appearance, Keymap, Tools, and General. Working settings search is now included in the planned delivery to match the image.
- **Theme choices:** miniature previews show appearance before selection. Retain all supported options, including neutral Dark, which the concept omits. Keep stored theme IDs; Daylight is only a proposed display name.
- **Density and icons:** separate compact choice groups control row density and icon size independently; selected values need clear keyboard focus and accessible state.
- **Sample listing:** proposed immediate visual feedback with the copy “Changes apply immediately; use this sample to compare readability.” Appearance retains immediate application, truthful saving/failure feedback, and Done as dismissal. Other sections retain their own persistence contracts.
- **Other sections:** group keymap commands/chords and conflicts, editor/viewer tools by task, and existing general preferences with adjacent explanations. This proposes organization, not new preferences.

## Do's and Don'ts

- Do retain focus trapping, Escape dismissal, focus return, and full keyboard operation in settings.
- Do verify text and state contrast, every theme/density combination, high DPI, and the smallest supported desktop window before shipping UI.
- Do keep file rows still; any chrome or dialog transitions follow existing motion tokens and reduced-motion preferences.
- Don't treat generated counts, labels, platform icons, geometry, or progress as production evidence. The images prove neither accessibility nor performance.
- Treat the original three images as the approved desktop workspace targets. Unpictured surfaces inherit shared styling while retaining their behavior; the four original OpenSpec changes define that delivery. [workspace-operations-redesign](../../openspec/changes/archive/2026-09-09-workspace-operations-redesign/proposal.md) is implemented (finishing docs/evidence; not archived); the new mockups retain proposal status as visual targets, not replacements for the approved references.
- The independent review accepted Daylight and Appearance at proposal scope only. Night was outside that review; inactive states, capacity cleanup, complete theme choices, and preview wording remain explicit implementation requirements.
