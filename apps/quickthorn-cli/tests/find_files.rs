//! Integration tests for `quickthorn-cli find` (Phase 6 find-files product loop).
//!
//! Drives the built binary against a real temp tree — name hits, content hits,
//! and domain paths (not exit 0 alone).
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::io::Write;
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

fn run_workspace(root: &std::path::Path, script: &str) -> Output {
    // Path must not exist yet — an empty NamedTempFile would be treated as a
    // present store and open_from_session would fall back to VFS `/`.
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
        .as_mut()
        .expect("stdin")
        .write_all(script.as_bytes())
        .expect("write script");
    child
        .wait_with_output()
        .expect("quickthorn-cli workspace must run to completion")
}

fn fixture_tree() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::create_dir_all(dir.path().join("nest")).expect("nest");
    fs::write(dir.path().join("nest/target.txt"), b"name-only").expect("target");
    fs::write(dir.path().join("nest/other.txt"), b"nope").expect("other");
    fs::create_dir_all(dir.path().join("docs")).expect("docs");
    fs::write(
        dir.path().join("docs/match.txt"),
        b"hello FIND_NEEDLE world",
    )
    .expect("match");
    fs::write(dir.path().join("docs/miss.txt"), b"no needle here").expect("miss");
    dir
}

#[test]
fn find_name_reports_nested_hit_path() {
    let dir = fixture_tree();
    let output = run(&[
        "find".as_ref(),
        "--root".as_ref(),
        dir.path().as_os_str(),
        "--name".as_ref(),
        "target.txt".as_ref(),
    ]);
    assert!(
        output.status.success(),
        "expected success, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("nest/target.txt") || stdout.contains("nest\\target.txt"),
        "stdout must include nested hit path, got:\n{stdout}"
    );
    assert!(
        !stdout.contains("other.txt"),
        "unrelated file must not appear, got:\n{stdout}"
    );
}

#[test]
fn find_content_reports_file_with_needle() {
    let dir = fixture_tree();
    let output = run(&[
        "find".as_ref(),
        "--root".as_ref(),
        dir.path().as_os_str(),
        "--name".as_ref(),
        "".as_ref(),
        "--content".as_ref(),
        "FIND_NEEDLE".as_ref(),
    ]);
    assert!(
        output.status.success(),
        "expected success, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("docs/match.txt") || stdout.contains("docs\\match.txt"),
        "content hit must appear, got:\n{stdout}"
    );
    assert!(
        !stdout.contains("miss.txt"),
        "non-matching content file must not appear, got:\n{stdout}"
    );
}

#[test]
fn workspace_find_start_and_query_find_surfaces_hits() {
    let dir = fixture_tree();
    let output = run_workspace(
        dir.path(),
        "exec find.start {\"name\":\"target.txt\"}\nquery find\n",
    );
    assert!(
        output.status.success(),
        "expected success, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("nest/target.txt") || stdout.contains("nest\\target.txt"),
        "query find must print hit path, got:\n{stdout}"
    );
}

#[test]
fn workspace_feed_to_listbox_shows_find_hits_in_the_fed_pane() {
    let dir = fixture_tree();
    let output = run_workspace(
        dir.path(),
        "exec find.start {\"name\":\"target.txt\"}\n\
         exec find.feed_to_listbox\n\
         query window left\n\
         query path left\n",
    );
    assert!(
        output.status.success(),
        "expected success, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("nest/target.txt") || stdout.contains("nest\\target.txt"),
        "the fed pane's window must list the find hit rows, got:\n{stdout}"
    );
    let path_line = stdout
        .lines()
        .find(|l| l.starts_with("path:"))
        .expect("query path must print a path line");
    assert!(
        !path_line.contains("nest"),
        "the fed tab's path must stay its real directory, got: {path_line}"
    );
}

#[test]
fn workspace_find_jump_navigates_pane_to_hit_parent() {
    let dir = fixture_tree();
    let output = run_workspace(
        dir.path(),
        "exec find.start {\"name\":\"target.txt\"}\n\
         exec find.jump {\"index\":0}\n\
         query path left\n\
         query cursor left\n",
    );
    assert!(
        output.status.success(),
        "expected success, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout
            .lines()
            .any(|l| l.starts_with("path:") && l.contains("nest")),
        "jump must set pane path to nest, got:\n{stdout}"
    );
    assert!(
        stdout.contains("cursor: target.txt"),
        "jump must place cursor on target.txt, got:\n{stdout}"
    );
}

#[test]
fn find_failed_root_list_exits_nonzero_with_error() {
    // Readable workspace parent + unreadable find root: FindSession ends
    // Failed (list error), not Complete-with-zero-hits. Must exit non-zero
    // with a clear stderr — not silent empty success.
    let dir = tempfile::tempdir().expect("tempdir");
    let locked = dir.path().join("locked");
    fs::create_dir(&locked).expect("mkdir locked");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        struct Restore<'a>(&'a std::path::Path);
        impl Drop for Restore<'_> {
            fn drop(&mut self) {
                let _ = fs::set_permissions(self.0, fs::Permissions::from_mode(0o755));
            }
        }
        let _restore = Restore(&locked);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).expect("chmod");

        let parent = fs::canonicalize(dir.path()).expect("canonicalize parent");
        let root = parent.join("locked");
        let script = format!(
            "exec find.start {{\"name\":\"x\",\"root\":\"{}\"}}\nquery find\n",
            root.display()
        );
        let output = run_workspace(dir.path(), &script);
        assert!(
            !output.status.success(),
            "failed find must exit non-zero; stdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("find failed")
                || stderr.contains("Failed")
                || stderr.contains("PermissionDenied")
                || stderr.contains("Permission denied")
                || stderr.contains("listing"),
            "stderr must surface find failure / listing_error, got:\n{stderr}"
        );
    }

    #[cfg(not(unix))]
    {
        let _ = (dir, locked);
        // Permission bits are Unix-specific; coverage lives on Linux CI.
    }
}

#[test]
fn find_regex_name_filter_reports_only_pattern_hits() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("report-2024.txt"), b"a").expect("report");
    fs::write(dir.path().join("notes.txt"), b"a").expect("notes");

    let output = run(&[
        "find".as_ref(),
        "--root".as_ref(),
        dir.path().as_os_str(),
        "--name".as_ref(),
        r"^report-\d+\.txt$".as_ref(),
        "--regex".as_ref(),
    ]);
    assert!(
        output.status.success(),
        "expected success, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("report-2024.txt"),
        "regex hit must appear, got:\n{stdout}"
    );
    assert!(
        !stdout.contains("notes.txt"),
        "non-matching file must not appear, got:\n{stdout}"
    );
    assert!(
        stdout.contains("total: 1"),
        "summary must report exactly one hit, got:\n{stdout}"
    );
}

#[test]
fn find_size_range_reports_only_files_within_bounds() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("small.bin"), vec![0u8; 10]).expect("small");
    fs::write(dir.path().join("big.bin"), vec![0u8; 5000]).expect("big");

    let output = run(&[
        "find".as_ref(),
        "--root".as_ref(),
        dir.path().as_os_str(),
        "--name".as_ref(),
        "".as_ref(),
        "--min-size".as_ref(),
        "1000".as_ref(),
        "--max-size".as_ref(),
        "10000".as_ref(),
    ]);
    assert!(
        output.status.success(),
        "expected success, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("big.bin"),
        "in-range file must appear, got:\n{stdout}"
    );
    assert!(
        !stdout.contains("small.bin"),
        "out-of-range file must not appear, got:\n{stdout}"
    );
}

#[test]
fn find_max_depth_zero_excludes_nested_entries() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("top.txt"), b"a").expect("top");
    fs::create_dir_all(dir.path().join("nest")).expect("nest");
    fs::write(dir.path().join("nest/deep.txt"), b"a").expect("deep");

    let output = run(&[
        "find".as_ref(),
        "--root".as_ref(),
        dir.path().as_os_str(),
        "--name".as_ref(),
        ".txt".as_ref(),
        "--max-depth".as_ref(),
        "0".as_ref(),
    ]);
    assert!(
        output.status.success(),
        "expected success, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("top.txt"),
        "depth-0 hit must appear, got:\n{stdout}"
    );
    assert!(
        !stdout.contains("deep.txt"),
        "nested hit beyond the depth cap must not appear, got:\n{stdout}"
    );
}

// `Target.txt` and `target.txt` must coexist: a case-sensitive filesystem,
// which default NTFS and APFS are not.
#[cfg(target_os = "linux")]
#[test]
fn find_match_case_distinguishes_letter_case() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("Target.txt"), b"a").expect("Target");
    fs::write(dir.path().join("target.txt"), b"a").expect("target");

    let insensitive = run(&[
        "find".as_ref(),
        "--root".as_ref(),
        dir.path().as_os_str(),
        "--name".as_ref(),
        "target".as_ref(),
    ]);
    assert!(
        insensitive.status.success(),
        "expected success, stderr:\n{}",
        String::from_utf8_lossy(&insensitive.stderr)
    );
    let stdout = String::from_utf8_lossy(&insensitive.stdout);
    assert!(
        stdout.contains("Target.txt") && stdout.contains("total: 2"),
        "default matching must be case-insensitive, got:\n{stdout}"
    );

    let sensitive = run(&[
        "find".as_ref(),
        "--root".as_ref(),
        dir.path().as_os_str(),
        "--name".as_ref(),
        "target".as_ref(),
        "--match-case".as_ref(),
    ]);
    assert!(
        sensitive.status.success(),
        "expected success, stderr:\n{}",
        String::from_utf8_lossy(&sensitive.stderr)
    );
    let stdout = String::from_utf8_lossy(&sensitive.stdout);
    assert!(
        stdout.contains("target.txt"),
        "exact-case hit must appear, got:\n{stdout}"
    );
    assert!(
        !stdout.contains("Target.txt"),
        "mismatched-case file must not appear with --match-case, got:\n{stdout}"
    );
    assert!(
        stdout.contains("total: 1"),
        "summary must report exactly one hit, got:\n{stdout}"
    );
}
