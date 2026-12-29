# vcs-git-revision-vfs Specification

## Purpose
TBD - created by archiving change git-revision-browse. Update Purpose after archive.

## Requirements

### Requirement: Open a Git revision as a read-only folder

Quickthorn SHALL open a commit, branch or tag of a local Git worktree as a read-only folder in a pane. A branch or tag SHALL be resolved to a commit ID when opened, and the pane SHALL keep showing that commit. The pane SHALL support listing, viewing, Find, File Diff and copying out, and SHALL refuse every write.

#### Scenario: Open a tag opposite

- **WHEN** the user opens tag `v1` from a nested folder
- **THEN** the opposite pane shows that folder as it was in `v1`, with the tag name and short commit ID in the header

#### Scenario: Branch moves after opening

- **WHEN** the branch shown in a pane receives a new commit
- **THEN** the pane still shows the commit resolved when it opened

#### Scenario: Copy out

- **WHEN** the user copies a file from the revision pane to a local folder
- **THEN** the copied bytes equal the stored blob

#### Scenario: Write refused

- **WHEN** the user tries to delete, rename or copy into the revision pane
- **THEN** Quickthorn refuses with a read-only reason

### Requirement: Revision entries never invent timestamps

Revision entries SHALL report size, mode and object ID, SHALL NOT report a modification time, and SHALL expose the object ID as content identity.

#### Scenario: Entry metadata

- **WHEN** a client lists a revision folder
- **THEN** each file has a size and content identity and no modification time

### Requirement: Special entries are explicit

Submodules SHALL appear as non-enterable entries with their recorded commit. Git LFS pointer files SHALL be labelled as pointers. An object missing from the local repository SHALL produce a typed unavailable error and SHALL NOT trigger a fetch.

#### Scenario: Partial clone

- **WHEN** a blob is missing locally
- **THEN** reading it fails as unavailable and no network command runs
