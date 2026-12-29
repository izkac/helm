# pane-layouts Specification

## Purpose
Choose a folder layout per tab while preserving the same cursor and selection.

## Requirements

### Requirement: Select a folder layout
Core SHALL expose Details, Compact, Tiles, Thumbnails and Space usage through the CLI and the desktop picker, retaining cursor and marks. Compact and Tiles SHALL move horizontally by one entry. Tiles SHALL move vertically by the reported column count. In Compact, plain Down SHALL visit occupied slots down each column from left to right, and Up SHALL follow the reverse path. Movement SHALL stop at the outer ends. A held arrow SHALL follow the same path as repeated presses.

#### Scenario: Cross a Compact column boundary
- **WHEN** eleven entries including the parent fill three columns in listing order
- **THEN** Down from slot 9 moves to slot 1 and Down from slot 10 moves to slot 2, counting from zero
- **AND** Up reverses each transition and Down from slot 8 stays there

#### Scenario: Browse many documents
- **WHEN** a desktop user selects Compact and then Tiles
- **THEN** Compact shows multiple columns of names and Tiles adds a larger icon, size and modification time

#### Scenario: Inspect space
- **WHEN** a user chooses Space usage on a local disk
- **THEN** Quickthorn reuses a covering scan or starts the existing scan and displays proportional bars, totals and progress
- **AND** unsupported locations do not start a scan

### Requirement: Automatic folder layouts
The boolean setting `ui.auto_view` SHALL default to false and be available in Settings and CLI dry runs. Automatic selection SHALL never start recursive scans.

#### Scenario: Automatic selection is enabled
- **WHEN** a user enters Pictures, Photos, Images or Screenshots, Downloads, or node_modules
- **THEN** the layout is respectively Thumbnails, Tiles or Compact, with Details elsewhere
- **AND** a manual pick takes precedence for that visit

#### Scenario: Automatic selection is disabled
- **WHEN** a user navigates between folders
- **THEN** the manually chosen ordinary layout follows the tab

### Requirement: Timeline folder view
The desktop picker and CLI SHALL offer Timeline for folder listings. Timeline SHALL keep the parent and folders first and order dated files by descending modification time. Core SHALL attach a group for each returned entry using local calendar dates. Groups SHALL NOT add selectable entries.

#### Scenario: Review recent files
- **WHEN** a user runs `view.timeline` or selects Timeline
- **THEN** dated files appear newest first in non-overlapping groups for Today, Yesterday, This week, Last week, This month, Last month and Older
- **AND** future dates and unknown dates have distinct labels

#### Scenario: Resume an ordinary view
- **WHEN** the user switches from Timeline to another layout
- **THEN** the previous sort, cursor identity and marks are retained
- **AND** choosing an explicit sort while in Timeline returns to Details with that sort

### Requirement: Space usage picker on local and system disks
The desktop SHALL offer Space usage for both Local and System disks in either pane and omit it for network and archive locations.

#### Scenario: Compare a secondary drive with the system drive
- **WHEN** Space usage is active on a local disk on the left and the right pane shows a system disk
- **THEN** the right picker offers Space usage and choosing it leaves the left view active

### Requirement: Full-width folder sections
Timeline and Grouped SHALL show full-width, non-selectable collapsible headings with counts and file byte totals from the filtered listing. Timeline SHALL omit the Period column. The parent SHALL remain outside the sections. Both layouts SHALL support folding one or all sections without losing marks. Arrow navigation SHALL skip folded entries.

#### Scenario: Collapse and restore
- **WHEN** a section containing a marked file is folded and expanded
- **THEN** the mark remains on that file and the heading stays reachable even when all sections are folded

#### Scenario: Listing spans multiple windows
- **WHEN** the viewport begins in the middle of a section
- **THEN** its heading remains available with the same count and total as at the start of the section

### Requirement: Grouped layout
The desktop picker and CLI SHALL offer Grouped with folders first and file sections by type, case-insensitive extension or size. Files within sections SHALL be newest first. Switching back to an ordinary view SHALL restore the user's sort.

#### Scenario: Change grouping
- **WHEN** the user switches from file type to extension or size
- **THEN** the current tab regroups the same files while retaining visible cursor identity and marks
