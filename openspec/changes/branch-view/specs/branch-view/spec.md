## Purpose

Provides Total Commander-style flattened recursive directory browsing (`Ctrl+B` and `Ctrl+Shift+B`) as a bounded, cancellable tab overlay supporting all standard file operations.

## ADDED Requirements

### Requirement: Branch View flattens descendant files into a bounded tab overlay
Quickthorn SHALL expose `panel.branch_view_toggle` (rooted at the active tab's current directory) and `panel.branch_view_selected` (rooted at the currently selected subdirectories). Entering Branch View SHALL walk descendant files asynchronously off the listing path without following directory symlink cycles, exposing rows through bounded listing windows while preserving the tab's underlying folder route. Each row SHALL carry its exact `VPath` and `relative_path` from the branch root. Toggling `panel.branch_view_toggle` while active SHALL exit Branch View and restore the tab's underlying folder view.

#### Scenario: Ctrl+B lists files from nested subdirectories with relative paths
- **WHEN** a folder `/proj` contains `top.txt`, `sub/a.txt`, and `sub/deep/b.txt`, and `panel.branch_view_toggle` is dispatched
- **THEN** bounded window queries return all three files with relative paths `top.txt`, `sub/a.txt`, and `sub/deep/b.txt` and distinct `EntryId`s

#### Scenario: Selected-subfolders Branch View scopes walk to selected folders only
- **WHEN** `dirA/` and `dirB/` exist, only `dirA/` is selected, and `panel.branch_view_selected` runs
- **THEN** only descendant files under `dirA/` appear in the Branch View listing

#### Scenario: Symlink cycle does not hang Branch View
- **WHEN** a directory tree contains a symlink pointing to an ancestor directory and Branch View walks it
- **THEN** the walk terminates cleanly without infinite recursion or panic

### Requirement: Branch View supports standard file operations with unambiguous identity
In Branch View, `file.view`, `file.edit`, `file.copy`, `file.move`, `file.trash`, `file.delete_permanent`, `file.rename`, and `file.multi_rename` SHALL target each selected row's exact source `VPath`. When `file.copy` or `file.move` targets files with colliding basenames from different subfolders in flat mode, every collision SHALL follow `ConflictPolicy`. When `preserve_relative_paths` is enabled, destinations SHALL recreate each source's relative subdirectory under the target destination.

#### Scenario: Copy with preserve_relative_paths recreates directory structure
- **WHEN** `sub/a.txt` and `other/a.txt` are selected in Branch View rooted at `/proj` and copied to `/backup` with `preserve_relative_paths = true`
- **THEN** `/backup/sub/a.txt` and `/backup/other/a.txt` are both created without collision

#### Scenario: Flat copy of colliding basenames invokes ConflictPolicy
- **WHEN** `sub/a.txt` and `other/a.txt` are copied from Branch View to `/backup` with `preserve_relative_paths = false` and `ConflictPolicy::Ask`
- **THEN** the second `a.txt` parks on a conflict question rather than silently overwriting the first
