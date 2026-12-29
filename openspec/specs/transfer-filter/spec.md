# transfer-filter Specification

## Purpose
Lets a copy or move transfer only the files whose names match include patterns and skip excluded files and folders. The filter is applied once during the job's scan and reports truthful counts of what it left out.

## Requirements

### Requirement: A transfer filter uses basename wildcard lists shared with Find
Copy, Move, CopyTo and MoveTo requests SHALL accept an optional `TransferFilter` with three pattern lists: `include` (file patterns), `exclude_files` and `exclude_folders`, plus a `match_case` flag that defaults to case-insensitive. Each pattern SHALL be a basename wildcard where `*` matches any run and `?` matches one character, matched against the whole entry name with the same matcher Find uses for `exclude_files` / `exclude_folders`. Each list SHALL hold at most 64 patterns, each non-blank and at most 255 bytes, containing no path separator and no `;`. An invalid filter SHALL be refused with a typed error naming the field and index before a job exists. An absent filter, or one with all lists empty, SHALL behave exactly as an unfiltered transfer.

#### Scenario: Shared matcher gives the same answer as Find
- **WHEN** the pattern `*.LOG` is used case-insensitively as a transfer exclude and as a Find `exclude_files` pattern over the same names
- **THEN** both exclude exactly the same entries

#### Scenario: Invalid pattern creates no job
- **WHEN** a copy is submitted with `exclude_folders` containing `a/b`
- **THEN** submission is refused with an invalid-argument error naming `exclude_folders[0]`, and no job or queue entry exists

### Requirement: The filter text form follows Total Commander
Core SHALL parse a single-line filter text into a `TransferFilter`. The text is includes, optionally followed by `|` and excludes. Items are separated by `;` or whitespace, and double quotes keep a pattern containing spaces. An exclude ending in `\` or `/` SHALL be a folder exclude with the trailing separator removed. Other excludes are file excludes. Parsing SHALL perform no I/O. It SHALL return either the typed filter or a typed error naming the offending item. Every frontend SHALL use this one parser.

#### Scenario: TC-style text parses into typed lists
- **WHEN** the filter text is `*.txt *.doc | *.bak node_modules\ target/`
- **THEN** `include` is `*.txt`, `*.doc`, `exclude_files` is `*.bak`, and `exclude_folders` is `node_modules`, `target`

#### Scenario: Quoted pattern keeps its space
- **WHEN** the filter text is `"My Notes*.md"`
- **THEN** `include` holds the single pattern `My Notes*.md`

#### Scenario: Two separators are refused
- **WHEN** the filter text contains `|` twice
- **THEN** parsing fails with a typed error and no job is submitted

### Requirement: The filter is applied during the scan and prunes excluded folders
The scan SHALL apply the filter to every entry beneath each selected source and to selected top-level files. Selected top-level folders SHALL always be scanned as roots and SHALL NOT be excluded themselves. A file SHALL be planned only when `include` is empty or the file matches an include pattern, and it matches no `exclude_files` pattern. A folder matching `exclude_folders` SHALL NOT be listed, and nothing beneath it SHALL be planned. Excluded entries SHALL produce no plan item, no collision check, no conflict prompt and no undo effect. Filtering SHALL NOT read file content or request metadata beyond what the unfiltered scan reads.

#### Scenario: node_modules is never listed
- **WHEN** a copy of `/proj` runs with `exclude_folders = ["node_modules"]` against a FakeVfs tree whose `node_modules` holds 10,000 files
- **THEN** no file from `node_modules` is planned or copied, and the FakeVfs list counter shows `node_modules` was never listed

#### Scenario: An excluded file does not raise a collision
- **WHEN** a copy under the Ask policy excludes `*.bak` and the destination already holds `old.bak`
- **THEN** the job does not park on `old.bak`, and `old.bak` is unchanged

### Requirement: Filtered transfers create folders only for copied content
When a filter is active, the scan SHALL plan a destination folder only if at least one planned file or folder lies beneath it. Without an active filter, folder planning SHALL be unchanged and empty folders are still copied.

#### Scenario: Folders with nothing to copy are not created
- **WHEN** `/src` holds `a/x.txt` and `b/y.png` and a copy runs with `include = ["*.txt"]`
- **THEN** the destination gains `src/a/x.txt` and no `src/b` folder

#### Scenario: Unfiltered copies keep empty folders
- **WHEN** the same tree also holds an empty folder `c` and the copy runs with no filter
- **THEN** the destination gains `src/c` as today

### Requirement: Filter outcomes are counted truthfully
A filtered job SHALL report `files_excluded` (files the scan saw and left out), `folders_pruned` (excluded folders, whose contents are not known) and `folders_not_created` (folders left with nothing to copy). These counts SHALL be fixed-size job fields, available while running and after completion, and SHALL survive recovery. They SHALL NOT be reported as skipped conflict work or as failures. A job whose filter left nothing to copy SHALL complete cleanly with zero items and its counts, not fail.

#### Scenario: Counts distinguish pruned folders from excluded files
- **WHEN** a copy excludes `*.tmp` (3 matching files) and `cache` folders (2 folders)
- **THEN** the job reports `files_excluded = 3` and `folders_pruned = 2`, and its skipped and failed counts are zero

#### Scenario: Nothing matched
- **WHEN** a copy with `include = ["*.iso"]` finds no matching file
- **THEN** the job ends `Completed` with zero copied items, and its summary says the filter matched nothing

### Requirement: A filtered move never removes a folder that still holds entries
When a Move or MoveTo carries an active filter, the engine SHALL NOT rename a selected folder as a whole. It SHALL move each planned file individually, by rename where the provider allows and by copy-then-delete otherwise. It SHALL create destination folders as planned and remove a source folder only if it is empty after its planned files have moved. A source folder still holding excluded entries SHALL remain, and the job SHALL report it.

#### Scenario: Excluded files stay behind with their folder
- **WHEN** `/src/app` holds `main.rs` and `debug.log`, and a move of `/src/app` runs with `exclude_files = ["*.log"]`
- **THEN** `/dst/app/main.rs` exists, `/src/app/debug.log` and `/src/app` remain, and the job reports one folder kept because it still holds entries

### Requirement: The filter is drivable from quickthorn-cli
`quickthorn-cli copy` and `quickthorn-cli move` SHALL accept `--filter <TEXT>` and the typed `--include`, `--exclude-files`, `--exclude-folders` (each `;`-separated) and `--match-case` flags. Combining `--filter` with typed flags SHALL be refused as contradictory. With `--json`, the terminal summary SHALL include the filter counts.

#### Scenario: CLI product loop excludes a folder
- **WHEN** `quickthorn-cli copy --queue Q --wait --json --filter "| node_modules\\" /proj /dst` runs against a fixture tree
- **THEN** `/dst/proj` holds every file outside `node_modules`, no `node_modules` folder exists there, and the JSON summary reports `folders_pruned = 1`
