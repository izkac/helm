//! `quickthorn-cli workspace` driving the `file.*` commands — the keystroke path,
//! end to end, from a shell (FINDING-11).
//!
//! `tests/queue_ops.rs` drives the *queue* subcommands, which carry their
//! sources and destination as arguments. Nothing here does. Every path below is
//! chosen by the handler out of pane state — the selection, the cursor, where
//! the other pane is standing — from a script that never names a file to the
//! operation at all. That is the half `quickthorn-cli copy a b` cannot reach, and it
//! is the half a user actually presses `F5` / `Alt+F5` for.
//!
//! Asserted on the real filesystem afterwards (P2's "assert the domain side
//! effect, not that a string printed"): the process exiting 0 proves only that
//! a job was queued and settled cleanly, which is equally true of a copy that
//! landed in the wrong directory.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_vfs::{ListOptions, LocalProvider, VPath, VfsProvider, ZipArchiveProvider};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

/// Two directories under the root and three files in one of them.
///
/// `inbox` and `outbox` sort first among content (directories before files)
/// and alphabetically. The parent entry is view index 0, so
/// `cursor.to {"index": 1}` is `inbox` and `{"index": 2}` is `outbox` — the
/// one ordering assumption in this file, and it is the listing order every
/// other `workspace` test already relies on.
fn two_directories() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::create_dir(dir.path().join("inbox")).expect("create inbox");
    fs::create_dir(dir.path().join("outbox")).expect("create outbox");
    fs::write(dir.path().join("inbox").join("alpha.txt"), b"alpha").expect("write alpha.txt");
    fs::write(dir.path().join("inbox").join("beta.txt"), b"beta").expect("write beta.txt");
    fs::write(dir.path().join("inbox").join("gamma.log"), b"gamma").expect("write gamma.log");
    dir
}

fn run_workspace_script(root: &Path, script: &str) -> Output {
    // Unique non-existent store path per spawn so a later process on the same
    // --root does not restore tabs from an earlier flush, and so we take the
    // missing-file → --root open path (not open_from_session on an empty file).
    let session_dir = tempfile::tempdir().expect("session store dir");
    let session_path = session_dir.path().join("session.toml");
    let mut child = quickthorn_cli()
        .arg("workspace")
        .arg("--root")
        .arg(root)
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

fn run_ok(root: &Path, script: &str) -> String {
    let output = run_workspace_script(root, script);
    assert!(
        output.status.success(),
        "the session must succeed; stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Every entry name directly under `dir`, as a set.
fn names(dir: &Path) -> BTreeSet<String> {
    fs::read_dir(dir)
        .expect("read_dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect()
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

/// Point the two panes at the two directories: left at `outbox`, right at
/// `inbox`, with the RIGHT pane active.
///
/// Both panes start at `--root` (`Workspace` has no single-pane constructor),
/// so a script that wants them apart navigates them apart — which is also what
/// makes the destination assertion mean something: the active pane is the right
/// one, so "the other pane" is the left one, and a handler that reached for the
/// active pane or hardcoded a side would be visible.
const PANES_APART: &str = "exec cursor.to {\"index\":2}\n\
                           exec nav.enter\n\
                           exec panel.switch\n\
                           exec cursor.to {\"index\":1}\n\
                           exec nav.enter\n";

/// `F5`: the selection, into the directory the other pane is standing in.
#[test]
fn f5_copies_the_selection_into_the_other_panes_directory() {
    let dir = two_directories();
    let stdout = run_ok(
        dir.path(),
        &format!(
            "{PANES_APART}\
             exec select.pattern {{\"pattern\":\"*.txt\"}}\n\
             exec file.copy\n\
             exec panel.switch\n\
             exec nav.refresh\n\
             query window left\n"
        ),
    );

    assert_eq!(
        names(&dir.path().join("outbox")),
        set(&["alpha.txt", "beta.txt"]),
        "exactly the selected entries crossed into the other pane's directory"
    );
    assert_eq!(
        names(&dir.path().join("inbox")),
        set(&["alpha.txt", "beta.txt", "gamma.log"]),
        "a copy leaves its sources where they were"
    );
    assert_eq!(
        fs::read(dir.path().join("outbox").join("alpha.txt")).expect("read alpha.txt"),
        b"alpha",
        "and the bytes arrived, not just the name"
    );
    assert_eq!(
        stdout
            .lines()
            .filter(|line| line.contains('\t'))
            .map(|line| line.split('\t').next().unwrap_or(line))
            .collect::<Vec<_>>(),
        vec!["..", "alpha.txt", "beta.txt"],
        "the destination pane shows the copy without the script sleeping for it"
    );
}

/// `F6`: the entry under the cursor leaves the active pane for the other one.
#[test]
fn f6_moves_the_cursor_entry_out_of_the_active_pane() {
    let dir = two_directories();
    run_ok(
        dir.path(),
        &format!(
            "{PANES_APART}\
             exec cursor.to {{\"index\":3}}\n\
             exec file.move\n"
        ),
    );

    assert_eq!(
        names(&dir.path().join("inbox")),
        set(&["alpha.txt", "beta.txt"]),
        "index 3 of inbox is gamma.log (the parent entry, then two .txt files, sort before it); \
         a move takes it away"
    );
    assert_eq!(names(&dir.path().join("outbox")), set(&["gamma.log"]));
}

/// `Shift+F6`: renames the entry under the cursor, in place, inside the active
/// pane — and never touches the other one.
///
/// The two `.txt` files are selected and the cursor is put somewhere else on
/// purpose. `file.copy` and `file.move` prefer the selection; `file.rename`
/// does not, because it renames exactly one thing and a selection of two has no
/// single answer. Without the disagreement this script would pass against a
/// handler that read the selection, since with nothing selected the selection
/// *is* the cursor entry.
#[test]
fn shift_f6_renames_the_cursor_entry_inside_the_active_pane() {
    let dir = two_directories();
    run_ok(
        dir.path(),
        &format!(
            "{PANES_APART}\
             exec select.pattern {{\"pattern\":\"*.txt\"}}\n\
             exec cursor.to {{\"index\":3}}\n\
             exec file.rename {{\"name\":\"gamma.renamed\"}}\n"
        ),
    );

    assert_eq!(
        names(&dir.path().join("inbox")),
        set(&["alpha.txt", "beta.txt", "gamma.renamed"]),
        "the rename happened in the ACTIVE pane's directory"
    );
    assert_eq!(
        fs::read(dir.path().join("inbox").join("gamma.renamed")).expect("read gamma.renamed"),
        b"gamma",
        "the same file under a new name, not a new empty one"
    );
    assert!(
        names(&dir.path().join("outbox")).is_empty(),
        "a rename in place never reaches the other pane"
    );
}

/// `Alt+F5`: the selection, packed into one archive named by the argument,
/// written into the directory the other pane is standing in.
///
/// Destination pane + archive members are the whole test. A handler that
/// packed into the active pane, or that copied instead of packing, would
/// still exit 0.
#[test]
fn alt_f5_packs_the_selection_into_the_other_panes_directory() {
    let dir = two_directories();
    run_ok(
        dir.path(),
        &format!(
            "{PANES_APART}\
             exec select.pattern {{\"pattern\":\"*.txt\"}}\n\
             exec file.pack {{\"name\":\"bundle.zip\"}}\n"
        ),
    );

    assert_eq!(
        names(&dir.path().join("outbox")),
        set(&["bundle.zip"]),
        "exactly one archive named by the argument must land in the other pane"
    );
    assert_eq!(
        names(&dir.path().join("inbox")),
        set(&["alpha.txt", "beta.txt", "gamma.log"]),
        "a pack leaves its sources where they were"
    );

    let archive = dir.path().join("outbox").join("bundle.zip");
    let parent = Arc::new(LocalProvider::new(
        archive
            .parent()
            .expect("archive has a parent")
            .to_path_buf(),
    ));
    let zip = ZipArchiveProvider::new(
        Arc::clone(&parent) as Arc<dyn VfsProvider + Send + Sync>,
        VPath::parse("/bundle.zip").expect("archive vpath"),
    );
    let mut members: Vec<String> = zip
        .list(&VPath::parse("/").expect("root"), ListOptions::default())
        .expect("list archive root")
        .map(|entry| entry.expect("entry").name.display())
        .collect();
    members.sort();
    assert_eq!(members, vec!["alpha.txt".to_owned(), "beta.txt".to_owned()]);
    assert_eq!(
        zip.read(&VPath::parse("/alpha.txt").expect("alpha"))
            .expect("open alpha")
            .read_to_end()
            .expect("drain alpha"),
        b"alpha",
        "and the member bytes arrived, not just the names"
    );
}

/// `F7`: a directory in the active pane, named by the argument.
#[test]
fn f7_makes_a_directory_in_the_active_pane() {
    let dir = two_directories();
    run_ok(
        dir.path(),
        &format!(
            "{PANES_APART}\
             exec file.mkdir {{\"name\":\"made\"}}\n"
        ),
    );

    assert!(
        dir.path().join("inbox").join("made").is_dir(),
        "the directory belongs to the active pane"
    );
    assert!(
        !dir.path().join("outbox").join("made").exists(),
        "and not to the other one"
    );
}

/// `Shift+Delete`: exactly the chosen entries, and no others — including a
/// non-empty directory, whole.
///
/// The subdirectory is added here rather than in [`two_directories`] so the
/// other scripts' `cursor.to` indices stay as they are. It is the only thing in
/// this file that can tell the handler's `recursive: true` from `false`: a real
/// `rmdir` refuses a non-empty directory, so a chosen set of plain files would
/// pass either way, and the flag is advertised in `docs/running-quickthorn.md` as
/// "recursive and unrecoverable".
#[test]
fn shift_delete_removes_exactly_the_chosen_entries() {
    let dir = two_directories();
    fs::create_dir(dir.path().join("inbox").join("nested")).expect("create nested");
    fs::write(
        dir.path().join("inbox").join("nested").join("inner.dat"),
        b"inner",
    )
    .expect("write inner.dat");

    // Task 7.1/7.2: `file.delete_permanent` now refuses an unconfirmed call
    // while `[safety] confirm_permanent_delete` is on — its default. This
    // session opens no `--settings-store`, so it falls back to the
    // platform default settings path (whatever that machine's real
    // settings.toml, if any, says), which this test must not depend on to
    // stay deterministic. Confirmation is supplied explicitly so this test
    // keeps proving its original subject — exactly the chosen entries,
    // including a non-empty directory, go through the real Shift+Delete
    // keystroke path — regardless of what is on disk at that path.
    run_ok(
        dir.path(),
        &format!(
            "{PANES_APART}\
             exec select.pattern {{\"pattern\":\"*.txt\"}}\n\
             exec select.pattern {{\"pattern\":\"nested\"}}\n\
             exec file.delete_permanent {{\"confirmed\":true}}\n"
        ),
    );

    assert_eq!(
        names(&dir.path().join("inbox")),
        set(&["gamma.log"]),
        "the chosen entries are gone — the two `.txt` files AND the non-empty \
         directory — and the unchosen one is not"
    );
    assert!(
        !dir.path().join("inbox").join("nested").exists(),
        "a non-recursive delete would have refused the directory and left it here"
    );
}

/// A dispatch with nothing selected and no cursor is refused, and the refusal
/// stops the session non-zero — never read as "everything in this directory".
///
/// The exit status is the point: a script that read this as success would carry
/// on believing a copy happened.
#[test]
fn a_dispatch_with_nothing_chosen_fails_the_session() {
    let dir = two_directories();
    let output = run_workspace_script(dir.path(), "exec file.copy\n");

    assert!(
        !output.status.success(),
        "a file operation with nothing chosen must fail the session"
    );
    assert!(
        names(&dir.path().join("outbox")).is_empty(),
        "and must not have copied the whole directory"
    );
}

/// A queued operation that cannot finish stops the session with a non-zero exit
/// instead of hanging.
///
/// The handlers submit under `ConflictPolicy::Ask`, which is right for the
/// interactive frontend they exist for and impossible for a script. Copying
/// onto a name that is already taken parks the job on a question nobody can
/// answer — so the session must report it, promptly, rather than wait out its
/// deadline.
#[test]
fn a_job_parked_on_a_collision_fails_the_session_instead_of_hanging() {
    let dir = two_directories();
    fs::write(dir.path().join("outbox").join("alpha.txt"), b"occupied")
        .expect("occupy the destination");

    let output = run_workspace_script(
        dir.path(),
        &format!(
            "{PANES_APART}\
             exec select.pattern {{\"pattern\":\"alpha.txt\"}}\n\
             exec file.copy\n"
        ),
    );

    assert!(
        !output.status.success(),
        "a job parked on a collision must fail the session; stdout:\n{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("collision"),
        "the message must say what happened, got:\n{stderr}"
    );
    assert_eq!(
        fs::read(dir.path().join("outbox").join("alpha.txt")).expect("read alpha.txt"),
        b"occupied",
        "a parked job has written nothing"
    );
}

/// The regression guard for every script that worked before this session had a
/// queue: a directive stream that dispatches no file operation behaves exactly
/// as it did, with no queue-related output or delay.
#[test]
fn a_script_with_no_file_operation_is_unchanged() {
    let dir = two_directories();
    let output = run_workspace_script(
        dir.path(),
        "exec select.pattern {\"pattern\":\"*box\"}\nquery selection left\nquery window left\n",
    );

    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter(|line| !line.starts_with("window: "))
            .map(|line| {
                if let Some(rest) = line.strip_prefix("selection: ") {
                    format!("selection: {rest}")
                } else {
                    line.split('\t').next().unwrap_or(line).to_owned()
                }
            })
            .collect::<Vec<_>>(),
        vec![
            "selection: inbox outbox".to_owned(),
            "..".to_owned(),
            "inbox".to_owned(),
            "outbox".to_owned()
        ],
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).is_empty(),
        "an empty queue must say nothing at all"
    );
}

#[test]
fn phase4_real_cli_follows_rename_and_new_folder_after_watch_arrival() {
    let fixture = tempfile::tempdir().expect("owned fixture");
    fs::write(fixture.path().join("original.txt"), b"same object").expect("fixture file");
    let profile = tempfile::tempdir().expect("isolated session");
    let mut child = quickthorn_cli()
        .args(["workspace", "--root"])
        .arg(fixture.path())
        .arg("--session-store")
        .arg(profile.path().join("session.toml"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("CLI");
    let mut input = child.stdin.take().expect("stdin");
    let output = child.stdout.take().expect("stdout");
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(output).lines() {
            if tx.send(line.expect("CLI line")).is_err() {
                break;
            }
        }
    });
    writeln!(input, "exec cursor.quick_search {{\"action\":\"text\",\"text\":\"original\"}}\nexec file.rename {{\"name\":\"renamed.txt\"}}").expect("rename");
    fn wait_cursor(
        input: &mut std::process::ChildStdin,
        rx: &std::sync::mpsc::Receiver<String>,
        expected: &str,
    ) {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            writeln!(input, "query cursor left").expect("poll cursor");
            loop {
                let line = rx
                    .recv_timeout(Duration::from_secs(15))
                    .expect("CLI responds");
                if let Some(name) = line.strip_prefix("cursor: ") {
                    if name == expected {
                        return;
                    }
                    break;
                }
            }
            assert!(Instant::now() < deadline, "cursor never reached {expected}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    wait_cursor(&mut input, &rx, "renamed.txt");
    assert_eq!(
        fs::read(fixture.path().join("renamed.txt")).expect("renamed contents"),
        b"same object"
    );
    writeln!(input, "exec file.mkdir {{\"name\":\"created\"}}").expect("mkdir");
    wait_cursor(&mut input, &rx, "created");
    assert!(fixture.path().join("created").is_dir());
    drop(input);
    assert!(child.wait().expect("CLI exited").success());
    reader.join().expect("stdout reader");
}

#[test]
fn copy_into_and_delete_inside_zip_become_visible_without_manual_refresh() {
    let dir = two_directories();
    let stdout = run_ok(
        dir.path(),
        &format!(
            "{PANES_APART}\
             exec select.pattern {{\"pattern\":\"*.txt\"}}\n\
             exec file.pack {{\"name\":\"bundle.zip\"}}\n\
             exec panel.switch\n\
             exec nav.refresh\n\
             exec cursor.to {{\"index\":1}}\n\
             exec nav.enter\n\
             exec panel.switch\n\
             exec select.clear\n\
             exec cursor.to {{\"index\":3}}\n\
             exec file.copy\n\
             query window left\n\
             exec panel.switch\n\
             exec cursor.to {{\"index\":1}}\n\
             exec file.delete_permanent {{\"confirmed\":true}}\n\
             query window left\n"
        ),
    );

    let mut windows: Vec<Vec<&str>> = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    for line in stdout.lines() {
        if line.contains('\t') {
            current.push(line.split('\t').next().unwrap_or(line));
        } else if !current.is_empty() {
            windows.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        windows.push(current);
    }

    assert_eq!(windows.len(), 2, "expected two window dumps, got {stdout}");
    assert_eq!(
        windows[0],
        vec!["..", "alpha.txt", "beta.txt", "gamma.log"],
        "copied file must appear in the zip pane without manual nav.refresh"
    );
    assert_eq!(
        windows[1],
        vec!["..", "beta.txt", "gamma.log"],
        "deleted file must vanish from the zip pane without manual nav.refresh"
    );
}

#[test]
fn compressed_tar_workspace_copy_reads_real_member_bytes() {
    for (name, bytes) in [
        (
            "nested.tar.xz",
            include_bytes!(
                "../../../crates/quickthorn-vfs/tests/fixtures/compressed-tar/nested.tar.xz"
            )
            .as_slice(),
        ),
        (
            "nested.tar.zst",
            include_bytes!(
                "../../../crates/quickthorn-vfs/tests/fixtures/compressed-tar/nested.tar.zst"
            )
            .as_slice(),
        ),
        (
            "nested.tar.bz2",
            include_bytes!(
                "../../../crates/quickthorn-vfs/tests/fixtures/compressed-tar/nested.tar.bz2"
            )
            .as_slice(),
        ),
    ] {
        let dir = two_directories();
        fs::write(dir.path().join("inbox").join(format!("z-{name}")), bytes).unwrap();
        let stdout = run_ok(
            dir.path(),
            &format!(
                "{PANES_APART}\
             exec cursor.last\n\
             exec nav.enter\n\
             query window right\n\
             exec cursor.last\n\
             exec nav.enter\n\
             exec cursor.last\n\
             exec file.copy\n\
             exec nav.parent\n\
             exec nav.parent\n"
            ),
        );
        assert!(stdout.contains("nested"), "{name}: {stdout}");
        assert_eq!(
            fs::read(dir.path().join("outbox").join("inside.txt")).unwrap(),
            b"archive member payload\n",
            "{name}"
        );
    }
}
