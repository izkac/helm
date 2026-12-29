//! Integration tests for `soak nav-leak` (Forge group 5 of
//! `phase-7-soak-release-gate`): the third real soak scenario, exercised
//! through the built binary exactly like `tests/soak_copy_tree.rs` and
//! `tests/soak_watch_storm.rs` do for their own scenarios.
//!
//! Every test here drives the REAL scenario — a real, watch-driven
//! `quickthorn_core::Workspace`, real `Command::Navigate` dispatch through
//! `quickthorn_core::handle_command`, and a real `quickthorn_testkit::current_rss_bytes`
//! probe — at hidden, test-only "micro" scale
//! (`QUICKTHORN_SOAK_NAV_LEAK_MICRO_*`) so this runs in seconds instead of at
//! smoke/full scale. No test here ever passes `--profile full`, or drives
//! `--profile smoke`'s real 1,000-navigation scale — see
//! `src/soak/nav_leak.rs`'s module doc comment for why the hidden env
//! knobs exist instead of CLI flags.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::process::{Command, Output};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

/// Enough navigations for `SAMPLE_INTERVAL`'s fixed 20-navigation cadence
/// to yield a real handful of post-warm-up samples (warm-up = first 20%):
/// 500 iterations / 20 = 25 samples, warm-up boundary at iteration 100
/// discards the first 5, leaving 20 for the linear fit.
const MICRO_ITERATIONS: &str = "500";
/// Small enough that repeatedly re-listing it thousands of times across a
/// handful of tests stays fast, big enough to be a genuinely nested,
/// multi-entry directory (not just the small/medium dirs).
const MICRO_FOREST_ENTRIES: &str = "80";

/// Real per-navigation bookkeeping (each `Command::Navigate` pushes tab
/// history and spawns a fresh event-pump thread for the new session — see
/// `quickthorn_core::workspace::navigation::navigate_tab`) is not perfectly
/// zero-cost, and at a 500-navigation debug-build micro scale that shows up
/// as real, honest RSS growth — measured empirically (four runs, no
/// retention hook) at 2,759,334 / 3,458,810 / 4,214,029 / 4,311,425 bytes,
/// nowhere near `nav_leak.rs`'s smoke/full budgets' release-build,
/// reference-hardware calibration (the exact same reasoning
/// `soak_copy_tree.rs`'s `LOOSENED_MULTIPLIER` documents for its own micro
/// run). `10` (scaling `SMOKE_GROWTH_BUDGET_BYTES`'s 16 MiB strict budget to
/// a ≈167.8 MiB effective one) sits with a wide safety margin above that
/// ≈4.3 MB natural ceiling while staying far below the ≈265 MB the
/// retention-hook test below measures (empirically) with a genuine
/// per-navigation leak — comfortable separation on both sides, unlike
/// `soak_copy_tree.rs`'s 1000x (which exists for a queue-overhead-dominated
/// timing this metric does not share).
const LOOSENED_MULTIPLIER: &str = "10";

const EXIT_PASS: i32 = 0;
const EXIT_FAIL: i32 = 1;
const EXIT_SKIPPED: i32 = 3;

fn exit_code(output: &Output) -> i32 {
    output
        .status
        .code()
        .unwrap_or_else(|| panic!("process must exit with a code, not a signal"))
}

/// Generous: `soak all` at micro scale takes about a minute; this only stops
/// a wedged run from hanging CI until its job timeout.
const SOAK_RUN_LIMIT: std::time::Duration = std::time::Duration::from_secs(600);

/// Run `cmd` to completion within `limit`, or kill it and fail with whatever
/// it printed. Output goes to files, not pipes, so a lingering grandchild
/// holding an inherited handle cannot keep the wait open either.
fn output_within(mut cmd: Command, limit: std::time::Duration) -> Output {
    let dir = tempfile::tempdir().expect("output tempdir");
    let (out_path, err_path) = (dir.path().join("stdout"), dir.path().join("stderr"));
    let mut child = cmd
        .stdout(std::fs::File::create(&out_path).expect("stdout file"))
        .stderr(std::fs::File::create(&err_path).expect("stderr file"))
        .spawn()
        .expect("quickthorn-cli binary must spawn");
    let deadline = std::time::Instant::now() + limit;
    let status = loop {
        if let Some(status) = child.try_wait().expect("poll quickthorn-cli") {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "quickthorn-cli did not finish within {limit:?}\nstdout:\n{}\nstderr:\n{}",
                std::fs::read_to_string(&out_path).unwrap_or_default(),
                std::fs::read_to_string(&err_path).unwrap_or_default()
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    Output {
        status,
        stdout: std::fs::read(&out_path).expect("read stdout"),
        stderr: std::fs::read(&err_path).expect("read stderr"),
    }
}

fn base_envs() -> Vec<(&'static str, &'static str)> {
    vec![
        (
            "QUICKTHORN_SOAK_NAV_LEAK_MICRO_ITERATIONS",
            MICRO_ITERATIONS,
        ),
        (
            "QUICKTHORN_SOAK_NAV_LEAK_MICRO_FOREST_ENTRIES",
            MICRO_FOREST_ENTRIES,
        ),
    ]
}

// -- (c) happy micro run: PASS, JSONL line carries percentiles + slope --

#[test]
fn micro_nav_leak_passes_and_report_carries_percentiles_and_proves_navigation_happened() {
    let dir = tempfile::tempdir().expect("tempdir must succeed");
    let report_path = dir.path().join("report.jsonl");

    let mut cmd = quickthorn_cli();
    cmd.args([
        "soak",
        "nav-leak",
        "--check",
        "--report",
        report_path.to_str().expect("utf8 path"),
    ]);
    for (key, value) in base_envs() {
        cmd.env(key, value);
    }
    cmd.env("QUICKTHORN_SOAK_MULTIPLIER", LOOSENED_MULTIPLIER);
    let output = cmd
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
        stdout.contains("nav-leak-projected-growth-bytes"),
        "report line must name the projected-growth-bytes metric, got:\n{stdout}"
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
    assert_eq!(parsed["scenario"], "nav-leak");
    assert_eq!(parsed["outcome"], "pass");

    let note = parsed["note"]
        .as_str()
        .expect("a PASS run must still carry a note");
    assert!(
        note.contains("fitted slope"),
        "report note must carry the fitted slope, got: {note}"
    );
    assert!(
        note.contains("warm-up"),
        "report note must carry the warm-up window, got: {note}"
    );
    for expected in ["p50", "p95", "max"] {
        assert!(
            note.contains(expected),
            "report note must carry absolute RSS percentile `{expected}`, got: {note}"
        );
    }

    // -- anti-no-op proof: the workspace's REAL active-tab state moved. --
    //
    // A navigation loop that silently no-op'd (e.g. a swallowed
    // `Command::Navigate` error) would leave the workspace's active tab
    // sitting at its ORIGINAL open path (the fixture root itself, which
    // this scenario never round-robins to) rather than one of the
    // round-robin fixture directories it actually names below.
    assert!(
        note.contains("final navigated path"),
        "report note must name the final navigated path, got: {note}"
    );
    let final_path = note
        .split("final navigated path `")
        .nth(1)
        .and_then(|rest| rest.split('`').next())
        .expect("note must carry a parseable final navigated path");
    assert!(
        final_path.ends_with("/small-0")
            || final_path.ends_with("/small-1")
            || final_path.ends_with("/small-2")
            || final_path.ends_with("/medium")
            || final_path.ends_with("/forest"),
        "final navigated path must be one of the round-robin fixture directories, not the \
         fixture root itself, got: {final_path}"
    );

    let metrics = parsed["metrics"]
        .as_array()
        .expect("metrics must be an array");
    assert_eq!(
        metrics.len(),
        1,
        "nav-leak reports exactly one gated metric (absolute projected growth bytes), got: \
         {parsed}"
    );
    assert_eq!(metrics[0]["name"], "nav-leak-projected-growth-bytes");
}

// -- (a) retention hook: FAIL naming the fitted numbers, non-zero under --check --

#[test]
fn retention_hook_forces_a_genuine_slope_fail_naming_fitted_numbers() {
    let mut cmd = quickthorn_cli();
    cmd.args(["soak", "nav-leak", "--check"]);
    for (key, value) in base_envs() {
        cmd.env(key, value);
    }
    // 512KiB retained per navigation, 500 navigations -> ~256MB retained by
    // the end of the run, dwarfing any plausible baseline process RSS and
    // any per-navigation bookkeeping noise (the exact concern
    // `LOOSENED_MULTIPLIER` exists to absorb in the PASS test above) — this
    // must FAIL even at a generously loosened multiplier.
    cmd.env("QUICKTHORN_SOAK_NAV_LEAK_RETENTION_HOOK_BYTES", "524288");
    cmd.env("QUICKTHORN_SOAK_MULTIPLIER", LOOSENED_MULTIPLIER);
    let output = cmd
        .output()
        .expect("quickthorn-cli binary must spawn and run to completion");

    assert_eq!(
        exit_code(&output),
        EXIT_FAIL,
        "a genuine per-navigation memory leak must fail the process under --check even at a \
         {LOOSENED_MULTIPLIER}x-loosened budget, stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("nav-leak-projected-growth-bytes") && stderr.contains("budget violated"),
        "stderr must name the violated projected-growth-bytes metric, got:\n{stderr}"
    );

    // The note (always printed on FAIL too, via the harness's `finish_
    // single`) must name the fitted slope and the projected-growth
    // percentage the brief requires, in addition to the ratio itself
    // stderr already names above.
    assert!(
        stderr.contains("soak nav-leak:") && stderr.contains("fitted slope"),
        "stderr must name the fitted slope, got:\n{stderr}"
    );
    let slope: f64 = stderr
        .split("fitted slope ")
        .nth(1)
        .and_then(|rest| rest.split(' ').next())
        .and_then(|num| num.parse().ok())
        .expect("stderr must carry a parseable fitted-slope number");
    assert!(
        slope > 0.0,
        "a genuine retention leak must fit a strictly positive slope, got {slope}"
    );
    assert!(
        stderr.contains("projected growth"),
        "stderr must name the projected growth, got:\n{stderr}"
    );
}

/// Anti-no-op pair: the identical micro run WITHOUT the retention hook must
/// PASS — proves the FAIL above comes from the hook actually leaking, not
/// from the scenario being unconditionally broken.
#[test]
fn without_the_retention_hook_the_same_micro_run_passes() {
    let mut cmd = quickthorn_cli();
    cmd.args(["soak", "nav-leak", "--check"]);
    for (key, value) in base_envs() {
        cmd.env(key, value);
    }
    cmd.env("QUICKTHORN_SOAK_MULTIPLIER", LOOSENED_MULTIPLIER);
    cmd.env_remove("QUICKTHORN_SOAK_NAV_LEAK_RETENTION_HOOK_BYTES");
    let output = cmd
        .output()
        .expect("quickthorn-cli binary must spawn and run to completion");
    assert_eq!(
        exit_code(&output),
        EXIT_PASS,
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

// -- (b) forced probe-unavailable: SKIPPED exit code --

/// `QUICKTHORN_SOAK_NAV_LEAK_FORCE_PROBE_UNAVAILABLE` is a test-only override (see
/// `src/soak/nav_leak.rs`'s doc comment on the env var): the real RSS probe
/// works on the platform this suite runs on (Linux/macOS/Windows all have a
/// real `current_rss_bytes` implementation), so this is the only way to
/// drive the scenario's SKIPPED precondition path through the real CLI.
#[test]
fn forced_probe_unavailable_skips_with_the_skipped_exit_code() {
    let mut cmd = quickthorn_cli();
    cmd.args(["soak", "nav-leak"]);
    for (key, value) in base_envs() {
        cmd.env(key, value);
    }
    cmd.env("QUICKTHORN_SOAK_NAV_LEAK_FORCE_PROBE_UNAVAILABLE", "1");
    let output = cmd
        .output()
        .expect("quickthorn-cli binary must spawn and run to completion");

    assert_eq!(
        exit_code(&output),
        EXIT_SKIPPED,
        "a forced-unavailable probe must SKIP, never silently pass, stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("memory probe unavailable"),
        "stderr must state the shortfall, got:\n{stderr}"
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        !stdout.to_uppercase().contains("PASS"),
        "SKIPPED must never print a PASS-shaped line, got:\n{stdout}"
    );
    assert!(
        !stdout.contains("nav-leak-projected-growth-bytes"),
        "SKIPPED must not print a metric report line (nothing was measured), got:\n{stdout}"
    );
}

/// Anti-no-op pair: the identical micro run WITHOUT the forced-unavailable
/// override must not SKIP — proves the SKIP above comes from the override,
/// not from the scenario always skipping.
#[test]
fn without_the_forced_override_the_same_micro_run_does_not_skip() {
    let mut cmd = quickthorn_cli();
    cmd.args(["soak", "nav-leak"]);
    for (key, value) in base_envs() {
        cmd.env(key, value);
    }
    cmd.env_remove("QUICKTHORN_SOAK_NAV_LEAK_FORCE_PROBE_UNAVAILABLE");
    let output = cmd
        .output()
        .expect("quickthorn-cli binary must spawn and run to completion");
    assert_ne!(
        exit_code(&output),
        EXIT_SKIPPED,
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

// -- context stability: nav-leak's verdict must not depend on what ran
// before it (spec scenario "Gate verdict is context-stable") --

/// The load-bearing proof for this fix's absolute-bytes gate: the SAME
/// nav-leak workload must reach the SAME verdict whether it runs standalone
/// or as part of `soak all` (where copy-tree and watch-storm already ran
/// and inflated the process's RSS baseline before nav-leak starts). The old
/// ratio-to-baseline gate could not promise this — the identical
/// per-navigation slope read as a different percentage depending on what
/// baseline it was divided by (this module's `src/soak/nav_leak.rs` doc
/// comment: measured 2.4% in-suite vs 28.1% standalone for the SAME leak).
/// Gating the projected growth in absolute bytes instead makes the verdict
/// a function of the fitted slope alone, which this test proves empirically
/// rather than merely by code inspection.
///
/// Every scenario runs at its own hidden micro/test-only scale (mirrors
/// `tests/soak_harness.rs`'s `soak_all_runs_all_four_registered_scenarios_
/// and_none_are_not_implemented`) so this stays a fast test rather than a
/// real smoke-scale `soak all` run; `QUICKTHORN_SOAK_MULTIPLIER` is loosened for
/// the same reason that test and this file's other tests loosen it — micro
/// scale's fixed per-invocation overhead is not the smoke/full budget's
/// reference-hardware regime.
#[test]
fn nav_leak_verdict_is_context_stable_standalone_vs_inside_soak_all() {
    let dir = tempfile::tempdir().expect("tempdir must succeed");
    let standalone_report = dir.path().join("standalone.jsonl");
    let all_report = dir.path().join("all.jsonl");

    let mut standalone_cmd = quickthorn_cli();
    standalone_cmd.args([
        "soak",
        "nav-leak",
        "--report",
        standalone_report.to_str().expect("utf8 path"),
    ]);
    for (key, value) in base_envs() {
        standalone_cmd.env(key, value);
    }
    standalone_cmd.env("QUICKTHORN_SOAK_MULTIPLIER", LOOSENED_MULTIPLIER);
    let standalone_output = output_within(standalone_cmd, SOAK_RUN_LIMIT);

    let mut all_cmd = quickthorn_cli();
    all_cmd.args([
        "soak",
        "all",
        "--report",
        all_report.to_str().expect("utf8 path"),
    ]);
    for (key, value) in base_envs() {
        all_cmd.env(key, value);
    }
    all_cmd.env("QUICKTHORN_SOAK_MULTIPLIER", LOOSENED_MULTIPLIER);
    // Every OTHER scenario's own hidden micro knob, chosen to complete
    // quickly (values mirror `tests/soak_harness.rs`'s own aggregate-run
    // test) — this test does not care about their outcome, only that they
    // run fast enough to inflate the process baseline before nav-leak's
    // own turn, without turning this into a multi-minute test.
    all_cmd.env("QUICKTHORN_SOAK_COPY_TREE_MICRO_ENTRIES", "300");
    all_cmd.env("QUICKTHORN_SOAK_WATCH_STORM_MICRO_STORM_MS", "1200");
    all_cmd.env("QUICKTHORN_SOAK_WATCH_STORM_MICRO_SET_SIZE", "5");
    all_cmd.env("QUICKTHORN_SOAK_WATCH_STORM_OP_DELAY_MICROS", "60000");
    all_cmd.env("QUICKTHORN_SOAK_REMOTE_TRANSFER_MICRO_DURATION_MS", "900");
    all_cmd.env(
        "QUICKTHORN_SOAK_REMOTE_TRANSFER_MICRO_DISCONNECT_INTERVAL_MICROS",
        "500000",
    );
    all_cmd.env(
        "QUICKTHORN_SOAK_REMOTE_TRANSFER_MICRO_PROGRESS_DEADLINE_MS",
        "20000",
    );
    all_cmd.env(
        "QUICKTHORN_SOAK_REMOTE_TRANSFER_MICRO_PAYLOAD_BYTES",
        "65536",
    );
    all_cmd.env("QUICKTHORN_SOAK_REMOTE_TRANSFER_MICRO_SLOT_COUNT", "1");
    let all_output = output_within(all_cmd, SOAK_RUN_LIMIT);

    let standalone_contents = std::fs::read_to_string(&standalone_report).unwrap_or_else(|err| {
        panic!(
            "standalone report file must exist: {err}\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&standalone_output.stdout),
            String::from_utf8_lossy(&standalone_output.stderr)
        )
    });
    let standalone_record: serde_json::Value = serde_json::from_str(
        standalone_contents
            .lines()
            .next()
            .expect("standalone report must carry one line"),
    )
    .expect("standalone report line must parse as JSON");
    assert_eq!(standalone_record["scenario"], "nav-leak");

    let all_contents = std::fs::read_to_string(&all_report).unwrap_or_else(|err| {
        panic!(
            "soak-all report file must exist: {err}\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&all_output.stdout),
            String::from_utf8_lossy(&all_output.stderr)
        )
    });
    let nav_leak_record = all_contents
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("valid JSON line"))
        .find(|record| record["scenario"] == "nav-leak")
        .unwrap_or_else(|| {
            panic!("`soak all`'s report must include a nav-leak record, got:\n{all_contents}")
        });

    assert_eq!(
        standalone_record["outcome"], nav_leak_record["outcome"],
        "nav-leak's verdict must be identical standalone and inside `soak all` — standalone: \
         {standalone_record}, inside `soak all`: {nav_leak_record}"
    );
}
