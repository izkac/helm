//! Retry recorded failures through the CLI in fresh processes.

#![allow(clippy::expect_used)]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use quickthorn_api::{
    JobState, QueueWindow, RetryAvailability, RetryItem, RetryOutcome, RetryRefusal,
};
use quickthorn_vfs::VPath;

fn cli(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
    command
        .current_dir(root)
        .env("QUICKTHORN_QUEUE_DIR", root.join("queue"));
    for key in [
        "HOME",
        "LOCALAPPDATA",
        "APPDATA",
        "XDG_DATA_HOME",
        "XDG_CONFIG_HOME",
    ] {
        command.env(key, root);
    }
    command
}

fn successful(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("UTF-8 stdout")
}

fn history(root: &Path) -> QueueWindow {
    let output = cli(root)
        .args(["queue", "history", "--queue", "queue", "--json"])
        .output()
        .expect("run queue history");
    serde_json::from_str(&successful(output)).expect("QueueWindow reply")
}

fn queue_list(root: &Path) -> String {
    successful(
        cli(root)
            .args(["queue", "list", "--queue", "queue"])
            .output()
            .expect("run queue list"),
    )
}

fn retry(root: &Path, job: &str, args: &[&str]) -> Output {
    cli(root)
        .args(["queue", "retry", job, "--queue", "queue"])
        .args(args)
        .output()
        .expect("run queue retry")
}

fn path_repr(path: &Path) -> String {
    let absolute = path.canonicalize().expect("canonical fixture path");
    VPath::from_os_path(&absolute)
        .expect("fixture VPath")
        .display()
}

#[test]
fn retry_copies_only_failed_files_and_persists_both_history_links() {
    let fixture = tempfile::tempdir().expect("tempdir");
    let root = fixture.path();
    let destination = root.join("destination");
    fs::create_dir(root.join("queue")).expect("queue directory");
    fs::create_dir(&destination).expect("destination directory");
    let failed = ["first.txt", "second.txt", "third.txt"];
    let clean = "clean.txt";
    for name in failed.into_iter().chain([clean]) {
        fs::write(root.join(name), name).expect("source bytes");
    }
    for name in failed {
        fs::write(destination.join(name), b"existing").expect("destination conflict");
    }

    let copy = cli(root)
        .args([
            "copy",
            "--queue",
            "queue",
            "--wait",
            "--on-conflict",
            "fail",
        ])
        .args(failed)
        .args([clean, "destination"])
        .output()
        .expect("run original copy");
    assert_eq!(copy.status.code(), Some(1));
    assert_eq!(
        fs::read(destination.join(clean)).expect("clean copy"),
        clean.as_bytes()
    );
    for name in failed {
        assert_eq!(
            fs::read(destination.join(name)).expect("original target"),
            b"existing"
        );
    }

    let before = history(root);
    assert_eq!(before.jobs.len(), 1);
    let original = &before.jobs[0];
    let count = failed.len() as u64;
    assert_eq!(original.state, JobState::CompletedWithErrors);
    assert_eq!(original.failure_count, count);
    assert_eq!(
        original.retry,
        Some(RetryAvailability::Available {
            covered: count,
            total: count
        })
    );
    let original_id = original.id.get().to_string();
    let jobs_before = queue_list(root);

    let expected_items: Vec<_> = failed
        .iter()
        .map(|name| RetryItem {
            source: Some(path_repr(&root.join(name)).into()),
            target: path_repr(&destination.join(name)).into(),
        })
        .collect();
    let preview = successful(retry(root, &original_id, &["--dry-run", "--json"]));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&preview).expect("preview JSON"),
        serde_json::to_value(RetryOutcome::DryRun {
            items: expected_items.clone(),
            covered: count,
        })
        .expect("expected JSON")
    );
    let text = successful(retry(root, &original_id, &["--dry-run"]));
    let mut expected_lines: Vec<_> = expected_items
        .iter()
        .map(|item| {
            format!(
                "{} → {}",
                item.source.as_ref().expect("source").as_str(),
                item.target.as_str()
            )
        })
        .collect();
    expected_lines.push(format!("would retry {count} of {count} items"));
    assert_eq!(text.lines().collect::<Vec<_>>(), expected_lines);
    assert_eq!(history(root), before);
    assert_eq!(queue_list(root), jobs_before);

    for name in failed {
        let target = destination.join(name);
        assert_eq!(
            fs::read(&target).expect("preview left target alone"),
            b"existing"
        );
        fs::remove_file(target).expect("remove destination conflict");
    }
    let output = successful(retry(root, &original_id, &["--json"]));
    let json: serde_json::Value = serde_json::from_str(&output).expect("submission JSON");
    let RetryOutcome::Submitted {
        job,
        covered,
        total,
    } = serde_json::from_value(json.clone()).expect("RetryOutcome reply")
    else {
        panic!("expected retry submission, got {json}");
    };
    assert_eq!((covered, total), (count, count));
    assert_eq!(
        json,
        serde_json::to_value(RetryOutcome::Submitted {
            job,
            covered,
            total
        })
        .expect("expected JSON")
    );
    assert_ne!(job, original.id);
    for name in failed {
        assert_eq!(
            fs::read(destination.join(name)).expect("retried file"),
            name.as_bytes()
        );
    }
    assert_eq!(
        fs::read(destination.join(clean)).expect("clean copy"),
        clean.as_bytes()
    );

    let after = history(root);
    assert_eq!(after.jobs.len(), before.jobs.len() + 1);
    let retried = after
        .jobs
        .iter()
        .find(|row| row.id == job)
        .expect("retry row");
    assert_eq!(retried.state, JobState::Completed);
    assert_eq!(retried.retry_of, Some(original.id));
    let original = after
        .jobs
        .iter()
        .find(|row| row.id == original.id)
        .expect("original row");
    assert_eq!(original.retried_as, Some(job));

    // The destinations exist again. A new retry still reports its submission,
    // and the inherited conflict policy makes its settled outcome an error.
    let output = retry(root, &original_id, &[]);
    let later = history(root);
    let newest = &later.jobs[0];
    assert_eq!(newest.state, JobState::CompletedWithErrors);
    assert_eq!(newest.failure_count, count);
    assert_eq!(newest.retry_of, Some(original.id));
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        format!(
            "retried job {original_id} as job {}: {count} of {count} items\n",
            newest.id.get()
        )
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("ended CompletedWithErrors"));
}

#[test]
fn retry_refuses_clean_jobs_without_adding_a_job() {
    let fixture = tempfile::tempdir().expect("tempdir");
    let root = fixture.path();
    fs::create_dir(root.join("queue")).expect("queue directory");
    fs::create_dir(root.join("destination")).expect("destination directory");
    fs::write(root.join("clean.txt"), b"clean").expect("source file");
    successful(
        cli(root)
            .args([
                "copy",
                "--queue",
                "queue",
                "--wait",
                "clean.txt",
                "destination",
            ])
            .output()
            .expect("run clean copy"),
    );
    let before = history(root);
    assert_eq!(before.jobs.len(), 1);
    assert_eq!(before.jobs[0].state, JobState::Completed);
    let id = before.jobs[0].id.get().to_string();
    let jobs_before = queue_list(root);

    let output = retry(root, &id, &[]);
    assert_eq!(
        output.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stderr).trim_end(),
        format!("job {id} cannot be retried: it has no failed items")
    );
    let output = retry(root, &id, &["--json"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.stderr).expect("refusal JSON"),
        serde_json::to_value(RetryOutcome::Refused(RetryRefusal::NothingToRetry))
            .expect("expected JSON")
    );
    assert_eq!(history(root), before);
    assert_eq!(queue_list(root), jobs_before);
}
