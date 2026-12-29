# developer-storage Specification

## Purpose
Protect free space on local drives by finding development data in place, coordinating participating jobs and safely reclaiming disposable output.

## Requirements

### Requirement: Protection needs explicit, scoped consent

Quickthorn SHALL let users select local drives, minimum free bytes per volume and monitored folders independently of managed locations. Monitoring SHALL grant no deletion rights. A single reviewed enable action SHALL show the scope, schedule and permanent consequences of each allowed category. Automation SHALL be off until confirmed. A missing or replaced drive SHALL suspend work for that volume.

#### Scenario: Enable without a destination
- **WHEN** a user approves a project directory and a free-space goal without any managed folders, shell profiles or agent integrations
- **THEN** Quickthorn can monitor and clean authorized disposable output there without changing file locations, tool configuration or environment variables

#### Scenario: Review only
- **WHEN** a user monitors a drive without authorizing automatic removal
- **THEN** no scheduled check deletes files even if the drive falls below the goal

#### Scenario: Drive letter reused
- **WHEN** a different device appears at an enrolled path
- **THEN** Quickthorn reports the mismatch and performs no cleanup on that device

### Requirement: Recovery responds to available space

Quickthorn SHALL evaluate each volume independently, account for outstanding commitments and react to a projected breach before the next check or an actual shortfall. Normal maintenance SHALL respect approved expirations and cache limits. Under pressure Quickthorn SHALL prioritize expired disposable output, then cold verified build intermediates, then authorized cache excess where a verified scoped tool operation exists. When no such operation is available, Quickthorn SHALL report the budget and manual action without deleting cache files. It SHALL stop at the recovery target or on exhaustion and report any remaining shortfall.

#### Scenario: Rapid consumption
- **WHEN** recent samples project that the next check will come too late
- **THEN** Quickthorn starts an early check for eligible data and warns if the reserve remains at risk

#### Scenario: No safe candidates
- **WHEN** only active or protected data remains on the constrained drive
- **THEN** Quickthorn reports the deficit and review options without touching protected data or cleaning an unrelated drive

### Requirement: Participating jobs share a reserve

Quickthorn SHALL coordinate concurrent supervised requests across processes by volume identity. It SHALL reserve estimated growth atomically before launch, hold a request that cannot fit after safe recovery and support retry or cancellation. It SHALL release reservations on failed launch, cancellation before launch or confirmed job exit. Uncertain owners SHALL remain visible until resolved. This feature SHALL work without shell injection and SHALL distinguish uncoordinated external writes.

#### Scenario: Two agents request the same space
- **WHEN** a drive has 23 GiB free, a 15 GiB reserve and two simultaneous 6 GiB requests with nothing safe to remove
- **THEN** only one job starts and the other reports a 4 GiB deficit
- **AND** retry checks current free space and commitments again before launching

#### Scenario: Several drives
- **WHEN** a job needs space on two drives and one lacks capacity
- **THEN** neither drive retains a partial reservation and the command has not started

#### Scenario: External writer
- **WHEN** an independent build consumes space without requesting it
- **THEN** Quickthorn remeasures the volume and reports pressure without claiming to have limited or stopped the build

### Requirement: Only proven disposable data qualifies

Quickthorn SHALL require an approved scope and category, independent evidence of producer and disposable contents, and verified inactivity. It SHALL check identity, path, volume, links, recent writes, locks, active processes, pending jobs, tool references, retention, pins, Git state and project exclusions before destructive work. A name, age, cache marker or dead process alone SHALL NOT authorize removal. Failed or unavailable checks SHALL block removal with reasons.

#### Scenario: Mixed Cargo output
- **WHEN** two build trees contain cold incremental units, an active compiler output, the running desktop, a configured CLI and an unknown file
- **THEN** only independently verified idle disposable units can be removed and the remaining files and their paths are preserved

#### Scenario: Unsafe replacement
- **WHEN** a candidate changes identity, gains a junction, receives a new write or becomes busy after preview
- **THEN** Quickthorn skips the affected unit, explains the change and never follows a link

#### Scenario: Valuable or unclassified data
- **WHEN** discovery finds source files, scratch, evidence, worktrees, installed dependencies, shared temp contents of unknown origin or virtual disks
- **THEN** none is automatically deleted and reviewable costs are shown separately

#### Scenario: Supported cache
- **WHEN** an authorized cache exceeds its approved budget
- **THEN** Quickthorn uses only a verified tool-specific operation confined to that cache or reports why manual maintenance is required

### Requirement: Permanent cleanup is bounded and auditable

Quickthorn SHALL execute only a current, authorized plan. Automatic removal requires saved consent and manual permanent removal requires confirmation. Quickthorn SHALL delete eligible data in place without relocation, links or quarantine, using bounded cancellable background work. It SHALL revalidate every batch, persist partial outcomes and distinguish estimated bytes, removed items and observed free-space change. An interruption SHALL NOT authorize replay on a replacement tree.

#### Scenario: Large tree and cancellation
- **WHEN** an approved disposable unit exceeds 200,000 entries and cleanup is cancelled between batches
- **THEN** unrelated commands remain available, completed work is reported and further deletion stops until a fresh eligibility check under current consent

#### Scenario: Space has not returned
- **WHEN** removal or another operation yields no increase in available bytes
- **THEN** Quickthorn does not count the estimated size as recovered space or admit a waiting job against it

### Requirement: Headless protection and reversibility

`quickthorn-cli managed protect` SHALL expose status, configuration, discovery, preview, manual cleanup, checks, repair, supervised execution and disablement with JSON results. Settings SHALL have shared descriptions, validation with fixes and side-effect-free dry runs. Disabling protection SHALL revoke permission for future batches without discarding running job accounting or changing existing routing.

#### Scenario: Agent previews a change
- **WHEN** an agent requests a JSON dry run of configuration, repair, disablement or cleanup
- **THEN** Quickthorn returns proposed effects and blocked reasons without altering settings, files, tasks, reservations or hooks

#### Scenario: Disable during cleanup
- **WHEN** the user disables protection during background work
- **THEN** no further batch starts and Quickthorn reports what already completed and cannot be undone

### Requirement: Detect installed tools without running them

Quickthorn SHALL offer local detection and refresh for Cargo, sccache, Go, Gradle, npm, pnpm, pip, uv, Jest, Vitest and Playwright. It SHALL distinguish installed tools from old data, declared dependencies, unavailable probes and unverified hints. It SHALL report stable IDs, names, local or project evidence, effective monitoring, routing and cleanup permissions, limitations and pending actions through the same core service in desktop, TUI and CLI. Detection SHALL be bounded and read-only without executing discovered files or scanning unapproved projects.

#### Scenario: Several versions and a stale cache
- **WHEN** two installed versions of npm, a project-local Jest installation and only an old pip cache are found
- **THEN** the detected list includes one npm choice and one Jest choice with their evidence
- **AND** the cache alone does not establish a pip installation

#### Scenario: Incomplete detection
- **WHEN** an installation directory becomes unreadable during refresh
- **THEN** Quickthorn reports incomplete detection, retains saved choices and offers a retry without changing paths or permissions

### Requirement: Monitor selected tools within approved boundaries

Quickthorn SHALL preselect every detected tool for monitoring in setup, let users choose any subset including none and persist exclusions per machine by stable tool ID. After enablement a newly detected tool SHALL be monitored automatically only within approved folders unless excluded. Detection or monitoring alone SHALL NOT expand folder scope, change a path or grant deletion. Additional routing or permanent cleanup rights SHALL require an explicit review of affected tools, categories and locations even when automation is already on.

#### Scenario: Newly installed tool
- **WHEN** a user with automatic Cargo cleanup installs Playwright after setup
- **THEN** Playwright appears selected for monitoring within approved folders and its data remains in place
- **AND** no new redirects, deletion rights or watched folders are added

#### Scenario: Exclusion survives rediscovery
- **WHEN** the user deselects npm, saves, restarts Quickthorn and reinstalls npm in another version
- **THEN** npm remains unchecked, tool-specific monitoring and new automatic actions for npm stop, and drive sampling continues
- **AND** existing redirects are identified with a separate option to restore them

#### Scenario: Shared output and stale approvals
- **WHEN** a candidate has ambiguous ownership or a tool is excluded between preview and execution
- **THEN** Quickthorn withholds tool-specific automatic removal, invalidates affected plans and rechecks authorization before the next batch
- **AND** matching an output name or an authorized category for another tool cannot override the exclusion

#### Scenario: Drive checks only
- **WHEN** no tools are detected or all are deselected
- **THEN** users can still monitor approved drives and receive shortfall warnings without enabling any tool integration

### Requirement: Manage tool choices headlessly

The CLI SHALL expose detection, effective choices, exclusions, monitored folders, protection exceptions, activity and proposed changes as JSON. Settings changes SHALL support side-effect-free dry runs and reject a stale review if tool eligibility, grants, scope, paths or settings changed. Changes SHALL preserve unrelated drives and independent consent.

#### Scenario: A reviewed tool changes
- **WHEN** a CLI preview proposes a redirect and the destination is replaced before confirmation
- **THEN** confirmation fails without applying the redirect and the caller receives a reason and a fresh review action
