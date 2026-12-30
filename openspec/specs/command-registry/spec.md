# command-registry Specification

## Purpose
Define the stable command IDs, arguments and descriptions that the keymap, palette and API use to invoke workspace actions.

## Requirements

### Requirement: Commands are registered under stable string ids
`quickthorn-core` SHALL provide a command registry mapping a stable string id (for example `nav.parent`, `panel.switch`) to a human-readable title, a category, a typed argument schema, and a default key binding. Every user-invokable behavior in this change MUST be reachable only through a registered command, so keymaps, the palette, and the API all invoke one registry.

#### Scenario: Registered command is invokable by id
- **WHEN** a registered command id is dispatched with valid arguments
- **THEN** the command executes and its effect is observable in workspace state

#### Scenario: Unknown id is a typed error
- **WHEN** an unregistered command id is dispatched
- **THEN** a typed error naming the unknown id is returned and no state changes

### Requirement: Arguments are validated against the registered schema
Command arguments SHALL be carried as structured data and validated against the command's registered argument schema before the handler runs. A command registered as taking no arguments MUST reject a call carrying arguments.

#### Scenario: Malformed arguments are rejected
- **WHEN** a command is dispatched with an argument of the wrong type
- **THEN** a typed validation error is returned and the handler does not run

#### Scenario: Valid arguments reach the handler
- **WHEN** a command taking a pattern argument is dispatched with a valid string
- **THEN** the handler receives that pattern

### Requirement: Registry is enumerable with current bindings
The registry SHALL expose an enumeration of every command with its id, title, category, and the key binding currently resolving to it. The enumeration is bounded by registry size, which is a property of the build rather than of user data.

#### Scenario: Enumeration reports bindings
- **WHEN** the registry is enumerated
- **THEN** each entry reports the chord currently bound to that command, or none when unbound

### Requirement: Enumeration marks commands a palette cannot run
Each enumerated command SHALL report `requires_arguments` when its own argument check rejects `null` arguments, and `internal` when the catalog marks it as frontend plumbing (context-menu selection tokens, connection-attempt stages, saved-connection listing, clipboard offer loss). Both fields are omitted when false, so older clients decode unchanged. Palettes SHALL hide internal commands and commands requiring arguments they cannot collect.

#### Scenario: Plumbing and argument-only commands are marked
- **WHEN** the registry is enumerated
- **THEN** `connections.attempt.begin` and `select.context_release` report `requires_arguments`, `select.context_prepare` reports `internal`, and `nav.parent` reports neither

### Requirement: Fuzzy matching backs the command palette
The registry SHALL provide fuzzy matching over command titles and ids, returning ranked results. This is the palette's search backend; palette presentation is out of scope for this capability.

#### Scenario: Fuzzy query ranks matches
- **WHEN** the registry is queried with a subsequence of a command's title
- **THEN** that command appears in the ranked results

#### Scenario: Non-matching query returns nothing
- **WHEN** the registry is queried with a string matching no command
- **THEN** an empty result set is returned rather than an error

### Requirement: Phase-2A command coverage
The registry SHALL contain every command needed to drive the phase, covering pane switching and swapping, enter/parent/root/refresh, open-in-other-pane, the drive menu, tab open/close/next/previous, per-pane history back/forward and the history list, hotlist, quick filter, sort, cursor movement, the palette entry point, and the full selection command set.

The registry SHALL additionally contain the file operation commands the operation engine backs: copy, move, rename in place, make directory, create file, trash, and permanent delete. Each SHALL carry a registered argument schema and be enumerable with its binding, exactly like every other command — a file operation is not a special case of dispatch.

The registry SHALL NOT contain a command that no engine implements. A registered id that dispatches to nothing is worse than an absent one, because a palette will offer it and a keymap will bind it.

The coverage bar is **drivability, not a checklist**: every piece of state a phase introduces MUST be reachable through some registered command. A cursor that no command can move, or a tab that no command can activate, fails this requirement even though the state itself exists — because `MVP-PLAN.md`'s Phase 2 exit criterion is that a Total Commander user can navigate blind.

#### Scenario: Navigation and selection commands are present
- **WHEN** the registry is enumerated
- **THEN** it contains ids for pane switch, enter, parent, root, refresh, new tab, close tab, history back, swap panes, quick filter, and every selection command

#### Scenario: Every introduced state is reachable by command
- **WHEN** the registry is enumerated
- **THEN** it contains a command that moves the cursor, a command that activates a different tab, and a command that changes the sort order, so no state introduced by this phase is unreachable

#### Scenario: File operation commands are present and dispatch to the engine
- **WHEN** the registry is enumerated
- **THEN** it contains file copy, move, rename, make-directory, create-file, trash, and permanent-delete commands, and dispatching each submits a job to the operation engine

#### Scenario: No file operation command lacks an implementation
- **WHEN** every registered command whose id names a file operation is dispatched against a workspace with an engine
- **THEN** each produces a job, and none returns an unimplemented or no-op result

#### Scenario: File operation commands validate their arguments like any other
- **WHEN** a file operation command is dispatched with arguments that do not fit its registered schema
- **THEN** it is refused with a typed error and no job is submitted

### Requirement: Recovered-job resume has a stable registered command
The command registry SHALL contain a stable command id for resuming a recovered job. Its argument schema MUST require exactly one opaque job identifier, and dispatch SHALL route to `Command::ResumeRecovered` through the ordinary command path.

The command SHALL be enumerable for frontend discovery but MAY remain unbound by default because the job panel supplies the job-specific control.

#### Scenario: Recovered resume is enumerable
- **WHEN** the registry is enumerated
- **THEN** it includes the recovered-resume command with its title, category, and job-id argument schema

#### Scenario: Valid dispatch resumes the named recovered job
- **WHEN** the recovered-resume command is dispatched with the id of an abandoned recovered job
- **THEN** the command reaches `Command::ResumeRecovered` for that job

#### Scenario: Missing job id is rejected
- **WHEN** the recovered-resume command is dispatched without a job identifier
- **THEN** argument validation returns a typed error and no job changes state

#### Scenario: No default chord is required
- **WHEN** the recovered-resume registry entry has no key binding
- **THEN** enumeration reports it as unbound and the job panel can still invoke it by id

### Requirement: Trash is a registered recoverable-delete command
The command registry SHALL contain a stable `file.trash` command that submits a trash job for the current selection. Its identity (id and title) MUST NOT claim the deletion is permanent.

#### Scenario: Trash is discoverable
- **WHEN** the registry is enumerated and searched for trash
- **THEN** `file.trash` is offered

#### Scenario: Permanent delete remains explicitly permanent
- **WHEN** `file.delete_permanent` is inspected
- **THEN** its id and title still state that the deletion is permanent

### Requirement: Create file is a registered empty-file command
The command registry SHALL contain a stable `file.create` command that submits a create-file job for a caller-supplied name relative to the active pane path. Its argument schema MUST require a non-empty name.

#### Scenario: Create is discoverable
- **WHEN** the registry is enumerated and searched for create
- **THEN** `file.create` is offered

#### Scenario: Missing name is rejected
- **WHEN** `file.create` is dispatched without a name
- **THEN** argument validation returns a typed error and no job is submitted

### Requirement: New folder accepts a relative folder path
`file.mkdir` SHALL accept a single folder name or a relative folder path whose segments are separated by `/` or `\` (a trailing separator is ignored), resolved under the active pane path. A multi-segment path SHALL submit one mkdir job that creates every missing folder among the typed segments and the final folder; folders above the typed segments are never created. Absolute paths (a leading separator or a drive such as `C:`), `.` or `..` segments, empty segments and whitespace-only names SHALL be refused before any job is submitted, as `InvalidPath` with a reason a dialog can show inline. Desktop New folder SHALL show that reason inline and stay open. The job's title SHALL read "Creating folder <name>".

#### Scenario: Nested folder path
- **WHEN** `file.mkdir` runs with `new_dir_test/sub_nested` (or `new_dir_test\sub_nested`) in a folder without `new_dir_test`
- **THEN** one mkdir job creates `new_dir_test` and `new_dir_test/sub_nested`, and Undo removes exactly the folders that job created

#### Scenario: Unusable folder path is refused
- **WHEN** `file.mkdir` runs with `/abs`, `C:\x`, `a/../b` or `a//b`
- **THEN** it returns `InvalidPath` with a reason and no job is submitted

### Requirement: Pack is a registered NameArgs command
The command registry SHALL contain a stable `file.pack` command that submits a pack job for a caller-supplied archive file name relative to the other pane’s current directory. Its argument schema MUST require a non-empty name. Sources MUST follow the same selection-or-cursor rule as `file.copy`.

#### Scenario: Pack is discoverable
- **WHEN** the registry is enumerated and searched for pack
- **THEN** `file.pack` is offered

#### Scenario: Missing name is rejected
- **WHEN** `file.pack` is dispatched without a name
- **THEN** argument validation returns a typed error and no job is submitted

### Requirement: Locations list and open are registered commands
The command registry SHALL contain stable `locations.list` and `locations.open` commands. `locations.open` MUST require a location id argument. Listing MAY accept an optional refresh flag (or a separate refresh command) so callers can force a re-probe.

#### Scenario: List is discoverable
- **WHEN** the registry is enumerated and searched for locations
- **THEN** `locations.list` is offered

#### Scenario: Open without id is rejected
- **WHEN** `locations.open` is dispatched without a location id
- **THEN** argument validation returns a typed error and no navigation occurs

### Requirement: Drive menu is not permanently unwired

The product path for Alt+F1/F2 SHALL use a frontend-rendered locations menu
fed by `Query::Locations` (or equivalent list) and `locations.open`.
`panel.drive_menu` SHALL be wired as a successful UI entry-point no-op so the
desktop can open that menu after execute; it MUST NOT remain permanently
`CommandNotWired`.

#### Scenario: Locations open is wired

- **WHEN** `locations.open` is dispatched with a valid id against a workspace
- **THEN** it does not return `CommandNotWired`

#### Scenario: panel.drive_menu is wired as entry-point

- **WHEN** `panel.drive_menu` is dispatched with a valid pane on a live
  workspace
- **THEN** it does not return `CommandNotWired`

### Requirement: Saved-connection commands are registered
The command registry SHALL register stable ids `connections.list`,
`connections.save`, `connections.delete`, and `connections.connect` with
human-readable titles suitable for palette search (including connect-by-nickname
wording), categories, and typed argument schemas. These commands MUST be
enumerable and fuzzy-matchable like other registry entries.

#### Scenario: connections.connect is registered
- **WHEN** the registry is enumerated
- **THEN** it includes `connections.connect` with a title referencing saved
  location or nickname connect

#### Scenario: Fuzzy finds connect saved
- **WHEN** the registry fuzzy matcher is queried with a subsequence of the
  connect-saved title
- **THEN** `connections.connect` appears in the ranked results

### Requirement: Find commands are registered
The command registry SHALL register stable ids `find.start`, `find.cancel`,
`find.jump`, and `find.feed_to_listbox` with human-readable titles suitable for
palette search (including “Find files” wording), categories, and typed argument
schemas. These commands MUST be enumerable and fuzzy-matchable like other
registry entries.

#### Scenario: find.start is registered
- **WHEN** the registry is enumerated
- **THEN** it includes `find.start` with a title referencing find files

#### Scenario: Fuzzy finds find files
- **WHEN** the registry fuzzy matcher is queried with a subsequence of the find
  files title
- **THEN** `find.start` appears in the ranked results

### Requirement: Viewer commands are registered
The command registry SHALL include `view.open`, `view.close`, and
`view.set_mode` (and `view.goto` when implemented) with human-readable titles,
categories, and schemars-backed argument schemas. Viewer behaviour MUST be
reachable only through these registered commands.

#### Scenario: view.open is invokable by id
- **WHEN** `view.open` is dispatched with a valid path argument (or resolves
  the active cursor file)
- **THEN** a viewer session becomes active for that path

#### Scenario: view.close is invokable by id
- **WHEN** `view.close` is dispatched with an active viewer
- **THEN** the viewer session is cleared

### Requirement: view.quick_toggle is registered
The command registry SHALL include `view.quick_toggle` with a human-readable
title, category, and schemars-backed argument schema (empty / null args
acceptable). Quick view MUST be reachable through this registered command.

#### Scenario: view.quick_toggle is invokable by id
- **WHEN** `view.quick_toggle` is dispatched
- **THEN** quick-view mode flips between enabled and disabled

#### Scenario: Fuzzy finds quick view
- **WHEN** the registry fuzzy matcher is queried with a subsequence of the
  quick view title
- **THEN** `view.quick_toggle` appears in the ranked results

### Requirement: file.edit opens the external editor
The command registry SHALL contain a stable `file.edit` command that opens the
configured external editor for a caller-supplied path or, when the path is
omitted/empty, the active pane cursor file. Argument schema MUST allow an
optional path. Behaviour MUST match the `external-editor` capability (resolve
editor, `to_os_path`, refuse non-local/directories).

#### Scenario: file.edit is discoverable
- **WHEN** the registry is enumerated and searched for edit
- **THEN** `file.edit` is offered

#### Scenario: file.edit with path is invokable by id
- **WHEN** `file.edit` is dispatched with a valid local file path and an
  editor is configured
- **THEN** the external editor launcher is invoked for that path

#### Scenario: file.edit without path uses cursor
- **WHEN** `file.edit` is dispatched with omitted path and the active cursor
  is a local file
- **THEN** the launcher is invoked for the cursor file's OS path

### Requirement: Multi-rename commands are registered
The command registry SHALL contain stable ids `file.multi_rename.preview`,
`file.multi_rename.apply`, and `file.multi_rename.undo`. Preview and apply
MUST accept rule arguments (search/replace, counter start/step/width, case).
Behaviour MUST match the `multi-rename` capability (preview without writes;
apply submits one MultiRename job; undo submits the reverse job).

#### Scenario: Multi-rename commands are discoverable
- **WHEN** the registry is enumerated and searched for multi_rename
- **THEN** preview, apply, and undo commands are offered

#### Scenario: Preview is invokable by id
- **WHEN** `file.multi_rename.preview` is dispatched with valid rules and a
  non-empty selection
- **THEN** a preview payload is returned and no MultiRename job is submitted

#### Scenario: Apply submits a MultiRename job
- **WHEN** `file.multi_rename.apply` is dispatched with valid non-colliding
  rules and a non-empty selection
- **THEN** exactly one MultiRename job is submitted

### Requirement: shell.open_terminal is registered
The command registry SHALL register `shell.open_terminal` as an executable
command that opens a platform terminal in the active pane directory (local OS
path via `to_os_path`, refuse non-local with typed error).

#### Scenario: shell.open_terminal is listed and dispatchable
- **WHEN** the command catalog is queried
- **THEN** `shell.open_terminal` is present and can be executed through the
  workspace dispatch path

### Requirement: panel.toggle_hidden is a registered command

The command registry SHALL contain `panel.toggle_hidden`, taking no arguments,
which flips hidden-entry visibility for the active pane. It SHALL carry the
default binding `Ctrl+H` so the keymap, the palette, and the API all reach one
implementation.

#### Scenario: The command is registered and enumerable

- **WHEN** the registry is enumerated
- **THEN** it includes `panel.toggle_hidden` with a title naming hidden-entry
  visibility and its current binding

#### Scenario: Dispatching it changes what the pane lists

- **WHEN** `panel.toggle_hidden` is dispatched against a pane listing a
  directory that contains a hidden entry
- **THEN** the entry's presence in the pane's view flips, and the change is
  observable through the ordinary listing query

#### Scenario: It rejects arguments

- **WHEN** `panel.toggle_hidden` is dispatched carrying arguments
- **THEN** a typed validation error is returned and no state changes

### Requirement: file.copy_path is a registered command

The command registry SHALL contain `file.copy_path`, which resolves the active
chosen set (selection, otherwise cursor) so a frontend can place exact paths on
the clipboard. The `vanilla-tc` preset SHALL retain its Ctrl+P binding. The
command SHALL be bindable and palette-searchable and refuse an absent or stale
chosen set. Path text SHALL cross the shared core API from a coherent snapshot
rather than being reconstructed in the frontend. Native clipboard writes and
errors belong to the platform/shell handoff.

The existing cursor-path query SHALL remain available for callers that
explicitly request only the cursor. Its absence result SHALL remain
distinguishable from an empty path.

#### Scenario: The command is registered and enumerable

- **WHEN** the registry is enumerated
- **THEN** it includes `file.copy_path` with a title naming the copy-path
  behavior

#### Scenario: The cursor entry's path is readable as text

- **WHEN** a pane's cursor rests on an entry and that pane's cursor path is
  queried
- **THEN** the entry's full path is reported as text

#### Scenario: Dispatching it with a cursor entry succeeds

- **WHEN** `file.copy_path` is dispatched with no selection and a cursor
  resting on an entry
- **THEN** the command succeeds and the coherent export contains that exact
  path

#### Scenario: Selection takes precedence

- **WHEN** `file.copy_path` is invoked with selected entries
- **THEN** the export contains exactly the selected paths rather than only the
  cursor path

#### Scenario: An empty pane is refused, not guessed

- **WHEN** `file.copy_path` is dispatched with no selection or cursor entry
  available
- **THEN** a typed error is returned and no path is produced

#### Scenario: The query reports absence rather than an empty string

- **WHEN** a pane with no cursor entry has its cursor path queried
- **THEN** the result distinguishes no entry from a path rather than reporting
  a placeholder path

### Requirement: Quick-filter entry and application are distinct commands
The registry SHALL enumerate no-argument `ui.quick_filter_open` as a UI entry command and SHALL retain `nav.quick_filter {pattern}` as the functional headless command. Dispatching the entry command MUST NOT invoke the functional command with an empty pattern.

#### Scenario: Entry command is discoverable without mutation
- **WHEN** a caller enumerates and dispatches `ui.quick_filter_open`
- **THEN** it finds a registered no-argument command and dispatch succeeds without changing the filter

#### Scenario: Functional command remains headlessly useful
- **WHEN** a caller dispatches `nav.quick_filter` with a pattern
- **THEN** core commits that pattern through the existing filter semantics

### Requirement: Keyboard Help is a registered UI entry command
The registry SHALL enumerate `ui.help_open` as a no-argument `Ui` command titled `Keyboard Help`. Executing it through the transport-neutral headless command path MUST succeed without mutating workspace state, and desktop presentation MUST remain a shell concern.

#### Scenario: Headless execution succeeds
- **WHEN** a CLI or other frontend executes `ui.help_open` with null arguments
- **THEN** core reports success and leaves workspace state unchanged

#### Scenario: Registry exposes Help metadata
- **WHEN** a frontend queries the active command registry
- **THEN** the result includes `ui.help_open`, its title, category, and every current binding

### Requirement: The TUI job panel has a stable registered entry point
The command registry SHALL contain a stable no-argument `queue.panel_open` command with a human-readable title and category. Dispatching it SHALL succeed as a UI entry-point no-op so a frontend can open its local job panel after ordinary key resolution; it MUST NOT submit, control, or mutate a job itself. The command SHALL be enumerable with every currently composed binding.

#### Scenario: Job-panel entry point is enumerable
- **WHEN** the command registry is enumerated with the terminal keymap active
- **THEN** `queue.panel_open` appears with its title, no-argument schema, and F2 binding

#### Scenario: Dispatch succeeds without changing queue state
- **WHEN** `queue.panel_open` is dispatched against a live workspace
- **THEN** it does not return `CommandNotWired` and no job is submitted, controlled, or resolved

#### Scenario: Entry point rejects arguments
- **WHEN** `queue.panel_open` is dispatched with a non-null argument payload
- **THEN** argument validation returns a typed error and queue state does not change

### Requirement: Viewer search and line navigation are registered and wired

The command registry SHALL enumerate wired commands `view.search`,
`view.search_next`, `view.search_previous`, `view.search_clear`, and
`view.goto_line` with typed argument schemas. Viewer-target omission SHALL
default to F3 where the command permits omission. Dispatching each command
MUST invoke the named target session's real search/navigation behavior; no
registered command may succeed without changing or validating domain state.

#### Scenario: Search commands are discoverable
- **WHEN** commands are enumerated or fuzzy-matched for viewer search
- **THEN** all viewer search/navigation command ids appear with their typed schemas

#### Scenario: Target routes to the requested session
- **WHEN** the same valid search is dispatched once to view and once to quick-view while both sessions exist
- **THEN** each session owns independent criteria, progress, and active-match state

#### Scenario: Malformed criteria fail before work starts
- **WHEN** `view.search` receives an empty or multiline needle or an unknown target
- **THEN** typed argument/domain validation refuses it and no worker starts

### Requirement: Quick-view search has a validated desktop entry command

The registry SHALL enumerate `view.quick_search_open` and the core handler
SHALL succeed only when quick view is enabled with a text session. The desktop
MAY focus its quick-view search control only after successful dispatch.

#### Scenario: Entry succeeds for a text quick-view session
- **WHEN** quick view is enabled on a readable text file and `view.quick_search_open` is dispatched
- **THEN** core validates the live target and the desktop may open and focus search

#### Scenario: Entry fails without a searchable target
- **WHEN** quick view is disabled, points at a directory, or resolved to a non-text mode
- **THEN** dispatch returns the corresponding typed reason and the desktop does not claim search opened

### Requirement: file.open_system is a registered command

`file.open_system` SHALL be registered in the command catalog with a
palette-discoverable title ("Open With System Viewer"), a typed argument
schema accepting an optional explicit path, and no default keybinding. It
SHALL be dispatchable through the same workspace command path as every
other command (palette, `quickthorn-cli`, workspace `exec`).

#### Scenario: Palette lists the command

- **WHEN** the command registry is enumerated
- **THEN** `file.open_system` appears with its title and empty default
  binding

#### Scenario: CLI can dispatch it

- **WHEN** `file.open_system` is executed through the headless workspace
  command path
- **THEN** it dispatches like any other command and returns its typed
  result or error

### Requirement: Global file undo is registered
The command registry SHALL contain stable no-argument command id `file.undo`
with a title that identifies global file-operation undo. Keymaps, palette,
desktop icon, TUI, and CLI SHALL invoke this registered command rather than a
frontend-local inverse.

#### Scenario: Undo is discoverable and invokable
- **WHEN** the registry is enumerated or searched for undo
- **THEN** `file.undo` is returned with its current binding and can be dispatched by id

### Requirement: Multi-rename undo remains a safe compatibility alias
`file.multi_rename.undo` SHALL remain registered for compatibility and SHALL
delegate to global undo only when the current slot belongs to a multi-rename
job. It MUST fail typed when another action owns the slot and MUST NOT undo
that unrelated action.

#### Scenario: Newer copy blocks legacy multi-rename alias
- **WHEN** a copy replaces a completed multi-rename in the global slot and `file.multi_rename.undo` is dispatched
- **THEN** the alias fails without submitting a reverse job for either action

### Requirement: File interchange and information commands are discoverable
The shared registry SHALL expose clipboard Copy/Cut/Paste, Copy Names, Properties and Open With actions with accurate titles. Desktop menus SHALL use live registry labels and bindings. File clipboard shortcuts SHALL yield to text-editing controls, and UI entry commands SHALL validate applicable core context before presenting a handoff. CLI clients SHALL be able to drive the underlying core export/import and information capabilities without needing a desktop dialog.

`file.properties`' registry entry SHALL describe both routes it can take: opening
the operating system's Properties dialog, and falling back to Quickthorn's own bounded
dialog when the chosen set has no OS-accessible path or the system route is
unavailable. The title SHALL remain a stable, route-neutral label — it MUST NOT
promise the system dialog, because a seat with no such facility, or a user
working inside archives and remote mounts, would never see it — and the
description SHALL carry the routing detail. A failure of the system route SHALL
be visible to the user, as the stated reason accompanying the fallback, and MUST
NOT be presented as an ordinary success.

#### Scenario: Commands match their available action
- **WHEN** the user inspects the command palette or file context menu
- **THEN** the new file actions are discoverable with their current key bindings and failures are shown rather than presented as success

#### Scenario: The Properties command describes what it actually opens
- **WHEN** the registry is enumerated
- **THEN** `file.properties` carries a route-neutral title and a description
  naming both the system dialog and its fallback, rather than describing only
  Quickthorn's own dialog or promising a route this machine may never take

### Requirement: Favorite and folder actions use the shared command catalog
The registry SHALL retain `hotlist.add` and `hotlist.go` and expose typed favorite edit/remove/reorder/group management/Undo, recent-clear and folder-open actions. New command IDs and argument schemas SHALL be frozen with catalog snapshots before frontend wiring. Capability/availability metadata SHALL identify unsupported current routes, missing stores, unresolved targets and stale mutations. All frontends and CLI SHALL execute these actions through their shared dispatch path; labels SHALL be discoverable using favorites, bookmarks, hotlist and folder-navigation wording.

#### Scenario: Every editor operation is headless
- **WHEN** CLI dispatches save/edit/reorder/group/remove/Undo through the registry
- **THEN** subsequent core queries and a fresh store load show the corresponding metadata effect without requiring a desktop component

#### Scenario: Virtual route reports unavailable saving
- **WHEN** the current route has no supported durable folder target
- **THEN** registry availability explains why Add current is unavailable and execution cannot save an unrelated hidden path

### Requirement: Picker shortcuts preserve the global navigation keymap
Ctrl+D SHALL retain the default hotlist picker entry; existing path entry, Alt+Down history and Alt+F1/F2 Locations SHALL remain unchanged. Picker action hints SHALL derive from shared scoped bindings. Optional Alt+1…9 assignments SHALL identify fixed favorite IDs, remain stable across filters/reorders and reserve no global chords. Proposed Ctrl+Enter/Alt+Enter target actions SHALL undergo native conflict checks and retain visible Open-menu alternatives. User rebinding SHALL be reflected in hints and help.

#### Scenario: Filtering does not retarget a quick key
- **WHEN** Alt+2 is assigned to one favorite and the user filters or reorders the collection
- **THEN** that scoped key still targets the assigned favorite ID rather than the second result

#### Scenario: Workspace shortcut is not stolen globally
- **WHEN** the picker is closed
- **THEN** its scoped target/quick-key handlers do not intercept global workspace bindings

#### Scenario: Rebound entry is discoverable
- **WHEN** the user rebinds the hotlist entry command
- **THEN** the toolbar tooltip, command catalog and keyboard help show its actual binding

### Requirement: Pane inspection is a named presentation intent
The registry SHALL expose `ui.pane_details_open` with a no-arguments schema,
human-readable title and UI category. The terminal SHALL open its bounded,
read-only pane inspection through the ordinary resolved command path. Headless
execution MAY acknowledge the frontend intent without mutating pane state.
Desktop SHALL refuse this terminal-only presentation with an actionable error.

#### Scenario: Inspection is discoverable and rebindable
- **WHEN** the terminal queries Commands or resolves its inspection binding
- **THEN** the named entry and live binding are returned, and invoking it opens pane details

#### Scenario: Desktop does not claim a presentation it cannot open
- **WHEN** desktop dispatches `ui.pane_details_open`
- **THEN** it returns a typed refusal identifying the terminal-only action

### Requirement: Destructive command schemas accept optional captured ownership
The existing `file.trash` and `file.delete_permanent` entries SHALL advertise optional `capture` ownership alongside `confirmed`. A supplied capture MUST be a valid scope object; null or malformed captures SHALL fail argument validation. Omitting capture SHALL preserve legacy null/empty/confirmed-only behavior. No new destructive command ID, binding or operation engine SHALL be introduced.

#### Scenario: Registered capture is snapshot guarded
- **WHEN** the catalog schema is generated
- **THEN** both destructive entries expose the same bounded Directory/Find ownership union and schema drift fails the existing snapshot

### Requirement: Captured rename resolves the exact addressed source
`file.rename` SHALL accept optional `find_capture` using the existing bounded `ChosenScope` Find variant. Core SHALL validate its pane, tab, live fed overlay and search source, then resolve the immutable captured hit directly, independent of later cursor movement. The new basename SHALL replace only that hit's native last component in its own parent. Directory variants, mixed Directory row identity, malformed supplied captures and stale owners SHALL refuse without a job. Omitted `find_capture` SHALL preserve legacy name-only behavior, including its active-tab destination for fed Find. Existing Directory identity fields SHALL remain compatible and resolve native basenames under the same table lock as generation/source/token validation; display aliases MUST NOT select another source.

#### Scenario: Captured Find rename keeps its original hit
- **WHEN** a client captures a fed Find hit and the cursor later moves within the same live overlay/session
- **THEN** rename acts on the original full native hit in its parent, preserving the other hit and underlying directory selection/bytes

#### Scenario: Replaced Find ownership refuses
- **WHEN** the captured overlay is closed, the session is cancelled/replaced or the owning route/tab/pane changes
- **THEN** captured rename returns typed stale refusal and queues nothing

#### Scenario: Captured native Directory source cannot alias
- **WHEN** a native captured row shares lossy display text with a distinct UTF filename
- **THEN** rename moves only the exact native row and preserves the alias bytes

### Requirement: Picker transfer actions use scoped bindings
Copy selection here and Move selection here SHALL be picker-scoped actions described by shared scoped binding metadata. Their default bindings SHALL be F5 and F6, and those bindings SHALL apply only while the Favorites & folders picker owns input. Global F5/F6 SHALL keep their Copy and Move meaning, and no new global chord SHALL be reserved.

Everywhere the actions appear, the hints SHALL show the live scoped bindings: in the picker's Open menu, in Keyboard Help and in the terminal picker. User rebinding SHALL be reflected in those hints. The bindings SHALL pass the shared keymap conflict audit. The visible menu actions SHALL remain available whatever the bindings are.

#### Scenario: F5 inside the picker copies to the highlighted result
- **WHEN** the picker is open with a folder result highlighted and the user presses F5
- **THEN** a transfer request opens for the invoking pane's chosen set with that result as its destination, and no job exists

#### Scenario: Closed picker leaves global F5 unchanged
- **WHEN** the picker is closed and the user presses F5
- **THEN** the ordinary copy transfer request opens, prefilled from the inactive pane

#### Scenario: A rebound action is discoverable
- **WHEN** the user rebinds the picker's Copy selection here action
- **THEN** the Open menu, Keyboard Help and the terminal picker hints show the new binding, and F5 no longer triggers it inside the picker

### Requirement: The Favorites quick menu is a discoverable command without a default binding
The registry SHALL register a Favorites quick-menu command (`hotlist.quick_menu`, exact ID frozen with the catalog snapshot) in the hotlist category, discoverable through favorites, bookmarks, hotlist and quick-menu wording. It SHALL ship with no default chord in the default, preset or terminal keymaps. Frontends SHALL open their quick-menu presentation for the active pane when it executes; quickthorn-cli SHALL expose the same model through a query rather than a presentation. The default keymap snapshot SHALL remain unchanged.

#### Scenario: Palette finds the quick menu
- **WHEN** the command palette is searched for `bookmarks menu`
- **THEN** the Favorites quick-menu command is listed with no shortcut shown

#### Scenario: No default chord is added
- **WHEN** the shipped default, vanilla-tc and terminal keymaps are composed after this change
- **THEN** their bindings equal the pre-change snapshots and no chord resolves to the quick-menu command

### Requirement: Commands declare which arguments a key binding may carry
Catalog metadata SHALL state, per command, whether user key bindings may carry arguments and which argument shape is binding-safe. `hotlist.go` SHALL be binding-safe with exactly one argument, a stable favorite ID. Name, path, destination-mode, pane and tab arguments SHALL NOT be accepted in a `hotlist.go` binding. Commands that are not marked binding-safe SHALL keep today's argument-free binding rule. The metadata SHALL appear in the catalog snapshot.

#### Scenario: Favorite ID binding is accepted
- **WHEN** a binding for `hotlist.go` carries only a well-formed favorite ID
- **THEN** the registry validates it as binding-safe

#### Scenario: Name-addressed binding is refused
- **WHEN** a binding for `hotlist.go` carries a favorite name or an explicit path
- **THEN** validation fails with a typed invalid-arguments error naming the rejected field

#### Scenario: Other commands keep argument-free rebinding
- **WHEN** a binding with arguments is requested for a command that is not marked binding-safe
- **THEN** it is refused with a typed invalid-arguments error, and argument-free rebinding of that command behaves as before

### Requirement: Picker entrance hints ignore argument-bearing chords
Every surface that shows the shortcut for opening the Favorites picker (toolbar tooltip and accessible name, palette row hint, pane entrance tooltip, TUI hints) SHALL derive it from the argument-free bindings of `hotlist.go`. A chord that carries a favorite ID SHALL NOT be presented as the picker's shortcut. When no argument-free binding exists, the surface SHALL show no shortcut.

#### Scenario: A favorite chord does not replace Ctrl+D in the hint
- **WHEN** `Alt+Shift+1` is bound to `hotlist.go` for one favorite and `Ctrl+D` remains the picker binding
- **THEN** the toolbar Favorites tooltip and the palette hint still show `Ctrl+D`

### Requirement: Place commands are registered and headless
The registry SHALL expose the following, with argument schemas frozen by catalog snapshots before frontends are wired:
- adding a pair from both panes' captured active folders
- adding or editing a pair from explicit targets
- setting or clearing a target's preset
- activating a pair with mode and swap arguments
- opening a group as tabs in a captured pane, with truncation acceptance
- Undo open

`hotlist.add` and `hotlist.go` SHALL remain the entry IDs for adding and activating favorites, including pairs. The frozen schema SHALL decide whether any other place action is a new ID or an argument of those IDs.

Availability SHALL explain these cases:
- Add both panes is unavailable when either active route lacks a durable folder target.
- Open group as tabs is unavailable for an empty group.
- Undo open is unavailable without a receipt.

Every place action SHALL run through the shared dispatch path from the CLI, the desktop and the TUI. The actions SHALL be discoverable with the words favorites, bookmarks, hotlist, pair, both panes and tabs.

#### Scenario: CLI drives every place action
- **WHEN** the CLI adds a pair from both panes, sets a preset, activates the pair, opens a group as tabs and runs Undo open through the registry
- **THEN** each step's workspace and store effects are observable through the core queries, with no desktop component involved

#### Scenario: Virtual route cannot become a pair side
- **WHEN** one pane shows a catalogue route with no durable folder target
- **THEN** Add both panes reports that pane as the reason it is unavailable, and execution saves nothing

### Requirement: Place actions reserve no global chords
This change SHALL add no default global key binding. Ctrl+Z SHALL remain global file-operation Undo, and Ctrl+D SHALL remain the favorites picker entry. Undo open SHALL be reachable from outcome feedback, the command palette and command discovery. Any picker-scoped hints for pair or group actions SHALL come from the shared scoped binding metadata. A user-assigned binding for a place action SHALL be keymap data subject to the existing conflict audit and SHALL be shown in Keyboard Help.

#### Scenario: Ctrl+Z still undoes files
- **WHEN** a group has been opened as tabs and the user presses Ctrl+Z in the workspace
- **THEN** global file Undo handles the key, and the group's tabs remain open

### Requirement: Suggestion commands are discoverable and unbound
The registry SHALL expose a Forget suggested folder command (path argument, optional exclude flag) and a Clear folder suggestions command. Their IDs and argument schemas SHALL be frozen with catalog snapshots before frontend wiring, following the prefix and category convention that 8b froze for its recent-folder commands. Neither command SHALL have a default key binding, and no global chord SHALL be reserved for them. Availability metadata SHALL report them unavailable, with a reason, when suggestions are effectively disabled or the store is inactive. The command palette and Keyboard Help SHALL find them under wording that includes suggested, frequent, recent, history and forget. Every frontend and quickthorn-cli SHALL execute them through the shared dispatch path.

#### Scenario: Commands exist without bindings
- **WHEN** the command catalog is listed
- **THEN** both suggestion commands appear with their frozen IDs and schemas, and no default binding

#### Scenario: Disabled suggestions explain unavailability
- **WHEN** suggestions are turned off and the palette is searched for `forget`
- **THEN** the Forget suggested folder command is listed as unavailable with the reason that suggestions are off

#### Scenario: Keymap audit stays clean
- **WHEN** the default keymap conflict audit runs
- **THEN** no new default chord or conflict is introduced by this change

### Requirement: Dynamic favorites use the shared favorite commands
The registry SHALL extend the favorite add and edit argument schemas with the local and remote template target variants and a native-variable choice that defaults to convert. It SHALL extend `hotlist.go` with an optional expected resolved destination. It SHALL register one create-missing-folder command that requires explicit confirmation, reusing the existing confirmation-required refusal. Availability metadata SHALL report missing-folder creation as unavailable for remote targets, missing base folders, `{newest:…}` results and more than 8 missing segments. Command IDs and argument schemas SHALL be frozen with catalog snapshots before frontend wiring. Catalog labels SHALL be discoverable with "dynamic", "template", "date folder" and "environment variable" wording. This change SHALL add no global default binding, and no binding SHALL carry the creation confirmation. Picker-scoped actions such as Show target SHALL derive from shared scoped binding metadata. Per-favorite bindings that open a favorite by ID SHALL resolve dynamic favorites through the same activation.

#### Scenario: Headless create requires confirmation
- **WHEN** CLI dispatches create-missing-folder without the confirmation flag
- **THEN** the registry returns confirmation-required naming the full path and no folder operation is queued

#### Scenario: Template favorite is added headlessly
- **WHEN** CLI adds a favorite with a local template target
- **THEN** a fresh store load returns the canonical template and a later `hotlist.go` by its ID opens the resolved folder

#### Scenario: No new global chord
- **WHEN** the default keymap is audited after this change
- **THEN** no new global binding exists and existing Total Commander defaults are unchanged

### Requirement: Project place actions use the shared command catalog
The registry SHALL expose commands to reload project places for both panes (bypassing the discovery cache), to show a pane's project places file (navigating the captured pane to the project's `.quickthorn` folder with the cursor on `places.toml`), and to add a project place to favorites by its stable identity. Their IDs and argument schemas SHALL be frozen with catalog snapshots before frontend wiring, in the favorites (`hotlist`) category and discoverable by the words project, places, favorites, bookmarks and hotlist. They SHALL have no default key bindings and reserve no chords. Availability SHALL report disabled setting, not-applicable route, no project, invalid project (show file stays available), missing favorites store and stale identity. All frontends and CLI SHALL execute them through the shared dispatch path.

#### Scenario: Reload is unavailable when disabled
- **WHEN** `navigation.project_places` is disabled
- **THEN** reload and add-to-favorites report unavailability naming the setting and do not perform discovery

#### Scenario: Show file works for an invalid project
- **WHEN** the pane's project file is malformed and show file is dispatched
- **THEN** the pane navigates to the project's `.quickthorn` folder with the cursor on `places.toml` and the file is not modified

#### Scenario: Palette finds project actions
- **WHEN** the user searches the command palette for `project places`
- **THEN** the reload, show-file and add-to-favorites commands are listed with their availability

### Requirement: Relocation confirmation is a shared command
The registry SHALL expose `hotlist.relocate` with a frozen argument schema: favorite ID, relocation token, choice, and expected favorites revision. It SHALL have no default key binding. It SHALL be available only while its workspace holds an unexpired relocation offer for that favorite, and availability metadata SHALL explain why it is unavailable otherwise. It SHALL be discoverable with favorites, moved, renamed and relocate wording. Every frontend and the CLI SHALL confirm relocation through this command's shared dispatch.

#### Scenario: No pending offer
- **WHEN** `hotlist.relocate` is dispatched for a favorite that has no unexpired offer
- **THEN** it returns typed unavailability and changes neither the store nor any pane

#### Scenario: Headless confirmation
- **WHEN** the CLI dispatches `hotlist.relocate` with a valid token and the update-and-open choice
- **THEN** the favorite's target changes through the revision-checked edit, and the captured tab lists the new folder

### Requirement: Favorites import and export are unbound shared commands
The registry SHALL register favorites import preview, import apply, import cancel and export commands. Their argument schemas SHALL be frozen with catalog snapshots before frontend wiring. The commands SHALL be found by searching favorites, bookmarks, hotlist, import, export, Total Commander, Double Commander and Quick Access wording. They SHALL have no default key binding and reserve no chord. Availability metadata SHALL report a missing or unreadable store, a source unavailable on the running platform, and an apply with no ready preview. All frontends and the CLI SHALL run these commands through shared dispatch. Undo of an import SHALL use the favorites Undo command.

#### Scenario: Import is discoverable but unbound
- **WHEN** the command catalog is searched for `total commander`
- **THEN** the import preview command appears with its title and no key binding, and the default keymap snapshot is unchanged

#### Scenario: Platform-specific source is not offered as available
- **WHEN** availability for an Explorer Quick Access preview is queried on Linux
- **THEN** the registry reports it unavailable with a platform reason, and dispatching it returns the same typed result

### Requirement: File commands act on the entries chosen before a rescan

A registered command SHALL resolve its targets only from the enumeration the resolved entry ids belong to.

This governs every command that follows the selection-or-cursor rule `file.copy` establishes:
`file.move`, `file.trash`, `file.delete_permanent`, `file.pack`, `file.rename`, `file.copy_path`
and the multi-rename commands.

A watch `Rescan` keeps the ids of surviving entries (`listing-engine`), so a command dispatched
after a rescan SHALL act on exactly the entries the user's cursor and marks named before it.

Should a tab's cursor and selection ever belong to a superseded enumeration, the command SHALL be
refused with the same typed "nothing chosen" error it raises when nothing is selected and the cursor
rests on no entry, and SHALL submit no job. It MUST NOT resolve such ids against a rebuilt listing,
because `EntryId` is a slot index with no generation tag (ADR-0011). A query that reads the same
cursor entry SHALL report it as absent under the same condition.

#### Scenario: A permanent delete after a rescan deletes the cursor's own entry

- **WHEN** a `Rescan` re-enumerates the active tab's directory after an entry sorting before the
  cursor's was added, and `file.delete_permanent` is dispatched with confirmation
- **THEN** exactly the entry the cursor was on is deleted, and the entry an id reassignment would
  have aliased is still present

#### Scenario: A copy after a rescan copies the selection

- **WHEN** a `Rescan` re-enumerates the active tab's directory and `file.copy` is dispatched with
  marks made before the rescan
- **THEN** exactly the marked files are copied

#### Scenario: The cursor path query and copy_path agree after a rescan

- **WHEN** a `Rescan` re-enumerates the active tab's directory and the pane's cursor path is queried
- **THEN** it names the cursor's own entry, and `file.copy_path` resolves the same entry

### Requirement: Command dock commands are registered
The registry SHALL register, under stable ids, `cmdline.focus` (UI entry: focus
the dock), `cmdline.recall_previous` (UI entry: focus the dock with the previous
history line), `cmdline.history_open` (UI entry: open the history popover),
`cmdline.insert_name`, `cmdline.insert_path` and `cmdline.insert_dir` (UI entry:
focus the dock and insert core-produced text), `cmdline.run` (args: pane, line,
confirm), `cmdline.run_in_terminal` (args: pane, line, confirm), `cmdline.stop`
(args: run id), `cmdline.history_forget` (args: line) and
`cmdline.history_clear`. Commands that need a typed line SHALL be marked as not
runnable from the palette without arguments. UI entry commands SHALL appear in
the palette with their bindings.

#### Scenario: Palette lists the dock entry points
- **WHEN** the registry is enumerated for the palette
- **THEN** it contains `cmdline.focus`, `cmdline.insert_name`, `cmdline.insert_path`, `cmdline.insert_dir` and `cmdline.history_clear` with their current bindings, and `cmdline.run` is marked as needing arguments

#### Scenario: Run validates its arguments
- **WHEN** `cmdline.run` is executed with a missing line argument
- **THEN** argument validation fails with a typed error and nothing runs

### Requirement: Trash browsing commands are registered without new global chords
The command registry SHALL contain `trash.open`, `trash.restore`, `trash.restore_to`, `trash.purge` and `trash.empty`, each with a validated argument schema and a plain title. The titles of `trash.purge` and `trash.empty` SHALL state that the deletion is permanent. The title of `trash.restore` SHALL NOT imply overwriting. None of these commands SHALL gain a default key binding. They SHALL be discoverable in the palette, and the Trash route's key meanings SHALL come from core route dispatch rather than from keymap data.

#### Scenario: Trash commands are discoverable
- **WHEN** the registry is searched for "trash" or "restore"
- **THEN** all five `trash.*` commands are offered, and the purge and empty titles say "permanently"

#### Scenario: Default keymap is unchanged
- **WHEN** the default keymap snapshot is compared after this change
- **THEN** it is identical, and `F8` and `Delete` still name `file.trash`

### Requirement: User-command execution registers in the shared command catalog
The command registry SHALL register `user_command.run` (with validated `{ id }` binding arguments and no default key chord), keeping palette, help, keymap, CLI, desktop, and TUI consistent.

#### Scenario: Registry snapshot includes user_command.run
- **WHEN** command registry snapshot tests run
- **THEN** `user_command.run` appears with documented metadata, binding argument schema, and empty default bindings

### Requirement: Favorite groups fold through a shared command
The registry SHALL expose `hotlist.fold_groups`, taking whether to fold or unfold and either a list of group IDs or all groups. It SHALL be headless, SHALL have no default chord, and its ID and argument schema SHALL be frozen by the catalog snapshot. An unknown group ID SHALL be refused with a typed error and change nothing. Repeating a fold that is already in effect SHALL succeed without writing.

#### Scenario: Fold from the command line
- **WHEN** `quickthorn-cli` executes `hotlist.fold_groups` for one group and then queries the Favorites outline
- **THEN** that group is reported folded and its entries take no position

#### Scenario: Unknown group is refused
- **WHEN** the command names one existing and one unknown group
- **THEN** it returns a typed error naming the unknown ID and neither group's state changes

### Requirement: The picker shortcut moves through the picker's views
While the Favorites picker is open, a single-chord, argument-free binding of `hotlist.go` SHALL switch to the picker's next view instead of closing it or opening another picker. The order SHALL be Favorites, Recent, Open tabs, Project when available, Suggested when available, then Favorites again. Typed text SHALL be kept. The hint SHALL show the live binding and the name of the next view. Escape SHALL remain the keyboard way to close. A binding that carries a favorite ID SHALL NOT switch views.

#### Scenario: Ctrl+D twice reaches recents
- **WHEN** the user presses Ctrl+D twice inside a project folder
- **THEN** the picker shows the Recent view with search focused

#### Scenario: Rebound shortcut works the same way
- **WHEN** the user has rebound the picker to Ctrl+B and presses Ctrl+B while it is open
- **THEN** the picker shows its next view and the hint names Ctrl+B
