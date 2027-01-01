# ci-reliability Specification

## Purpose
TBD - created by archiving change phase-0-bedrock. Update Purpose after archive.
## Requirements
### Requirement: No-panic Clippy policy on core crates
Workspace Clippy lints SHALL deny `unwrap_used`, `expect_used`, and `panic` for `quickthorn-core`, `quickthorn-vfs`, and `quickthorn-ops` (allowed under `#[cfg(test)]`).

#### Scenario: Unwrap fails clippy
- **WHEN** production code in `quickthorn-core` contains `unwrap()`
- **THEN** `cargo clippy -p quickthorn-core -- -D warnings` fails

### Requirement: Every push is checked on three systems
`.github/workflows/ci.yml` SHALL run for every push to `master` and every pull request, on `ubuntu-latest`, `windows-latest` and `macos-latest`: the frontend build and its tests, fmt check, clippy (`-D warnings`) and all Rust tests except the soak tests. Its parts SHALL be separate jobs, so one failing does not hide the others.

#### Scenario: A break on one system shows at once
- **WHEN** a push to `master` builds on Linux but not on macOS
- **THEN** the macOS job of that push fails and the other jobs still report

### Requirement: The slow checks run nightly and for every release tag
`.github/workflows/deep-checks.yml` SHALL run every night, for every `v*` tag and on request. It SHALL hold the coverage floors for crates with real logic, each system with its own floors, and the real-filesystem suites on all three systems, and on Linux the benchmark budgets and the real app in a window.

#### Scenario: A release tag gets the slow checks
- **WHEN** a `v*` tag is pushed
- **THEN** the deep checks run for that tag beside the release build

### Requirement: Executable product loop
The change MUST provide a Forge spine row naming `quickthorn-cli ls` as runtime owner and an `e2e.json` whose steps assert fixture row names on CLI output (would fail against a stubbed handler).

#### Scenario: forge e2e run green
- **WHEN** an operator runs `forge e2e run` after implementation
- **THEN** all e2e steps exit 0 and match their `expect` patterns

### Requirement: Benchmark budget gate in CI
CI SHALL run the listing benchmark suite (`quickthorn-cli bench --check`) as a hard gate with the §3 budgets scaled by `QUICKTHORN_BENCH_MULTIPLIER` (≈3 on shared runners); a scaled-budget violation fails the build like a failing test. Strict (multiplier 1) numbers SHALL be verified on reference hardware and the calibration recorded in `docs/benchmarks.md`.

#### Scenario: Regression fails CI
- **WHEN** a change makes 100k re-sort exceed budget × multiplier on the CI runner
- **THEN** the CI job fails naming the violated budget

#### Scenario: Calibration documented
- **WHEN** the change is complete
- **THEN** `docs/benchmarks.md` records reference-hardware results for enumerate/sort/filter and the CI multiplier in effect

### Requirement: Real-filesystem hostile matrix
CI SHALL run the hostile-filename and symlink fixture suites against real temp directories on Linux, Windows, and macOS runners.

#### Scenario: Matrix job green
- **WHEN** CI runs on all three OSes
- **THEN** the real-FS fixture tests execute (with per-OS applicability skips) and pass

### Requirement: Mutation-testing baseline
The change SHALL establish a `cargo-mutants` baseline for `quickthorn-core` and `quickthorn-vfs`: the run procedure documented, the baseline result (caught/missed/unviable counts) recorded, and surviving mutants triaged (test added or code removed, or an explicit documented deferral).

#### Scenario: Baseline recorded
- **WHEN** the change is complete
- **THEN** a committed document records the mutation run command, results, and triage outcome for each surviving mutant

### Requirement: Command registry snapshot gate enforces the keymap contract
CI SHALL enforce a committed snapshot of the command registry covering command ids, their argument schemas, and their default key bindings. A change to any of those MUST fail CI until the snapshot is deliberately updated in the same change. This makes the Total Commander compatibility contract mechanically enforced rather than prose, and a deliberate snapshot update is the point at which a keymap deviation must be documented.

#### Scenario: Removing a command fails CI
- **WHEN** a registered command id is removed without updating the snapshot
- **THEN** the snapshot test fails

#### Scenario: Changing a default binding fails CI
- **WHEN** a default key binding is changed without updating the snapshot
- **THEN** the snapshot test fails

#### Scenario: Deliberate update passes
- **WHEN** the registry changes and the snapshot is updated in the same change
- **THEN** CI passes

### Requirement: quickthorn-platform coverage floor applies to real code
The existing `quickthorn-platform` coverage floor SHALL be met by the drive-enumeration code introduced in this change, rather than by an error-variant display test alone.

#### Scenario: Coverage gate holds with new platform code
- **WHEN** coverage runs after drive enumeration lands in `quickthorn-platform`
- **THEN** the crate meets its configured coverage floor

### Requirement: The write conformance suite runs on every supported OS
CI SHALL execute the shared write-side conformance suite against every provider on Linux, Windows and macOS. Write semantics are where the platforms genuinely diverge — case-insensitivity, rename over an existing destination, reserved names, path length — so a suite that runs only on Linux would certify behaviour it never observed.

#### Scenario: A platform divergence fails CI
- **WHEN** a provider's behaviour differs from the contract on one OS
- **THEN** that OS's job fails, rather than the divergence surfacing later as data loss

#### Scenario: Both providers are covered on each OS
- **WHEN** the matrix runs
- **THEN** the suite executes against the in-memory provider and the real-filesystem provider on each OS

### Requirement: Hostile-name write coverage joins the real-filesystem matrix
The existing real-filesystem hostile-name job SHALL additionally exercise **creating** those names, not only listing them. Creation is the operation that reveals a name the platform silently normalises, refuses, or maps onto an existing entry.

#### Scenario: A name that cannot be created is a recorded expectation
- **WHEN** the hostile-name suite creates fixture names on an OS
- **THEN** each name either round-trips exactly or is refused in a way the fixture's per-OS applicability flags predict — never silently altered

### Requirement: Real-filesystem tests are confined and self-cleaning
Every test touching a real filesystem SHALL work inside a temporary directory and remove it afterwards. No test may write outside one, and none may depend on state left by another.

This change is the first to write to real filesystems at all; a test that escapes its temporary directory on a developer's machine is a far worse failure than a red build.

#### Scenario: No test writes outside its temporary directory
- **WHEN** the real-filesystem suite runs
- **THEN** every path it creates is beneath a temporary directory it owns, and that directory is gone afterwards

### Requirement: Archive parser fuzz smoke in CI
CI SHALL run a bounded fuzz smoke (or equivalent corpus replay) against the zip, tar, and 7z archive parsers so malformed inputs are exercised continuously. The job MUST fail if a fuzz target panics or hits a sanitizer-detectable crash on the checked-in corpus / short fuzz budget. A longer nightly fuzz run MAY exist but the PR (or main CI) gate MUST include at least the bounded smoke. Rar fuzz MAY be limited to feature-enabled jobs and MUST NOT be required on the default (no-`unrar`) CI matrix.

#### Scenario: Corpus replay or short fuzz is wired
- **WHEN** CI runs the archive fuzz smoke job
- **THEN** the zip, tar, and 7z targets execute against the in-repo corpus (or a documented short fuzz budget) without panic

#### Scenario: Panic on corpus fails the job
- **WHEN** a checked-in corpus input causes the parser target to panic
- **THEN** the CI job fails

### Requirement: Small-file transfer performance has a named budget
The existing CLI benchmark entry point SHALL provide a named small-file copy case with verified output and a documented throughput budget. Measurements SHALL identify workload, native host/reference, minimum, median and spread. Shared-host comparisons SHALL alternate old/new/reference runs in one session; unit tests SHALL assert work counts rather than elapsed time.

#### Scenario: The small-file budget is checked
- **WHEN** the named small-file case runs with budget checking
- **THEN** it verifies the copy result, reports throughput against the documented floor and fails when the floor is missed
