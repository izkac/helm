# directory-sync Specification

## Purpose
Provides staged recursive directory comparison and explicitly previewed synchronization (`sync.start`, `sync.apply`) backed by bounded windows and queued `quickthorn-ops` jobs.

## Requirements

### Requirement: Recursive sync compare is read-only, bounded, and truthful about equality
Quickthorn SHALL expose `sync.start` to recursively compare left and right pane roots (with optional `subdirs`, `by_content`, `ignore_date`, `asymmetric`, `timestamp_tolerance_secs`, and wildcard `filter` options). The scan MUST run off the listing path, support cancellation, and expose results via bounded window queries (`Query::SyncWindow`). Every compared relative path SHALL be classified explicitly as `LeftOnly`, `RightOnly`, `LeftNewer`, `RightNewer`, `MetadataDiffers`, `ContentDiffers`, `EqualContent`, `EqualMetadata`, `TypeConflict`, or `Unreadable`. Metadata-only equality MUST be distinguished from content-verified equality.

#### Scenario: Metadata compare distinguishes equal metadata from content verification
- **WHEN** `sync.start` runs with `by_content = false` on two files with identical size and mtime
- **THEN** the entry is classified as `EqualMetadata`, not `EqualContent`

#### Scenario: Content compare detects same-size same-mtime divergence
- **WHEN** `sync.start` runs with `by_content = true` on two files with identical size and mtime but different bytes
- **THEN** the entry is classified as `ContentDiffers`

#### Scenario: Unreadable subdirectory is surfaced explicitly
- **WHEN** the right root contains an unreadable directory during `sync.start`
- **THEN** that subtree is recorded as `Unreadable` and the scan completes truthfully without silently omitting it

#### Scenario: Online-only files are not downloaded to be compared
- **WHEN** `sync.start` runs with `by_content = true` and one side of a file is kept online only by a cloud service
- **THEN** the entry is classified as `Unreadable` with that reason and the file is not opened, while a comparison by metadata classifies it as usual

### Requirement: Sync apply requires an explicit reviewed preview and never deletes after partial scans
Before any file mutation, Quickthorn SHALL compute a `SyncPlanPreview` containing exact copy, overwrite, delete, and unreadable-skip counts, known byte totals, and a `plan_digest`. `sync.apply` MUST require that `plan_digest` and execute every approved copy or deletion through ordinary `quickthorn-ops` jobs honoring `ConflictPolicy` and cancellation. If the comparison scan was cancelled, truncated, or encountered unreadable entries on the source side, asymmetric deletions MUST be refused for affected paths.

#### Scenario: Approved sync plan executes through the operation engine
- **WHEN** `sync.apply` is invoked with the current `plan_digest` after reviewing a clean compare
- **THEN** only the approved copy/delete actions are submitted as ordinary queued engine jobs and unselected/skipped differences remain untouched

#### Scenario: Partial or errored scan blocks asymmetric deletions
- **WHEN** an asymmetric sync compare encountered an unreadable source directory or was cancelled early and the user attempts `sync.apply` with right-side deletions enabled
- **THEN** Quickthorn refuses to delete unmatched right-side items in affected paths and reports the safety reason

### Requirement: Desktop compares directory entries side by side
The desktop SHALL align left and right observations by relative path, show the kind, available size and modified time, and place the proposed action and classification between them. The view SHALL identify each root and scan count, distinguish missing from unreadable entries, clarify the scope of result filters and keep full-plan approval separate from row edits.

#### Scenario: Review and change a direction
- **WHEN** a user inspects an entry and chooses a different valid direction or Skip
- **THEN** the desktop sends the override for that path, warns when replacing a newer file and requires a fresh preview before applying

#### Scenario: Compare a partial tree
- **WHEN** either side reaches the scan limit
- **THEN** the desktop explains that the comparison is incomplete, suggests narrowing the scan and prevents editing or applying the partial result

#### Scenario: Review the whole plan
- **WHEN** the user previews changes while inspecting a subset
- **THEN** the desktop identifies the totals as covering the full plan and distinguishes overwrites, Trash and permanent deletion before approval

### Requirement: Large comparisons and continuous result navigation
Default directory scans SHALL continue beyond 125,000 entries per side. Explicit positive entry limits and existing safety bounds SHALL still prevent unsafe application of partial observations. Core SHALL provide bounded random access over all results, differences or issues with counts independent of the requested offset. Desktop sync SHALL use continuous virtual scrolling with bounded rows.

#### Scenario: Scan beyond the former cutoff
- **WHEN** a readable flat folder has 125,001 entries and no explicit limit
- **THEN** the scan completes and the last result is addressable

#### Scenario: Inspect sparse results
- **WHEN** a user filters to differences or issues
- **THEN** the filtered results span the full scan, the offset addresses matching rows, and preview still covers all proposed operations

#### Scenario: Scroll a large result
- **WHEN** the user scrolls or jumps to the end of the desktop sync list
- **THEN** Quickthorn renders a bounded window including the last entry without page controls or stale responses replacing the current window

### Requirement: Show progress while preparing a synchronization plan
Quickthorn SHALL expose proposed counts and the number of verified actions once the plan is enumerated. The desktop SHALL distinguish read-only preparation from execution, keep the requested review pending across view-only navigation, and offer approval only after successful verification.

#### Scenario: Browse while a file is being checked
- **WHEN** a user requests a preview and selects a row or changes the results filter while verification is running
- **THEN** the desktop shows progress for the whole plan and presents the completed review without requiring another preview request

#### Scenario: Stop a preview
- **WHEN** verification is cancelled before completion
- **THEN** no approval receipt is issued and the user can request another preview
