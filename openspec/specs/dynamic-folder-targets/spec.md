# dynamic-folder-targets Specification

## Purpose

Lets a favorite name a folder that is worked out when the favorite is opened: from the local date, known user folders, environment variables, the newest matching child folder, or the repository containing the current folder. Resolution is bounded, never happens while searching, and reports typed failures.

## Requirements

### Requirement: Dynamic targets are explicit templates with a closed token grammar
A favorite target SHALL be dynamic only when it is saved as the explicit template kind. Braces, `%`, `$` and `@` in an ordinary literal target SHALL never be interpreted. A template SHALL use one `{…}` grammar with exactly these tokens:
- date tokens `{yyyy}`, `{mm}`, `{dd}`, `{yyyy-mm}` and `{yyyy-mm-dd}`;
- base tokens `{home}`, `{desktop}`, `{documents}`, `{downloads}` and `{repo}`;
- environment tokens `{env:NAME}`;
- one newest-child token `{newest:PATTERN}`.

`{{` and `}}` SHALL produce literal braces. Token names SHALL be lowercase and case-sensitive. A base token SHALL occupy the whole first segment, and a template SHALL contain at most one base token. `{newest:PATTERN}` SHALL occupy the whole last segment and SHALL appear at most once. Date and environment tokens MAY appear inside any other segment. A template SHALL start with a base token, an environment token, or an absolute literal path for the platform. Literal `.` or `..` segments and relative templates SHALL be invalid.

Validation SHALL run when a favorite is saved and when the store loads. It SHALL report unknown tokens, wrong-case tokens, misplaced or repeated base and newest tokens, empty or unclosed tokens, invalid names or patterns, and exceeded bounds as typed errors with the byte offset. An invalid template SHALL never be saved. Templates SHALL be at most 4,096 UTF-8 bytes and SHALL contain at most 32 tokens. Environment names SHALL be 1–128 bytes and SHALL contain no `=`, braces, path separators or control characters. Newest-child patterns SHALL be 1–255 bytes and SHALL contain no path separators or braces.

#### Scenario: Literal GUID folder stays literal
- **WHEN** a favorite targets the ordinary folder `C:\ProgramData\Package Cache\{3F2504E0-4F89-11D3-9A0C-0305E82C3301}`
- **THEN** it is stored and opened as that exact literal path, and no token resolution or validation applies to it

#### Scenario: Unknown token is rejected at save
- **WHEN** a user saves a template containing `{YYYY}` or `{week}`
- **THEN** the save fails with a typed invalid-template error naming the token and its byte offset, and suggests `{yyyy}` for the wrong-case token; the store is unchanged

#### Scenario: Misplaced base token is rejected
- **WHEN** a template places `{documents}` after a literal segment or contains `{newest:*}` before another segment
- **THEN** validation reports a typed misplaced-token error and nothing is saved

#### Scenario: Escaped braces are literal
- **WHEN** the template `{home}/{{archive}}/{yyyy}` is resolved in 2026
- **THEN** the resolved path ends in the literal folder `{archive}` followed by `2026`

### Requirement: Environment variables use one portable stored form
A stored template SHALL reference environment variables only as `{env:NAME}`, and `%` and `$` in stored templates SHALL be literal, so the same file parses identically on every platform. When template input in the favorites editor or `quickthorn-cli` contains the current platform's native reference forms (`%NAME%` on Windows, `$NAME` and `${NAME}` on POSIX), the input SHALL be converted to `{env:NAME}` by default. The canonical result SHALL be shown before saving, and an explicit literal choice SHALL keep the text unchanged. Lookup SHALL follow the platform's name rules: case-insensitive on Windows and case-sensitive on POSIX. Values SHALL be joined losslessly as native OS strings, never through lossy display text. An undefined variable SHALL be a typed resolution error, and an empty value SHALL be a typed empty-variable error. A value longer than 32,767 bytes SHALL be a typed limit error. A variable that is undefined on the saving machine SHALL NOT block saving, but the editor preview SHALL show it as undefined.

A template SHALL never expand `@alias` references, and the `@alias` path grammar of `favorite-alias-paths` SHALL never interpret template braces. A consumer that resolves a favorite by alias SHALL receive this capability's resolved destination before appending its own sub-path.

#### Scenario: Native Windows input is stored canonically
- **WHEN** a Windows user enters `%USERPROFILE%\Projects\{yyyy}` as a dynamic target and saves with the default conversion
- **THEN** the store contains `{env:USERPROFILE}\Projects\{yyyy}` and the editor showed that canonical form before saving

#### Scenario: Same store parses identically on another platform
- **WHEN** a store containing `{env:PROJECTS}/quickthorn` is copied from Windows to Linux
- **THEN** it loads without error and resolves against the Linux `PROJECTS` variable, or reports a typed undefined-variable error if it is unset

#### Scenario: Literal choice keeps a dollar folder name
- **WHEN** a POSIX user enters `/srv/$data/{yyyy}` and chooses to keep native forms literal
- **THEN** the stored template contains the literal segment `$data` and resolution never reads an environment variable

#### Scenario: Undefined variable fails without navigation
- **WHEN** a dynamic favorite using `{env:BUILD_ROOT}` is opened while `BUILD_ROOT` is unset
- **THEN** activation returns a typed undefined-variable error naming `BUILD_ROOT` and every pane, tab, selection and history entry is unchanged

### Requirement: Date tokens use one local calendar snapshot
Date tokens SHALL use the calendar date in the operating system's local time zone of the machine running the Quickthorn core when resolution starts. The date is always the client's, including for remote favorites. One resolution SHALL take exactly one date snapshot, and every date token in the template SHALL use it. `{yyyy}` SHALL be the four-digit year, `{mm}` the zero-padded month 01–12 and `{dd}` the zero-padded day 01–31. `{yyyy-mm}` and `{yyyy-mm-dd}` SHALL join those values with hyphens. A local date that cannot be determined SHALL be a typed error, never a silent UTC fallback. Tests SHALL inject the date instead of reading the host clock.

#### Scenario: Year and month resolve from the local date
- **WHEN** `{documents}/Reports/{yyyy}/{mm}` resolves on local date 2026-09-29
- **THEN** the resolved path is the documents folder followed by `Reports/2026/09`

#### Scenario: Midnight cannot mix two dates
- **WHEN** resolution of `{yyyy}/{mm}/{dd}` starts at 23:59:59.999 local time on 2026-12-31 and finishes after midnight
- **THEN** the result is `2026/12/31`, never a mixture such as `2027/12/31`

#### Scenario: Local zone, not UTC
- **WHEN** the machine's local zone is UTC+10 and the UTC date is still the previous day
- **THEN** `{yyyy-mm-dd}` uses the local calendar date

### Requirement: Known folders resolve by platform convention without probing
`{home}` SHALL resolve to the user's profile or home folder. `{desktop}`, `{documents}` and `{downloads}` SHALL resolve to the user's configured folders by platform convention: the shell known-folder registry on Windows, including redirected folders; XDG user directories on Linux with `$HOME/Desktop`, `$HOME/Documents` and `$HOME/Downloads` as fallbacks; and the fixed home subfolders on macOS. Looking up a known folder SHALL NOT verify that the folder exists or touch its contents. A known folder that cannot be determined SHALL be a typed unavailable-known-folder error naming the token. Known folders SHALL never be created by Quickthorn.

#### Scenario: Redirected Documents follows the machine
- **WHEN** Windows Documents is redirected to `D:\Docs` and `{documents}/Invoices` is opened
- **THEN** the resolved path is `D:\Docs\Invoices`

#### Scenario: XDG user directory is honored
- **WHEN** a Linux user-dirs configuration sets the download directory to `$HOME/Transfers`
- **THEN** `{downloads}` resolves to the `Transfers` folder under the home folder

#### Scenario: Missing home is typed
- **WHEN** no home folder can be determined for the process
- **THEN** a template using `{home}` returns a typed unavailable-known-folder error and no path is guessed

### Requirement: Newest child folder is chosen from one bounded listing
`{newest:PATTERN}` SHALL resolve its parent from the rest of the template. It SHALL then list that parent exactly once through the provider and consider only child entries the listing reports as folders whose whole names match PATTERN. PATTERN matching SHALL use the listing quick filter's case-insensitive `*` and `?` semantics. Names starting with `.` and entries the provider marks hidden SHALL be excluded unless PATTERN starts with `.`. The newest candidate SHALL be the one with the latest modification time, and ties SHALL go to the greatest name in Unicode code-point order. Entries without a modification time SHALL be skipped and counted in the outcome. Resolution SHALL NOT recurse, SHALL NOT issue a metadata request per entry, and SHALL keep only the current best candidate while it streams. A parent with more than 100,000 entries SHALL fail with a typed too-many-entries error instead of a partial answer. No matching folder SHALL be a typed no-match error naming the parent and pattern. This token SHALL be supported only for local targets.

#### Scenario: Newest matching folder wins
- **WHEN** `{home}/builds/{newest:release-*}` resolves over folders `release-1` (older), `release-2` (newest), a newer file `release-3.zip` and a newer folder `debug-9`
- **THEN** the result is `{home}/builds/release-2` from exactly one listing and zero per-entry metadata requests

#### Scenario: Tie breaks deterministically
- **WHEN** folders `b-build` and `a-build` have identical modification times and both match
- **THEN** `b-build` is chosen on every run

#### Scenario: Hidden folders are skipped by default
- **WHEN** `{newest:*}` resolves in a parent whose newest folder is `.cache`
- **THEN** `.cache` is not chosen unless the pattern starts with `.`

#### Scenario: Huge parent is refused, not guessed
- **WHEN** the parent contains more than 100,000 entries
- **THEN** resolution stops with a typed too-many-entries error and no folder is opened

#### Scenario: No match is typed
- **WHEN** no child folder matches the pattern
- **THEN** activation returns a typed no-match error naming the parent and pattern and no folder is created or opened

### Requirement: Repository root is found by a bounded local ancestor walk
`{repo}` SHALL resolve from the current folder, which is the captured invoking folder or a folder supplied by a pick-only caller. The current folder and then each logical ancestor SHALL be checked for an entry named exactly `.git`, either a folder or a file, with one metadata request per level. The walk SHALL stop at the first match, at the provider root, or after 64 levels. The contents of `.git` SHALL NOT be read, and paths SHALL NOT be canonicalized. No match SHALL be a typed no-repository error naming the starting folder. A current folder that is not a local file-system folder (remote, archive or virtual routes) SHALL be a typed unsupported-location error, and a missing current folder SHALL be a typed no-current-folder error.

#### Scenario: Nested folder finds its repository
- **WHEN** `{repo}/docs` is opened from captured folder `/work/quickthorn/crates/quickthorn-core/src` and `/work/quickthorn/.git` exists
- **THEN** the destination is `/work/quickthorn/docs` after exactly four metadata requests

#### Scenario: Worktree marker file counts
- **WHEN** the nearest ancestor contains a `.git` file rather than a folder
- **THEN** that ancestor is the repository root

#### Scenario: Remote current folder is unsupported
- **WHEN** `{repo}` is opened while the captured folder belongs to a saved SFTP connection
- **THEN** resolution returns a typed unsupported-location error and makes no remote requests

### Requirement: Resolution happens only on open or explicit preview
Opening the favorites picker, searching, filtering and paging SHALL NOT resolve dynamic targets. Search SHALL match a dynamic favorite by label, alias, group and canonical template text, never by a resolved path. Folder results SHALL NOT merge a dynamic favorite with recents or open tabs by resolved path. Templates using only date, known-folder and environment tokens form the no-I/O class: resolving them SHALL perform no directory listing, metadata or network request. Templates using `{newest:…}` or `{repo}` form the file-system class: they SHALL resolve only on activation, an explicit resolve request, or a pick-only caller's explicit resolve. Automatic highlighting SHALL NOT resolve them. File-system resolution SHALL NOT hold the workspace critical lock. It SHALL follow the listing-deadline policy, showing the slow indicator after 500 ms and stall states without elapsed-time failure, and it SHALL be cancellable. A newer request from the same invocation SHALL supersede and cancel an older one.

#### Scenario: Warm picker does no resolution work
- **WHEN** the picker opens and searches over 1,000 favorites that include dynamic ones of both classes
- **THEN** no resolution runs, no provider or environment calls occur, and dynamic rows show their template text

#### Scenario: File-system preview needs explicit intent
- **WHEN** a `{newest:*}` favorite is highlighted automatically as the first result
- **THEN** no listing starts until the user requests its target or opens it

#### Scenario: Superseded resolution is cancelled
- **WHEN** a slow `{newest:*}` resolution is pending and the user requests the target of a different favorite
- **THEN** the first resolution is cancelled and its late result cannot replace the new detail or navigate

### Requirement: Activation opens exactly the resolved destination the user saw
Activating a dynamic favorite SHALL resolve it once from one context snapshot: the local date, environment, known folders, and the captured invoking folder with its route generation. It SHALL then open the resolved destination through the shared folder activation for the requested mode (current tab, new tab, other pane, or new tab in other pane). When activation carries the expected resolved destination from a displayed preview and the fresh resolution differs, activation SHALL NOT navigate. It SHALL return a typed resolution-changed result with the new resolution instead. Successful outcomes SHALL report both the template and the resolved destination. Recent-folder records SHALL store the concrete resolved folder, and the favorite SHALL stay dynamic. Any resolution failure SHALL leave every pane, tab, cursor, selection, history entry and recent record unchanged and SHALL create no tab.

#### Scenario: Changed target is reported, not opened
- **WHEN** the detail showed `release-2`, a newer `release-3` folder appears, and Enter is pressed with the expected destination
- **THEN** activation returns resolution-changed naming `release-3` and does not navigate until the user activates again

#### Scenario: Dynamic favorite opens in the other pane
- **WHEN** a date-template favorite is opened into the other pane while the source pane has a selection
- **THEN** the other pane lists the resolved folder and the source path, selection and focus are unchanged

#### Scenario: New tab is not created for a failed resolution
- **WHEN** a dynamic favorite whose variable is undefined is opened in a new tab
- **THEN** a typed error is returned and no tab is created

### Requirement: Resolved paths are validated and bounded
The substituted result SHALL be parsed by the shared explicit-path rules. A result that is not absolute, contains `.` or `..` segments introduced by substituted values, uses an unsupported path form, or exceeds 32,768 bytes SHALL be a typed invalid-resolved-path error naming the cause and the token that supplied the offending part. Resolution SHALL never execute input, invoke a shell, or expand anything beyond the defined tokens.

#### Scenario: Relative variable value is refused
- **WHEN** `{env:WORK}/x` resolves and `WORK` is `projects`
- **THEN** a typed invalid-resolved-path error reports that the result is not absolute and names `WORK`

#### Scenario: Shell syntax is inert
- **WHEN** an environment value contains `$(rm -rf ~)` or backticks
- **THEN** the value is treated only as path text and no command runs

### Requirement: Missing templated folders are created only after confirmation
When a resolved destination does not exist, activation SHALL return a typed missing-folder result. The result SHALL include the resolved path, the nearest existing ancestor found within 8 upward probes, and the ordered missing segments. It SHALL be marked creatable only when every missing segment comes from literal template text or date tokens, at most 8 segments are missing, and the target is local. Missing base folders (known folders, environment-supplied bases and repository roots) and `{newest:…}` results SHALL never be creatable. Resolution and activation SHALL never create folders on their own. Creation SHALL require an explicit confirmation through the normal New folder path. Unconfirmed requests SHALL return confirmation-required without side effects, and no key binding SHALL carry the confirmation. Creation SHALL submit one ordinary folder-creation operation per missing segment, in order, each after the previous one succeeds, with the operation queue and Undo behaving as for New folder. After the last segment succeeds, the captured target SHALL be opened; a stale capture SHALL be reported rather than retargeted. A failed segment SHALL stop the chain and report which segments exist.

#### Scenario: Confirmed creation makes the date folders
- **WHEN** `{documents}/Reports/{yyyy}/{mm}` resolves to a path where `2027` and `01` are missing and the user confirms Create folder
- **THEN** exactly two ordinary New folder operations create `2027` and then `01`, each appears in the queue with Undo, and the captured tab opens the new folder

#### Scenario: Unconfirmed creation has no effect
- **WHEN** create-missing-folder is requested without confirmation
- **THEN** a confirmation-required result names the full path and no folder is created

#### Scenario: Known folder is never created
- **WHEN** `{desktop}/Inbox` is opened on a machine whose desktop folder does not exist
- **THEN** the result is a missing-folder outcome that is not creatable and names the desktop folder as the missing base

#### Scenario: Chain failure is reported
- **WHEN** the first of two missing segments is created and the second fails with permission denied
- **THEN** the result reports the created segment and the failure, the created folder remains undoable, and no navigation occurs

### Requirement: Pick-only and remote resolution keep their contracts
Pick-only resolution of a dynamic favorite SHALL return the resolved typed destination for the no-I/O class without touching panes, tabs, selections, history, recents or connections. For the file-system class it SHALL return a typed needs-resolution result carrying the template, unless the caller explicitly requests file-system resolution. Explicit file-system resolution SHALL follow the same bounds and SHALL still change no workspace state. A remote dynamic target SHALL be a saved-connection reference plus a provider-relative template that may contain only date tokens and literal text. Base, environment and `{newest:…}` tokens SHALL be rejected on remote targets at save with a typed local-only-token error. A remote date template SHALL resolve without connecting and SHALL be opened through the shared remote activation and recovery flow. Consumers that fill destination fields SHALL receive the concrete resolved destination, never the template.

#### Scenario: Pick-only resolves a date template without I/O
- **WHEN** a destination form picks a `{documents}/Out/{yyyy-mm-dd}` favorite in pick-only mode
- **THEN** it receives the concrete resolved local destination, and no listing, metadata request or workspace change occurs

#### Scenario: Pick-only leaves newest-child unresolved until asked
- **WHEN** a destination form picks a `{newest:*}` favorite in pick-only mode without requesting file-system resolution
- **THEN** it receives needs-resolution with the template and no listing starts

#### Scenario: Remote date template does not connect
- **WHEN** a disconnected saved connection's favorite `/var/log/app/{yyyy-mm-dd}` is resolved in pick-only mode
- **THEN** the saved-connection reference with `/var/log/app/2026-09-29` is returned and no connection attempt starts

#### Scenario: Local-only token on a remote target is rejected
- **WHEN** a user saves a remote dynamic target containing `{home}` or `{env:USER}`
- **THEN** the save fails with a typed local-only-token error and the store is unchanged


#### Scenario: Filesystem alias commits retain explicit resolution ownership
- **WHEN** an explicit filesystem favorite resolve completes and its intent/generation reference is used to compose an alias destination
- **THEN** core binds the reference to the same favorite and original capture, appends the literal suffix without another base traversal, and carries the reference in the final expectation
- **AND** folder, transfer and Find commits freshly resolve using that original capture before comparing the complete final destination, with no effects on change or stale capture

#### Scenario: A concrete alias target alone does not permit filesystem work
- **WHEN** a filesystem alias is picked or committed without a matching current completed explicit-resolution reference
- **THEN** no implicit filesystem base resolution starts, and needs-resolution or the appropriate typed invalid, cancelled, expired or stale reference error is returned
