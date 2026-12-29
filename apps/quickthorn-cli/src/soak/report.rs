//! JSONL soak report writer and host provenance.
//!
//! Spec ("JSONL run report with provenance"): each scenario run appends
//! one JSON line to `--report`'s path carrying scenario id, profile,
//! outcome, every measured metric with its budget and the applied
//! multiplier, and host provenance (hostname, OS, rustc version, git
//! commit) — so numbers from non-reference hosts are always
//! distinguishable from calibration evidence.

use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::CliError;

use super::{ScenarioMetric, ScenarioOutcome, SoakProfile};

/// `rustc -V`, baked in by `build.rs` at `QUICKTHORN_SOAK_RUSTC_VERSION`.
/// `option_env!` (not `env!`) so a build that ran without the script for
/// any reason still compiles, falling back to `"unknown"` — the same
/// fallback `build.rs` itself applies when `rustc` cannot be run, doubled
/// up here for defence in depth (see `build.rs`'s module docs).
fn built_rustc_version() -> &'static str {
    option_env!("QUICKTHORN_SOAK_RUSTC_VERSION").unwrap_or("unknown")
}

/// `git rev-parse --short HEAD`, baked in by `build.rs` at
/// `QUICKTHORN_SOAK_GIT_COMMIT`; `"unknown"` outside a git checkout (see
/// `built_rustc_version`'s doc comment for why `option_env!` here too).
fn built_git_commit() -> &'static str {
    option_env!("QUICKTHORN_SOAK_GIT_COMMIT").unwrap_or("unknown")
}

#[cfg(unix)]
fn hostname() -> String {
    // `libc` is already a unix-only dependency of this crate (the
    // `sftp-fixture` SIGUSR1 handler); `gethostname` is the minimal call
    // for this, no new dependency needed.
    let mut buf = vec![0u8; 256];
    // SAFETY: `buf` is a valid, `buf.len()`-sized byte buffer for the
    // duration of the call, matching `gethostname`'s contract.
    let ret = unsafe { libc::gethostname(buf.as_mut_ptr().cast::<libc::c_char>(), buf.len()) };
    if ret != 0 {
        return "unknown".to_owned();
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

#[cfg(windows)]
fn hostname() -> String {
    // Windows always sets `COMPUTERNAME` for every process — cheaper and
    // just as reliable as a `GetComputerNameExW` FFI call here, unlike
    // disk stats (`fixture.rs`) where no such env var exists.
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "unknown".to_owned())
}

#[cfg(not(any(unix, windows)))]
fn hostname() -> String {
    "unknown".to_owned()
}

/// Host/build provenance recorded on every report line, so a number can
/// always be traced back to the machine and build that produced it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostProvenance {
    pub hostname: String,
    pub os: String,
    pub rustc_version: String,
    pub git_commit: String,
}

impl HostProvenance {
    /// Capture the current process's host/build provenance.
    pub fn current() -> Self {
        Self {
            hostname: hostname(),
            os: std::env::consts::OS.to_owned(),
            rustc_version: built_rustc_version().to_owned(),
            git_commit: built_git_commit().to_owned(),
        }
    }
}

/// One measured metric as it appears in a report line: the raw
/// measurement and budget a [`super::Scenario`] returned, plus the
/// multiplier that was applied when judging it (spec: "each with name,
/// measured value, budget, applied multiplier").
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReportMetric {
    pub name: String,
    pub measured: f64,
    pub budget: f64,
    pub multiplier: f64,
    pub unit: String,
}

impl ReportMetric {
    fn from_scenario_metric(metric: &ScenarioMetric, multiplier: f64) -> Self {
        Self {
            name: metric.name.clone(),
            measured: metric.measured,
            budget: metric.budget,
            multiplier,
            unit: metric.unit.clone(),
        }
    }
}

/// One JSONL report line: everything the spec requires "at minimum", plus
/// the free-text `note` a [`super::ScenarioRun`] may attach (e.g.
/// `copy-tree`'s native-baseline tool name — spec: "the baseline tool and
/// ratio recorded in the report").
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReportRecord {
    pub scenario: String,
    pub profile: SoakProfile,
    pub outcome: ScenarioOutcome,
    pub metrics: Vec<ReportMetric>,
    pub note: Option<String>,
    pub provenance: HostProvenance,
}

impl ReportRecord {
    /// Build a report record from one scenario run's raw metrics, applying
    /// `multiplier` and capturing current host provenance.
    pub fn new(
        scenario: &str,
        profile: SoakProfile,
        outcome: ScenarioOutcome,
        metrics: &[ScenarioMetric],
        multiplier: f64,
        note: Option<&str>,
    ) -> Self {
        Self {
            scenario: scenario.to_owned(),
            profile,
            outcome,
            metrics: metrics
                .iter()
                .map(|m| ReportMetric::from_scenario_metric(m, multiplier))
                .collect(),
            note: note.map(str::to_owned),
            provenance: HostProvenance::current(),
        }
    }
}

/// Appends [`ReportRecord`]s to a `--report` path, one JSON object per
/// line.
pub struct ReportWriter;

impl ReportWriter {
    /// Serialize `record` and append it as one line to `path`, creating
    /// the file (and any missing parent... no — just the file) if it does
    /// not exist yet. Never truncates: repeated runs against the same
    /// `--report` path accumulate lines.
    pub fn append(path: &Path, record: &ReportRecord) -> Result<(), CliError> {
        let line = serde_json::to_string(record)
            .map_err(|e| CliError::Msg(format!("failed to serialize soak report line: {e}")))?;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        writeln!(file, "{line}")?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::MetricDirection;
    use super::*;

    fn sample_record(scenario: &str, outcome: ScenarioOutcome) -> ReportRecord {
        ReportRecord::new(
            scenario,
            SoakProfile::Smoke,
            outcome,
            &[
                ScenarioMetric {
                    name: "entries-copied".to_owned(),
                    measured: 1234.0,
                    budget: 1000.0,
                    unit: "count".to_owned(),
                    direction: MetricDirection::AtMost,
                },
                ScenarioMetric {
                    name: "elapsed".to_owned(),
                    measured: 42.5,
                    budget: 100.0,
                    unit: "ms".to_owned(),
                    direction: MetricDirection::AtMost,
                },
            ],
            3.0,
            Some("sample note"),
        )
    }

    /// Task 2.2: "Serde types + a schema round-trip unit test (serialize →
    /// parse → equal)". Every field must survive the trip, including the
    /// nested `metrics`/`provenance` — not just a subset, and not "close
    /// enough" (e.g. floats must compare bit-for-bit for these fixed
    /// literal values, which round-trip exactly through `f64`/JSON).
    #[test]
    fn report_record_round_trips_through_json() {
        let record = sample_record("copy-tree", ScenarioOutcome::Fail);
        let json = serde_json::to_string(&record).expect("serialize must succeed");
        let parsed: ReportRecord = serde_json::from_str(&json).expect("parse must succeed");
        assert_eq!(
            parsed, record,
            "round-tripped record must equal the original in every field"
        );
    }

    /// The round trip must actually distinguish outcomes — a discriminating
    /// fixture, not one where every candidate serializes the same way.
    #[test]
    fn report_record_round_trip_preserves_distinct_outcomes() {
        for outcome in [
            ScenarioOutcome::Pass,
            ScenarioOutcome::Fail,
            ScenarioOutcome::Skipped,
        ] {
            let record = sample_record("nav-leak", outcome);
            let json = serde_json::to_string(&record).expect("serialize must succeed");
            let parsed: ReportRecord = serde_json::from_str(&json).expect("parse must succeed");
            assert_eq!(parsed.outcome, outcome, "outcome must round-trip exactly");
        }
    }

    /// Task 2.2: "an append test (two runs → two lines, each independently
    /// parseable)". Uses two *different* records (different scenario ids)
    /// so a bug that overwrote line 1 with line 2's content, or duplicated
    /// one record twice, would be caught rather than hidden by identical
    /// fixtures.
    #[test]
    fn append_writes_one_independently_parseable_line_per_call() {
        let dir = tempfile::tempdir().expect("tempdir must succeed");
        let path = dir.path().join("report.jsonl");

        let first = sample_record("copy-tree", ScenarioOutcome::Pass);
        let second = sample_record("watch-storm", ScenarioOutcome::Skipped);

        ReportWriter::append(&path, &first).expect("first append must succeed");
        ReportWriter::append(&path, &second).expect("second append must succeed");

        let contents = std::fs::read_to_string(&path).expect("report file must be readable");
        let lines: Vec<&str> = contents.lines().collect();
        assert_eq!(
            lines.len(),
            2,
            "two appends must produce exactly two lines, got:\n{contents}"
        );

        let parsed_first: ReportRecord =
            serde_json::from_str(lines[0]).expect("line 1 must parse independently");
        let parsed_second: ReportRecord =
            serde_json::from_str(lines[1]).expect("line 2 must parse independently");

        assert_eq!(parsed_first, first, "line 1 must be the first record");
        assert_eq!(parsed_second, second, "line 2 must be the second record");
    }
}
