# vcs-quick-actions Specification

## Purpose
Provide fast, repository-aware Git and SVN quick operations (such as Commit, Pull/Update, Push, Show Log, and Diff) directly from Quickthorn's context menus, command palette, keymap, and CLI by launching installed external VCS GUI clients without embedding a VCS client or credential handling into Quickthorn.

## Requirements

### Requirement: Typed VCS quick-action commands without default chords
Quickthorn SHALL register typed quick-action commands in the shared command catalog for Git (`vcs.git.commit`, `vcs.git.pull`, `vcs.git.push`, `vcs.git.log`, `vcs.git.diff`, `vcs.git.revert`, `vcs.git.fetch`, `vcs.git.add`) and SVN (`vcs.svn.commit`, `vcs.svn.update`, `vcs.svn.log`, `vcs.svn.diff`, `vcs.svn.revert`, `vcs.svn.lock`, `vcs.svn.unlock`, `vcs.svn.add`). Every command SHALL ship with no default keybinding so existing Total Commander bindings remain unchanged, and SHALL be rebindable through `keymap.toml` and reachable from the command palette and `quickthorn-cli`.

#### Scenario: Commands appear in the catalog with no default chords
- **WHEN** a frontend or `quickthorn-cli` queries the command catalog
- **THEN** all Git and SVN quick-action commands are listed with plain-language titles and no default chord

#### Scenario: User binds a quick action to a custom chord
- **WHEN** a user binds a chord to `vcs.git.commit` in `keymap.toml`
- **THEN** pressing that chord in a Git working copy resolves and executes `vcs.git.commit` against the active pane's current target

### Requirement: Repository and external GUI client detection off the listing path
Quickthorn SHALL detect Git and SVN working-copy ancestry and installed external VCS GUI clients asynchronously or from cached state so directory listing and opening a context menu NEVER block on spawning `git`, `svn`, or an external GUI executable. Detection of external VCS GUI clients (Windows `TortoiseGitProc.exe` and `TortoiseProc.exe`) SHALL be independent of whether `git.exe` or `svn.exe` CLI tools are installed or whether CLI status scanning (`vcs.git`, `vcs.svn`) is enabled.

#### Scenario: TortoiseSVN quick actions remain available when svn CLI is absent
- **WHEN** a Windows host has `TortoiseProc.exe` installed without `svn.exe` on `PATH` and `vcs.quick_actions` is enabled
- **THEN** opening a local folder inside an `.svn` working copy reports SVN quick actions as available without spawning `svn.exe`

#### Scenario: Opening a context menu performs no process spawns
- **WHEN** the user opens a row or folder context menu in any pane
- **THEN** Quickthorn determines Git/SVN quick-action visibility strictly from cached availability and repository-kind metadata without blocking on subprocesses

### Requirement: Flat context-menu section with no nested submenu
When `vcs.quick_actions` is enabled, the active pane is inside a local Git or SVN working copy, and the matching external VCS GUI client is installed, desktop Quickthorn SHALL display a single flat, separator-delimited section of primary quick actions directly inside Quickthorn's row and folder context menus without introducing a nested submenu:
- Git: `Commit…`, `Pull…`, `Push…`, `Show Log…`, and (when targeting a single file) `Diff…`.
- SVN: `Commit…`, `Update…`, `Show Log…`, and (when targeting a single file) `Diff…`.
Secondary actions (`Revert…`, `Fetch…`, `Add…`, `Lock…`, `Unlock…`) SHALL remain out of the context menu and reachable from the command palette and custom keybindings.

#### Scenario: Row context menu inside a Git working copy shows flat Git actions
- **WHEN** the user right-clicks a file inside a local Git repository on Windows with TortoiseGit installed and `vcs.quick_actions` enabled
- **THEN** Quickthorn's context menu contains a flat separator-delimited group with `Commit…`, `Pull…`, `Push…`, `Show Log…`, and `Diff…`, and shows no SVN actions

#### Scenario: Non-repository folder or unavailable client hides menu items
- **WHEN** the user opens a context menu in a non-repository folder, a remote/archive pane, when `vcs.quick_actions` is `false`, or on a host without a supported external VCS GUI client
- **THEN** no Git or SVN quick-action items appear in the context menu

### Requirement: Strict target scoping and validation
VCS quick actions SHALL resolve targets using Quickthorn's existing captured context-scope semantics:
- Row invocations act on the pane's marked local entries, or the focused/clicked row when nothing is marked, without mutating marks.
- Folder-background invocations act on the captured folder and ignore marked rows.
- Worktree-wide actions (`vcs.git.pull`, `vcs.git.push`, `vcs.git.fetch`) SHALL resolve to the Git working-tree root.
- Single-item actions (`vcs.git.diff`, `vcs.svn.diff`) SHALL require a single eligible local file and refuse multi-file or folder-only targets with a typed refusal.
- Multi-item actions (`vcs.git.commit`, `vcs.svn.commit`, `vcs.git.revert`, `vcs.svn.revert`, `vcs.git.add`, `vcs.svn.add`, `vcs.svn.lock`, `vcs.svn.unlock`) SHALL pass all eligible selected paths to the external client.
- Targets that are non-local (remote, archive, virtual, Trash), stale (pane navigated or listing changed after menu open), outside the matching repository kind, or span two different repository roots SHALL be refused whole with a typed error; Quickthorn SHALL never silently drop ineligible items.

#### Scenario: Mixed repository roots are refused whole
- **WHEN** a user invokes `vcs.git.commit` with selected paths belonging to two different Git worktrees
- **THEN** Quickthorn refuses the command with a typed error naming the conflict and launches nothing

#### Scenario: Background folder menu ignores marked rows
- **WHEN** a pane has two files marked and the user opens the folder-background context menu and selects `Commit…`
- **THEN** Quickthorn targets the captured folder path rather than the two marked files

#### Scenario: Single-file diff refuses multiple selected files
- **WHEN** two files are marked and the user invokes `vcs.git.diff`
- **THEN** Quickthorn refuses with a typed error stating that Diff requires a single file and launches nothing

### Requirement: Shell-free detached launch and safe multi-path handoff
Quickthorn SHALL launch external VCS GUI clients directly using an argv vector with no shell interpolation so filenames containing spaces, quotes, `$`, `&`, or `;` cannot trigger shell execution. When handing multiple paths to TortoiseGit (`TortoiseGitProc.exe`) or TortoiseSVN (`TortoiseProc.exe`), Quickthorn SHALL write paths to a private temporary list file and pass it via `/pathfile:<file>` with `/deletepathfile` (or clean up on launch failure). Launches SHALL be detached and non-blocking, SHALL report launch acceptance separately from VCS operation completion, and SHALL NEVER prompt for, store, or log VCS credentials.

#### Scenario: Multi-file commit passes paths via list file without shell interpolation
- **WHEN** the user invokes `vcs.git.commit` on two marked files including spaces and shell metacharacters
- **THEN** the platform launcher receives `TortoiseGitProc.exe` with `/command:commit`, `/pathfile:<temp-list-file>`, and `/deletepathfile` as direct argv entries, with both exact native paths inside the list file

#### Scenario: Launch failure reports typed error without panicking
- **WHEN** the resolved external GUI executable fails to spawn
- **THEN** Quickthorn removes any temporary path-list file it created and returns a typed launch error naming the problem

### Requirement: No automatic terminal fallback when no GUI client is available
When `vcs.quick_actions` is disabled or no supported external VCS GUI client is installed (including on macOS, Linux, TUI, or Windows without TortoiseGit/TortoiseSVN), Quickthorn SHALL NOT automatically spawn interactive `git` or `svn` commands in a terminal. Context menus SHALL omit the actions, and the command palette SHALL keep the commands discoverable as disabled entries (or return a typed unavailable refusal on dispatch) carrying a plain-language setup hint.

#### Scenario: Palette shows actionable hint when TortoiseGit is not installed
- **WHEN** a user searches `Ctrl+P` for `Git: Commit` on a host without a supported Git GUI client installed
- **THEN** the command reports why it is unavailable and what to install or enable, and invoking it does not open a terminal

### Requirement: Headless CLI dry-run and execution contract
`quickthorn-cli` SHALL expose `quickthorn-cli vcs run <git|svn> <action> [paths...] [--dry-run] [--json]` so every target validation, gating check, and argv resolution path is drivable and testable without a desktop UI (P2). In `--dry-run --json` mode, Quickthorn SHALL emit the resolved executable, argv, working directory, target paths, and (when blocked) the typed gating reason without spawning any process.

#### Scenario: CLI dry-run outputs exact resolved argv in JSON
- **WHEN** a user or test runs `quickthorn-cli vcs run git commit <repo-file> --dry-run --json` with a configured/detected TortoiseGit executable
- **THEN** `quickthorn-cli` exits 0, launches nothing, and outputs JSON containing the executable path, `/command:commit`, `/path:<repo-file>`, and `dry_run: true`

#### Scenario: CLI dry-run reports typed gating reason when disabled
- **WHEN** `vcs.quick_actions` is `false` and `quickthorn-cli vcs run git commit <repo-file> --dry-run --json` runs
- **THEN** `quickthorn-cli` exits non-zero with a typed JSON refusal naming `vcs.quick_actions` and how to enable it

### Requirement: Focus-return status refresh after launching an external VCS action
When the desktop window regains focus after launching an external VCS quick action against a repository whose CLI status integration (`vcs.git` or `vcs.svn`) is enabled, Quickthorn SHALL trigger a non-blocking background refresh of the affected pane's VCS status markers and open Changes view so newly committed, updated, or reverted files reflect current state automatically.

#### Scenario: Pane badges refresh after Tortoise commit completes
- **WHEN** a user launches `Commit…` from a pane with `vcs.git = true`, finishes the commit in TortoiseGit, and returns focus to Quickthorn
- **THEN** Quickthorn schedules a background VCS rescan for that worktree without blocking pane input
