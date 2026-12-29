# external-editor Specification

## Purpose
TBD - created by archiving change phase-6-external-editor. Update Purpose after archive.

## Requirements

### Requirement: External editor is resolved from the environment

Quickthorn SHALL resolve the external editor command from the configured editor
setting when that setting is present and non-empty, otherwise from the process
environment preferring non-empty `VISUAL` over non-empty `EDITOR`, and
otherwise from the supported-platform default. The defaults SHALL be
`notepad.exe` on Windows, `open -e` on macOS, and `xdg-open` on Linux.
An unsupported platform with no setting or environment editor MUST fail with a
typed `EditorNotConfigured` (or equivalent) error naming the available
overrides. Quickthorn MUST NOT open an internal editor in this capability.

The configured setting takes precedence because it is the most specific user
choice. Environment editors preserve machine-wide preferences. The platform
fallback makes a fresh install useful without configuration.

#### Scenario: The configured editor wins over the environment and platform

- **WHEN** the editor setting is set to a program, `VISUAL` and `EDITOR` are
  set to different programs, and `file.edit` succeeds for a local file
- **THEN** the launcher is invoked with the configured program

#### Scenario: VISUAL wins over EDITOR and platform

- **WHEN** the editor setting is empty or absent, both `VISUAL` and `EDITOR`
  are set to non-empty distinct programs, and `file.edit` succeeds for a local
  file
- **THEN** the launcher is invoked with the `VISUAL` program

#### Scenario: EDITOR is used when VISUAL is missing

- **WHEN** the editor setting is empty or absent, `VISUAL` is unset or empty,
  and `EDITOR` is set
- **THEN** the launcher is invoked with the `EDITOR` program

#### Scenario: Empty overrides use the platform default

- **WHEN** the editor setting is empty or absent, `VISUAL` and `EDITOR` are
  unset or empty, and `file.edit` runs on a supported platform
- **THEN** the launcher receives that platform's default command and the file
  path as separate process arguments

#### Scenario: Unsupported platform without overrides is typed failure

- **WHEN** the setting and environment editors are empty and the current
  platform has no defined fallback
- **THEN** `file.edit` fails with a typed not-configured error and no process
  is spawned

### Requirement: Local OS paths open in a detached external process
When the target VPath has an OS path via `VfsProvider::to_os_path`, Quickthorn SHALL
spawn the resolved editor as a detached child with that OS path as an
argument and MUST NOT block waiting for the editor to exit. Success means the
process was started.

#### Scenario: Local file launches editor
- **WHEN** `file.edit` targets a file on a LocalProvider path and an editor
  is configured
- **THEN** the platform launcher is called with the editor program and the
  file's OS path, and the command completes without waiting for editor exit

### Requirement: Non-local and directory targets are refused
Quickthorn SHALL refuse external-editor open when `file.edit` targets a directory (without spawning) or when `to_os_path` returns Unsupported AND the target provider is read-only (such as `.7z`, `.rar`, or read-only remotes), failing with a typed unsupported error that includes an action hint (for example: copy the file out first). When `to_os_path` returns Unsupported on a **writable** regular file (such as SFTP or a writable `.zip`/`.tar`/`.tar.gz` archive), Quickthorn SHALL open the file through a tracked `remote-edit-session` rather than refusing or leaving an untracked temp copy.

#### Scenario: Remote or archive path is unsupported
- **WHEN** `file.edit` targets a regular file on a read-only non-local provider (such as a `.7z` archive or read-only remote) whose provider does not support `to_os_path` or writes
- **THEN** the command fails with a typed unsupported error including an action hint and no process is spawned

#### Scenario: Writable remote or archive file opens via tracked edit session
- **WHEN** `file.edit` targets a regular file on a writable SFTP or `.zip` mount
- **THEN** Quickthorn opens a tracked `EditSession` for that file and launches the resolved editor against its private temp path

#### Scenario: Directory is refused
- **WHEN** `file.edit` targets a directory with a local OS path
- **THEN** the command fails with a typed error and no process is spawned

### Requirement: Platform editor launcher is injectable
`quickthorn-platform` SHALL expose an injectable editor-launch port with a
production OS implementation and a Fake that records invocations for tests.
Core and CLI production paths MUST go through this port rather than calling
`std::process` directly.

#### Scenario: Fake records launch
- **WHEN** tests inject FakeEditor and dispatch a successful `file.edit`
- **THEN** the Fake records the editor program and file OS path

### Requirement: file.edit is the sole entry for external edit
External editor open MUST be reachable through the registered `file.edit`
command (optional path argument; default active-pane cursor file) so keymap,
palette, and API share one path.

#### Scenario: Cursor default
- **WHEN** `file.edit` is dispatched with empty/omitted path and the active
  cursor is a local file
- **THEN** that cursor file is opened in the external editor

### Requirement: External editor can open at a line

Quickthorn SHALL accept an optional editor line-argument setting of argument templates using `{path}`, `{line}` and `{column}`. When a line is known and the setting is present, `file.edit` SHALL launch the editor with the expanded arguments as separate process arguments. Without the setting, the editor SHALL open the file as before.

#### Scenario: Line-aware launch

- **WHEN** the setting is `["--goto", "{path}:{line}:{column}"]` and the user edits a Find hit at line 42, column 7
- **THEN** the launcher receives `--goto` and `<path>:42:7` as two arguments

#### Scenario: No line form configured

- **WHEN** the setting is absent
- **THEN** the editor receives only the file path, as without a line
