# quickthorn-cli-ls Specification

## Purpose
Define Quickthorn's headless CLI for listing, sorting, filtering, file operations and
workspace scripting, including path arguments, structured output and observable
command outcomes.

## Requirements

### Requirement: ls drives the real stack
`quickthorn-cli ls` SHALL list real local directories by default — resolving the argument path via `VPath::from_os_path` and the `MountTable`'s local mount, dispatching `Query::ListWindow` through `quickthorn-api` into `quickthorn-core` — and SHALL retain `--provider fake --fixture <toml>` (behind the `dev-fixtures` feature) plus `--offset`/`--len` for windowing.

#### Scenario: Real directory listed
- **WHEN** an operator runs `quickthorn-cli ls <temp-dir>` containing known files
- **THEN** stdout includes those entry names via the core → API path

#### Scenario: Fixture rows printed
- **WHEN** an operator runs `quickthorn-cli ls --provider fake --fixture <sample.toml>`
- **THEN** stdout includes the fixture's expected entry names

### Requirement: Fake provider isolated by feature
`quickthorn-testkit` MUST link into `quickthorn-cli` only via the `dev-fixtures` cargo feature.

#### Scenario: Feature gate exists
- **WHEN** `quickthorn-cli` package metadata is inspected
- **THEN** `quickthorn-testkit` is an optional/dev-fixtures dependency, not an unconditional default-free dependency outside that feature

### Requirement: sort and filter subcommands
`quickthorn-cli sort <path> --key <name|ext|size|mtime> [--desc]` and `quickthorn-cli filter <path> <pattern>` SHALL dispatch `SetSort`/`SetFilter` followed by `ListWindow` and print the resulting rows, exercising the engine's real sort and filter views headless.

#### Scenario: Sort by size descending
- **WHEN** an operator runs `quickthorn-cli sort <dir> --key size --desc`
- **THEN** printed files appear in non-increasing size order after directories

#### Scenario: Filter narrows output
- **WHEN** an operator runs `quickthorn-cli filter <dir> rep` against files `report.pdf` and `notes.txt`
- **THEN** stdout includes `report.pdf` and not `notes.txt`

### Requirement: watch subcommand prints patch events
`quickthorn-cli watch <path> [--take N]` SHALL start an enumeration session with watch enabled and print each `ListingUpdated { generation, total }` event; `--take N` SHALL exit after N events for use in tests. `--take` counts **every** printed event, including the ones the initial enumeration emits — partial enumeration results are listing updates like any other, so a watch-driven change is never the first event on stdout.

#### Scenario: Bounded watch observes a change
- **WHEN** `quickthorn-cli watch <empty dir> --take 2` is running, its first `ListingUpdated` (the completed enumeration of the empty directory, `total=0`) has been printed, and a file is then created in `<dir>`
- **THEN** the process prints a second `ListingUpdated` with a higher generation and `total` reflecting the created file, and exits 0

### Requirement: bench subcommand enforces budgets
`quickthorn-cli bench` SHALL run the enumerate-100k / re-sort-100k / filter-keystroke suite and print measured times; with `--check` it MUST exit non-zero if any measurement exceeds its §3 budget × `QUICKTHORN_BENCH_MULTIPLIER` (default 1).

#### Scenario: Budget breach fails check
- **WHEN** `quickthorn-cli bench --check` runs with `QUICKTHORN_BENCH_MULTIPLIER` set low enough that a measurement exceeds its scaled budget
- **THEN** the process exits non-zero naming the violated budget

### Requirement: CLI drives the workspace headless
`quickthorn-cli` SHALL expose subcommands that open a workspace, navigate panes and tabs, and print the resulting window, so every workspace behavior in this change is exercisable end-to-end against a headless core. Assertions in the CLI test suite MUST check domain side effects — resulting paths, window contents, tab structure — not merely that output was printed.

#### Scenario: Navigate and list through the CLI
- **WHEN** the CLI navigates a pane into a subdirectory and lists its window
- **THEN** the printed rows are that subdirectory's entries

#### Scenario: Tabs are independently addressable
- **WHEN** the CLI opens a second tab at a different path and lists each tab
- **THEN** each listing reflects its own tab's directory

#### Scenario: History is drivable
- **WHEN** the CLI navigates forward twice and then back
- **THEN** the reported path is the previously visited directory

### Requirement: CLI drives selection headless
`quickthorn-cli` SHALL expose subcommands exercising the selection model — toggling entries, pattern select and deselect, invert, and select all — and SHALL report the resulting selection so it can be asserted.

#### Scenario: Pattern selection is observable
- **WHEN** the CLI selects by the pattern `*.txt` in a directory containing text and non-text files
- **THEN** the reported selection contains exactly the `.txt` entries

#### Scenario: Selection survives a re-sort through the CLI
- **WHEN** the CLI selects entries, changes the sort key, and reports the selection
- **THEN** the same entries are still selected

### Requirement: CLI resolves chords to command ids
`quickthorn-cli` SHALL expose a subcommand that resolves a key chord against the active keymap and prints the resulting command id, so the keymap layer and the Total Commander contract are verifiable without a UI.

#### Scenario: Chord resolves to its command
- **WHEN** the CLI resolves `Ctrl+PgUp` against the default keymap
- **THEN** it prints the parent-directory command id

#### Scenario: Unbound chord reports no binding
- **WHEN** the CLI resolves a chord with no binding
- **THEN** it reports that no command is bound rather than failing

### Requirement: CLI lists the command registry
`quickthorn-cli` SHALL expose a subcommand listing registered commands with their current bindings, and supporting a fuzzy query, so palette behavior is verifiable headless.

#### Scenario: Registry listing includes bindings
- **WHEN** the CLI lists the command registry
- **THEN** each printed command shows its id and current binding

#### Scenario: Fuzzy query narrows the list
- **WHEN** the CLI queries the registry with a subsequence of a command title
- **THEN** that command appears in the printed results

### Requirement: CLI drives every write operation headless
`quickthorn-cli` SHALL expose subcommands that create a file with given content, create a directory, delete a path in both modes, rename a path, and read a path back — so every write-side operation is exercisable end-to-end against a real filesystem without a UI, per P2.

These subcommands SHALL reach the filesystem **through the operation engine**, not by calling `quickthorn-vfs` directly. The direct-provider access they previously used was a documented, deliberately visible exception to the layering rule in `docs/core-guide.md`, taken because no engine existed to dispatch to; that exception SHALL be removed together with the comment that recorded it.

Their surface SHALL NOT change. The exception was scoped so that discharging it would be invisible to a user, and that is the test of whether it was scoped correctly.

Assertions SHALL check the **resulting filesystem state**, not that a command printed something: after a write, the file exists with exactly the expected bytes; after a delete, the path is gone.

#### Scenario: Write then read back through the CLI
- **WHEN** the CLI writes content to a path and then reads that path
- **THEN** the output is exactly the content written, and the file exists on disk

#### Scenario: Recursive delete removes a tree
- **WHEN** the CLI deletes a populated directory in recursive mode
- **THEN** the directory and its contents no longer exist

#### Scenario: Non-recursive delete of a populated directory is refused
- **WHEN** the CLI deletes a populated directory without recursion
- **THEN** it exits non-zero with an actionable message and the directory is intact

#### Scenario: Rename moves the entry
- **WHEN** the CLI renames a path
- **THEN** the old path no longer exists and the new path holds the original content

#### Scenario: No frontend code reaches the provider directly
- **WHEN** the CLI's source is inspected
- **THEN** no operation path imports or calls a `quickthorn-vfs` provider method, and the layering-exception comment is gone

### Requirement: Write failures surface actionably
A failed write-side operation SHALL exit non-zero and report what failed, on which path, why, and what the user can do — the same standard the workspace commands already meet.

#### Scenario: Writing into a missing parent fails clearly
- **WHEN** the CLI writes to a path whose parent directory does not exist
- **THEN** it exits non-zero and names the missing parent

### Requirement: CLI drives the operation queue headless
`quickthorn-cli` SHALL expose subcommands that copy and move paths as jobs, list the queue, show one job, pause, resume and cancel a job, and resolve a conflict — so the queue is fully exercisable before any queue UI exists.

Job-running subcommands SHALL be usable both as fire-and-forget submissions and as foreground runs that wait for a terminal state and exit non-zero if it is not a clean completion, so a script can depend on the outcome.

P2 makes this the phase's only driver: the desktop shell deliberately does not reach the engine until the queue UI lands in Phase 3B, so anything not drivable here is not drivable at all.

#### Scenario: A copy runs to completion in the foreground
- **WHEN** the CLI copies a populated tree and waits for the job
- **THEN** it exits zero, and the destination tree matches the source in structure and content

#### Scenario: A job with a failed item exits non-zero
- **WHEN** a foreground job completes with a recorded item failure
- **THEN** the CLI exits non-zero and reports which item failed and why

#### Scenario: The queue is inspectable
- **WHEN** jobs have been submitted and the CLI lists the queue
- **THEN** each job is shown with its state and progress

#### Scenario: Pause, resume and cancel take effect
- **WHEN** a running job is paused, then resumed, then cancelled through the CLI
- **THEN** each command is reflected in the job's reported state, and cancellation leaves no partial destination

### Requirement: The CLI chooses a conflict policy explicitly and never guesses
Every job-submitting subcommand SHALL accept a conflict policy, and SHALL default to failing on a conflict rather than overwriting, skipping, or waiting.

A non-interactive caller that defaults to *ask* parks forever; one that defaults to *skip* silently does less than it was told. Failing loudly is the only default that cannot quietly violate what the user meant.

#### Scenario: A conflict with no policy given fails the item
- **WHEN** a copy meets an existing destination and no policy was specified
- **THEN** the item is recorded as failed, the CLI exits non-zero, and the existing destination is unchanged

#### Scenario: An explicit policy is honoured
- **WHEN** a copy meeting an existing destination is run with overwrite, then with skip, then with rename
- **THEN** each behaves as named, and the exit status reflects the outcome

#### Scenario: A parked job is resolvable from the command line
- **WHEN** a job submitted with the ask policy parks on a conflict
- **THEN** the CLI can show the pending conflict and resolve it, with and without apply-to-all

### Requirement: Queue state persists between CLI invocations
The CLI SHALL accept an explicit queue location, and a queue written by one invocation SHALL be readable by the next.

There is no default user-level location yet: the frontend that first needs one is the desktop shell in Phase 3B, and choosing one here would put a platform data-directory dependency in place before its consumer exists.

#### Scenario: A queue survives the process
- **WHEN** jobs are submitted in one invocation and the queue is listed in another against the same location
- **THEN** the jobs are present with their states

#### Scenario: An interrupted job is recovered on the next run
- **WHEN** a foreground job is killed mid-copy and the CLI is run again against the same queue
- **THEN** it reports the interrupted job, resumes or rolls it back, and leaves no partial destination or leftover artefact

### Requirement: CLI creates an empty file through the engine
`quickthorn-cli` SHALL expose a `new-file` subcommand that submits a create-file job for a path through the operation engine (with the same queue/wait affordances as mkdir). After a clean completion the path MUST exist as a zero-byte file. If the path already exists, the command MUST exit non-zero and leave the occupant unchanged.

#### Scenario: New-file settles empty
- **WHEN** `quickthorn-cli new-file` runs against a missing path with wait
- **THEN** it exits zero and the path exists with zero bytes

#### Scenario: New-file refuses an existing path
- **WHEN** `quickthorn-cli new-file` targets an existing path
- **THEN** it exits non-zero and the existing content is unchanged

### Requirement: edit opens the external editor headless

`quickthorn-cli` SHALL expose an `edit` subcommand that opens the resolved external
editor for a path through the same `file.edit` / platform launcher stack used
by the keymap, not a parallel code path. Resolution MUST follow the
`external-editor` capability, including its supported-platform fallback. On
success the command MUST exit zero after the editor process is started. When
the path is non-local/archive, the target is a directory, or the resolved
program cannot be spawned, it MUST exit non-zero with an actionable error on
stderr.

#### Scenario: Edit launches an explicit editor for a local file

- **WHEN** an operator sets `EDITOR` or `VISUAL` to a program and runs
  `quickthorn-cli edit <local-file>`
- **THEN** the command exits zero and the editor program is invoked with that
  file's OS path

#### Scenario: Edit launches the platform default without overrides

- **WHEN** neither the Quickthorn setting, `VISUAL`, nor `EDITOR` supplies a program
  and `quickthorn-cli edit <local-file>` runs on a supported platform
- **THEN** the command exits zero and the platform default is invoked with the
  file's OS path

#### Scenario: Edit refuses unsupported path

- **WHEN** `quickthorn-cli edit` targets a path without `to_os_path` support
- **THEN** the command exits non-zero with a typed unsupported / action-hint
  message

#### Scenario: One-shot unsupported-platform hint names usable overrides

- **WHEN** `quickthorn-cli edit` has no settings store, `VISUAL` and `EDITOR` are
  empty, and the current platform has no defined fallback
- **THEN** its actionable error names `VISUAL` and `EDITOR` but does not tell
  the operator to set the unavailable `tools.editor` setting

### Requirement: multi-rename drives batch rename headless
`quickthorn-cli` SHALL expose a `multi-rename` subcommand that applies multi-rename
rules to the given paths (or workspace selection) through the same
`file.multi_rename.apply` / Engine MultiRename stack used by commands, waits
for clean completion, and exits non-zero on failure. The CLI (or workspace
`exec file.multi_rename.undo`) MUST also be able to undo the last successful
apply as one reverse job so the product loop can assert restored names.

#### Scenario: CLI multi-rename renames files
- **WHEN** `quickthorn-cli multi-rename` runs with valid rules over two existing files
- **THEN** the command exits zero and both files exist under the new basenames

#### Scenario: Undo restores originals via the stack
- **WHEN** after a successful CLI/workspace multi-rename apply, undo is
  invoked through the registered undo command
- **THEN** the files exist under their original basenames

### Requirement: quickthorn-cli proves directory size via select.toggle_size
`quickthorn-cli` SHALL be able to drive `select.toggle_size` against a local fixture
tree and observe the computed directory size through a listing query after the
background job completes.

#### Scenario: Workspace loop lands directory size in query window
- **WHEN** a workspace session opens a local directory containing a nested
  folder with known file sizes, places the cursor on that folder, and executes
  `select.toggle_size`
- **THEN** a subsequent window query reports the expected recursive size for
  that entry once computation finishes

### Requirement: quickthorn-cli terminal opens a local directory
`quickthorn-cli` SHALL provide a one-shot `terminal` (alias `open-terminal`)
subcommand and workspace `exec shell.open_terminal` that exercise the same
`TerminalLauncher` / `QUICKTHORN_TERMINAL` / `to_os_path` stack as the F9 keymap.

#### Scenario: One-shot terminal records cwd via stub
- **WHEN** `quickthorn-cli terminal` targets a local directory with `QUICKTHORN_TERMINAL`
  pointing at a stub that records its working directory
- **THEN** the stub's record matches that directory and the command exits
  successfully

#### Scenario: Non-local terminal target is refused
- **WHEN** `quickthorn-cli terminal` (or workspace `exec shell.open_terminal`) targets
  a path without `to_os_path` support
- **THEN** the command fails with a typed non-local error and does not spawn

### Requirement: Actual CLI binary proves shared live-chrome contracts
Under `quickthorn-cli workspace --root ...`, the script grammar SHALL add `query pane-chrome <left|right>` and `query connections` alongside existing `query window` and `query locations`. Pane selection SHALL resolve that pane's opaque active tab internally; scripts MUST NOT invent or accept addressed mutations. Integration tests SHALL spawn the actual CLI binary against fixtures and fresh-query after mutations.

#### Scenario: CLI observes pane chrome, window, sort, and filter
- **WHEN** a spawned CLI queries `pane-chrome left`, dispatches sort and functional filter, then freshly queries `pane-chrome left` and `window`
- **THEN** output proves provider/path/core sort/committed filter plus the exact `WindowResult` total and fixture-derived bounded rows

#### Scenario: CLI observes filter entry separately
- **WHEN** the spawned CLI dispatches `ui.quick_filter_open` and fresh-queries pane chrome/window
- **THEN** committed filter, window total, and rows remain unchanged before functional filter dispatch

#### Scenario: CLI observes availability identity
- **WHEN** the spawned CLI runs `query locations` and `query connections`
- **THEN** system/local and mounted/connected availability, disconnected/OS-network Unknown, retained `connected`, and shared `location_id` match the contract

#### Scenario: Exhaustive consumers remain integrated
- **WHEN** `Query::PaneChrome` and `QueryResult::PaneChrome` are added
- **THEN** quickthorn-cli, quickthorn-tui, desktop bridge, and generated TypeScript exhaustive consumers compile and handle them explicitly

### Requirement: The CLI proves hotlist persistence across processes
`quickthorn-cli workspace` SHALL accept `--hotlist-store PATH`, default it to `data_dir()/hotlist.toml`, attach it only to the interactive workspace session, and add `query hotlist` to the script grammar. The query SHALL print each entry's exact name and path from `Query::Hotlist` in deterministic stored order. Store load and save failures MUST make the process exit non-zero with the typed actionable error.

#### Scenario: Two processes share only the hotlist
- **WHEN** one CLI workspace process adds its current directory and exits, then a second process starts on a different directory with the same hotlist store but a different session store
- **THEN** `query hotlist` returns the first directory and `hotlist.go` navigates to it, proving session restore did not provide the entry

#### Scenario: Query hotlist is bounded and deterministic
- **WHEN** a workspace script runs `query hotlist` against multiple stored entries
- **THEN** it prints one exact name/path row per entry in persisted order and no listing rows

#### Scenario: Unrelated one-shot commands do not read hotlist state
- **WHEN** a CLI command that cannot dispatch or query hotlist opens a short-lived workspace
- **THEN** it does not resolve or load the ambient hotlist store

### Requirement: quickthorn-cli queries and executes global undo
`quickthorn-cli undo` SHALL open the configured durable queue, query global undo
status, dispatch `file.undo` when ready, wait for the reverse job, and report
its domain outcome. Empty, busy, unsupported, stale, or failed undo SHALL exit
non-zero with the typed actionable reason.

#### Scenario: Headless copy undo removes the copied output
- **WHEN** the CLI completes a copy in a persistent queue and `quickthorn-cli undo` runs against that queue
- **THEN** the copied output is absent, the source is byte-identical, and the command exits zero

#### Scenario: Headless overwrite undo restores bytes
- **WHEN** a CLI copy replaces a destination and global undo completes
- **THEN** the destination contains its exact pre-copy bytes

#### Scenario: Headless stale refusal preserves change
- **WHEN** a copied destination is externally changed before `quickthorn-cli undo`
- **THEN** the command exits non-zero and the changed destination remains byte-identical

### Requirement: CLI exposes operation detail and window contracts headlessly
The CLI SHALL expose queue views, transfer details, bounded file outcomes and versioned issue acknowledgement through its existing headless workspace-session path. Retained inspection SHALL also be reachable through one-shot queue inspection where supported. Live pause/resume/detail work SHALL execute against the same in-process engine; a separate process reading durable state SHALL report volatile observation unavailable rather than imply cross-process live control. No daemon SHALL be introduced.

#### Scenario: Headless copy proves file-level observation
- **WHEN** a controlled copy runs through the actual CLI workspace entry point
- **THEN** queries show its current item, independent overall/file counters and bounded outcomes, and the final destination bytes match the source

#### Scenario: Cancellation remains a domain outcome
- **WHEN** the CLI pauses, resumes and cancels a controlled transfer
- **THEN** observed states follow the commands and file/temporary-artifact outcomes satisfy the existing cancellation contract without claiming rollback of previously completed files

#### Scenario: Reopened queue reports missing live samples honestly
- **WHEN** a later CLI process inspects a retained or interrupted operation
- **THEN** durable state is shown, unsupported timing/file observation is unavailable, and no operation resumes automatically

#### Scenario: File-window limit is honored at the product boundary
- **WHEN** the CLI requests a valid bounded file window and then an oversized one
- **THEN** the first returns only the requested retained rows and the second returns the same typed bound failure as the shared API

### Requirement: CLI captures drop destinations for scripted transfers

`quickthorn-cli workspace` SHALL let a script capture a transfer destination for a pane in one directive.

- **Pane only:** the captured destination identifies the pane's current directory.
- **Pane plus row:** naming a row in the pane's currently loaded listing window also yields that row's listing source identity and row identity (index, generation and entry token).
- **Use:** that shape SHALL be accepted unchanged as the `destination` of `file.copy` / `file.move` and of `ImportFiles`.
- **Unknown row:** a name that is not in the currently loaded listing window SHALL be reported as unresolved rather than silently capturing the pane directory.

#### Scenario: Script copies into a captured child directory
- **WHEN** a script captures the destination for child directory `child` in the right pane and runs `file.copy` with it
- **THEN** the chosen files land byte-identical inside `child`, and nothing is written to the right pane's directory

#### Scenario: Stale captured row does no work
- **WHEN** the captured child directory is replaced and the pane re-lists before the script submits the transfer
- **THEN** the command is refused and no file is written anywhere

### Requirement: CLI drives network catalogue routes through production commands
The workspace CLI SHALL query/filter/page the catalogue, enter Network/Server routes, choose mounts and open endpoints through shared commands. Tests SHALL use FakeDiscovery, fake OS opener/drives and fixture shares with distinct marker contents; they SHALL assert route identity, real listing content, unchanged siblings, bounds and stale response refusal.

#### Scenario: Distinct shares end to end
- **WHEN** the actual CLI opens Storage then Public while Storage remains mounted
- **THEN** each window contains its own marker and both mounts remain distinct

#### Scenario: Non-file command refusal
- **WHEN** CLI executes copy while Network is active
- **THEN** no job is submitted and a typed unavailable reason is returned

### Requirement: CLI proves saved record and attempt lifecycles
Actual CLI workspace entry points SHALL expose record IDs/create/update/forget and begin/query/cancel/open attempt flows, retaining legacy nickname commands. Fixture acceptance SHALL prove migration across processes, safe rename, no-secret storage, exact mount selection, late-completion refusal, busy disconnect and separate persistence failure after usable connection.

#### Scenario: Migrated record identity
- **WHEN** CLI migrates, renames, flushes and reopens a record
- **THEN** its ID and endpoint are unchanged, old name no longer resolves, and new name connects to the fixture marker

#### Scenario: Late mount after cancel
- **WHEN** a fake opener completes after CLI cancels its target intent
- **THEN** the mount can be queried but a newer local route and its marker remain unchanged

#### Scenario: Connect with failing save
- **WHEN** fixture connection succeeds while record storage is refused
- **THEN** CLI reports distinct outcomes and can list the remote marker without reconnecting

### Requirement: CLI proves remote restore and interrupted operation outcomes
The CLI SHALL drive shared restore and recovery commands through existing headless fixtures and assert domain effects. Coverage SHALL include local readiness while a remote attempt is held, deliberate disconnect, restart of unavailable destinations, remote/local collision refusal, missing or denied folder actions, stop and stale completion, and real SFTP reconnect byte outcomes. Provider-specific claims SHALL be distinguished from unsupported platform runtime proof.

#### Scenario: Restore refuses collision
- **WHEN** a saved remote descriptor points to a missing provider while a same-path local fixture contains matching basenames
- **THEN** the CLI observes an Unavailable remote route, no active local selection and a usable sibling local listing

#### Scenario: Interrupted copy recovers exactly
- **WHEN** the existing SFTP fixture drops the connection during copy and allows recovery
- **THEN** CLI observation reports one provider retry and the final destination bytes and job outcome match expectations

#### Scenario: Stop settles held retry
- **WHEN** a stepped fixture holds a provider retry and CLI stops its attempt
- **THEN** all affected waiters reach the specified typed outcomes and no later retry or duplicate write occurs

### Requirement: Typed workspace commands support live job observation
The CLI workspace SHALL support additive `command-nowait <JSON Command>` using the same typed dispatch, output and error handling as `command`. It SHALL skip only queue settling and listing waiting, allowing bounded `query-api` observations while a job runs or awaits a decision. Existing `command` SHALL retain its settling/refusal behavior and queue resolve grammar SHALL remain unchanged.

#### Scenario: Actual binary drives stale and fresh observed resolution
- **WHEN** one live workspace submits Ask work through command-nowait and queries the parked Job generation
- **THEN** a later stale expected generation refuses with unchanged destination bytes; a separate fresh-resolution loop stays alive to terminal completion and proves exact renamed/source/existing bytes

#### Scenario: Invalid typed input remains an error
- **WHEN** command or command-nowait receives malformed JSON
- **THEN** it refuses with the same typed-command parse error, and no job starts

### Requirement: CLI path arguments accept favorite aliases
The file and folder path arguments of `quickthorn-cli` one-shot subcommands SHALL resolve an argument whose first character is `@` through the shared alias-path grammar. These are the path arguments of `ls`, `sort`, `filter`, `watch`, `find --root`, `view`, `edit`, `terminal`, `copy`, `move`, `multi-rename` and `workspace --root`. The favorites store SHALL be located by the same policy the desktop and TUI use: an explicit `--hotlist-store` where the subcommand has one, otherwise `QUICKTHORN_HOTLIST_FILE`, otherwise `data_dir()/hotlist.toml`. It SHALL be read at most once per process, and only when at least one argument begins with `@`. That read SHALL NOT migrate, lock for mutation or write the store. A versionless or v1 store SHALL produce a typed alias-unavailable error that explains that the store has not been migrated. A resolved local alias SHALL behave exactly as if the resolved absolute path had been passed. A remote alias SHALL fail with a typed local-only error that names the alias and points to `quickthorn-cli workspace`, and SHALL NOT connect. Unknown, unavailable and invalid aliases SHALL exit non-zero with the typed message, suggestions and `./@name` hint. An argument that does not begin with `@` SHALL behave as before. Store, settings, session, connections, queue, fixture and known-hosts path options SHALL NOT accept aliases. In `quickthorn-cli workspace`, directives that take entry text SHALL accept alias paths through pick-only resolution and folder open. The typed `navigate <JSON VPathRepr>` directive SHALL remain a typed path.

#### Scenario: Alias argument equals the resolved path
- **WHEN** `quickthorn-cli ls @proj/src` runs against a store whose `proj` alias targets a local fixture folder
- **THEN** its output and exit status are identical to `quickthorn-cli ls` given that folder's resolved absolute `src` path

#### Scenario: Literal @ name through the escape
- **WHEN** `quickthorn-cli ls ./@types` runs in a folder that contains `@types`
- **THEN** it lists that folder, and the favorites store is not read

#### Scenario: Plain arguments never touch the store
- **WHEN** `QUICKTHORN_HOTLIST_FILE` points at a malformed file and `quickthorn-cli ls` receives an absolute path
- **THEN** the listing succeeds, and the store file is not opened

#### Scenario: Remote alias is refused locally
- **WHEN** `quickthorn-cli ls @server/logs` names a remote favorite
- **THEN** the command exits non-zero with the typed local-only error, and no connection attempt starts

#### Scenario: Workspace directive resolves without connecting
- **WHEN** a `quickthorn-cli workspace` script resolves `@server/logs` in pick-only mode and then queries both panes
- **THEN** the printed resolution is the saved-connection reference with `logs` appended, the panes are unchanged, and the connection-attempt query is empty

### Requirement: ls output stays content-only
`quickthorn-cli ls` and its `sort` and `filter` subcommands SHALL print content
entries only and SHALL NOT print the parent entry, filtering it by the wire
flag rather than by name, so script output is unchanged by the pane's
navigation row. Workspace-script window queries SHALL report the parent entry
with its flag, because they exercise the same window contract the desktop
reads.

#### Scenario: ls never prints the parent entry
- **WHEN** `quickthorn-cli ls` lists a non-root directory
- **THEN** the output lists the directory's content entries and no `..` row

#### Scenario: A workspace window query shows it with its flag
- **WHEN** a workspace script queries a tab window over a non-root directory
- **THEN** the first returned row is the parent entry, reported with the parent-entry flag set

### Requirement: quickthorn-cli lists and checks project places
`quickthorn-cli project-places list <path>` SHALL run the same core discovery for a named local folder, bypassing the session cache and the disable setting, and print the project root, file, status, revision, entries (identity, label, group, relative target, absolute destination) and diagnostics, as text or with `--json` as one JSON record per line. It SHALL exit zero for none, active, invalid and not-applicable statuses and non-zero with a typed error when the path cannot be resolved or is not a folder. `quickthorn-cli project-places check <file>` SHALL validate a named places file with the same schema and limits without discovery, print diagnostics and exit non-zero when invalid. Under `quickthorn-cli workspace`, `query project-places <left|right>` SHALL print the pane's cached project observation, and the project commands SHALL be reachable through `exec`. Product loops SHALL assert domain state — pane listings, favorites store contents and provider call counts — not only printed text.

#### Scenario: List from a nested folder
- **WHEN** `quickthorn-cli project-places list /work/quickthorn/crates/core` runs against a fixture whose root holds a valid project file
- **THEN** it prints root `/work/quickthorn`, status active and each place's relative target and absolute destination

#### Scenario: Check reports an escaping target
- **WHEN** `quickthorn-cli project-places check` is given a file containing `target = "../x"`
- **THEN** it prints a diagnostic naming the entry and the `..` segment and exits non-zero

#### Scenario: Workspace script navigates a project place
- **WHEN** a workspace script queries the left pane's project places and activates one into the right pane
- **THEN** a following `query window right` shows the target folder's entries and the left pane's path and selection are unchanged

### Requirement: quickthorn-cli imports and exports favorites headlessly
`quickthorn-cli hotlist import --from <total-commander|tc|double-commander|dc|explorer|gtk|quickthorn> [FILE]` SHALL compute a preview through the shared import commands against `--store PATH` (default `data_dir()/hotlist.toml`) and `--connections-store PATH`. It SHALL accept `--encoding`, repeated `--set-var NAME=VALUE`, `--select IDS` or `--select-all`, and `--exclude IDS`. It SHALL print one machine-readable summary record and one record per candidate. With `--dry-run` it SHALL write nothing and exit zero when the preview succeeds. Without `--dry-run` it SHALL apply in the same process. With `--expect-digest` and `--expect-revision` it SHALL refuse to apply when the source bytes or store revision differ from a previous dry run. After apply it SHALL print the created IDs and new revision. `quickthorn-cli hotlist export --format <quickthorn|gtk> FILE [--overwrite]` SHALL write through the shared export command and print counts written and dropped. Typed failures SHALL exit non-zero, say what failed and why, and never print credentials. `quickthorn-cli workspace` directives SHALL drive preview, paged preview queries, apply, cancel, export and the favorites Undo command in one session.

#### Scenario: Dry run changes nothing
- **WHEN** `quickthorn-cli hotlist import --from tc wincmd.ini --dry-run` runs against an existing store
- **THEN** it prints the summary and candidate records, exits zero, and the store file bytes are identical afterwards

#### Scenario: Apply is bound to the dry run
- **WHEN** a dry run reports a digest and revision and the store changes before `--expect-revision` is used to apply
- **THEN** the command exits non-zero with a revision conflict and writes no favorite

#### Scenario: Workspace session imports and undoes
- **WHEN** a workspace script previews a fixture, applies it, queries favorites, runs the favorites Undo and queries again
- **THEN** the first query contains the imported records and the second equals the pre-import collection

### Requirement: ls prints the bounded window as JSON with file colours
`quickthorn-cli ls` SHALL accept `--json`, printing the requested window as a JSON object: `total`, `generation`, `complete`, optional `file_colors_recheck_at`, and `rows` with each row's wire fields including optional `file_color { slot, rule_id }`. As in text mode, the parent entry SHALL be excluded by its wire flag. `ls` SHALL load colour rules from the default store or from `--file-colors-store <path>`. A store that fails to load SHALL NOT fail the listing; the JSON SHALL carry a `file_colors_error` message instead. Text output SHALL remain unchanged.

#### Scenario: JSON rows carry colours
- **WHEN** `quickthorn-cli ls <dir> --json --file-colors-store <rules>` lists a directory containing `a.zip` and `b.txt` with an archives rule
- **THEN** the JSON row for `a.zip` has `file_color.slot = "orange"` and `file_color.rule_id = "archives"`, `b.txt` has no `file_color`, and no row is the parent entry

#### Scenario: Broken rules do not break ls
- **WHEN** `--file-colors-store` points at a malformed file
- **THEN** `ls --json` still lists the directory, rows carry no colours, and `file_colors_error` names the file and problem

#### Scenario: Text output is unchanged
- **WHEN** `quickthorn-cli ls <dir>` runs without `--json` and rules are stored
- **THEN** stdout is identical to the output with no rules stored
