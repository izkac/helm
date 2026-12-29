//! Integration tests for `soak watch-storm` (Forge group 4 of
//! `phase-7-soak-release-gate`): the second real soak scenario, exercised
//! through the built binary exactly like `tests/soak_copy_tree.rs` does for
//! `copy-tree`.
//!
//! Every test here drives the REAL scenario — a real `quickthorn_vfs::LocalProvider`
//! watched by the real `notify`/inotify backend, a real
//! `quickthorn_core::ListingSession::open_with_watch`, and a real churn-writer
//! thread performing real filesystem operations — at hidden, test-only
//! "micro" scale (`QUICKTHORN_SOAK_WATCH_STORM_MICRO_*`) so this runs in seconds
//! instead of at smoke/full scale. No test here ever passes `--profile
//! full`, or drives `--profile smoke`'s real 20s/10k-events/s scale — see
//! `src/soak/watch_storm.rs`'s module doc comment for why the hidden env
//! knobs exist instead of CLI flags.
//!
//! # `QUICKTHORN_SOAK_WATCH_STORM_OP_DELAY_MICROS` in most tests below (F73, fixed)
//!
//! **Load-bearing finding, historical — now fixed, kept for context.** The
//! production watch-patch debounce (`crates/quickthorn-core/src/session.rs`'s
//! `watch_worker_loop`) used to flush a coalesced batch only after the
//! injected clock observed `DEBOUNCE` (~50ms) of CONTINUOUS SILENCE since
//! the last raw backend event — a trailing-edge debounce with no
//! periodic/max-age flush (unlike the same file's enumeration worker, which
//! has exactly that backstop via `MAX_BATCH_AGE`). A churn generator running
//! flat-out with no artificial delay (this scenario's own production
//! default, matching the spec's literal "target 10,000 events/s") produces a
//! new raw event roughly every 100 microseconds at true target rate — three
//! orders of magnitude below the debounce window — so `pending` never got a
//! genuine 50ms quiet gap and the batch never flushed for as long as the
//! storm kept going. Confirmed empirically while building this suite: a
//! flat-out micro storm (zero op delay) reliably drove the scenario's OWN
//! liveness assertion to a genuine, correct FAIL — `ListingUpdated`
//! generation stayed pinned across tens of thousands of real churn
//! operations. That was the scenario working exactly as designed (spec:
//! "invalidations continue to arrive throughout the storm" — SHALL), not a
//! bug in this test file.
//!
//! **Fixed** (finding F73's own change): `watch_worker_loop` now has
//! `WATCH_MAX_BATCH_AGE`, mirroring the enumeration worker's `MAX_BATCH_AGE`
//! backstop — a non-empty batch flushes once it has been open that long,
//! however continuously events keep arriving. See
//! [`full_throttle_micro_watch_storm_passes_liveness`] below: it drives the
//! REAL scenario at full throttle (no `OP_DELAY_MICROS` pacing at all) and
//! asserts liveness now PASSes — the direct proof the starvation is gone.
//! Every OTHER test below still paces the churn generator well above the
//! debounce window (`OP_DELAY_MICROS` >> 50ms); that pacing was never about
//! working around the bug (the fix makes full-throttle safe too) — it keeps
//! those tests' unrelated assertions (achieved-rate recording, report
//! shape, recovery latency) decoupled from watch-pipeline timing, proving
//! the REST of the scenario's machinery (liveness bookkeeping, recovery,
//! RSS/listing metrics, report line) exactly as `soak copy-tree`'s micro
//! tests prove its own machinery at a scale far from the real budget's
//! calibration.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::process::{Command, Output};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

/// A handful of slots — enough to exercise create/modify/rename/delete
/// churn over a genuinely bounded, genuinely multi-file set without paying
/// for many inotify-relevant filesystem entries (Forge constraint: "keep
/// watcher counts small in tests" — this scenario only ever arms 1-2 real
/// watchers regardless of slot count, but a small set keeps the churn
/// itself modest too).
const MICRO_SET_SIZE: &str = "5";

/// Well above `DEBOUNCE` (~50ms) — see this file's module doc comment for
/// why every test needs this to observe genuine delivery.
const PACED_OP_DELAY_MICROS: &str = "60000";

/// Short enough to keep the suite fast, long enough for several liveness
/// windows and multiple paced churn ops to land.
const MICRO_STORM_MS: &str = "1200";

const EXIT_PASS: i32 = 0;
const EXIT_FAIL: i32 = 1;

fn exit_code(output: &Output) -> i32 {
    output
        .status
        .code()
        .unwrap_or_else(|| panic!("process must exit with a code, not a signal"))
}

fn base_envs() -> Vec<(&'static str, &'static str)> {
    vec![
        ("QUICKTHORN_SOAK_WATCH_STORM_MICRO_STORM_MS", MICRO_STORM_MS),
        ("QUICKTHORN_SOAK_WATCH_STORM_MICRO_SET_SIZE", MICRO_SET_SIZE),
        (
            "QUICKTHORN_SOAK_WATCH_STORM_OP_DELAY_MICROS",
            PACED_OP_DELAY_MICROS,
        ),
    ]
}

// -- (c) happy micro run: PASS, JSONL line carries achieved rate + tmpfs --

#[test]
fn micro_watch_storm_passes_and_report_carries_achieved_rate_and_tmpfs() {
    let dir = tempfile::tempdir().expect("tempdir must succeed");
    let report_path = dir.path().join("report.jsonl");

    let mut cmd = quickthorn_cli();
    cmd.args([
        "soak",
        "watch-storm",
        "--check",
        "--report",
        report_path.to_str().expect("utf8 path"),
    ]);
    for (key, value) in base_envs() {
        cmd.env(key, value);
    }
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
        stdout.contains("watch-storm-recovery-latency-ms"),
        "report line must name the recovery-latency metric, got:\n{stdout}"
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
    assert_eq!(parsed["scenario"], "watch-storm");
    assert_eq!(parsed["outcome"], "pass");

    let note = parsed["note"]
        .as_str()
        .expect("a PASS run must still carry a note");
    assert!(
        note.contains("achieved rate"),
        "report note must carry the achieved rate, got: {note}"
    );
    assert!(
        note.contains("tmpfs:"),
        "report note must carry the tmpfs flag, got: {note}"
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
    for expected in [
        "watch-storm-rss-growth-bytes",
        "watch-storm-listing-size-growth",
        "watch-storm-recovery-latency-ms",
    ] {
        assert!(
            metric_names.contains(&expected),
            "metrics must include `{expected}`, got: {metric_names:?}"
        );
    }
}

// -- (b) achieved-rate shortfall alone does NOT fail --

#[test]
fn achieved_rate_shortfall_does_not_fail_and_is_recorded() {
    let dir = tempfile::tempdir().expect("tempdir must succeed");
    let report_path = dir.path().join("report.jsonl");

    let mut cmd = quickthorn_cli();
    cmd.args([
        "soak",
        "watch-storm",
        "--check",
        "--report",
        report_path.to_str().expect("utf8 path"),
    ]);
    for (key, value) in base_envs() {
        cmd.env(key, value);
    }
    let output = cmd
        .output()
        .expect("quickthorn-cli binary must spawn and run to completion");

    assert_eq!(
        exit_code(&output),
        EXIT_PASS,
        "an achieved rate far below the 10k target must not, by itself, fail the scenario \
         (spec: \"Achieved rate is recorded honestly\"), stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let contents = std::fs::read_to_string(&report_path).expect("report file must exist");
    let parsed: serde_json::Value =
        serde_json::from_str(contents.lines().next().expect("one line")).expect("parses");
    assert_eq!(parsed["outcome"], "pass");
    let note = parsed["note"].as_str().expect("note must be a string");
    assert!(
        note.contains("achieved rate"),
        "note must record the achieved rate, got: {note}"
    );
    assert!(
        note.contains("target 10000 events/s"),
        "note must record the target rate alongside the achieved one, got: {note}"
    );

    // The paced generator (60ms between ops) cannot plausibly reach
    // anywhere near the 10k/s target — pull the achieved figure out of the
    // note and assert it is genuinely far below target, so this test would
    // fail if the generator were secretly running unpaced.
    let achieved: f64 = note
        .split("achieved rate ")
        .nth(1)
        .and_then(|rest| rest.split(' ').next())
        .and_then(|num| num.parse().ok())
        .expect("note must carry a parseable achieved-rate number");
    assert!(
        achieved < 100.0,
        "a 60ms-paced generator must achieve well under 100 events/s, got {achieved}"
    );
}

// -- (a) recovery deadline forced to zero: FAIL naming the recovery metric --

#[test]
fn recovery_deadline_forced_to_zero_fails_naming_the_recovery_metric() {
    let mut cmd = quickthorn_cli();
    cmd.args(["soak", "watch-storm", "--check"]);
    for (key, value) in base_envs() {
        cmd.env(key, value);
    }
    cmd.env("QUICKTHORN_SOAK_WATCH_STORM_RECOVERY_DEADLINE_MS", "0");
    let output = cmd
        .output()
        .expect("quickthorn-cli binary must spawn and run to completion");

    assert_eq!(
        exit_code(&output),
        EXIT_FAIL,
        "a zero recovery deadline must fail the process under --check, stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("watch-storm-recovery-latency-ms") && stderr.contains("budget violated"),
        "stderr must name the violated recovery-latency metric, got:\n{stderr}"
    );
}

/// Anti-no-op pair: the identical micro run WITHOUT the forced-zero
/// deadline must PASS — proves the FAIL above comes from the deadline
/// override, not from the scenario being unconditionally broken.
#[test]
fn without_the_forced_zero_deadline_the_same_micro_run_passes() {
    let mut cmd = quickthorn_cli();
    cmd.args(["soak", "watch-storm", "--check"]);
    for (key, value) in base_envs() {
        cmd.env(key, value);
    }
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

// -- (d) full-throttle micro storm: liveness now PASSes (F73, fixed) --

/// Deliberately tiny: `run_watch_storm`'s liveness loop always runs at
/// least one full `window + LIVENESS_GRACE` cycle (`src/soak/watch_storm.rs`
/// — the storm-duration check happens only BETWEEN iterations, never
/// mid-sleep), so this floor is reached regardless of how small
/// `MICRO_STORM_MS` is set below it. Keeping the knob at this floor is
/// deliberate, not a compromise: at true unpaced full-throttle rate on a
/// fast host, a longer storm keeps generating real churn (and real RSS
/// growth) well past what one liveness cycle needs to observe the
/// max-batch-age backstop firing — this test's job is that one proof, not
/// a sustained-throughput RSS budget (which the smoke/full profiles, not
/// this file, calibrate against the spec's literal 10k events/s target).
const FULL_THROTTLE_STORM_MS: &str = "10";

/// The direct proof that finding F73 is fixed: the REAL scenario, REAL
/// `notify`/inotify backend, driven at genuine full throttle via the
/// `QUICKTHORN_SOAK_WATCH_STORM_UNPACED` knob — the churn writer runs as fast as
/// the host allows, the exact "target 10,000 events/s" production shape the
/// spec describes and this file's module doc comment explains in detail.
///
/// A calibration fix (group 7b) made the production default a PACED
/// generator (`ChurnPacing::Paced`, `src/soak/watch_storm.rs`'s module doc
/// comment: a real smoke run measured the OLD unpaced default at 101,030
/// events/s, ~10x target, invalidating the RSS budget), so "no override at
/// all" no longer means full throttle the way it used to — `UNPACED` is now
/// the explicit, named way to ask for it, kept test-only exactly because
/// production never wants it (see `ChurnPacing::Unpaced`'s doc comment).
///
/// Before `watch_worker_loop` grew its `WATCH_MAX_BATCH_AGE` backstop, this
/// exact configuration deterministically FAILed liveness (confirmed while
/// building the original scenario, per this file's module doc comment) —
/// this test flips that role: full throttle must now PASS. The red-path
/// proof that a genuine liveness/recovery FAIL is still reachable stays
/// covered by `recovery_deadline_forced_to_zero_fails_naming_the_recovery_metric`
/// above, which drives the recovery-deadline knob rather than the pacing
/// knob — this test's only job is "full throttle no longer starves".
#[test]
fn full_throttle_micro_watch_storm_passes_liveness() {
    let mut cmd = quickthorn_cli();
    cmd.args(["soak", "watch-storm", "--check"]);
    cmd.env(
        "QUICKTHORN_SOAK_WATCH_STORM_MICRO_STORM_MS",
        FULL_THROTTLE_STORM_MS,
    );
    cmd.env("QUICKTHORN_SOAK_WATCH_STORM_MICRO_SET_SIZE", MICRO_SET_SIZE);
    cmd.env("QUICKTHORN_SOAK_WATCH_STORM_UNPACED", "1");
    // No OP_DELAY_MICROS override either way, and UNPACED wins over it even
    // if the ambient environment happened to carry one from an unrelated
    // run (see `apply_micro_overrides`'s doc comment on precedence).
    cmd.env_remove("QUICKTHORN_SOAK_WATCH_STORM_OP_DELAY_MICROS");
    let output = cmd
        .output()
        .expect("quickthorn-cli binary must spawn and run to completion");

    assert_eq!(
        exit_code(&output),
        EXIT_PASS,
        "a full-throttle micro storm must PASS liveness now that watch_worker_loop has a \
         max-batch-age backstop (F73) -- ListingUpdated delivery must no longer starve under \
         sustained sub-debounce churn, stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
