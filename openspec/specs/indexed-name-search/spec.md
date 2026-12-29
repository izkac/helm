# indexed-name-search Specification

## Purpose
TBD - created by archiving change indexed-name-search. Update Purpose after archive.

## Requirements

### Requirement: A system name-index port is injectable and optional
`quickthorn-platform` SHALL define a `NameIndex` port with `probe`, `coverage` and `query` operations, and a `NativeNameIndex` that selects the compiled OS's backend: Everything on Windows, Spotlight on macOS, and `plocate` (else `mlocate`) on Linux. Core SHALL receive the port through workspace construction. A workspace built without one SHALL behave as if every probe reported `Unavailable { reason: no_backend }`. All `#[cfg(target_os)]` code for the port SHALL stay in `quickthorn-platform`. No backend SHALL install, configure, start, elevate or ask to re-index the underlying indexer. Quickthorn SHALL NOT create, store or maintain an index of its own.

#### Scenario: Workspace without an index
- **WHEN** a workspace is constructed without a name-index port and `find.start` runs with `index: auto`
- **THEN** every root is walked, the status reports fallback reason `no_backend`, and the hits equal those of `index: off`

#### Scenario: Indexer is never asked to change
- **WHEN** a probe, a coverage check and a query run against the native Linux backend
- **THEN** the only processes started are the allow-listed read-only query tools, and no `updatedb` or configuration command is executed

### Requirement: Probe and coverage are bounded and typed
`probe` SHALL return the backend id, a human-readable version when known, and either `Available { freshness, omissions }` or `Unavailable { reason }`. Freshness SHALL be `Live` or `AsOf(timestamp)`. Omissions SHALL be a bounded list of plain-language notes, at most 16 of at most 256 bytes each. `coverage(root)` SHALL return `Covered`, `NotCovered { reason }` or `Unknown`. Each call SHALL finish within 2 seconds. A call that exceeds its deadline SHALL return a timeout reason and SHALL NOT block the caller further. Unavailable reasons SHALL be typed (`not_installed`, `not_running`, `database_missing`, `database_unreadable`, `ipc_refused`, `unsupported_version`, `timeout`) and SHALL each carry a one-sentence fix.

#### Scenario: Everything not running
- **WHEN** the Windows backend probes and no Everything IPC window exists
- **THEN** the probe returns `Unavailable { reason: not_running }` with a fix sentence, within the deadline

#### Scenario: Old locate database reports its age
- **WHEN** the Linux backend probes a readable plocate database last written 30 hours ago
- **THEN** the probe returns `Available` with `AsOf` equal to the database modification time

#### Scenario: Pruned path is not covered
- **WHEN** `/etc/updatedb.conf` lists `/mnt` in `PRUNEPATHS` and coverage is checked for `/mnt/data`
- **THEN** coverage is `NotCovered` with a reason naming the pruned path

#### Scenario: Hung probe is abandoned
- **WHEN** the fake index is scripted to block a probe longer than the deadline
- **THEN** the probe returns a timeout reason after at most the deadline

### Requirement: Backend queries match the same paths as Find or more
For each eligible name alternative, the backend query SHALL match every path whose basename Find's matcher would accept, and MAY match more. Queries SHALL be case-insensitive. A character with special meaning in the backend's syntax SHALL be quoted or escaped exactly. When it cannot be, the criterion SHALL be reported as ineligible rather than sent as a narrower query. Each `;` alternative SHALL be queried separately, and results SHALL be merged and de-duplicated by path. Regex names, the relative-path name target, content criteria, archive search and an empty name pattern SHALL be ineligible.

#### Scenario: Translation never narrows
- **WHEN** a property test generates text, wildcard and exact name patterns, including backend metacharacters, and translates them for each backend
- **THEN** every basename the Find matcher accepts is also accepted by the translated query's reference matcher, or the pattern is reported ineligible

#### Scenario: Alternatives are queried separately
- **WHEN** an index search runs with name `*.rs; README*`
- **THEN** the backend receives two queries and a path returned by both appears once among the candidates

#### Scenario: Regex is not sent to an index
- **WHEN** eligibility is evaluated for criteria with regex name mode
- **THEN** the result is ineligible with reason `criteria_not_supported` and no backend query is issued

### Requirement: Queries stream bounded batches and honor cancellation
`query` SHALL deliver candidate absolute paths in batches of at most 1,024, and SHALL stop after at most 100,000 candidates for a root, reporting `LimitReached`. It SHALL observe cancellation between batches. Process-based backends SHALL kill and reap their child process on cancel or limit. Process backends SHALL be started by absolute path from a fixed directory list, without a shell, with each pattern as one argument. Unparseable output or a failed IPC reply SHALL return a typed `IndexError` and SHALL NOT panic.

#### Scenario: Limit stops the query
- **WHEN** the fake index holds 150,000 matching candidates for one root
- **THEN** the query delivers at most 100,000 candidates and reports `LimitReached`

#### Scenario: Cancel stops a slow backend
- **WHEN** a query is cancelled while the fake index is scripted to deliver batches slowly
- **THEN** no batch is delivered after cancellation is observed, and the query returns promptly

#### Scenario: Corrupt output is a typed error
- **WHEN** a recorded fixture of truncated backend output is parsed
- **THEN** the parser returns a typed `IndexError` without panicking

### Requirement: The index is used only by explicit Find searches
Only `find.start` and `Query::FindIndexStatus` SHALL call the name-index port. Listing, refresh, navigation, quick filter, filename quick search, Go to folder search, folder suggestions and settings reads SHALL make no name-index calls. `Query::FindIndexStatus` SHALL reuse a probe result for up to 30 seconds per workspace unless called with `refresh: true`.

#### Scenario: Browsing never touches the index
- **WHEN** a workspace with a call-counting fake index lists folders, navigates, quick-searches, filters and runs Go to queries
- **THEN** the fake index records zero calls

#### Scenario: Status is cached briefly
- **WHEN** `Query::FindIndexStatus` is called twice within 30 seconds, and then once with `refresh: true`
- **THEN** the fake index records two probes, not three

### Requirement: A fake name index supports headless tests
`quickthorn-testkit` SHALL provide `FakeNameIndex`. Tests SHALL be able to script availability, coverage per root, freshness, omissions, candidate lists, batch delays, timeouts, mid-stream failures and call counts. It SHALL also be buildable from a `FakeVfs` tree as a complete, fresh index of that tree, which mutations to the tree can then make stale. Its query matching SHALL use the backend reference matcher that the translation property tests use. `quickthorn-cli` SHALL accept it through a dev-fixtures JSON fixture.

#### Scenario: Fake index built from a tree
- **WHEN** a `FakeNameIndex` is built from a `FakeVfs` tree and the tree then gains one file and loses another
- **THEN** queries return the removed file but not the added one, until the fake is rebuilt
