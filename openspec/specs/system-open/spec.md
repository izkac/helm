# system-open Specification

## Purpose

Quickthorn opens ordinary files in the user's default application. It routes
navigation, executable launches and network shares separately so each
action uses the appropriate platform behavior.

## Requirements
### Requirement: A local file opens with the OS default handler

The command `file.open_system` SHALL open its target path with the
operating system's default handler (the `xdg-open` family: `xdg-open` on
Linux, `open` on macOS, `explorer.exe` on Windows) as a detached process
that outlives the workspace, resolving the target from the active cursor
when no explicit path is given. The spawn MUST NOT block the workspace and
MUST NOT capture the child's lifetime.

#### Scenario: Cursor file opens detached

- **WHEN** `file.open_system` is dispatched with the cursor on a local file
- **THEN** the platform opener is spawned detached for that path and the
  command reports success without waiting for the child

#### Scenario: Paths with spaces survive quoting

- **WHEN** `file.open_system` targets a local path containing spaces
- **THEN** the spawned opener receives the exact path as one argument

#### Scenario: Opening a document on Windows shows no command prompt

- **WHEN** the user double-clicks an HTML file or presses Enter on it in a Windows pane
- **THEN** Quickthorn passes the file path directly to Explorer for the default browser to open, without starting a command prompt

### Requirement: Non-local and failing targets refuse with typed errors

`file.open_system` SHALL fail with a typed error — and spawn nothing — when
the target is not on a local OS path (e.g. an SFTP location), and SHALL
surface a typed spawn error when the platform opener cannot be started.
The refusal MUST name the reason so frontends can present it honestly.

#### Scenario: Remote path refuses

- **WHEN** `file.open_system` targets a file on a remote provider
- **THEN** the command fails with a typed non-local-path error and no
  process is spawned

#### Scenario: Missing opener surfaces a typed error

- **WHEN** the platform opener binary cannot be spawned
- **THEN** the command fails with a typed spawn error rather than silent
  success

### Requirement: A validated SMB URL opens with the OS default handler

The system-opener port SHALL support canonical SMB URLs and structured mount
argv in addition to local paths. Arbitrary caller-provided URLs MUST NOT reach
this port through the SMB assistance command; the command SHALL rebuild and
validate the URL from host and share fields first.

On Linux desktop, `invoke_wait` for SMB assistance SHALL mount via GIO
`mount_enclosing_volume` with GTK `MountOperation` and MUST NOT capture
`gio` CLI stdio (that swallows the OS login dialog). On CLI/TTY Linux,
`invoke_wait` SHALL spawn the planner argv (`gio mount` plus the URL) with
inherited stdio and wait until the child exits or five minutes. Failure
reasons SHALL be the GIO/GVfs or child text; they MUST NOT tell the user to
install `xdg-open` for this path. Local `file.open_system` MUST remain
detached. Test doubles SHALL record, refuse, or fail URLs and mount argv
without spawning.

#### Scenario: Linux desktop mount uses GTK MountOperation
- **WHEN** the desktop Open command mounts an SMB URL on Linux
- **THEN** the opener uses GIO mount with GTK MountOperation rather than a stdio-captured `gio` process

#### Scenario: CLI mount inherits a terminal
- **WHEN** `quickthorn-cli smb-assist --open` runs on a TTY
- **THEN** `gio mount` is spawned with inherited stdio so the user can authenticate in that terminal

#### Scenario: SMB mount argv opens as structured arguments
- **WHEN** the SMB assistance command opens a valid plan and the mount process starts without an error
- **THEN** the platform receives the planner argv as separate arguments, including the whole URL as one argument

#### Scenario: Early GVfs failure stays typed without an xdg-open hint
- **WHEN** the mount fails and no matching network Location is listed
- **THEN** the command returns a typed URL-open error containing the GVfs/GIO or child reason and does not mention `xdg-open`

#### Scenario: URL opener refusal stays typed
- **WHEN** the mount process cannot start or a fake refuses the URL
- **THEN** the command returns a typed URL-open error and does not report a mounted share

#### Scenario: Local file open stays detached
- **WHEN** `file.open_system` is dispatched for a local path
- **THEN** the command reports spawn success without waiting for the child or capturing SMB wait behavior

### Requirement: Item activation dispatches exactly one validated target

The shared `file.activate` command SHALL activate only the current item or an explicitly validated rendered target, independent of marked batch sources. It SHALL navigate directories, synthetic parents and supported archives through existing navigation semantics, launch a platform-runnable application/executable, or open an ordinary local file with its association. Existing Find-result activation SHALL retain reveal-parent-and-cursor behavior. OS handoffs SHALL preserve unrelated marks and Quickthorn’s logical pane focus; navigation SHALL retain existing selection-reset rules. Explicit `nav.enter`, F3 View, F4 Edit and `file.open_system` SHALL retain their existing meanings.

#### Scenario: Marked peers are not opened
- **WHEN** alpha and charlie are marked while echo is activated
- **THEN** only echo is opened or launched and unrelated marks remain

#### Scenario: Directory archive and parent activation
- **WHEN** a directory, supported archive or flagged parent is activated
- **THEN** the corresponding enter, mount/browse or parent navigation runs once

#### Scenario: Stale click refuses
- **WHEN** a rendered activation source refers to a replaced listing/session or target generation
- **THEN** no replacement file is opened or executed and a typed refusal is returned

#### Scenario: Find result keeps its navigation contract
- **WHEN** a result row in an existing Find view is activated
- **THEN** Quickthorn reveals the result in its parent with the appropriate cursor

### Requirement: Executable activation uses platform execution semantics

Runnable classification and execution SHALL happen on demand behind the core/platform boundary. POSIX regular executables SHALL respect execute permissions and supported interpreter/shebang rules; macOS application bundles and Windows runnable types SHALL use their native platform launch route. Exact paths SHALL be passed through structured arguments or native APIs without command-string interpolation. Unsupported executable/script forms and non-OS-mapped paths SHALL produce a typed refusal rather than guessed execution. Launch SHALL run off the workspace lock and remain detached from workspace lifetime. Reported success SHALL mean the OS accepted the handoff, not proof of a displayed application window; exposed association/spawn failures SHALL be surfaced to the user.

#### Scenario: Executable writes one marker
- **WHEN** a controlled runnable local fixture is activated
- **THEN** the exact target launches once with its containing directory as working directory where direct execution applies, and one expected marker is produced

#### Scenario: Metacharacters remain filename characters
- **WHEN** an executable path contains spaces and shell metacharacters
- **THEN** only that path is passed to the launcher and no interpolated command runs

#### Scenario: Unavailable target gives a reason
- **WHEN** the OS handler is missing, execution is unsupported or a target cannot map to an OS path
- **THEN** the command exposes a useful typed reason and does not silently do nothing

#### Scenario: Ordinary association opens
- **WHEN** a file with a controlled registered association is activated
- **THEN** the handler receives the intended path once

