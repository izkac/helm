//! Integration test for `quickthorn-cli watch` (Task 6.3): starts a real
//! `ListingSession::open_with_watch` (real `SystemClock`, real local
//! directory + `notify`-backed watch) and prints each `ListingUpdated`
//! event as a single stable line: `ListingUpdated generation=<g> total=<t>`.
//!
//! Same rationale as `tests/ls_local.rs`/`tests/sort_filter.rs` for the
//! plain `std::process::Command` (no `assert_cmd` dependency in this
//! workspace) and the crate-wide `expect`/`unwrap` allow (this file compiles
//! as its own integration-test binary, never linked into the shipped
//! `quickthorn-cli` binary or library).
//!
//! # Why `--take 3` on a freshly-created, EMPTY temp directory
//!
//! Per the task brief: `ListingSession`'s events fire for enumeration
//! batches too, not just watch-driven changes ("partial results are also
//! listing updates" is the engine's documented design — see
//! `quickthorn_core::session`'s module docs). Enumerating an empty directory still
//! lands exactly ONE `ListingUpdated` when the (immediately-exhausted)
//! provider stream completes, so the listing events this test's `--take 3`
//! deterministically waits for are (1) the initial (empty) enumeration
//! completing, and (2) the debounced watch-patch for the file this test
//! creates afterward. The third event is the folder's one
//! `ProjectPlacesChanged` revision, which `watch` prints and counts too.
//!
//! # Race-free handshake (fix-round brief finding 1)
//!
//! A prior version of this test used a fixed 200ms sleep between spawning
//! the child and creating the file, on the theory that
//! `ListingSession::open_with_watch` registers the `notify` watcher
//! synchronously before `run_watch_local` reaches its print loop, so the
//! sleep was "just slack for process startup". That reasoning is correct
//! about the ORDERING, but a fixed sleep is still a race against however
//! long that startup actually takes on a given machine (debug binary +
//! antivirus + a loaded CI runner can all stretch it well past 200ms). If
//! the child lost that race, `list()` would already see the created file
//! during its OWN enumeration pass, and enumeration alone emits two
//! `ListingUpdated` events (one per landed batch, one for stream-end) that
//! satisfy every assertion this test previously made — a flaky-green test
//! that never actually exercises the watcher. Verified by reproduction:
//! creating the file BEFORE the child even spawns (a worse case than losing
//! a 200ms race) still passed every previous assertion, with the very FIRST
//! event already reporting `total == 1`.
//!
//! The fix replaces the timing guess with a handshake: read the child's
//! FIRST stdout line *before* creating the file, then create the file, then
//! read the second line. `run_watch_local` only reaches its print loop
//! after `open_with_watch` returned, which is strictly after
//! `watcher.watch()` succeeded (`crates/quickthorn-core/src/session.rs` ~292-306,
//! `crates/quickthorn-vfs/src/local.rs` ~188) — so the first line arriving on
//! stdout IS proof the watcher is armed, not a timing guess. This test also
//! asserts the first event's `total == 0` (the module doc's original
//! invariant, now actually checked): if the race were ever lost despite the
//! handshake, that assertion — not just "did two lines arrive" — would
//! catch it.
//!
//! Lines are read on a background thread into an `mpsc::channel`, with
//! `recv_timeout` bounding each read against the outer 15s deadline; on
//! timeout the child is killed rather than left to leak, so a genuinely
//! hung child fails this test promptly instead of hanging the suite.
//!
//! `parse_line`'s `panic!`s (crate-wide `clippy::panic` allow below, on top
//! of the usual `expect`/`unwrap` allow — same rationale as
//! `tests/ls_local.rs`'s doc comment: the workspace's `clippy.toml` only
//! auto-exempts `#[test]`-attributed functions, not plain helper functions)
//! turn a malformed line into an immediate, readable test failure rather
//! than a confusing downstream assertion mismatch.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

/// One line of this test's parsed `ListingUpdated generation=<g> total=<t>`
/// output.
struct ParsedLine {
    generation: u64,
    total: u64,
}

fn parse_line(line: &str) -> ParsedLine {
    let rest = line
        .strip_prefix("ListingUpdated generation=")
        .unwrap_or_else(|| panic!("unexpected line format (missing prefix): {line}"));
    let (gen_str, total_str) = rest
        .split_once(" total=")
        .unwrap_or_else(|| panic!("unexpected line format (missing ` total=`): {line}"));
    ParsedLine {
        generation: gen_str
            .parse()
            .unwrap_or_else(|e| panic!("generation must parse as u64 in {line:?}: {e}")),
        total: total_str
            .trim()
            .parse()
            .unwrap_or_else(|e| panic!("total must parse as u64 in {line:?}: {e}")),
    }
}

/// Spawn a background reader thread over `child`'s piped stdout, forwarding
/// each non-empty trimmed line onto the returned channel. The thread exits
/// (dropping the sender) at EOF or on a read error, so a disconnected
/// channel on the receiving end is itself meaningful ("the child's stdout
/// closed").
fn spawn_line_reader(child: &mut Child) -> Receiver<String> {
    let stdout = child.stdout.take().expect("child stdout must be piped");
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => return, // EOF
                Ok(_) => {
                    let trimmed = line.trim_end();
                    if !trimmed.is_empty() && tx.send(trimmed.to_owned()).is_err() {
                        return; // receiver gone
                    }
                }
                Err(_) => return,
            }
        }
    });
    rx
}

/// Receive one line before `deadline`, killing `child` and failing with a
/// clear message on timeout — the bounded-deadline half of the race-free
/// handshake (module docs): a hung child must fail this test promptly, not
/// hang the suite.
fn recv_line_or_kill(
    child: &mut Child,
    rx: &Receiver<String>,
    deadline: Instant,
    what: &str,
) -> String {
    match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(line) => line,
        Err(RecvTimeoutError::Timeout) => {
            let _ = child.kill();
            // Reap it: a killed child stays a zombie until waited on.
            let _ = child.wait();
            panic!("{what} did not arrive before the 15s deadline");
        }
        Err(RecvTimeoutError::Disconnected) => {
            let _ = child.kill();
            // Reap it: a killed child stays a zombie until waited on.
            let _ = child.wait();
            panic!("{what}: child's stdout closed before this line arrived");
        }
    }
}

/// `watch` prints every event the workspace bus carries for the pane, and
/// `--take` counts them all. Opening a folder also publishes one
/// `ProjectPlacesChanged` for the pane (project places, 2026-11-07), so the
/// bounded run is three events: the empty listing, that project-places
/// revision, and the watch patch. Its position relative to the listings is
/// not part of the contract, so it is set aside wherever it lands.
const PROJECT_PLACES_PREFIX: &str = "ProjectPlacesChanged pane=left ";

/// The next `ListingUpdated` line, setting project-places lines aside.
fn next_listing_line(
    child: &mut Child,
    rx: &Receiver<String>,
    deadline: Instant,
    what: &str,
    project_places: &mut Vec<String>,
) -> String {
    loop {
        let line = recv_line_or_kill(child, rx, deadline, what);
        if line.starts_with(PROJECT_PLACES_PREFIX) {
            project_places.push(line);
        } else {
            return line;
        }
    }
}

#[test]
fn watch_bounded_take_three_observes_create_and_exits_zero() {
    let dir = tempfile::tempdir().expect("tempdir");
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut project_places = Vec::new();

    let mut child = quickthorn_cli()
        .args([
            "watch",
            dir.path().to_str().expect("utf8 temp path"),
            "--take",
            "3",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("quickthorn-cli watch must spawn");

    let lines = spawn_line_reader(&mut child);

    // Handshake step 1: the FIRST printed line can only exist once
    // `run_watch_local` has reached its print loop, which is strictly after
    // `open_with_watch` (and therefore the real `notify` watcher's
    // `watch()` call) returned — see module docs. This line arriving IS
    // proof the watcher is armed; no sleep-based guess involved.
    let first_line = next_listing_line(
        &mut child,
        &lines,
        deadline,
        "the first ListingUpdated line (empty-enumeration-complete)",
        &mut project_places,
    );
    let first = parse_line(&first_line);
    assert_eq!(
        first.total, 0,
        "the initial enumeration of an empty directory must report total == 0, got: {first_line}"
    );

    // Handshake step 2: only now — provably after the watcher is armed — is
    // the file created.
    fs::write(dir.path().join("new_file.txt"), b"hello").expect("create file must succeed");

    let second_line = next_listing_line(
        &mut child,
        &lines,
        deadline,
        "the second ListingUpdated line (the watch patch)",
        &mut project_places,
    );
    let second = parse_line(&second_line);
    if project_places.is_empty() {
        let line = recv_line_or_kill(
            &mut child,
            &lines,
            deadline,
            "the folder's ProjectPlacesChanged line",
        );
        assert!(
            line.starts_with(PROJECT_PLACES_PREFIX),
            "the third event must be the folder's project-places revision, got: {line}"
        );
        project_places.push(line);
    }
    assert_eq!(
        project_places.len(),
        1,
        "opening one folder publishes exactly one project-places revision: {project_places:?}"
    );

    // `--take 3` must mean exactly 3: no further line should arrive (either
    // a timeout waiting for a fourth line, or the channel disconnecting
    // because the child's stdout closed after exit, are both the expected,
    // passing outcomes here).
    match lines.recv_timeout(Duration::from_millis(500)) {
        Ok(extra) => panic!("expected exactly 3 lines, got a fourth: {extra}"),
        Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => {}
    }

    // Bounded wait for the child to exit: `Child::wait` has no built-in
    // timeout, so wait on a background thread and join via a
    // `recv_timeout`-bounded channel instead of ever blocking the test
    // thread indefinitely on a hung/never-exiting child.
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let result = child.wait_with_output();
        let _ = tx.send(result);
    });

    let output = rx
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .expect("quickthorn-cli watch --take 3 must exit within the 15s deadline")
        .expect("waiting on the child process must succeed");

    assert!(
        output.status.success(),
        "expected exit 0, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );

    // Monotonically increasing generation across the two printed events.
    assert!(
        second.generation > first.generation,
        "generation must strictly increase across events, got: {}, {}",
        first.generation,
        second.generation
    );

    // Exact, not `>= 1`: the first-line handshake above already proved the
    // directory was empty at enumeration (`first.total == 0`), and exactly
    // one file is created afterwards, so the count is deterministic — no
    // coalescing tolerance is needed once the ordering is pinned down.
    assert_eq!(
        second.total, 1,
        "the second event must report exactly the one created file, got: {}",
        second.total
    );
}
