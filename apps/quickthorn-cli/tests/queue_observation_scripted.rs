//! Task 3.3 (`workspace-operations-redesign`, group 3): proof that the four
//! new observation queries — `Query::QueueSummary`, `Query::QueueWindow`,
//! `Query::TransferDetail`, `Query::FileOutcomeWindow` — and
//! `Command::AcknowledgeIssues` round-trip **truthfully** through the CLI's
//! existing headless workspace-session grammar (`query-api <JSON Query>` /
//! `command <JSON Command>`), against a real in-process engine driving a real
//! copy.
//!
//! `measured:` the brief's coordinator note that these four queries and the
//! acknowledgement command are *already* reachable through `query-api`/
//! `command` with no new grammar (`apps/quickthorn-cli/src/lib.rs`'s
//! `parse_directive`/`run_workspace_with_queue`, unguarded, predate this
//! task). Nothing here adds a subcommand or a new stdin verb — see this
//! crate's `AGENTS.md`/the group-03cd-cli brief for why a parallel grammar
//! would be redundant. What this file proves is that the wire *answers*
//! (serialization, dispatch, and the typed error mapping for an unknown job
//! and an oversize window) are correct at the actual product entry point,
//! not merely at `quickthorn-core`'s dispatch-table level
//! (`crates/quickthorn-core/tests/observation_contracts.rs`).
//!
//! Every script here spawns the real `quickthorn-cli` binary (`CARGO_BIN_EXE_quickthorn-cli`),
//! exactly like `apps/quickthorn-cli/tests/workspace_file_ops.rs` and
//! `apps/quickthorn-cli/tests/workspace_dispatch_errors.rs` already do for this same
//! grammar — the technique those (guarded, unedited) files establish, not a
//! new one. `tests/queue_ops.rs` deliberately avoids spawning a binary because
//! its subject is `QueueSession`'s library entry points; this file's subject
//! is the stdin *grammar* itself, which only a real process reads.
//!
//! No sleep, no wall-clock wait: every job here either runs to completion
//! before the next directive (`file.copy` is settled by
//! `settle_workspace_queue` before the script's next line runs) or is refused
//! before an engine is ever consulted (the oversize-window and unknown-job
//! cases), so there is nothing to hold mid-flight and nothing to race.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

/// `inbox` (with one file) and `outbox` (empty) — sorted so `{"index":0}` is
/// `inbox` and `{"index":1}` is `outbox`, exactly the ordering assumption
/// `workspace_file_ops.rs`'s `two_directories` already documents and relies
/// on for the same reason.
fn source_and_destination() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::create_dir(dir.path().join("inbox")).expect("create inbox");
    fs::create_dir(dir.path().join("outbox")).expect("create outbox");
    fs::write(dir.path().join("inbox").join("a.txt"), b"alpha-payload").expect("write a.txt");
    dir
}

/// Left pane ends on `outbox`, right pane (active) ends on `inbox` — the same
/// dance `workspace_file_ops.rs::PANES_APART` performs, duplicated here
/// rather than imported: this file owns its own fixtures, like every other
/// integration test in this crate.
/// Index 0 is the parent entry, so `inbox` is 1 and `outbox` is 2.
const PANES_APART: &str = "exec cursor.to {\"index\":2}\n\
                           exec nav.enter\n\
                           exec panel.switch\n\
                           exec cursor.to {\"index\":1}\n\
                           exec nav.enter\n";

fn run_workspace_script(root: &Path, queue: &Path, script: &str) -> Output {
    let session_dir = tempfile::tempdir().expect("session store dir");
    let session_path = session_dir.path().join("session.toml");
    let mut child = quickthorn_cli()
        .arg("workspace")
        .arg("--root")
        .arg(root)
        .arg("--queue")
        .arg(queue)
        .arg("--session-store")
        .arg(&session_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("quickthorn-cli workspace must spawn");
    child
        .stdin
        .take()
        .expect("stdin must be piped")
        .write_all(script.as_bytes())
        .expect("write script to stdin");
    child
        .wait_with_output()
        .expect("quickthorn-cli workspace must run to completion")
}

/// Every `result: <json>` line printed, in order, parsed as
/// [`serde_json::Value`] — the shape a `query-api`/`command` directive that
/// answers with something actually prints (`json_record("result", ...)`).
fn result_values(stdout: &str) -> Vec<serde_json::Value> {
    stdout
        .lines()
        .filter_map(|line| line.strip_prefix("result: "))
        .map(|json| serde_json::from_str(json).expect("a `result:` line must be valid JSON"))
        .collect()
}

/// The scripted grammar's happy path: a real copy, then all four new queries
/// and the acknowledgement command against the job it produced, asserted both
/// on the printed answers and on the filesystem the copy actually produced.
#[test]
fn the_new_queries_and_acknowledgement_round_trip_through_query_api_and_command() {
    let dir = source_and_destination();
    let queue = tempfile::tempdir().expect("queue dir");
    let script = format!(
        "{PANES_APART}\
         exec select.pattern {{\"pattern\":\"*.txt\"}}\n\
         exec file.copy\n\
         query-api \"QueueSummary\"\n\
         query-api {{\"QueueWindow\":{{\"view\":\"History\",\"offset\":0,\"len\":10}}}}\n\
         query-api {{\"TransferDetail\":{{\"job\":1}}}}\n\
         query-api {{\"FileOutcomeWindow\":{{\"job\":1,\"offset\":0,\"len\":10}}}}\n\
         command {{\"AcknowledgeIssues\":{{\"job\":1,\"version\":0}}}}\n"
    );
    let output = run_workspace_script(dir.path(), queue.path(), &script);
    assert!(
        output.status.success(),
        "the script must succeed; stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );

    // The copy actually happened — the domain effect, not merely a printed
    // claim that it did.
    assert_eq!(
        fs::read(dir.path().join("outbox").join("a.txt")).expect("copied file must exist"),
        b"alpha-payload",
        "file.copy must have landed the real bytes before any query ran"
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    let results = result_values(&stdout);
    // Four `query-api` directives answer; `command` (`AcknowledgeIssues`)
    // answers `Ok(None)` and prints nothing — see `Command::AcknowledgeIssues`'s
    // dispatch arm.
    assert_eq!(
        results.len(),
        4,
        "expected one `result:` line per query-api directive, got:\n{}",
        String::from_utf8_lossy(&output.stdout)
    );

    let summary = &results[0];
    assert_eq!(
        summary["QueueSummary"]["counts"]["completed"], 1,
        "QueueSummary must count the completed copy, got {summary}"
    );
    assert_eq!(summary["QueueSummary"]["history_total"], 1);
    assert_eq!(summary["QueueSummary"]["active_total"], 0);

    let window = &results[1];
    let jobs = window["QueueWindow"]["jobs"]
        .as_array()
        .expect("QueueWindow.jobs must be an array");
    assert_eq!(window["QueueWindow"]["total"], 1);
    assert_eq!(jobs.len(), 1, "QueueWindow(History) must list the one job");
    assert_eq!(jobs[0]["id"], 1);
    assert_eq!(jobs[0]["state"], "Completed");

    let detail = &results[2];
    let observation = &detail["TransferDetail"];
    assert_eq!(
        observation["phase"], "Settled",
        "a finished job's phase must be Settled, got {observation}"
    );
    assert!(
        observation["current_item"].is_null(),
        "a finished job has no current item any more, got {observation}"
    );
    assert_eq!(observation["file_outcomes"]["succeeded"], 1);
    assert_eq!(observation["file_outcomes"]["skipped"], 0);
    assert_eq!(observation["file_outcomes"]["failed"], 0);
    assert_eq!(observation["file_outcomes"]["pending"], 0);
    assert_eq!(
        observation["file_outcomes"]["split_known"], true,
        "a job observed live in this process must report a real succeeded/skipped/failed split"
    );

    let outcomes = &results[3];
    let rows = outcomes["FileOutcomeWindow"]["rows"]
        .as_array()
        .expect("FileOutcomeWindow.rows must be an array");
    assert_eq!(outcomes["FileOutcomeWindow"]["total"], 1);
    assert_eq!(
        rows.len(),
        1,
        "the bounded window must return exactly the one row that exists"
    );
    assert_eq!(rows[0]["Settled"]["result"], "Succeeded");
    assert!(rows[0]["Settled"]["path"]
        .as_str()
        .expect("a settled row names its path")
        .ends_with("a.txt"));
}

/// The typed refusal a `Query::FileOutcomeWindow`/`Query::QueueWindow` over
/// [`quickthorn_api::MAX_ROW_WINDOW_LEN`] must produce **at the product boundary**
/// — the same `ApiErrorKind::WindowLenExceeded` the shared API layer raises
/// before an engine is ever consulted (`crates/quickthorn-core/src/dispatch.rs`),
/// not a CLI-specific message. No job needs to exist: the bound is checked
/// before the engine is asked, so an empty queue is enough.
#[test]
fn an_oversize_file_outcome_window_is_refused_with_the_shared_typed_bound() {
    let dir = source_and_destination();
    let queue = tempfile::tempdir().expect("queue dir");
    let output = run_workspace_script(
        dir.path(),
        queue.path(),
        "query-api {\"FileOutcomeWindow\":{\"job\":1,\"offset\":0,\"len\":200}}\n",
    );
    assert!(
        !output.status.success(),
        "a request over MAX_ROW_WINDOW_LEN must not succeed"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("WindowLenExceeded"),
        "the refusal must be the typed bound error, got: {stderr}"
    );
    assert!(
        stderr.contains("200") && stderr.contains("128"),
        "the refusal must name what was requested and the real cap, got: {stderr}"
    );
}

/// `Query::QueueWindow` is bounded by the identical cap, checked the same
/// way — proven separately because it is a different dispatch arm
/// (`crates/quickthorn-core/src/dispatch.rs`), not because the bound differs.
#[test]
fn an_oversize_queue_window_is_refused_with_the_shared_typed_bound() {
    let dir = source_and_destination();
    let queue = tempfile::tempdir().expect("queue dir");
    let output = run_workspace_script(
        dir.path(),
        queue.path(),
        "query-api {\"QueueWindow\":{\"view\":\"Active\",\"offset\":0,\"len\":200}}\n",
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("WindowLenExceeded"), "got: {stderr}");
}

/// `Query::TransferDetail`, `Query::FileOutcomeWindow` and
/// `Command::AcknowledgeIssues` all refuse a job id nothing holds with the
/// typed [`quickthorn_api::ApiErrorKind::UnknownJob`] — the error-mapping half of
/// "round-trips truthfully" the module doc promises, proven against an empty
/// queue so the refusal cannot be confused with a stale-but-once-real id.
#[test]
fn the_three_job_addressed_routes_refuse_an_unknown_job_with_the_typed_error() {
    let dir = source_and_destination();

    let cases = [
        "query-api {\"TransferDetail\":{\"job\":999}}\n",
        "query-api {\"FileOutcomeWindow\":{\"job\":999,\"offset\":0,\"len\":1}}\n",
        "command {\"AcknowledgeIssues\":{\"job\":999,\"version\":0}}\n",
    ];
    for script in cases {
        let queue = tempfile::tempdir().expect("queue dir");
        let output = run_workspace_script(dir.path(), queue.path(), script);
        assert!(
            !output.status.success(),
            "an unknown job must not be answered as if it existed, script: {script}"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("UnknownJob"),
            "script {script} must refuse with UnknownJob, got: {stderr}"
        );
    }
}

/// Regression test for the Windows orphan-pipe hang where rapid `quickthorn-cli
/// workspace` exits raced with background Git discovery (`git rev-parse
/// --show-toplevel` spawned with `CREATE_SUSPENDED`), leaving a suspended child
/// holding inherited stdout/stderr pipe handles so `wait_with_output()` hung
/// forever.
#[test]
fn rapid_short_workspace_exits_do_not_hang_on_inherited_pipes() {
    let dir = source_and_destination();
    let queue = tempfile::tempdir().expect("queue dir");
    for _ in 0..8 {
        let output = run_workspace_script(
            dir.path(),
            queue.path(),
            "query-api {\"FileOutcomeWindow\":{\"job\":1,\"offset\":0,\"len\":200}}\n",
        );
        assert!(!output.status.success());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("WindowLenExceeded"), "got: {stderr}");
    }
}
