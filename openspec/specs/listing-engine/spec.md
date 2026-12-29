# listing-engine Specification

## Purpose
TBD - created by archiving change phase-0-bedrock. Update Purpose after archive.

## Requirements

### Requirement: Windowed listing with stable order
`quickthorn-core` SHALL store listings in a columnar table (names, sizes, mtimes, flags in parallel columns) keyed by stable `EntryId`s, and expose `query_window(offset, len) → WindowResult` reading through the active sort/filter view. Default order: directories first, then files, natural-ordered (`file2` before `file10`), case-insensitive by name. `WindowResult` SHALL carry the listing's generation counter alongside `rows` and `total`. The table MUST remain unaware of selection and cursor state: rows it produces carry selection-neutral defaults (`selected = false`, absent `cursor_index`), and the workspace session layer above it is authoritative for decorating windows with the tab's selection and cursor.

#### Scenario: Window subset and bound
- **WHEN** `query_window` is called with offset and len
- **THEN** returned rows are a contiguous subset of the active view in view order and `rows.len() ≤ len`

#### Scenario: Stable IDs survive mutation
- **WHEN** entries are added and removed via watch patches, or the directory is re-enumerated by a `Rescan`
- **THEN** surviving entries keep their `EntryId`s. An entry survives a `Rescan` when its name is still present and it is still the same object: its object identity, where both sides report one, is unchanged and it has not changed between file and directory. An entry that fails either test is treated as removed, and the new object under that name gets a new `EntryId`.

#### Scenario: Table emits selection-neutral rows
- **WHEN** `query_window` is called directly on the listing table
- **THEN** every row reports `selected = false` and the result reports no cursor, regardless of any tab's selection state

#### Scenario: Session layer decorates the window
- **WHEN** a window is requested through a tab that has entries selected and a cursor set
- **THEN** the returned rows reflect that tab's selection and cursor, decorated above the table

### Requirement: Faults propagate without panic
Listing-engine failures originating from the provider MUST surface as typed core errors and MUST NOT panic.

#### Scenario: FakeVfs fault through core
- **WHEN** `FakeVfs` injects a list error and core enumerates that path
- **THEN** core returns a typed error to the caller

### Requirement: Incremental sort on four keys
The engine SHALL sort by name, extension, size, or mtime, ascending or descending, always dirs-first and by a deterministic total order (equal keys fall back to natural name ascending, then to `EntryId`), with natural case-insensitive name ordering. Under the size key, directories with a computed recursive total (`dir_size_computed`) SHALL be ordered by that total, and directories without one SHALL sort after them in both directions, ordered among themselves by natural name ascending. Their raw provider size MUST NOT influence their order. Re-sorting 100k entries MUST complete within the §3 budget (50 ms on reference hardware).

#### Scenario: Sort key switch
- **WHEN** the sort key changes from name to size descending
- **THEN** the view reorders files by size within the dirs-first partition, and ties resolve by a deterministic total order rather than by the previously displayed order: equal keys fall back to natural name **ascending** (regardless of the requested direction), then to `EntryId`. So the same entries always produce the same view for a given key/direction — but switching to a descending key does not preserve the tie order the previous view happened to show.

#### Scenario: Natural ordering
- **WHEN** a directory contains `file2` and `file10`
- **THEN** name-ascending order yields `file2` before `file10`

#### Scenario: Uncomputed directories sort after computed ones
- **WHEN** a listing holds directories `a` (computed 5 MB), `b` (uncomputed, raw size 4096) and `c` (computed 1 KB), sorted by size
- **THEN** descending order yields `a`, `c`, `b`; ascending order yields `c`, `a`, `b`

### Requirement: Substring filter with incremental narrowing
The engine SHALL filter with case-insensitive substring matching over entry display names, switching to glob semantics when the pattern contains `*` or `?`. Appending a character MUST narrow the previous result set; removing characters recomputes from the full set. The filtered view is always a subset of the sorted view. A filter keystroke on 100k entries MUST complete within the §3 budget (30 ms on reference hardware).

#### Scenario: Substring matches anywhere
- **WHEN** the filter pattern is `rep`
- **THEN** `report.pdf` and `MyReport.doc` both match

#### Scenario: Filter is a subset
- **WHEN** any filter pattern is applied
- **THEN** every row in the filtered view exists in the unfiltered listing (property test)

### Requirement: Streaming enumeration sessions
Enumeration SHALL run on a worker thread that obtains the provider's `ListingStream` and pulls it in batches into the table, so windowed queries return partial results immediately while enumeration continues; the generation counter bumps as batches land. Query calls MUST NOT block on provider I/O. Obtaining the stream and waiting for the first batch MUST NOT permanently block the thread that starts the session (see listing-deadlines).

#### Scenario: Partial results before completion
- **WHEN** a slow provider is mid-enumeration
- **THEN** `query_window` returns already-landed rows with the current generation instead of blocking

#### Scenario: Batching holds for a stream that cannot report a remaining count
- **WHEN** a directory is enumerated through a provider whose `ListingStream` reports no lower size bound (as `std::fs::ReadDir` does)
- **THEN** the number of landed batches — and so the number of view rebuilds and `ListingUpdated` emissions — grows as ⌈entries / batch size⌉, never one batch per entry. It is NOT ⌈entries / batch size⌉ + 1 *exactly*: an idle-flush window legitimately closes a batch early whenever the batching thread is descheduled mid-batch, which is how a slow provider's partial results surface promptly — so the guard fixes the entry count and asserts an absolute cap (32 emissions for 5 000 entries, against an ideal of 6) rather than the ideal itself.

#### Scenario: Enumeration cost does not grow super-linearly in entries
- **WHEN** enumeration runs over increasing entry counts, with and without an active filter
- **THEN** the per-entry work stays proportional to the entry count, with no quadratic term from re-filtering or re-sorting the accumulated view once per landed entry or once per batch. Verified by counting filter evaluations across entry counts deterministically rather than by timing them; the wall-clock side is recorded in `docs/benchmarks.md` and gated in CI by `quickthorn-cli bench --check`.

#### Scenario: Query window during delayed list
- **WHEN** the provider delays producing a listing stream or first batch
- **THEN** `query_window` on the session still returns promptly (empty or partial) without waiting for that delay to end

### Requirement: Watch-driven in-place patching
The engine SHALL consume the provider's `WatchStream` on a worker thread, debounce (~50 ms) under an injected `Clock` (a deterministic stepped clock in tests, `SystemClock` in production) with a maximum batch age backstop so sustained traffic cannot starve delivery, and patch the table in place — per-event binary-search insert/remove/update against the sort key, with a full re-sort fallback past a pending-changes threshold. Each applied patch batch bumps the generation and emits a minimal `ListingUpdated` event; consumers MUST NOT receive a re-listing. When the re-stat of a `Created` or `Modified` name reports that the path no longer exists, the engine SHALL remove that name and apply the rest of the batch, rather than re-enumerating the directory. A `Rescan` event triggers re-enumeration of the affected directory, and the engine SHALL reconcile the result into the existing table by name — refreshing survivors in place, removing names that are gone and inserting new ones — rather than replacing the table. A `Rescan` SHALL NOT advance the session's enumeration epoch, except under the retired-identity limit below. While an epoch lasts, a removed entry's `EntryId` SHALL be reused only for a new entry with the same name. When more than 65,536 identities of removed entries are retained and a change adds an entry that needs a new one, the engine SHALL free them all and advance the enumeration epoch under the same table lock, so every id held from before is refused; a change that only removes entries SHALL NOT do this. Memory attributable to watch-driven patching — including entry-identity bookkeeping such as superseded-`EntryId` tracking — SHALL be bounded by the live listing state, the set of ids still reachable from live views, queries, or persisted cursors, and that fixed limit, not by cumulative event count; identity guarantees (stale ids refused with their typed error, never recycled onto a different entry; cursor follows its entry across patches) hold unchanged for retired entries.

#### Scenario: Created file appears in place
- **WHEN** a watched directory gains a file while sorted by name
- **THEN** after debounce the entry appears at its correct sorted position and `ListingUpdated` carries the new generation and total

#### Scenario: Debounce coalesces bursts
- **WHEN** many events arrive within one debounce window under the deterministic clock
- **THEN** the table is patched once and a single `ListingUpdated` is emitted

#### Scenario: Sustained churn does not grow memory with event count
- **WHEN** a bounded set of entries is created, modified, renamed, and deleted repeatedly for many events under a watched listing
- **THEN** memory attributable to the patching pipeline is bounded by the live listing and reachable ids, and does not grow linearly with the cumulative event count

#### Scenario: Retired superseded ids are still refused
- **WHEN** a command targets an `EntryId` whose bookkeeping entry was retired by the boundedness mechanism
- **THEN** the command is refused with the same typed stale-id error, and the id is never reused for a different entry

#### Scenario: A large batch keeps each id on its own file
- **WHEN** one watch batch rewrites several files that still exist
- **THEN** each of those names keeps the `EntryId` it had before the batch

#### Scenario: A path gone before its re-stat is removed without a rescan
- **WHEN** a batch holds a `Created` event for a name whose re-stat reports not found, together with other events
- **THEN** that name is absent from the listing, the other events are applied, and the enumeration epoch is unchanged

#### Scenario: A rescan keeps surviving entries
- **WHEN** a `Rescan` re-enumerates a directory in which some entries were added, some removed and the rest unchanged
- **THEN** the unchanged entries keep their `EntryId`s, the removed names are gone, the added names are present in sorted position, sort, filter and hidden visibility are unchanged, and the enumeration epoch is unchanged

### Requirement: Hidden entries are governed by a predicate that composes with the filter

The listing view SHALL carry a hidden-entry visibility predicate, applied to
the `is_hidden` flag entries already carry, that composes with the substring
filter rather than replacing it. Toggling visibility SHALL emit the same
listing-changed event that a sort or filter change emits, so consumers
re-query through the path they already use, and SHALL preserve the cursor's
entry when that entry is still visible.

Composition is the point: quick-filtering a directory while hidden entries are
shown must narrow the same view, not reset it.

#### Scenario: Hidden entries are excluded by default

- **WHEN** a directory containing hidden and non-hidden entries is listed with
  visibility off
- **THEN** the view contains only the non-hidden entries, and the reported
  length matches

#### Scenario: Enabling visibility reveals hidden entries

- **WHEN** hidden-entry visibility is enabled for that listing
- **THEN** the view contains every entry, and a listing-changed event is
  emitted

#### Scenario: Filter and visibility compose

- **WHEN** hidden-entry visibility is enabled and a substring filter is then
  applied
- **THEN** the view contains exactly the entries matching the filter,
  including hidden ones

#### Scenario: Disabling visibility keeps an active filter

- **WHEN** a substring filter is active and hidden-entry visibility is turned
  off
- **THEN** the filter remains in effect and the view narrows to matching
  non-hidden entries only

#### Scenario: Sort order is unaffected by visibility

- **WHEN** hidden-entry visibility is toggled while a sort key is active
- **THEN** the remaining entries keep that sort order

### Requirement: Enumeration is cancellable by the caller
`ListingSession` SHALL expose an explicit cancel that stops enumeration on
demand, distinct from the cancellation already raised by dropping the session.

Cancelling SHALL move the session to a terminal cancelled phase, SHALL retain
every row that had already landed in the table, and SHALL NOT record a listing
error — a cancel is a caller decision, not a failure. Windowed queries after a
cancel SHALL return the retained rows. Cancelling an already-terminal session
(complete, failed, or cancelled) SHALL be a no-op rather than an error, so a
caller racing a completing enumeration cannot rewrite its outcome.

#### Scenario: Cancel keeps already-landed rows
- **WHEN** some batches have landed and the caller cancels the session
- **THEN** enumeration stops, the session reports the cancelled phase, and `query_window` still returns the landed rows

#### Scenario: Cancel records no listing error
- **WHEN** a session is cancelled by the caller
- **THEN** the session reports no listing error, so a consumer can distinguish a cancel from a provider failure

#### Scenario: Cancel before any batch lands
- **WHEN** a session that has produced no rows is cancelled
- **THEN** the session reports the cancelled phase with zero rows, rather than completing as an empty directory

#### Scenario: Cancelling a finished session does not rewrite its outcome
- **WHEN** an enumeration has already completed and the caller then cancels
- **THEN** the session still reports complete, and the cancel has no observable effect

### Requirement: The active view pins a parent entry for non-root directories
When the listed directory has a parent, the active view SHALL expose a parent
entry as view index 0, ahead of the sort, and SHALL keep it there regardless of
the active sort key or direction. The entry SHALL be produced by the view, not
stored in the columnar table: it SHALL hold no `EntryId`, SHALL NOT be created,
removed or reordered by watch patching, and SHALL survive a `Rescan` without
re-resolution. The active filter SHALL NOT remove it. `WindowResult::total`
SHALL count content entries only, excluding the parent entry, so a caller's item
count stays comparable to what the provider enumerated. Whether a directory has
a parent SHALL be answered through the provider abstraction, not by inspecting
the path string, so archive, network and virtual roots each answer for
themselves. Like every other row the table emits, the parent entry SHALL be
selection-neutral, and the session layer above SHALL remain authoritative for
cursor and selection decoration.

#### Scenario: Parent entry leads the view under any sort
- **WHEN** a non-root directory is listed and the sort key or direction is changed
- **THEN** the parent entry remains at view index 0 and the content entries reorder beneath it

#### Scenario: Root directories have no parent entry
- **WHEN** the listed directory is a root for its provider
- **THEN** the view contains content entries only and no parent entry

#### Scenario: The filter narrows content but never removes the way out
- **WHEN** a substring filter is applied that matches no content entry
- **THEN** the view still contains the parent entry at index 0 and reports a content total of zero

#### Scenario: Totals exclude the parent entry
- **WHEN** a non-root directory containing nine entries is listed
- **THEN** `WindowResult::total` reports nine and the window's rows include the parent entry in addition to them

#### Scenario: Watch patching and rescan leave it alone
- **WHEN** entries are added and removed via watch patches, and then a `Rescan` re-enumerates the directory
- **THEN** the parent entry is still present at view index 0 and no `EntryId` was allocated for it

### Requirement: Explicit refresh retains its visible cached listing
A same-folder explicit refresh using the same resolved provider instance and provider-relative path SHALL keep the previously successfully completed snapshot queryable while its replacement enumeration runs. The replacement snapshot SHALL publish only after a complete successful read, in the active directories-first view. Failed or cancelled replacement reads SHALL NOT publish a partial replacement or an empty success. Read state, cancellation, errors and deadline reporting SHALL remain observable through existing listing facts. Uncached navigation and refresh through a changed provider instance SHALL retain streaming partial results. A refresh before any successful complete snapshot SHALL remain an initial read rather than treating its partial rows as a completed cache.

#### Scenario: Folders arrive late in the replacement stream
- **WHEN** refreshing a known folder while the provider delays or returns file entries before its subfolders
- **THEN** the previously visible subfolders remain queryable throughout the replacement read and the completed snapshot reflects additions and removals without duplicate rows

#### Scenario: Replacement read fails or is cancelled
- **WHEN** a replacement enumeration fails, yields an incomplete read, or is cancelled
- **THEN** cached rows remain available and no partial replacement is published as a complete successful listing

#### Scenario: Watch traffic during refresh
- **WHEN** watch events arrive while a cached replacement read is pending
- **THEN** they are consumed after that snapshot settles so the replacement cannot overwrite an already-applied newer event

#### Scenario: Refresh before the first complete snapshot
- **WHEN** a refresh interrupts an initial read that has not successfully completed
- **THEN** the new enumeration reports initial-read progress and does not advertise its predecessor's partial rows as a completed cache

### Requirement: Arrival identity enrichment is bounded and off-lock
Operation cursor reconciliation MAY request identity for one listed arrival. Such requests SHALL run provider I/O outside listing and workspace locks, retain at most 16 probe slots per listing, and deduplicate pending probes for the same epoch, slot stamp and generation. A result SHALL bind only while all three still match. An unsupported observation SHALL fail closed, and ordinary panel reads SHALL NOT probe unrelated entries.

#### Scenario: A probe finishes after a listing change
- **WHEN** identity observation completes after its slot, enumeration epoch or listing generation changed
- **THEN** it cannot attach identity evidence to the stale observation's replacement

### Requirement: The listing table keeps entry attributes from enumeration
The listing table SHALL store each entry's tri-state attribute flags (read-only, system, executable) in a packed column next to its existing flags. It SHALL take them from enumeration and watch metadata, and SHALL replace them when an entry is re-statted or re-inserted. Keeping attributes MUST NOT add provider calls. Sort, filter and hidden-entry visibility SHALL NOT read them. Window decoration MAY read them for the rows it returns.

#### Scenario: Attributes survive into the window decoration without extra calls
- **WHEN** a FakeVfs directory with declared attributes is enumerated and a window is requested
- **THEN** the decoration step sees each entry's declared attributes, and the FakeVfs call log shows only the enumeration's own calls

#### Scenario: A watch patch refreshes attributes
- **WHEN** a scripted watch event modifies an entry whose fixture attributes changed from writable to read-only
- **THEN** the next window's decoration sees the entry as read-only

### Requirement: Chunked pumping and adaptive merge batching
`ListingSession` MUST forward provider entries from its pump thread in chunks rather than one channel send per entry, and MUST grow its view-merge batch target adaptively after the first fast-paint batch (up to 65,536 entries) so large directories perform O(log N) view merges instead of O(N / 1024) linear splices while preserving immediate first-batch publication and trickle/deadline bounds.

#### Scenario: Large directory lands in O(log N) adaptive batches
- **WHEN** `ListingSession` enumerates a directory with tens of thousands of entries from a fast local provider
- **THEN** the first batch still lands promptly for immediate display
- **AND** subsequent batches double in size so total view merges remain O(log N) with identical sorted output
