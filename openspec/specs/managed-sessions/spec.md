# managed-sessions Specification

## Purpose
Give each shell or agent session its own leased temporary folder and the environment that points tools at managed locations, and record when the session ends.

## Requirements

### Requirement: Sessions get their own folder and environment

`quickthorn-cli managed env` SHALL create a session folder with a lease in an allocate root before returning, and SHALL print `TMP`, `TEMP`, `TMPDIR`, `QUICKTHORN_SESSION_DIR` and the active profiles' variables quoted for the requested shell, or as JSON. Concurrent sessions SHALL receive distinct folders. When the environment already names a session (`QUICKTHORN_SESSION_ID` and `QUICKTHORN_SESSION_DIR`) whose lease exists, matches the id and has no end time, `managed env` SHALL return that session's folder and variables, re-expanded for the requested repository, and SHALL NOT create a new folder.

#### Scenario: Two agents at once

- **WHEN** two agents run `managed env` at the same time
- **THEN** each receives a different, existing session folder

#### Scenario: Path with spaces

- **WHEN** the root path contains spaces and quotes
- **THEN** the printed assignments set the exact path in every shell that can represent the value

#### Scenario: Value cannot be exported to cmd

- **WHEN** cmd output is requested and an environment value contains a double quote, percent sign or newline
- **THEN** the command refuses the value with an error naming the variable and suggesting `--shell json` or `--shell pwsh`

#### Scenario: Nested shell reuses the session

- **WHEN** a shell that already received a session starts a child shell whose profile hook runs `managed env` again
- **THEN** the child receives the same `QUICKTHORN_SESSION_DIR` and no new session folder is created

#### Scenario: Closed inherited session

- **WHEN** the inherited session's lease has an end time
- **THEN** `managed env` creates a new session

### Requirement: Each worktree gets its own build folder

When a repository is given and the cargo profile is active, `managed env` SHALL set `CARGO_TARGET_DIR` to a folder derived from that worktree's canonical path.

#### Scenario: Two worktrees

- **WHEN** sessions are started for two worktrees of the same repository
- **THEN** their `CARGO_TARGET_DIR` values differ and stay the same across sessions in the same worktree

### Requirement: Sessions can be closed

`quickthorn-cli managed close` SHALL record the end time in the session's lease. A session without an end time SHALL be reported as open.

#### Scenario: Closed session

- **WHEN** a session is closed
- **THEN** the report shows it as ended with its end time

### Requirement: Automatic tool wiring for unified roots

When a user sets up a unified managed root with automatic tool setup enabled, Quickthorn SHALL enable all bundled tool profiles (`cargo`, `sccache`, `go`, `gradle`, `npm`, `pnpm`, `pip`, `uv`, `jest`, `vitest`, `playwright`) and map `sessions.root`, `sessions.caches`, and `sessions.scratch` to that root without requiring manual per-tool configuration.

#### Scenario: Unified root enables bundled tools automatically

- **WHEN** the user creates a unified managed root with automatic tool setup selected
- **THEN** `managed.toml` records the bundled profiles and session locations pointing to that root, and `managed env --repo <repo>` emits the expanded tool variables immediately

### Requirement: Quickthorn-launched shells inherit managed tool rules

When automatic tool environment injection is enabled (`sessions.auto_env = true`), shells opened with `shell.open_terminal` (F9) and commands run in the Command Dock SHALL automatically inherit the managed session environment for the active local repository so Cargo, Go, Gradle, npm, pnpm, pip, uv, Playwright, and sccache write into the managed root without manual shell commands.

#### Scenario: Terminal launched from a Rust repo uses the managed root

- **WHEN** `sessions.auto_env` is enabled and the user opens a terminal from a local Cargo worktree
- **THEN** the launched terminal receives `CARGO_TARGET_DIR` and `TMP`/`TEMP`/`TMPDIR` inside the managed root and records a session lease

### Requirement: Reversible shell-hook setup for external shells and agents

`quickthorn-cli managed shell-hook print|install|remove` SHALL preview, install, or cleanly remove a clearly delimited marker block in the user's chosen shell profile (Windows PowerShell, PowerShell 7, Bash, Zsh, Fish) so external terminals apply the managed tool environment. The block SHALL call `quickthorn-cli` by the absolute path resolved at install time and fall back to `quickthorn-cli` on PATH. On Windows the PowerShell profile paths SHALL be derived from the Documents known folder. `install` SHALL require explicit user confirmation (never run silently), SHALL support `--dry-run`, and `remove` SHALL restore the profile without touching user lines outside the Quickthorn marker block. Tools whose outputs have no global environment variable (such as Jest coverage or repo-local Vitest caches) SHALL be explicitly listed as handled via scan/adopt or project rules rather than hidden config edits.

#### Scenario: Preview and uninstall shell hook cleanly

- **WHEN** the user runs `managed shell-hook install --shell pwsh --dry-run` followed by `install` and `remove`
- **THEN** `--dry-run` prints the exact marker block without writing, `install` appends only the delimited block, and `remove` deletes only that block leaving the rest of the profile byte-identical

#### Scenario: Windows PowerShell profile

- **WHEN** the user runs `managed shell-hook install --shell powershell` on Windows with Documents redirected to OneDrive
- **THEN** the block is written to `WindowsPowerShell\Microsoft.PowerShell_profile.ps1` under the redirected Documents folder and calls the absolute `quickthorn-cli` path

### Requirement: Session completion does not depend on exit hooks

Quickthorn SHALL record completion for sessions it supervises when ownership and child termination are confirmed. It SHALL reconcile incomplete session records only when the original owner, start time, descendant state and inactivity can be verified. An exited launcher, a reused process ID, absent end time or age alone SHALL NOT establish completion. If supervision was lost Quickthorn SHALL require explicit closure as before.

#### Scenario: Abandoned records
- **WHEN** a scan finds old leases with no end time and cannot establish whether children still use their folders
- **THEN** Quickthorn leaves them open with the reason and a review action without installing an exit hook

#### Scenario: Verified completion
- **WHEN** a supervised job has exited with all its children accounted for and a previously interrupted close can be verified
- **THEN** Quickthorn records completion once and still applies all retention and safety checks before removal

#### Scenario: Ordinary program
- **WHEN** a program uses its usual temporary directory with no Quickthorn session
- **THEN** discovery does not create a lease or infer that the entire temporary directory belongs to that program
