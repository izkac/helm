## ADDED Requirements

### Requirement: Listings report placeholder availability without extra I/O
Every listed entry SHALL carry an availability value: `ordinary`, `online_only` or `always_kept`. The local provider SHALL derive it only from data the enumeration already returns:
- **Windows:** the file attributes in the directory record. Recall-on-data-access, recall-on-open or offline means online-only. Pinned without those bits means always-kept.
- **macOS:** the dataless flag in the `lstat` result already taken.
- **Linux:** always `ordinary`.

Deriving availability MUST NOT add any request per entry or per directory. `ordinary` means only that no placeholder evidence exists. Providers without placeholder support SHALL report `ordinary`.

#### Scenario: Windows attributes decode
- **WHEN** the platform decoder receives attribute values with recall-on-data-access, recall-on-open, offline, pinned, or none of these
- **THEN** it returns online-only for the first three, always-kept for pinned alone, and ordinary for none

#### Scenario: macOS dataless flag decodes
- **WHEN** the platform decoder receives `st_flags` with the dataless bit set
- **THEN** it returns online-only

#### Scenario: Availability costs no extra requests
- **WHEN** a `FakeVfs` folder whose entries mix all three availability values is listed
- **THEN** the rows carry those values and the fake records the same calls as listing a folder without placeholders

### Requirement: One content-access policy governs every content read
Core SHALL own one content-access policy. Each content read SHALL declare its purpose:
- **Explicit:** viewing with F3, editing with F4, system open, and copy, move or pack sources.
- **Implicit:** Quick View, thumbnails, content Find, compare or sync by content, checksums and duplicates, multi-rename metadata fields, custom columns, and file-type sniffing.

For an online-only entry the policy SHALL return:
- **Implicit reads:** skip, with reason `online_only`.
- **F3 viewing:** confirm, with the entry's size.
- **Transfers and other explicit reads:** proceed.

Implicit consumers MUST NOT open or read an online-only file. Each consumer SHALL use this policy rather than its own check, including those added by later changes.

#### Scenario: Implicit read reads nothing
- **WHEN** an implicit consumer is asked for the content of a `FakeVfs` entry marked online-only
- **THEN** it returns a skip with reason `online_only` and the fake records zero opens and zero reads for that path

#### Scenario: Ordinary entries are unaffected
- **WHEN** the same consumer reads an ordinary entry
- **THEN** the policy proceeds and the consumer's existing behaviour is unchanged

### Requirement: Implicit skips are visible results
Every implicit consumer SHALL report a skipped online-only entry as an explicit result with the reason "online-only". It MUST NOT report the entry as an empty result, an error, a negative match or an equal comparison. Counts SHALL group these skips with incomplete coverage, not with intentional exclusions.

#### Scenario: Checksum pass names the skip
- **WHEN** a checksum or duplicates pass covers a folder with one online-only file
- **THEN** that file is listed as skipped because it is online-only and is not part of any duplicate group

### Requirement: Explicit viewing of an online-only file asks first
Opening an online-only file with F3 SHALL return a typed confirmation request that carries the file's logical size and does not read the file. Only a confirmed open, `view.open` with `download = true` or the desktop and TUI prompt's download action, SHALL read it. The read SHALL run off the UI thread and be cancellable. Declining SHALL leave no viewer session.

#### Scenario: F3 asks before downloading
- **WHEN** F3 targets an online-only 300 MB file
- **THEN** the viewer answers with a confirmation request naming 300 MB, and no read has occurred

#### Scenario: Confirmed open reads
- **WHEN** the same open is repeated with `download = true`
- **THEN** a viewer session opens and window queries return content

### Requirement: Transfers state what they will download
A copy, move or pack confirmation SHALL report how many of the chosen rows are online-only and their total logical size, taken from the listing. The finished job report SHALL count the online-only descendants it read. Rename, move within one volume, delete and trash MUST NOT read content.

#### Scenario: Copy confirmation counts online-only rows
- **WHEN** three rows are chosen for copy and two are online-only
- **THEN** the confirmation states that 2 items are online-only, with their size, before the job starts

#### Scenario: Same-volume move reads nothing
- **WHEN** an online-only file is moved to another folder on the same volume
- **THEN** the job completes with zero content reads and the file is still online-only

### Requirement: Stale availability fails safe
When an entry became online-only after it was listed, an implicit read SHALL still skip it. On macOS, implicit-read workers SHALL run with dataless-file materialisation turned off, so such a read fails and is reported as an online-only skip. On Windows, an implicit read SHALL re-check the attributes on the opened handle before reading the first byte. These checks SHALL run only on content paths, never on the listing path.

#### Scenario: Availability changes between listing and read
- **WHEN** a `FakeVfs` entry is listed as ordinary, then becomes online-only before Quick View reads it
- **THEN** Quick View reports the online-only skip and the fake records no content bytes read

### Requirement: quickthorn-cli exposes availability and the policy
`quickthorn-cli` SHALL report each row's availability in `--json` listing output. It SHALL report online-only skips with their reason in find, compare and checksum output. It SHALL accept `--download` on view for the explicit confirmation.

#### Scenario: CLI product loop with fake placeholders
- **WHEN** the CLI e2e lists a fixture folder with an online-only file, runs a content find over it and then views it with and without `--download`
- **THEN** the listing shows `online_only`, find reports it skipped as online-only, the plain view returns the confirmation request, and the `--download` view returns content
