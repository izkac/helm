# find-files Specification

## Purpose
Define headless file search over typed folder roots, including criteria,
streaming results, session lifetime and safe result actions shared by Quickthorn's
frontends.

## Requirements

### Requirement: Find walks any VFS location recursively
The system SHALL provide a FindEngine that recursively enumerates descendants of a caller-supplied root `VPath` using `VfsProvider::list` on each directory. The walk MUST be VFS-generic (local, archive, remote providers that support list). Symlink directories MUST NOT be recursed into. The search MUST honor an explicit cancel and MUST surface listing-style enumeration phase / completion for deadlines without blocking the caller on `start`.

#### Scenario: Name match under nested dirs
- **WHEN** a FakeVfs tree contains `a/b/target.txt` and find starts with root `/` and name pattern `target.txt`
- **THEN** the results window includes that path (or equivalent row naming the hit)

#### Scenario: Cancel stops further enumeration
- **WHEN** a find session is cancelled mid-walk
- **THEN** no further hits are appended after cancel is observed and the session reports complete or cancelled completion state

#### Scenario: Symlink directories are not descended
- **WHEN** the tree has a directory symlink pointing at another directory with matching files
- **THEN** find does not report those matches via descending the symlink

### Requirement: Name patterns use quick-filter semantics
Name matching SHALL default to case-insensitive substring match when the pattern has no wildcards, and `*` / `?` glob matching against the entry name otherwise, matching panel quick-filter semantics. The pattern SHALL support `;`-separated alternatives with OR semantics. `find.start` SHALL accept a `match_case` flag (case-sensitive matching) and a `regex` flag (each `;`-part is a regular expression matched substring-style against the original display name). An invalid regex SHALL fail `find.start` immediately with a typed invalid-arguments error — no worker starts. An empty name pattern combined with a content pattern SHALL match all regular files for content scanning. Directories MAY be included for name-only matches; content search applies only to readable non-directory files.

#### Scenario: Glob name match
- **WHEN** find runs with name pattern `*.rs`
- **THEN** only entries whose names match the glob appear as name hits

#### Scenario: Multi-pattern alternatives
- **WHEN** find runs with name pattern `*.rs; README*`
- **THEN** entries matching either alternative appear as hits

#### Scenario: Case-sensitive name match
- **WHEN** find runs with name pattern `Alpha` and `match_case: true` over entries `alpha.txt` and `Alpha.txt`
- **THEN** only `Alpha.txt` is a hit

#### Scenario: Regex name match
- **WHEN** find runs with `regex: true` and name pattern `report-\d+\.log`
- **THEN** only entries whose names match the regex appear as hits

#### Scenario: Invalid regex fails start
- **WHEN** find starts with `regex: true` and an unparseable name pattern
- **THEN** `find.start` returns a typed invalid-arguments error naming the pattern and no session replaces a running one

### Requirement: Optional content search is chunked
When a content pattern is provided, FindEngine SHALL open matching candidate files via `VfsProvider::read` and scan with incremental `ReadHandle::read` chunks, using overlap sufficient to detect matches that span chunk boundaries. The find path MUST NOT load an entire file into memory via `read_to_end` (or equivalent). Content matching is a byte-substring search, case-insensitive (ASCII folding) by default; `find.start` SHALL accept `match_case` (exact bytes) and `whole_words` (matched bytes must not be flanked by ASCII alphanumeric or `_`; stream edges count as boundaries) flags for content. A file with a NUL byte in its first 8 KiB is binary: it SHALL NOT be a content hit, and scanning SHALL stop once that NUL is read. Name-only matches are unaffected.

#### Scenario: Binary file skipped
- **WHEN** content search runs and a file holding the needle has a NUL byte in its first 8 KiB
- **THEN** that file is not a content hit and is not read past the chunk holding the NUL

#### Scenario: Content hit
- **WHEN** a file's contents contain the needle and name/content filters select it
- **THEN** the file appears in find results

#### Scenario: Match across chunk boundary
- **WHEN** a needle straddles two consecutive read chunks
- **THEN** the file is still reported as a content hit

#### Scenario: Whole-word match
- **WHEN** content search runs with `whole_words: true` and needle `log`
- **THEN** a file containing `catalog` is not a hit and a file containing `log rotate` is a hit

#### Scenario: Large file not fully buffered
- **WHEN** content search runs against a multi-chunk file
- **THEN** the implementation reads via bounded buffers only (verified by unit test / code contract, not wall-clock)

### Requirement: Results expose a virtual listing window
Find results SHALL be queryable through a bounded window API returning `WindowResult` (rows, total, generation, complete, enumeration_phase). Frontends and CLI MUST be able to page results without receiving an unbounded dump. Rows MUST identify the hit sufficiently to jump (path and display name at minimum).

#### Scenario: Window pages results
- **WHEN** more hits exist than the requested window length
- **THEN** `query_window(0, n)` returns at most `n` rows and a total reflecting known hits

#### Scenario: Streaming updates generation or total
- **WHEN** hits arrive while a session is still running
- **THEN** subsequent window queries reflect newly appended hits and eventual completion

### Requirement: Jump and feed-to-listbox
The system SHALL support jumping from a result to the hit's location in the active pane (navigate to parent directory and place cursor on the file when present). The system SHALL support feed-to-listbox: the active tab enters a **find-results mode** — a flat virtual listing of all hits served through the ordinary bounded window query, overlaying the tab's real directory session, which MUST stay alive underneath. In find-results mode: cursor movement and path-producing reads (`chosen_paths`, cursor path) SHALL resolve against the find hit table (full paths, no basename join); entering a directory hit SHALL navigate into it; entering a file hit SHALL behave like jump; any navigation SHALL exit the mode back to the underlying directory. The fed tab SHALL keep its own row order, cursor and marks over the hits, never touching the listing beneath: `view.sort` SHALL order the hits collected so far (directories first, then the key, ties by natural name and then discovery order; hits found after a sort are appended in discovery order until the next sort) and keep every mark and the cursor on their hits; `select.*` commands (toggle, toggle at, range, keyboard range, pattern, pattern deselect, invert, all, clear) SHALL mark hits by stable hit id, with `select.toggle_size` marking without sizing; `Query::SelectionSummary` for a fed tab SHALL count its marked hits and their file bytes. File operations (`chosen_paths`, chosen-scope captures and transfer preparation) SHALL take every marked hit, else the cursor hit, from any folder; copy, move, delete and pack accept those multi-folder sources, and multi-rename SHALL rename each hit in its own folder, checking collisions per folder. A fed window's generation SHALL move on when new hits land or the tab re-sorts. Quick filter SHALL remain a no-op over the overlay, and clipboard and drag exports SHALL refuse marked hits from several folders with a plain reason (one hit at a time). Refresh is not re-run over the overlay (re-running a search is not a cheap refresh); Edit search runs it again. A fed tab SHALL persist as its real directory. `find.feed_to_listbox` without a live session SHALL report `NoFindSession`.

#### Scenario: Jump opens parent
- **WHEN** find.jump is invoked on a hit `dir/file.txt` with the active pane on another path
- **THEN** the active pane path becomes `dir` and the cursor targets `file.txt` when listed

#### Scenario: Feed shows all hits in the pane
- **WHEN** feed-to-listbox runs with hits across several directories
- **THEN** the active pane lists every hit as a row, the pane chrome reports find-results mode, and a window query on the fed tab returns the hit rows

#### Scenario: Navigation exits the overlay
- **WHEN** the user navigates (enter a directory hit, parent, breadcrumb) from a fed pane
- **THEN** the tab returns to its underlying directory listing with that listing's state intact

#### Scenario: File commands act on the cursor hit
- **WHEN** a file command resolves chosen paths in a fed pane with no marked hits
- **THEN** it receives the cursor hit's full path, not a basename joined to the tab's directory

#### Scenario: Marked fed hits from several folders are one chosen set
- **WHEN** the user sorts a fed pane, marks hits from two folders and runs Copy
- **THEN** exactly the marked files are copied to the other pane's folder, the marks follow their hits across the sort, and the listing beneath keeps its own sort and marks

#### Scenario: Feed without a session is a typed error
- **WHEN** feed-to-listbox runs with no live find session
- **THEN** it fails with `NoFindSession`

### Requirement: quickthorn-cli drives find end-to-end
`quickthorn-cli` SHALL expose a find product path (dedicated `find` subcommand and/or workspace `exec find.start`) that runs against a real or FakeVfs-backed workspace and prints or queries domain results. The `find` subcommand SHALL expose flags for every engine filter (`--match-case`, `--regex`, `--whole-words`, `--target`, `--min-size`, `--max-size`, `--modified-within-days`, `--max-depth`, `--index off|auto|require`), omitting them from the wire args when unused, and SHALL print the scanned count and each root's source in its summary. `quickthorn-cli find index-status --json` SHALL print the name-index probe and per-root coverage. Under the dev-fixtures feature, `--name-index-fixture <json>` SHALL inject a `FakeNameIndex`. A fixture-backed e2e MUST prove name and content search plus at least one of cancel, jump, or feed-to-listbox, and MUST drive at least regex, size, depth, and match-case filters through the real binary. A fixture-backed e2e MUST also prove an index-answered search, an `auto` fallback with its reason, a `require` failure, and the dropping of a stale index entry through the real binary.

#### Scenario: CLI name find
- **WHEN** `quickthorn-cli find` (or workspace exec) runs with a name pattern against a fixture tree
- **THEN** the expected hit path appears in the domain output / window query

#### Scenario: CLI content find
- **WHEN** find runs with a content pattern against a fixture file containing that text
- **THEN** that file is reported as a hit

#### Scenario: CLI regex find
- **WHEN** `quickthorn-cli find --regex --name 'report-\d+\.log'` runs against a fixture tree
- **THEN** only regex-matching paths are reported as hits

#### Scenario: CLI index find with a stale entry
- **WHEN** `quickthorn-cli find --index require --name '*.log' --json` runs with a name-index fixture that lists one file missing from the fixture tree
- **THEN** the JSON reports source `index` for the root, the existing matches as hits, and a stale-entry count of 1

#### Scenario: CLI index status
- **WHEN** `quickthorn-cli find index-status --json` runs with an unavailable name-index fixture
- **THEN** the JSON reports the backend as unavailable with its typed reason and fix sentence

### Requirement: Find filters by type, size, date, and depth
`find.start` SHALL accept optional filters applied after the name match: `target` (`all` default, `files`, `dirs`), `size_min` / `size_max` in bytes (setting either restricts results to files — directory sizes are filesystem implementation details), `modified_within_days` (converted to an mtime lower bound at start; entries with no mtime are excluded whenever a date filter is set), and `max_depth` (root's own entries are depth 0; `0` matches root entries only; omitted = unlimited). Symlink-directory policy is unchanged.

#### Scenario: Files-only target
- **WHEN** find runs with `target: "files"` over a tree with matching dirs and files
- **THEN** only files appear as hits

#### Scenario: Size range selects files only
- **WHEN** find runs with `size_min`/`size_max` over files and directories
- **THEN** only files whose size lies within the inclusive range appear; directories never match a size filter

#### Scenario: Depth cap
- **WHEN** find runs with `max_depth: 0` over a nested tree
- **THEN** only the root's own entries can appear as hits

#### Scenario: Mtime-less entries excluded under a date filter
- **WHEN** find runs with `modified_within_days` and an entry has no mtime
- **THEN** that entry is excluded

### Requirement: Stop halts the walk but keeps results
The system SHALL provide `find.stop`, which signals the worker to finish (same cancel observation points as `find.cancel`) while KEEPING the session and its accumulated hits queryable. `find.cancel` continues to drop the session entirely. `find.stop` with no live session SHALL report `NoFindSession`.

#### Scenario: Stop preserves hits
- **WHEN** a find is running, hits have accumulated, and `find.stop` executes
- **THEN** the walk finishes and subsequent window queries still return the accumulated hits

#### Scenario: Cancel drops the session
- **WHEN** `find.cancel` executes on a live session
- **THEN** the session is dropped and further find window queries report `NoFindSession`

### Requirement: Find reports scanned-entry progress
The find session SHALL count every entry visited by the walk, plus every index candidate verified for an index-answered root, and expose the count so frontends can render honest progress. The session SHALL also expose the directory currently being listed while the walk runs, or the root whose index query is being verified (none once settled). The `Query::Find` result SHALL carry `scanned` and `current_dir` alongside the window and find cursor.

#### Scenario: Scanned count reflects the walk
- **WHEN** a find over a fixture tree completes
- **THEN** the query result's `scanned` equals the number of entries the walk visited

#### Scenario: Current directory while walking
- **WHEN** a find is mid-walk
- **THEN** the query result's `current_dir` names the directory being listed, and it is absent once the walk settles

#### Scenario: Scanned count reflects verified index candidates
- **WHEN** an index-answered search over a root receives 40 candidates and verifies all of them
- **THEN** the query result's `scanned` is 40 and no directory listing was performed for that root

### Requirement: Find results can be closed for one tab without navigation
The system SHALL expose `find.close_results` with an optional opaque tab ID in the `tab` argument, the same argument name every other tab-addressed command uses. Omission SHALL address the active tab at dispatch; an explicit ID SHALL resolve that exact live tab atomically without changing active-pane focus. The command SHALL remove only its find-results overlay, leaving the live underlying directory session, path, surviving cursor/selection, filter, sort and navigation history intact. It SHALL NOT navigate, reopen the directory, close the tab or cancel the shared search. A live tab already outside results SHALL be a no-op; a missing tab SHALL return a typed error without falling back to the active tab. Resulting queries and quick view SHALL use the underlying directory, with no stale find hit as a file-action target.

#### Scenario: Return without changing history
- **WHEN** a tab with directory state is fed find results and then receives `find.close_results`
- **THEN** its real listing and preserved state are restored with no new listing session or history entry, and the search remains queryable

#### Scenario: Other fed tabs are unaffected
- **WHEN** both panes have fed result views and one explicit tab is closed out of results
- **THEN** the other pane remains fed and the shared session continues unchanged

#### Scenario: Tab movement cannot retarget close
- **WHEN** an addressed tab is moved, becomes inactive or is closed before dispatch
- **THEN** the ID resolves to that tab wherever still live or returns a typed missing-tab error, never operating on its replacement

#### Scenario: Stale overlay without a live session closes
- **WHEN** a tab still has an overlay marker after the shared session was dropped
- **THEN** Close results clears that marker successfully without requiring a live search

#### Scenario: Real entry replaces the hit as the action target
- **WHEN** close-results succeeds while quick view or a file action follows the cursor
- **THEN** those consumers resolve the restored directory cursor and never a retained hit from the closed overlay

### Requirement: Search scope and criteria are explicit shared state
Core SHALL own typed criteria with up to 16 provider-qualified roots, explicit name text/wildcard/exact/regex modes and name/relative-path targets, independent name/content case flags, entry kind, extension groups, inclusive size bounds, modified date range or age, hidden-entry handling, depth and file/folder basename exclusions. Criteria fields SHALL combine with AND, with alternatives inside pattern lists. Omitted legacy arguments SHALL retain their old behavior; contradictory legacy and new flags SHALL fail explicitly. Current/both/selected-folder scope and relative dates SHALL resolve once at submission. Overlapping roots SHALL NOT visit the same provider entry twice. Excluded folders SHALL be pruned before listing. No new directory-link traversal or silent default exclusion SHALL be introduced. Missing required metadata SHALL be reported as skipped. Calendar date ranges SHALL include the last selected day using the recorded timezone's next-day boundary.

#### Scenario: Exclusions avoid traversal across overlapping roots
- **WHEN** a query includes a parent and its descendant and excludes node_modules
- **THEN** each eligible entry is visited once and no excluded folder contents are listed, proven by FakeVfs counters and a CLI product loop

#### Scenario: Selected scope stays fixed
- **WHEN** a selected-folder search starts and pane selection later changes
- **THEN** the running search uses the submitted folder identities, and results retain that scope

#### Scenario: Calendar range crosses daylight saving
- **WHEN** the selected inclusive calendar range includes a timezone offset transition
- **THEN** core uses that zone's day boundaries and includes the final day's entries without assuming 24-hour days

### Requirement: Content coverage is truthful
Content criteria SHALL support contains, does-not-contain and regex with independent case and whole-word matching over bounded UTF-8 reads. A negative hit SHALL require a successful full read without a match. Read/decoding errors, unsupported content and configured scan limits SHALL be skipped/unknown, never negative hits. Counts and paged reasons SHALL distinguish intentional exclusions from incomplete coverage and root failure. Cancellation SHALL remain responsive during reads.

#### Scenario: Unreadable text is not a negative match
- **WHEN** a does-not-contain query encounters an unreadable or invalid UTF-8 file
- **THEN** it reports a skipped reason and never includes that file as a negative match, including through the CLI entry point

#### Scenario: Name-only search does not inspect content
- **WHEN** only name and metadata criteria are submitted
- **THEN** binary content does not cause a skip and no content reads are performed

#### Scenario: Online-only files are not downloaded
- **WHEN** a content search, or a search inside archives, reaches a file that a cloud service keeps online only
- **THEN** the file is not opened, it is counted in `skipped_online_only` and listed with the reason `online_only`, and the coverage is not complete

### Requirement: Search criteria can be saved without running
Core SHALL expose bounded save/list/load/rename/delete operations for versioned structured saved criteria under the documented user configuration root, with a schema and example. Saved searches SHALL be limited to 100 entries and names to 120 UTF-8 bytes. Duplicate names and write failures SHALL be explicit errors. Atomic writes SHALL preserve prior valid data; unknown schemas SHALL be reported without overwrite. Loading SHALL return draft criteria without starting a search. Saved roots SHALL use stable connection identities where applicable and exclude credentials. Recent submitted criteria SHALL be capped at 10 with opt-in recording and clear/disable operations; explicit saves may include content text.

#### Scenario: Saved search round-trip leaves results intact
- **WHEN** a CLI client saves criteria, changes the active search, and loads the saved criteria
- **THEN** the complete criteria round-trip and the active search/results remain unchanged until a new explicit start

#### Scenario: Save failure retains useful state
- **WHEN** a saved-search write fails or a future schema is encountered
- **THEN** prior data and active search remain intact and the caller receives an actionable typed error

### Requirement: Result refinement and inspection preserve hit identity
Core SHALL filter and deterministically sort the complete collected hit set without another filesystem walk, returning bounded windows plus filtered and collected counts. Stable hit/session identities SHALL protect paging, cursor, jump and preview from reordered rows or incoming hits. The discovery-order default SHALL be retained. Preview SHALL use bounded lazy reads for the addressed hit and report changed/unreadable/unsupported files. Legacy index-based commands SHALL retain documented legacy-view semantics or explicitly reject stale versions. Fed panes keep their own sort and marks (see Jump and feed-to-listbox); feeding SHALL use the collected session rather than the current filtered window.

#### Scenario: Refinement reaches hits outside the first window
- **WHEN** more than 50 hits exist and a filter matches only a later hit
- **THEN** that hit appears in the refined window, its stable identity survives sorting and jumping, and no second walk occurs

#### Scenario: Preview response belongs to an old cursor
- **WHEN** the cursor moves before a preview read completes
- **THEN** the late response cannot replace context for the newly highlighted hit

### Requirement: Find root text accepts alias paths
`find.start` SHALL classify root text whose first character is `@` through the shared explicit-path parser and resolve it with pick-only resolution. A local alias destination SHALL become the walk root. A remote alias destination SHALL become the walk root only when its saved connection is currently mounted. Otherwise `find.start` SHALL fail with a typed not-connected error and SHALL NOT start a connection attempt. Any alias error SHALL fail before the prior find session is touched. Root text that does not begin with `@` SHALL be parsed exactly as before this change, and an omitted root SHALL keep defaulting to the active pane's folder.

#### Scenario: Alias root walks the favorite's sub-folder
- **WHEN** `find.start` runs with root `@proj/src` and name `*.rs` for a local favorite
- **THEN** the walk starts at the resolved `src` folder, and its hits match a run given the resolved absolute root

#### Scenario: Failed alias keeps the prior session
- **WHEN** a find session holds results and `find.start` is dispatched with root `@nosuch`
- **THEN** it returns the typed unknown-alias error, and the prior session and its results are unchanged

#### Scenario: Local alias cannot search an unrelated remote mount
- **WHEN** a local alias's resolved folder is routed through a non-Local provider
- **THEN** `find.start` returns a typed target-needs-repair alias error before starting a walk, replacing the prior session, recording history, or admitting a connection attempt
- **AND** ordinary absolute root text keeps its existing mounted-route behavior

#### Scenario: Saved connection does not own a shadowed child
- **WHEN** a saved connection is mounted but another mount owns the alias's resolved child folder
- **THEN** `find.start` returns a typed target-needs-repair alias error and retains the prior session, hits, and history without starting a walk or connection attempt

### Requirement: Find optionally searches inside supported archives with safety bounds
`FindCriteria` SHALL accept `search_archives: bool` (default `false`) and `max_archive_depth: u8` (default `2`). When `search_archives` is `false`, Find MUST NOT sniff or open archive files. When `true`, Find SHALL inspect supported allowlisted archives (`.zip`, `.tar`, `.tar.gz`, `.tgz`, `.7z`, and feature-gated `.rar` confirmed by magic bytes) up to `max_archive_depth`, matching member names, sizes, timestamps, and optional chunked member content. Untrusted-archive safety caps (per-member and per-archive uncompressed byte limits and nesting depth) MUST be enforced, cancellation MUST halt decompression at bounded chunk boundaries, and corrupt, encrypted, or cap-truncated archives MUST be counted truthfully in Find's coverage summary without panicking.

#### Scenario: Name and content match inside a zip archive
- **WHEN** `find.start` runs with `search_archives = true`, name pattern `*.toml`, and content `"port = 8080"` over a directory containing `bundle.zip` with member `conf/app.toml` containing `"port = 8080"`
- **THEN** Find emits a hit for `bundle.zip/conf/app.toml` and `find.jump` mounts `bundle.zip` and places the cursor on `conf/app.toml`

#### Scenario: Disabled search_archives performs zero archive inspection
- **WHEN** `find.start` runs with `search_archives = false` over a directory containing `bundle.zip`
- **THEN** `bundle.zip` is matched only as an ordinary file and its internal members are not opened or emitted

#### Scenario: Corrupt or encrypted archive is reported in coverage without crashing
- **WHEN** `find.start` runs with `search_archives = true` over a directory containing a valid zip and a truncated/encrypted zip
- **THEN** hits from the valid zip are returned, the problem archive is counted in skipped-archive coverage, and no panic occurs

### Requirement: Find chooses the system index or the walk for each root
`find.start` SHALL accept an optional `index` criterion: `off`, `auto` or `require`. When omitted, it SHALL resolve to the `find.use_system_index` setting (`off` or `auto`) at submission, and the resolved value SHALL be recorded in the submitted query. With `off`, Find SHALL behave exactly as before this change. With `auto`, a root SHALL be answered from the system index only when all of these hold: the root is on the Local provider; the criteria are index-eligible; the probe reports `Available`; and coverage for the root is `Covered`. Every other root SHALL be walked, and the status SHALL record a typed fallback reason for it (`setting_off`, `no_backend`, `backend_unavailable`, `root_not_local`, `root_not_covered`, `coverage_unknown`, `criteria_not_supported`, `probe_timeout`). When an index query fails before producing any candidate, that root SHALL be walked with the failure as its reason. Auto SHALL walk depth-zero roots directly without a probe. Auto SHALL also walk a root after a provider failure or candidate limit even after candidates have arrived, preserving already published identities without duplicating hits. With `require`, any root that would not be index-answered SHALL fail `find.start` with a typed `IndexUnavailable { root, reason }` error before the prior session, its hits or the search history are changed. Overlapping roots SHALL still yield each entry at most once across both sources.

#### Scenario: Auto with no index equals the walk
- **WHEN** `find.start` runs with `index: auto` and the fake index is unavailable
- **THEN** the hit set equals that of `index: off` and the status records `backend_unavailable` for each root

#### Scenario: Mixed roots
- **WHEN** an `auto` search has a covered local root and a mounted SFTP root
- **THEN** the local root is index-answered, the SFTP root is walked with reason `root_not_local`, and both roots' hits are in one session

#### Scenario: Require fails before touching the prior session
- **WHEN** a session holds hits and `find.start` runs with `index: require` over a root the index does not cover
- **THEN** it returns `IndexUnavailable` naming the root and `root_not_covered`, and the prior session and hits are unchanged

#### Scenario: Content criteria walk
- **WHEN** an `auto` search includes a content pattern
- **THEN** every root is walked with reason `criteria_not_supported` and no index query is issued

#### Scenario: Auto can recover from a partial index
- **WHEN** Auto reaches the candidate limit or a provider error
- **THEN** it searches that root directly without duplicating the verified hits

### Requirement: Index candidates are verified before they become hits
For an index-answered root, every candidate SHALL become a hit only if all of these hold: the candidate maps to a Local-provider path under the root; the unchanged Find name matcher accepts its basename; depth and folder exclusions pass on its relative path; and fresh `metadata_no_follow` for the candidate and each ancestor below the root shows that it exists, that no ancestor is a directory link, and that hidden handling, kind, size and date criteria pass. Hit rows SHALL be built from that fresh metadata. A candidate that no longer exists SHALL be counted as a stale index entry and SHALL NOT be a hit. Ancestor metadata SHALL be cached per search, with at most 4,096 directories. Verified hits SHALL be appended to the existing session hit table in bounded batches. Jump, feed-to-listbox, refinement, Stop, Cancel and multi-rename SHALL work on them unchanged.

#### Scenario: Index and walk agree on an unchanged tree
- **WHEN** a property test builds a `FakeNameIndex` from a `FakeVfs` tree and runs random eligible criteria with `index: require` and with `index: off`
- **THEN** both runs yield the same hit set

#### Scenario: Deleted file is not reported
- **WHEN** a file is removed from the tree after the fake index was built and an index search matches its name
- **THEN** it is not a hit and the stale-entry count is 1

#### Scenario: Directory link ancestor is excluded
- **WHEN** an index candidate's path passes through a directory symlink below the root
- **THEN** the candidate is not a hit, matching the walk

#### Scenario: Index hits feed the pane
- **WHEN** an index-answered search completes and `find.feed_to_listbox` runs
- **THEN** the fed tab lists the verified hits, and Copy of marked hits from two folders behaves as for walked hits

### Requirement: Index-answered results state their source and limits
The find status and submitted-query metadata SHALL report a source for each root: `walk`, or `index` with the backend, freshness, omissions, stale-entry count and whether the candidate limit was reached. An index-answered root SHALL NOT be reported as exhaustive folder coverage. A search with any index-answered root SHALL report its completed outcome as complete from index, distinct from a complete folder search. In index-only mode reaching the candidate limit SHALL be reported as partial coverage with reason `index_limit_reached`.

#### Scenario: Locate freshness is reported
- **WHEN** a search is answered from a fake locate-style index with freshness `AsOf` 30 hours ago
- **THEN** `FindStatus` reports source `index`, that timestamp and the backend's omissions, and the outcome is complete from index

#### Scenario: Limit is partial coverage
- **WHEN** an index-only root reaches the candidate limit
- **THEN** the status reports partial coverage with `index_limit_reached` and the hits verified so far remain queryable

### Requirement: Find can skip Git-ignored entries

Find SHALL offer an explicit criterion that skips entries ignored by Git for roots inside a local Git worktree. Ignore decisions SHALL come from the installed Git so they match repository rules. Ignored directories SHALL be pruned before they are listed. Tracked files SHALL never be skipped. Coverage SHALL count entries skipped by ignore rules separately from other exclusions. The criterion SHALL be off unless the user selects it.

#### Scenario: Ignored build output is pruned

- **WHEN** Find runs with the criterion in a worktree that ignores `target/`
- **THEN** `target/` is not listed, its contents are not hits, and coverage reports it as skipped by ignore rules

#### Scenario: Negation and tracked files

- **WHEN** `*.log` is ignored, `!keep.log` re-includes one file, and a tracked file also matches an ignore pattern
- **THEN** `keep.log` and the tracked file can both be hits

#### Scenario: Git unavailable

- **WHEN** the criterion is selected but Git is disabled or not installed
- **THEN** Find refuses the criterion with a typed reason instead of searching without it

#### Scenario: Root outside a worktree

- **WHEN** a search root is not inside a Git worktree or is not local
- **THEN** that root is searched normally and coverage states that ignore rules did not apply

### Requirement: Content hits carry their line position

Each content hit SHALL record the 1-based line and column of its first match. Opening the hit in the viewer SHALL go to that line.

#### Scenario: Match across a chunk boundary

- **WHEN** the first match spans two read chunks
- **THEN** the reported line and column point at the start of the match

### Requirement: Result windows carry bounded content context
FindResults SHALL include an optional single-line match excerpt for positive text hits, captured from the matching scan buffer with at most 192 source bytes per hit. Building result windows SHALL NOT open files. The excerpt SHALL be absent for name-only and negated hits. Preview SHALL remain lazy.

#### Scenario: Positive match across chunks
- **WHEN** a match spans a read boundary
- **THEN** the result includes matched text from the overlap buffer with its original case and position

### Requirement: Find reports elapsed time and content work
FindStatus SHALL report monotonic elapsed milliseconds and freeze them at settlement. Content searches SHALL count discovered content checks and finished checks separately from visited entries, flag whether discovery has finished and avoid an extra traversal.

#### Scenario: An outstanding read
- **WHEN** two matching candidates have been listed and only one check has finished
- **THEN** the counters are one processed and two discovered, regardless of hit count

#### Scenario: A settled session
- **WHEN** the session is queried again after completion, stop or failure
- **THEN** elapsed time remains unchanged
