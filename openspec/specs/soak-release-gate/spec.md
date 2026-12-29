# soak-release-gate Specification

## Purpose
TBD - created by archiving change phase-7-soak-release-gate. Update Purpose after archive.

## Requirements

### Requirement: Nightly soak workflow is committed and dispatchable
The repository SHALL carry a soak workflow with both a nightly cron schedule and a
manual dispatch trigger, running `soak all --profile smoke --check` on both a Linux and a Windows runner
and uploading each run's JSONL report as a build artifact. While repository CI remains disabled, the
workflow SHALL remain dispatchable and carry the same explicit re-enable convention
the main CI workflow uses, so promotion to a scheduled gate is a trigger change, not
new work.

#### Scenario: Dispatch runs the smoke suite
- **WHEN** the soak workflow is manually dispatched
- **THEN** it runs `soak all --profile smoke --check` and uploads the run's JSONL report artifact

#### Scenario: Both platforms are gated
- **WHEN** the nightly soak workflow runs
- **THEN** the smoke suite runs on a Linux runner and on a Windows runner, each uploads its own JSONL report, and a failing gate on either platform fails the workflow

### Requirement: Release rule consumes the soak exit code
`docs/soak.md` SHALL record the release rule: a release tag requires a green
`quickthorn-cli soak all --profile full --check` run on reference hardware, evidenced by
its JSONL report recorded in that document's calibration section. The rule SHALL be
stated as a **human process gate** before cutting the tag. Packaging / release
CI (`release.yml`) SHALL NOT be required to re-run or mechanically enforce
full-profile soak (runners lack reference-hardware disk and time); the packaging
workflow MAY remind operators of the prerequisite in Release notes without
failing builds for missing soak evidence. A future optional mechanical check
(e.g. verifying a recorded calibration entry) remains allowed but is not
required by this capability.

#### Scenario: Calibration entry backs the rule
- **WHEN** the full-profile suite runs green on reference hardware
- **THEN** `docs/soak.md` gains a dated calibration entry with the report's metrics and host provenance

#### Scenario: Packaging CI does not substitute for soak
- **WHEN** an operator reads the release rule in `docs/soak.md`
- **THEN** the text makes clear that GitHub Actions packaging builds do not
  replace the full-profile soak requirement on reference hardware

### Requirement: Soak documentation mirrors the benchmark record
`docs/soak.md` SHALL document each scenario's budgets and their §3/§8.2 anchors, the
multiplier discipline, the smoke/full parameter sets, and how to run the suite —
serving the same calibration-record role `docs/benchmarks.md` serves for the bench
gate.

#### Scenario: Budgets are traceable to architecture
- **WHEN** a reader checks a soak budget in `docs/soak.md`
- **THEN** the entry names the architecture budget or taxonomy row it derives from and the profile parameters it is measured under
