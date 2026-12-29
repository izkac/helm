//! `quickthorn-cli bench --newest-file` (favorite-places task 8.2): a MEASUREMENT of
//! the `newest-file` landing's one pass over a large settled listing, against
//! the 30 ms target. It is not a P1 gate: it never fails the process on a slow
//! number and is not part of `bench --check`'s three budgeted metrics.
//!
//! These tests assert work (view rows compared, the right file chosen), never
//! wall-clock, per AGENTS.md "Assert work, not wall-clock".
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::process::Command;

fn bench_newest_file(entries: usize, iterations: usize) -> (String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args([
            "bench",
            "--newest-file",
            "--entries",
            &entries.to_string(),
            "--iterations",
            &iterations.to_string(),
        ])
        .output()
        .expect("quickthorn-cli binary must spawn and run to completion");
    assert!(
        output.status.success(),
        "bench --newest-file must exit 0, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn field<'a>(line: &'a str, key: &str) -> &'a str {
    let marker = format!("{key}=");
    let start = line
        .find(&marker)
        .unwrap_or_else(|| panic!("missing `{key}=` in:\n{line}"))
        + marker.len();
    line[start..]
        .split_whitespace()
        .next()
        .unwrap_or_else(|| panic!("empty `{key}=` in:\n{line}"))
}

#[test]
fn newest_file_scenario_reports_one_pass_over_every_view_row_and_the_right_file() {
    let (stdout, _) = bench_newest_file(600, 5);
    let line = stdout
        .lines()
        .find(|l| l.starts_with("newest-file: "))
        .unwrap_or_else(|| panic!("missing `newest-file` report line, got:\n{stdout}"));

    // One pass compares every view row exactly once per iteration.
    assert_eq!(field(line, "entries"), "600");
    assert_eq!(field(line, "visited"), "600", "{line}");
    assert_eq!(field(line, "iterations"), "5", "{line}");
    // The scenario verified the chosen file against an independently computed
    // newest eligible file (folders and mtime-less entries are decoys).
    assert_eq!(field(line, "chosen"), "ok", "{line}");
    for key in ["min", "median", "p95"] {
        field(line, key)
            .parse::<f64>()
            .unwrap_or_else(|_| panic!("`{key}` must be numeric ms in:\n{line}"));
    }
    // Target is stated, and the scenario is explicitly not a gate.
    assert_eq!(field(line, "target"), "30.000", "{line}");
    assert!(line.contains("not a gate"), "{line}");
}

#[test]
fn newest_file_scenario_does_not_join_the_budgeted_gate_metrics() {
    let output = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args(["bench", "--entries", "300"])
        .output()
        .expect("quickthorn-cli binary must spawn and run to completion");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("newest-file"),
        "plain bench must keep its three P1 metrics only, got:\n{stdout}"
    );
}
