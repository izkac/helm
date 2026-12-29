# managed-folders-intake Specification

## Purpose
Let users run a bounded discovery scan over chosen folders or drives to find existing build outputs, tool caches, test artifacts, worktrees, and scratch directories, review their sizes and proposed actions, and relocate confirmed folders into a managed root through Quickthorn's undoable Operations queue.

## Requirements

### Requirement: Bounded discovery scan finds candidate folders

Quickthorn SHALL provide an on-demand, cancellable scan over user-selected local folders that identifies candidate directories matching configured tool profiles or known temporary/cache/artifact patterns without modifying any files. Each candidate SHALL report its path, detected kind, matching tool (if any), measured or pending logical size, and recommended action (`move`, `move_and_link`, or `watch_in_place`).

#### Scenario: Scan finds build outputs and test artifacts

- **WHEN** the user runs `quickthorn-cli managed scan <workspace-dir> --json` on a directory containing a Rust `target/` folder and a `playwright-report/` folder
- **THEN** the scan returns both candidates with their sizes, detected kinds (`cache` and `evidence`), and proposed actions without changing any file on disk

#### Scenario: Scan skips already managed roots and protected patterns

- **WHEN** a scan root contains an already configured managed root or a folder matching `policy.never_touch`
- **THEN** the scan skips those subtrees and never proposes moving them

#### Scenario: Scan is bounded and cancellable

- **WHEN** the user scans a large directory tree and cancels mid-walk
- **THEN** the scan stops promptly, returns partial findings marked incomplete, and never authorizes an automatic move

### Requirement: Confirmed intake executes as undoable queue jobs

Quickthorn SHALL relocate or adopt only the specific candidates the user confirms from a reviewed scan plan. Confirmed `move` and `move_and_link` actions SHALL run through Quickthorn's shared Operations queue (`quickthorn-ops`), write a valid `.quickthorn-lease.json` into each relocated folder, and support global Undo (`file.undo`). `move_and_link` SHALL leave a directory junction (Windows) or symlink (POSIX) at the original path when the tool expects the original location and no active redirect replaces it.

#### Scenario: Move and undo a discovered artifact folder

- **WHEN** the user confirms moving a discovered `playwright-report/` folder into their managed root
- **THEN** Quickthorn queues a move job, places the folder under the managed root's `evidence/` subfolder with a valid lease, and running Undo restores the folder to its original path and removes the lease

#### Scenario: Move with link keeps builds working

- **WHEN** the user confirms `move_and_link` on a repo's `target/` folder when no `CARGO_TARGET_DIR` redirect is active
- **THEN** Quickthorn moves the folder into the managed root's `cache/` subfolder, creates a directory junction or symlink at the original `target/` path, and refuses if files are open or locked

#### Scenario: Watch in place adopts without moving

- **WHEN** the user confirms `watch_in_place` for a candidate folder
- **THEN** Quickthorn leaves the folder at its original path and records an explicit observation entry without moving or deleting files

### Requirement: Discover existing output without relocation

Developer Storage SHALL inspect approved locations in place, including existing per-worktree build trees inside managed cache buckets. It SHALL identify Cargo output, sccache, npm, pnpm, pip and uv caches, temporary and test output, dependency installations and worktrees. It SHALL distinguish actual paths from configured routing and report unsupported or inaccessible areas. It SHALL NOT move, link, adopt or modify discovered files. Explicit legacy Scan & Move remains separate.

#### Scenario: Profile-free shell
- **WHEN** Cargo writes to the checkout while a second output tree exists under a configured cache
- **THEN** both appear independently without a proposed relocation, even if a Cargo profile is enabled

#### Scenario: Additional storage
- **WHEN** a selected location contains installed dependencies or known Docker or WSL storage
- **THEN** Quickthorn shows review-only entries and any available size without entering a virtual filesystem or executing a prune

### Requirement: Incomplete totals stay visible

Both intake and protection scans SHALL distinguish known logical bytes, pending items, incomplete coverage and estimated recoverable bytes. A partial sum SHALL be labelled as partial in text, JSON and both frontends. Bounded scans SHALL support cancellation and continued measurement without double counting aliases or nested results.

#### Scenario: One large candidate
- **WHEN** the only candidate exceeds 25,000 entries and its size is pending
- **THEN** the total is reported as unknown rather than a completed zero-byte scan and continued measurement can resolve it

#### Scenario: Mixed sizes
- **WHEN** a measured folder has a hard-linked alias and a separate folder is pending
- **THEN** Quickthorn exposes the pending count and does not promise duplicate recoverable bytes

### Requirement: Resume bounded inventory across runs

Developer Storage SHALL persist inventory progress locally across worker exits and restarts, bounded across discovery, nested sizing and verification. It SHALL advance fairly across approved folders, continue large directories and revisit changed or stale areas without repeating a full discovery on each check. It SHALL distinguish known bytes, pending work, stale results and inaccessible paths. It SHALL reject obsolete checkpoints on changed scope or identity, recover safely from corrupt state and avoid double counting. Saved inventory SHALL NOT authorize removal.

#### Scenario: Large tree and small sibling
- **WHEN** the first root exceeds 500,000 entries, one directory exceeds a slice and a second root has one candidate
- **THEN** successive bounded checks advance beyond the first slice and visit the second root before finishing the first
- **AND** after restart a stable tree converges without recounting aliases or reporting pending bytes as zero

#### Scenario: Busy or unreachable subtree
- **WHEN** one subtree changes repeatedly or stays inaccessible while others are stable
- **THEN** Quickthorn shows affected paths and reasons, limits retries and continues work elsewhere
- **AND** subsequent healthy checks reuse current results without a full walk

#### Scenario: Removed scope and replaced candidate
- **WHEN** a folder is removed from monitoring or a candidate is replaced between inventory and recovery
- **THEN** Quickthorn drops obsolete work and requires fresh scope, identity and eligibility checks before deletion

#### Scenario: Recovery from a damaged inventory
- **WHEN** saved progress is unreadable or cancellation interrupts a slice
- **THEN** Quickthorn resumes from valid state or rebuilds affected inventory in bounded steps without losing settings, replaying deletion or blocking drive checks
