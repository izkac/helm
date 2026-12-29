//! Integration tests for `quickthorn-cli sort` and `quickthorn-cli filter` in their
//! real local-disk mode (Task 6.2): both reuse Task 6.1's plumbing
//! (`VPath::from_os_path` + the platform `MountTable` + a `ListingSession`),
//! then dispatch `Command::SetSort`/`Command::SetFilter` through
//! `quickthorn_core::handle_command` before `Query::ListWindow` +
//! `quickthorn_core::handle_query` — the real engine's sort/filter views, exercised
//! headless through the built binary, exactly like `tests/ls_local.rs` does
//! for plain `ls`.
//!
//! Same rationale as `tests/ls_local.rs` for using a plain
//! `std::process::Command` (no `assert_cmd` dependency in this workspace) and
//! for the crate-wide `expect`/`unwrap` allow (this file compiles as its own
//! integration-test binary, never linked into the shipped `quickthorn-cli` binary).
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::process::{Command, Output};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

fn run(args: &[&std::ffi::OsStr]) -> Output {
    quickthorn_cli()
        .args(args)
        .output()
        .expect("quickthorn-cli binary must spawn and run to completion")
}

// -- sort ----------------------------------------------------------------

/// Anti-no-op by construction: names are alphabetically `aaa < bbb < ccc`,
/// but sizes are `bbb`(largest) > `ccc`(middle) > `aaa`(smallest) — so
/// neither name-asc (the default) nor name-desc happens to reproduce
/// size-desc order. A dispatch that silently no-op'd `SetSort` (or dispatched
/// it but never re-queried) would fail this, whichever of those two
/// coincidental orders it fell back to.
#[test]
fn sort_by_size_desc_orders_files_non_increasing_after_dirs() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::create_dir(dir.path().join("zzz_subdir")).expect("create subdir");
    fs::write(dir.path().join("aaa.txt"), vec![0u8; 1]).expect("write aaa.txt");
    fs::write(dir.path().join("bbb.txt"), vec![0u8; 1000]).expect("write bbb.txt");
    fs::write(dir.path().join("ccc.txt"), vec![0u8; 500]).expect("write ccc.txt");

    let output = run(&[
        "sort".as_ref(),
        dir.path().as_os_str(),
        "--key".as_ref(),
        "size".as_ref(),
        "--desc".as_ref(),
    ]);
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    let dir_pos = stdout.find("zzz_subdir").expect("subdir must be listed");
    let bbb_pos = stdout.find("bbb.txt").expect("bbb.txt must be listed");
    let ccc_pos = stdout.find("ccc.txt").expect("ccc.txt must be listed");
    let aaa_pos = stdout.find("aaa.txt").expect("aaa.txt must be listed");

    assert!(
        dir_pos < bbb_pos && dir_pos < ccc_pos && dir_pos < aaa_pos,
        "dirs must still sort before files under --key size, got:\n{stdout}"
    );
    assert!(
        bbb_pos < ccc_pos && ccc_pos < aaa_pos,
        "expected non-increasing size order (bbb=1000, ccc=500, aaa=1), got:\n{stdout}"
    );
}

/// `--key name` (no `--desc`) must show the engine's real natural,
/// case-insensitive ordering — `file2` before `file10` — not a plain
/// lexicographic sort (which would put `file10` first).
#[test]
fn sort_by_name_default_direction_shows_natural_order() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("file10.txt"), b"x").expect("write file10.txt");
    fs::write(dir.path().join("file2.txt"), b"x").expect("write file2.txt");

    let output = run(&[
        "sort".as_ref(),
        dir.path().as_os_str(),
        "--key".as_ref(),
        "name".as_ref(),
    ]);
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    let file2_pos = stdout.find("file2.txt").expect("file2.txt must be listed");
    let file10_pos = stdout
        .find("file10.txt")
        .expect("file10.txt must be listed");
    assert!(
        file2_pos < file10_pos,
        "natural order must place file2.txt before file10.txt, got:\n{stdout}"
    );
}

/// Fix-round brief finding 8 (nit): `sort`'s `path` positional now defaults
/// to `.`, matching `ls`'s existing default — omitting it entirely must
/// resolve against `cwd`, just like `ls .` already does.
#[test]
fn sort_path_defaults_to_cwd_when_omitted() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("only.txt"), b"x").expect("write file");

    let output = quickthorn_cli()
        .current_dir(dir.path())
        .args(["sort", "--key", "name"])
        .output()
        .expect("quickthorn-cli binary must spawn and run to completion");

    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("only.txt"),
        "omitting `path` must default to cwd, got:\n{stdout}"
    );
}

/// An invalid `--key` must be rejected (clap-level or typed error) with a
/// non-zero exit, never silently fall back to a default key.
#[test]
fn sort_invalid_key_exits_non_zero() {
    let dir = tempfile::tempdir().expect("tempdir");

    let output = run(&[
        "sort".as_ref(),
        dir.path().as_os_str(),
        "--key".as_ref(),
        "bogus".as_ref(),
    ]);
    assert!(
        !output.status.success(),
        "an invalid --key must not silently succeed"
    );
    assert!(!output.stderr.is_empty(), "expected an error message");
}

// -- filter ----------------------------------------------------------------

/// Substring filter, case-insensitive: `rep` (and its uppercase form `REP`)
/// must match `report.pdf` but not `notes.txt`.
#[test]
fn filter_substring_matches_case_insensitively() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("report.pdf"), b"x").expect("write report.pdf");
    fs::write(dir.path().join("notes.txt"), b"x").expect("write notes.txt");

    let output = run(&["filter".as_ref(), dir.path().as_os_str(), "rep".as_ref()]);
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("report.pdf"),
        "pattern `rep` must match report.pdf, got:\n{stdout}"
    );
    assert!(
        !stdout.contains("notes.txt"),
        "pattern `rep` must not match notes.txt, got:\n{stdout}"
    );

    let output_upper = run(&["filter".as_ref(), dir.path().as_os_str(), "REP".as_ref()]);
    assert!(output_upper.status.success());
    let stdout_upper = String::from_utf8_lossy(&output_upper.stdout);
    assert!(
        stdout_upper.contains("report.pdf"),
        "pattern `REP` must match case-insensitively, got:\n{stdout_upper}"
    );
}

/// Glob mode (`*`/`?` present): the pattern must match the WHOLE name, not
/// just a substring — `*.txt` matches `keep.txt` but not `keep.txtx`.
#[test]
fn filter_glob_matches_whole_name() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("keep.txt"), b"x").expect("write keep.txt");
    fs::write(dir.path().join("keep.txtx"), b"x").expect("write keep.txtx");

    let output = run(&["filter".as_ref(), dir.path().as_os_str(), "*.txt".as_ref()]);
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("keep.txt\n") || stdout.trim_end() == "keep.txt",
        "glob *.txt must match keep.txt, got:\n{stdout}"
    );
    assert!(
        !stdout.contains("keep.txtx"),
        "glob *.txt must not match keep.txtx (whole-name match), got:\n{stdout}"
    );
}

/// A filter must narrow the printed row count, not just re-order or leave it
/// unchanged — the anti-no-op check the brief asks for on the "total" axis.
#[test]
fn filter_narrows_row_count() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("alpha_match.txt"), b"x").expect("write alpha_match.txt");
    fs::write(dir.path().join("beta_match.txt"), b"x").expect("write beta_match.txt");
    fs::write(dir.path().join("gamma_skip.txt"), b"x").expect("write gamma_skip.txt");

    let unfiltered = run(&["ls".as_ref(), dir.path().as_os_str()]);
    assert!(unfiltered.status.success());
    let unfiltered_lines = String::from_utf8_lossy(&unfiltered.stdout)
        .lines()
        .filter(|l| !l.is_empty())
        .count();
    assert_eq!(unfiltered_lines, 3, "test fixture assumption: 3 total rows");

    let filtered = run(&["filter".as_ref(), dir.path().as_os_str(), "match".as_ref()]);
    assert!(
        filtered.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&filtered.stderr)
    );
    let stdout = String::from_utf8_lossy(&filtered.stdout);
    let filtered_lines = stdout.lines().filter(|l| !l.is_empty()).count();
    assert_eq!(
        filtered_lines, 2,
        "filter must narrow to exactly the 2 matching rows, got:\n{stdout}"
    );
    assert!(filtered_lines < unfiltered_lines);
}
