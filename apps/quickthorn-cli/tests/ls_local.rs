//! Integration tests for `quickthorn-cli ls` in its default REAL local-disk mode
//! (Task 6.1): resolves an OS path via `VPath::from_os_path` + the platform
//! `MountTable`, lists it through a `ListingSession` + `quickthorn_core::handle_query`
//! (core -> API path), and prints rows via the existing `format_window`.
//!
//! These run the actual BUILT BINARY (`std::process::Command` +
//! `CARGO_BIN_EXE_quickthorn-cli`), not the library function directly — Phase 0 had
//! no binary-test infra (`assert_cmd` is not a dependency anywhere in this
//! workspace), so a plain `std::process::Command` is used per the task brief.
//!
//! `expect`/`unwrap` are allowed crate-wide here (this file compiles as its
//! own integration-test binary, never linked into the shipped `quickthorn-cli`
//! binary or library) — the workspace's `clippy.toml` only auto-exempts
//! `#[test]`-attributed functions themselves, not the plain helper functions
//! (`quickthorn_cli`/`run`) below that tests call into.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;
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

fn phase0_fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/phase0-sample.toml")
}

#[test]
fn ls_real_directory_lists_names_via_core_api_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("readme.txt"), b"hello").expect("write file");
    fs::create_dir(dir.path().join("docs")).expect("create subdir");

    let output = run(&["ls".as_ref(), dir.path().as_os_str()]);

    assert!(
        output.status.success(),
        "expected success, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("docs"),
        "stdout must list directory entry `docs`, got:\n{stdout}"
    );
    assert!(
        stdout.contains("readme.txt"),
        "stdout must list file entry `readme.txt`, got:\n{stdout}"
    );
}

#[test]
fn ls_real_directory_lists_dirs_before_files() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("zzz_file.txt"), b"x").expect("write file");
    fs::create_dir(dir.path().join("aaa_dir")).expect("create subdir");

    let output = run(&["ls".as_ref(), dir.path().as_os_str()]);
    assert!(output.status.success());

    let stdout = String::from_utf8_lossy(&output.stdout);
    let dir_pos = stdout
        .find("aaa_dir")
        .expect("directory entry must be listed");
    let file_pos = stdout
        .find("zzz_file.txt")
        .expect("file entry must be listed");
    assert!(
        dir_pos < file_pos,
        "dirs-first ordering must hold even when the file sorts alphabetically first, got:\n{stdout}"
    );
}

#[test]
fn ls_real_directory_offset_and_len_window_entries() {
    let dir = tempfile::tempdir().expect("tempdir");
    for name in ["a.txt", "b.txt", "c.txt"] {
        fs::write(dir.path().join(name), b"x").expect("write file");
    }

    let output = run(&[
        "ls".as_ref(),
        dir.path().as_os_str(),
        "--offset".as_ref(),
        "1".as_ref(),
        "--len".as_ref(),
        "1".as_ref(),
    ]);
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(
        lines,
        vec!["b.txt"],
        "offset=1/len=1 over [a.txt, b.txt, c.txt] must yield exactly b.txt, got:\n{stdout}"
    );
}

#[test]
fn ls_nonexistent_directory_exits_non_zero_with_stderr_message() {
    let dir = tempfile::tempdir().expect("tempdir");
    let missing = dir.path().join("does-not-exist");

    let output = run(&["ls".as_ref(), missing.as_os_str()]);

    assert!(
        !output.status.success(),
        "listing a nonexistent directory must exit non-zero"
    );
    // Not merely "stderr is non-empty": a typo'd path is this CLI's most
    // common failure, so the message must name the path the user typed. A
    // bare `io::Error` ("No such file or directory") does not, and an
    // is-non-empty assertion cannot tell the difference.
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("does-not-exist"),
        "error message must name the offending path, got:\n{stderr}"
    );
}

#[test]
fn ls_file_not_a_directory_exits_non_zero_with_stderr_message() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file_path = dir.path().join("plain.txt");
    fs::write(&file_path, b"x").expect("write file");

    let output = run(&["ls".as_ref(), file_path.as_os_str()]);

    assert!(
        !output.status.success(),
        "listing a file (not a directory) must exit non-zero"
    );
    assert!(
        !output.stderr.is_empty(),
        "expected a typed error message on stderr"
    );
}

/// Fix-round brief finding 3: `resolve_local_path` must collapse `..`
/// (previously used `std::path::absolute`, a purely lexical operation that
/// leaves `..` components intact for `VPath::from_os_path` to then reject).
/// Exercised from a nested subdirectory via `Command::current_dir`, matching
/// the brief's repro (`quickthorn-cli ls ..`).
#[test]
fn ls_parent_dotdot_lists_parent_directory() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("marker.txt"), b"x").expect("write file");
    let nested = dir.path().join("nested");
    fs::create_dir(&nested).expect("create nested subdir");

    let output = quickthorn_cli()
        .current_dir(&nested)
        .args(["ls", ".."])
        .output()
        .expect("quickthorn-cli binary must spawn and run to completion");

    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("marker.txt"),
        "`ls ..` must list the parent directory's entries, got:\n{stdout}"
    );
}

/// Fix-round brief finding 2: a directory whose own NAME is non-UTF-8 must
/// still list successfully.
///
/// Originally written to pin a since-retired hazard: `query_window_output`
/// used to build a wire-level `Query::ListWindow` addressed by the
/// session's LOSSILY-rendered path, and `quickthorn_core::handle_query` had to
/// accept a query addressed by that same lossy rendering rather than
/// reject it with a self-contradictory `PathMismatch` (two renderings of
/// the same non-UTF-8 path can look identical yet compare unequal once
/// re-parsed). Group 7's fix round moved `ls`/`sort`/`filter` off that wire
/// path entirely — `query_window_output` now calls
/// `ListingSession::query_window` directly, with no path constructed,
/// rendered, or compared at all, so that specific hazard is structurally
/// unreachable here now (see that function's doc comment). What this test
/// still guards: `VPath::from_os_path`'s lossy handling of a non-UTF-8 OS
/// path segment, through `resolve_local_path`/`open_local_session`, to a
/// real `ListingSession` enumerating and answering a window query — the
/// end-to-end real-disk path for a directory whose name itself isn't valid
/// UTF-8.
///
/// Linux only: APFS rejects invalid UTF-8 names (`Illegal byte sequence`),
/// and NTFS names are UTF-16 — same applicability as
/// `quickthorn_testkit::hostile`'s non-UTF-8 fixtures (`Applicability::LINUX_ONLY`).
/// A `#[cfg(unix)]` gate wrongly ran this on macOS CI and failed at
/// `create_dir`, before any Quickthorn path was exercised.
#[test]
#[cfg(target_os = "linux")]
fn ls_non_utf8_directory_name_lists_successfully() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let dir = tempfile::tempdir().expect("tempdir");
    let mut bad_name_bytes = b"bad".to_vec();
    bad_name_bytes.push(0xFF);
    bad_name_bytes.extend_from_slice(b"dir");
    let bad_name = OsString::from_vec(bad_name_bytes);

    let bad_dir = dir.path().join(&bad_name);
    fs::create_dir(&bad_dir).expect("create non-utf8-named subdir");
    fs::write(bad_dir.join("known.txt"), b"hello").expect("write file");

    let output = run(&["ls".as_ref(), bad_dir.as_os_str()]);

    assert!(
        output.status.success(),
        "expected success listing a non-UTF-8-named directory, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("known.txt"),
        "stdout must list the known file inside the non-utf8-named directory, got:\n{stdout}"
    );
}

#[test]
fn ls_relative_path_is_resolved_against_cwd() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("only.txt"), b"x").expect("write file");

    let output = quickthorn_cli()
        .current_dir(dir.path())
        .args(["ls", "."])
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
        "a relative `.` path must resolve against cwd, got:\n{stdout}"
    );
}

#[test]
fn ls_provider_fake_flag_still_dispatches_via_fixture() {
    let output = run(&[
        "ls".as_ref(),
        "--provider".as_ref(),
        "fake".as_ref(),
        "--fixture".as_ref(),
        phase0_fixture().as_os_str(),
    ]);

    assert!(
        output.status.success(),
        "fixture mode must keep working unchanged, stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("docs"), "got:\n{stdout}");
    assert!(stdout.contains("readme.txt"), "got:\n{stdout}");
}

#[test]
fn ls_provider_fake_without_fixture_exits_non_zero() {
    let output = run(&["ls".as_ref(), "--provider".as_ref(), "fake".as_ref()]);

    assert!(
        !output.status.success(),
        "`--provider fake` without `--fixture` must fail, not silently succeed"
    );
    assert!(!output.stderr.is_empty(), "expected a typed error message");
}

/// Fix-round brief finding 7: `--provider` is now a `ValueEnum` (`local` |
/// `fake`), matching `--key`'s existing typed-choice surface — an invalid
/// value must be a clap-level error (listing valid choices), not a runtime
/// `CliError::Msg` that was previously untested.
#[test]
fn ls_invalid_provider_exits_non_zero() {
    let dir = tempfile::tempdir().expect("tempdir");

    let output = run(&[
        "ls".as_ref(),
        dir.path().as_os_str(),
        "--provider".as_ref(),
        "bogus".as_ref(),
    ]);
    assert!(
        !output.status.success(),
        "an invalid --provider must not silently succeed"
    );
    assert!(!output.stderr.is_empty(), "expected a clap error message");
}
