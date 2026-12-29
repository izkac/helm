# desktop-discoverability Specification

## Purpose
TBD - created by archiving change v2-b-mouse-pane-interactions. Update Purpose after archive.

## Requirements

### Requirement: The dual-pane splitter is visible, bounded, and accessible
The desktop SHALL render a visible separator between the two file panes. A pointer drag SHALL resize the panes continuously, and the focused separator SHALL support keyboard resizing. The split SHALL remain within 25–75 percent so neither pane can be collapsed or made unusable.

The separator SHALL expose native accessibility semantics including vertical orientation and its current, minimum, and maximum values. Rows SHALL retain the no-row-motion rule; only pane geometry changes during a drag.

#### Scenario: Pointer drag resizes both panes
- **WHEN** the user drags the separator toward the right
- **THEN** the left pane grows, the right pane shrinks, and neither crosses the configured bound

#### Scenario: Keyboard resizes and resets
- **WHEN** the focused separator receives Left, Right, Home, End, or Enter
- **THEN** it adjusts toward the corresponding bound or resets to 50 percent and reports the new accessible value

#### Scenario: Resize never collapses a pane
- **WHEN** pointer movement continues beyond either side of the window
- **THEN** the split clamps at 25 or 75 percent rather than hiding a pane

### Requirement: The split persists without blocking interaction
The desktop SHALL load the split from typed settings before rendering the pane grid and SHALL persist one final value when a pointer or keyboard resize, or a double-click reset, completes. A failed settings write SHALL leave the current process usable and surface the failure; it MUST NOT report persistence success.

#### Scenario: Restart restores the split
- **WHEN** the user completes a resize and restarts Quickthorn with the same settings store
- **THEN** the pane grid restores the persisted percentage

#### Scenario: Persistence failure stays visible
- **WHEN** the settings store rejects a completed resize
- **THEN** the live panes remain usable and the shell shows the actionable settings error

### Requirement: Live pane chrome is accessible and pane-responsive
Pane chrome SHALL preserve existing virtualized list/listbox semantics and use a pane-labelled native sort-button group (`aria-pressed`, key-and-direction accessible names, visible direction, no `aria-sort`), a pane-labelled breadcrumb `nav` with `aria-current="location"`, a pane-labelled search input, one duplicate-suppressing polite match/status live region per pane, failure alerts, visible focus, role-named tokens, and stable hooks. Shared header/row columns and container queries SHALL respond to pane width without row motion.

#### Scenario: Real WebKit exposes exact semantics and focus
- **WHEN** the dedicated product test inspects both panes and drives sort, breadcrumb, Ctrl+F, and Escape
- **THEN** it observes the required native elements/attributes and pane-specific labels, no `aria-sort`, one current crumb, one polite region per pane, focused search after Ctrl+F, and focused row scroller after Escape

#### Scenario: Narrow pane preserves primary actions
- **WHEN** one pane crosses a narrow container threshold
- **THEN** its own chrome adapts without viewport width while sort, breadcrumb, location, and filter remain keyboard reachable

### Requirement: Reference pane chrome adapts at the pane boundary
The redesigned tabs, breadcrumbs, filter and footer SHALL adapt to each pane's rendered width while preserving sort, location, refresh and filter reachability. The per-pane filter SHALL be a compact magnifier on the path strip that expands a field on its own row under that strip; it MUST NOT occupy a permanent share of the breadcrumb line. The existing accessible splitter and persisted 25–75 percent range SHALL remain supported; the document MUST NOT grow wider than the native client viewport.

#### Scenario: Narrow asymmetric split remains usable
- **WHEN** a 1024×768 window is split 25/75 or 75/25
- **THEN** both panes remain inside the viewport and each pane's path, filter, sort and refresh are reachable.

#### Scenario: Long remote path is retained
- **WHEN** the current location is a remote path wider than the pane
- **THEN** the visual path adapts without losing accessible full location or provider/connection identity.

#### Scenario: Long local path keeps the current folder visible
- **WHEN** a pane's breadcrumbs are wider than its path strip
- **THEN** the leading ancestors after the root collapse into one `…` button, the current folder stays visible, and the strip never scrolls horizontally
- **WHEN** the user activates `…` (click, or ArrowDown/ArrowUp from the button)
- **THEN** a menu lists the hidden ancestors, moves with the arrow keys, navigates on activation, and Escape closes it back to the button
- **WHEN** the pane is resized
- **THEN** the collapse is recomputed

#### Scenario: Windows root crumb opens Locations
- **WHEN** on Windows the user activates the root crumb of a local path (target `/`, which has no folder there)
- **THEN** the pane's Locations menu opens instead of a navigation

#### Scenario: Inline path editing
- **WHEN** the active keymap resolves `ui.path_edit_open` (Ctrl+L by default) or the user clicks the path strip's empty space
- **THEN** the strip becomes a text field holding the current path in native form (on Windows `C:\…`), fully selected
- **WHEN** the user presses Enter
- **THEN** the typed path (native or logical `/C/…`) opens in that pane through `folders.open`; a refusal keeps the field open with the reason inline
- **WHEN** the user presses Escape
- **THEN** the field closes and focus returns to the pane's rows

#### Scenario: Filter stays off the breadcrumb line until opened
- **WHEN** a pane's quick filter is idle and empty
- **THEN** the path strip shows a magnifier control and the filter field does not take breadcrumb space
- **WHEN** the user activates that control or the existing quick-filter command
- **THEN** the field appears on the row under the path strip and receives focus

### Requirement: Location menu is availability-honest
Desktop SHALL offer locations through an on-demand, pane-anchored menu opened by a visible per-pane drive-menu button or the `panel.drive_menu` chord, not through an always-on strip. The menu SHALL deduplicate Locations/connections by `location_id`, prefer a mounted Location, and choose action/copy from mounted and `connected` facts rather than availability. Mounted items open; a disconnected unmounted saved SFTP item offers connect. Unknown MUST NOT be labelled offline; deterministic connected/disconnected action state SHALL be labelled separately.

#### Scenario: Drive-menu button opens the menu for its pane
- **WHEN** the user activates a pane's drive-menu button (or Alt+F1/F2 targets the pane)
- **THEN** the locations menu opens anchored to that pane and confirms navigate that pane's active tab

#### Scenario: Connected SFTP appears once
- **WHEN** mounted Location and connected saved connection share `location_id`
- **THEN** one mounted item renders with Available availability and open action

#### Scenario: Disconnected saved SFTP connects without false availability
- **WHEN** a disconnected saved SFTP has no mounted Location
- **THEN** it shows Unknown availability plus separate disconnected/connect action state, never Unavailable/offline

#### Scenario: Unknown network location is not offline
- **WHEN** an OS network Location reports Unknown
- **THEN** the menu communicates unknown availability and retains its mounted open action

### Requirement: Function-key bar is a live, hideable, active-pane surface
Desktop SHALL render a single global function-key bar along the bottom of the
shell that acts on the active pane. The bar SHALL present one accessible button
per command in the ordered roster: `view.open`, `file.edit`, `file.copy`,
`file.move`, `file.mkdir`, `file.trash`, `shell.open_terminal`, `palette.open`.
The visible compact titles SHALL be View, Edit, Copy, Move, New folder, Delete,
Terminal and Commands from a typed presentation map keyed by those command IDs.
Full accessible titles and tooltips SHALL include the live `Query::Commands`
registry title, and key-caps SHALL come only from its current bindings. A bare
function key (F1–F12) SHALL be preferred when bound — trash reads `F8 Delete`, as
in Total Commander; otherwise the first actual binding or an empty cap SHALL be
shown. At narrow window widths the bar SHALL keep every label and cap readable
rather than clipping a cell. The redesign MUST NOT change or remove F8, Delete,
Alt+F7 or any existing core chord. Find SHALL remain available in the toolbar;
the former bottom menu SHALL relocate to the toolbar's Settings control.
The bar SHALL be hideable
via the persisted `ui.fn_bar_hidden` preference. Every button SHALL dispatch
through the one workspace-wide `CoreCommandGateway`; the bar SHALL hold no
file-panel or registry domain state.

#### Scenario: Buttons carry live titles and key-caps
- **WHEN** the fn-bar renders with the default keymap loaded
- **THEN** each button shows its compact presentation title and a live binding cap, with the full registry title available accessibly; Find remains in the toolbar

#### Scenario: A file-command button acts on the active pane
- **WHEN** the user focuses a pane and clicks the F5 (`file.copy`) button
- **THEN** the `file.copy` command is dispatched through the gateway against that active pane, identical to pressing F5

#### Scenario: Rebound key updates the cap without code change
- **WHEN** the loaded keymap binds a listed command to a different chord
- **THEN** the button's key-cap reflects that live binding rather than a compiled-in default

#### Scenario: Unbound command still renders and dispatches
- **WHEN** a listed command has no binding in the loaded keymap
- **THEN** its button renders the title with an empty key-cap and still dispatches the command by id on click

### Requirement: Function-key bar menu opens routed overlays
The toolbar's labelled Settings control SHALL replace the former fn-bar menu
and expose Open Settings and Keyboard Help in that order through the same
shared overlay routing helper as the command palette. Visible command titles
and shortcut hints SHALL derive from the live registry; absent commands SHALL
be omitted and unbound commands SHALL omit hints. Below these actions the
popover SHALL expose explicit Daylight, Night Quickthorn, System and Dark choices,
followed by More appearance settings. This SHALL replace the menu's theme-cycle
row while keeping `ui.theme_cycle` callable through existing command routes.
The `palette.open` button SHALL continue using the shared overlay helper.

#### Scenario: Menu opens Settings like the palette does
- **WHEN** the user activates Settings and chooses Open Settings
- **THEN** the popover closes and the same Settings overlay opens through the shared route

#### Scenario: Menu opens live Help
- **WHEN** the user chooses Keyboard Help from the toolbar popover
- **THEN** the same Help dialog opens as `ui.help_open` and its title comes from the live registry

#### Scenario: Palette button opens the palette overlay
- **WHEN** the user clicks the Commands (`palette.open`) button
- **THEN** the command palette opens through the shared route rather than bare execution

#### Scenario: Appearance detail preserves the existing settings screen
- **WHEN** More appearance settings is activated
- **THEN** the popover closes and Settings opens directly in Appearance through the shared route

#### Scenario: Theme cycle is still available
- **WHEN** the user invokes `ui.theme_cycle` through the palette or an existing binding
- **THEN** the existing command remains usable despite the explicit choices in the popover

### Requirement: Settings popover supports keyboard and constrained windows
The Settings popover SHALL use labelled nonmodal semantics, buttons and a theme
radiogroup without a modal backdrop. Enter/Space/ArrowDown on the trigger SHALL
open it with focus on its first available action. Tab SHALL traverse controls;
theme arrows SHALL move highlight without persistence, and Enter/Space SHALL
commit the highlighted theme. Escape SHALL close and restore the trigger;
outside click and focus departure SHALL close without stealing the new target's
focus. The labelled trigger and all popover controls SHALL remain reachable with
the function-key bar hidden and in narrow/short windows. The popover SHALL clamp
within 12px viewport margins and scroll internally rather than clipping controls.

#### Scenario: Highlight is not a preference change
- **WHEN** the user moves between theme choices using arrows without activating one
- **THEN** focus styling moves but saved selection, workspace theme and stored value do not change

#### Scenario: Keyboard round trip
- **WHEN** the user opens the popover, tabs through its groups and presses Escape
- **THEN** it closes and focus returns to the Settings trigger without executing a pane command

#### Scenario: Focus leaves the popover
- **WHEN** Tab or pointer activation moves focus outside the popover
- **THEN** the popover closes and focus remains on the newly chosen target

#### Scenario: Narrow and short window remains usable
- **WHEN** the window is narrow or short enough that the popover cannot fit at its preferred size
- **THEN** its bounds stay inside the viewport and every action is reachable through internal scrolling

### Requirement: File rows expose live-registry context actions
The desktop SHALL expose a compact context menu for the file row under the pointer and
for the core cursor through Shift+F10. The menu MUST use an ordered desktop-owned roster
of existing row-action command ids while deriving each shortcut hint from the current
`Query::Commands` result. Visible labels SHALL be short menu words owned by the desktop
(Open, View, Edit, Copy, Cut, Paste, Rename, Delete, Pack…, Quick View, Open Terminal Here,
Properties…), falling back to the registry title for an id without one. Missing registry
commands MUST be omitted; unbound commands SHALL remain visible without a shortcut hint.
A right-click in the inactive pane SHALL activate that pane and open the menu for the
pointed row.

#### Scenario: Pointer opens actions for its row
- **WHEN** the user right-clicks a file row that is not the current cursor
- **THEN** that row becomes the core cursor before the context menu opens
- **AND** the menu presents the registered common actions for that row
- **AND** the webview does not open a second context menu over Quickthorn's menu

#### Scenario: Right-click in the inactive pane
- **WHEN** the user right-clicks a row in the inactive pane
- **THEN** that pane becomes active and the context menu opens for the pointed row

#### Scenario: Rebinding changes the menu hint
- **WHEN** a roster command has been rebound in the active keymap
- **THEN** the context menu displays the current registry binding rather than a hardcoded shortcut

#### Scenario: Missing and unbound commands degrade honestly
- **WHEN** a roster command is absent or has no active binding
- **THEN** an absent command is omitted and an unbound command is shown without a shortcut hint

### Requirement: Context menu interaction matches desktop menu conventions
The file context menu SHALL remain within the viewport, SHALL NOT be clipped by the file
scroller, and MUST support pointer activation plus Arrow Up/Down, Home/End, Enter/Space,
Escape, and Shift+F10. It MUST expose menu/menuitem semantics, close on activation,
outside pointer press, focus departure, scroll, or pane/tab change, and return focus to
the originating file list when dismissed by keyboard.

#### Scenario: Keyboard menu round trip
- **WHEN** focus is on a file list and the user presses Shift+F10, moves with arrow keys, and presses Escape
- **THEN** the menu opens at the core cursor, exposes menu semantics, wraps focus among actions, closes, and restores focus to that file list

#### Scenario: Edge opening stays visible
- **WHEN** the user opens the menu on a row near any viewport edge
- **THEN** the entire measured menu is positioned inside the viewport inset

### Requirement: Keyboard Help projects the complete live keymap
The desktop SHALL render a dedicated read-only Keyboard Help dialog from a fresh
full `Query::Commands` result on every open, including return from Keymap. Its
unfiltered command ID set SHALL equal the registry's unique ID set. Every row
SHALL show its live title and every active binding, or ordinary text No shortcut
when unassigned. Stable ID and raw category SHALL remain available through a
per-row Details disclosure instead of occupying default columns. Help SHALL NOT
execute row commands or contain a separately authored command/binding catalogue.
Picker-scoped actions (Copy selection here, Open pair…) SHALL appear in their own
section after the global command groups, each title on the same line as its keycaps.

#### Scenario: Every registered command is represented
- **WHEN** Help opens with its registry loaded and filters cleared
- **THEN** its unique command ID set equals the registry's and every row shows all live bindings or No shortcut

#### Scenario: Reopened Help reflects a real rebind
- **WHEN** the user changes a binding through Config UI and reopens or returns to Help
- **THEN** Help shows the new chord and no longer teaches the displaced mapping

#### Scenario: Details are read-only
- **WHEN** a user opens the Details disclosure for Copy or Delete
- **THEN** the stable ID and raw category appear without dispatching that file command

### Requirement: Help search matches what the reference displays
Help search SHALL apply case-insensitive, trimmed, all-token matching across
title, stable ID, raw category, visible category and every current binding.
Chord spacing SHALL normalize so `Ctrl + U` and `Ctrl+U` find the same live
binding. Search, selected category and Without shortcuts SHALL intersect.
An empty query with other filters cleared SHALL show all commands in deterministic
registry order within stable presentation groups. The dialog SHALL expose a
labelled search field, polite settled result count, semantic group/list structure,
explicit loading/error/empty-registry/no-results states and always-reachable
close controls. Counts SHALL NOT claim zero while commands are loading.

#### Scenario: A live chord finds its command
- **WHEN** the user searches for F5 or an alternate chord such as Ctrl+PgUp
- **THEN** Help shows each command carrying that live binding

#### Scenario: Multiple tokens narrow across fields
- **WHEN** tokens occur across a command's title, ID, categories or bindings
- **THEN** that command remains only when every token matches at least one searchable field

#### Scenario: Spaced chords match
- **WHEN** the user searches Ctrl + U or Ctrl+U
- **THEN** both searches include the same command carrying that binding

#### Scenario: Filters intersect and can be recovered
- **WHEN** category and Without shortcuts restrict a search to zero matches
- **THEN** Help retains the query and offers Clear search for only the query and Reset filters for all restrictions

### Requirement: Desktop rows remain contained by the native window
The desktop SHALL size its shared top-level layout track within the native
window viewport. The pane row, both panes, separator, and function-key bar MUST
shrink with that track rather than increasing the document width or clipping
the right-hand pane. Pane-local container queries SHALL continue to adapt each
pane's columns from its rendered pane width.

#### Scenario: Opening at the default window size fits all desktop rows
- **WHEN** Quickthorn opens at its configured default native window size
- **THEN** the pane row and function-key bar fit within the viewport, and both panes plus the separator exactly consume the pane row width

#### Scenario: Native resize reflows the existing two-pane layout
- **WHEN** the native window becomes narrower or wider
- **THEN** both panes resize within the viewport and each pane selects responsive columns from its own rendered width without document-level horizontal overflow

### Requirement: Location menu exposes manual network setup

The pane-anchored Locations menu SHALL include a visible, keyboard-reachable **Connect to server** action. Activating it SHALL close the menu, open the unified
SFTP/SMB dialog, and MUST NOT navigate either pane or start discovery.

#### Scenario: Add action opens setup without pane movement
- **WHEN** the user activates **Connect to server** from either pane's Locations menu
- **THEN** the menu closes, the unified dialog opens, and both pane paths remain unchanged

#### Scenario: Add action is reachable after list rows
- **WHEN** a keyboard user tabs through an open Locations menu
- **THEN** the native **Connect to server** button is reachable without entering the location rows

### Requirement: Help categories are stable and complete
Help SHALL present fixed navigation order All commands, Files, Navigation, Panes,
Selection, Tabs & history, Locations, Interface. File SHALL map to Files; Panel
to Panes; Cursor/Selection to Selection; Tabs/History to Tabs & history; Hotlist
to Locations; Palette/Ui to Interface; Navigation to Navigation. A presentation
override SHALL map `connections.*` into Locations before filtering/counting,
without changing core metadata. Unknown categories SHALL remain reachable in
labelled fallback groups. A command SHALL appear only once. Category counts
SHALL reflect current search/unassigned filters before selected-category
restriction. Changing categories SHALL preserve search and unassigned filters
and SHALL NOT reorder the navigation.

#### Scenario: Panes selection keeps navigation still
- **WHEN** the user selects Panes after browsing All commands
- **THEN** Panes remains fourth in the navigation and only matching pane commands appear

#### Scenario: Unknown and connection commands are not lost
- **WHEN** the registry includes an unknown category and Navigation-classified connection commands
- **THEN** unknown entries have a fallback group and connections appear once in Locations with raw categories retained in details

#### Scenario: Without shortcuts retains unassigned actions
- **WHEN** Without shortcuts is enabled
- **THEN** only commands with zero current bindings remain, with ordinary No shortcut text and a customization route

### Requirement: Help loading and failure states support recovery
Before registry data is usable, Help SHALL disable search, categories and
customization with no focus styling on disabled controls, while retaining
usable dismissal. Loading SHALL show Loading shortcuts; a failed query SHALL
show Could not load shortcuts, Retry and collapsed technical detail. A successful
empty registry SHALL show No commands available with Reload commands, distinct
from No matching commands after filtering. Retry/Reload SHALL preserve filters
and request fresh data. Obsolete completions SHALL NOT replace newer results or
update a dismissed dialog. Focus SHALL remain on an enabled control and SHALL
NOT jump from a user-chosen control when a request completes.

#### Scenario: Initial loading preserves dismissal
- **WHEN** Help opens before its registry resolves
- **THEN** Done is focusable, disabled search has no focus outline and no zero-count announcement occurs

#### Scenario: Error retry preserves filters
- **WHEN** loading fails and Retry is activated
- **THEN** Help retries through its loading state, preserves filters and reports the eventual result without stale overwrite

#### Scenario: Empty registry is not empty search
- **WHEN** the registry response succeeds with zero commands
- **THEN** Help offers Reload commands rather than asking the user to change a search query

### Requirement: Help remains readable across desktop sizes and themes
Help SHALL use the workspace-refresh Daylight/Night visual language with an
always-visible header/search/footer and a separately scrolling result area.
Below 1000px viewport width a labelled category selector SHALL replace the sidebar.
Long action titles and alternative bindings SHALL wrap without horizontal
scrolling. Close/recovery controls SHALL remain reachable in short windows and
at 200% text scale. All four supported theme choices and both System resolutions
SHALL preserve readable text, keycaps, checked state and distinct keyboard focus.

#### Scenario: Narrow Help retains its controls
- **WHEN** Help is opened in a 960×720 window
- **THEN** category selection is above results, the body scrolls and search/customization/dismissal controls remain visible

#### Scenario: Long bindings and large text stay usable
- **WHEN** an action has long alternative chords or text is enlarged to 200 percent
- **THEN** rows wrap and all controls remain reachable without horizontal scrolling

### Requirement: Pane background exposes a folder-scoped context menu

The desktop SHALL open a folder context menu when the user right-clicks pane background, meaning space that belongs to no file row, including an empty pane. The pane’s folder actions button and right-clicks on the current breadcrumb or footer SHALL open the same menu.

- **Actions:** its roster SHALL contain only folder actions: Paste, New Folder, New File, Add Favorite, Refresh, Sort By and folder Properties. It SHALL NOT contain row actions.
- **Registry:** titles and shortcut hints SHALL come from the current `Query::Commands` result, following the same omission and unbound-hint rules as the file-row menu.
- **Captured folder:** the menu SHALL act on the folder scope captured when it opened, and SHALL re-validate that scope before running any action.
- **Unavailable actions:** an action the desktop already knows cannot run when the menu opens — for example Paste while the clipboard is busy — SHALL be shown disabled with a visible reason. An action whose failure is only knowable once attempted SHALL stay enabled and report that failure through the normal error path, matching the file-row menu.
- **Keyboard and dismissal:** the menu SHALL follow the existing context-menu keyboard, viewport and dismissal conventions.

#### Scenario: Background right-click opens folder actions only
- **WHEN** the user right-clicks blank space below the last row while files are marked
- **THEN** a menu opens that offers folder actions for the current folder, no row actions appear, and the marks are unchanged

#### Scenario: Unavailable action explains itself
- **WHEN** a folder action is already known to be unavailable as the menu opens
- **THEN** it is shown disabled with a reason instead of being hidden or failing silently

#### Scenario: Stale folder menu refuses
- **WHEN** the pane navigates after the folder menu opened and an action is then chosen
- **THEN** the action is refused with a visible reason and nothing runs against the new folder

#### Scenario: A full pane has no blank space
- **WHEN** a user opens folder actions from a full inactive pane
- **THEN** the pane becomes active and the captured folder menu opens without changing the cursor or marks

### Requirement: The pane star entrance shows the saved-folder state without changing its action
When core reports that a pane's current folder is saved, the pane's existing star-and-chevron entrance from 8b SHALL present a filled star followed by the first matching favorite's label, truncated with an ellipsis at 12rem. When the folder is not saved, the entrance SHALL present its unsaved state.

The entrance's action SHALL be identical in every state. Click, Enter and Space SHALL always open the Favorites picker for that pane with the picker's normal initial selection. The entrance SHALL never save, remove, edit or toggle a favorite, and SHALL add no focus stop.

Its accessible name SHALL keep "Favorites for left pane" or "Favorites for right pane", followed by the state, for example "current folder saved as Quickthorn". Its tooltip SHALL give the full label and group, plus up to 3 further matching labels and a count of any others.

Below the pane's narrow container threshold (30rem), the label SHALL hide and the filled star SHALL remain. The unavailable state SHALL show no saved claim. The entrance SHALL update on navigation and store revisions without animation, and SHALL NOT reduce the reachability of the breadcrumb, filter, sort or location controls.

#### Scenario: Saved folder shows its label and still opens the list
- **WHEN** the left pane shows a folder saved as `Quickthorn` and the user clicks the left pane's star entrance
- **THEN** the entrance shows a filled star with `Quickthorn`, the picker opens for the left pane, and no favorite is added, removed or edited

#### Scenario: Unsaved folder shows no saved claim
- **WHEN** the right pane navigates from a saved folder to an unsaved one
- **THEN** the right entrance returns to its unsaved presentation and its accessible name no longer claims a saved folder

#### Scenario: Narrow pane keeps the state without the label
- **WHEN** a 25/75 split at 1024×768 makes the left pane narrower than its container threshold
- **THEN** the left entrance shows only the filled star, its accessible name still states the saved label, and breadcrumbs and filter remain reachable

### Requirement: Keyboard Help shows which favorite each favorite chord opens
Keyboard Help SHALL keep one row per registered command. The Go to Favorite row SHALL list its argument-free chords first, then each favorite chord with its favorite label, in chord order. Up to 8 favorite chords SHALL appear inline, and any remainder SHALL appear in the row's Details disclosure. Missing and unavailable targets SHALL be labeled as such. Help search SHALL match favorite labels of bound chords. Help SHALL remain read-only.

#### Scenario: Help teaches a favorite chord
- **WHEN** `Alt+Shift+H` is bound to favorite `Quickthorn` and the user searches Help for `quickthorn`
- **THEN** the Go to Favorite row is shown with `Ctrl+D` and `Alt+Shift+H → Quickthorn`

#### Scenario: Missing target is not presented as working
- **WHEN** the favorite behind `Alt+Shift+H` has been removed and Help is reopened
- **THEN** that chord is labeled as pointing to a missing favorite
