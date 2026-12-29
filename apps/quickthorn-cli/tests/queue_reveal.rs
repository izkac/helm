//! Reveal a finished job's source or destination through the CLI: one-shot
//! `queue reveal` prints what reveal would open, and a `workspace` session
//! drives its panes through the `queue.reveal` catalogue command.

#![allow(clippy::expect_used, clippy::panic)]

use std::fs;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use quickthorn_api::{JobId, QueueWindow};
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

fn reveal(root: &Path, job: JobId, args: &[&str]) -> Output {
    cli(root)
        .args([
            "queue",
            "reveal",
            &job.get().to_string(),
            "--queue",
            "queue",
        ])
        .args(args)
        .output()
        .expect("run queue reveal")
}

fn path_repr(path: &Path) -> String {
    let absolute = path.canonicalize().expect("canonical fixture path");
    VPath::from_os_path(&absolute)
        .expect("fixture VPath")
        .display()
}

/// Run `script` in a `workspace` session over `root` and its queue.
fn workspace(root: &Path, script: &str) -> String {
    let session = tempfile::tempdir().expect("session store dir");
    let mut child = cli(root)
        .args(["workspace", "--queue", "queue", "--root"])
        .arg(root)
        .arg("--session-store")
        .arg(session.path().join("session.toml"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn quickthorn-cli workspace");
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(script.as_bytes())
        .expect("write workspace script");
    successful(child.wait_with_output().expect("run workspace session"))
}

/// The value of the `nth` (from 0) `<key>: ` line in a workspace transcript.
fn record<'a>(stdout: &'a str, key: &str, nth: usize) -> &'a str {
    let prefix = format!("{key}: ");
    stdout
        .lines()
        .filter_map(|line| line.strip_prefix(&prefix))
        .nth(nth)
        .unwrap_or_else(|| panic!("no {nth}th `{key}` line in:\n{stdout}"))
}

/// A copy of the folder `src/payload` into `dest`, finished in `queue`.
struct Fixture {
    dir: tempfile::TempDir,
    copy: JobId,
}

impl Fixture {
    fn root(&self) -> &Path {
        self.dir.path()
    }
}

fn copied_folder() -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    fs::create_dir(root.join("queue")).expect("queue directory");
    fs::create_dir_all(root.join("src").join("payload")).expect("source folder");
    fs::write(root.join("src").join("payload").join("inner.txt"), b"inner").expect("source file");
    fs::create_dir(root.join("dest")).expect("destination folder");
    successful(
        cli(root)
            .args(["copy", "--queue", "queue", "--wait", "src/payload", "dest"])
            .output()
            .expect("run copy"),
    );
    assert!(root
        .join("dest")
        .join("payload")
        .join("inner.txt")
        .is_file());
    let window = history(root);
    assert_eq!(window.jobs.len(), 1);
    let copy = window.jobs[0].id;
    Fixture { dir, copy }
}

#[test]
fn one_shot_reveal_prints_the_folder_and_item_of_each_side() {
    let fixture = copied_folder();
    let root = fixture.root();
    let destination = root.join("dest");
    let source = root.join("src");

    let json: serde_json::Value = serde_json::from_str(&successful(reveal(
        root,
        fixture.copy,
        &["--destination", "--json"],
    )))
    .expect("destination JSON");
    assert_eq!(
        json,
        serde_json::json!({
            "folder": path_repr(&destination),
            "item": path_repr(&destination.join("payload")),
        })
    );
    assert_eq!(
        successful(reveal(root, fixture.copy, &["--destination"])),
        format!("folder: {}\nitem: payload\n", path_repr(&destination))
    );

    let json: serde_json::Value = serde_json::from_str(&successful(reveal(
        root,
        fixture.copy,
        &["--source", "--json", "--pane", "right"],
    )))
    .expect("source JSON");
    assert_eq!(
        json,
        serde_json::json!({
            "folder": path_repr(&source),
            "item": path_repr(&source.join("payload")),
        })
    );
    assert_eq!(
        successful(reveal(root, fixture.copy, &["--source"])),
        format!("folder: {}\nitem: payload\n", path_repr(&source))
    );
}

#[test]
fn workspace_reveal_opens_the_destination_in_the_other_pane() {
    let fixture = copied_folder();
    let root = fixture.root();
    let destination = root.join("dest");
    let script = format!(
        "query path left\nquery cursor left\nquery path right\n\
         exec queue.reveal {{\"job\":{},\"which\":\"destination\"}}\n\
         query path left\nquery cursor left\nquery path right\nquery cursor right\n",
        fixture.copy.get()
    );
    let stdout = workspace(root, &script);

    let start = record(&stdout, "path", 1);
    assert_ne!(
        start,
        path_repr(&destination),
        "the right pane must start elsewhere"
    );
    let revealed: serde_json::Value =
        serde_json::from_str(record(&stdout, "revealed", 0)).expect("revealed record");
    assert_eq!(
        revealed,
        serde_json::json!({
            "folder": path_repr(&destination),
            "item": path_repr(&destination.join("payload")),
        })
    );
    assert_eq!(record(&stdout, "path", 3), path_repr(&destination));
    assert_eq!(record(&stdout, "cursor", 2), "payload");
    assert_eq!(record(&stdout, "path", 2), record(&stdout, "path", 0));
    assert_eq!(record(&stdout, "cursor", 1), record(&stdout, "cursor", 0));
}

#[test]
fn reveal_of_a_deleted_destination_opens_its_folder_and_reports_it_missing() {
    let fixture = copied_folder();
    let root = fixture.root();
    let destination = root.join("dest");
    let item = path_repr(&destination.join("payload"));
    fs::remove_dir_all(destination.join("payload")).expect("delete the copy");

    assert_eq!(
        successful(reveal(root, fixture.copy, &["--destination"])),
        format!(
            "folder: {}\nitem: payload\nmissing: {item}\n",
            path_repr(&destination)
        )
    );

    let script = format!(
        "exec queue.reveal {{\"job\":{},\"which\":\"destination\"}}\n\
         query path right\nquery cursor right\n",
        fixture.copy.get()
    );
    let stdout = workspace(root, &script);
    let revealed: serde_json::Value =
        serde_json::from_str(record(&stdout, "revealed", 0)).expect("revealed record");
    assert_eq!(
        revealed,
        serde_json::json!({
            "folder": path_repr(&destination),
            "item": item,
            "missing": item,
        })
    );
    assert_eq!(record(&stdout, "path", 0), path_repr(&destination));
    assert_ne!(record(&stdout, "cursor", 0), "payload");
}

#[test]
fn reveal_refuses_a_side_the_job_does_not_have_and_leaves_the_panes() {
    let fixture = copied_folder();
    let root = fixture.root();
    fs::write(root.join("doomed.txt"), b"doomed").expect("file to delete");
    successful(
        cli(root)
            .args([
                "delete",
                "--queue",
                "queue",
                "--wait",
                "--yes",
                "doomed.txt",
            ])
            .output()
            .expect("run delete"),
    );
    let delete = history(root)
        .jobs
        .iter()
        .map(|row| row.id)
        .find(|id| *id != fixture.copy)
        .expect("delete job in history");

    for args in [&["--destination"][..], &["--destination", "--json"]] {
        let output = reveal(root, delete, args);
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.stderr).trim_end(),
            format!("{delete} cannot be revealed: it has no destination"),
        );
    }
    let unknown = JobId::new(delete.get() + 100);
    let output = reveal(root, unknown, &["--source"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&output.stderr).trim_end(),
        format!("{unknown} cannot be revealed: it is not in history"),
    );

    let script = format!(
        "query path left\nquery path right\nquery cursor right\n\
         exec-refused queue.reveal {{\"job\":{},\"which\":\"destination\"}}\n\
         query path left\nquery path right\nquery cursor right\n",
        delete.get()
    );
    let stdout = workspace(root, &script);
    assert!(
        record(&stdout, "refused", 0).contains("queue.reveal"),
        "{stdout}"
    );
    assert_eq!(record(&stdout, "path", 2), record(&stdout, "path", 0));
    assert_eq!(record(&stdout, "path", 3), record(&stdout, "path", 1));
    assert_eq!(record(&stdout, "cursor", 1), record(&stdout, "cursor", 0));
}
