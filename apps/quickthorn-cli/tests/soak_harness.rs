//! Integration tests for the `soak` subcommand family (Forge group 2 of
//! `phase-7-soak-release-gate`): outcome model, exit codes, `--check`
//! semantics, the JSONL `--report`, and the guarded fixture root —
//! exercised through the built binary, exactly like `tests/bench.rs` does
//! for `bench`.
//!
//! `copy-tree` (group 3), `watch-storm` (group 4), `nav-leak` (group 5), and
//! `remote-transfer` (group 6) are ALL registered now — see
//! `tests/soak_copy_tree.rs`, `tests/soak_watch_storm.rs`,
//! `tests/soak_nav_leak.rs`, and `tests/soak_remote_transfer.rs` for their
//! own coverage. With all four real scenarios landed, there is no longer an
//! unregistered scenario id this file can drive through the real CLI to
//! prove the "not yet implemented" fail-closed path — that structural
//! coverage now lives at the unit level in `src/soak.rs`
//! (`decide_all_outcome_not_implemented_always_fails` and friends). This
//! group's own hidden `_selftest` subcommand still drives the outcome/
//! report/exit-code plumbing through the real CLI independently of any real
//! scenario. See `src/soak.rs`'s module doc comment.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::Path;
use std::process::{Command, Output};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

fn run(args: &[&str]) -> Output {
    quickthorn_cli()
        .args(args)
        .output()
        .expect("quickthorn-cli binary must spawn and run to completion")
}

/// Like [`run`], but with extra environment variables set on the child —
/// e.g. `copy-tree`'s hidden `QUICKTHORN_SOAK_COPY_TREE_MICRO_ENTRIES` test knob
/// (see `tests/soak_copy_tree.rs`), so a test that only cares about the
/// harness's own PASS/FAIL/NOT-IMPLEMENTED plumbing doesn't pay for a real
/// smoke/full-scale scenario run.
fn run_with_env(args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut cmd = quickthorn_cli();
    cmd.args(args);
    for (key, value) in envs {
        cmd.env(key, value);
    }
    cmd.output()
        .expect("quickthorn-cli binary must spawn and run to completion")
}

/// Distinct process exit codes the harness promises: 0 PASS, 1 the generic
/// error code (FAIL under `--check`, or a structural "not implemented"),
/// 3 SKIPPED. Pinned here once so every test below reads as "this outcome
/// -> this code" rather than a bare magic number.
const EXIT_PASS: i32 = 0;
const EXIT_FAIL: i32 = 1;
const EXIT_SKIPPED: i32 = 3;

fn exit_code(output: &Output) -> i32 {
    output
        .status
        .code()
        .unwrap_or_else(|| panic!("process must exit with a code, not a signal"))
}

// -- PASS --

#[test]
fn selftest_pass_exits_zero_and_prints_a_report_line() {
    let output = run(&["soak", "_selftest", "--outcome", "pass"]);
    assert_eq!(
        exit_code(&output),
        EXIT_PASS,
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("selftest-metric:") && stdout.contains("OK"),
        "expected an OK report line, got:\n{stdout}"
    );
}

#[test]
fn selftest_pass_exits_zero_even_under_check() {
    let output = run(&["soak", "_selftest", "--outcome", "pass", "--check"]);
    assert_eq!(exit_code(&output), EXIT_PASS);
}

// -- FAIL: `--check` gates whether it fails the process (bench parity) --

#[test]
fn selftest_fail_without_check_still_exits_zero() {
    let output = run(&["soak", "_selftest", "--outcome", "fail"]);
    assert_eq!(
        exit_code(&output),
        EXIT_PASS,
        "a bare FAIL without --check must not fail the process (mirrors `bench` without \
         --check), stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("OVER BUDGET"),
        "the metric must still print its real OVER BUDGET verdict, got:\n{stdout}"
    );
}

#[test]
fn selftest_fail_under_check_exits_fail_code_and_names_the_metric() {
    let output = run(&["soak", "_selftest", "--outcome", "fail", "--check"]);
    assert_eq!(
        exit_code(&output),
        EXIT_FAIL,
        "stdout:\n{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("selftest-metric") && stderr.contains("budget violated"),
        "stderr must name the violated metric with its measured value and budget, got:\n{stderr}"
    );
}

/// Anti-no-op pair: FAIL's exit code must differ from SKIPPED's — proves
/// the two are not accidentally sharing a code.
#[test]
fn fail_and_skipped_exit_codes_are_distinct() {
    let fail = run(&["soak", "_selftest", "--outcome", "fail", "--check"]);
    let skipped = run(&["soak", "_selftest", "--outcome", "skip"]);
    assert_ne!(
        exit_code(&fail),
        exit_code(&skipped),
        "FAIL ({}) and SKIPPED ({}) must use distinct exit codes",
        exit_code(&fail),
        exit_code(&skipped)
    );
}

// -- SKIPPED: unconditional, regardless of `--check` --

#[test]
fn selftest_skip_exits_skipped_code_without_check() {
    let output = run(&["soak", "_selftest", "--outcome", "skip"]);
    assert_eq!(
        exit_code(&output),
        EXIT_SKIPPED,
        "SKIPPED must use its own exit code even without --check, stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.is_empty(),
        "SKIPPED must state its shortfall on stderr"
    );
}

#[test]
fn selftest_skip_exits_skipped_code_under_check_too() {
    let output = run(&["soak", "_selftest", "--outcome", "skip", "--check"]);
    assert_eq!(exit_code(&output), EXIT_SKIPPED);
}

/// Spec: "Skip is not a pass" — SKIPPED must never print a bare PASS-style
/// success line, and stdout must carry no fabricated metric report line
/// (SKIPPED measured nothing).
#[test]
fn selftest_skip_prints_no_metric_line() {
    let output = run(&["soak", "_selftest", "--outcome", "skip"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("selftest-metric:"),
        "SKIPPED must not print a metric report line (nothing was measured), got:\n{stdout}"
    );
}

// -- `soak all`: with all four scenarios registered, none reports
// NOT IMPLEMENTED, and the aggregate reflects genuine per-scenario outcomes
// (never a false PASS/SKIPPED standing in for a structural gap). --

#[test]
fn soak_all_runs_all_four_registered_scenarios_and_none_are_not_implemented() {
    // `copy-tree` (group 3), `watch-storm` (group 4), `nav-leak` (group 5),
    // and `remote-transfer` (group 6) are ALL real now, so `soak all`
    // (default smoke profile) actually runs every one of them here rather
    // than reporting any as NOT IMPLEMENTED. Their own PASS/FAIL/report
    // coverage lives in `tests/soak_copy_tree.rs`/`tests/soak_watch_storm.
    // rs`/`tests/soak_nav_leak.rs`/`tests/soak_remote_transfer.rs`; this
    // test only cares that the harness's aggregate plumbing is honest once
    // nothing is left unwired, so it drives all four real scenarios at
    // their hidden micro/test-only scale — a real smoke-scale run of any of
    // them (100,000 entries; a 20s storm; 1,000 navigations; a ~2-minute
    // transfer) here would turn this otherwise-fast plumbing test into a
    // multi-minute one inside the default `cargo test` suite (repo
    // precedent: smoke/full-scale work runs as dedicated CI steps, never
    // inside `cargo test --workspace`). `remote-transfer`'s micro knobs are
    // chosen to reliably PASS quickly (mirrors
    // `tests/soak_remote_transfer.rs`'s own happy-path test): a short
    // duration, one recoverable forced disconnect, and a progress deadline
    // generous enough that ordinary reconnect latency never trips it.
    // `QUICKTHORN_SOAK_MULTIPLIER=1000` mirrors `soak_copy_tree.rs`'s own
    // `LOOSENED_MULTIPLIER` (and `soak_nav_leak.rs`'s smaller one): at
    // `MICRO_ENTRIES`/`MICRO_ITERATIONS` scale the queue's fixed
    // per-invocation overhead dwarfs the tiny amount of real work done, so
    // copy-tree's throughput-ratio floor and nav-leak's growth-ratio
    // ceiling both need the identical, documented loosening their own
    // dedicated PASS-path tests already require — this is that same env
    // knob doing its job, not a special case invented for this test.
    // `remote-transfer`'s three metrics are AtMost a strict 0 budget, which
    // a multiplier cannot loosen (`0 * multiplier == 0`), so it stays held
    // to a genuine zero mismatches/stalls/terminal-errors bar regardless.
    let output = run_with_env(
        &["soak", "all", "--check"],
        &[
            ("QUICKTHORN_SOAK_MULTIPLIER", "1000"),
            ("QUICKTHORN_SOAK_COPY_TREE_MICRO_ENTRIES", "300"),
            ("QUICKTHORN_SOAK_WATCH_STORM_MICRO_STORM_MS", "1200"),
            ("QUICKTHORN_SOAK_WATCH_STORM_MICRO_SET_SIZE", "5"),
            ("QUICKTHORN_SOAK_WATCH_STORM_OP_DELAY_MICROS", "60000"),
            ("QUICKTHORN_SOAK_NAV_LEAK_MICRO_ITERATIONS", "100"),
            ("QUICKTHORN_SOAK_NAV_LEAK_MICRO_FOREST_ENTRIES", "50"),
            // Mirrors `tests/soak_remote_transfer.rs`'s own happy-path
            // parameters (see that file's `happy_micro_run_...` test doc
            // comment): a short duration, a moderate disconnect cadence,
            // one slot/one chunk to minimize how many of a job's several
            // provider calls could each independently land a disconnect,
            // and a generous progress deadline absorbing the rare case
            // where more than one does.
            ("QUICKTHORN_SOAK_REMOTE_TRANSFER_MICRO_DURATION_MS", "900"),
            (
                "QUICKTHORN_SOAK_REMOTE_TRANSFER_MICRO_DISCONNECT_INTERVAL_MICROS",
                "500000",
            ),
            (
                "QUICKTHORN_SOAK_REMOTE_TRANSFER_MICRO_PROGRESS_DEADLINE_MS",
                "20000",
            ),
            (
                "QUICKTHORN_SOAK_REMOTE_TRANSFER_MICRO_PAYLOAD_BYTES",
                "65536",
            ),
            ("QUICKTHORN_SOAK_REMOTE_TRANSFER_MICRO_SLOT_COUNT", "1"),
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    for id in ["copy-tree", "watch-storm", "nav-leak", "remote-transfer"] {
        assert!(
            stdout.contains(&format!("{id}:"))
                && !stdout.contains(&format!("{id}: NOT IMPLEMENTED")),
            "`{id}` must no longer be NOT IMPLEMENTED, got:\n{stdout}"
        );
    }
    // `_selftest` is hidden harness-only plumbing, not one of the four
    // release-gate scenarios: `all` must never run it.
    assert!(
        !stdout.contains("_selftest"),
        "`soak all` must not run the hidden selftest scenario, got:\n{stdout}"
    );
    assert_eq!(
        exit_code(&output),
        EXIT_PASS,
        "every scenario's micro configuration is chosen to PASS, so the aggregate under \
         --check must exit 0, stdout:\n{stdout}\nstderr:\n{stderr}"
    );
}

/// The hidden selftest subcommand must not appear in `soak`'s own help
/// listing.
#[test]
fn selftest_subcommand_is_hidden_from_help() {
    let output = run(&["soak", "--help"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.contains("_selftest"),
        "`_selftest` must be hidden from `soak --help`, got:\n{stdout}"
    );
    for id in [
        "copy-tree",
        "watch-storm",
        "nav-leak",
        "remote-transfer",
        "all",
    ] {
        assert!(
            stdout.contains(id),
            "`soak --help` must still list the real `{id}` subcommand, got:\n{stdout}"
        );
    }
}

// -- `--report`: appends a parseable JSONL line with provenance --

#[test]
fn report_flag_appends_a_parseable_line_with_expected_fields() {
    let dir = tempfile::tempdir().expect("tempdir must succeed");
    let report_path = dir.path().join("soak-report.jsonl");

    let output = run(&[
        "soak",
        "_selftest",
        "--outcome",
        "pass",
        "--report",
        report_path.to_str().expect("utf8 path"),
    ]);
    assert_eq!(exit_code(&output), EXIT_PASS, "stderr: {:?}", output.stderr);

    let contents = std::fs::read_to_string(&report_path).expect("report file must exist");
    let lines: Vec<&str> = contents.lines().collect();
    assert_eq!(
        lines.len(),
        1,
        "one run must append exactly one line, got:\n{contents}"
    );

    let parsed: serde_json::Value =
        serde_json::from_str(lines[0]).expect("the appended line must parse as JSON");
    assert_eq!(parsed["scenario"], "_selftest");
    assert_eq!(parsed["profile"], "smoke");
    assert_eq!(parsed["outcome"], "pass");
    assert!(
        parsed["metrics"].as_array().is_some_and(|m| !m.is_empty()),
        "metrics must be a non-empty array, got: {parsed}"
    );
    let provenance = &parsed["provenance"];
    for field in ["hostname", "os", "rustc_version", "git_commit"] {
        assert!(
            provenance.get(field).is_some_and(|v| v.is_string()),
            "provenance must carry a string `{field}`, got: {provenance}"
        );
    }
}

/// Two runs against the same `--report` path must accumulate, not
/// overwrite — through the real CLI, not only the unit-level append test.
#[test]
fn report_flag_accumulates_across_repeated_runs() {
    let dir = tempfile::tempdir().expect("tempdir must succeed");
    let report_path = dir.path().join("soak-report.jsonl");
    let report_arg = report_path.to_str().expect("utf8 path");

    for outcome in ["pass", "skip"] {
        run(&[
            "soak",
            "_selftest",
            "--outcome",
            outcome,
            "--report",
            report_arg,
        ]);
    }

    let contents = std::fs::read_to_string(&report_path).expect("report file must exist");
    let lines: Vec<&str> = contents.lines().collect();
    assert_eq!(
        lines.len(),
        2,
        "two runs must accumulate to two lines, got:\n{contents}"
    );
    let first: serde_json::Value = serde_json::from_str(lines[0]).expect("line 1 parses");
    let second: serde_json::Value = serde_json::from_str(lines[1]).expect("line 2 parses");
    assert_eq!(first["outcome"], "pass");
    assert_eq!(second["outcome"], "skipped");
}

// -- Guarded fixture root: `--keep` retains, its absence removes --

fn retained_entries(dir: &Path) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(dir)
        .expect("fixture-dir must be readable")
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("quickthorn-soak-_selftest"))
        })
        .collect()
}

#[test]
fn keep_retains_the_fixture_root_and_prints_its_path() {
    let dir = tempfile::tempdir().expect("tempdir must succeed");

    let output = run(&[
        "soak",
        "_selftest",
        "--outcome",
        "pass",
        "--keep",
        "--fixture-dir",
        dir.path().to_str().expect("utf8 path"),
    ]);
    assert_eq!(exit_code(&output), EXIT_PASS);

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("retain"),
        "stderr must state the fixture was retained, got:\n{stderr}"
    );

    let entries = retained_entries(dir.path());
    assert_eq!(
        entries.len(),
        1,
        "--keep must leave exactly one retained fixture root behind, found: {entries:?}"
    );
    assert!(
        entries[0].join("selftest-marker").exists(),
        "the retained root must still contain the marker file the selftest wrote"
    );
}

/// Anti-no-op pair with the test above: the same command without `--keep`
/// must leave nothing behind.
#[test]
fn without_keep_the_fixture_root_is_removed() {
    let dir = tempfile::tempdir().expect("tempdir must succeed");

    let output = run(&[
        "soak",
        "_selftest",
        "--outcome",
        "pass",
        "--fixture-dir",
        dir.path().to_str().expect("utf8 path"),
    ]);
    assert_eq!(exit_code(&output), EXIT_PASS);

    let entries = retained_entries(dir.path());
    assert!(
        entries.is_empty(),
        "without --keep, no fixture root should remain, found: {entries:?}"
    );
}

// -- `QUICKTHORN_SOAK_MULTIPLIER`: validated the same way `QUICKTHORN_BENCH_MULTIPLIER` is --

#[test]
fn invalid_multiplier_exits_non_zero_with_stderr_message() {
    let output = quickthorn_cli()
        .args(["soak", "_selftest", "--outcome", "pass"])
        .env("QUICKTHORN_SOAK_MULTIPLIER", "not-a-number")
        .output()
        .expect("quickthorn-cli binary must spawn and run to completion");
    assert_ne!(exit_code(&output), EXIT_PASS);
    assert!(!output.stderr.is_empty(), "expected an error message");
}

/// Spec: "Multiplier applied and recorded" — `QUICKTHORN_SOAK_MULTIPLIER=3` must
/// both widen the effective budget in the printed report line (budget
/// comparisons use 3x the strict budget) AND be the value the JSONL
/// report records — proved through the real CLI, not just the `--report`
/// writer's own unit test (which never touches the env var).
#[test]
fn multiplier_is_recorded_and_applied() {
    let dir = tempfile::tempdir().expect("tempdir must succeed");
    let report_path = dir.path().join("soak-report.jsonl");

    let output = quickthorn_cli()
        .args([
            "soak",
            "_selftest",
            "--outcome",
            "pass",
            "--report",
            report_path.to_str().expect("utf8 path"),
        ])
        .env("QUICKTHORN_SOAK_MULTIPLIER", "3")
        .output()
        .expect("quickthorn-cli binary must spawn and run to completion");
    assert_eq!(exit_code(&output), EXIT_PASS, "stderr: {:?}", output.stderr);

    // selftest's PASS metric is budget 10 — effective budget must be 3x
    // that (30.000), not the strict 10.000, in the printed report line.
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("x 3.00 = 30.000"),
        "report line must show the 3x-scaled effective budget, got:\n{stdout}"
    );

    let contents = std::fs::read_to_string(&report_path).expect("report file must exist");
    let parsed: serde_json::Value =
        serde_json::from_str(contents.lines().next().expect("one line")).expect("parses");
    let metric_multiplier = parsed["metrics"][0]["multiplier"]
        .as_f64()
        .expect("metric must carry a numeric multiplier");
    assert_eq!(
        metric_multiplier, 3.0,
        "the JSONL report must record the applied multiplier, got: {parsed}"
    );
}

/// Anti-no-op pair: the default multiplier (env unset) must NOT be 3 —
/// otherwise the test above could pass for a harness that ignores the env
/// var entirely and hardcodes 3.
#[test]
fn multiplier_defaults_to_one_without_the_env_var() {
    let output = run(&["soak", "_selftest", "--outcome", "pass"]);
    assert_eq!(exit_code(&output), EXIT_PASS);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("x 1.00 = 10.000"),
        "with no QUICKTHORN_SOAK_MULTIPLIER set, the effective budget must equal the strict budget, \
         got:\n{stdout}"
    );
}
