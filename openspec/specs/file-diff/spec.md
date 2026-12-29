# file-diff Specification

## Purpose
Provides a bounded, cancellable, VFS-generic side-by-side text and binary file comparison session (`compare.files`) reachable through core queries, `quickthorn-cli`, desktop, and TUI.

## Requirements

### Requirement: Diff session compares any two readable VFS files with bounded windows
Quickthorn SHALL expose `compare.files` to open a `DiffSession` over any two readable VFS paths (local, archive, or remote). When paths are omitted, Quickthorn SHALL default to the two selected files in the active pane, or the cursor files in the left and right panes. Diff computation MUST run asynchronously with cancellation support and expose results through bounded window queries (`Query::DiffWindow`) without returning full files across the API.

Implicit input paths SHALL preserve native filenames. To change options, a caller SHALL be able to restart the current comparison by supplying its session ID without explicit paths. A stale session ID SHALL be refused.

#### Scenario: Text diff identifies changed lines and hunk positions
- **WHEN** `compare.files` compares two text files differing on line 12 and line 48
- **THEN** `Query::DiffWindow` reports aligned diff rows with exactly two difference hunks and supports jumping to next/previous hunk

#### Scenario: Large binary diff streams without full-file load
- **WHEN** `compare.files` compares two binary files (or files exceeding the text-diff size limit)
- **THEN** Quickthorn compares them in bounded chunks, reports differing byte offsets in hex diff windows, and does not load either full file into memory

#### Scenario: Ignore-whitespace option hides whitespace-only differences
- **WHEN** two text files differ only in trailing spaces and `compare.files` runs with `ignore_whitespace = true`
- **THEN** the diff session reports zero differing hunks

#### Scenario: Starting and restarting a comparison preserves a native filename
- **WHEN** a selected file and another file have the same displayed name and the user changes comparison options
- **THEN** Quickthorn compares the selected native file both times
