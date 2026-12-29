# vcs-git-worktrees Specification

## Purpose
TBD - created by archiving change git-stage-and-worktrees. Update Purpose after archive.

## Requirements

### Requirement: Open a sibling worktree in the opposite pane

Quickthorn SHALL list the worktrees of the current repository with their branch and state and SHALL open a chosen worktree in the opposite pane at the same folder relative to the worktree root. When that folder does not exist, Quickthorn SHALL open the worktree root and report the fallback. Opening a worktree SHALL NOT change any branch.

#### Scenario: Same relative folder

- **WHEN** the active pane is `src/parser` in the main worktree and the user opens a linked worktree
- **THEN** the opposite pane shows `src/parser` in the linked worktree

#### Scenario: Folder missing

- **WHEN** `src/parser` does not exist in the chosen worktree
- **THEN** the opposite pane shows the worktree root and Quickthorn reports the fallback

#### Scenario: Missing worktree path

- **WHEN** a listed worktree's path no longer exists
- **THEN** it is shown as missing and cannot be opened
