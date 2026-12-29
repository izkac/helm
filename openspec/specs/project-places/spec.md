# project-places Specification

## Purpose

Lets a folder offer shared, navigation-only shortcuts through a checked-in `.quickthorn/places.toml` while a pane works anywhere under it, treating that file as untrusted data confined to its project root.

## Requirements

### Requirement: Project files are discovered with bounded local work off the warm path
Core SHALL look for a project places file when a pane's active folder changes through successful navigation, tab switch or session restore. Discovery SHALL run only for folders served by the local provider whose typed location is Local or System; remote, archive, virtual, unknown and network-classified folders SHALL report a not-applicable status without any provider call. Starting at the active folder, core SHALL examine at most 32 folders (the folder and its ancestors), never treating the filesystem root or a drive root as a project root, and SHALL stop at the nearest folder containing a `.quickthorn` entry that holds `places.toml`. A discovery SHALL make at most 64 non-following metadata calls and at most one read of at most 64 KiB plus one byte. Discovery SHALL run asynchronously without holding the workspace lock during provider I/O, with at most 2 concurrent discovery workers per workspace, the newest request per pane superseding older ones, and a 2-second deadline after which the pane reports an unavailable status. Opening a picker and running a folder query SHALL read only cached discovery results and SHALL make zero provider calls.

#### Scenario: Nested folder finds its project root
- **WHEN** a pane navigates to `/work/quickthorn/crates/core/src` and only `/work/quickthorn/.quickthorn/places.toml` exists
- **THEN** the pane's project root becomes `/work/quickthorn` and its places are available without the navigation waiting for discovery

#### Scenario: Remote folder does no discovery work
- **WHEN** a pane navigates into an SFTP, archive or network-classified folder
- **THEN** the pane reports a not-applicable project status and no metadata or read call is made for project discovery

#### Scenario: Warm picker makes no provider calls
- **WHEN** discovery for the invoking folder has completed and the picker is opened and searched repeatedly
- **THEN** provider call counters show zero metadata, list or read calls attributable to the picker or search

#### Scenario: Walk depth and calls are bounded
- **WHEN** a pane navigates to a local folder 40 levels deep with no project file anywhere
- **THEN** discovery examines at most 32 folders, makes at most 64 metadata calls and reports no project

#### Scenario: Hung disk does not block browsing
- **WHEN** a discovery metadata call does not return within 2 seconds
- **THEN** the pane reports an unavailable project status, listing and file operations continue, and later requests do not start more than 2 concurrent discovery workers

### Requirement: The nearest project file wins
The nearest folder whose `.quickthorn` entry holds `places.toml` SHALL be the only project for a pane; ancestor project files SHALL NOT be merged with it. A nearest file that is malformed, oversized or refused SHALL still be the pane's project, contributing zero entries and diagnostics, and SHALL NOT fall back to an outer project. A `.quickthorn` directory without `places.toml` SHALL NOT make its folder a project root.

#### Scenario: Inner project hides the outer one
- **WHEN** both `/work/mono/.quickthorn/places.toml` and `/work/mono/pkg/.quickthorn/places.toml` exist and a pane is in `/work/mono/pkg/src`
- **THEN** only the `pkg` project's places are offered and the section names `pkg`

#### Scenario: Malformed inner file does not fall back
- **WHEN** the nearest project file is malformed and an outer valid project file exists
- **THEN** the pane shows the inner project's diagnostics with no entries and no outer entries

#### Scenario: Unrelated .quickthorn folder is ignored
- **WHEN** a folder contains `.quickthorn/` without `places.toml`
- **THEN** discovery continues to the next ancestor

### Requirement: The project file has a strict, bounded, navigation-only schema
A project places file SHALL be a UTF-8 TOML document of at most 64 KiB with a required `version = 1` and zero to 100 `[[place]]` tables. Each place SHALL have a required `label` of 1–128 UTF-8 bytes, a required `target`, and an optional `group` of 1–64 UTF-8 bytes; at most 16 distinct groups SHALL be allowed. Unknown keys at any level, including any command, script, shell or URL field, SHALL be rejected. Labels and groups MUST NOT be blank and MUST NOT contain control characters or bidirectional formatting characters. Duplicate labels SHALL be allowed; duplicate targets SHALL be rejected. Any violation SHALL make the whole file invalid: it SHALL contribute zero entries and report at most 16 diagnostics of at most 256 bytes each, naming the entry index and field (and line where known) without echoing more than a bounded excerpt of the input. Invalid files SHALL NOT block navigation, listing or other picker sources.

#### Scenario: Command field is refused
- **WHEN** a place contains `command = "rm -rf build"`
- **THEN** the file is invalid, no entries are offered, the diagnostic names the unknown field, and nothing is executed

#### Scenario: Oversized file is not parsed
- **WHEN** `places.toml` is larger than 64 KiB
- **THEN** discovery reads no more than 64 KiB plus one byte, reports a size diagnostic and offers no entries

#### Scenario: Unsupported version is explicit
- **WHEN** the file declares `version = 2` or omits `version`
- **THEN** the file is invalid with a version diagnostic

#### Scenario: Too many entries is not truncated
- **WHEN** the file contains 101 places
- **THEN** the file is invalid with a limit diagnostic rather than offering the first 100

#### Scenario: Spoofing characters are refused
- **WHEN** a label contains a right-to-left override or a newline
- **THEN** the file is invalid with a diagnostic naming that entry's label

### Requirement: Targets are literal paths confined to the project root
A `target` SHALL be either exactly `.` (the project root) or a literal `/`-separated relative path of 1–32 segments totalling at most 1,024 bytes with each segment at most 255 bytes. Validation SHALL be identical on every platform and SHALL reject: a leading `/`, any `\`, any `:` (drive, UNC, stream or URL forms), empty segments, `.` and `..` segments, a first character of `~`, `@`, `$` or `%`, the characters `<>"|?*`, control characters, segments ending in a space or dot, and reserved device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`, with or without an extension, any case). Accepted targets SHALL be appended to the logical project root segment by segment with no normalization, expansion, case folding or canonicalization. A target folder that does not exist SHALL NOT be a validation error.

#### Scenario: Parent escape is rejected
- **WHEN** a place has `target = "../secrets"` or `target = "docs/../../etc"`
- **THEN** the file is invalid with a diagnostic naming the `..` segment

#### Scenario: Absolute and expansion forms are rejected
- **WHEN** a target is `/etc`, `C:\Windows`, `\\server\share`, `sftp://host/x`, `~/Downloads`, `$HOME/x` or `@work`
- **THEN** the file is invalid and no path outside the root is ever offered

#### Scenario: Portable rules apply on every platform
- **WHEN** a Linux user opens a project whose target contains the segment `aux` or `logs.`
- **THEN** the file is invalid exactly as it would be on Windows

#### Scenario: Missing target is still listed
- **WHEN** `target = "target/release"` is valid but the folder has not been built yet
- **THEN** the entry is offered, and activating it reports the missing folder without changing the pane

### Requirement: Links cannot redirect project places outside the root
Discovery SHALL use non-following metadata and SHALL accept only a real `.quickthorn` directory and a regular `places.toml` file; a symbolic link, junction or other link-type (name-surrogate) reparse point at either, or a special file, SHALL make the project invalid with a diagnostic, and reading SHALL NOT follow a final link or block on a special file. Storage placeholders that are not links, such as cloud-synced files, SHALL be treated as ordinary files and folders. Before activating a project place, core SHALL re-resolve the entry against the pane's current cached project and check every folder from the first target segment to the target with non-following metadata (at most 32 calls, off the workspace lock). Any symbolic link, junction, other link-type reparse point or non-directory component SHALL refuse activation with a typed link-refused error and leave every pane, tab, selection and history unchanged. The project root itself MAY be reached through a link chosen by the user's own navigation; only components below the root are checked.

#### Scenario: Symlink to a private folder is refused
- **WHEN** a place targets `out` and `out` is a symbolic link to `~/.ssh`
- **THEN** activation returns the typed link-refused error naming `out` and the pane stays where it was

#### Scenario: Windows junction is refused
- **WHEN** a place's intermediate folder is an NTFS junction
- **THEN** activation is refused the same way as a symbolic link

#### Scenario: Linked .quickthorn folder is not read
- **WHEN** `.quickthorn` is a symbolic link to another folder
- **THEN** discovery reads nothing through it, the project is invalid with a link diagnostic, and browsing continues

#### Scenario: Root reached through the user's own link
- **WHEN** the user navigated to `/home/me/work/quickthorn` where `work` is a symbolic link, and a place targets `docs`
- **THEN** activation opens logical `/home/me/work/quickthorn/docs` because no component below the root is a link

### Requirement: Discovery results are cached with explicit invalidation
Core SHALL keep a session-only, in-memory discovery cache of at most 512 folder records and at most 16 parsed project files, evicting least recently used records, and SHALL never persist it. A cached record older than 30 seconds SHALL be revalidated on the next active-folder change that uses it, not on picker opening or search. A parsed file SHALL be reused while its non-following metadata (object identity where available, size and modification time) is unchanged. Records SHALL be invalidated when an existing folder watch reports a change to a `.quickthorn` entry or to `places.toml`, when the reload command runs, and when the project places setting changes. Each pane SHALL expose one status: disabled, not applicable, pending, none, active (root, file and entry count), invalid (root, file and diagnostics) or unavailable (reason).

#### Scenario: Edited file is picked up on reload
- **WHEN** a teammate's change adds a place and the user runs reload
- **THEN** the next folder query offers the new place and the pane status reports a new project revision

#### Scenario: Unchanged file is not re-read
- **WHEN** a pane moves between folders of the same project after the cache is older than 30 seconds and the file's metadata is unchanged
- **THEN** revalidation makes metadata calls only and does not read the file again

#### Scenario: Cache does not survive the session
- **WHEN** the workspace is closed and reopened
- **THEN** no discovery record is restored from disk and discovery runs again for the restored folders

### Requirement: Project places can be disabled
The typed setting `navigation.project_places` SHALL control discovery and SHALL default to enabled. When disabled, core SHALL make no discovery provider calls, clear the discovery cache, report a disabled status for every pane and return no project results. Re-enabling SHALL start discovery for each pane's current folder. Explicit headless `project-places list` and `check` commands SHALL remain available while the setting is disabled because they only act on a path the user names.

#### Scenario: Disabled setting stops I/O
- **WHEN** the setting is disabled and panes navigate across several local projects
- **THEN** provider counters show no discovery calls and folder queries contain no project results

#### Scenario: Re-enabling rediscovers
- **WHEN** the setting is enabled again while a pane is inside a project
- **THEN** that pane's status moves from disabled through pending to active

### Requirement: Quickthorn treats project files as read-only shared data
Quickthorn SHALL NOT create, modify, rename or delete `.quickthorn` or `places.toml`. Adding a project place to favorites SHALL write only the personal favorites store, saving the entry's resolved absolute target with the project label as its initial label through the favorites Add semantics; the saved favorite SHALL be independent of the project file afterwards. Showing the places file SHALL only navigate. Project entries SHALL NOT carry quick-key slots, key bindings, commands or view presets.

#### Scenario: Copied favorite outlives the project file
- **WHEN** a project place is added to favorites and the project file is later deleted
- **THEN** the favorite remains with its target and label, and the project file was never written by Quickthorn

#### Scenario: Adding an already-saved target reveals it
- **WHEN** a project place's target is already a favorite and the user adds it to favorites
- **THEN** the existing favorite is returned unchanged and no duplicate is created
