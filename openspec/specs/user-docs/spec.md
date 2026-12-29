# user-docs Specification

## Purpose
TBD - created by archiving change phase-7-docs. Update Purpose after archive.

## Requirements

### Requirement: User guide covers the daily-driver loop
The repository SHALL provide `docs/user-guide.md` written for end users (not
agents). It SHALL include sections that cover: opening the desktop app,
dual-pane and tab navigation, selection and copy/move/mkdir/delete (including
trash vs permanent delete), archives as directories, find/view/quick-view/
multi-rename, remote connections or OS-mounted network locations, and how to
reach settings / the live keymap reference (`quickthorn-cli keymap list`). It SHALL
note major MVP limitations honestly where they affect daily use (e.g. unsigned
installers, NAS via OS mount).

#### Scenario: Required sections are present
- **WHEN** a reader opens `docs/user-guide.md`
- **THEN** the document contains identifiable sections for install/open,
  navigation, file operations, archives, find/view, connections, and settings
  or keymap

### Requirement: TC migration one-pager is a chord cheat sheet
The repository SHALL provide `docs/tc-migration.md` titled or subtitled so a
Total Commander user recognizes the “hands already know Quickthorn” intent. It SHALL
present a chord comparison table for the core TC daily set and SHALL call out
documented deviations from ARCHITECTURE §7.2 (at least Ctrl+F and Ctrl+P).

#### Scenario: Core F-keys appear in the table
- **WHEN** a TC user opens `docs/tc-migration.md`
- **THEN** the cheat sheet includes F3–F8 (or equivalent view/edit/copy/move/
  mkdir/delete) mapped to Quickthorn behavior

### Requirement: User docs are discoverable from the docs map
`docs/AGENT-INDEX.md` SHALL list the user guide and TC-migration docs. 
`docs/running-quickthorn.md` SHALL point readers seeking end-user documentation to
those files (without rewriting running-quickthorn into a user manual).

#### Scenario: Index links resolve
- **WHEN** a reader consults AGENT-INDEX for user documentation
- **THEN** rows exist linking to `user-guide.md` and `tc-migration.md`

### Requirement: User docs explain live Keyboard Help and V2-b input coverage
The user guide and desktop-running documentation SHALL explain that F1 opens a searchable reference generated from the active command registry and keymap, including alternate and unbound commands, and that bindings changed in Settings appear after reopening Help. The V2 plan SHALL mark Help and final pointer and keyboard acceptance complete only after the exact packaged-WebKit product loop passes.

#### Scenario: User finds current shortcuts without static drift
- **WHEN** a user reads the desktop help documentation
- **THEN** it directs them to F1 and states that Help reflects the active keymap rather than a compiled shortcut table

#### Scenario: V2-b status names executed evidence
- **WHEN** the final product loop is green
- **THEN** the V2 plan records the packaged pointer and keyboard workflow outcomes and marks V2-b complete

### Requirement: User docs explain global undo and its limits
The user guide, keybinding reference, TC migration table, and running guide SHALL
document `Ctrl+Z` / `file.undo` as one global undo step. They SHALL list
the supported operation classes, state that focus/pane does not select the
action, and explain busy, stale/collision, unsupported-provider, replaced,
and spent states in plain language.

#### Scenario: Permanent delete is not advertised as recoverable
- **WHEN** a user reads the file-operation and undo documentation
- **THEN** Shift+Delete remains described as permanent and excluded from global undo

#### Scenario: Icon placement is documented consistently
- **WHEN** a user reads the desktop controls section
- **THEN** it identifies the undo arrow beside global queue progress and gives the same `Ctrl+Z` shortcut shown by the live UI

### Requirement: Assisted SMB mount is documented as OS-owned
User and operator docs SHALL describe Linux desktop Connect and open as showing the OS
(GVfs/GTK) login dialog, not as success of a system file manager, and SHALL
NOT tell desktop users to run `gio mount` in a terminal to authenticate.
CLI `--open` MAY still be documented as a terminal prompt. Quickthorn MUST NOT be
described as storing an SMB password.

#### Scenario: User guide names the OS login dialog
- **WHEN** a reader opens the network-locations section of the user guide
- **THEN** Connect and open on Linux desktop is described as the OS credential dialog
  (not a terminal `gio mount` step)

#### Scenario: Guide says an already-mounted share just opens
- **WHEN** a reader opens the NAS / SMB section of the user guide
- **THEN** it says Open goes to an already-mounted share and does not treat
  “already mounted” as an error

#### Scenario: Guide names the visible connection actions
- **WHEN** an operator reads the Connect to server section
- **THEN** it documents Connect and open as OS mount/auth, explicit saved SMB rows, share browsing/disconnect, and connect-at-startup without claiming Quickthorn mounted the share itself

### Requirement: User docs explain folder suggestions and their privacy
The user guide SHALL explain the following about Suggested folders:

- what is learned: local folders only, with a decayed visit count and a last-visit date, and no times, files or visit history;
- where the file lives on each platform, and its override variable;
- the built-in exclusions (temp, trash, Quickthorn's data folder, remote and virtual routes, unknown volumes) and the network and removable defaults;
- how to write exclusion patterns;
- how to Forget, Never suggest, Clear all and turn suggestions off, and that turning off deletes the file and its backups;
- that suggestions are never exported, imported, synced or stored with favorites, and never reorder favorites;
- that the default depends on the recorded measurement gate.

The guide SHALL state that the opt-in `QUICKTHORN_SUGGESTIONS_TRACE` measurement trace records folder paths and must not be shared. `docs/running-quickthorn.md` SHALL document the quickthorn-cli suggestions commands, the store flags and the environment variables. The TC migration guide SHALL list Suggested folders as a Quickthorn-specific addition that leaves the hotlist's saved order untouched. The config examples SHALL show every new setting with its default.

#### Scenario: A privacy question is answerable from the guide
- **WHEN** a reader asks what Quickthorn stores about visited folders and how to erase it
- **THEN** the user guide section answers with the exact fields, file location, exclusions, and the Forget, Clear and turn-off steps

#### Scenario: Examples match the loaders
- **WHEN** the checked settings example and the folder-suggestions example are loaded by the production parsers
- **THEN** both succeed and show the documented defaults and schema

### Requirement: User docs explain favorites import and export
`docs/tc-migration.md` SHALL include a section that shows a Total Commander user how to import their directory hotlist with a dry run first. The section SHALL explain how submenus flatten to one group level, what happens to accelerators, `%COMMANDER_PATH%`-style variables, second-pane paths and command entries, how `RedirectSection` is handled, which encodings are accepted, and how to undo. `docs/user-guide.md` SHALL cover every import source and both export formats. It SHALL state the platform limits: Explorer Quick Access works on Windows only, cannot tell pinned folders from frequent ones and imports only selected folders. Finder sidebar import is not supported. Export contains paths and host names but no credentials. `docs/running-quickthorn.md` SHALL list the CLI grammar.

#### Scenario: TC user finds the import path
- **WHEN** a Total Commander user reads `docs/tc-migration.md`
- **THEN** it shows the `quickthorn-cli hotlist import --from tc … --dry-run` command and the desktop Import… route, and explains that hotlist commands are skipped

#### Scenario: Platform limits are stated
- **WHEN** a macOS user looks for Finder sidebar import in the user guide
- **THEN** the guide states that it is not supported and why, rather than omitting it
