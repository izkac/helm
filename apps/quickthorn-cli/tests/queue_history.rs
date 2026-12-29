//! Read persisted operation history through the CLI in fresh processes.

#![allow(clippy::expect_used)]

use std::fs;
use std::path::Path;
use std::process::Command;

use quickthorn_api::{HistoryCounts, JobId, JobState, OpKind, QueueWindow, RetryAvailability};

use crate::queued_recovery::paused_copy_jobs;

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

fn stdout(command: &mut Command) -> String {
    let output = command.output().expect("run quickthorn-cli");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("UTF-8 stdout")
}

fn history_command(root: &Path) -> Command {
    let mut command = cli(root);
    command.args(["queue", "history", "--queue", "queue"]);
    command
}

fn history(root: &Path, args: &[&str]) -> QueueWindow {
    let output = stdout(history_command(root).args(args).arg("--json"));
    let json: serde_json::Value = serde_json::from_str(&output).expect("JSON stdout");
    let window: QueueWindow = serde_json::from_value(json.clone()).expect("QueueWindow reply");
    assert_eq!(
        json,
        serde_json::to_value(&window).expect("serialize QueueWindow")
    );
    window
}

fn ids(window: &QueueWindow) -> Vec<JobId> {
    window.jobs.iter().map(|job| job.id).collect()
}

fn job_with_state(list: &str, verb: &str, state: JobState) -> JobId {
    let needle = format!("verb={verb} state={state:?} ");
    let line = list
        .lines()
        .find(|line| line.contains(&needle))
        .expect("queue list includes the fixture job state");
    JobId::new(
        line.split_whitespace()
            .next()
            .and_then(|token| token.strip_prefix("job="))
            .expect("listed job id")
            .parse()
            .expect("numeric job id"),
    )
}

#[test]
fn history_filters_saved_jobs_and_preserves_window_metadata() {
    let fixture = tempfile::tempdir().expect("tempdir");
    let root = fixture.path();
    let queue = root.join("queue");
    for dir in [&queue, &root.join("destination")] {
        fs::create_dir(dir).expect("fixture directory");
    }
    for (name, bytes) in [
        ("move.txt", "moved"),
        ("complete.txt", "complete"),
        ("first.txt", "copied"),
        ("Failed.TXT", "incoming"),
        ("destination/Failed.TXT", "existing"),
        ("cancel.txt", "cancelled"),
    ] {
        fs::write(root.join(name), bytes).expect("fixture file");
    }

    stdout(cli(root).args([
        "move",
        "--queue",
        "queue",
        "--wait",
        "move.txt",
        "destination",
    ]));
    assert!(!root.join("move.txt").exists());
    assert_eq!(
        fs::read(root.join("destination/move.txt")).expect("moved file"),
        b"moved"
    );
    stdout(cli(root).args([
        "copy",
        "--queue",
        "queue",
        "--wait",
        "complete.txt",
        "destination",
    ]));
    assert_eq!(
        fs::read(root.join("destination/complete.txt")).expect("completed copy"),
        b"complete"
    );

    let copy_sources = ["first.txt", "Failed.TXT"];
    let copy = cli(root)
        .args([
            "copy",
            "--queue",
            "queue",
            "--wait",
            "--on-conflict",
            "fail",
        ])
        .args(copy_sources)
        .arg("destination")
        .output()
        .expect("run failed copy");
    assert!(!copy.status.success());
    assert_eq!(
        fs::read(root.join("destination/first.txt")).expect("copied file"),
        b"copied"
    );
    assert_eq!(
        fs::read(root.join("destination/Failed.TXT")).expect("existing file"),
        b"existing"
    );

    let cancelled = paused_copy_jobs(
        &queue,
        &[root.join("cancel.txt")],
        &root.join("destination"),
    )[0];
    stdout(cli(root).args([
        "queue",
        "cancel",
        &cancelled.get().to_string(),
        "--queue",
        "queue",
    ]));
    assert!(!root.join("destination/cancel.txt").exists());

    // QueueSession's existing Jobs query provides the expected ids independently.
    let list = stdout(cli(root).args(["queue", "list", "--queue", "queue"]));
    let completed_move = job_with_state(&list, "move", JobState::Completed);
    let completed_copy = job_with_state(&list, "copy", JobState::Completed);
    let problem = job_with_state(&list, "copy", JobState::CompletedWithErrors);
    assert_eq!(
        job_with_state(&list, "copy", JobState::Cancelled),
        cancelled
    );

    let all = history(root, &[]);
    let groups: [(&str, &[JobId]); 3] = [
        ("problems", &[problem]),
        ("completed", &[completed_copy, completed_move]),
        ("cancelled", &[cancelled]),
    ];
    let counts = HistoryCounts {
        problems: groups[0].1.len() as u64,
        completed: groups[1].1.len() as u64,
        cancelled: groups[2].1.len() as u64,
    };
    assert_eq!(
        ids(&all),
        [cancelled, problem, completed_copy, completed_move]
    );
    assert_eq!(
        all.total,
        counts.problems + counts.completed + counts.cancelled
    );
    assert_eq!(all.counts, Some(counts));
    assert!(all.jobs.iter().all(|job| job.finish_time.is_some()));
    let failed = &all.jobs[1];
    let source = failed.source.as_ref().expect("first copy source");
    assert!(source.path.ends_with(copy_sources[0]));
    assert_eq!(source.count, copy_sources.len() as u64);
    let failures = copy_sources.len() as u64 - 1;
    assert_eq!(failed.kind, Some(OpKind::Copy));
    assert_eq!(failed.failure_count, failures);
    assert_eq!(
        failed.retry,
        Some(RetryAvailability::Available {
            covered: failures,
            total: failures
        })
    );

    for (status, expected) in groups {
        let filtered = history(root, &["--status", status]);
        assert_eq!(ids(&filtered), expected);
        assert_eq!(filtered.total, expected.len() as u64);
        assert_eq!(filtered.counts, Some(counts));
    }
    assert_eq!(ids(&history(root, &["--type", "move"])), [completed_move]);
    assert_eq!(history(root, &["--type", "move", "--type", "copy"]), all);
    let path = copy_sources[1].to_lowercase();
    let filtered = history(
        root,
        &["--status", "problems", "--type", "copy", "--path", &path],
    );
    assert_eq!(ids(&filtered), [problem]);
    assert_eq!(
        filtered.counts,
        Some(HistoryCounts {
            problems: counts.problems,
            ..HistoryCounts::default()
        })
    );

    let page = history(root, &["--offset", "1", "--limit", "1"]);
    assert_eq!(page.jobs, all.jobs[1..2]);
    assert_eq!(page.total, all.total);
    assert_eq!(page.counts, all.counts);
    assert_eq!(history(root, &[]), all);

    let text = stdout(history_command(root).args(["--status", "problems"]));
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines.len(), filtered.jobs.len() + 1);
    assert_eq!(
        lines[0],
        format!(
            "total={} problems={} completed={} cancelled={}",
            filtered.total, counts.problems, counts.completed, counts.cancelled
        )
    );
    let destination = failed.destination.as_deref().expect("copy destination");
    let expected_row = format!("copy {} +{} more → {destination} state=CompletedWithErrors retry: {failures} of {failures}", source.path, source.count - 1);
    // Check the date/time shape without assuming the machine's time zone.
    let (day, time_and_row) = lines[1].split_once(' ').expect("local day and time");
    let (time, row) = time_and_row.split_once(' ').expect("local time and row");
    assert_eq!(day.split('-').map(str::len).collect::<Vec<_>>(), [4, 2, 2]);
    assert_eq!(time.split(':').map(str::len).collect::<Vec<_>>(), [2, 2]);
    assert_eq!(row, expected_row);
}

#[test]
fn history_refuses_limits_above_the_api_cap() {
    let fixture = tempfile::tempdir().expect("tempdir");
    fs::create_dir(fixture.path().join("queue")).expect("queue directory");
    let cap = quickthorn_api::MAX_ROW_WINDOW_LEN;
    let output = history_command(fixture.path())
        .args(["--limit", &(cap + 1).to_string()])
        .output()
        .expect("run quickthorn-cli");
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains(&cap.to_string()), "{error}");
}
