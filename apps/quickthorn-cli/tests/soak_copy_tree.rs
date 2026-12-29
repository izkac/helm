//! Integration tests for `soak copy-tree` (Forge group 3 of
//! `phase-7-soak-release-gate`): the first real soak scenario, exercised
//! through the built binary exactly like `tests/soak_harness.rs` does for
//! the harness itself.
//!
//! Every test here drives the REAL scenario — real forest generation, a
//! real native `cp` baseline copy, and a real copy through the operation
//! queue (`crate::run_copy`, the same function `quickthorn-cli copy` uses) — at
//! a hidden, test-only "micro" entry count (`QUICKTHORN_SOAK_COPY_TREE_MICRO_
//! ENTRIES`) so this runs in seconds instead of at smoke/full scale. No
//! test here ever passes `--profile full`, or drives `--profile smoke`'s
//! real 100,000-entry scale — see `src/soak/copy_tree.rs`'s module doc
//! comment for why the hidden env knob exists instead of a CLI flag.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::process::{Command, Output};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

/// A handful of entries — enough for `verify_copy`'s minimum sample size
/// (10) to come from real, distinct generated files rather than "every
/// file", while completing in a fraction of a second.
const MICRO_ENTRIES: &str = "300";

/// At `MICRO_ENTRIES` scale, the operation queue's fixed per-invocation
/// overhead (opening a workspace pair, an engine, a journal, then polling
/// the event stream to settle) dwarfs the few hundred KB of actual bytes
/// moved — nothing like the real smoke/full-scale ratio the budget is
/// calibrated for. This is a `QUICKTHORN_SOAK_MULTIPLIER` value doing exactly
/// its documented job (spec: "CI and slower hosts run with an explicit
/// multiplier rather than silently loosened budgets"): a micro-scale
/// integration run is even further from reference hardware than a slow CI
/// box, and setting it explicitly here — rather than quietly special-
/// casing the scenario's own outcome logic when a test-only entry count is
/// in play — keeps the loosening visible and auditable in each test that
/// needs it, exactly like a real loosened-budget CI run's env would be.
/// Tests that want to observe the ratio metric's *own* verdict (the
/// unachievable-budget test below) do not set this.
const LOOSENED_MULTIPLIER: &str = "1000";

const EXIT_PASS: i32 = 0;
const EXIT_FAIL: i32 = 1;

fn exit_code(output: &Output) -> i32 {
    output
        .status
        .code()
        .unwrap_or_else(|| panic!("process must exit with a code, not a signal"))
}

// -- (c) happy micro run: PASS, JSONL line names the native tool --

#[test]
fn micro_copy_tree_passes_and_report_names_the_native_baseline_tool() {
    let dir = tempfile::tempdir().expect("tempdir must succeed");
    let report_path = dir.path().join("report.jsonl");

    let output = quickthorn_cli()
        .args([
            "soak",
            "copy-tree",
            "--check",
            "--report",
            report_path.to_str().expect("utf8 path"),
        ])
        .env("QUICKTHORN_SOAK_COPY_TREE_MICRO_ENTRIES", MICRO_ENTRIES)
        .env("QUICKTHORN_SOAK_MULTIPLIER", LOOSENED_MULTIPLIER)
        .output()
        .expect("quickthorn-cli binary must spawn and run to completion");

    assert_eq!(
        exit_code(&output),
        EXIT_PASS,
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("copy-tree-large-file-throughput-ratio"),
        "report line must name the gated large-file throughput-ratio metric, got:\n{stdout}"
    );
    assert!(
        !stdout.contains("copy-tree-engine-throughput-ratio"),
        "the old, ungated aggregate metric name must no longer be emitted as a ScenarioMetric \
         report line, got:\n{stdout}"
    );

    let contents = std::fs::read_to_string(&report_path).expect("report file must exist");
    let lines: Vec<&str> = contents.lines().collect();
    assert_eq!(
        lines.len(),
        1,
        "one run must append exactly one line, got:\n{contents}"
    );
    let parsed: serde_json::Value =
        serde_json::from_str(lines[0]).expect("the appended line must parse as JSON");
    assert_eq!(parsed["scenario"], "copy-tree");
    assert_eq!(parsed["outcome"], "pass");

    let note = parsed["note"]
        .as_str()
        .expect("a PASS run must still carry a note naming the native baseline tool");
    assert!(
        note.contains("native baseline tool"),
        "report note must name the native baseline tool, got: {note}"
    );
    // This suite only runs where `cp` is the native recursive-copy tool
    // (Linux/macOS); on Windows it would be `robocopy` instead.
    #[cfg(unix)]
    assert!(
        note.contains("cp"),
        "on unix the recorded native tool must be `cp`-based, got: {note}"
    );
    let row_shape = note
        .split("deterministic content-hash sample (")
        .nth(1)
        .and_then(|shape| shape.split_once(" files, "))
        .and_then(|(files, rest)| {
            rest.split_once(" bytes per row)")
                .map(|(bytes, _)| (files, bytes))
        })
        .and_then(|(files, bytes)| Some((files.parse::<u64>().ok()?, bytes.parse::<u64>().ok()?)))
        .expect("report note must carry validated file and byte totals");
    assert_eq!(
        row_shape.0, 1,
        "the 300-entry micro fixture has one large file"
    );
    assert!(
        (64 * 1024 * 1024..=128 * 1024 * 1024).contains(&row_shape.1),
        "micro fixture must keep its bounded 64–128 MiB large file, got {} bytes",
        row_shape.1
    );

    let metrics = parsed["metrics"]
        .as_array()
        .expect("metrics must be an array");
    assert!(
        !metrics.is_empty(),
        "metrics must be non-empty, got: {parsed}"
    );
    let metric_names: Vec<&str> = metrics
        .iter()
        .map(|m| m["name"].as_str().expect("metric name must be a string"))
        .collect();
    assert_eq!(
        metric_names,
        vec![
            "copy-tree-large-file-throughput-ratio",
            "copy-tree-large-file-queue-first-throughput-ratio",
            "copy-tree-large-file-native-first-throughput-ratio",
            "copy-tree-whole-forest-throughput-ratio",
        ],
        "the aggregate, both order groups and the whole-forest ratio must be gated metrics, \
         got: {metric_names:?}"
    );
}

// -- whole-forest (aggregate) ratio is a gated metric, loosened by the multiplier --

/// Spec scenario "Whole-forest ratio is gated" (task 7.2 of
/// `copy-engine-throughput`): the whole-forest engine/native ratio is the
/// fourth gated metric, `AtLeast 0.8`, and the report note records it as
/// gated. At micro scale the per-invocation queue overhead drives the ratio
/// genuinely below the strict 0.8 budget, so this run PASSes only because
/// the explicit loosened multiplier divides that floor — proving the
/// multiplier applies to the whole-forest metric like every other `AtLeast`
/// budget. The ratio is parsed out of the note and matched against the
/// metric, so a dropped or fudged number is caught, not just a missing
/// substring.
#[test]
fn the_multiplier_loosens_the_gated_whole_forest_ratio() {
    let dir = tempfile::tempdir().expect("tempdir must succeed");
    let report_path = dir.path().join("report.jsonl");

    let output = quickthorn_cli()
        .args([
            "soak",
            "copy-tree",
            "--check",
            "--report",
            report_path.to_str().expect("utf8 path"),
        ])
        .env("QUICKTHORN_SOAK_COPY_TREE_MICRO_ENTRIES", MICRO_ENTRIES)
        .env("QUICKTHORN_SOAK_MULTIPLIER", LOOSENED_MULTIPLIER)
        .output()
        .expect("quickthorn-cli binary must spawn and run to completion");

    assert_eq!(
        exit_code(&output),
        EXIT_PASS,
        "the loosened large-file metric must still PASS the run regardless of the aggregate \
         ratio, stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let contents = std::fs::read_to_string(&report_path).expect("report file must exist");
    let parsed: serde_json::Value =
        serde_json::from_str(contents.lines().next().expect("one line")).expect("parses");
    assert_eq!(parsed["outcome"], "pass");
    let note = parsed["note"].as_str().expect("note must be a string");
    assert!(
        note.contains("whole-forest") && note.contains("gated"),
        "note must record the whole-forest ratio as gated, got: {note}"
    );

    let aggregate: f64 = note
        .split("whole-forest (gated, AtLeast 0.80) engine/native throughput ratio ")
        .nth(1)
        .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit() && c != '.').next())
        .and_then(|num| num.parse().ok())
        .expect("note must carry a parseable aggregate-ratio number");
    let whole_forest = parsed["metrics"]
        .as_array()
        .expect("metrics array")
        .iter()
        .find(|metric| metric["name"] == "copy-tree-whole-forest-throughput-ratio")
        .unwrap_or_else(|| panic!("report must carry the whole-forest metric: {parsed}"));
    assert_eq!(
        whole_forest["budget"], 0.8,
        "the whole-forest ratio must be gated at AtLeast 0.8: {whole_forest}"
    );
    let measured = whole_forest["measured"]
        .as_f64()
        .expect("whole-forest metric must carry a measured value");
    assert!(
        (measured - aggregate).abs() < 0.00005,
        "the note's whole-forest ratio {aggregate} must be the gated metric's value {measured}"
    );
    assert!(
        aggregate < 0.8,
        "at MICRO_ENTRIES scale the per-invocation queue overhead must dominate the tiny byte \
         count, driving the aggregate ratio genuinely below the strict 0.8 budget, so this PASS \
         proves the multiplier loosened it (this test would need updating if that were no \
         longer true) — got {aggregate}"
    );
}

// -- (a) unachievable ratio budget: FAIL naming the throughput metric --

/// Multiplier so small that `0.95 / multiplier` is an effective floor no
/// real copy could ever reach (thousands of "ratio" units) — forces the
/// `AtLeast` throughput metric to violate regardless of the actual
/// achieved ratio, proving the metric's FAIL direction fires through the
/// real CLI (the harness-level unit tests in `src/soak.rs` already prove
/// the comparator itself; this proves the scenario actually wires its
/// metric through that comparator rather than judging the ratio some other
/// way).
const IMPOSSIBLE_MULTIPLIER: &str = "0.0001";

#[test]
fn unachievable_ratio_budget_fails_and_names_the_throughput_metric() {
    let output = quickthorn_cli()
        .args(["soak", "copy-tree", "--check"])
        .env("QUICKTHORN_SOAK_COPY_TREE_MICRO_ENTRIES", MICRO_ENTRIES)
        .env("QUICKTHORN_SOAK_MULTIPLIER", IMPOSSIBLE_MULTIPLIER)
        .output()
        .expect("quickthorn-cli binary must spawn and run to completion");

    assert_eq!(
        exit_code(&output),
        EXIT_FAIL,
        "an unachievable throughput-ratio budget must fail the process under --check, \
         stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("copy-tree-large-file-throughput-ratio")
            && stderr.contains("budget violated"),
        "stderr must name the violated large-file throughput-ratio metric, got:\n{stderr}"
    );
}

/// Anti-no-op pair, and the other half of "prove it fires both
/// directions": the identical micro run, same seed, same entry count —
/// only the multiplier differs — must PASS under a generously loosened one
/// where it FAILed under an impossibly tight one. If the multiplier's
/// direction were backwards (multiplying instead of dividing an `AtLeast`
/// budget), loosening it would make the effective floor *higher*, and this
/// test would fail alongside the one above instead of passing opposite it.
#[test]
fn loosened_multiplier_does_not_fail_the_same_micro_run() {
    let output = quickthorn_cli()
        .args(["soak", "copy-tree", "--check"])
        .env("QUICKTHORN_SOAK_COPY_TREE_MICRO_ENTRIES", MICRO_ENTRIES)
        .env("QUICKTHORN_SOAK_MULTIPLIER", LOOSENED_MULTIPLIER)
        .output()
        .expect("quickthorn-cli binary must spawn and run to completion");

    assert_eq!(
        exit_code(&output),
        EXIT_PASS,
        "the same micro run under a loosened multiplier must PASS, stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

// -- (b) corrupt destination: verification FAIL naming the path --

#[test]
fn corrupted_destination_fails_verification_and_names_the_path() {
    let output = quickthorn_cli()
        .args(["soak", "copy-tree", "--check"])
        .env("QUICKTHORN_SOAK_COPY_TREE_MICRO_ENTRIES", MICRO_ENTRIES)
        .env("QUICKTHORN_SOAK_COPY_TREE_CORRUPT_SAMPLE", "1")
        .env("QUICKTHORN_SOAK_MULTIPLIER", LOOSENED_MULTIPLIER)
        .output()
        .expect("quickthorn-cli binary must spawn and run to completion");

    assert_eq!(
        exit_code(&output),
        EXIT_FAIL,
        "a corrupted destination file must fail verification under --check, stdout:\n{}\n\
         stderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("verification FAILED") && stderr.contains("content hash mismatch at"),
        "stderr must name the verification failure and the mismatched path, got:\n{stderr}"
    );
}

/// Anti-no-op pair: the same micro run, same seed, without the corruption
/// hook, must NOT report a content hash mismatch — proves the failure
/// above comes from the hook actually corrupting something, not from the
/// verification path being unconditionally broken.
#[test]
fn without_the_corrupt_hook_the_same_micro_run_reports_no_hash_mismatch() {
    let output = quickthorn_cli()
        .args(["soak", "copy-tree", "--check"])
        .env("QUICKTHORN_SOAK_COPY_TREE_MICRO_ENTRIES", MICRO_ENTRIES)
        .env("QUICKTHORN_SOAK_MULTIPLIER", LOOSENED_MULTIPLIER)
        .output()
        .expect("quickthorn-cli binary must spawn and run to completion");

    assert_eq!(exit_code(&output), EXIT_PASS);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.contains("content hash mismatch"),
        "an uncorrupted copy must never report a hash mismatch, got:\n{stderr}"
    );
}

/// A product-level micro run large enough to materialize the normal gated
/// subset drives all sixteen real queue/native rows. It asserts report shape and
/// validation evidence only, never host-sensitive timing thresholds.
#[test]
fn counterbalanced_product_gate_reports_all_metrics_order_and_validated_work() {
    let dir = tempfile::tempdir().expect("tempdir must succeed");
    let report_path = dir.path().join("report.jsonl");

    let output = quickthorn_cli()
        .args([
            "soak",
            "copy-tree",
            "--check",
            "--report",
            report_path.to_str().expect("utf8 path"),
        ])
        .env("QUICKTHORN_SOAK_COPY_TREE_MICRO_ENTRIES", "10000")
        .env("QUICKTHORN_SOAK_MULTIPLIER", LOOSENED_MULTIPLIER)
        .output()
        .expect("quickthorn-cli binary must spawn and run to completion");

    assert_eq!(
        exit_code(&output),
        EXIT_PASS,
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let contents = std::fs::read_to_string(&report_path).expect("report file must exist");
    let parsed: serde_json::Value =
        serde_json::from_str(contents.lines().next().expect("one report line"))
            .expect("valid JSON");
    let metric_names: Vec<&str> = parsed["metrics"]
        .as_array()
        .expect("metrics array")
        .iter()
        .map(|metric| metric["name"].as_str().expect("metric name"))
        .collect();
    assert_eq!(
        metric_names,
        vec![
            "copy-tree-large-file-throughput-ratio",
            "copy-tree-large-file-queue-first-throughput-ratio",
            "copy-tree-large-file-native-first-throughput-ratio",
            "copy-tree-whole-forest-throughput-ratio",
        ]
    );
    for metric in parsed["metrics"].as_array().expect("metrics array") {
        let expected_budget = if metric["name"] == "copy-tree-whole-forest-throughput-ratio" {
            0.8
        } else {
            0.95
        };
        assert!(
            metric["budget"] == expected_budget,
            "all three counterbalanced ratios must retain the strict 0.95 gate and the \
             whole-forest ratio its 0.8 gate: {parsed}"
        );
    }

    let note = parsed["note"].as_str().expect("report note");
    // Spec "Cache controls and provenance are disclosed": Unix syncs before
    // every row; other platforms disclose `platform_sync_unavailable`.
    #[cfg(unix)]
    let cache_evidence = "sync_before_each_row;page_cache_not_dropped";
    #[cfg(not(unix))]
    let cache_evidence = "platform_sync_unavailable;page_cache_not_dropped";
    for evidence in [
        "counterbalanced order: Q,N / N,Q / N,Q / Q,N / Q,N / N,Q / N,Q / Q,N (flat: Q N N Q N Q Q N Q N N Q N Q Q N)",
        "pair 1 Q=",
        "pair 2 Q=",
        "pair 3 Q=",
        "pair 4 Q=",
        "pair 5 Q=",
        "pair 6 Q=",
        "pair 7 Q=",
        "pair 8 Q=",
        cache_evidence,
        "16/16 rows validated exact membership, per-file sizes, file/byte totals, and deterministic content-hash sample",
        "local fast-copy mechanism:",
    ] {
        assert!(note.contains(evidence), "note missing `{evidence}`: {note}");
    }
}
