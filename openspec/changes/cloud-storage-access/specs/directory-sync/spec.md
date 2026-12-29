## MODIFIED Requirements

### Requirement: Recursive sync compare is read-only, bounded, and truthful about equality
Quickthorn SHALL expose `sync.start` to recursively compare left and right pane roots (with optional `subdirs`, `by_content`, `ignore_date`, `asymmetric`, `timestamp_tolerance_secs`, and wildcard `filter` options). The scan MUST run off the listing path, support cancellation, and expose results via bounded window queries (`Query::SyncWindow`). Every compared relative path SHALL be classified explicitly as `LeftOnly`, `RightOnly`, `LeftNewer`, `RightNewer`, `MetadataDiffers`, `ContentDiffers`, `EqualContent`, `EqualMetadata`, `TypeConflict`, or `Unreadable`. Metadata-only equality MUST be distinguished from content-verified equality. With `by_content = true`, a pair where either side is online-only MUST NOT be read. It SHALL be classified by metadata alone (`EqualMetadata`, `MetadataDiffers`, `LeftNewer` or `RightNewer`), carry the reason `content_skipped_online_only`, and count as incomplete content coverage. Timestamp comparison SHALL use the larger of `timestamp_tolerance_secs` and the coarser modification-time precision that either side's provider declares.

#### Scenario: Metadata compare distinguishes equal metadata from content verification
- **WHEN** `sync.start` runs with `by_content = false` on two files with identical size and mtime
- **THEN** the entry is classified as `EqualMetadata`, not `EqualContent`

#### Scenario: Content compare detects same-size same-mtime divergence
- **WHEN** `sync.start` runs with `by_content = true` on two files with identical size and mtime but different bytes
- **THEN** the entry is classified as `ContentDiffers`

#### Scenario: Unreadable subdirectory is surfaced explicitly
- **WHEN** the right root contains an unreadable directory during `sync.start`
- **THEN** that subtree is recorded as `Unreadable` and the scan completes truthfully without silently omitting it

#### Scenario: Online-only side is not downloaded for content compare
- **WHEN** `sync.start` runs with `by_content = true` and the left copy of a pair is online-only with the same size and mtime as the right copy
- **THEN** the entry is classified as `EqualMetadata` with reason `content_skipped_online_only`, never `EqualContent`, and no read is made on either side

#### Scenario: Coarse provider precision is honoured
- **WHEN** one side's provider declares a modification-time precision of 2 seconds and the two copies differ by 1 second with a zero user tolerance
- **THEN** the pair is not classified as newer on either side
