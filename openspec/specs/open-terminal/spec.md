# open-terminal Specification

## Purpose
Define how Quickthorn chooses an external terminal and opens it in the active pane's local working directory.

## Requirements

### Requirement: Open terminal in the active pane directory
Quickthorn SHALL provide a command `shell.open_terminal` that spawns a platform
terminal or shell with its working directory set to the active pane's current
directory when that directory has a local OS path via `VfsProvider::to_os_path`.
The spawn MUST NOT wait for the terminal process to exit.

#### Scenario: Local pane directory opens a terminal
- **WHEN** `shell.open_terminal` runs and the active tab path maps through
  `to_os_path`
- **THEN** the configured terminal program is started with that OS path as its
  working directory and the command succeeds without waiting for exit

#### Scenario: Non-local pane refuses with an action hint
- **WHEN** `shell.open_terminal` runs and `to_os_path` returns Unsupported
  (remote, archive, or FakeVfs without OS mapping)
- **THEN** the command fails with a typed error that includes an action hint
  directing the operator to use a local Location

### Requirement: Terminal program resolution
Quickthorn SHALL resolve the external terminal using a non-empty saved `tools.terminal` executable, then `QUICKTHORN_TERMINAL`, then the platform default. Windows SHALL default to `cmd.exe` in a new console. Desktop Settings SHALL allow typing or browsing for an executable and clearing it to restore automatic selection. The next external launch SHALL use the saved value. The dock shell remains independently configurable.

#### Scenario: Command Prompt on Windows
- **WHEN** a Windows user presses F9 in a local pane with no override
- **THEN** a Command Prompt opens in that folder even when Windows Terminal is absent

#### Scenario: User selects a terminal
- **WHEN** a user saves a terminal executable whose path includes spaces
- **THEN** F9 and external dock handoff select that program on the next invocation

#### Scenario: Clicking F9 follows the active pane
- **WHEN** two panes show different local folders and the user clicks a pane followed by the F9 Terminal button
- **THEN** the new terminal starts in that pane's current folder, including after switching to the other pane

#### Scenario: QUICKTHORN_TERMINAL overrides the default
- **WHEN** the saved terminal is empty or absent
- **THEN** a non-empty `QUICKTHORN_TERMINAL` takes precedence over the platform default

#### Scenario: Missing terminal configuration is typed
- **WHEN** neither a preference, environment override nor platform default is available
- **THEN** the command fails with a typed not-configured error naming `QUICKTHORN_TERMINAL`

### Requirement: Injectable terminal launcher port
`quickthorn-platform` SHALL expose an injectable `TerminalLauncher` port used by
`shell.open_terminal`, with a production OS implementation and a Fake that
records `(program, cwd)` launches for tests without spawning a real terminal.

#### Scenario: Fake records a successful launch
- **WHEN** a Fake terminal launcher is injected and `shell.open_terminal`
  succeeds
- **THEN** the Fake records the resolved program and the OS cwd used
