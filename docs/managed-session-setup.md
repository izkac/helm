# Managed sessions in shells and agents

## If you only need free space

Open **Tools → Developer Storage**. Choose the folders to watch and the free
space you want to keep. This works without session hooks, shell changes,
temporary directories or a cache destination. Existing redirects remain in
effect until you explicitly retire them. Use `quickthorn-cli managed wiring status
--json` to see which integrations Quickthorn owns.

To retire one integration, preview `quickthorn-cli managed wiring remove --only
claude-hook --dry-run --json`. Review the affected hook and any conflicts.
Repeat without `--dry-run` only if you intend to remove it. Select
`system-temp` separately to restore recorded temporary paths. Restart affected
programs so they inherit the new environment. Existing files stay in place.

## Optional automatic session setup

The fastest way to wire tools is to create one **unified managed location** with
**Auto-configure tools** turned on — either in **Settings → Managed Folders →
Add a managed location** (the default) or from the CLI:

```powershell
quickthorn-cli managed config add-location main --path 'S:\managed' --mode allocate --kinds all --auto-configure-tools
```

This fills any unset `sessions.root`, `sessions.caches`, and `sessions.scratch`
slots with `main`, enables `sessions.auto_env`, and enables all bundled tool
profiles (`cargo`, `sccache`, `go`, `gradle`, `npm`, `pnpm`, `pip`, `uv`,
`playwright`, plus advisory detection for `jest` and `vitest` — Jest and Vitest
do not have a single global cache environment variable, so Quickthorn reports their
project folders in **Scan & Move** instead).

With `sessions.auto_env = true`:

- Terminals opened from Quickthorn (`F9`) receive the managed environment
  automatically without editing your shell profile.
- Commands run from Quickthorn's **Command Dock** receive the managed environment and
  record their session close when the command exits.

Auto-configure tools also sets up **tool wiring**, so programs started outside
Quickthorn (coding agents such as Claude Code, T3 Code, Codex or Cursor, and your own
terminals) write into the managed folders too. In the desktop wizard the review
step lists each wiring item with a checkbox; the CLI applies all of them (pass
`--no-wiring` to skip).

## Tool wiring (agents and outside terminals)

Agent harnesses start their shells without your profile, so the only setting
they all inherit is the **user environment** they were started with. Tool wiring
puts the managed folders there and adds the hooks agents do run:

| Item | What Quickthorn writes | Who it reaches |
| ---- | ---------------- | -------------- |
| Tool cache folders for all programs | Stable cache variables of enabled tool profiles (for example `SCCACHE_DIR`, `npm_config_cache`, `UV_CACHE_DIR`) in `HKCU\Environment` on Windows, or `~/.config/environment.d/50-quickthorn-managed.conf` on Linux. Per-session and per-worktree values such as `CARGO_TARGET_DIR` stay out. | Every program started after the change, agents included |
| System-wide temp folder (off by default) | `TEMP` and `TMP` pointing to `<temp area>/user-temp`, a folder Quickthorn pins so cleanup never touches it. | Every program started after the change |
| Shell hooks | The marker block in the profile of each installed shell (Windows PowerShell, PowerShell 7, Bash, Zsh, Fish). It calls `quickthorn-cli` by its full path and falls back to `quickthorn-cli` on PATH. | Terminals that load their profile |
| Claude Code session hook | One `SessionStart` entry in `~/.claude/settings.json`, marked `Quickthorn managed folders`, that appends `quickthorn-cli managed env --shell bash` output to `CLAUDE_ENV_FILE`. | Claude Code's Bash tool: a per-session temp folder and a per-worktree build folder |
| Session folders | The temp, cache and scratch folders of the session location. | Everything above |

Check, repair or remove it in **Settings → Managed Folders → Tools & Shells →
Tool wiring** (desktop and TUI) or from the CLI:

```powershell
quickthorn-cli managed wiring status            # what a newly started program sees
quickthorn-cli managed wiring repair --dry-run  # each item's state now and after
quickthorn-cli managed wiring repair            # write or fix everything
quickthorn-cli managed wiring repair --system-temp on    # also TEMP and TMP (opt-in)
quickthorn-cli managed wiring repair --only claude-hook  # one item (ids: user-env, system-temp, shell-hook:<shell>, claude-hook, folders)
quickthorn-cli managed wiring remove            # undo everything
```

All three accept `--json`; repair and remove accept `--dry-run` and `--only`.

- **Restart programs that were already open.** A running program keeps the
  environment it started with. Status compares three values per variable: what
  Quickthorn wants, what the user environment holds, and what the program running
  `status` sees (plus, on Windows, what a newly started program would get). Run
  `quickthorn-cli managed wiring status` inside an agent to see what that agent sees.
- **Repair is safe to repeat.** Items that are already correct are left alone.
  When a profile is turned off or a location removed, repair gives back the
  value that was there before Quickthorn wrote it.
- **Remove gives back what was there.** Before its first write of a variable
  Quickthorn records the previous value (and on Windows its registry type) in
  `wiring.local.json` beside `managed.local.toml`. Remove restores it, but only
  when the value is still the one Quickthorn wrote; a value you changed yourself is
  reported as `conflict` and left alone. Other Claude Code hooks and settings
  keep their values.
- **System temp needs the drive at sign-in.** With system temp on, every program
  writes its temp files to the managed folder; if that drive is missing when you
  sign in, programs cannot write temp files. It stays off unless you turn it on.
- **Claude Code's PowerShell tool** on Windows ignores values containing `/` or
  `\` from `CLAUDE_ENV_FILE`, so it gets the cache folders from the user
  environment but no per-session temp folder. Codex and Cursor hooks cannot set
  variables for tool commands either; they also get the cache folders from the
  user environment.
- **macOS** has no persistent user environment Quickthorn writes; the user-environment
  item reports `unsupported` and points to the shell hook.

Existing locations created before tool wiring existed: press **Repair wiring**
(or run `quickthorn-cli managed wiring repair`) once.

### Shell hook on its own

To install or preview only a shell hook, use `quickthorn-cli managed shell-hook`:

```powershell
# Preview the exact snippet and target profile without writing:
quickthorn-cli managed shell-hook print --shell pwsh --json
quickthorn-cli managed shell-hook install --shell pwsh --dry-run --json

# Install (idempotent — updates only the block between Quickthorn's markers):
quickthorn-cli managed shell-hook install --shell pwsh --json

# Remove later (restores the original profile file byte-for-byte):
quickthorn-cli managed shell-hook remove --shell pwsh --json
```

Supported `--shell` values are `powershell` (Windows PowerShell 5.1), `pwsh`
(PowerShell 7), `bash`, `zsh`, and `fish`. Pass
`--profile PATH` to target a specific profile file. Quickthorn refuses to edit
symlinks or non-files and never touches lines outside its
`# >>> quickthorn managed-folders >>>` / `# <<< quickthorn managed-folders <<<` markers.

## Supervised command runs (`quickthorn-cli managed exec`)

To run a single tool, test suite, or agent command inside its own managed
session folder with automatic child cleanup, wrap it with `managed exec`:

```powershell
quickthorn-cli managed exec --kind tmp --repo . --producer cargo-test --why "Unit tests" -- cargo test
```

- Quickthorn allocates a session folder and exports the managed environment (`TMP`,
  `TEMP`, `TMPDIR`, `QUICKTHORN_SESSION_DIR`, `QUICKTHORN_SESSION_ID`, plus enabled tool
  profiles) to the child.
- Everything after `--` runs directly as an argv vector without invoking a shell.
- On Windows, the command runs inside a private Job Object (`KILL_ON_JOB_CLOSE`);
  on Linux and macOS, it runs in its own process group with controlling-terminal
  handoff and signal forwarding (`SIGINT`, `SIGTERM`, `SIGHUP`).
- When the primary command exits, Quickthorn stops any leftover children in that job
  or process group without touching unrelated processes, records `ended` and
  `exitCode` in `.quickthorn-lease.json`, and exits with the command's exit code.
- If a child escapes supervision (for example, breaks away from the job object
  or detaches with `setsid`), Quickthorn prints a warning to stderr, leaves `ended`
  unset with a `supervisionLost` reason, and blocks cleanup in `managed plan`
  until the session is closed explicitly.

## Project rules (`.quickthorn/managed.toml`)

A repository can commit `.quickthorn/managed.toml` to add protection-only rules for
folders inside configured managed roots:

```toml
version = 1
profiles = ["cargo", "pnpm"]
never_touch = ["fixtures/golden"]

[retention]
tmp = 7
scratch = 14

[[folder]]
path = "tmp/artifacts"
kind = "evidence"
retain_days = 45
never_touch = false
```

Project rules reuse the `project-places` discovery and confinement rules:

- Quickthorn loads only the nearest `.quickthorn/managed.toml` walking upward (bounded size
  64 KiB; repo-relative literal paths only — no `..`, no absolute paths, and no
  links).
- A project file can only **add protection**: label folders with a known `kind`,
  recommend `profiles`, lengthen retention (clamped to `policy.max_retain_days`),
  and add `never_touch` paths.
- It can **never** enroll roots, shorten retention, authorize cleanup actions,
  set environment variables, or name programs. Any unknown/disallowed key,
  out-of-project path, link, or shorter retention rejects the **entire file**
  with diagnostics and leaves user policy unchanged.
- Rules apply only to folders inside configured managed roots, and
  `managed report` / `managed plan` name the `.quickthorn/managed.toml` file for every
  rule it contributed.

## Manual shell setup

If you prefer not to install a profile hook, set `sessions.root` to an allocate
location before starting a session. Use
`quickthorn-cli managed profiles list --repo .` to check which tools are detected,
then enable the profiles you want. Supply `sessions.caches` or `sessions.scratch`
if an enabled profile needs it. See [running Quickthorn](running-quickthorn.md#start-a-tool-session-and-shell-hooks).

## Shells

Run these examples from the worktree you want to use. Apply assignments only
after `quickthorn-cli` succeeds. When the work ends, use the session ID exported in
`QUICKTHORN_SESSION_ID` to close the folder note.

### Bash and Zsh

```sh
quickthorn_assignments=$(quickthorn-cli managed env --shell bash --repo "$PWD" --pid "$$") &&
  eval "$quickthorn_assignments"
# After the work ends:
quickthorn-cli managed close "$QUICKTHORN_SESSION_ID"
```

### Fish

```fish
if set quickthorn_assignments "$(quickthorn-cli managed env --shell fish --repo "$PWD" --pid $fish_pid)"
    eval "$quickthorn_assignments"
end
# After the work ends:
quickthorn-cli managed close "$QUICKTHORN_SESSION_ID"
```

### PowerShell

```powershell
$quickthornAssignments = quickthorn-cli managed env --shell pwsh --repo . --pid $PID
if ($LASTEXITCODE -eq 0) {
    Invoke-Expression ($quickthornAssignments -join "`n")
}
# After the work ends:
quickthorn-cli managed close $env:QUICKTHORN_SESSION_ID
```

### Command Prompt

Use a Command Prompt with delayed expansion off (`cmd /V:OFF`).
Quickthorn refuses cmd output if any value includes a percent sign, a double quote
or a line break. Use the PowerShell or JSON output for those paths.

```bat
set "quickthorn_assignments=%TEMP%\quickthorn-env-%RANDOM%-%RANDOM%.cmd"
quickthorn-cli managed env --shell cmd --repo . > "%quickthorn_assignments%" && call "%quickthorn_assignments%"
del "%quickthorn_assignments%"
set "quickthorn_assignments="
rem After the work ends
quickthorn-cli managed close "%QUICKTHORN_SESSION_ID%"
```

### direnv

Add these lines to the worktree's `.envrc`, then run `direnv allow` from the
worktree. Each reload can start a new session. Close the current session from
the shell before leaving the directory or reloading it.

```bash
quickthorn_assignments=$(quickthorn-cli managed env --shell bash --repo "$PWD" --producer direnv) || return
eval "$quickthorn_assignments"
```

## Agent hooks

`managed env --shell json` returns the session ID, folder, `env` map and a
list of skipped profiles with reasons. A hook or launcher can pass the map
directly to child processes. These examples go in your own project's launcher
or hook configuration.

### Claude Code

For one-shot commands (test runs, builds, scripts), wrap the command directly
with `quickthorn-cli managed exec` so temporary files and leftover background
children stay confined to one session:

```bash
quickthorn-cli managed exec --kind tmp --repo "${CLAUDE_PROJECT_DIR:-$PWD}" \
  --producer claude-code --why "Run tests" -- cargo test
```

Tool wiring installs the `SessionStart` hook below for you (see
[Tool wiring](#tool-wiring-agents-and-outside-terminals)). Agents that start a
nested shell inside a Quickthorn session reuse it: `managed env` sees the inherited
`QUICKTHORN_SESSION_ID` and `QUICKTHORN_SESSION_DIR` and returns that session instead of
creating another folder.

To set it up by hand instead, register a command hook for `SessionStart` that
runs this Bash script. It writes the assignments to the environment file Claude
Code loads for later shell commands. [Claude Code hook reference](https://code.claude.com/docs/en/hooks#persist-environment-variables)

```bash
#!/usr/bin/env bash
set -eu
: "${CLAUDE_ENV_FILE:?Run from a Claude Code SessionStart hook}"
quickthorn_assignments=$(quickthorn-cli managed env --shell bash \
  --repo "${CLAUDE_PROJECT_DIR:-$PWD}" --producer claude-code \
  --pid "${CLAUDE_PID:-$PPID}")
printf '%s\n' "$quickthorn_assignments" >> "$CLAUDE_ENV_FILE"
```

### Codex

Start Codex from a shell after applying the Bash or PowerShell assignments.
A Codex `SessionStart` command hook can tell the agent which folder the
launcher supplied. Hook output adds context to the session. Set the desired
environment in the launcher before starting Codex. [Codex hooks](https://developers.openai.com/codex/hooks)

```bash
#!/usr/bin/env bash
if [ -n "${QUICKTHORN_SESSION_DIR:-}" ]; then
    printf 'Use this folder for temporary work: %s\n' "$QUICKTHORN_SESSION_DIR"
fi
```

### Cursor

Register a `sessionStart` command in `.cursor/hooks.json` that runs this
script in a workspace with `jq` installed. Cursor passes the returned
environment to subsequent hooks. To also pass the variables to tool processes
started outside those hooks, launch Cursor from a shell with the session
environment. [Cursor hook reference](https://cursor.com/docs/hooks)

```bash
#!/usr/bin/env bash
set -eu
command -v jq >/dev/null
session=$(quickthorn-cli managed env --shell json \
  --repo "${CURSOR_PROJECT_DIR:-$PWD}" --producer cursor)
printf '%s\n' "$session" | jq '{env}'
```

## Add a tool profile

Copy the [example profile](../crates/quickthorn-core/profiles/example.toml.example)
to `profiles/example.toml` in the directory that holds your `managed.toml`.
Use an ID that matches the filename. A matching user profile completely
replaces the bundled profile. Each variable is a path starting with
`{caches}`, `{scratch}` or `{tmp}`, followed by an optional path within that
location. Use `{repo}` and `{worktree_hash}` for worktree-specific paths.
Validate the file with `quickthorn-cli managed config validate`, then use
`quickthorn-cli managed profiles enable example`.

When two enabled profiles set the same variable, the later profile in
`managed.toml` supplies the value. The bundled pnpm profile uses the
`pnpm_config_` prefix introduced in pnpm 11. pnpm 10 and earlier use
`npm_config_store_dir`. For those versions, copy the
[bundled pnpm profile](../crates/quickthorn-core/src/managed/profiles/pnpm.toml) to
`profiles/pnpm.toml` in your managed configuration directory and replace its
`[env]` table with the one below. See the [pnpm 11 release notes](https://pnpm.io/blog/releases/11.0#npmrc-is-authregistry-only).

```toml
[env]
npm_config_store_dir = "{caches}/pnpm"
```

## Suggested AGENTS.md block for your repository

```markdown
## Temporary folders and worktrees

- Use one worktree per agent. Start a Quickthorn managed session for that worktree,
  or wrap individual commands with `quickthorn-cli managed exec -- <command> <args...>`.
- Put temporary test output under QUICKTHORN_SESSION_DIR. For additional scratch
  work or evidence, use quickthorn-cli managed new with a kind and a short reason.
- Keep filesystem roots free of project output. Close the managed session
  when the task ends.
- Add `.quickthorn/managed.toml` to protect golden fixtures (`never_touch`) or
  lengthen retention for project folders inside managed roots.
```
