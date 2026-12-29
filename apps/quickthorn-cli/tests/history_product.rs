//! Product loop for Operations History (history-tab-improvements 9.1): a real
//! folder copy where three files cannot be read, the failures read back from a
//! reopened queue, a retry of only those files, and History retention lowered
//! through settings. Every step is a separate `quickthorn-cli` process, so each one
//! reopens the queue from its journal.

#![allow(clippy::expect_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use quickthorn_api::{
    JobErrorWindow, JobId, JobState, OpKind, QueueWindow, RetryAvailability, RetryOutcome,
};
use quickthorn_vfs::VPath;
use serde_json::{json, Value};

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

fn run(root: &Path, args: &[&str]) -> Output {
    cli(root).args(args).output().expect("run quickthorn-cli")
}

fn successful(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("UTF-8 stdout")
}

fn json_of(root: &Path, args: &[&str]) -> Value {
    serde_json::from_str(&successful(run(root, args))).expect("JSON stdout")
}

fn history(root: &Path, filters: &[&str]) -> QueueWindow {
    let mut args = vec!["queue", "history", "--queue", "queue", "--json"];
    args.extend_from_slice(filters);
    serde_json::from_value(json_of(root, &args)).expect("QueueWindow reply")
}

fn path_repr(path: &Path) -> String {
    let absolute = path.canonicalize().expect("canonical fixture path");
    VPath::from_os_path(&absolute)
        .expect("fixture VPath")
        .display()
}

/// Holds the three source files so that reading them fails for real, not
/// through a conflict: an exclusive handle on Windows, mode `000` on Unix.
struct Unreadable {
    #[cfg(windows)]
    _handles: Vec<fs::File>,
    #[cfg(unix)]
    paths: Vec<PathBuf>,
}

impl Unreadable {
    /// `None` when the files stay readable anyway (Unix root ignores `000`).
    fn lock(paths: &[PathBuf]) -> Option<Self> {
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let handles = paths
                .iter()
                .map(|path| {
                    fs::OpenOptions::new()
                        .read(true)
                        .share_mode(0)
                        .open(path)
                        .expect("exclusive handle")
                })
                .collect();
            Some(Self { _handles: handles })
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for path in paths {
                fs::set_permissions(path, fs::Permissions::from_mode(0o000)).expect("mode 000");
            }
            let guard = Self {
                paths: paths.to_vec(),
            };
            if paths.iter().any(|path| fs::File::open(path).is_ok()) {
                return None;
            }
            Some(guard)
        }
    }
}

#[cfg(unix)]
impl Drop for Unreadable {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        for path in &self.paths {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o644));
        }
    }
}

#[test]
fn failed_files_survive_reopen_retry_links_both_jobs_and_retention_keeps_newest() {
    let fixture = tempfile::tempdir().expect("tempdir");
    let root = fixture.path();
    fs::create_dir(root.join("queue")).expect("queue directory");
    fs::create_dir(root.join("destination")).expect("destination directory");
    let source = root.join("src");
    fs::create_dir_all(source.join("nested/deeper")).expect("source tree");
    // Failed files at three depths, so retry needs a different target folder
    // per file; clean files beside them.
    let failed = ["one.bin", "nested/two.bin", "nested/deeper/three.bin"];
    let clean = ["clean.txt", "nested/clean-too.txt"];
    for (index, name) in failed.iter().chain(&clean).enumerate() {
        fs::write(source.join(name), format!("{index}:{name}").repeat(64)).expect("source bytes");
    }
    let failed_sources: Vec<PathBuf> = failed.iter().map(|name| source.join(name)).collect();
    let copied = |name: &str| root.join("destination/src").join(name);

    let unreadable = Unreadable::lock(&failed_sources);
    let copy = run(
        root,
        &["copy", "--queue", "queue", "--wait", "src", "destination"],
    );
    let failures_checked = unreadable.is_some();
    drop(unreadable);

    if failures_checked {
        assert_eq!(
            copy.status.code(),
            Some(1),
            "{}",
            String::from_utf8_lossy(&copy.stderr)
        );
        for name in clean {
            assert_eq!(
                fs::read(copied(name)).expect("clean copy"),
                fs::read(source.join(name)).expect("clean source")
            );
        }
        for name in failed {
            assert!(!copied(name).exists(), "{name} must not be copied yet");
        }

        // A fresh process reopens the queue: the failures come back from the
        // journal, with retry available for all of them.
        let problems = history(root, &["--status", "problems"]);
        assert_eq!(problems.jobs.len(), 1, "{problems:?}");
        let original = problems.jobs[0].clone();
        let count = failed.len() as u64;
        assert_eq!(original.state, JobState::CompletedWithErrors);
        assert_eq!(original.kind, Some(OpKind::Copy));
        assert_eq!(original.failure_count, count);
        assert_eq!(
            original.retry,
            Some(RetryAvailability::Available {
                covered: count,
                total: count
            })
        );
        let original_id = original.id.get().to_string();

        let errors: JobErrorWindow = serde_json::from_value(json_of(
            root,
            &["jobs", "errors", &original_id, "--queue", "queue", "--json"],
        ))
        .expect("JobErrorWindow reply");
        assert_eq!(errors.total, count);
        let mut failed_paths: Vec<_> = errors
            .errors
            .iter()
            .map(|error| error.path.as_str().to_owned())
            .collect();
        failed_paths.sort();
        let destination = root.join("destination/src");
        let targets: Vec<_> = failed
            .iter()
            .map(|name| {
                let parent = Path::new(name).parent().expect("relative parent");
                let file = Path::new(name).file_name().expect("file name");
                path_repr(&destination.join(parent)) + "/" + &file.to_string_lossy()
            })
            .collect();
        let mut expected = targets.clone();
        expected.sort();
        assert_eq!(failed_paths, expected);

        // The retry it would submit pairs each failed source with its own
        // target folder.
        let preview = json_of(
            root,
            &[
                "queue",
                "retry",
                &original_id,
                "--queue",
                "queue",
                "--dry-run",
                "--json",
            ],
        );
        let RetryOutcome::DryRun { items, covered } =
            serde_json::from_value(preview.clone()).expect("RetryOutcome reply")
        else {
            panic!("expected a retry preview, got {preview}");
        };
        assert_eq!(covered, count);
        let mut pairs: Vec<_> = items
            .iter()
            .map(|item| {
                (
                    item.source.as_ref().map(|path| path.as_str().to_owned()),
                    item.target.as_str().to_owned(),
                )
            })
            .collect();
        pairs.sort();
        let mut expected_pairs: Vec<_> = failed_sources
            .iter()
            .map(|path| Some(path_repr(path)))
            .zip(targets)
            .collect();
        expected_pairs.sort();
        assert_eq!(pairs, expected_pairs);

        // The path filter reaches the recorded failures, not only the job's
        // first source and destination.
        let by_failed_path = history(root, &["--path", "three.bin"]);
        assert_eq!(
            by_failed_path
                .jobs
                .iter()
                .map(|row| row.id)
                .collect::<Vec<_>>(),
            [original.id]
        );
        assert!(history(root, &["--path", "clean-too"]).jobs.is_empty());

        // The files are readable now; retry submits only them and waits.
        let reply = json_of(
            root,
            &["queue", "retry", &original_id, "--queue", "queue", "--json"],
        );
        let RetryOutcome::Submitted {
            job,
            covered,
            total,
        } = serde_json::from_value(reply.clone()).expect("RetryOutcome reply")
        else {
            panic!("expected a retry submission, got {reply}");
        };
        assert_eq!((covered, total), (count, count));
        for name in failed.iter().chain(&clean) {
            assert_eq!(
                fs::read(copied(name)).expect("copied file"),
                fs::read(source.join(name)).expect("source file"),
                "{name}"
            );
        }

        let after = history(root, &[]);
        let row = |id: JobId| {
            after
                .jobs
                .iter()
                .find(|row| row.id == id)
                .expect("history row")
                .clone()
        };
        let retried = row(job);
        assert_eq!(retried.state, JobState::Completed);
        assert_eq!(retried.retry_of, Some(original.id));
        assert_eq!(row(original.id).retried_as, Some(job));
    } else {
        eprintln!(
            "skipping the failure and retry steps: mode 000 does not block reads for this \
             user (running as root)"
        );
    }

    // Retention: more finished jobs than the new limit, lowered through the
    // real settings path, applied when the next process opens the queue.
    let keep = 10;
    for index in 0..keep {
        let name = format!("small-{index}.txt");
        fs::write(root.join(&name), &name).expect("small source");
        successful(run(
            root,
            &["copy", "--queue", "queue", "--wait", &name, "destination"],
        ));
    }
    let before = history(root, &[]);
    assert!(before.total > keep as u64, "{}", before.total);
    let removed = before.total - keep as u64;
    let field = "history.keep_jobs";
    let value = keep.to_string();
    let preview = json_of(
        root,
        &["settings", "set", field, &value, "--dry-run", "--json"],
    );
    assert_eq!(preview["dry_run"], json!(true));
    assert_eq!(preview["removed"], json!(removed));
    assert_eq!(history(root, &[]), before);

    let saved = json_of(root, &["settings", "set", field, &value, "--json"]);
    assert_eq!(saved["dry_run"], json!(false));
    assert_eq!(saved["value"], json!(keep));

    let after = history(root, &[]);
    assert_eq!(after.total, keep as u64);
    assert_eq!(
        after.jobs.iter().map(|row| row.id).collect::<Vec<_>>(),
        before.jobs[..keep]
            .iter()
            .map(|row| row.id)
            .collect::<Vec<_>>()
    );
}
