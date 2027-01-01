//! Headless transfer confirmation and parked answers through the CLI entry points.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use clap::Parser;
use quickthorn_api::{ConflictPolicy, JobState};
use quickthorn_cli::{Cli, Commands, QueueSession};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use crate::queued_recovery;

#[test]
fn native_paused_submissions_recover_as_queued_without_questions_or_effects() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    let dst = tmp.path().join("dst");
    let queue = tmp.path().join("queue");
    for dir in [&src, &dst, &queue] {
        fs::create_dir(dir).unwrap();
    }
    let names = ["a", "b"];
    for name in names {
        fs::write(src.join(name), b"source payload").unwrap();
        fs::write(dst.join(name), b"untouched occupant").unwrap();
    }
    let jobs = queued_recovery::paused_copy_jobs(&queue, &names.map(|name| src.join(name)), &dst);
    assert_eq!(jobs.len(), names.len());
    let mut session = QueueSession::open(Some(&queue)).unwrap();
    for (job, name) in jobs.iter().zip(names) {
        let info = session.job(*job).unwrap();
        assert_eq!(info.state, JobState::Queued);
        assert!(info.awaiting_resume);
        assert!(info.parked_on.is_none());
        assert!(info.parked_failure.is_none());
        assert_eq!(info.progress.items_done, 0);
        assert_eq!(fs::read(src.join(name)).unwrap(), b"source payload");
        assert_eq!(fs::read(dst.join(name)).unwrap(), b"untouched occupant");
    }
    assert!(session.recover(true).is_err());
    for job in jobs {
        assert_eq!(session.job(job).unwrap().state, JobState::AwaitingDecision);
    }
    for name in names {
        assert_eq!(fs::read(dst.join(name)).unwrap(), b"untouched occupant");
    }
}

/// Runs on a thread with the stack `run_main` gives every command. A test's own
/// thread has 2 MiB, which a Windows debug build overflows.
fn answer(args: &[&str], queue: &Path) -> Result<String, quickthorn_cli::CliError> {
    let mut argv = vec!["quickthorn-cli", "queue"];
    argv.extend_from_slice(args);
    argv.extend(["--queue", queue.to_str().expect("queue text")]);
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn_scoped(scope, || {
                let cli = Cli::try_parse_from(argv).expect("public queue grammar");
                let Commands::Queue { action } = cli.command else {
                    panic!("queue")
                };
                quickthorn_cli::run_queue(action)
            })
            .expect("command thread")
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

fn assert_reopened_copy_undo(
    session: &mut QueueSession,
    queue: &Path,
    answered_job: quickthorn_api::JobId,
) {
    let info = session.undo_status().unwrap();
    assert_eq!(info.source_job_id, Some(answered_job));
    assert_eq!(info.operation_label.as_deref(), Some("copy"));
    // LocalProvider supplies strong identities on Linux and Windows NTFS
    // (ADR-0150); elsewhere an honest durable Unavailable barrier remains.
    assert_eq!(
        info.state,
        if cfg!(any(target_os = "linux", windows)) {
            quickthorn_api::UndoState::Ready
        } else {
            quickthorn_api::UndoState::Unavailable
        }
    );
    match quickthorn_ops::replay(queue.join("queue.jsonl"))
        .unwrap()
        .undo
    {
        quickthorn_ops::RecoveredUndo::Ready(receipt) => {
            assert_eq!(info.state, quickthorn_api::UndoState::Ready);
            assert_eq!(receipt.source_job_id(), answered_job);
            assert_eq!(receipt.origin(), quickthorn_ops::UndoOrigin::Copy);
            assert_eq!(receipt.effects().len(), 1);
        }
        quickthorn_ops::RecoveredUndo::Unavailable(barrier) => {
            assert_eq!(info.state, quickthorn_api::UndoState::Unavailable);
            assert_eq!(barrier.source_job_id(), answered_job);
            assert_eq!(barrier.origin(), quickthorn_ops::UndoOrigin::Copy);
            assert!(!barrier.reason().is_empty());
            assert_eq!(info.disabled_reason.as_deref(), Some(barrier.reason()));
        }
        other => panic!("answered copy must retain its durable undo result: {other:?}"),
    }
}

#[test]
fn answer_grammar_is_separate_and_preserves_legacy_policy_answers() {
    for args in [
        vec![
            "resolve-named",
            "7",
            "--name",
            "  chosen name",
            "--generation",
            "3",
        ],
        vec!["resolve-failure", "7", "--decision", "retry"],
        vec!["resolve-failure", "7", "--decision", "skip"],
        vec![
            "resolve-failure",
            "7",
            "--decision",
            "skip-all",
            "--generation",
            "4",
        ],
        vec!["resolve-failure", "7", "--decision", "abort"],
        vec!["resolve", "7", "--decision", "rename", "--all"],
    ] {
        assert!(Cli::try_parse_from(
            [
                vec!["quickthorn-cli", "queue"],
                args,
                vec!["--queue", "unused"]
            ]
            .concat()
        )
        .is_ok());
    }
    for args in [
        vec!["resolve-named", "7", "--name", "x", "--all"],
        vec!["resolve-named", "7", "--name", "x", "--decision", "skip"],
        vec!["resolve-failure", "7", "--decision", "retry", "--all"],
        vec!["resolve-failure", "7", "--decision", "ask"],
        vec!["resolve-failure", "7", "--decision", "skip", "--name", "x"],
        vec![
            "resolve-failure",
            "7",
            "--decision",
            "skip",
            "--generation",
            "-1",
        ],
    ] {
        assert!(Cli::try_parse_from(
            [
                vec!["quickthorn-cli", "queue"],
                args,
                vec!["--queue", "unused"]
            ]
            .concat()
        )
        .is_err());
    }
}

#[test]
fn standalone_named_answer_reopens_question_reparks_then_copies_exact_name() {
    let tmp = tempfile::tempdir().expect("fixture");
    let src = tmp.path().join("src");
    let dst = tmp.path().join("dst");
    let queue = tmp.path().join("queue");
    for dir in [&src, &dst, &queue] {
        fs::create_dir(dir).expect("dir");
    }
    let payload = b"selected source bytes";
    fs::write(src.join("a"), payload).expect("source");
    fs::write(dst.join("a"), b"original occupant").expect("occupant");
    fs::write(dst.join("occupied"), b"second occupant").expect("occupant");
    let id = {
        let mut session = QueueSession::open(Some(&queue)).expect("session");
        let id = session
            .submit_copy(&[src.join("a")], &dst, ConflictPolicy::Ask, false)
            .expect("submit");
        let deadline = Instant::now() + Duration::from_secs(20);
        while session.job(id).expect("job").state != JobState::AwaitingDecision {
            assert!(Instant::now() < deadline, "park");
            std::thread::yield_now();
        }
        let info = session.job(id).unwrap();
        let journal = fs::read(queue.join("queue.jsonl")).unwrap();
        assert!(session
            .resolve_named(id, "stale".into(), Some(info.generation + 1))
            .is_err());
        assert_eq!(session.job(id).unwrap(), info);
        assert_eq!(fs::read(queue.join("queue.jsonl")).unwrap(), journal);
        assert!(!dst.join("stale").exists());
        id.get().to_string()
    };
    for invalid in ["../escape", "", "."] {
        let journal = fs::read(queue.join("queue.jsonl")).unwrap();
        assert!(answer(&["resolve-named", &id, "--name", invalid], &queue).is_err());
        assert_eq!(fs::read(queue.join("queue.jsonl")).unwrap(), journal);
        assert_eq!(fs::read(dst.join("a")).unwrap(), b"original occupant");
        assert_eq!(fs::read(dst.join("occupied")).unwrap(), b"second occupant");
    }
    let repark =
        answer(&["resolve-named", &id, "--name", "occupied"], &queue).expect("repark is reported");
    assert!(repark.contains("AwaitingDecision"), "{repark}");
    assert_eq!(fs::read(dst.join("a")).unwrap(), b"original occupant");
    assert_eq!(fs::read(dst.join("occupied")).unwrap(), b"second occupant");
    // The actual process must wait for its accepted work before exiting.
    let output = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args([
            "queue",
            "resolve-named",
            &id,
            "--name",
            "  chosen name",
            "--queue",
        ])
        .arg(&queue)
        .output()
        .expect("binary");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("Completed"));
    assert_eq!(fs::read(dst.join("  chosen name")).unwrap(), payload);
    assert_eq!(fs::read(src.join("a")).unwrap(), payload);
    assert_eq!(fs::read(dst.join("a")).unwrap(), b"original occupant");
    assert_eq!(fs::read(dst.join("occupied")).unwrap(), b"second occupant");
    let mut session = QueueSession::open(Some(&queue)).expect("query recovered result");
    let job = session
        .job(quickthorn_api::JobId::new(id.parse().unwrap()))
        .unwrap();
    assert_eq!(job.state, JobState::Completed);
    assert_eq!(job.progress.bytes_done, payload.len() as u64);
    assert_eq!(job.failure_count, 0);
    assert_reopened_copy_undo(
        &mut session,
        &queue,
        quickthorn_api::JobId::new(id.parse().unwrap()),
    );
}

/// Interactive stdin protocol, with a bounded receive so a broken route fails
/// instead of hanging Cargo. Each child owns a separate journal and stores.
struct LiveCli {
    child: std::process::Child,
    input: Option<std::process::ChildStdin>,
    lines: std::sync::mpsc::Receiver<String>,
    _stores: tempfile::TempDir,
}

impl LiveCli {
    fn open(root: &Path, queue: &Path, fallback: bool) -> Self {
        use std::io::BufRead;
        use std::process::Stdio;
        let stores = tempfile::tempdir().unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
        command
            .arg("workspace")
            .arg("--root")
            .arg(root)
            .arg("--queue")
            .arg(queue)
            .arg("--session-store")
            .arg(stores.path().join("session.toml"))
            .arg("--settings-store")
            .arg(stores.path().join("settings.toml"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        if fallback {
            command.env("QUICKTHORN_COPY_FORCE_FALLBACK", "1");
        }
        let mut child = command.spawn().unwrap();
        let input = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stdout).lines() {
                if tx.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        let mut cli = Self {
            child,
            input,
            lines,
            _stores: stores,
        };
        cli.send("wait");
        cli.send("exec select.pattern {\"pattern\":\"selected\"}");
        cli
    }

    fn send(&mut self, line: &str) {
        use std::io::Write;
        writeln!(self.input.as_mut().unwrap(), "{line}").unwrap();
        self.input.as_mut().unwrap().flush().unwrap();
    }

    fn result(&mut self) -> serde_json::Value {
        loop {
            let line = self
                .lines
                .recv_timeout(Duration::from_secs(30))
                .expect("live CLI response");
            if let Some(json) = line.strip_prefix("result: ") {
                return serde_json::from_str(json).unwrap();
            }
        }
    }

    fn query(&mut self, query: serde_json::Value) -> serde_json::Value {
        self.send(&format!("query-api {query}"));
        self.result()
    }

    fn command(&mut self, command: serde_json::Value) {
        self.send(&format!("command-nowait {command}"));
    }

    fn settled(&mut self, job: &serde_json::Value) -> serde_json::Value {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let info = self.query(serde_json::json!({"Job":{"job":job}}))["Job"].clone();
            if [
                "Completed",
                "CompletedWithErrors",
                "Failed",
                "Cancelled",
                "AwaitingDecision",
            ]
            .contains(&info["state"].as_str().unwrap())
            {
                return info;
            }
            assert!(Instant::now() < deadline, "job did not settle: {info}");
            std::thread::yield_now();
        }
    }

    fn finish(mut self) {
        self.input.take();
        assert!(self.child.wait().unwrap().success());
    }
}

impl Drop for LiveCli {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[test]
fn ux_d4_compact_directory_copy_and_move_publish_native_bytes_through_stdin() {
    use serde_json::json;
    for operation in ["Copy", "Move"] {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        let dst = tmp.path().join("dst");
        let queue = tmp.path().join("queue");
        for directory in [&src, &dst, &queue] {
            fs::create_dir(directory).unwrap();
        }
        let payload = b"compact intent exact bytes";
        fs::write(src.join("selected"), payload).unwrap();
        let mut cli = LiveCli::open(&src, &queue, false);
        let workspace = cli.query(json!("Workspace"))["Workspace"].clone();
        let left = &workspace["left"]["active_tab"];
        let right = &workspace["right"]["active_tab"];
        for command in [
            json!({"Execute":{"id":"tab.activate","args":{"tab":right}}}),
            json!({"Navigate":{"path":quickthorn_vfs::VPath::from_os_path(&dst).unwrap().display()}}),
        ] {
            cli.command(command);
            cli.query(json!("Workspace"));
        }
        cli.send("wait");
        cli.command(json!({"Execute":{"id":"tab.activate","args":{"tab":left}}}));
        cli.query(json!("Workspace"));
        let before = fs::read(queue.join("queue.jsonl")).unwrap();
        let draft =
            cli.query(json!({"PrepareTransfer":{"operation":operation}}))["TransferDraft"].clone();
        let validation = cli.query(json!({"ValidateTransfer":{"capture":draft["capture"],"destination":draft["destination"]}}))["TransferValidation"].clone();
        assert_eq!(validation["interpretation"], "Directory");
        assert!(validation["refusal"].is_null(), "{validation}");
        assert_eq!(fs::read(queue.join("queue.jsonl")).unwrap(), before);
        assert!(!dst.join("selected").exists());
        cli.command(json!({"ConfirmTransfer":{"capture":draft["capture"],"destination":draft["destination"],"interpretation":"Directory"}}));
        let result = cli.result()["TransferConfirmation"].clone();
        assert!(result["validation"]["refusal"].is_null(), "{result}");
        assert_eq!(cli.settled(&result["job"])["state"], "Completed");
        assert_eq!(fs::read(dst.join("selected")).unwrap(), payload);
        assert_eq!(src.join("selected").exists(), operation == "Copy");
        let text = fs::read_to_string(queue.join("queue.jsonl")).unwrap();
        assert!(text.contains("{\"Version\":7}"));
        assert!(text.contains("\"TransferChildren\""));
        cli.finish();
    }
}

#[test]
fn stdin_capture_validate_confirm_copy_and_move_publish_displayed_exact_path() {
    use serde_json::json;
    for operation in ["Copy", "Move"] {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        let dst = tmp.path().join("dst");
        let queue = tmp.path().join("queue");
        for dir in [&src, &dst, &queue] {
            fs::create_dir(dir).unwrap();
        }
        let payload = b"captured file exact bytes";
        fs::write(src.join("selected"), payload).unwrap();
        fs::write(src.join("decoy"), b"unselected decoy with different bytes").unwrap();
        let mut cli = LiveCli::open(&src, &queue, false);
        let draft =
            cli.query(json!({"PrepareTransfer":{"operation":operation}}))["TransferDraft"].clone();
        assert_eq!(draft["operation"], operation);
        assert_eq!(draft["count"], 1);
        assert_eq!(draft["total_bytes"], payload.len());
        let capture = &draft["capture"];
        let target = dst.join("edited name");
        let journal = fs::read(queue.join("queue.jsonl")).unwrap();
        for destination in [dst.join("absent/child"), target.clone()] {
            let validation = cli
                .query(json!({"ValidateTransfer":{"capture":capture,"destination":destination}}))
                ["TransferValidation"]
                .clone();
            if destination == target {
                assert_eq!(validation["interpretation"], "ExactPath");
                assert!(validation["refusal"].is_null(), "{validation}");
            } else {
                assert!(!validation["refusal"].is_null());
            }
            assert_eq!(cli.query(json!("Jobs"))["Jobs"], json!([]));
            assert_eq!(fs::read(queue.join("queue.jsonl")).unwrap(), journal);
            assert_eq!(fs::read_dir(&dst).unwrap().count(), 0);
            assert_eq!(fs::read(src.join("selected")).unwrap(), payload);
        }
        cli.command(json!({"ConfirmTransfer":{"capture":capture,"destination":target,"interpretation":"ExactPath"}}));
        let confirmation = cli.result()["TransferConfirmation"].clone();
        assert!(
            confirmation["validation"]["refusal"].is_null(),
            "{confirmation}"
        );
        let job = &confirmation["job"];
        assert!(job.is_u64());
        let info = cli.settled(job);
        assert_eq!(info["state"], "Completed", "{info}");
        assert_eq!(info["verb"], operation.to_ascii_lowercase());
        assert_eq!(fs::read(&target).unwrap(), payload);
        assert_eq!(src.join("selected").exists(), operation == "Copy");
        assert_eq!(
            fs::read(src.join("decoy")).unwrap(),
            b"unselected decoy with different bytes"
        );
        assert_eq!(fs::read_dir(&dst).unwrap().count(), 1);
        assert_eq!(
            cli.query(json!("Jobs"))["Jobs"].as_array().unwrap().len(),
            1
        );
        cli.command(json!({"ConfirmTransfer":{"capture":capture,"destination":target,"interpretation":"ExactPath"}}));
        assert!(cli.result()["TransferConfirmation"]["job"].is_null());
        assert_eq!(
            cli.query(json!("Jobs"))["Jobs"].as_array().unwrap().len(),
            1
        );
        cli.finish();
    }
}

#[test]
fn stdin_release_abandons_without_effects_and_directory_confirmation_keeps_original_name() {
    use serde_json::json;
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    let dst = tmp.path().join("dst");
    let queue = tmp.path().join("queue");
    for dir in [&src, &dst, &queue] {
        fs::create_dir(dir).unwrap();
    }
    let payload = b"directory destination bytes";
    fs::write(src.join("selected"), payload).unwrap();
    let mut cli = LiveCli::open(&src, &queue, false);
    let abandoned =
        cli.query(json!({"PrepareTransfer":{"operation":"Copy"}}))["TransferDraft"].clone();
    let journal = fs::read(queue.join("queue.jsonl")).unwrap();
    cli.query(json!({"ReleaseTransfer":{"capture":abandoned["capture"]}}));
    cli.command(json!({"ConfirmTransfer":{"capture":abandoned["capture"],"destination":dst,"interpretation":"Directory"}}));
    let refused = cli.result()["TransferConfirmation"].clone();
    assert!(refused["job"].is_null());
    assert_eq!(refused["validation"]["refusal"], "StaleCapture");
    assert_eq!(cli.query(json!("Jobs"))["Jobs"], json!([]));
    assert_eq!(fs::read(queue.join("queue.jsonl")).unwrap(), journal);
    assert_eq!(fs::read_dir(&dst).unwrap().count(), 0);
    assert_eq!(fs::read(src.join("selected")).unwrap(), payload);

    let draft = cli.query(json!({"PrepareTransfer":{"operation":"Copy"}}))["TransferDraft"].clone();
    assert_ne!(draft["capture"], abandoned["capture"]);
    let validation = cli
        .query(json!({"ValidateTransfer":{"capture":draft["capture"],"destination":dst}}))
        ["TransferValidation"]
        .clone();
    assert_eq!(validation["interpretation"], "Directory");
    assert!(validation["refusal"].is_null());
    assert_eq!(cli.query(json!("Jobs"))["Jobs"], json!([]));
    assert_eq!(fs::read(queue.join("queue.jsonl")).unwrap(), journal);
    assert_eq!(fs::read_dir(&dst).unwrap().count(), 0);
    cli.command(json!({"ConfirmTransfer":{"capture":draft["capture"],"destination":dst,"interpretation":"Directory"}}));
    let job = cli.result()["TransferConfirmation"]["job"].clone();
    assert!(job.is_u64());
    let info = cli.settled(&job);
    assert_eq!(info["state"], "Completed", "{info}");
    assert_eq!(info["verb"], "copy");
    assert_eq!(
        cli.query(json!("Jobs"))["Jobs"].as_array().unwrap().len(),
        1
    );
    assert_eq!(fs::read(dst.join("selected")).unwrap(), payload);
    assert_eq!(fs::read(src.join("selected")).unwrap(), payload);
    assert_eq!(fs::read_dir(&dst).unwrap().count(), 1);
    cli.finish();
}

#[cfg(windows)]
#[test]
fn native_read_failure_exposes_useful_retry_through_stdin_and_standalone_answer() {
    use serde_json::json;
    use std::os::windows::fs::OpenOptionsExt;
    for (standalone, decision) in [
        (false, "retry"),
        (true, "retry"),
        (true, "skip"),
        (true, "skip-all"),
        (true, "abort"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        let dst = tmp.path().join("dst");
        let queue = tmp.path().join("queue");
        for dir in [&src, &dst, &queue] {
            fs::create_dir(dir).unwrap();
        }
        let payload = b"real Windows read-lock payload";
        fs::write(src.join("selected"), payload).unwrap();
        // Deny source data Read while allowing metadata and directory scans.
        let lock = fs::OpenOptions::new()
            .write(true)
            .share_mode(6)
            .open(src.join("selected"))
            .unwrap();
        assert_eq!(
            fs::metadata(src.join("selected")).unwrap().len(),
            payload.len() as u64
        );
        assert!(fs::read(src.join("selected")).is_err());
        // Explicitly test production generic copy. Default fast-copy failures
        // may conservatively withhold Retry; this makes no claim about them.
        let mut cli = LiveCli::open(&src, &queue, true);
        let draft =
            cli.query(json!({"PrepareTransfer":{"operation":"Copy"}}))["TransferDraft"].clone();
        let target = dst.join("retried");
        cli.command(json!({"ConfirmTransfer":{"capture":draft["capture"],"destination":target,"interpretation":"ExactPath"}}));
        let job = cli.result()["TransferConfirmation"]["job"].clone();
        assert!(job.is_u64());
        let info = cli.settled(&job);
        assert_eq!(info["state"], "AwaitingDecision", "{info}");
        assert_eq!(info["parked_failure"]["origin"], "Item");
        assert!(info["parked_failure"]["reason"]
            .as_str()
            .unwrap()
            .contains("32"));
        assert_eq!(info["decisions"]["Failure"]["retry"], "Available");
        for decision in ["skip", "skip_all", "abort"] {
            assert_eq!(info["decisions"]["Failure"][decision], "Available");
        }
        assert_eq!(info["pending_failure_count"], 1);
        assert_eq!(info["failure_count"], 0);
        assert!(!target.exists());
        drop(lock);
        if standalone {
            cli.finish(); // no concurrent journal writer when the answer reopens
            {
                let mut session = QueueSession::open(Some(&queue)).unwrap();
                let id = quickthorn_api::JobId::new(job.as_u64().unwrap());
                let info = session.job(id).unwrap();
                let journal = fs::read(queue.join("queue.jsonl")).unwrap();
                assert!(session
                    .resolve_failure(
                        id,
                        quickthorn_api::FailureDecision::Retry,
                        Some(info.generation + 1)
                    )
                    .is_err());
                assert_eq!(session.job(id).unwrap(), info);
                assert_eq!(fs::read(queue.join("queue.jsonl")).unwrap(), journal);
                assert!(!target.exists());
            }
            let output = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
                .args([
                    "queue",
                    "resolve-failure",
                    &job.to_string(),
                    "--decision",
                    decision,
                    "--queue",
                ])
                .arg(&queue)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let result = String::from_utf8_lossy(&output.stdout);
            let state = match decision {
                "retry" => "Completed",
                "abort" => "Cancelled",
                _ => "CompletedWithErrors",
            };
            assert!(result.contains(state), "{result}");
        } else {
            cli.command(json!({"ResolveFailure":{"job":job,"decision":"Retry","expected_generation":info["generation"]}}));
            let info = cli.settled(&job);
            assert_eq!(info["state"], "Completed", "{info}");
            assert_eq!(info["failure_count"], 0);
            assert_eq!(info["pending_failure_count"], 0);
            assert_eq!(info["progress"]["bytes_done"], payload.len());
            assert_eq!(info["progress"]["items_done"], 1);
            cli.finish();
        }
        if decision == "retry" {
            assert_eq!(fs::read(&target).unwrap(), payload);
        } else {
            assert!(!target.exists());
        }
        assert_eq!(fs::read(src.join("selected")).unwrap(), payload);
        let mut session = QueueSession::open(Some(&queue)).unwrap();
        let info = session
            .job(quickthorn_api::JobId::new(job.as_u64().unwrap()))
            .unwrap();
        assert_eq!(info.failure_count, u64::from(decision != "retry"));
        if standalone && decision == "retry" {
            assert_reopened_copy_undo(
                &mut session,
                &queue,
                quickthorn_api::JobId::new(job.as_u64().unwrap()),
            );
        }
        assert_eq!(
            info.progress.bytes_done,
            if decision == "retry" {
                payload.len() as u64
            } else {
                0
            }
        );
    }
}

#[cfg(feature = "dev-fixtures")]
mod gateway {
    use super::*;
    use quickthorn_api::{Command as ApiCommand, JobId, Query};
    use quickthorn_core::{PaneSide, Workspace};
    use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
    use quickthorn_vfs::{MountTable, VPath, VfsError, VfsProvider};
    use serde_json::{json, Value};
    use std::sync::Arc;

    fn vp(s: &str) -> VPath {
        VPath::parse(s).unwrap()
    }
    fn fixture() -> (
        Workspace,
        Arc<FakeVfs>,
        Arc<quickthorn_ops::Engine>,
        tempfile::TempDir,
    ) {
        let vfs = Arc::new(
            FakeVfs::builder()
                .dir("/src")
                .dir("/out")
                .file_with_content("/src/a", b"completed alpha")
                .file_with_content("/src/b", b"failed bravo")
                .file_with_content("/src/c", b"failed charlie")
                .build(),
        );
        let mut mounts = MountTable::new();
        mounts.mount(VPath::root(), vfs.clone());
        let mut ws = Workspace::new(mounts, vp("/src"), vp("/out")).unwrap();
        while !ws
            .column(PaneSide::Left)
            .active()
            .file()
            .unwrap()
            .session()
            .is_complete()
        {
            std::thread::yield_now();
        }
        let tmp = tempfile::tempdir().unwrap();
        let engine = Arc::new(
            quickthorn_ops::Engine::open_with_provider_identity(
                vfs.clone(),
                quickthorn_ops::ProviderIdentity::new("fake:cli-transfer"),
                quickthorn_ops::Journal::open(tmp.path().join("queue.jsonl")).unwrap(),
                ws.job_event_sink(),
            )
            .unwrap(),
        );
        ws.attach_engine(engine.clone());
        (ws, vfs, engine, tmp)
    }
    fn command(
        ws: &mut Workspace,
        c: Value,
    ) -> Result<Option<quickthorn_api::QueryResult>, quickthorn_cli::CliError> {
        quickthorn_cli::execute_workspace_command(
            ws,
            serde_json::from_value::<ApiCommand>(c).unwrap(),
        )?
        .finished()
    }
    fn query(ws: &mut Workspace, q: Value) -> Value {
        serde_json::to_value(
            quickthorn_cli::query_workspace(ws, serde_json::from_value::<Query>(q).unwrap())
                .unwrap(),
        )
        .unwrap()
    }
    fn submit(ws: &mut Workspace, sources: &[&str]) -> JobId {
        let result = command(ws, json!({"SubmitJob":{"submission":{"Copy":{"sources":sources,"destination":"/out"}},"conflict":"Ask","error":"Ask"}})).unwrap();
        let Some(quickthorn_api::QueryResult::JobQueued(id)) = result else {
            panic!("job")
        };
        id
    }
    #[test]
    fn queue_controls_do_not_resume_collisions_or_reorder_finished_work() {
        let (mut ws, vfs, engine, _tmp) = fixture();
        let done = submit(&mut ws, &["/src/a"]);
        assert_eq!(settle(&engine, done).state, JobState::Completed);
        let parked = submit(&mut ws, &["/src/a"]);
        assert_eq!(settle(&engine, parked).state, JobState::AwaitingDecision);
        command(&mut ws, json!("PauseAllJobs")).unwrap();
        command(&mut ws, json!("ResumeAllJobs")).unwrap();
        assert!(command(
            &mut ws,
            json!({"MoveQueuedJob": {"job": parked, "target": done}})
        )
        .is_err());
        assert_eq!(
            engine.job(parked).unwrap().state,
            JobState::AwaitingDecision
        );
        assert_eq!(read(&vfs, "/out/a"), b"completed alpha");
        engine.cancel(parked).unwrap();
    }

    fn settle(engine: &quickthorn_ops::Engine, id: JobId) -> quickthorn_ops::JobSummary {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let j = engine.job(id).unwrap();
            if j.state.is_terminal() || j.state == JobState::AwaitingDecision {
                return j;
            }
            assert!(Instant::now() < deadline, "settle {j:?}");
            std::thread::yield_now();
        }
    }
    fn read(vfs: &FakeVfs, p: &str) -> Vec<u8> {
        vfs.read(&vp(p)).unwrap().read_to_end().unwrap()
    }
    fn fail_read(vfs: &FakeVfs, p: &str) {
        vfs.schedule(
            FaultRule::fail(
                OpKind::Read,
                VfsError::Other {
                    message: format!("controlled source read refusal: {p}"),
                },
            )
            .on_path(&vp(p)),
        );
    }

    #[test]
    fn failure_skip_skip_all_and_abort_preserve_effects_counts_and_job_local_policy() {
        for decision in ["Skip", "SkipAll", "Abort"] {
            let (mut ws, vfs, engine, tmp) = fixture();
            let failed = ["/src/b", "/src/c"];
            for source in failed {
                fail_read(&vfs, source);
            }
            let id = submit(&mut ws, &["/src/a", failed[0], failed[1]]);
            let parked = settle(&engine, id);
            assert_eq!(parked.state, JobState::AwaitingDecision);
            assert_eq!(read(&vfs, "/out/a"), read(&vfs, "/src/a"));
            let info = query(&mut ws, json!({"Job":{"job":id}}))["Job"].clone();
            assert_eq!(info["parked_failure"]["origin"], "Item");
            assert_eq!(info["failure_count"], 0);
            assert_eq!(info["decisions"]["Failure"]["retry"], "Available");
            let journal = fs::read(tmp.path().join("queue.jsonl")).unwrap();
            assert!(command(&mut ws, json!({"ResolveFailure":{"job":id,"decision":"SkipAll","expected_generation":parked.generation + 1}})).is_err());
            assert!(command(
                &mut ws,
                json!({"ResolveConflictNamed":{"job":id,"name":"wrong kind"}})
            )
            .is_err());
            assert_eq!(fs::read(tmp.path().join("queue.jsonl")).unwrap(), journal);
            assert_eq!(query(&mut ws, json!({"Job":{"job":id}}))["Job"], info);
            command(&mut ws, json!({"ResolveFailure":{"job":id,"decision":decision,"expected_generation":parked.generation}})).unwrap();
            let mut final_job = settle(&engine, id);
            if decision == "Skip" {
                assert_eq!(final_job.state, JobState::AwaitingDecision);
                assert_eq!(final_job.failure_count, 1);
                command(&mut ws, json!({"ResolveFailure":{"job":id,"decision":"Skip","expected_generation":final_job.generation}})).unwrap();
                final_job = settle(&engine, id);
            }
            assert_eq!(
                final_job.state,
                if decision == "Abort" {
                    JobState::Cancelled
                } else {
                    JobState::CompletedWithErrors
                }
            );
            assert_eq!(
                final_job.failure_count,
                if decision == "Abort" {
                    1
                } else {
                    failed.len() as u64
                }
            );
            assert_eq!(read(&vfs, "/out/a"), b"completed alpha");
            for source in failed {
                assert!(vfs
                    .metadata(&vp(&source.replace("/src/", "/out/")))
                    .is_err());
                assert!(vfs.metadata(&vp(source)).is_ok());
            }
            // SkipAll is scoped to the answered job. A new Ask job must park.
            let second = submit(&mut ws, &[failed[0]]);
            assert_eq!(settle(&engine, second).state, JobState::AwaitingDecision);
            command(
                &mut ws,
                json!({"ResolveFailure":{"job":second,"decision":"Abort"}}),
            )
            .unwrap();
            assert_eq!(settle(&engine, second).state, JobState::Cancelled);
            assert!(vfs.unfired_faults().is_empty() || decision == "Abort");
        }
    }

    #[test]
    fn unsafe_post_copy_move_cleanup_refuses_retry_without_losing_landed_bytes() {
        let (mut ws, vfs, engine, tmp) = fixture();
        vfs.schedule(
            FaultRule::fail(
                OpKind::Rename,
                VfsError::CrossDevice {
                    from: "/src/a".into(),
                    to: "/out/moved".into(),
                },
            )
            .on_path(&vp("/src/a")),
        );
        vfs.schedule(
            FaultRule::fail(
                OpKind::Delete,
                VfsError::Other {
                    message: "source cleanup outcome unknown".into(),
                },
            )
            .on_path(&vp("/src/a")),
        );
        let Some(quickthorn_api::QueryResult::JobQueued(id)) = command(&mut ws, json!({"SubmitJob":{"submission":{"MoveTo":{"source":"/src/a","target":"/out/moved"}},"conflict":"Ask","error":"Ask"}})).unwrap() else { panic!("job") };
        let parked = settle(&engine, id);
        let info = query(&mut ws, json!({"Job":{"job":id}}))["Job"].clone();
        assert_eq!(info["parked_failure"]["target"], "/src/a");
        assert!(info["decisions"]["Failure"]["retry"]["Unavailable"]["reason"].is_string());
        let journal = fs::read(tmp.path().join("queue.jsonl")).unwrap();
        assert!(command(&mut ws, json!({"ResolveFailure":{"job":id,"decision":"Retry","expected_generation":parked.generation}})).is_err());
        assert_eq!(fs::read(tmp.path().join("queue.jsonl")).unwrap(), journal);
        assert_eq!(query(&mut ws, json!({"Job":{"job":id}}))["Job"], info);
        command(&mut ws, json!({"ResolveFailure":{"job":id,"decision":"Abort","expected_generation":parked.generation}})).unwrap();
        assert_eq!(settle(&engine, id).state, JobState::Cancelled);
        assert_eq!(read(&vfs, "/src/a"), b"completed alpha");
        assert_eq!(read(&vfs, "/out/moved"), b"completed alpha");
        assert!(vfs.unfired_faults().is_empty());
    }

    #[test]
    fn recovered_accepted_retry_requires_explicit_resume_even_when_answering_another_job() {
        let (mut ws, vfs, engine, tmp) = fixture();
        fail_read(&vfs, "/src/b");
        fail_read(&vfs, "/src/c");
        let id = submit(&mut ws, &["/src/b"]);
        assert_eq!(settle(&engine, id).state, JobState::AwaitingDecision);
        command(&mut ws, json!({"PauseJob":{"job":id}})).unwrap();
        command(
            &mut ws,
            json!({"ResolveFailure":{"job":id,"decision":"Retry"}}),
        )
        .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::Paused));
        drop(ws);
        drop(engine);
        let reads_before = vfs.fault_reports()[0].fired;
        let mut mounts = MountTable::new();
        mounts.mount(VPath::root(), vfs.clone());
        let mut ws = Workspace::new(mounts, vp("/src"), vp("/out")).unwrap();
        let engine = Arc::new(
            quickthorn_ops::Engine::open_with_provider_identity(
                vfs.clone(),
                quickthorn_ops::ProviderIdentity::new("fake:cli-transfer"),
                quickthorn_ops::Journal::open(tmp.path().join("queue.jsonl")).unwrap(),
                ws.job_event_sink(),
            )
            .unwrap(),
        );
        ws.attach_engine(engine.clone());
        let info = query(&mut ws, json!({"Job":{"job":id}}))["Job"].clone();
        assert_eq!(info["state"], "Queued");
        assert_eq!(info["awaiting_resume"], true);
        let other = submit(&mut ws, &["/src/c"]);
        assert_eq!(settle(&engine, other).state, JobState::AwaitingDecision);
        command(
            &mut ws,
            json!({"ResolveFailure":{"job":other,"decision":"Abort"}}),
        )
        .unwrap();
        assert_eq!(settle(&engine, other).state, JobState::Cancelled);
        assert_eq!(query(&mut ws, json!({"Job":{"job":id}}))["Job"], info);
        assert_eq!(vfs.fault_reports()[0].fired, reads_before);
        assert!(vfs.metadata(&vp("/out/b")).is_err());
        command(&mut ws, json!({"ResumeRecovered":{"job":id}})).unwrap();
        assert_eq!(settle(&engine, id).state, JobState::AwaitingDecision);
        assert_eq!(vfs.fault_reports()[0].fired, reads_before + 1);
        command(
            &mut ws,
            json!({"ResolveFailure":{"job":id,"decision":"Abort"}}),
        )
        .unwrap();
    }
}
