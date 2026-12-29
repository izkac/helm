//! Integration tests for `quickthorn-cli terminal` / `open-terminal` (Phase 6
//! dir-sizes-terminal product loop).
//!
//! Drives the built binary against a real local directory with `QUICKTHORN_TERMINAL`
//! pointing at a stub that records its working directory. Non-local refuse
//! uses `workspace --hang-list` (FakeVfs has no `to_os_path`). FakeTerminal
//! inject coverage lives in `quickthorn_cli` unit tests; this file covers the
//! OsTerminalLauncher path via stub QUICKTHORN_TERMINAL (same as e2e).
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

#[cfg(unix)]
fn write_stub_terminal(dir: &Path, cwd_log: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let stub = dir.join("fake-terminal.sh");
    let log = cwd_log.display();
    fs::write(
        &stub,
        format!("#!/bin/sh\nprintf '%s\\n' \"$(pwd)\" >>'{log}'\n"),
    )
    .expect("write stub terminal");
    let mut perms = fs::metadata(&stub).expect("stub meta").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&stub, perms).expect("chmod stub");
    stub
}

#[cfg(windows)]
fn write_stub_terminal(dir: &Path, cwd_log: &Path) -> PathBuf {
    let stub = dir.join("fake-terminal.bat");
    let log = cwd_log.display();
    fs::write(&stub, format!("@echo off\r\ncd>>\"{log}\"\r\n")).expect("write stub terminal");
    stub
}

fn wait_for_cwd(log: &Path, timeout: Duration) -> String {
    let start = Instant::now();
    loop {
        if let Ok(contents) = fs::read_to_string(log) {
            if !contents.trim().is_empty() {
                return contents;
            }
        }
        if start.elapsed() > timeout {
            panic!(
                "timed out waiting for stub terminal cwd at {}",
                log.display()
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn assert_recorded_cwd(recorded: &str, expected: &Path, context: &str) {
    let recorded_path = Path::new(recorded.trim())
        .canonicalize()
        .unwrap_or_else(|err| panic!("{context} recorded an invalid cwd {recorded:?}: {err}"));
    let expected_path = expected
        .canonicalize()
        .unwrap_or_else(|err| panic!("canonicalize expected {context} cwd: {err}"));
    assert_eq!(
        recorded_path, expected_path,
        "{context} must launch with cwd {expected_path:?}, got:\n{recorded}"
    );
}

fn run_terminal(path: &Path, terminal: Option<&Path>) -> Output {
    let stores = tempfile::tempdir().expect("stores");
    let mut cmd = quickthorn_cli();
    cmd.arg("terminal")
        .arg(path)
        .arg("--settings-store")
        .arg(stores.path().join("settings.toml"));
    match terminal {
        Some(t) => {
            cmd.env("QUICKTHORN_TERMINAL", t);
        }
        None => {
            cmd.env_remove("QUICKTHORN_TERMINAL");
        }
    }
    cmd.output()
        .expect("quickthorn-cli terminal must spawn and run to completion")
}

fn run_workspace(root: &Path, script: &str, terminal: &Path) -> Output {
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
        .arg("--settings-store")
        .arg(session_dir.path().join("settings.toml"))
        .env("QUICKTHORN_TERMINAL", terminal)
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

fn run_workspace_hang_list(script: &str, terminal: &Path) -> Output {
    let stores = tempfile::tempdir().expect("stores");
    let mut child = quickthorn_cli()
        .arg("workspace")
        .arg("--root")
        .arg(".")
        .arg("--hang-list")
        .arg("docs")
        .arg("--settings-store")
        .arg(stores.path().join("settings.toml"))
        .env("QUICKTHORN_TERMINAL", terminal)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("quickthorn-cli workspace --hang-list must spawn");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(script.as_bytes())
        .expect("write script");
    child
        .wait_with_output()
        .expect("quickthorn-cli workspace --hang-list must run to completion")
}

#[test]
fn terminal_launches_stub_with_directory_cwd() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture = dir.path().join("terminal fixture with space");
    fs::create_dir(&fixture).expect("fixture");
    let pane = fixture.join("pane with space");
    fs::create_dir(&pane).expect("pane");
    let cwd_log = fixture.join("terminal-cwd.txt");
    let stub = write_stub_terminal(&fixture, &cwd_log);

    let out = run_terminal(&pane, Some(&stub));
    assert!(
        out.status.success(),
        "terminal must exit 0, stderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let recorded = wait_for_cwd(&cwd_log, Duration::from_secs(2));
    assert_recorded_cwd(&recorded, &pane, "terminal stub");
}

#[test]
fn saved_terminal_controls_launch_until_cleared() {
    let dir = tempfile::tempdir().expect("tempdir");
    let configured_dir = dir.path().join("configured terminal with spaces");
    fs::create_dir(&configured_dir).expect("configured terminal directory");
    let selected_log = dir.path().join("selected-cwd.txt");
    let fallback_log = dir.path().join("fallback-cwd.txt");
    let configured = write_stub_terminal(&configured_dir, &selected_log);
    let fallback = write_stub_terminal(dir.path(), &fallback_log);
    let store = dir.path().join("settings.toml");

    let settings = || {
        let mut cmd = quickthorn_cli();
        cmd.args(["settings", "--store"]).arg(&store);
        cmd
    };
    let terminal = || {
        let mut cmd = quickthorn_cli();
        cmd.arg("terminal")
            .arg(dir.path())
            .arg("--settings-store")
            .arg(&store)
            .env("QUICKTHORN_TERMINAL", &fallback);
        cmd
    };
    let value = configured.to_str().expect("terminal path as text");
    let out = settings()
        .args(["set", "tools.terminal", value])
        .output()
        .expect("save terminal preference");
    assert!(out.status.success(), "{:?}", out);
    let out = settings().output().expect("show terminal preference");
    assert!(out.status.success(), "{:?}", out);
    assert!(String::from_utf8_lossy(&out.stdout).contains(&format!("tools.terminal={value:?}")));

    let out = terminal().output().expect("launch configured terminal");
    assert!(out.status.success(), "{:?}", out);
    let recorded = wait_for_cwd(&selected_log, Duration::from_secs(2));
    assert_recorded_cwd(&recorded, dir.path(), "configured terminal");
    assert!(!fallback_log.exists());

    fs::remove_file(&selected_log).expect("clear terminal log");
    let out = quickthorn_cli()
        .args(["run", "--terminal", "--path"])
        .arg(dir.path())
        .arg("--settings-store")
        .arg(&store)
        .args(["--", "echo test"])
        .env("QUICKTHORN_TERMINAL", &fallback)
        .output()
        .expect("dispatch run to the configured terminal");
    assert!(!out.status.success(), "the stub only opens the directory");
    assert!(String::from_utf8_lossy(&out.stderr).contains("terminal opened in the pane folder"));
    let recorded = wait_for_cwd(&selected_log, Duration::from_secs(2));
    assert_recorded_cwd(&recorded, dir.path(), "run --terminal");
    assert!(!fallback_log.exists());

    let out = settings()
        .args(["set", "tools.terminal", ""])
        .output()
        .expect("clear terminal preference");
    assert!(out.status.success(), "{:?}", out);
    let out = terminal()
        .output()
        .expect("launch terminal from environment");
    assert!(out.status.success(), "{:?}", out);
    let recorded = wait_for_cwd(&fallback_log, Duration::from_secs(2));
    assert_recorded_cwd(&recorded, dir.path(), "automatic terminal");
}

#[test]
fn open_terminal_alias_launches_stub() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pane = dir.path().join("pane");
    fs::create_dir(&pane).expect("pane");
    let cwd_log = dir.path().join("terminal-cwd.txt");
    let stub = write_stub_terminal(dir.path(), &cwd_log);

    let out = quickthorn_cli()
        .arg("open-terminal")
        .arg(&pane)
        .arg("--settings-store")
        .arg(dir.path().join("settings.toml"))
        .env("QUICKTHORN_TERMINAL", &stub)
        .output()
        .expect("open-terminal must spawn");
    assert!(
        out.status.success(),
        "open-terminal must exit 0, stderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let recorded = wait_for_cwd(&cwd_log, Duration::from_secs(2));
    assert_recorded_cwd(&recorded, &pane, "open-terminal stub");
}

#[test]
fn terminal_refuses_file_target() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("notes.txt");
    fs::write(&file, b"alpha\n").expect("notes");
    let cwd_log = dir.path().join("terminal-cwd.txt");
    let stub = write_stub_terminal(dir.path(), &cwd_log);

    let out = run_terminal(&file, Some(&stub));
    assert!(!out.status.success(), "file terminal must exit non-zero");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.to_lowercase().contains("dir") || stderr.to_lowercase().contains("not a directory"),
        "file refuse must be actionable, got:\n{stderr}"
    );
    assert!(
        !cwd_log.exists() || fs::read_to_string(&cwd_log).unwrap_or_default().is_empty(),
        "file refuse must not spawn the stub terminal"
    );
}

#[test]
fn workspace_exec_shell_open_terminal_launches_stub() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cwd_log = dir.path().join("terminal-cwd.txt");
    let stub = write_stub_terminal(dir.path(), &cwd_log);

    let out = run_workspace(dir.path(), "exec shell.open_terminal\n", &stub);
    assert!(
        out.status.success(),
        "workspace exec shell.open_terminal must succeed, stderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let recorded = wait_for_cwd(&cwd_log, Duration::from_secs(2));
    assert_recorded_cwd(&recorded, dir.path(), "workspace shell.open_terminal stub");
}

#[test]
fn workspace_hang_list_refuses_shell_open_terminal_without_spawn() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cwd_log = dir.path().join("terminal-cwd.txt");
    let stub = write_stub_terminal(dir.path(), &cwd_log);

    let out = run_workspace_hang_list("exec shell.open_terminal\n", &stub);
    assert!(
        !out.status.success(),
        "FakeVfs hang-list open_terminal must exit non-zero"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("TerminalPathUnsupported")
            || stderr.to_lowercase().contains("local")
            || stderr.contains("no local OS path"),
        "non-local refuse must be actionable, got:\n{stderr}"
    );
    assert!(
        !cwd_log.exists() || fs::read_to_string(&cwd_log).unwrap_or_default().is_empty(),
        "non-local refuse must not spawn the stub terminal"
    );
}
