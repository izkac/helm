## ADDED Requirements

### Requirement: Find supports staged, bounded duplicate file discovery
`FindCriteria` SHALL accept an optional `duplicates` specification with match axes (`same_name: bool`, `same_size: bool`, `same_content: bool`) and `include_empty: bool` (default `false`). When `same_content` is enabled, Quickthorn SHALL eliminate unique sizes before reading file content and SHALL use bounded chunked streaming hashing with cancellation support. Matching hits SHALL be emitted grouped by a stable `duplicate_group_id` containing only groups with at least two files, queryable through the existing bounded Find result window and Feed-to-listbox overlay.

#### Scenario: Duplicate content search groups identical files without reading unique sizes
- **WHEN** a tree contains two byte-identical 10 KiB files `a.dat` and `sub/copy.dat`, a different 10 KiB file `diff.dat`, and a unique 7 KiB file `solo.dat`, and Find runs with `same_size = true, same_content = true`
- **THEN** Find emits one duplicate group containing `a.dat` and `sub/copy.dat`, omits `diff.dat` and `solo.dat`, and never reads bytes from `solo.dat`

#### Scenario: Stopping duplicate find cancels hashing cleanly
- **WHEN** `find.stop` is dispatched during content hashing
- **THEN** hashing halts within a bounded chunk boundary and the session closes or retains only completed groups truthfully

### Requirement: Duplicate selection helpers mark extras without deleting files
When a pane displays grouped duplicate Find results, Quickthorn SHALL expose `select.duplicates_keep_oldest`, `select.duplicates_keep_newest`, and `select.duplicates_keep_first` to mark all-but-one entry per duplicate group for user review. When timestamps are tied or unknown for oldest/newest selection, Quickthorn SHALL skip that group rather than guessing which copy to mark. These commands MUST NOT delete or mutate files.

#### Scenario: Keep-oldest marks only the newer duplicate in each group
- **WHEN** a duplicate group contains `old.jpg` (mtime 100) and `new.jpg` (mtime 200) in a fed duplicate listbox and `select.duplicates_keep_oldest` runs
- **THEN** `new.jpg` is selected, `old.jpg` remains unselected, and neither file is mutated
