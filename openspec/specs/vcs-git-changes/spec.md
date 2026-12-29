# vcs-git-changes Specification

## Purpose
Let users inspect and navigate worktree changes from any Quickthorn client, with explicit control over whether Quickthorn may run Git.

## Requirements

### Requirement: Inspect Git worktree changes

Quickthorn SHALL expose worktree-wide changes from a nested local folder in a separate read-only view with branch and scan state.

#### Scenario: Mixed changes

- **WHEN** a user opens the changes view in a worktree
- **THEN** the view shows paged records with separate staged and unstaged markers, untracked, deleted and conflicted files, and both paths of a rename.

#### Scenario: Refresh and page

- **WHEN** a user requests another page or manually refreshes
- **THEN** paging continues to read the last successful result and refresh marks it as refreshing or stale on failure. Repeated refreshes coalesce, and older scans cannot replace newer data.

#### Scenario: Missing Git

- **WHEN** Git cannot run
- **THEN** the view reports unavailable and directory listing remains usable.

#### Scenario: Jump

- **WHEN** a user jumps to a changed file that still exists
- **THEN** Quickthorn reveals it in the owning pane and preserves the other pane.

#### Scenario: Jump through a worktree alias

- **WHEN** a pane opens Git Changes through a directory alias for the worktree and jumps to an existing file reachable through that alias
- **THEN** Quickthorn shares the canonical worktree scan, keeps the visible alias in the owning pane, and can refresh that directory.

#### Scenario: An unrepresentable filename

- **WHEN** a Git filename cannot be represented natively
- **THEN** its change remains visible alongside the other rows, and Quickthorn refuses to jump using its display text.

### Requirement: Enable VCS integrations independently

Quickthorn SHALL persist a separate enable preference for each supported VCS integration. Settings SHALL show controls only for installed integrations. Git defaults to disabled when its preference is absent. SVN and future providers SHALL have independent preferences and SHALL follow the same execution guard.

#### Scenario: Disable during a scan

- **WHEN** Git is disabled while discovery or a scan is in flight
- **THEN** Quickthorn discards its results and prevents any further discovery, scans, or Git actions through every entry point.

#### Scenario: Enable again

- **WHEN** the user enables installed Git again
- **THEN** the changes action becomes available and opens with fresh status.
