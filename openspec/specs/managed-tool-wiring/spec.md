# managed-tool-wiring Specification

## Purpose
Let users opt into and reverse Quickthorn-owned tool paths and agent hooks independently of disk monitoring and cleanup.

## Requirements

### Requirement: Stable tool variables in the user environment

`quickthorn-cli managed wiring repair` SHALL write every stable variable of the enabled tool profiles — a profile value that uses only `{caches}` or `{scratch}` — expanded against the configured session locations, to the persistent user environment: `HKCU\Environment` on Windows followed by an environment-change broadcast, and `~/.config/environment.d/50-quickthorn-managed.conf` on Linux. It SHALL NOT write per-worktree or per-session values (`CARGO_TARGET_DIR`, `TMP`, `TEMP`, `TMPDIR`, `QUICKTHORN_SESSION_*`) unless system-wide temp is on. On macOS the item SHALL be reported as unsupported with the shell hook as the fix.

#### Scenario: Cache variables reach a newly started program

- **WHEN** a unified location with auto-configure is set up and `managed wiring repair` runs on Windows
- **THEN** `HKCU\Environment` holds `SCCACHE_DIR`, `npm_config_cache`, `PIP_CACHE_DIR`, `UV_CACHE_DIR`, `GOCACHE`, `GRADLE_USER_HOME`, `PLAYWRIGHT_BROWSERS_PATH` and `pnpm_config_store_dir` under the location's cache folder, and a `powershell -NoProfile` started with a fresh user environment sees them

#### Scenario: Per-worktree build folder stays out

- **WHEN** the cargo profile is enabled and repair runs
- **THEN** `CARGO_TARGET_DIR` is not written to the user environment

### Requirement: User-environment writes are recorded and reversible

Before first writing a name, repair SHALL record its previous value and type (or absence) in `wiring.local.json` beside the machine-local managed configuration. `managed wiring remove` SHALL restore each recorded value only when the current value still equals what Quickthorn wrote, and SHALL report the name as `conflict` and leave it unchanged otherwise. Repair SHALL be idempotent and SHALL remove an owned value that the configuration no longer produces.

#### Scenario: Remove restores the previous value

- **WHEN** `npm_config_cache` was `D:\npm` before repair and the user runs `managed wiring remove`
- **THEN** `npm_config_cache` is `D:\npm` again with its original type

#### Scenario: User changed a value after repair

- **WHEN** the user edits `SCCACHE_DIR` after repair and then runs remove
- **THEN** `SCCACHE_DIR` keeps the user's value and the report lists it as `conflict`

#### Scenario: Repeated repair changes nothing

- **WHEN** repair runs twice without configuration changes
- **THEN** the second run reports every item `ok` and writes nothing

### Requirement: Opt-in system-wide temp folder

`managed wiring repair --system-temp on` SHALL additionally write `TEMP` and `TMP` to the user environment pointing to a `user-temp` folder in the session location's temp area, SHALL create that folder with a pinned lease, and SHALL never plan the folder or its contents for cleanup. It SHALL be off by default and SHALL warn that programs cannot write temp files when that drive is missing at sign-in. `--system-temp off` SHALL restore the previous values.

#### Scenario: Turning system temp on and off

- **WHEN** the user runs repair with `--system-temp on` and later with `--system-temp off`
- **THEN** `TEMP`/`TMP` first point to the pinned `user-temp` folder and afterwards hold their previous values, and `managed plan` never lists the folder

### Requirement: Claude Code session hook

Repair SHALL install exactly one Quickthorn-identified `SessionStart` command hook in the user's `~/.claude/settings.json` that runs in bash and appends `managed env --shell bash --producer claude-code` output, tied to Claude Code's process (`CLAUDE_PID`, falling back to the parent process) and the project folder, to `CLAUDE_ENV_FILE`. Install and remove SHALL change only Quickthorn's entry, SHALL refuse a symlink, malformed JSON or a non-object root with a fix, and SHALL write atomically.

#### Scenario: Other hooks survive install and remove

- **WHEN** the settings file has other `SessionStart` and `PreToolUse` hooks and the user runs repair and then remove
- **THEN** the parsed file after remove equals the parsed file before repair

#### Scenario: Claude Code Bash tool gets a session folder

- **WHEN** the hook command runs with `CLAUDE_ENV_FILE` set and a repo folder
- **THEN** the file gains plain `export NAME='value'` lines for `TMP`, `TEMP`, `TMPDIR`, `QUICKTHORN_SESSION_DIR`, `QUICKTHORN_SESSION_ID` and the profile variables, and the session's lease records the Claude Code process

### Requirement: Wiring status shows what agents see

`quickthorn-cli managed wiring status --json` SHALL report one item per piece of wiring — user environment, system temp, each installed shell's hook, the Claude Code hook, managed folders, and the `quickthorn-cli` path — each with a state (`ok`, `missing`, `stale`, `conflict`, `unsupported`, `off`), target, plain detail and fix. For each user-environment variable it SHALL show the expected, persisted and current-process value and SHALL say that programs started before the change must be restarted when persisted and current differ. On Windows it SHALL start `powershell -NoProfile -NonInteractive` with a freshly built user environment and report which expected variables arrived. Status SHALL write nothing and create no session.

#### Scenario: Harness started before repair

- **WHEN** repair has written the user environment but the process running status started earlier
- **THEN** the user-environment item is `ok` for persisted values, shows the current-process gap, and tells the user to restart programs such as T3 Code

#### Scenario: Missing quickthorn-cli

- **WHEN** a shell hook points to a `quickthorn-cli` path that no longer exists
- **THEN** that hook item is `stale` with repair as the fix

### Requirement: Repair and remove for existing setups

`managed wiring repair` SHALL reapply every wiring item for the current managed configuration — user environment, shell hooks for installed shells (Windows PowerShell on Windows, PowerShell 7 when `pwsh` is found, bash when found), the Claude Code hook, and missing managed folders — and `managed wiring remove` SHALL undo every item Quickthorn recorded. Both SHALL support `--dry-run` and `--json` and SHALL report each item's before and after state. `--only <item>` SHALL limit the run to named items.

#### Scenario: Setup created before this change

- **WHEN** a location was set up with auto-configure before wiring existed and the user runs repair
- **THEN** the user environment, shell hooks and Claude Code hook are installed and status reports every applicable item `ok`

### Requirement: Setup applies wiring

The explicit legacy command `managed config add-location --auto-configure-tools` SHALL retain its preview, repair and `--no-wiring` behavior. Developer Storage setup SHALL use a separate reviewed plan limited to authorized tool paths and SHALL NOT run blanket wiring repair.

#### Scenario: CLI setup wires tools
- **WHEN** the user explicitly runs the legacy `managed config add-location main --path P --mode allocate --kinds all --auto-configure-tools`
- **THEN** the output includes the wiring report and status afterwards shows the user environment and hooks for the legacy request

#### Scenario: New organization setup
- **WHEN** a developer approves only npm cache organization
- **THEN** only the reviewed npm mapping and necessary destination directories are applied without creating hooks or changing other tool settings

### Requirement: Tool wiring in desktop and TUI settings

Desktop and TUI SHALL replace the broad wiring card with per-tool effective paths, capabilities, conflicts and reviewed actions. Where existing wiring is detected they SHALL offer a separate legacy review with current state, targeted restoration or removal, restart guidance and refresh. Retiring a hook or redirect SHALL preserve unrelated settings and user edits.

#### Scenario: Repair from desktop
- **WHEN** a user reviews and confirms a repair for one selected cache mapping from the desktop tool list
- **THEN** Quickthorn repairs only that mapping, refreshes the effective path and leaves unrelated tool settings and absent hooks alone

#### Scenario: Review an existing installation
- **WHEN** a machine has eight cache redirects, two old hooks and a user-edited path
- **THEN** a user can preview removing only the two hooks and retain every cache mapping
- **AND** a conflicting user edit is preserved and explained if restoration is requested

### Requirement: Wiring sandbox for tests and trials

When `QUICKTHORN_WIRING_SANDBOX` names a folder, every wiring store SHALL read and write files under that folder instead of the registry, shell profiles and `~/.claude/settings.json`, and the fresh-environment probe SHALL read the sandboxed user environment. The variable SHALL be documented in `.env.example`.

#### Scenario: Sandboxed repair leaves the machine untouched

- **WHEN** repair runs with `QUICKTHORN_WIRING_SANDBOX` set
- **THEN** only files under the sandbox folder change

### Requirement: Disk protection works without routing

Enabling, checking, repairing or disabling Developer Storage SHALL NOT invoke wiring repair, install or remove hooks, allocate a managed temporary folder, change cache paths or write `TEMP`, `TMP`, `TMPDIR` or tool environment values. Hook status SHALL be separate from protection health. Explicit legacy wiring commands SHALL retain their opt-in behaviour. A user MAY separately approve organization during the same review.

#### Scenario: New machine
- **WHEN** a user protects a drive with no shell or agent integrations
- **THEN** scheduled discovery and approved recovery work in a profile-free environment and no new redirect appears

#### Scenario: Existing machine
- **WHEN** an upgrade detects existing shell hooks, Claude Code integration and redirected temp
- **THEN** the protection preview shows those settings without changing them or treating their presence as proof of cleanup

### Requirement: Retiring optional routing is separate and reversible

Quickthorn SHALL offer a separate preview and confirmation to remove selected Quickthorn-owned hooks or restore previous environment values. It SHALL preserve user edits, explain conflicts and restart needs and leave files in place. A pinned shared temp folder and its contents SHALL remain protected.

#### Scenario: User changed a variable
- **WHEN** a user confirms removal after changing one of the recorded cache variables
- **THEN** Quickthorn preserves the changed value, removes only selected unchanged Quickthorn-owned settings and reports any applications that need restarting

### Requirement: One optional home for future output

Quickthorn SHALL offer one configurable local developer home, reuse compatible existing mappings and propose defaults for selected tools under `cache`, `builds` and `temp`. A reviewed plan SHALL identify each change, prior value, supported launch context and any conflict or restart need. Only supported, authorized future writes SHALL be redirected. Quickthorn SHALL leave existing files, global temp settings, shell profiles, agent hooks and project files untouched. Tools without reliable routing SHALL show the effective limitation. Changing the home SHALL NOT silently enroll folders, migrate data, grant cleanup or discard custom paths.

#### Scenario: Reuse a home
- **WHEN** a user chooses an existing developer home with compatible cache settings
- **THEN** unchanged paths are reused, new paths require review and no previous output is moved, copied, linked or deleted

#### Scenario: A path becomes unavailable
- **WHEN** a home is missing, replaced, unwritable or conflicts with user configuration
- **THEN** affected routing is blocked with an actionable explanation and independent monitoring continues
- **AND** a failed apply restores unchanged owned writes or reports outstanding conflicts without claiming success

### Requirement: Supervised tools and agents can request isolated paths

Quickthorn SHALL provide a shared CLI and launch contract for selected tools and agents to preview paths as JSON and run a command with approved child-only settings. Builds SHALL be isolated by worktree and temporary output by supervised session. Quickthorn SHALL preserve command arguments, exit status, session evidence and reservation safeguards. It SHALL identify literal path overrides in supported instruction and script files within approved folders, report their source and suggest a replacement without executing or rewriting those files.

#### Scenario: Two builds and two tests
- **WHEN** authorized Cargo builds run in two worktrees and two Jest jobs run concurrently through Quickthorn
- **THEN** build destinations differ by worktree and remain stable on reuse, both tests have distinct private temp paths under the chosen home and the parent environment is unchanged

#### Scenario: A project forces another path
- **WHEN** a supported instruction explicitly sets temp to `S:\jest-tmp` or build output to `S:\cargo-tgt`
- **THEN** Quickthorn reports the override and a usable launch suggestion without changing that file or claiming redirection of independent commands
- **AND** it does not follow a reference outside approved folders to inspect its contents
