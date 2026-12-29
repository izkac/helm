# file-information Specification

## Purpose
TBD - created by archiving change desktop-file-tools. Update Purpose after archive.

## Requirements

### Requirement: Explicit bounded file information
Quickthorn SHALL provide Properties for the addressed file or selected set. Metadata work SHALL run on demand outside the workspace/listing lock, with bounded concurrency and result size. It SHALL report type, size where meaningful, available timestamps, permissions/read-only state, and symbolic link target where supported; unavailable fields and errors SHALL be explicit. It MUST NOT recursively scan directories, read file content, mutate permissions or follow links recursively.

#### Scenario: Slow metadata does not block navigation
- **WHEN** a Properties metadata probe is held pending
- **THEN** listing queries and navigation still complete and closing the dialog prevents stale results from reopening it

#### Scenario: Closing does not create unlimited blocked workers
- **WHEN** a file-information probe is stalled and the user repeatedly closes and starts new requests
- **THEN** the worker limit remains enforced until the stalled native call returns, without blocking navigation or waiting for that worker during closure

#### Scenario: Results are paged and bounded
- **WHEN** Properties inspects a large selected set
- **THEN** each query returns at most 256 rows, retained result data stays within its byte bound, and one failed file does not hide information available for other files

#### Scenario: Links and directories are inspected safely
- **WHEN** Properties opens for a symbolic link or directory
- **THEN** it displays the link's available target or directory metadata without recursive traversal

### Requirement: Exact text and application handoffs
Quickthorn SHALL provide Copy Path, Copy Names, and Open With from discoverable commands and desktop context menus. Exports SHALL use a coherent core-owned selection-or-cursor snapshot and preserve exact names. Clipboard failures SHALL be visible. Open With SHALL use an explicit application choice and structured arguments, require an OS-accessible path, and reject unsupported provider handoffs with an action hint. The shared selection and metadata operations SHALL be exercisable from the CLI.

#### Scenario: Names with punctuation remain data
- **WHEN** selected files contain spaces, Unicode, quotes or shell metacharacters
- **THEN** copied names and launched arguments preserve the original values without shell interpretation

#### Scenario: Remote file has no OS path
- **WHEN** Open With is requested for a file whose provider cannot export an OS path
- **THEN** Quickthorn reports that the file must first be copied locally and does not download or launch it

#### Scenario: Later selection changes do not redirect a launch
- **WHEN** Open With captures one selected set and the user later changes selection or navigates before choosing an application
- **THEN** the request token still addresses the original captured files and launches no file from the later selection

### Requirement: Properties routes to the system dialog when it can
Quickthorn SHALL open the operating system's Properties dialog for the chosen set when
**every** entry in that set has an OS-accessible path and the platform route is
available. When any entry has no OS path, or the route is unavailable or fails,
Quickthorn SHALL fall back to its own bounded Properties dialog and SHALL say why the
system dialog was not used. The route decision SHALL be made from the same
core-owned selection-or-cursor snapshot the other file handoffs use, so that one
definition of "the chosen set" governs every file tool. Quickthorn MUST NOT split a
single request across both dialogs, and MUST NOT silently drop entries to make
the system route apply.

#### Scenario: Local files open the system dialog
- **WHEN** Properties is invoked on a chosen set whose entries all have OS paths,
  on a system where the route is available
- **THEN** the operating system's own dialog is requested for exactly those
  files, and Quickthorn's own dialog is not shown

#### Scenario: A set without OS paths falls back with a reason
- **WHEN** Properties is invoked on a chosen set containing an archive member or
  a remote entry with no OS path
- **THEN** Quickthorn's own bounded dialog opens for the whole set and states that the
  system dialog was unavailable for these files

#### Scenario: A mixed set is not split
- **WHEN** Properties is invoked on a set where some entries have OS paths and
  some do not
- **THEN** exactly one dialog opens — Quickthorn's own — covering the whole set, and no
  entry is dropped to make the system route apply

#### Scenario: A failed system route still answers the question
- **WHEN** the system dialog route is attempted and fails or times out
- **THEN** Quickthorn's own dialog opens for the same captured set and the failure is
  reported, rather than the command ending in an error with nothing shown

### Requirement: The route decision is exercisable without a desktop
The route decision SHALL be inspectable from the CLI: for a given chosen set, a
headless caller SHALL be able to learn which route Quickthorn would take and why,
without a desktop session and without opening any dialog.

#### Scenario: CLI reports the route and its reason
- **WHEN** a headless caller asks which Properties route a chosen set would take
- **THEN** the answer names the route and, when it is the fallback, the reason —
  and no dialog is opened by asking

### Requirement: Folder Properties targets the captured folder

When Properties is invoked from a pane's folder context rather than from the chosen set, Quickthorn SHALL target the captured folder itself.

- **Routing:** it SHALL apply the same system-dialog-or-fallback routing rules to that single folder.
- **Marks:** it SHALL NOT include, replace or clear marked files.
- **Staleness:** if the captured folder is stale when Properties runs, because the tab, directory or listing source changed, Quickthorn SHALL refuse with a reason instead of opening Properties for whatever the pane now shows.

#### Scenario: Marks do not redirect folder Properties
- **WHEN** files are marked and Properties is chosen from the pane background menu
- **THEN** the Properties request names the current folder, and the marks remain unchanged

#### Scenario: Stale folder Properties refuses
- **WHEN** the pane navigates to another directory between opening the background menu and choosing Properties
- **THEN** no Properties dialog opens for either directory, and a stale-context reason is shown
