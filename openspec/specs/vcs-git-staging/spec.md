# vcs-git-staging Specification

## Purpose
TBD - created by archiving change git-stage-and-worktrees. Update Purpose after archive.

## Requirements

### Requirement: Stage and unstage whole files

Quickthorn SHALL stage and unstage marked whole files in a local Git worktree through the installed Git and SHALL show the resulting state from a new scan. Quickthorn SHALL NOT discard, commit or stage partial files.

#### Scenario: Stage marked files

- **WHEN** the user marks two modified files and stages them
- **THEN** Git reports both as staged and the view shows them staged after the rescan

#### Scenario: Unstage

- **WHEN** the user unstages a staged file
- **THEN** its edits remain in the working tree and the view shows it unstaged

#### Scenario: Git error

- **WHEN** the index is locked by another process
- **THEN** Quickthorn reports Git's error with the affected files and changes nothing else

### Requirement: Overwriting staged edits needs confirmation

Before staging files that have both staged and unstaged edits, Quickthorn SHALL name those files and require confirmation, stating that their staged version will be replaced and that Quickthorn cannot undo index changes.

#### Scenario: Declined confirmation

- **WHEN** the user declines
- **THEN** no Git command runs and the index is unchanged
