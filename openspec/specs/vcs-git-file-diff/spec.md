# vcs-git-file-diff Specification

## Purpose
TBD - created by archiving change git-quick-view-diff. Update Purpose after archive.

## Requirements

### Requirement: Staged and unstaged diffs for a file

Quickthorn SHALL compare a changed file in a local Git worktree as staged (`HEAD` to index) or unstaged (index to working tree) through the existing diff session. A file with both kinds of edits SHALL offer both. Blob reads SHALL be bounded by a size cap.

#### Scenario: Partially staged file

- **WHEN** a file was edited, staged, and edited again
- **THEN** the staged diff shows only the first edit and the unstaged diff shows only the second

#### Scenario: Added and deleted files

- **WHEN** the file is new in the index or deleted on disk
- **THEN** the missing side is treated as empty and the diff is labelled accordingly

#### Scenario: Oversized blob

- **WHEN** a blob exceeds the size cap
- **THEN** Quickthorn reports the limit and does not diff that side

### Requirement: File history in bounded pages

Quickthorn SHALL list commits that touched the selected file in pages, following renames, and SHALL let the user view the file at a listed commit or diff it against its parent.

#### Scenario: Renamed file

- **WHEN** a file was renamed in a later commit
- **THEN** history lists commits from before and after the rename with the path used in each

#### Scenario: Cursor moves during a request

- **WHEN** the cursor moves while a history request runs
- **THEN** the outstanding request is cancelled before the next one starts

### Requirement: Blame is explicit and windowed

Quickthorn SHALL run blame only on explicit request, for a bounded line range, and SHALL allow cancellation.

#### Scenario: Blame visible lines

- **WHEN** the user requests blame for lines 1 to 40
- **THEN** Quickthorn reports the commit, author and date for those lines only
