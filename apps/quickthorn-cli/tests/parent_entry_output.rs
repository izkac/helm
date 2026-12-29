//! `quickthorn-cli ls` / `sort` / `filter` stay content-only after the pane parent
//! entry, and workspace `query window` reports that entry by its flag.
//!
//! Offsets on the one-shot commands are content offsets. A content row whose
//! name is `..` is still printed; only `is_parent` is dropped.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

fn run(args: &[&std::ffi::OsStr]) -> Output {
    quickthorn_cli()
        .args(args)
        .output()
        .expect("quickthorn-cli binary must spawn and run to completion")
}

fn stdout_of(output: &Output) -> String {
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Nested directory so the listed path is never a namespace root.
/// Files are named and sized so name order and size order disagree.
fn content_dir() -> (tempfile::TempDir, PathBuf) {
    let root = tempfile::tempdir().expect("tempdir");
    let dir = root.path().join("listed");
    fs::create_dir(&dir).expect("create listed");
    fs::write(dir.join("a.txt"), vec![0u8; 10]).expect("write a.txt");
    fs::write(dir.join("m.txt"), vec![0u8; 1]).expect("write m.txt");
    fs::write(dir.join("z.txt"), vec![0u8; 20]).expect("write z.txt");
    (root, dir)
}

fn lines_of(stdout: &str) -> Vec<&str> {
    stdout.lines().collect()
}

#[test]
fn ls_non_root_prints_content_only_in_content_order() {
    let (_root, dir) = content_dir();
    let stdout = stdout_of(&run(&["ls".as_ref(), dir.as_os_str()]));
    assert_eq!(
        lines_of(&stdout),
        vec!["a.txt", "m.txt", "z.txt"],
        "first page must be the content rows, with no parent entry, got:\n{stdout}"
    );
    assert!(
        !stdout.lines().any(|line| line == ".."),
        "a non-root listing must not print the parent row, got:\n{stdout}"
    );
}

#[test]
fn ls_non_root_offset_is_a_content_offset() {
    let (_root, dir) = content_dir();
    let page = stdout_of(&run(&[
        "ls".as_ref(),
        dir.as_os_str(),
        "--offset".as_ref(),
        "0".as_ref(),
        "--len".as_ref(),
        "2".as_ref(),
    ]));
    assert_eq!(
        lines_of(&page),
        vec!["a.txt", "m.txt"],
        "offset 0 len 2 must be the first two content rows, got:\n{page}"
    );

    let slice = stdout_of(&run(&[
        "ls".as_ref(),
        dir.as_os_str(),
        "--offset".as_ref(),
        "1".as_ref(),
        "--len".as_ref(),
        "1".as_ref(),
    ]));
    assert_eq!(
        lines_of(&slice),
        vec!["m.txt"],
        "offset 1 must stay the second content row, got:\n{slice}"
    );
}

#[test]
fn ls_empty_non_root_prints_nothing() {
    let root = tempfile::tempdir().expect("tempdir");
    let dir = root.path().join("empty");
    fs::create_dir(&dir).expect("create empty");
    let stdout = stdout_of(&run(&["ls".as_ref(), dir.as_os_str()]));
    assert_eq!(stdout, "", "an empty non-root directory has no content row");
}

#[test]
fn sort_and_filter_skip_the_parent_and_keep_content_offsets() {
    let (_root, dir) = content_dir();

    let by_name = stdout_of(&run(&[
        "sort".as_ref(),
        dir.as_os_str(),
        "--key".as_ref(),
        "name".as_ref(),
        "--offset".as_ref(),
        "1".as_ref(),
        "--len".as_ref(),
        "1".as_ref(),
    ]));
    assert_eq!(
        lines_of(&by_name),
        vec!["m.txt"],
        "sort offset 1 must be the second content name, got:\n{by_name}"
    );

    let by_size = stdout_of(&run(&[
        "sort".as_ref(),
        dir.as_os_str(),
        "--key".as_ref(),
        "size".as_ref(),
        "--desc".as_ref(),
    ]));
    assert_eq!(
        lines_of(&by_size),
        vec!["z.txt", "a.txt", "m.txt"],
        "size-desc content order must not lead with the parent entry, got:\n{by_size}"
    );
    let size_slice = stdout_of(&run(&[
        "sort".as_ref(),
        dir.as_os_str(),
        "--key".as_ref(),
        "size".as_ref(),
        "--desc".as_ref(),
        "--offset".as_ref(),
        "1".as_ref(),
        "--len".as_ref(),
        "1".as_ref(),
    ]));
    assert_eq!(
        lines_of(&size_slice),
        vec!["a.txt"],
        "sort offset 1 must be the second content row under size-desc, got:\n{size_slice}"
    );

    // `..` does not match `m`, but the parent entry is pinned in front of
    // the filtered content. Printing every row would lead with `..`.
    let filtered = stdout_of(&run(&["filter".as_ref(), dir.as_os_str(), "m".as_ref()]));
    assert_eq!(
        lines_of(&filtered),
        vec!["m.txt"],
        "filter must print the matching content row and not the parent entry, got:\n{filtered}"
    );

    let filtered_slice = stdout_of(&run(&[
        "filter".as_ref(),
        dir.as_os_str(),
        "txt".as_ref(),
        "--offset".as_ref(),
        "1".as_ref(),
        "--len".as_ref(),
        "1".as_ref(),
    ]));
    assert_eq!(
        lines_of(&filtered_slice),
        vec!["m.txt"],
        "filter offset 1 must be the second matching content row, got:\n{filtered_slice}"
    );
}

#[test]
fn content_entry_named_dotdot_still_prints() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture = dir.path().join("dotdot.toml");
    fs::write(
        &fixture,
        "\
[entry.\"/\"]
kind = \"dir\"

[entry.\"/..\"]
kind = \"file\"
size = 4

[entry.\"/keep.txt\"]
kind = \"file\"
size = 1
",
    )
    .expect("write fixture");

    let stdout = stdout_of(&run(&[
        "ls".as_ref(),
        "--provider".as_ref(),
        "fake".as_ref(),
        "--fixture".as_ref(),
        fixture.as_os_str(),
    ]));
    let lines: BTreeSet<&str> = stdout.lines().collect();
    assert_eq!(
        stdout.lines().count(),
        2,
        "the fixture has two content rows, got:\n{stdout}"
    );
    assert_eq!(
        lines,
        BTreeSet::from(["..", "keep.txt"]),
        "a content row named `..` must print; only the parent flag is dropped, got:\n{stdout}"
    );
}

fn run_workspace(root: &Path, script: &str) -> Output {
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
        .expect("write script");
    child
        .wait_with_output()
        .expect("quickthorn-cli workspace must run to completion")
}

fn tab_lines(stdout: &str) -> Vec<&str> {
    stdout.lines().filter(|line| line.contains('\t')).collect()
}

fn json_field(stdout: &str, key: &str) -> u64 {
    let line = stdout
        .lines()
        .find(|line| line.starts_with("window: "))
        .expect("window summary");
    let needle = format!("\"{key}\":");
    let rest = line.split(&needle).nth(1).expect("summary field");
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().expect("summary number")
}

#[test]
fn workspace_query_window_reports_the_parent_flag_off_root() {
    let (_root, dir) = content_dir();
    let output = run_workspace(dir.as_path(), "query window left\n");
    let stdout = stdout_of(&output);
    assert_eq!(
        tab_lines(&stdout),
        vec!["..\t0\tparent", "a.txt\t10", "m.txt\t1", "z.txt\t20"],
        "parent row carries the flag; content rows stay name\\tsize, got:\n{stdout}"
    );
    assert_eq!(json_field(&stdout, "total"), 3, "total counts content only");
    assert_eq!(
        json_field(&stdout, "row_count"),
        4,
        "row_count includes the parent entry"
    );
}

fn namespace_root() -> PathBuf {
    #[cfg(windows)]
    {
        let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_owned());
        PathBuf::from(format!("{drive}\\"))
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("/")
    }
}

#[test]
fn workspace_query_window_has_no_parent_line_at_namespace_root() {
    let output = run_workspace(&namespace_root(), "query window left\n");
    let stdout = stdout_of(&output);
    assert!(
        !tab_lines(&stdout)
            .iter()
            .any(|line| line.ends_with("\tparent")),
        "a namespace root has no parent entry, got:\n{stdout}"
    );
    assert_eq!(
        json_field(&stdout, "total"),
        json_field(&stdout, "row_count"),
        "without a parent entry, row_count is the content total"
    );
}
