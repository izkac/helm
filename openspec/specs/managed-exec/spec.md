# managed-exec Specification

## Purpose
TBD - created by archiving change managed-exec-and-project-rules. Update Purpose after archive.

## Requirements

### Requirement: Exec runs a command in its own session

`quickthorn-cli managed exec -- <argv>` SHALL allocate a session folder and environment, run the arguments as an argv vector without a shell, and exit with the command's exit code.

#### Scenario: Exit code

- **WHEN** the command exits with code 3
- **THEN** `managed exec` exits with code 3 and the lease records the end and the code

### Requirement: Exec cleans up only its own children

When the command ends, Quickthorn SHALL stop processes that remain in that command's job object or process group and SHALL NOT stop any other process. If the command escapes supervision, the session SHALL stay open with a reason.

#### Scenario: Leftover child

- **WHEN** the command starts a background child and exits
- **THEN** the child is stopped and unrelated processes keep running

#### Scenario: Breakaway

- **WHEN** a child process leaves the job object
- **THEN** the lease has no end time and the report says supervision was lost
