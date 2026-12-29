//! Product loop for whole-selection summaries, keyboard range, and captured
//! Copy outcomes through `quickthorn-cli workspace`.
//!
//! Asserts destination-directory names and bytes (P2 / runtime integrity): a
//! no-op `file.copy` leaves an empty destination and fails these tests.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

/// Point the two panes at the two directories: left at `outbox`, right at
/// `inbox`, with the RIGHT pane active — same seam as `workspace_file_ops.rs`.
const PANES_APART: &str = "exec cursor.to {\"index\":2}\n\
                           exec nav.enter\n\
                           exec panel.switch\n\
                           exec cursor.to {\"index\":1}\n\
                           exec nav.enter\n";

fn run_workspace_script(root: &Path, script: &str) -> Output {
    let session_dir = tempfile::tempdir().expect("session store dir");
    let session_path = session_dir.path().join("session.toml");
    let mut child = quickthorn_cli()
        .arg("workspace")
        .arg("--root")
        .arg(root)
        .arg("--session-store")
        .arg(&session_path)
        .arg("--settings-store")
        .arg(session_dir.path().join("settings.toml"))
        .arg("--connections-store")
        .arg(session_dir.path().join("connections.toml"))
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

fn bytes_by_name(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fs::read_dir(dir)
        .expect("read_dir")
        .map(|entry| {
            let entry = entry.expect("entry");
            let name = entry.file_name().to_string_lossy().into_owned();
            let contents = fs::read(entry.path()).expect("read file");
            (name, contents)
        })
        .collect()
}

fn parse_selection_summary(stdout: &str) -> serde_json::Value {
    let line = stdout
        .lines()
        .find(|line| line.starts_with("selection-summary: "))
        .expect("selection-summary record");
    serde_json::from_str(line.strip_prefix("selection-summary: ").expect("prefix"))
        .expect("selection-summary JSON")
}

fn parse_selection(stdout: &str) -> BTreeSet<String> {
    stdout
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("selection: "))
        .map(|rest| {
            if rest == "(none)" {
                BTreeSet::new()
            } else {
                rest.split(' ').map(str::to_owned).collect()
            }
        })
        .expect("selection record")
}

fn window_names(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .filter(|line| line.contains('\t') && !line.starts_with("window: "))
        .map(|line| line.split('\t').next().unwrap_or(line).to_owned())
        .collect()
}

fn two_panes_with_files(files: &[(&str, &[u8])]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::create_dir(dir.path().join("inbox")).expect("create inbox");
    fs::create_dir(dir.path().join("outbox")).expect("create outbox");
    for (name, contents) in files {
        fs::write(dir.path().join("inbox").join(name), contents).expect("write source file");
    }
    dir
}

fn write_numbered_sources(
    inbox: &Path,
    count: usize,
) -> (BTreeSet<String>, BTreeMap<String, Vec<u8>>, u64) {
    let mut expected_names = BTreeSet::new();
    let mut expected_bytes = BTreeMap::new();
    let mut known_bytes = 0_u64;
    for index in 0..count {
        let name = format!("item-{index:05}.txt");
        let contents = format!("{name}\n").into_bytes();
        known_bytes += contents.len() as u64;
        fs::write(inbox.join(&name), &contents).expect("write source file");
        expected_names.insert(name.clone());
        expected_bytes.insert(name, contents);
    }
    (expected_names, expected_bytes, known_bytes)
}

/// Whole-selection summary after Select All of 10,000 files created here.
/// Copy of that many files exceeds quickthorn-cli's 30s queue-settle budget in a
/// debug test binary; destination bytes for a full Select All are proven by
/// `select_all_copy_lands_every_file_and_no_others`.
#[test]
fn select_all_summary_matches_the_files_on_disk() {
    const FILE_COUNT: usize = 10_000;
    let dir = tempfile::tempdir().expect("tempdir");
    let inbox = dir.path().join("inbox");
    fs::create_dir(&inbox).expect("create inbox");
    fs::create_dir(dir.path().join("outbox")).expect("create outbox");
    let (expected_names, _, known_bytes) = write_numbered_sources(&inbox, FILE_COUNT);
    let expected_selected = expected_names.len() as u64;

    let stdout = run_ok(
        dir.path(),
        &format!(
            "{PANES_APART}\
             exec select.all\n\
             query selection-summary right\n"
        ),
    );

    let summary = parse_selection_summary(&stdout);
    assert_eq!(summary["selected_count"], expected_selected);
    assert_eq!(summary["hidden_selected_count"], 0);
    assert_eq!(summary["known_bytes"], known_bytes);
    assert_eq!(summary["unknown_size_count"], 0);
    assert!(summary.get("ids").is_none());
    assert!(summary.get("names").is_none());
    assert!(
        !stdout.contains("item-00000.txt"),
        "bounded summary must not dump selected names, got:\n{stdout}"
    );
}

/// Select All + Copy of a discriminating source set. Destination names and
/// bytes come from the files this test wrote; an empty destination fails.
#[test]
fn select_all_copy_lands_every_file_and_no_others() {
    const FILE_COUNT: usize = 400;
    let dir = tempfile::tempdir().expect("tempdir");
    let inbox = dir.path().join("inbox");
    let outbox = dir.path().join("outbox");
    fs::create_dir(&inbox).expect("create inbox");
    fs::create_dir(&outbox).expect("create outbox");
    let (expected_names, expected_bytes, _) = write_numbered_sources(&inbox, FILE_COUNT);

    run_ok(
        dir.path(),
        &format!(
            "{PANES_APART}\
             exec select.all\n\
             exec file.copy\n"
        ),
    );

    assert_eq!(
        names(&outbox),
        expected_names,
        "Copy must land every selected file and no others"
    );
    assert_eq!(
        bytes_by_name(&outbox),
        expected_bytes,
        "destination bytes must match the sources; an empty destination fails this"
    );
    assert_eq!(
        names(&inbox),
        expected_names,
        "a copy leaves its sources where they were"
    );
}

/// Keyboard range via `select.range_down` marks the inclusive visible range.
#[test]
fn range_down_marks_the_inclusive_visible_pair() {
    let files: &[(&str, &[u8])] = &[
        ("alpha.txt", b"alpha-payload"),
        ("bravo.txt", b"bravo-payload-xx"),
        ("charlie.log", b"charlie-payload-yyyy"),
        ("delta.txt", b"delta-payload-zzzzzz"),
        ("echo.txt", b"echo-payload"),
        ("foxtrot.txt", b"foxtrot-payload-distinct"),
        ("golf.txt", b"golf-payload-qq"),
        ("hotel.txt", b"hotel-payload-rrrr"),
    ];
    let dir = two_panes_with_files(files);
    let stdout = run_ok(
        dir.path(),
        &format!(
            "{PANES_APART}\
             query window right\n\
             exec cursor.to {{\"index\":2}}\n\
             exec select.range_down\n\
             query selection right\n\
             query window right\n"
        ),
    );

    let order = window_names(&stdout);
    assert!(
        order.len() >= 3,
        "fixture listing must expose at least three rows, got {order:?}"
    );
    let expected: BTreeSet<String> = order[2..=3].iter().cloned().collect();
    assert_eq!(
        parse_selection(&stdout),
        expected,
        "one Shift+Down step from index 2 must mark that row and the next"
    );
}

/// Marked context-prepare + Copy: destination is exactly the retained batch.
#[test]
fn marked_prepare_copy_lands_exactly_the_retained_batch() {
    let files: &[(&str, &[u8])] = &[
        ("alpha.txt", b"alpha-bytes-unique"),
        ("bravo.txt", b"bravo-bytes-unique-xx"),
        ("charlie.log", b"charlie-bytes-unique-yyyy"),
        ("echo.txt", b"echo-bytes-unique-zzzzzz"),
    ];
    let dir = two_panes_with_files(files);
    let order = ["alpha.txt", "bravo.txt", "charlie.log", "echo.txt"];
    let alpha = order.iter().position(|n| *n == "alpha.txt").unwrap() + 1;
    let charlie = order.iter().position(|n| *n == "charlie.log").unwrap() + 1;
    let retained = ["alpha.txt", "charlie.log"];

    run_ok(
        dir.path(),
        &format!(
            "{PANES_APART}\
             exec select.toggle_at {{\"index\":{alpha}}}\n\
             exec select.toggle_at {{\"index\":{charlie}}}\n\
             exec cursor.to {{\"index\":{charlie}}}\n\
             exec select.context_prepare\n\
             exec file.copy\n"
        ),
    );

    let dest = dir.path().join("outbox");
    let expected_names: BTreeSet<String> = retained.iter().map(|n| (*n).to_owned()).collect();
    assert_eq!(names(&dest), expected_names);
    for name in retained {
        assert_eq!(
            fs::read(dest.join(name)).expect("read dest file"),
            files
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, bytes)| *bytes)
                .expect("fixture bytes"),
            "{name} bytes must arrive; an empty destination fails this"
        );
    }
    assert!(
        !dest.join("bravo.txt").exists() && !dest.join("echo.txt").exists(),
        "unmarked files must not appear in the destination"
    );
}

/// Unmarked context-prepare + Copy: only the pointed file lands, and both
/// marks survive, including the filtered-out row.
#[test]
fn unmarked_prepare_copy_keeps_hidden_marks() {
    let files: &[(&str, &[u8])] = &[
        ("alpha.txt", b"alpha-hidden-mark-src"),
        ("bravo.txt", b"bravo-visible-unmarked"),
        ("charlie.log", b"charlie-hidden-mark-src"),
        ("echo.txt", b"echo-pointed-unmarked-zzzz"),
    ];
    let dir = two_panes_with_files(files);
    let full_order = ["alpha.txt", "bravo.txt", "charlie.log", "echo.txt"];
    let filtered = ["alpha.txt", "bravo.txt", "echo.txt"];
    let alpha = full_order.iter().position(|n| *n == "alpha.txt").unwrap() + 1;
    let charlie = full_order.iter().position(|n| *n == "charlie.log").unwrap() + 1;
    let echo = filtered.iter().position(|n| *n == "echo.txt").unwrap() + 1;

    let stdout = run_ok(
        dir.path(),
        &format!(
            "{PANES_APART}\
             exec select.toggle_at {{\"index\":{alpha}}}\n\
             exec select.toggle_at {{\"index\":{charlie}}}\n\
             exec nav.quick_filter {{\"pattern\":\"*.txt\"}}\n\
             exec select.context_prepare {{\"index\":{echo}}}\n\
             exec file.copy\n\
             exec nav.quick_filter {{\"pattern\":\"\"}}\n\
             query selection right\n"
        ),
    );

    let dest = dir.path().join("outbox");
    assert_eq!(
        parse_selection(&stdout),
        BTreeSet::from([
            full_order[alpha - 1].to_owned(),
            full_order[charlie - 1].to_owned(),
        ])
    );
    assert_eq!(names(&dest), BTreeSet::from(["echo.txt".to_owned()]));
    assert_eq!(
        fs::read(dest.join("echo.txt")).expect("read echo.txt"),
        b"echo-pointed-unmarked-zzzz",
        "only the pointed file's bytes may land"
    );
    for hidden in ["alpha.txt", "charlie.log", "bravo.txt"] {
        assert!(
            !dest.join(hidden).exists(),
            "{hidden} must not appear after unmarked prepare"
        );
    }
}
