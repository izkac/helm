# managed-folders Specification

## Purpose
Let users choose which local folders Quickthorn manages, define how long each type of folder lives, and report every managed folder with its size, type, retention, pins and reasons, configurable without editing files.

## Requirements

### Requirement: Users enroll managed roots

Quickthorn SHALL manage only folders under roots the user has configured. Built-in defaults SHALL enroll no root. Each root SHALL have a stable id and a mode, `observe` or `allocate`. A root SHALL accept either a single kind, a chosen subset of kinds, or all kinds (`kinds = ["all"]` or omitted kind filter), organizing multi-kind allocate roots into per-kind subfolders (`tmp/`, `scratch/`, `cache/`, `evidence/`, `worktree/`). Roots SHALL NOT overlap and SHALL NOT be a volume root. A root id without a path on the current machine SHALL be dormant.

#### Scenario: Nothing is managed by default

- **WHEN** Quickthorn runs with no managed-folders configuration
- **THEN** the report lists no roots and no folders

#### Scenario: Unified root holds all types

- **WHEN** the user adds a managed root configured for all types (`--all-kinds`) in `allocate` mode
- **THEN** the root accepts every built-in and custom kind under its per-kind subfolders, and unset `sessions.root`, `sessions.caches`, and `sessions.scratch` automatically default to that root

#### Scenario: Root scoped to selected types

- **WHEN** the user configures a root with `kinds = ["tmp", "cache"]`
- **THEN** the root accepts `tmp` and `cache` allocations and refuses allocating unrelated kinds into it

#### Scenario: Overlapping roots

- **WHEN** one configured root lies inside another
- **THEN** the configuration is rejected with a message naming both roots, and nothing is reported

#### Scenario: Dormant root

- **WHEN** `managed.toml` names a root that `managed.local.toml` does not map on this machine
- **THEN** the report shows the root as dormant and the configuration is otherwise used

#### Scenario: Mapped folder deleted later

- **WHEN** `managed.local.toml` maps a root to a folder that no longer exists
- **THEN** the root is dormant, the configuration is otherwise used, and the root can still be removed

### Requirement: Kinds define lifetimes

Quickthorn SHALL provide the kinds `tmp`, `scratch`, `worktree`, `evidence` and `cache` with default retention, and SHALL accept user-defined kinds. The `cache` kind SHALL have no age-based expiry.

#### Scenario: Custom kind

- **WHEN** the user defines a kind `bench` with 3 days retention and creates a folder of that kind
- **THEN** the report shows the folder with a retention ending 3 days after creation

### Requirement: Configuration fails fast

Managed-folders configuration files SHALL carry a version, and Quickthorn SHALL reject unknown keys and malformed input before any report or action, naming the file and the problem.

#### Scenario: Unknown key

- **WHEN** `managed.toml` contains an unknown key
- **THEN** Quickthorn reports the file and key and performs no managed-folders work

### Requirement: Report explains every folder

Quickthorn SHALL report every direct child of each active root with its size or pending size, kind, age, retention, producer, pin state and the reasons for its state. The report SHALL be available as JSON through `quickthorn-cli` and SHALL NOT modify anything.

#### Scenario: Size still pending

- **WHEN** a folder's size scan has not finished
- **THEN** the report shows its size as pending, not as zero

### Requirement: Folders are created with a lease

`quickthorn-cli managed new` SHALL create a folder in an allocate root, write its lease and print its absolute path.

#### Scenario: New scratch folder

- **WHEN** the user runs `managed new scratch --why "parser repro"`
- **THEN** a new folder exists in the allocate root with a lease of kind `scratch` and that reason, and its path is printed

### Requirement: Pins and adoption are explicit

The user SHALL be able to pin and unpin a managed folder. Existing folders SHALL receive a lease only through an explicit adopt with a chosen kind; Quickthorn SHALL NOT assign retention to a folder without a lease.

#### Scenario: Folder without a lease

- **WHEN** a root contains a folder with no lease
- **THEN** the report shows it as unclassified with no retention

#### Scenario: Pin

- **WHEN** the user pins a folder
- **THEN** the report shows it pinned with no retention end

### Requirement: Configuration is changeable without editing files

`quickthorn-cli managed config` SHALL show, validate and change managed-folders configuration, including adding and removing roots and kinds and setting values. Every command SHALL support `--json`. Every write SHALL support `--dry-run`, which prints the exact change and writes nothing. A write SHALL apply only if the resulting configuration passes the loaders' validation; otherwise files SHALL stay unchanged.

#### Scenario: Dry run

- **WHEN** an agent runs `managed config add-root scratch --path <dir> --mode allocate --dry-run --json`
- **THEN** the output shows the entries that would be added to `managed.toml` and `managed.local.toml`, and neither file changes

#### Scenario: Rejected value

- **WHEN** `managed config add-root` names a folder inside an existing root
- **THEN** the command fails with a message naming both roots and a fix, and no file changes

### Requirement: Every setting describes itself

Quickthorn SHALL keep one description record per managed-folders setting with a plain-language label, a one-sentence description, allowed values, the default and any risk note. `quickthorn-cli managed describe --json` SHALL return all records, and frontends SHALL use the same records for labels and help text.

#### Scenario: Agent reads a setting

- **WHEN** an agent runs `managed describe --json`
- **THEN** every setting appears with a label, description, allowed values and default

### Requirement: Per-type retention and opt-in auto-pruning rules

Users SHALL be able to configure lifetime retention and opt-in two-stage automatic pruning (`auto_quarantine`, `auto_purge`) either per kind or per root, with per-root settings overriding kind defaults only within the configured policy ceiling. This retention-based pruning SHALL remain off by default, SHALL always pass through Quarantine before permanent deletion, and SHALL never bypass pins, active sessions, open-file checks, dirty Git worktree checks, or `policy.never_touch`. Developer Storage SHALL require independent authorization and proof of disposable data for direct removal. It SHALL NOT reinterpret a legacy plan, shorten retention, purge quarantine or assign an expiry to an unleased folder.

#### Scenario: Per-type auto-quarantine applies to expired caches

- **WHEN** a user enables `auto_quarantine` for kind `tmp` (1 day) and a scheduled check runs after a closed `tmp` folder expires
- **THEN** Quickthorn moves the expired folder into Quarantine and records it for the startup notice without deleting it permanently

#### Scenario: Pinned or active folder is never auto-pruned

- **WHEN** `auto_quarantine` and `auto_purge` are enabled on a root or kind and a folder is pinned or belongs to an open session
- **THEN** Quickthorn skips the folder and reports the protection reason

#### Scenario: Upgrade with old settings

- **WHEN** an existing user has automatic purge enabled without the prerequisites for effective cleanup
- **THEN** Quickthorn reports the missing prerequisites without authorizing direct deletion or changing legacy settings

### Requirement: Remove missing managed locations together

Quickthorn SHALL offer a dry run and one confirmed configuration edit to forget missing locations without modifying folder contents. The desktop SHALL list the affected paths before confirmation. The write SHALL recheck the reviewed identifiers and paths under the settings writer lock and reject a changed set.

#### Scenario: Missing temporary folders

- **WHEN** a user confirms removal of multiple missing folders with accessible parents
- **THEN** Quickthorn removes their saved roots and local mappings together and preserves existing folders

#### Scenario: Unavailable or protected paths

- **WHEN** a location has no mapping, an unavailable parent or a reference from session settings
- **THEN** Quickthorn excludes it from bulk removal

#### Scenario: A folder returns

- **WHEN** a reviewed folder exists again before confirmation
- **THEN** Quickthorn rejects the outdated review without writing
