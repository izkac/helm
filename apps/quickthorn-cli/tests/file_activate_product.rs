//! Product loop for `file.activate` through `quickthorn-cli workspace exec`.
//!
//! Asserts association argv, executable marker/cwd, and typed refusals —
//! not printed success. PATH-hijacks the platform opener; does not inject
//! FakeLauncher.
#![cfg(any(target_os = "linux", target_os = "macos"))]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

struct Fixture {
    /// Temp parent; listing lives at `listing`.
    _dir: tempfile::TempDir,
    listing: PathBuf,
    recorder_dir: PathBuf,
    association_log: PathBuf,
    exec_marker: PathBuf,
    peer_marker: PathBuf,
    echo: PathBuf,
}

fn write_executable(path: &Path, body: &str) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::write(path, body).expect("write executable");
        let mut perms = fs::metadata(path).expect("executable meta").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).expect("chmod executable");
    }
    #[cfg(not(unix))]
    {
        let _ = body;
        panic!("executable fixtures require unix");
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn write_platform_recorder(dir: &Path, argv_log: &Path) {
    use std::os::unix::fs::PermissionsExt;

    #[cfg(target_os = "linux")]
    let recorder = dir.join("xdg-open");
    #[cfg(target_os = "macos")]
    let recorder = dir.join("open");

    let log = argv_log.display();
    fs::write(
        &recorder,
        format!("#!/bin/sh\nprintf '%s\\n' \"$@\" >>'{log}'\n"),
    )
    .expect("write platform opener recorder");
    let mut perms = fs::metadata(&recorder)
        .expect("platform opener recorder metadata")
        .permissions();
    perms.set_mode(0o755);
    fs::set_permissions(recorder, perms).expect("chmod platform opener recorder");
}

fn seed_fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let listing = dir.path().join("listing");
    let recorder_dir = dir.path().join("recorder");
    fs::create_dir(&listing).expect("listing");
    fs::create_dir(&recorder_dir).expect("recorder");
    fs::create_dir(listing.join("nest")).expect("nest");
    fs::write(listing.join("nest").join("inside.txt"), b"inside\n").expect("inside");
    fs::write(listing.join("alpha.txt"), b"alpha-peer\n").expect("alpha");
    fs::write(listing.join("charlie.txt"), b"charlie-peer\n").expect("charlie");
    let echo = listing.join("echo.txt");
    fs::write(&echo, b"echo-winner\n").expect("echo");
    let gone = listing.join("gone.txt");
    #[cfg(unix)]
    std::os::unix::fs::symlink("/no-such-quickthorn-activate-target", &gone)
        .expect("dangling symlink for missing target");
    #[cfg(not(unix))]
    fs::write(&gone, b"will-delete\n").expect("gone");

    let association_log = dir.path().join("association.log");
    let exec_marker = dir.path().join("exec-marker.log");
    let peer_marker = dir.path().join("peer-marker.log");

    write_executable(
        &listing.join("run-once.sh"),
        &format!(
            "#!/bin/sh\nprintf 'cwd=%s\\n' \"$(pwd)\" >>'{}'\n",
            exec_marker.display()
        ),
    );
    write_executable(
        &listing.join("peer-run.sh"),
        &format!(
            "#!/bin/sh\nprintf 'cwd=%s\\n' \"$(pwd)\" >>'{}'\n",
            peer_marker.display()
        ),
    );

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    write_platform_recorder(&recorder_dir, &association_log);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let bat = listing.join("windows-only.bat");
        fs::write(&bat, b"@echo off\r\n").expect("bat");
        let mut perms = fs::metadata(&bat).expect("bat meta").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&bat, perms).expect("chmod bat");
    }

    Fixture {
        _dir: dir,
        listing,
        recorder_dir,
        association_log,
        exec_marker,
        peer_marker,
        echo,
    }
}

fn run_workspace(listing: &Path, recorder_dir: &Path, script: &str) -> Output {
    let session_dir = tempfile::tempdir().expect("session store dir");
    let session_path = session_dir.path().join("session.toml");
    let path = format!(
        "{}{}{}",
        recorder_dir.display(),
        if cfg!(windows) { ';' } else { ':' },
        std::env::var("PATH").unwrap_or_default()
    );
    let mut child = quickthorn_cli()
        .arg("workspace")
        .arg("--root")
        .arg(listing)
        .arg("--session-store")
        .arg(&session_path)
        .env("PATH", path)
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

fn run_ok(listing: &Path, recorder_dir: &Path, script: &str) -> String {
    let out = run_workspace(listing, recorder_dir, script);
    assert!(
        out.status.success(),
        "workspace script must succeed, stderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn window_names(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .filter(|line| line.contains('\t') && !line.starts_with("window: "))
        .map(|line| line.split('\t').next().unwrap_or(line).to_owned())
        .collect()
}

fn index_of(names: &[String], name: &str) -> usize {
    names
        .iter()
        .position(|candidate| candidate == name)
        .unwrap_or_else(|| panic!("fixture row {name:?} must be visible in {names:?}"))
}

fn listing_names(listing: &Path, recorder_dir: &Path) -> Vec<String> {
    window_names(&run_ok(listing, recorder_dir, "query window left\n"))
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

fn wait_for_log(log: &Path, timeout: Duration) -> String {
    let start = Instant::now();
    loop {
        if let Ok(contents) = fs::read_to_string(log) {
            if !contents.trim().is_empty() {
                return contents;
            }
        }
        if start.elapsed() > timeout {
            panic!("timed out waiting for marker at {}", log.display());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn log_lines(log: &Path) -> Vec<String> {
    fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .filter(|line| !line.is_empty())
        .collect()
}

fn assert_typed_failure(stderr: &str) {
    assert!(
        !stderr.contains("UnknownCommand") && !stderr.contains("CommandNotWired"),
        "file.activate must reach the real handler — stderr:\n{stderr}"
    );
    assert!(
        stderr.contains("NotFound")
            || stderr.contains("NoSuch")
            || stderr.contains("ExecutableUnsupported")
            || stderr.contains("SystemOpen")
            || stderr.contains("ExecutableLaunch")
            || stderr.contains("missing")
            || stderr.contains("not found")
            || stderr.contains("cannot"),
        "refusal must name a typed reason, got:\n{stderr}"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn activate_ordinary_file_opens_only_that_path_once_while_marks_remain() {
    let fx = seed_fixture();
    let names = listing_names(&fx.listing, &fx.recorder_dir);
    let alpha = index_of(&names, "alpha.txt");
    let charlie = index_of(&names, "charlie.txt");
    let echo = index_of(&names, "echo.txt");
    let stdout = run_ok(
        &fx.listing,
        &fx.recorder_dir,
        &format!(
            "exec select.toggle_at {{\"index\":{alpha}}}\n\
             exec select.toggle_at {{\"index\":{charlie}}}\n\
             exec cursor.to {{\"index\":{echo}}}\n\
             exec file.activate\n\
             query selection left\n\
             query cursor left\n"
        ),
    );

    let argv = wait_for_log(&fx.association_log, Duration::from_secs(2));
    let expected = fx.echo.canonicalize().expect("canonicalize echo");
    let expected = expected.to_str().expect("utf-8 path");
    let args: Vec<&str> = argv.lines().filter(|line| !line.is_empty()).collect();
    #[cfg(target_os = "linux")]
    let expected_args = vec![expected];
    #[cfg(target_os = "macos")]
    let expected_args = vec![expected];
    assert_eq!(
        args, expected_args,
        "xdg-open/open must receive exactly the activated path once, got:\n{argv}"
    );
    assert!(
        !argv.contains("alpha.txt") && !argv.contains("charlie.txt"),
        "marked peers must not be opened, got:\n{argv}"
    );
    assert!(
        !fx.exec_marker.exists()
            || fs::read_to_string(&fx.exec_marker)
                .unwrap_or_default()
                .trim()
                .is_empty(),
        "ordinary-file activate must not launch run-once.sh"
    );
    assert!(
        !fx.peer_marker.exists()
            || fs::read_to_string(&fx.peer_marker)
                .unwrap_or_default()
                .trim()
                .is_empty(),
        "ordinary-file activate must not launch peer-run.sh"
    );

    let selected = parse_selection(&stdout);
    assert_eq!(
        selected,
        BTreeSet::from(["alpha.txt".to_owned(), "charlie.txt".to_owned()]),
        "unrelated marks must remain after association open, stdout:\n{stdout}"
    );
}

#[cfg(unix)]
#[test]
fn activate_executable_writes_exactly_one_cwd_marker() {
    let fx = seed_fixture();
    let names = listing_names(&fx.listing, &fx.recorder_dir);
    let run_once = index_of(&names, "run-once.sh");
    let out = run_workspace(
        &fx.listing,
        &fx.recorder_dir,
        &format!("exec cursor.to {{\"index\":{run_once}}}\nexec file.activate\n"),
    );
    assert!(
        out.status.success(),
        "executable activate must succeed, stderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let recorded = wait_for_log(&fx.exec_marker, Duration::from_secs(2));
    let lines = log_lines(&fx.exec_marker);
    assert_eq!(
        lines.len(),
        1,
        "executable must write exactly one marker line, got:\n{recorded}"
    );
    let listing = fx.listing.canonicalize().expect("canonicalize listing");
    assert_eq!(
        lines[0],
        format!("cwd={}", listing.display()),
        "direct execution must use the containing directory as cwd"
    );
    assert!(
        !fx.association_log.exists()
            || fs::read_to_string(&fx.association_log)
                .unwrap_or_default()
                .trim()
                .is_empty(),
        "runnable activate must not go through the association opener"
    );
    assert!(
        !fx.peer_marker.exists()
            || fs::read_to_string(&fx.peer_marker)
                .unwrap_or_default()
                .trim()
                .is_empty(),
        "unrelated executable peer must not launch"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn activate_directory_navigates_and_lists_its_entries() {
    let fx = seed_fixture();
    let names = listing_names(&fx.listing, &fx.recorder_dir);
    let nest = index_of(&names, "nest");
    let stdout = run_ok(
        &fx.listing,
        &fx.recorder_dir,
        &format!(
            "exec cursor.to {{\"index\":{nest}}}\n\
             exec file.activate\n\
             query path left\n\
             query window left\n\
             query cursor left\n"
        ),
    );
    let path_line = stdout
        .lines()
        .find(|line| line.starts_with("path: "))
        .expect("query path");
    assert!(
        path_line.contains("nest"),
        "activating a directory must navigate into it, path:\n{path_line}"
    );
    let child_names = window_names(&stdout);
    assert!(
        child_names.iter().any(|name| name == "inside.txt"),
        "nested listing must show inside.txt, got {child_names:?}"
    );
    assert!(
        !fx.association_log.exists()
            || fs::read_to_string(&fx.association_log)
                .unwrap_or_default()
                .trim()
                .is_empty(),
        "directory activate must not open an association"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn activate_missing_target_fails_with_typed_reason() {
    let fx = seed_fixture();
    let names = listing_names(&fx.listing, &fx.recorder_dir);
    let gone = index_of(&names, "gone.txt");
    let out = run_workspace(
        &fx.listing,
        &fx.recorder_dir,
        &format!("exec cursor.to {{\"index\":{gone}}}\nexec file.activate\n"),
    );
    assert!(
        !out.status.success(),
        "missing target must not succeed; stdout:\n{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_typed_failure(&stderr);
    assert!(
        !fx.association_log.exists()
            || fs::read_to_string(&fx.association_log)
                .unwrap_or_default()
                .trim()
                .is_empty(),
        "missing target must not spawn the opener"
    );
}

#[cfg(unix)]
#[test]
fn activate_unsupported_executable_fails_with_typed_reason() {
    let fx = seed_fixture();
    let names = listing_names(&fx.listing, &fx.recorder_dir);
    let bat = index_of(&names, "windows-only.bat");
    let out = run_workspace(
        &fx.listing,
        &fx.recorder_dir,
        &format!("exec cursor.to {{\"index\":{bat}}}\nexec file.activate\n"),
    );
    assert!(
        !out.status.success(),
        "unsupported runnable must not succeed; stdout:\n{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("ExecutableUnsupported"),
        "unsupported .bat must be a typed ExecutableUnsupported, got:\n{stderr}"
    );
    assert_typed_failure(&stderr);
    assert!(
        !fx.association_log.exists()
            || fs::read_to_string(&fx.association_log)
                .unwrap_or_default()
                .trim()
                .is_empty(),
        "unsupported runnable must not association-open"
    );
}
