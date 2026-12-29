# soak-suite Specification

## Purpose
TBD - created by archiving change phase-7-soak-release-gate. Update Purpose after archive.
## Requirements
### Requirement: Soak command family with check semantics
`quickthorn-cli` SHALL provide a `soak` subcommand family behind the `dev-fixtures`
feature — `copy-tree`, `watch-storm`, `nav-leak`, `remote-transfer`, and `all` —
where each scenario run evaluates its budgets and, under `--check`, exits zero only
when every budget and assertion holds, listing every violated metric on failure.

#### Scenario: Green run exits zero
- **WHEN** `quickthorn-cli soak copy-tree --check` runs and all budgets hold
- **THEN** the process exits zero

#### Scenario: Violated budget names the metric
- **WHEN** a scenario's budget is violated under `--check`
- **THEN** the process exits non-zero and stderr names each violated metric with its measured value and budget

#### Scenario: All aggregates failures
- **WHEN** `quickthorn-cli soak all --check` runs and at least one scenario FAILs
- **THEN** the process exits non-zero after running the remaining scenarios, reporting per-scenario outcomes

### Requirement: Profiles select scale, not code
Every soak scenario SHALL accept `--profile smoke|full` selecting a parameter set
(entry counts, duration, iteration counts, cadence) while executing the identical
assertion and measurement code path. Smoke profiles SHALL complete in minutes on
commodity hardware; full profiles run at release-gate scale (1M-entry forest,
sustained storm, 10k navigations, hours-long transfer).

#### Scenario: Same assertions both profiles
- **WHEN** a scenario runs under smoke and under full
- **THEN** the set of evaluated assertions and metrics is identical, differing only in scale parameters recorded in the report

### Requirement: Budget multiplier for untrusted runners
Soak budgets SHALL scale by `QUICKTHORN_SOAK_MULTIPLIER` (default 1.0), mirroring the
bench gate's ADR-0008 discipline: strict numbers are calibrated on reference
hardware; CI and slower hosts run with an explicit multiplier rather than silently
loosened budgets.

#### Scenario: Multiplier applied and recorded
- **WHEN** `QUICKTHORN_SOAK_MULTIPLIER=3` is set for a run
- **THEN** budget comparisons use 3× the strict budget and the report records multiplier 3

### Requirement: FAIL and SKIPPED are distinct outcomes
Scenario outcomes SHALL be PASS, FAIL, or SKIPPED with distinct process exit codes.
SKIPPED SHALL be used only for unmet preconditions (insufficient disk space or
inodes for the requested scale; platform memory probe unavailable) — never for
assertion or budget violations. `soak all` SHALL exit non-zero on any FAIL and SHALL
list skipped scenarios prominently in its output and report. When a scenario
projects disk or inode need, that projection SHALL mean the peak concurrent
footprint the scenario will hold at once for the requested profile (after any
within-scenario teardown of completed phases), not the lifetime sum of every
scratch tree it creates.

#### Scenario: Disk guard skips rather than false-fails
- **WHEN** the target filesystem lacks twice the projected bytes or inode headroom for the requested profile
- **THEN** the scenario reports SKIPPED with the shortfall stated, using the skip exit code, and creates no partial tree

#### Scenario: Skip is not a pass
- **WHEN** `soak all` completes with one scenario SKIPPED and the rest PASS
- **THEN** the aggregate output states the skip explicitly and the report marks the scenario SKIPPED, not PASS

#### Scenario: Projection is peak concurrent usage
- **WHEN** a scenario tears down completed-phase fixtures before later phases
- **THEN** its preflight projection reflects the peak concurrent bytes/inodes across phases rather than summing footprints that never coexist

### Requirement: JSONL run report with provenance
Each scenario run SHALL append one JSON line to the path given by `--report`
containing at minimum: scenario id, profile, outcome, every measured metric with its
budget and the applied multiplier, and host provenance (hostname, OS, rustc
version, git commit). Numbers from non-reference hosts SHALL therefore always be
distinguishable from calibration evidence.

#### Scenario: Report line round-trips
- **WHEN** a scenario completes and `--report out.jsonl` was given
- **THEN** the appended line parses as JSON carrying scenario id, profile, outcome, metrics with budgets and multiplier, and host provenance

### Requirement: Guarded teardown
Soak fixtures SHALL be materialized under a scenario-owned temporary root removed by
a guard that runs even when the scenario panics or fails, with `--keep` opting out
for debugging.

#### Scenario: Panic does not strand the tree
- **WHEN** a scenario panics mid-run without `--keep`
- **THEN** the temporary root and its generated entries are removed

#### Scenario: Keep preserves the fixture
- **WHEN** a scenario runs with `--keep`
- **THEN** the generated tree remains on disk and its path is printed

