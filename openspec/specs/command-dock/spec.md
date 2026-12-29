# command-dock Specification

## Purpose
The Command Dock is Quickthorn's command line. It runs a shell line in the active
pane's folder with captured, bounded output, navigates the pane for `cd` lines,
inserts correctly quoted names and paths, and remembers where commands ran.

## Requirements

### Requirement: A dock line is classified before anything runs
Core SHALL classify every submitted dock line as exactly one of:
**navigate** (a standalone `cd <path>`, `cd ..`, `cd -`, or a single bare
drive token such as `x:`), **palette handoff** (first character `>`), **empty**
(whitespace only), or **shell** (anything else, including compound lines such
as `cd src && git status`). Classification MUST NOT guess from the file system:
a bare word that names a folder is shell text.

#### Scenario: Standalone cd is navigation
- **WHEN** the line `cd "report 2026"` is classified
- **THEN** it is navigate with target `report 2026`

#### Scenario: Compound cd belongs to the shell
- **WHEN** the line `cd src && git status` is classified
- **THEN** it is shell

#### Scenario: A folder name alone is not navigation
- **WHEN** the active folder contains a folder `build` and the line `build` is classified
- **THEN** it is shell

#### Scenario: Leading > hands off to the palette
- **WHEN** the line `>copy path` is classified
- **THEN** it is palette handoff with query `copy path`, and no process is spawned

### Requirement: Navigation lines move the active pane through the VFS
A navigate line SHALL change the active tab of the originating pane by the same
path resolution as other Quickthorn navigation. Relative targets resolve against the
pane folder, `cd ..` goes to the parent, `cd -` goes back in tab history, and a
drive token opens that drive's root. Navigation MUST work in any pane the VFS
can navigate, including remote and archive panes. A target that does not exist
SHALL fail with a typed not-found error and leave the pane unchanged.

#### Scenario: cd works inside an archive
- **WHEN** the active pane shows a folder inside a zip archive and the line `cd ..` is submitted
- **THEN** the pane shows the parent folder inside the archive and no process is spawned

#### Scenario: Missing target leaves the pane in place
- **WHEN** the line `cd does-not-exist` is submitted
- **THEN** the command fails with a typed not-found error naming the target and the pane path is unchanged

### Requirement: Shell runs need a local working folder
A shell line SHALL run only when the originating pane folder maps to a local OS
path. Otherwise core SHALL refuse with a typed error and an action hint to use a
local Location, without spawning any process and without falling back to
another folder.

#### Scenario: Remote pane refuses shell execution
- **WHEN** the active pane shows an SFTP folder and the line `dir` is submitted
- **THEN** the command fails with a typed no-local-folder error and the fake runner records no spawn

### Requirement: The shell is resolved from settings, environment, then platform default
Core SHALL resolve the shell from the `[tools] shell` setting when it is
non-empty, otherwise from the `QUICKTHORN_SHELL` environment variable when it is
non-empty, otherwise from the platform default chain: on Windows `pwsh.exe`,
then `powershell.exe`, then `cmd.exe`; on other platforms `$SHELL`, then
`/bin/sh`. The resolved shell's grammar (PowerShell, cmd, or POSIX) SHALL be
known to core and exposed with the dock state. A configured shell that cannot be
started SHALL fail with a typed error naming both the setting and `QUICKTHORN_SHELL`.

#### Scenario: Setting beats environment
- **WHEN** `[tools] shell` is `cmd.exe` and `QUICKTHORN_SHELL` is `pwsh.exe`
- **THEN** the resolved shell is `cmd.exe` with cmd grammar

#### Scenario: Unknown shell binary defaults to POSIX grammar off Windows
- **WHEN** on Linux the resolved shell is `/usr/bin/fish`
- **THEN** the shell is used and its grammar is POSIX

### Requirement: Inserted names and paths are quoted for the resolved shell
Core SHALL produce insert text for the cursor item's name (`cmdline.insert_name`),
the cursor item's full local path (`cmdline.insert_path`), and the active pane
folder (`cmdline.insert_dir`). The text is quoted so the resolved shell receives
it as exactly one literal argument. PowerShell uses single quotes with `'`
doubled. cmd uses double quotes and escapes `%` and `"`. POSIX sh uses single
quotes with `'\''`. Text that needs no quoting MAY be left bare. When the cursor
is on `..` or the pane is not local, the path insertions SHALL fail with a typed
error. Name insertion stays available.

#### Scenario: PowerShell receives an apostrophe name literally
- **WHEN** the shell grammar is PowerShell and the cursor is on `O'Brien notes.txt`
- **THEN** the insert text is `'O''Brien notes.txt'`

#### Scenario: POSIX receives a dollar name literally
- **WHEN** the shell grammar is POSIX and the cursor is on `$HOME notes`
- **THEN** the insert text is `'$HOME notes'`

#### Scenario: Round trip through a real shell
- **WHEN** an inserted path for a file named `a b&c's (1).txt` is run as an argument to the shell's echo built-in
- **THEN** the captured output equals the original name

### Requirement: A shell line runs captured, bounded, and stoppable
A shell line SHALL start the resolved shell non-interactively, with no profile,
standard input closed, and the working folder captured at submit time. Later
pane navigation MUST NOT change the folder of a run already started. The run
SHALL be identified by a run id. Its state is one of running, exited (with exit
code), failed to start (typed reason), or stopped. Standard output and standard
error SHALL be drained concurrently into one bounded buffer per run. The buffer
keeps the newest 1,000 lines and at most 64 KiB, marks each line with its
stream, and records that earlier output was dropped. Output SHALL be decoded
incrementally so a multi-byte character split across read chunks is not
corrupted. Invalid bytes SHALL decode as replacement characters. Terminal
escape sequences (CSI/OSC) SHALL be stripped from captured lines, and a bare
carriage return SHALL overwrite the current line. Core SHALL keep the most
recent 5 runs per workspace. A finished run is evicted to make room. A submit
while 5 runs are still running SHALL fail with a typed too-many-runs error. Stopping a run SHALL end the shell and
every process it started. A run SHALL never block the panes or other commands.

#### Scenario: Exit code and output are captured
- **WHEN** the fake runner is scripted to print `ok` to stdout and `warn` to stderr and exit 3
- **THEN** the run state is exited(3) and the output window holds `ok` (stdout) and `warn` (stderr)

#### Scenario: Output beyond the bound keeps the tail
- **WHEN** a run prints 5,000 lines
- **THEN** the output window holds the last 1,000 lines and reports that earlier lines were dropped

#### Scenario: Split UTF-8 survives chunk boundaries
- **WHEN** the runner delivers `č` as two separate one-byte chunks
- **THEN** the captured line contains `č` and no replacement character

#### Scenario: Escape sequences and progress redraws are cleaned
- **WHEN** a run prints `[32mok[0m` and then `10%
50%
100%
`
- **THEN** the captured lines are `ok` and `100%`

#### Scenario: A sixth concurrent run is refused
- **WHEN** 5 runs are still running and another shell line is submitted
- **THEN** it fails with a typed too-many-runs error and no process is spawned

#### Scenario: Stop ends the process tree
- **WHEN** a real-shell run starts a child that sleeps for 60 seconds and Stop is requested
- **THEN** the run state becomes stopped and no process from that run is still alive

#### Scenario: Panes stay usable during a run
- **WHEN** a run is in progress and the active pane navigates to another folder
- **THEN** navigation completes and the run keeps its original working folder

### Requirement: Finished runs refresh the pane they came from
When a run reaches a terminal state, core SHALL invalidate the listing of the
originating tab if that tab still shows the run's working folder. A run reaching
a terminal state does not move any pane.

#### Scenario: Created file appears after the run
- **WHEN** a run creates `new.txt` in the pane folder and exits
- **THEN** a listing invalidation for the originating tab is emitted and the next window contains `new.txt`

### Requirement: Destructive patterns need explicit confirmation
Core SHALL match shell lines against a fixed list of destructive patterns:
recursive `rm` (`-r`, `-R`, `-rf` in any flag order), `rmdir /s`, `rd /s`,
`del /s`, `erase /s`, `Remove-Item` with `-Recurse`, `format`, `mkfs`,
`dd` with `of=`, `git reset --hard`, and `git clean` with `-f`. A matching line
submitted without confirmation SHALL fail with a typed confirmation-required
error. The error names the matched pattern and states that the command runs
outside Quickthorn Undo. The same line submitted with confirmation SHALL run. Lines
that do not match SHALL never ask. Run history and Quickthorn Undo SHALL NOT present
shell runs as undoable.

#### Scenario: Recursive delete asks once
- **WHEN** `rm -rf build` is submitted without confirmation
- **THEN** it fails with confirmation-required naming `rm -rf`, and no process is spawned

#### Scenario: Confirmed destructive line runs
- **WHEN** `rm -rf build` is submitted with confirmation
- **THEN** a run starts

#### Scenario: Ordinary line never asks
- **WHEN** `git status` is submitted without confirmation
- **THEN** a run starts

### Requirement: A line can be handed to the external terminal
Core SHALL provide `cmdline.run_in_terminal`. It starts the configured external
terminal (as `shell.open_terminal` resolves it) in the pane's local folder with
the line passed to the resolved shell, and it does not capture output or wait.
The destructive-pattern confirmation and the local-folder rule apply as for
captured runs.

#### Scenario: Interactive program goes to the terminal
- **WHEN** `cmdline.run_in_terminal` is submitted with `vim notes.txt` in a local pane
- **THEN** the fake terminal launcher records the pane folder and a command that runs the line in the resolved shell, and no captured run is created

### Requirement: Command history is local, ranked by folder, and forgettable
Core SHALL record each submitted shell line in a machine-local history store
beside the settings file. Each entry holds the line, the folder it last ran in,
its last exit code, the last run time and a use count. A line with a leading
space SHALL run but never be recorded. Equal lines SHALL be deduplicated. The
store is capped at 500 entries, oldest dropped first. A history query for a pane
SHALL rank entries from that pane's folder first, then by recency, and SHALL
filter by a case-insensitive prefix when one is given. Commands SHALL forget a
single entry and clear all entries. Saves SHALL be atomic. A malformed store
SHALL load as empty with a typed warning and SHALL NOT be overwritten until the
next successful record.

If history storage fails, core SHALL retain bounded session history and report
a typed storage warning on the history query. The next history query or history
write SHALL attempt recovery against the current disk contents. Recovery SHALL
merge pending records and matching exit updates without repeating a command.
An unsuccessful forget or clear SHALL return an error and keep the session view
intact so the action can be retried.

#### Scenario: History storage fails after a shell submission
- **WHEN** a public shell line runs while the history store is unavailable
- **THEN** the session history contains the line and its captured exit status, if available, with a storage warning
- **AND** after storage is restored, reopening history saves the retained changes without running the line again

#### Scenario: Leading space is never stored
- **WHEN** ` export TOKEN=abc` is run
- **THEN** the history contains no entry for it

#### Scenario: Current folder ranks first
- **WHEN** history holds `make` from folder A (older) and `ls` from folder B (newer), and the pane is in folder A
- **THEN** the history query lists `make` before `ls`

#### Scenario: Forget removes one entry
- **WHEN** `cmdline.history_forget` is called for `git push`
- **THEN** later history queries do not return `git push` and other entries remain

### Requirement: Completion offers pane entries and history
Core SHALL answer a completion query for a line and caret position with a
bounded list (at most 20) of candidates. In argument position, candidates are
active-pane entries whose names start with the partial word (case-insensitive),
returned as replacement text quoted for the resolved shell, with directories
marked. In first-word position, candidates are history lines that start with the
partial text. Completion SHALL read only the pane's existing listing and SHALL
NOT perform extra file-system I/O.

#### Scenario: Argument completes a quoted file name
- **WHEN** the pane holds `report final.csv`, the grammar is PowerShell, and completion is asked for `type rep` at the end
- **THEN** a candidate replaces `rep` with `'report final.csv'`

### Requirement: Dock state is drivable headless
Every dock behavior above SHALL be reachable through the wire API and therefore
through `quickthorn-cli`. `quickthorn-cli run [--path DIR] [--yes] [--terminal] -- <line>`
SHALL open a headless workspace at `DIR` (default: current directory), submit
the line, stream the captured stdout and stderr to the matching CLI streams, and
exit with the run's exit code. A navigate line SHALL print the resulting pane
path. A typed refusal (confirmation-required, no local folder, shell not found)
SHALL print the error and exit non-zero without running anything. `--yes`
supplies the destructive confirmation. `--terminal` uses the external-terminal
path.

#### Scenario: CLI propagates exit code and output
- **WHEN** `quickthorn-cli run -- <line>` runs on a local folder with a line that, in the resolved shell's grammar, prints `hi` and exits with code 4
- **THEN** stdout contains `hi` and the process exit code is 4

#### Scenario: CLI refuses destructive line without --yes
- **WHEN** `quickthorn-cli run -- "rm -rf build"` runs without `--yes`
- **THEN** it exits non-zero with the confirmation-required message and `build` still exists
