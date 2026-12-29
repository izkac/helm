# vcs-git-status-badges Specification

## Purpose
Show Git status for visible files and folders while keeping directory navigation responsive.

## Requirements

### Requirement: Ordinary panes show Git markers without delaying listing

When Git integration is enabled, local panes inside a Git worktree SHALL show a Git marker for each visible entry and a rollup for folders containing changes. Listing windows SHALL be returned without waiting for Git; markers SHALL arrive afterwards through an invalidation event. A marker SHALL keep index and worktree state separately.

#### Scenario: Listing before scan

- **WHEN** a pane opens a folder in a worktree whose scan has not finished
- **THEN** the window is returned immediately with the pane state pending and no row marked clean

#### Scenario: Markers after scan

- **WHEN** the scan completes
- **THEN** a modified file, a staged-and-modified file, an untracked file and a conflicted file each show their marker, and a folder with a changed descendant shows a rollup

#### Scenario: Non-local pane

- **WHEN** a pane shows an SFTP or archive folder
- **THEN** Quickthorn starts no Git process for it

### Requirement: Pane header shows Git state

The pane header SHALL show the branch or detached commit and the current, refreshing, stale or unavailable scan state. On desktop, initial pending discovery SHALL be silent. Git scan updates SHALL fit within the existing header height and preserve file-list keyboard focus.

#### Scenario: First visit to a folder

- **WHEN** a user enters a folder by double-click or Enter and moves the cursor while Git discovery is pending
- **THEN** the cursor moves immediately and a later badge update preserves the cursor, keyboard focus and the vertical position of the list

#### Scenario: Refresh failure

- **WHEN** a refresh fails after an earlier successful scan
- **THEN** the previous markers remain and the header shows them as stale

### Requirement: Ignored state is computed for visible entries only

Quickthorn SHALL determine ignored state only for entries in the requested windows, in batches, and SHALL NOT list all ignored files of a worktree. Dimming ignored entries SHALL be a separate setting.

#### Scenario: Large ignored folder

- **WHEN** a worktree has an ignored build folder with a million files and the user browses the root
- **THEN** Quickthorn checks only the visible root entries and the build folder shows as ignored

### Requirement: Pane badges distinguish new entries and status colors

File panes SHALL show a blue N for untracked files and entirely untracked folders, green for added, amber for modified, violet for copied or renamed, and a red ! for conflict. Versioned folders SHALL retain a neutral changed-descendant count.

#### Scenario: Mixed listing

- **WHEN** A pane contains a tracked folder with a new child and an entirely untracked folder
- **THEN** the tracked folder shows a count and the untracked folder shows N
