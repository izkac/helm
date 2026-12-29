# vcs-svn-changes Specification

## Purpose
Let users inspect and navigate SVN working-copy changes from any Quickthorn client, ask the server for out-of-date paths and lock owners only on request, and control whether Quickthorn may run SVN.

## Requirements

### Requirement: Inspect SVN working-copy changes

Quickthorn SHALL expose working-copy-wide SVN changes from a nested local folder in a separate read-only view with working-copy root, repository URL and scan state. Each row SHALL keep content and property state as separate fields.

#### Scenario: Mixed local changes

- **WHEN** a user opens SVN changes in a working copy with a content edit, a property-only edit, a scheduled delete, a missing file, an unversioned file and a tree conflict
- **THEN** the view lists each path once in pages, with the property-only edit marked only in the property field and the scheduled delete distinct from the missing file

#### Scenario: Externals and switched paths

- **WHEN** the working copy contains an external definition and a switched subtree
- **THEN** the view marks the external boundary and the switched path, and changes inside the external identify the external's working-copy root

#### Scenario: Refresh and page

- **WHEN** a user pages or refreshes
- **THEN** paging reads the last successful result, refresh marks it refreshing or stale on failure, repeated refreshes coalesce, and older scans cannot replace newer data

#### Scenario: Missing SVN

- **WHEN** no `svn` executable can run
- **THEN** the view reports unavailable with a hint about installing command-line tools, and directory listing remains usable

#### Scenario: Jump

- **WHEN** a user jumps to a changed file that still exists
- **THEN** Quickthorn reveals it in the owning pane and preserves the other pane

### Requirement: Server status is explicit

Quickthorn SHALL contact the SVN server only when the user requests a server check. Local lock tokens SHALL be shown as local state; the current lock owner SHALL be reported only from a server check, labelled with the time it was taken.

#### Scenario: Local scan stays offline

- **WHEN** the changes view opens or refreshes
- **THEN** no command that contacts the repository runs

#### Scenario: Server check reports locks and out-of-date paths

- **WHEN** the user runs a server check
- **THEN** rows gain out-of-date markers and server lock owners, paths that are out of date or locked on the server with no local change are listed too, and an authentication failure is reported as a typed outcome without prompting or storing credentials

### Requirement: SVN has its own enable preference

Quickthorn SHALL persist `vcs.svn` independently of `vcs.git`, default it to disabled, show its control only when `svn` is installed, and check it before any SVN process starts.

#### Scenario: Disable during a scan

- **WHEN** SVN is disabled while a scan or server check is running
- **THEN** Quickthorn cancels the process, discards its results and refuses further SVN actions from every entry point

### Requirement: Local working-copy badges in ordinary panes

With SVN enabled, local listings SHALL discover working copies asynchronously and expose row-aligned SVN content, properties, tree conflicts and folder rollups. Panes SHALL use the Git status palette for equivalent states, show N for unversioned entries and prefer direct folder status over a rollup.

#### Scenario: Mixed listing

- **WHEN** A user browses a working copy with an unversioned folder and a property-only modification
- **THEN** the folder shows N and the modified property appears in the status description after the local scan completes
