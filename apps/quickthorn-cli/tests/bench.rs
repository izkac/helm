//! Integration tests for `quickthorn-cli bench` (Task 6.4): the Phase-1
//! budget-enforcement suite (`enumerate`/`re-sort`/`filter-keystroke`)
//! against a generated stress tree, exercised through the built binary
//! exactly like `tests/ls_local.rs`/`tests/sort_filter.rs` do for
//! `ls`/`sort`/`filter`.
//!
//! Same rationale as those files for a plain `std::process::Command` (no
//! `assert_cmd` dependency in this workspace) and for the crate-wide
//! `expect`/`unwrap` allow (this file compiles as its own integration-test
//! binary, never linked into the shipped `quickthorn-cli` binary).
//!
//! `--entries` is kept tiny (a few hundred) throughout so the suite stays
//! fast — these tests only exercise `bench`'s plumbing (does it print a
//! parseable line per metric, does `--check` actually gate on the measured
//! numbers), not the real 100k-entry budgets (that's CI's job, task 8.2,
//! always run at the default `--entries`).
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::process::{Command, Output};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

fn run(args: &[&std::ffi::OsStr]) -> Output {
    quickthorn_cli()
        .args(args)
        .output()
        .expect("quickthorn-cli binary must spawn and run to completion")
}

fn run_with_multiplier(args: &[&str], multiplier: &str) -> Output {
    quickthorn_cli()
        .args(args)
        .env("QUICKTHORN_BENCH_MULTIPLIER", multiplier)
        .output()
        .expect("quickthorn-cli binary must spawn and run to completion")
}

/// Pull the first whitespace-delimited token after `"<id>: "` out of a
/// `bench` report line and parse it as an `f64` millisecond value — the one
/// field the stable output format documents as machine-parseable.
fn measured_ms(stdout: &str, id: &str) -> f64 {
    let prefix = format!("{id}: ");
    let line = stdout
        .lines()
        .find(|l| l.starts_with(&prefix))
        .unwrap_or_else(|| panic!("missing `{id}` report line, got:\n{stdout}"));
    let rest = line.trim_start_matches(&prefix);
    let token = rest
        .split_whitespace()
        .next()
        .unwrap_or_else(|| panic!("no ms token after `{prefix}`, got:\n{line}"));
    token
        .parse::<f64>()
        .unwrap_or_else(|_| panic!("expected numeric ms value for `{id}`, got `{token}`"))
}

/// Strict Phase-1 budgets, pinned verbatim from `docs/ARCHITECTURE.md` §3
/// (the "warm" numbers) as rendered by `BenchMeasurement::report_line` at the
/// default `QUICKTHORN_BENCH_MULTIPLIER` (unset ⇒ 1.0, so `strict == effective`).
/// Fix-round brief finding 4: the pass/fail pair below this test only proves
/// the exit code tracks *some* comparison against *some* budget — it does
/// NOT prove the gate uses the §3 numbers specifically. A silent
/// `BENCH_BUDGET_*` inflation in `src/lib.rs` (e.g. 150ms → 15000ms) would
/// leave every existing bench test green (verified: reproduced locally by
/// temporarily 100x-ing `BENCH_BUDGET_ENUMERATE` and re-running this suite —
/// all 4 tests still passed). Asserting the exact budget text here means a
/// future change to any `BENCH_BUDGET_*` constant has to touch this test
/// deliberately instead of silently passing with a weaker gate.
const EXPECTED_STRICT_BUDGETS: [(&str, &str); 3] = [
    ("enumerate", "150.000 ms"),
    ("re-sort", "50.000 ms"),
    ("filter-keystroke", "30.000 ms"),
];

/// Windows regression: valid bench startup used to exhaust the process main
/// stack before measuring anything. Zero entries keeps fixture work out of
/// the signal while still exercising the real binary's complete valid path.
#[test]
fn bench_empty_fixture_completes_without_main_stack_overflow() {
    let output = run(&["bench".as_ref(), "--entries".as_ref(), "0".as_ref()]);
    assert!(
        output.status.success(),
        "empty valid bench must complete, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    for (id, strict_ms_text) in EXPECTED_STRICT_BUDGETS {
        let prefix = format!("{id}: ");
        let line = stdout
            .lines()
            .find(|line| line.starts_with(&prefix))
            .unwrap_or_else(|| panic!("missing `{id}` report line, got:\n{stdout}"));
        assert!(
            line.contains(&format!("budget {strict_ms_text}")),
            "empty valid bench must report `{id}` with its strict budget, got:\n{line}"
        );
    }
}

/// Task 31 regression: the bench stack boundary must sit before Clap parsing
/// and command dispatch, not inside `run_bench` after those frames are live.
/// Linux normally gives `main` a much larger stack than Windows, so constrain
/// the real binary to the smallest stable local reproduction of the hosted
/// Windows failure. Task 29's late worker aborts here before printing metrics.
#[cfg(unix)]
#[test]
fn bench_dispatch_survives_a_windows_sized_main_stack() {
    let output = Command::new("sh")
        .args([
            "-c",
            "ulimit -s 832; exec \"$1\" bench --entries 0",
            "quickthorn-bench-stack",
            env!("CARGO_BIN_EXE_quickthorn-cli"),
        ])
        .output()
        .expect("constrained-stack quickthorn-cli process must spawn");
    assert!(
        output.status.success(),
        "valid bench dispatch must leave the constrained main stack before parsing, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// No `--check`, small `--entries`: exit 0, stdout has one parseable line
/// per metric id with a numeric millisecond value, and each line pins the
/// exact strict §3 budget (see [`EXPECTED_STRICT_BUDGETS`]).
#[test]
fn bench_without_check_prints_all_three_metrics_and_exits_zero() {
    let output = run(&["bench".as_ref(), "--entries".as_ref(), "300".as_ref()]);
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    for id in ["enumerate", "re-sort", "filter-keystroke"] {
        let ms = measured_ms(&stdout, id);
        assert!(
            ms.is_finite() && ms >= 0.0,
            "expected a sane non-negative ms value for `{id}`, got {ms} in:\n{stdout}"
        );
    }

    for (id, strict_ms_text) in EXPECTED_STRICT_BUDGETS {
        let prefix = format!("{id}: ");
        let line = stdout
            .lines()
            .find(|l| l.starts_with(&prefix))
            .unwrap_or_else(|| panic!("missing `{id}` report line, got:\n{stdout}"));
        let expected_fragment = format!("(budget {strict_ms_text} x");
        assert!(
            line.contains(&expected_fragment),
            "expected `{id}`'s report line to pin the strict docs/ARCHITECTURE.md §3 budget \
             `{strict_ms_text}` (fragment `{expected_fragment}`), got:\n{line}"
        );
    }
}

/// The spec scenario: `--check` with `QUICKTHORN_BENCH_MULTIPLIER` set absurdly
/// low must fail the process and name the violated budget(s) on stderr.
#[test]
fn bench_check_fails_when_multiplier_is_absurdly_low() {
    let output = run_with_multiplier(&["bench", "--check", "--entries", "300"], "0.000001");
    assert!(
        !output.status.success(),
        "an absurdly low QUICKTHORN_BENCH_MULTIPLIER must fail --check, stdout:\n{}",
        String::from_utf8_lossy(&output.stdout)
    );

    let stderr = String::from_utf8_lossy(&output.stderr);
    for id in [
        "enumerate",
        "re-sort",
        "filter-keystroke",
        "file-colors-window",
        "history-filter-path",
        "history-filter-status",
    ] {
        assert!(
            stderr.contains(id),
            "stderr must name the violated `{id}` budget, got:\n{stderr}"
        );
    }
}

/// Anti-no-op pair with the test above: a generous multiplier must let
/// `--check` pass, proving failure isn't unconditional.
#[test]
fn bench_check_passes_with_generous_multiplier() {
    let output = run_with_multiplier(&["bench", "--check", "--entries", "300"], "1000");
    assert!(
        output.status.success(),
        "a generous QUICKTHORN_BENCH_MULTIPLIER must let --check pass, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// An invalid `QUICKTHORN_BENCH_MULTIPLIER` must be a typed error (non-zero exit,
/// stderr message), never silently fall back to the default.
#[test]
fn bench_invalid_multiplier_exits_non_zero_with_stderr_message() {
    let output = run_with_multiplier(&["bench", "--entries", "50"], "abc");
    assert!(
        !output.status.success(),
        "a non-numeric QUICKTHORN_BENCH_MULTIPLIER must not silently succeed"
    );
    assert!(!output.stderr.is_empty(), "expected an error message");
}

/// The History filter scenarios (history-tab-improvements 9.3) run in every
/// `bench`, so `--check` judges them with the rest, each against the budget
/// recorded in `docs/benchmarks.md` § History filter.
#[test]
fn bench_reports_both_history_filter_scenarios() {
    let output = run(&["bench".as_ref(), "--entries".as_ref(), "0".as_ref()]);
    assert!(
        output.status.success(),
        "stderr:
{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    for (id, strict_ms_text) in [
        ("history-filter-path", "30.000 ms"),
        ("history-filter-status", "30.000 ms"),
    ] {
        let ms = measured_ms(&stdout, id);
        assert!(
            ms.is_finite() && ms >= 0.0,
            "expected a sane non-negative ms value for `{id}`, got {ms} in:
{stdout}"
        );
        let line = stdout
            .lines()
            .find(|line| line.starts_with(&format!("{id}: ")))
            .expect("report line");
        assert!(
            line.contains(&format!("(budget {strict_ms_text} x")),
            "`{id}` must report its strict budget {strict_ms_text}, got:
{line}"
        );
    }
}
