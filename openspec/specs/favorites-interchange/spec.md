# favorites-interchange Specification

## Purpose
Moves favorites into and out of Quickthorn. It reads other file managers' folder lists and Quickthorn's own portable favorites file as bounded, untrusted input, previews every candidate before any change, and writes favorites to portable files without credentials or machine-local identities.

## Requirements

### Requirement: Import sources are bounded untrusted data
Every import source SHALL be treated as untrusted data. Import SHALL read at most 8 MiB from a foreign source file and at most 16 MiB from a Quickthorn favorites file. It SHALL produce at most 10,000 candidates, accept lines or attribute values of at most 64 KiB, and accept XML element nesting of at most 32 levels. Exceeding a bound SHALL return a typed limit error that names the bound, and SHALL produce no partial preview. Import SHALL NOT execute commands, programs or shell expansion. It SHALL NOT follow include or redirect references to other files, resolve XML document type declarations or external entities, create saved connections, or store credentials. Preview and apply SHALL NOT list directories, probe target metadata or start network connections for imported targets. A target URI that carries a password SHALL be classified as unsupported, and the password SHALL NOT appear in any preview, report, log or error. Control characters and bidirectional embedding, override and isolate characters SHALL be removed from labels and group names, and each removal SHALL be noted on its candidate.

#### Scenario: Oversized file is refused before parsing
- **WHEN** a Total Commander source file larger than 8 MiB is chosen
- **THEN** import returns a typed limit error naming the 8 MiB bound, reads no more than the bound plus one byte, and produces no candidates

#### Scenario: XML entity expansion is not performed
- **WHEN** a Double Commander source contains a document type declaration with nested entity definitions
- **THEN** import refuses the document with a typed syntax error and allocates nothing proportional to the declared expansion

#### Scenario: Credentials never reach the preview
- **WHEN** a source entry targets `ftp://user:secret@host/dir`
- **THEN** the candidate is unsupported with a credentials reason, and the text `secret` appears in no preview row, report or error

#### Scenario: Preview does no target I/O
- **WHEN** a preview is computed for 1,000 candidates whose folders sit on disconnected network drives
- **THEN** it completes with zero provider listings, metadata probes and connection attempts

### Requirement: Total Commander directory menus import as navigation-only candidates
The importer SHALL read the `[DirMenu]` section of a Total Commander configuration file. It SHALL read `menuN`, `cmdN` and `pathN` keys from `N = 1` upward and stop at the first missing `menuN`. Keys numbered after that gap SHALL be reported as ignored. A label of exactly `-` SHALL be a separator and SHALL be ignored. A label starting with `-` and longer than one character, other than `--`, SHALL open a submenu named by the rest of the label. A label of exactly `--` SHALL close the current submenu. A close at the top level SHALL be ignored, and submenus still open at the end of the file SHALL be closed with a note. A `cmdN` value beginning with `cd ` (case-insensitive) SHALL yield a folder candidate for the remaining text. Any other `cmdN` value SHALL be a skipped command. The report for a skipped command SHALL show the entry label and at most the first 80 characters of the command's first token, and SHALL never show its arguments. A `RedirectSection` key in `[DirMenu]` SHALL be reported with its target text and SHALL NOT be followed. Shell namespace (`::{…}`), file-system plugin (`\\\…`), drive-relative, relative and unsupported-scheme targets SHALL be classified as unsupported with a reason.

#### Scenario: Submenus, separators and commands are classified
- **WHEN** a `[DirMenu]` contains a top-level `cd` entry, a separator, a submenu `-Work` with two `cd` entries, a `cm_` command entry and a closing `--`
- **THEN** the preview has three folder candidates, one skipped command showing only its label and command name, and no candidate for the separator

#### Scenario: Numbering gap is reported
- **WHEN** keys `menu1` to `menu3` and `menu5` exist and `menu4` is absent
- **THEN** candidates come only from entries 1 to 3, and the preview reports entry 5 as ignored after a numbering gap

#### Scenario: Redirected section is not followed
- **WHEN** `[DirMenu]` contains only `RedirectSection=%COMMANDER_PATH%\dirmenu.ini`
- **THEN** the preview reports the redirect target text, no file other than the chosen one is read, and the user is told to import the redirected file directly

### Requirement: Total Commander text encodings decode strictly
The importer SHALL decode a file that starts with a UTF-16LE byte-order mark as UTF-16LE, and a file that starts with a UTF-8 byte-order mark as UTF-8. In other files, a value that starts with the UTF-8 signature bytes `EF BB BF` SHALL decode as UTF-8 without the signature. Other non-ASCII values SHALL decode with the explicitly requested encoding. When none is requested, they SHALL decode as UTF-8 only if the entire file is valid UTF-8. Otherwise, on Windows, they SHALL decode with the system ANSI code page. Otherwise decoding SHALL fail with a typed encoding error that lists the accepted explicit choices. Windows-1252 SHALL be available as an explicit choice on every platform. Decoding SHALL NOT insert replacement characters: a value that fails to decode SHALL make its candidate unsupported with an encoding reason.

#### Scenario: UTF-16 file decodes non-Latin labels
- **WHEN** a UTF-16LE `wincmd.ini` with a byte-order mark contains a Cyrillic menu label and path
- **THEN** the candidate's label and target equal the original text exactly

#### Scenario: Per-value UTF-8 signature is honoured in an ANSI file
- **WHEN** an ANSI `wincmd.ini` contains one Windows-1252 value with `ü` and one value prefixed by `EF BB BF` holding Japanese text
- **THEN** with `windows-1252` requested, both values decode correctly and the signature bytes are not part of the label

#### Scenario: Ambiguous legacy bytes are not guessed
- **WHEN** a non-UTF-8 file without signatures is imported on Linux with automatic encoding
- **THEN** import returns a typed encoding error naming the accepted explicit encodings and produces no candidates

### Requirement: Double Commander hotlists import with the same menu rules
The importer SHALL read `HotDir` elements under the `DirectoryHotList` element of a Double Commander configuration file. It SHALL process only elements that carry both `Name` and `Path`. It SHALL apply the same separator, submenu-open and submenu-close rules to `Name` as Total Commander labels. A `Path` whose text begins with `cm_` (case-insensitive) SHALL be a skipped command. Other paths SHALL be folder candidates. A non-empty `Target` attribute SHALL be treated as a second-pane target. Sort attributes SHALL be ignored with a note. Unknown elements and attributes elsewhere in the file SHALL be ignored without error.

#### Scenario: Double Commander command entries are skipped
- **WHEN** a `DirectoryHotList` holds a folder entry, a submenu with one folder entry and an entry whose `Path` is `cm_Search`
- **THEN** the preview has two folder candidates and one skipped command

#### Scenario: Unrelated configuration does not matter
- **WHEN** the file contains large unrelated sections before `DirectoryHotList`
- **THEN** only hotlist entries become candidates, and parsing stays within the documented bounds

### Requirement: GTK bookmarks import local and remote URIs
The importer SHALL read a GTK bookmarks file line by line. Each non-empty line SHALL be a URI optionally followed by a space and a label. `file://` URIs SHALL be percent-decoded into local targets without losing bytes. A missing label SHALL use the target's last path segment. `sftp://` and `smb://` URIs SHALL go through saved-connection matching. Other schemes, such as `recent:`, `trash:` and `network:`, SHALL be unsupported with a reason.

#### Scenario: Percent-encoded path round-trips exactly
- **WHEN** a line is `file:///home/u/My%20Projects Work stuff`
- **THEN** the candidate's target is `/home/u/My Projects` and its label is `Work stuff`

#### Scenario: Virtual location is unsupported
- **WHEN** a line is `trash:///`
- **THEN** the candidate is unsupported with a virtual-location reason and no favorite is proposed

### Requirement: Explorer Quick Access imports only folders the user selects
On Windows, the importer SHALL offer an Explorer Quick Access source that enumerates the Quick Access shell folder only on an explicit import request. It SHALL run off the workspace critical path, with a limit of 500 items, a 10-second deadline and cancellation. It SHALL keep only items that resolve to a file-system folder path. Other items SHALL be reported as unsupported. It SHALL NOT load context-menu handlers, read undocumented jump-list files or validate targets. Because Windows provides no documented pinned-versus-frequent distinction, every candidate SHALL carry a pin-state-unknown note and SHALL be unselected by default. On other platforms the source SHALL return a typed unavailable result. Finder sidebar import SHALL NOT be offered.

#### Scenario: Nothing is imported without a choice
- **WHEN** Quick Access returns six file-system folders and the user applies without selecting any
- **THEN** no favorite is added and the result reports zero selected candidates

#### Scenario: Slow shell enumeration is bounded
- **WHEN** enumeration does not finish within 10 seconds
- **THEN** the preview fails with a typed timeout, workspace commands kept running, and any late items are discarded

#### Scenario: Unsupported platform is explicit
- **WHEN** the Explorer source is requested on Linux
- **THEN** a typed source-unavailable result is returned, naming Windows as the supported platform

### Requirement: Nested menus flatten to one group level
A candidate outside any submenu SHALL be ungrouped. A candidate inside a submenu SHALL belong to a group named after its outermost submenu. Names of deeper submenus SHALL be prefixed to the label, outermost first, joined with ` › `. If the result exceeds 256 UTF-8 bytes, the prefix SHALL be shortened from the left at a character boundary, keeping the entry's own label, and the shortening SHALL be noted. An imported group SHALL join an existing group whose name matches under the alias case-insensitivity rule. Otherwise a new group SHALL be created after existing groups, in order of first appearance. A group whose candidates are all unselected or skipped SHALL NOT be created. Submenus nested more than 32 levels deep SHALL make the source invalid.

#### Scenario: Deep nesting becomes a group and a label prefix
- **WHEN** a menu `-Work` contains a submenu `-Client A` holding an entry `src`
- **THEN** the candidate is in group `Work` with label `Client A › src`, and no nested group is created

#### Scenario: Imported group joins an existing one
- **WHEN** the store has a group `work` and the source has a top-level submenu `Work`
- **THEN** imported entries join the existing group and no second group is created

### Requirement: Accelerators map to quick keys only when unambiguous
An `&` before a character SHALL mark an accelerator, and `&&` SHALL mean a literal ampersand. Accelerator markers SHALL be removed from labels. A digit accelerator from 1 to 9 SHALL become the candidate's quick-key slot only when no other candidate in the same source uses that digit at any menu level and the store has not assigned that slot. Otherwise the slot SHALL be left unassigned, and the candidate SHALL note why. Letter accelerators SHALL be removed and counted in the summary.

#### Scenario: Unique digit becomes a quick key
- **WHEN** the only accelerator `&3` in the source belongs to `&3 Logs` and slot 3 is free
- **THEN** the candidate is labelled `3 Logs` and proposes quick-key slot 3

#### Scenario: Digit reused across submenus is not mapped
- **WHEN** `&1` appears in two different submenus
- **THEN** neither candidate proposes slot 1, and both note the ambiguity

### Requirement: Variables and second-pane targets degrade honestly
Native `%NAME%` recognition applies to native filesystem path text. Typed Quickthorn template environment references use the same explicit-override and unsupported-reference fallback rules. URI text from every source SHALL follow URI percent-decoding and SHALL NOT interpret percent escapes as native variable references.

The importer SHALL recognise `%NAME%` references in source paths. Explicit import overrides SHALL be substituted once as fixed literal path fragments, with braces escaped when a dynamic template remains; text inside an override SHALL NOT be interpreted recursively as native variables or template tokens. When `favorite-dynamic-targets` is available and supports a remaining reference, the candidate SHALL propose that dynamic target and keep the reference dynamic. If no dynamic references remain, the candidate SHALL propose a literal target. Otherwise it SHALL expand unsupported references once, without recursion, from explicit overrides first and then the importing process environment. The candidate SHALL note the original and resolved text and distinguish fixed overrides from references kept dynamic. An expanded path that is not absolute SHALL be unsupported. A reference with no value SHALL make the candidate unresolved and name the variable. Import SHALL accept at most 32 overrides. A second-pane target (TC `pathN`, DC `Target`) SHALL become a pair when `favorite-places` is available. Otherwise only the primary target SHALL be imported, and the dropped second-pane path SHALL be noted.

#### Scenario: Unknown TC variable is reported, then resolved by override
- **WHEN** an entry is `cd %COMMANDER_PATH%\plugins` and the variable is unset
- **THEN** the candidate is unresolved naming `COMMANDER_PATH`; after the override `COMMANDER_PATH=C:\totalcmd` the preview proposes `C:\totalcmd\plugins`

#### Scenario: Expansion is single-pass
- **WHEN** an override value itself contains `%OTHER%`
- **THEN** that text stays literal in the expanded path and is not expanded again

#### Scenario: URI escapes are not native variables
- **WHEN** a TC or DC URI target contains the path `/%41%42` and an import override named `41` is supplied
- **THEN** the path is URI-decoded once to `/AB`, and the override does not change it
- **AND** a raw `%NAME%` in a URI is unsupported URI syntax rather than an environment prompt

#### Scenario: Explicit override survives a later workspace
- **WHEN** an unset `COMMANDER_PATH` in `%COMMANDER_PATH%\plugins` is explicitly overridden with `C:\totalcmd` and the candidate is imported
- **THEN** the saved literal target is `C:\totalcmd\plugins` and a later workspace does not need `COMMANDER_PATH` to activate it

#### Scenario: Mixed overrides keep remaining references dynamic
- **WHEN** a local path contains an explicitly overridden reference and another supported reference from the environment
- **THEN** the override is an escaped literal fragment in the saved template and the other reference remains dynamic; braces or percent text in the override never become new tokens

#### Scenario: Second-pane path without pair support
- **WHEN** a TC entry has `path7=D:\backup` and `favorite-places` is unavailable
- **THEN** the candidate imports only its primary target and notes that `D:\backup` was dropped

### Requirement: Remote and foreign-platform targets never guess a connection
A remote target, or a UNC path imported on a non-Windows platform, SHALL become a remote favorite only when exactly one saved connection matches it. A match requires the same kind, host (compared case-insensitively), effective port, user and, for SMB, share. The favorite SHALL reference that connection's ID and the provider-relative path. No match SHALL classify the candidate as a remote target without a saved connection. Several matches SHALL classify it as ambiguous and list the matching connection IDs. A Windows drive path imported on a non-Windows platform SHALL be unsupported with a platform reason. A Windows UNC target, including a file URI with a non-local authority, SHALL be unsupported with a typed local-UNC-routing-unavailable reason; it SHALL NOT be silently reinterpreted as a saved-connection target. Full local UNC routing is outside this change.

#### Scenario: Windows UNC routing is an explicit limitation
- **WHEN** a source proposes `\\server\share\folder` or `file://server/share/folder` on Windows, including a native Explorer folder, even if a saved SMB connection matches
- **THEN** the candidate is unsupported with the local UNC routing reason, is not selectable and proposes no saved-connection target

#### Scenario: One matching connection is used
- **WHEN** a GTK line is `sftp://irena@dev.example/var/log Logs` and exactly one saved SFTP connection has host `dev.example`, port 22 and user `irena`
- **THEN** the candidate proposes a remote favorite with that connection ID and path `/var/log`

#### Scenario: Ambiguous host is not resolved
- **WHEN** two saved connections match the same host, port and user
- **THEN** the candidate is ambiguous, reports the match count and is not selected, and the preview-bound matching-ID query returns both connection IDs through bounded pages

### Requirement: Preview classifies every candidate deterministically
A preview SHALL assign each candidate a stable ID derived from its source position, such as `menu12` or `line5`. It SHALL assign exactly one status: new, already saved, duplicate in source, unsupported, remote without connection, ambiguous connection, unresolved variable, skipped command, or over limit. Each candidate SHALL have its notes, its proposed label, group, target and quick-key slot, and whether it is selected. Already saved SHALL mean the typed target equals a stored favorite's target. That candidate SHALL name the existing favorite ID and SHALL NOT be selectable. A later duplicate target within the source SHALL be a duplicate in source. A new candidate whose label equals an existing favorite's label SHALL note the shared label and remain new. Only new candidates SHALL be selectable, and they SHALL be selected by default except where their source rule says otherwise. The same source bytes, options and store revision SHALL produce the same preview. A preview SHALL record its source digest, store revision and options, and SHALL report counts by status. If applying every selected candidate would exceed a store limit, the preview SHALL report the excess and apply SHALL be refused.

Source-wide numeric removal observations SHALL be aggregated into bounded reports without losing their totals. A source with many accelerated submenus and no folder candidates SHALL still respect the reports response bound and report every accelerator removal in `note_counts`.

#### Scenario: Accelerated empty submenus keep reports bounded
- **WHEN** a valid contiguous TC source opens and closes more than 10,000 accelerated submenus without folder entries
- **THEN** the ready preview has no candidates, its source reports stay within the declared bound, and the accelerator-removal total includes all submenus

#### Scenario: Re-import reports existing favorites
- **WHEN** a TC hotlist is imported and then the same file is previewed again
- **THEN** every folder candidate is already saved with its existing favorite ID, and none is selected

#### Scenario: Shared label is not a duplicate
- **WHEN** the store has favorite `src` at `/client-a/src` and the source has `src` at `/client-b/src`
- **THEN** the candidate is new, notes the shared label and imports as a separate favorite

#### Scenario: Limit excess blocks apply
- **WHEN** the store holds 9,990 favorites and 20 new candidates are selected
- **THEN** the preview reports an excess of 10, and apply returns a typed limit error without changing the store

### Requirement: The portable Quickthorn favorites file round-trips favorites
Export SHALL write a versioned TOML document identified as a Quickthorn favorites file. It SHALL contain ordered groups by name and ordered favorites with label, optional group name, alias, quick-key slot and typed target. It SHALL NOT contain favorite IDs, connection IDs, store revisions or credentials. It SHALL represent a local target losslessly. A remote target SHALL carry the saved connection's non-secret descriptor (kind, host, port, user, share, nickname) and the provider-relative path. Target kinds added by `favorite-places` or `favorite-dynamic-targets` SHALL be written as their typed variants when present. A favorite needing repair SHALL be written with its reason. Importing this document SHALL reject unknown top-level fields and unsupported versions. It SHALL classify an unknown target kind or a repair-needed entry per candidate, match remote descriptors through saved-connection matching, and drop a conflicting alias or quick-key slot with a note. Session recents and folder suggestions SHALL NOT be exported.

#### Scenario: Round trip into an empty store
- **WHEN** favorites with groups, aliases, quick keys and a remote target are exported and imported into an empty store that has a matching saved connection
- **THEN** labels, groups, order, aliases, quick keys and targets match the originals, with new favorite IDs

#### Scenario: Export contains no machine identities or secrets
- **WHEN** a store with remote favorites is exported
- **THEN** the file contains no favorite ID, connection ID, revision, password or token

#### Scenario: Newer target kind is reported, not fatal
- **WHEN** an imported Quickthorn favorites file contains one entry whose target kind this build does not know
- **THEN** that candidate is unsupported with an unknown-kind reason and every other entry is still previewed

### Requirement: Export writes only to an explicit new file
Export SHALL write through a unique temporary sibling followed by atomic replacement. It SHALL refuse an existing destination unless overwrite is explicitly confirmed. It SHALL refuse to write Quickthorn's favorites store or its temporary siblings. It SHALL read one consistent store revision and SHALL report the counts written. GTK bookmarks export SHALL write one line per favorite with a local `file://` URI or a matching `sftp://` or `smb://` URI built from the non-secret descriptor, followed by the label with control characters removed. It SHALL report dropped groups, aliases, quick keys, pairs, dynamic targets and repair-needed entries as counts, never silently.

#### Scenario: Existing file needs confirmation
- **WHEN** the export destination already exists and overwrite is not confirmed
- **THEN** export returns a typed destination-exists error and the file is unchanged

#### Scenario: Store file is not an export destination
- **WHEN** the destination equals the configured `hotlist.toml`
- **THEN** export is refused with a typed error even if overwrite is confirmed

#### Scenario: GTK export states its losses
- **WHEN** favorites with groups and quick keys are exported as GTK bookmarks
- **THEN** each favorite appears as a URI line with its label, and the result reports how many group, alias and quick-key values were dropped
