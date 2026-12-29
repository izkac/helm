# directory-compare Specification

## Purpose
Compares the active and inactive pane listings in place (`Shift+F2`) by marking entries that are unique or strictly newer in each pane without performing extra disk reads.

## Requirements

### Requirement: Shift+F2 marks unique and newer entries in both panes
Quickthorn SHALL expose `panel.compare_dirs` to compare the loaded entries of the left and right panes by basename. In each pane, Quickthorn SHALL select regular files that are absent from the opposite pane or have a strictly newer known modification time than the matching file in the opposite pane. Entries with unknown timestamps on either side SHALL NOT be assumed newer. `..` SHALL never be selected. Comparison MUST NOT perform blocking filesystem reads or mutate files.

#### Scenario: Unique and newer files are marked in their respective panes
- **WHEN** the left pane has `only-left.txt`, `shared.txt` (mtime 200), and `same.txt` (mtime 100), and the right pane has `only-right.txt`, `shared.txt` (mtime 100), and `same.txt` (mtime 100), and `panel.compare_dirs` runs
- **THEN** the left pane selects `only-left.txt` and `shared.txt`, the right pane selects `only-right.txt`, and `same.txt` is unselected in both panes

#### Scenario: Missing timestamps are never falsely treated as newer
- **WHEN** `shared.txt` has a known mtime on the left and no mtime on the right, and `panel.compare_dirs` runs
- **THEN** `shared.txt` is not marked as newer in either pane

### Requirement: Same-source entries compare by content identity

When both panes list entries from the same content-identity source, such as two revisions of one Git repository, Directory Compare SHALL compare matching regular files by content identity instead of modification time and SHALL mark differing files in both panes. When only one side has a content identity, Directory Compare SHALL mark only unique entries and report that a content comparison needs Directory Sync. Comparison SHALL remain free of file reads.

#### Scenario: Two revisions

- **WHEN** the left pane shows tag `v1`, the right pane shows tag `v2`, and `a.txt` changed between them while `b.txt` did not
- **THEN** `a.txt` is marked in both panes and `b.txt` in neither

#### Scenario: Revision against disk

- **WHEN** one pane shows a revision and the other a local folder
- **THEN** only entries unique to one side are marked and Quickthorn reports that content comparison needs Directory Sync
