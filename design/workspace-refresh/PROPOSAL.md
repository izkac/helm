# Quickthorn workspace refresh

Status: approved for implementation planning, September 6, 2026. The user approved the proposal and explicitly requires an exact visual match. The three images are binding visual targets under [VISUAL-CONTRACT.md](VISUAL-CONTRACT.md), with delivery tracked in [PLAN.md](PLAN.md). They remain generated references, not screenshots of implemented features. No production frontend files were changed by this plan.

## Recommendation

Give the files the strongest visual emphasis. Use clearly separated window chrome and listing surfaces, recognizable colored icons, dark readable filenames in light mode, and brighter text in dark mode. Preserve the two equal panes, familiar shortcuts, independent cursor and selection, and dense rows.

The main improvement is hierarchy, not simply a new accent color. Keep the existing Phosphor control icons and use the themed file-icon work already underway rather than adding a second icon system.

## Visual concepts

September 8 Settings/help extension: [Settings menu and Keyboard Help redesign](SETTINGS-HELP.md)
and [state-by-state mockups](SETTINGS-HELP-MOCKUPS.md). The menu exposes explicit
theme choices; Help prioritizes action names, live shortcuts, categories and
search, with an exact-command handoff to Keymap. These are proposed design
artifacts, not runtime changes or newly approved pixel targets. Implementation
is tracked by [Settings menu](../../openspec/changes/archive/2026-09-08-workspace-settings-menu-redesign/proposal.md)
then [Keyboard Help](../../openspec/changes/archive/2026-09-08-workspace-keyboard-help-redesign/proposal.md)
after shell completion; both artifact sets are complete.

September 8 networking extension: [Network locations redesign](NETWORKING.md) with 22 screen states. The proposal replaces
the overloaded network popover with a compact switcher and pane-based browsing,
unifies setup/editing, and defines explicit connection, trust and recovery states.
It retains SFTP and OS-assisted SMB. Implementation is tracked by
[browser](../../openspec/changes/archive/2026-09-13-workspace-network-browser/proposal.md),
[connections](../../openspec/changes/archive/2026-09-14-workspace-network-connections/proposal.md),
then [recovery](../../openspec/changes/archive/2026-09-19-workspace-network-recovery/proposal.md)
after operations. Artifacts are complete: browser and connections are archived
(2026-09-13 and 2026-09-14), recovery is archived 2026-09-19 (ADR-0115), and these new
images retain their proposed status awaiting visual review.

September 8 extension: [Operations redesign](OPERATIONS.md), with mockups for
one, two,
several operations, and transfer details.
This requested follow-on addresses the supplied live screenshots and is tracked
by [workspace-operations-redesign](../../openspec/changes/archive/2026-09-09-workspace-operations-redesign/proposal.md)
after the shell. Its artifacts are complete; implementation is pending. It does
not alter the approval status of the original three images.

- [Daylight workspace](daylight-workspace.png): pale chrome, nearly white listing surfaces, blue folders, restrained file-type color, cobalt selection, and brass keyboard focus.
- [Night workspace](night-workspace.png): deep ink listings, slate chrome, brighter file-type cues, and the same blue selection/brass cursor distinction.
- [Appearance settings](appearance-settings.png): existing four sections, visual theme choices, compact density and icon-size controls, and a sample listing.

File counts, sizes and progress must come from real state. The visual contract enumerates corrections for generated factual mistakes, omitted controls and native-platform differences. Composition, typography, colors and proportions are binding; row geometry must be measured against the existing density contract before implementation. The foundation change will amend the incumbent identity decision; no new default theme is implied.

## Main window

- Group navigation and common tools in a compact toolbar; keep secondary commands available through the menu and command palette. Toolbar commands act on the focused pane.
- Make the current breadcrumb and active tab prominent. Use a thin brass focus indicator and an accessible pane label; do not rely on color alone.
- Keep selection blue and the keyboard cursor outlined in brass. Preserve both in the inactive pane with distinct, readable inactive styling.
- Concentrate file-type color in the icons. Keep filenames mostly neutral, extensions and dates quieter but readable, and numeric columns aligned with tabular numerals.
- Consolidate disk capacity into one per-pane readout. The main concept duplicates it in header and footer; the final layout should use the footer only.
- Keep filters keyboard-accessible. At narrow widths, put the filter on its own row rather than squeezing the location path.
- Show operation details and progress when a job exists; return the strip to a small idle status when the queue is empty. Preserve pause, cancellation, conflicts, failures, and recovery behavior.
- Retain legible function-key labels. Move lower-priority toolbar labels into overflow before truncating every command.

## Settings

Keep Appearance, Keymap, Tools, and General. The current categories are sufficient; better grouping and controls are the first change.

Appearance should show miniature theme previews, density and icon size as independent compact choices, and a bounded sample listing that updates immediately. Keep all currently supported theme options, including the neutral Dark theme: the three previews in the concept are a presentation study, not a proposal to remove an option. Keep stored theme IDs unchanged; Daylight is a proposed display name.

Appearance already applies changes immediately. Preserve that behavior, show saving or failure truthfully, and use Done to dismiss the dialog. Avoid applying the same persistence claim to other settings sections without checking their existing contracts. The preview copy should say “Changes apply immediately; use this sample to compare readability.”

Keymap should emphasize command names, current chords, search, and conflict messages. Tools should group editor and viewer choices by task. General should group existing preferences into short labeled sections, with confirmation choices explained beside their controls. No new preference is implied by these grouping changes.

Settings search and the live sample are included in the approved delivery, because both are visible in the reference. Preserve focus trapping, Escape dismissal, focus return, and full keyboard operation.

## Constraints for implementation

- Apply the user-approved 27/33/39px compact/default/comfortable grid to both panes and the live sample. Preserve stored density IDs and the token-driven virtualizer contract; VISUAL-CONTRACT.md records the measured source inconsistencies and September 6 approval.
- Keep row motion disabled. Any dialog or chrome transitions stay within existing motion tokens and respect reduced motion.
- Verify text contrast, focus/selection contrast, high DPI, keyboard navigation, and supported desktop window sizes. These images are not accessibility or performance evidence.
- Use system fonts and existing icons. A generated icon shape is not a replacement asset.
- The shell improvements should extend to all supported themes. Dark mode needs distinct surface levels, not uniformly lightened backgrounds.
- No core behavior or API changes are needed for basic restyling. Trace theme display names, settings behavior, and any new preferences through desktop, core, CLI, TUI, tests, and specs if implementation changes their contracts.

## Suggested implementation order

1. Shared visual foundation: measure the references, establish comparison evidence, and implement common tokens and control styling.
2. Settings: match the dialog, theme previews, compact controls, live sample, search and other sections; verify keyboard behavior and persistence.
3. Panes: match file-type cues, selection/cursor states, breadcrumb/filter, complete filenames and footer hierarchy; verify density and listing behavior.
4. Main-window controls and whole-window acceptance: toolbar, activity strip, shortcuts and final visual/product-loop evidence. See PLAN.md for dependencies and gates.

The four original workspace changes, operations follow-on and three networking changes define this delivery; see PLAN.md for status and dependencies. Operations includes core-backed progress, active/history views and the detailed dialog. Networking includes typed routes, shared connection attempts and retained remote recovery. This planning work does not implement or archive a change.

## Evidence reviewed

- `design/identity/DECISION.md`: incumbent navy/brass identity, Phosphor icons, density and motion decisions.
- Archived August 2026 screenshots in `openspec/changes/archive/2026-08-24-v2-d-implement-identity/screenshots/`: useful visual baseline, predating current desktop file tools and themed icons.
- Current working-tree `tokens.css`, `SettingsOverlay.tsx`, `AppearanceSection.tsx`, `settings.ts`, and file-type icon code: present controls and work in progress.
- `AGENTS.md` and `docs/user-guide.md`: product constraints and keyboard workflow.

The original September 6 proposal had no user-supplied runtime screenshot.
On September 8 the user supplied four: a single running copy, two jobs in the
collapsed strip, expanded history hiding active work, and the active rows at the
bottom with poorly placed controls. These are the problem evidence for
[OPERATIONS.md](OPERATIONS.md), not captures of the proposed redesign.

## Review outcome

An independent Impeccable review judged the Daylight and Appearance images suitable to ship as a visual proposal, with no blocking findings at that scope. The Night image was outside that review. Inactive-pane cursor and selected-row combinations are not illustrated and remain a required design state before implementation. The reviewer also confirmed the importance of correcting the preview copy, removing duplicate capacity information, retaining the neutral Dark option, and checking the smallest supported window with compact rows.
