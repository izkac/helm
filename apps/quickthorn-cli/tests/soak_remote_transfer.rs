//! Integration tests for `soak remote-transfer` (Forge group 6 of
//! `phase-7-soak-release-gate`): the fourth and final real soak scenario,
//! exercised through the built binary exactly like `tests/soak_copy_tree.rs`
//! does for `copy-tree`.
//!
//! Every test here drives the REAL scenario — a real embedded SFTP fixture
//! (`quickthorn_vfs::sftp_fixture::FixtureServer`), a real cross-mount, and a real
//! copy through the operation queue (`quickthorn_ops::Engine`) — at hidden,
//! test-only "micro" scale (`QUICKTHORN_SOAK_REMOTE_TRANSFER_MICRO_*`) so this
//! runs in seconds instead of at smoke/full scale (a "2 minute smoke" run
//! is explicitly NOT a test — see `src/soak/remote_transfer.rs`'s module
//! doc comment and this group's Forge brief). No test here ever passes
//! `--profile full`, or drives `--profile smoke`'s real ~2-minute scale.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::process::{Command, Output};
use std::sync::Mutex;

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

const EXIT_PASS: i32 = 0;
const EXIT_FAIL: i32 = 1;

fn exit_code(output: &Output) -> i32 {
    output
        .status
        .code()
        .unwrap_or_else(|| panic!("process must exit with a code, not a signal"))
}

/// Every test here spawns a real embedded SFTP fixture plus (for the
/// stalled-job FAIL test) a disconnect timer thread that deliberately
/// hammers reconnect attempts as fast as it can. `cargo test`'s default
/// parallelism runs these three test functions concurrently on separate
/// threads of the SAME process; that relentless-cadence test competing for
/// CPU with the happy-path test's own timing-sensitive reconnect margins
/// caused observed flakiness (a real reconnect occasionally needed more
/// than the happy path's progress deadline purely from being starved of
/// CPU by its noisy neighbor). Serializing the three with a process-wide
/// mutex — never held across a whole test suite, only for the duration of
/// one test's real CLI subprocess — removes that shared-machine contention
/// as a variable, the same way a flaky shared-resource integration suite
/// elsewhere in this repo would be fixed.
static SERIAL: Mutex<()> = Mutex::new(());

fn serialized() -> std::sync::MutexGuard<'static, ()> {
    SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

// -- (b) happy micro run: PASS, hashes verified, disconnects-survived recorded --

#[test]
fn happy_micro_run_passes_with_hashes_verified_and_disconnects_recorded() {
    let _guard = serialized();
    let dir = tempfile::tempdir().expect("tempdir must succeed");
    let report_path = dir.path().join("report.jsonl");

    let output = quickthorn_cli()
        .args([
            "soak",
            "remote-transfer",
            "--check",
            "--report",
            report_path.to_str().expect("utf8 path"),
        ])
        // A safety-net duration well above what a handful of tiny cycles
        // need; the loop stops as soon as the deadline elapses, so this is
        // an upper bound, not the expected wall time.
        .env("QUICKTHORN_SOAK_REMOTE_TRANSFER_MICRO_DURATION_MS", "900")
        // A handful of forced disconnects within the run — brief 6.3(b):
        // "short duration, 1-2 forced disconnects" (this scenario's own
        // per-cycle round trip against the embedded fixture is not
        // instantaneous, so a 500ms cadence over a sub-second run lands a
        // small, bounded number of disconnects, not a large one).
        .env(
            "QUICKTHORN_SOAK_REMOTE_TRANSFER_MICRO_DISCONNECT_INTERVAL_MICROS",
            "500000",
        )
        // Generous vs. the real reconnect backoff schedule (~1.5s worst
        // case per affected low-level call) plus CI jitter slack and the
        // rare case where more than one of a job's several provider calls
        // each land their own disconnect — this run must NOT trip the
        // stall guard on ordinary, recoverable disconnects.
        .env(
            "QUICKTHORN_SOAK_REMOTE_TRANSFER_MICRO_PROGRESS_DEADLINE_MS",
            "20000",
        )
        .env(
            "QUICKTHORN_SOAK_REMOTE_TRANSFER_MICRO_PAYLOAD_BYTES",
            "65536",
        )
        .env("QUICKTHORN_SOAK_REMOTE_TRANSFER_MICRO_SLOT_COUNT", "1")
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
    for metric in [
        "remote-transfer-hash-mismatches",
        "remote-transfer-stalled-jobs",
        "remote-transfer-terminal-errors",
    ] {
        assert!(
            stdout.contains(metric) && stdout.contains("OK"),
            "expected an OK report line for `{metric}`, got:\n{stdout}"
        );
    }

    let contents = std::fs::read_to_string(&report_path).expect("report file must exist");
    let lines: Vec<&str> = contents.lines().collect();
    assert_eq!(
        lines.len(),
        1,
        "one run must append exactly one line, got:\n{contents}"
    );
    let parsed: serde_json::Value =
        serde_json::from_str(lines[0]).expect("the appended line must parse as JSON");
    assert_eq!(parsed["scenario"], "remote-transfer");
    assert_eq!(parsed["outcome"], "pass");

    let metrics = parsed["metrics"]
        .as_array()
        .expect("metrics must be an array");
    assert_eq!(
        metrics.len(),
        3,
        "expected exactly 3 metrics, got: {parsed}"
    );
    for metric in metrics {
        assert_eq!(
            metric["measured"].as_f64(),
            Some(0.0),
            "every metric must measure 0 on a clean happy-path run, got: {metric}"
        );
    }

    let note = parsed["note"]
        .as_str()
        .expect("a PASS run must still carry an informational note");
    assert!(
        !note.contains("disconnects forced 0;"),
        "the happy-path run must force at least one disconnect (brief 6.3(b): 1-2 forced \
         disconnects), got note: {note}"
    );
    assert!(
        note.contains("cycles completed") && note.contains("bytes transferred"),
        "note must record the honest, measured cycle/byte counts, got: {note}"
    );
}

// -- (a) FAIL path: kept disconnected past the progress deadline -> stalled-job FAIL --

/// Disconnect cadence far faster than `SftpConnection::reconnect_with_backoff`
/// can ever recover within (its own schedule is bounded, ~1.5s worst case;
/// a 5ms cadence relentlessly kills every fresh session before real
/// progress can land), paired with a short progress deadline so this
/// scenario's own no-stalled-job guard fires quickly and deterministically
/// rather than waiting for the full run duration.
#[test]
fn kept_disconnected_past_the_progress_deadline_fails_naming_the_stalled_phase() {
    let _guard = serialized();
    let output = quickthorn_cli()
        .args(["soak", "remote-transfer", "--check"])
        // Safety-net upper bound; the outer loop stops the instant a stall
        // is detected, well before this elapses.
        .env("QUICKTHORN_SOAK_REMOTE_TRANSFER_MICRO_DURATION_MS", "8000")
        .env(
            "QUICKTHORN_SOAK_REMOTE_TRANSFER_MICRO_DISCONNECT_INTERVAL_MICROS",
            "200",
        )
        .env(
            "QUICKTHORN_SOAK_REMOTE_TRANSFER_MICRO_PROGRESS_DEADLINE_MS",
            "200",
        )
        .env(
            "QUICKTHORN_SOAK_REMOTE_TRANSFER_MICRO_PAYLOAD_BYTES",
            "65536",
        )
        .env("QUICKTHORN_SOAK_REMOTE_TRANSFER_MICRO_SLOT_COUNT", "2")
        .output()
        .expect("quickthorn-cli binary must spawn and run to completion");

    assert_eq!(
        exit_code(&output),
        EXIT_FAIL,
        "a fixture kept disconnected past the progress deadline must FAIL the process under \
         --check, stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("remote-transfer-stalled-jobs") && stderr.contains("budget violated"),
        "stderr must name the violated stalled-jobs metric, got:\n{stderr}"
    );
    assert!(
        stderr.contains("STALLED") && stderr.contains("phase: transfer"),
        "stderr must name the phase (transfer) where progress stopped, got:\n{stderr}"
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("remote-transfer-stalled-jobs") && stdout.contains("OVER BUDGET"),
        "the stalled-jobs metric's report line must show OVER BUDGET, got:\n{stdout}"
    );
    assert!(
        !stdout.to_uppercase().contains("PASS"),
        "a FAILed run must never print a PASS-shaped line, got:\n{stdout}"
    );
}

/// Anti-no-op pair: the identical micro configuration WITHOUT the
/// relentless disconnect cadence (a single, recoverable disconnect instead)
/// must NOT report a stall — proves the FAIL above comes from the
/// deliberately-unrecoverable cadence, not from the stalled-jobs metric
/// being unconditionally tripped.
#[test]
fn without_the_relentless_cadence_the_same_micro_scale_does_not_stall() {
    let _guard = serialized();
    let output = quickthorn_cli()
        .args(["soak", "remote-transfer", "--check"])
        .env("QUICKTHORN_SOAK_REMOTE_TRANSFER_MICRO_DURATION_MS", "600")
        .env(
            "QUICKTHORN_SOAK_REMOTE_TRANSFER_MICRO_DISCONNECT_INTERVAL_MICROS",
            "10000000",
        )
        .env(
            "QUICKTHORN_SOAK_REMOTE_TRANSFER_MICRO_PROGRESS_DEADLINE_MS",
            "200",
        )
        .env(
            "QUICKTHORN_SOAK_REMOTE_TRANSFER_MICRO_PAYLOAD_BYTES",
            "65536",
        )
        .env("QUICKTHORN_SOAK_REMOTE_TRANSFER_MICRO_SLOT_COUNT", "2")
        .output()
        .expect("quickthorn-cli binary must spawn and run to completion");

    assert_eq!(
        exit_code(&output),
        EXIT_PASS,
        "no disconnect at all within the run must never trip the stalled-jobs guard, \
         stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.contains("STALLED"),
        "an uninterrupted run must never report a stall, got:\n{stderr}"
    );
}
