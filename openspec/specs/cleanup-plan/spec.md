# cleanup-plan Specification

## Purpose
Decide, without changing anything, which managed folders could be set aside, which must be kept and which are only reported, and explain each verdict in a plan that can be saved and checked later.

## Requirements

### Requirement: Plans change nothing and explain every verdict

`quickthorn-cli managed plan` SHALL give each managed folder a verdict of `keep`, `quarantine` or `report-only` with its reasons and expected bytes, and SHALL be able to save the plan with folder identities, the configuration revision and an expiry. Planning SHALL NOT modify any file.

#### Scenario: Saved plan

- **WHEN** the user runs `managed plan --out plan.json`
- **THEN** the file lists each folder's identity, verdict, reasons and bytes, and no managed folder has changed

### Requirement: Only expired leased folders can be quarantined

Only a folder with a valid lease, of a kind that allows quarantine, past its retention SHALL receive `quarantine`. Folders of kind `cache` SHALL NOT receive `quarantine` by age. Folders without a valid lease SHALL be `report-only`.

#### Scenario: Unleased folder

- **WHEN** an old folder in a root has no lease
- **THEN** its verdict is `report-only`

### Requirement: Safety checks cannot be weakened

The planner SHALL block a folder that is pinned, reached through or contains a link, outside its expected volume, bound to a different path, used by a live process, holding open files, or containing Git work that is dirty, unmerged, unpushed or unreachable. A check that cannot run SHALL block the folder with its reason. Configuration SHALL be able to add `never_touch` patterns and SHALL NOT be able to disable a check.

#### Scenario: Live process

- **WHEN** an expired folder is the working directory of a running process
- **THEN** its verdict is `keep` with an in-use reason

#### Scenario: Junction inside the folder

- **WHEN** an expired folder contains a junction or symlink
- **THEN** its verdict is `keep` with a link reason

#### Scenario: Dirty worktree

- **WHEN** an expired folder holds a Git worktree with uncommitted changes
- **THEN** its verdict is `keep` with a Git reason

#### Scenario: Repository without a working tree inside the candidate

- **WHEN** an expired folder contains or is a Git repository whose working tree is absent or outside that folder
- **THEN** its verdict is `keep` with a Git reason

#### Scenario: Probe unavailable

- **WHEN** the process probe is unsupported on the current platform
- **THEN** affected folders are blocked and the reason says the check could not run

### Requirement: Open-file checks are honest per platform

Where the platform cannot prove that no file in a folder is open, the plan SHALL mark the open-file check as best effort.

#### Scenario: Linux plan

- **WHEN** a plan is made on Linux
- **THEN** each quarantine verdict marks the open-file check as best effort
