# user-commands Specification

## Purpose
Defines structured, user-owned external commands (`commands.toml`) with safe argv placeholder expansion, `detached`/`terminal`/`capture` execution (routing `capture` into the Command Dock run drawer), confirmation gating, keybinding/palette/CLI/context-menu dispatch, and optional desktop toolbar pinning.

## Requirements

### Requirement: User commands load from a versioned user-owned TOML store
Quickthorn SHALL load user commands from a versioned `commands.toml` (`version = 1`) in the user's Quickthorn config directory (never from project/repository folders). Each command SHALL declare a stable `id`, `title`, `program`, structured `args` array, `cwd` mode (`active_dir`, `inactive_dir`, or explicit path), `run_mode` (`detached`, `terminal`, or `capture`), and optional `confirm: bool`. Malformed files, invalid IDs, duplicate IDs, or unknown placeholders SHALL fail fast with clear typed diagnostics rather than silently dropping commands.

#### Scenario: Valid commands.toml loads and validates
- **WHEN** `commands.toml` declares a valid user command `id = "open-git-gui"`
- **THEN** `Query::UserCommands` lists `open-git-gui` and `user_command.run` can resolve it by ID

#### Scenario: Project folders cannot supply executable user commands
- **WHEN** a repository contains `.quickthorn/commands.toml`
- **THEN** Quickthorn ignores it and never loads or executes commands from repository-local files

#### Scenario: Duplicate IDs or unknown placeholders fail fast with diagnostics
- **WHEN** `commands.toml` contains duplicate command IDs or an unknown placeholder `{bogus}`
- **THEN** loading surfaces a typed load diagnostic without silently executing malformed entries

### Requirement: Placeholder expansion preserves argv boundaries without shell interpolation
When executing a user command via `user_command.run`, Quickthorn SHALL expand typed placeholders (`{active_dir}`, `{inactive_dir}`, `{cursor_path}`, `{cursor_name}`, `{cursor_stem}`, `{selected_paths}`, `{selected_list_file}`) directly into process `argv` entries without passing `detached` or `capture` commands through a system shell. `{selected_paths}` SHALL appear as a standalone argument element and splice one argument per selected item; `{selected_list_file}` SHALL write a private UTF-8 temp file (one path per line) and pass its path. Filenames containing spaces, quotes, or shell metacharacters MUST be passed literally as single arguments. Invoking a command requiring OS paths on a non-local pane (SFTP/archive) MUST fail with a typed error before spawning.

#### Scenario: Hostile filename passes safely as one literal argv element
- **WHEN** a user command with `args = ["--inspect", "{cursor_path}"]` runs on a local file named `a & echo pwned; $(id).txt`
- **THEN** the platform runner port receives `program` and exactly two arguments (`--inspect` and the literal OS path) without shell invocation

#### Scenario: Non-local target is refused cleanly before spawn
- **WHEN** a user command referencing `{cursor_path}` is invoked while the cursor is on an SFTP path
- **THEN** `user_command.run` fails with a typed non-local refusal and spawns no process

### Requirement: Capture runs stream into the Command Dock run drawer and confirm gates destructive runs
When a user command executes with `run_mode = "capture"`, Quickthorn SHALL spawn it shell-free through `ProcessRunner::spawn_capture` and register the resulting `RunHandle` in the workspace's Command Dock run manager (`CmdlineRuns`) so Desktop, TUI, and CLI share one bounded output drawer with Stop, exit code, and pane refresh on exit. When `confirm = true` and `confirmed` is not set, `user_command.run` SHALL return a confirmation-required outcome containing the resolved plan without spawning any process.

#### Scenario: Capture user command appears in Command Dock runs
- **WHEN** a user command with `run_mode = "capture"` runs on a local directory
- **THEN** `user_command.run` returns the created `CmdlineRunId` and `Query::CmdlineRuns` / `Query::CmdlineOutput` expose its captured output and exit status

#### Scenario: Confirm-gated user command pauses for confirmation before spawning
- **WHEN** a user command with `confirm = true` is invoked without `confirmed = true`
- **THEN** `user_command.run` returns `ConfirmationRequired` with the resolved program, arguments, and target count and spawns no process
