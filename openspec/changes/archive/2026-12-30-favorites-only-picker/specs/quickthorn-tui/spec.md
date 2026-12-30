## ADDED Requirements

### Requirement: The terminal picker lists favorites under foldable groups
The terminal Favorites picker SHALL render core's outline: one row per result, group headings with their counts in place, pairs in their saved place, and matches that are not favorites under a Not in favorites heading while text is typed. It SHALL NOT keep its own grouping, ordering or fold state. F2 and the picker's own shortcut SHALL switch to the next view in the same order as the desktop.

With an empty search, Left SHALL fold the selected entry's group and Right or Enter SHALL unfold a folded one, except that Left and Right SHALL keep choosing a side while a pair with a dynamic side is selected. Up and Down SHALL skip unfolded headings and stop on folded ones. The new-tab action on a folded heading SHALL open the group as tabs, keeping the existing confirmation above the tab limit, and the same action SHALL be reachable from a selected member. Every one of these actions SHALL have a visible hint and work without modifier combinations that some terminals cannot report. Group jumps with Ctrl+Up and Ctrl+Down MAY be offered in addition.

#### Scenario: Terminal and desktop agree
- **WHEN** a group is folded in the desktop picker and the terminal is then started against the same favorites file
- **THEN** its Favorites picker shows the same headings, counts, order and folded group

#### Scenario: Recents by pressing the shortcut twice
- **WHEN** the release TUI binary receives Ctrl+D twice over a real PTY
- **THEN** the picker shows the Recent view, and the first press had listed only favorites

#### Scenario: Narrow terminal keeps its place
- **WHEN** an 80-column terminal with a grouped list is resized while a favorite is selected
- **THEN** the same favorite stays selected and its full target can still be inspected

## MODIFIED Requirements

### Requirement: Terminal favorites use the completed shared navigation contract
The TUI SHALL expose a search-first Favorites picker through the live hotlist binding and command discovery after workspace-favorites-navigation completes. It SHALL consume core's bounded favorite/folder/completion observations and explicit captured pane/tab intents, opening on a Favorites view that lists only saved favorites, with Recent, Open tabs and, when available, Project and Suggested as further views and no All view, exact target inspection, stable selected IDs and visible current/new/other/existing-tab actions. Other-pane actions SHALL preserve source focus/selection. The terminal SHALL use shared record identity, ranking, session recents and quick-key assignments and SHALL NOT maintain its own favorite store or ranking implementation. Terminal-safe action bindings SHALL remain discoverable when a terminal cannot distinguish proposed desktop modifiers.

#### Scenario: Terminal opens the other pane without losing source selection
- **WHEN** the user finds a favorite in the terminal picker and selects Open in other pane
- **THEN** the exact captured destination listing changes while the source folder, focus and selected entries are preserved

#### Scenario: Resize keeps an identifiable selection
- **WHEN** the terminal resizes while searching duplicate-label favorites
- **THEN** query and selected stable ID persist, the distinguishing full target remains inspectable and bounded query sizes follow the new viewport

### Requirement: Terminal picker shows project places
The terminal Favorites picker SHALL render the invoking pane's project results as a Project view headed with the project root folder name, with a Project marker, label, relative target and group on each row, from the same bounded core queries used by the desktop. Project places SHALL NOT be listed in the Favorites view while the search is empty. Pending, invalid and disabled statuses SHALL render as one status line; invalid SHALL expose its diagnostics and the show-file action. Activation SHALL use the picker's existing destination modes and shared commands, and Add to favorites SHALL dispatch the shared command. The TUI SHALL NOT perform its own discovery or read project files.

#### Scenario: Terminal project navigation
- **WHEN** a PTY session inside a fixture project opens the picker, filters Project and activates a place
- **THEN** the pane lists the target folder and the rendered picker showed the project name, relative target and Project marker

#### Scenario: Invalid project in the terminal
- **WHEN** the invoking pane's project file is invalid
- **THEN** the picker shows one status line with a diagnostics view and all other sources remain usable

### Requirement: The TUI presents Suggested destinations and suggestion controls
`quickthorn-tui` SHALL resolve `QUICKTHORN_FOLDER_SUGGESTIONS_FILE` or the core default suggestions path, and SHALL attach the store to its in-process workspace. A missing, corrupt, newer-version or undeletable store SHALL NOT prevent browsing, and SHALL remain available as a typed startup diagnostic.

The terminal Favorites picker SHALL offer the core Suggested view in the same place and with the same bounds as the desktop, SHALL label matching suggestions under Not in favorites while text is typed, and SHALL NOT list them in the Favorites view while the search is empty. Forget suggestion, Never suggest this folder and Add to favorites SHALL be available through the picker's row-action surface with visible hints, and SHALL reserve no global chord. The terminal Settings view SHALL expose the suggestion switch, the include switches, the exclusion list and Clear suggestions with confirmation, all through shared typed paths. The real TUI binary SHALL prove these workflows with persisted-file assertions.

#### Scenario: Suggested survives a TUI restart
- **WHEN** the TUI visits folders with an isolated suggestions file, exits, restarts and opens the picker
- **THEN** the Suggested view lists those folders in core rank order, and the Favorites view lists only favorites

#### Scenario: Corrupt store preserves browse
- **WHEN** the TUI opens with a malformed suggestions file
- **THEN** panes remain usable, the backup file exists, and the startup diagnostic names the recovery

#### Scenario: Forget from the terminal picker
- **WHEN** Forget suggestion is chosen on a Suggested row in the PTY acceptance loop
- **THEN** the row disappears and a fresh load of the suggestions file lacks that folder
