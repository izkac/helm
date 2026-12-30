## ADDED Requirements

### Requirement: Favorites are listed one line each under their groups
The picker's Favorites view SHALL render core's outline: ungrouped favorites first, then each group under a heading with its name and entry count. Every result in every view SHALL be a single line at the 28-pixel base row height, scaled with the UI, with aligned name and path columns. The path SHALL be shortened from the front so that the folder's nearest parents stay visible. At the end of the row the picker SHALL show only the alias, the assigned quick key and a warning when they exist; while text is typed it SHALL also show a favorite's group name. Rows SHALL NOT show Favorite, Recent or open-tab labels, except that a result under Not in favorites SHALL carry one label saying where it comes from and an Open tabs result SHALL name its pane.

The detail line SHALL show the selected result's full path and, where they apply, its open tab, preset and last-opened information. The dialog SHALL be only as tall as its results need, up to its existing maximum. Transfer-destination suggestions SHALL keep their existing rows.

#### Scenario: Three favorites make a small dialog
- **WHEN** the picker opens with three ungrouped favorites
- **THEN** it shows three one-line rows without headings, recents or blank filler rows

#### Scenario: Same-named folders can be told apart
- **WHEN** two favorites named `src` point into `client-a` and `client-b` and their paths are too long for the row
- **THEN** both rows still show their distinct parent folder, and the detail line shows the selected one's full path

#### Scenario: Open tab is stated once
- **WHEN** a favorite's folder is open in the right pane and its row is selected
- **THEN** the row shows no tab label and the detail line says that it is open in a right-pane tab

### Requirement: Groups fold on request and stay that way
A group heading SHALL fold or unfold its group on click. With an empty search, Left SHALL fold the group of the selected favorite and move the highlight to its heading, Right or Enter on a folded heading SHALL unfold it and highlight its first entry, and Ctrl+Up and Ctrl+Down SHALL move to the previous or next group. With text in the search field, Left and Right SHALL move the caret. Up and Down SHALL skip unfolded headings and stop on folded ones. Ctrl+Enter on a folded heading SHALL open the group as tabs. When there are two or more groups, one button SHALL offer Fold all when nothing is folded and Unfold all otherwise. The heading of the group being scrolled SHALL stay visible at the top of the list. Folding SHALL go through the shared command, and the picker SHALL never fold or unfold a group by itself.

#### Scenario: Keyboard folds and unfolds
- **WHEN** a favorite in group `Work` is selected with an empty search and the user presses Left, then Right
- **THEN** the group folds with its heading selected, then unfolds with its first favorite selected

#### Scenario: Folded groups are remembered
- **WHEN** the user folds `Media`, closes the picker, restarts the desktop and presses Ctrl+D
- **THEN** `Media` is folded and the other groups are not

#### Scenario: Arrow keys edit text while searching
- **WHEN** the search field contains `src` and the user presses Left
- **THEN** the caret moves and no group folds

### Requirement: Typing keeps unsaved folders apart from favorites
While text is typed in the Favorites view, the picker SHALL list matching favorites first and other matches under a heading reading Not in favorites. When no favorite matches but other folders do, it SHALL say so above that heading. The first highlight SHALL be the one core names. In the other views, typing SHALL filter that view only. The Open menu of a result under Not in favorites SHALL offer Add to favorites.

#### Scenario: Forgotten folder is still found
- **WHEN** `test` is typed, no favorite matches and a recent folder named `test` exists
- **THEN** the picker says that no favorite matches, lists `test` under Not in favorites, highlights it, and Enter opens it

### Requirement: Long lists scroll without pages
The picker SHALL scroll continuously through a view of any allowed size while holding no more than 200 positions at a time, and SHALL NOT show Previous and Next page buttons. The scrollbar SHALL reflect the whole view. Keyboard movement and group jumps SHALL reach positions that are not loaded yet. When the list changes underneath, the picker SHALL keep the selected result by identity and SHALL NOT move the highlight to a different folder.

#### Scenario: Jump to a group far down the list
- **WHEN** 1,000 favorites in 40 groups are listed and the user presses Ctrl+Down until the last group
- **THEN** its first favorite is highlighted and visible, and no reply held more than 200 positions

#### Scenario: Outside change keeps the highlight
- **WHEN** another process adds a favorite above the selected one while the picker is scrolled
- **THEN** the same favorite stays selected and Enter opens it

### Requirement: Suggested destinations have their own picker view
When the core query returns Suggested results, the desktop picker SHALL offer a Suggested view after its other views. While text is typed in the Favorites view, matching suggestions SHALL appear under Not in favorites with a Suggested label. Suggested rows SHALL use the picker's one-line layout. Each row's accessible name SHALL include "Suggested", the folder name and the full path. The picker SHALL NOT show scores or visit counts in rows. The Suggested view SHALL offer an accessible "Why suggested?" affordance explaining local learning, which opens the suggestion settings. When suggestions are disabled, inactive or empty, the picker SHALL show no Suggested view, label or empty placeholder. Suggested rows SHALL never appear among, or reorder, favorites.

#### Scenario: Suggestions wait in their own view
- **WHEN** the picker opens with favorites, suggestions and recents available
- **THEN** only favorites are listed, and a Suggested view lists the suggestions in rank order

#### Scenario: Disabled suggestions leave no trace
- **WHEN** suggestions are turned off and the picker opens
- **THEN** no Suggested view or label is rendered

#### Scenario: Screen reader hears the source
- **WHEN** keyboard selection moves onto a Suggested row
- **THEN** the announced name includes "Suggested", the folder name and its full path

### Requirement: Project places have their own picker view
When the invoking pane has an active project, the desktop picker SHALL offer a Project view headed with the project root folder name, with the full root path available through keyboard-accessible details. Each row SHALL show its label, its project-relative target and restrained group text, and have an accessible name that identifies it as a project place. The Project view SHALL be offered only while the invoking pane has an active or invalid project. While text is typed in the Favorites view, matching project places SHALL appear under Not in favorites with a Project label. An invalid status SHALL mark the Project view's button with a warning that does not rely on color alone, and the view SHALL show one warning row whose disclosure lists the diagnostics and offers Show places file. Rows SHALL offer the picker's Open modes, Copy path and Add to favorites. Link-refused, missing and stale errors SHALL appear next to the activated row while preserving the query and picker. Other favorites surfaces that consume the shared folder query, including the toolbar quick menu of `favorites-quick-access`, SHALL present project results as a separately labeled Project section and SHALL NOT mix them into saved favorites.

#### Scenario: Project view is labeled with its root
- **WHEN** the user chooses the Project view for a pane inside `/work/quickthorn` with a valid project file
- **THEN** the view is headed `quickthorn` and lists its places with relative targets, and the Favorites view did not list them

#### Scenario: Malformed file does not block the picker
- **WHEN** the invoking pane's project file is invalid
- **THEN** favorites, recents and open tabs work normally, the Project button carries a warning, and its view reveals the diagnostics and Show places file

#### Scenario: Refused link keeps the picker open
- **WHEN** the user activates a project place whose target traverses a symbolic link
- **THEN** the pane is unchanged, the refusal is shown next to that row and the query remains editable

#### Scenario: Add to favorites from a project row
- **WHEN** the user chooses Add to favorites on a project row
- **THEN** persisted-success feedback appears only after the favorites store saves and the folder appears in the Favorites view

## MODIFIED Requirements

### Requirement: Hotlist picker overlay
The desktop shell SHALL provide one searchable Favorites picker backed by bounded core favorite/folder queries and shared gateway commands. When `hotlist.go` requires a destination argument, including Ctrl+D, the shell SHALL open this picker rather than the generic name prompt. Search SHALL receive initial focus and the first eligible result SHALL be highlighted without moving DOM focus from the combobox. The picker SHALL always open on the Favorites view. It SHALL offer the views Favorites, Recent and Open tabs, plus Project and Suggested when those have something to show, each with its count where core reports one, and SHALL NOT offer an All view. Recent, suggested, project and open-tab folders SHALL NOT appear in the Favorites view while the search is empty. Changing the view SHALL keep the typed text. The picker SHALL support direct path entry, bounded asynchronous local completion and stable selected result identity. Workspace chords SHALL NOT execute behind it. Successful Add SHALL survive native desktop restart with the same stable identity and target.

The picker SHALL anchor to its invoking pane's path bar with window clamping or centered fallback, preserve target readability, separate result scrolling from fixed search/actions, and display names, distinguishing paths, sources and explicit pane intent. The first version SHALL preserve existing workspace-refresh typography/themes/icon conventions without treating the synthetic preview as approved pixel evidence.

#### Scenario: Ctrl+D opens the hotlist picker
- **WHEN** the user completes the chord bound to `hotlist.go` without a destination
- **THEN** the picker is visible on its Favorites view with search focused, lists only saved favorites, and no generic name prompt appears

#### Scenario: Recents are a separate view
- **WHEN** three favorites and seven recent folders exist and the picker opens
- **THEN** exactly the three favorites are listed, and choosing Recent lists the recent folders

#### Scenario: Add current then go
- **WHEN** the user adds the captured directory and selects its favorite
- **THEN** the stable-ID shared command navigates to that folder and no name collision can redirect it

#### Scenario: Added entry survives desktop restart
- **WHEN** the user adds the current directory, stops the desktop and restarts against the same store
- **THEN** the picker returns the same saved ID/label/target and can navigate there

Up, Down, PageUp, PageDown and, while the query is empty or Ctrl is held, Home and End SHALL move the highlight and scroll the highlighted result into view. A background refresh that keeps the same query and selection SHALL NOT change the user's scroll position. These keys and printable characters SHALL act on the search and results when a picker button has focus, except inside the actions menu, where the list keys move between its enabled actions. Escape SHALL step back once per press: close the actions menu, then clear a nonempty query, then close the picker. A failed Open's cause and recovery actions SHALL stay visible outside the scrolling results until the user retries, changes the query or selection, or resolves it; recording that failure SHALL NOT clear them.

#### Scenario: Highlight stays visible
- **WHEN** the user presses Down past the last visible result
- **THEN** the results scroll so the highlighted result is fully visible

#### Scenario: Escape clears the query before closing
- **WHEN** the picker has typed text and the user presses Escape twice
- **THEN** the first press clears the text and shows the unfiltered results, and the second closes the picker

#### Scenario: Failed open stays explained
- **WHEN** Enter opens a favorite whose folder is missing and core records the failure
- **THEN** the cause with its retry and repair actions remains visible in the picker

#### Scenario: Background results do not move Enter
- **WHEN** an update arrives after the user establishes a result selection
- **THEN** selection stays on that identity; if it disappears, activation is disabled until the user deliberately selects a replacement

### Requirement: The Favorites quick menu is a compact accessible menu
The desktop SHALL render the core quick-menu view as a menu anchored under the invoking toolbar chevron, or under the active pane's header when invoked by command or chord. It SHALL be clamped inside the viewport, between 16rem and 28rem wide, and scroll internally when taller than the available height.

Semantics: the menu SHALL use `role="menu"`. Each section SHALL be a `role="group"` named by its section title, with separators between sections. Rows SHALL be single-line menu items showing the label, a truncated secondary path, the slot digit (exposed as `aria-keyshortcuts`) and any live favorite chord. The full target SHALL be available as the accessible description and tooltip. The captured tab's current folder, if it is a displayed favorite, SHALL carry `aria-current`.

Keyboard: the menu SHALL support ArrowUp/ArrowDown with wrap, Home/End, and Enter/Space to activate. Digits 1–9 SHALL activate slotted favorites. Other printable characters SHALL move focus to the next item whose label starts with that character and SHALL never activate. Escape SHALL close the menu and restore focus to its invoker. Tab SHALL close it and continue normal focus order. A pointer press outside SHALL close it without activating anything behind it.

Activation: Enter or a click SHALL open the destination in the captured tab and focus that pane. The picker-scoped new-tab and other-pane bindings from 8b SHALL apply with the same semantics. More… SHALL open the full picker for the same captured pane on the Favorites view with an empty query.

Lifecycle: while the menu is open, workspace chords SHALL NOT execute. The menu SHALL NOT change under the pointer when a background update arrives. An activation whose favorite has disappeared SHALL show the typed error inline and keep the menu open.

States: an empty store SHALL show a disabled "No favorites yet" item and More…. An unavailable store SHALL show a disabled diagnostic item and More…. The menu SHALL NOT list recent or suggested folders.

#### Scenario: Mouse user opens a favorite in two clicks
- **WHEN** the user clicks the Favorites chevron and then a favorite row
- **THEN** the captured pane navigates to that favorite, the menu closes and focus is in that pane

#### Scenario: Digit opens a slotted favorite beyond the cap
- **WHEN** the menu is open and the user presses 3, which is assigned to favorite 30
- **THEN** favorite 30 opens in the captured tab although its row was not displayed

#### Scenario: Letters only move focus
- **WHEN** the menu is open and the user presses `d`
- **THEN** focus moves to the next item whose label starts with `d` and nothing is activated

#### Scenario: More opens the picker for the same pane
- **WHEN** the menu was opened while the left pane was active and the user chooses More…
- **THEN** the full picker opens for the left pane on the Favorites view with an empty search

#### Scenario: Escape restores focus
- **WHEN** the menu was opened from the chevron and the user presses Escape
- **THEN** the menu closes, focus returns to the chevron and no workspace command ran

### Requirement: The Favorites picker presents places explicitly
Picker rows for pairs SHALL be one line showing the label and both targets, left first, and SHALL appear in their saved place among folder favorites. The detail line of a selected pair SHALL show both full targets with their Left and Right side labels and each side's preset summary. When a pair row is selected, Enter, a single click and Open SHALL run the default new-tabs activation. The Open menu SHALL also offer Open in current tabs and Open swapped. Each action SHALL name which pane receives which target before it runs.

The detail line of a selected single-folder favorite with a preset SHALL show a concise summary, for example the sort column and direction, the filter, hidden files and Newest file.

Group headings SHALL offer Open as tabs with the eligible count, and the Open menu of any favorite in a group SHALL offer the same action by group name. When more than 16 entries are eligible, the action SHALL first ask for confirmation, stating that the first 16 of the eligible count will open.

A menu beside Add current folder SHALL offer Add both panes as pair, capturing both panes' active folders at invocation.

Accessible names SHALL announce the record kind, both sides and targets, and the preset summary. No new global chord SHALL be added.

#### Scenario: Pair row states both destinations
- **WHEN** a pair appears in the picker opened from the right pane
- **THEN** its detail line, accessible name and Open menu state which folder opens in the left pane and which in the right, independent of the invoking pane

#### Scenario: Oversized group asks first
- **WHEN** Open group as tabs is chosen for a group with 23 eligible entries
- **THEN** a confirmation states that the first 16 of 23 will open, and cancelling creates no tab

### Requirement: Favorites show recorded health without probing
The picker and the manager SHALL present each favorite's recorded health from the shared observation. When the latest outcome was a failure, a picker row SHALL show a short warning naming the cause, for example "Not found", and the selected row's detail line and the manager SHALL show the cause and day, for example "Couldn't open · Folder not found · 2 days ago". Otherwise the detail line and the manager SHALL show "Opened today" or the relative last-success day, picker rows SHALL show nothing, and nothing SHALL be shown when no outcome is recorded. Health SHALL be worded as a past observation, never as a live status. It SHALL NOT rely on color alone, and it SHALL be included in each row's accessible description. The manager SHALL also show the identity status: "Follows renames and moves on this volume", or the unsupported reason, or that it will be recorded on the next successful open, or that it does not apply to remote favorites. Opening the picker or the manager SHALL NOT trigger identity, file-system or network calls.

#### Scenario: Failed favorite shows its recorded cause
- **WHEN** the picker opens and a favorite's latest recorded outcome is a not-found failure from yesterday
- **THEN** its row carries a "Not found" warning, its accessible description and, when selected, the detail line state that it could not be opened yesterday because the folder was not found, and no file-system call was made

#### Scenario: Unsupported volume is explained in the manager
- **WHEN** the manager shows a favorite on a FAT-family volume
- **THEN** the favorite's details state that it cannot follow renames or moves on that file system

## REMOVED Requirements

### Requirement: The Favorites & folders picker presents Suggested destinations
**Reason**: Suggestions are no longer listed between favorites and recents.
**Migration**: Replaced by "Suggested destinations have their own picker view".

### Requirement: The Favorites picker shows a Project section
**Reason**: Project places are no longer listed under favorites before typing.
**Migration**: Replaced by "Project places have their own picker view".
