//! Integration tests for `quickthorn-cli edit` (Phase 6 external-editor product loop).
//!
//! Drives the built binary against a real local file with either `EDITOR` or a
//! platform-named fallback pointing at a stub script that records argv.
//! Directory-refuse cases assert non-zero exit + actionable stderr. FakeEditor
//! inject coverage lives in `quickthorn_cli` unit tests
//! (`file_edit_with_fake_editor_records_os_path`); this file covers the
//! OsEditorLauncher path without opening a real editor.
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
fn write_stub_editor(dir: &Path, argv_log: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let stub = dir.join("fake-editor.sh");
    let log = argv_log.display();
    fs::write(
        &stub,
        format!("#!/bin/sh\nprintf '%s\\n' \"$@\" >>'{log}'\n"),
    )
    .expect("write stub editor");
    let mut perms = fs::metadata(&stub).expect("stub meta").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&stub, perms).expect("chmod stub");
    stub
}

#[cfg(windows)]
fn write_stub_editor(dir: &Path, argv_log: &Path) -> PathBuf {
    let stub = dir.join("fake-editor.bat");
    let log = argv_log.display();
    fs::write(&stub, format!("@echo off\r\n>>\"{log}\" echo %1\r\n")).expect("write stub editor");
    stub
}

fn wait_for_argv(log: &Path, timeout: Duration) -> String {
    let start = Instant::now();
    loop {
        if let Ok(contents) = fs::read_to_string(log) {
            if !contents.trim().is_empty() {
                return contents;
            }
        }
        if start.elapsed() > timeout {
            panic!(
                "timed out waiting for stub editor argv at {}",
                log.display()
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn run_edit(path: &Path, editor: Option<&Path>) -> Output {
    let mut cmd = quickthorn_cli();
    cmd.arg("edit").arg(path);
    cmd.env_remove("VISUAL");
    match editor {
        Some(e) => {
            cmd.env("EDITOR", e);
        }
        None => {
            cmd.env_remove("EDITOR");
        }
    }
    cmd.output()
        .expect("quickthorn-cli edit must spawn and run to completion")
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn run_edit_with_platform_recorder(path: &Path, recorder_dir: &Path) -> Output {
    quickthorn_cli()
        .arg("edit")
        .arg(path)
        .env_remove("VISUAL")
        .env_remove("EDITOR")
        .env("PATH", recorder_dir)
        .output()
        .expect("quickthorn-cli edit must spawn and run to completion")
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
    .expect("write platform editor recorder");
    let mut perms = fs::metadata(&recorder)
        .expect("platform editor recorder metadata")
        .permissions();
    perms.set_mode(0o755);
    fs::set_permissions(recorder, perms).expect("chmod platform editor recorder");
}

fn run_workspace(root: &Path, script: &str, editor: &Path) -> Output {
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
        .env_remove("VISUAL")
        .env("EDITOR", editor)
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

#[test]
fn edit_launches_stub_editor_with_file_os_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    let notes = dir.path().join("notes.txt");
    fs::write(&notes, b"alpha\n").expect("notes");
    let argv_log = dir.path().join("editor-argv.txt");
    let stub = write_stub_editor(dir.path(), &argv_log);

    let out = run_edit(&notes, Some(&stub));
    assert!(
        out.status.success(),
        "edit must exit 0, stderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let argv = wait_for_argv(&argv_log, Duration::from_secs(2));
    let expected = notes.canonicalize().expect("canonicalize notes");
    assert!(
        argv.contains(expected.to_str().expect("utf-8 path")),
        "stub argv must contain OS path {expected:?}, got:\n{argv}"
    );
}

#[test]
fn edit_help_names_only_the_one_shot_fallback_order() {
    let out = quickthorn_cli()
        .args(["edit", "--help"])
        .output()
        .expect("quickthorn-cli edit --help must run");
    assert!(
        out.status.success(),
        "edit --help must exit 0, stderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("VISUAL, then EDITOR, then the platform default"),
        "edit help must name the one-shot fallback order, got:\n{stdout}"
    );
    assert!(
        !stdout.contains("tools.editor"),
        "one-shot edit help must not claim to read tools.editor, got:\n{stdout}"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn edit_launches_platform_default_without_overrides() {
    let dir = tempfile::tempdir().expect("tempdir");
    let notes = dir.path().join("notes.txt");
    fs::write(&notes, b"alpha\n").expect("notes");
    let argv_log = dir.path().join("platform-editor-argv.txt");
    write_platform_recorder(dir.path(), &argv_log);

    let out = run_edit_with_platform_recorder(&notes, dir.path());
    assert!(
        out.status.success(),
        "platform fallback must exit 0, stderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let argv = wait_for_argv(&argv_log, Duration::from_secs(2));
    let args: Vec<&str> = argv.lines().collect();
    let expected = notes.canonicalize().expect("canonicalize notes");
    let expected = expected.to_str().expect("utf-8 path");
    #[cfg(target_os = "linux")]
    let expected_args = vec![expected];
    #[cfg(target_os = "macos")]
    let expected_args = vec!["-e", expected];
    assert_eq!(
        args, expected_args,
        "platform fallback must pass only fixed arguments and the canonical OS path last; got:\n{argv}"
    );
}

#[test]
fn edit_refuses_directory() {
    let dir = tempfile::tempdir().expect("tempdir");
    let sub = dir.path().join("subdir");
    fs::create_dir(&sub).expect("subdir");
    fs::write(sub.join("x.txt"), b"x").expect("seed");
    let argv_log = dir.path().join("editor-argv.txt");
    let stub = write_stub_editor(dir.path(), &argv_log);

    let out = run_edit(&sub, Some(&stub));
    assert!(!out.status.success(), "directory edit must exit non-zero");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.to_lowercase().contains("dir") || stderr.contains("IsADirectory"),
        "directory refuse must be actionable, got:\n{stderr}"
    );
    assert!(
        !argv_log.exists() || fs::read_to_string(&argv_log).unwrap_or_default().is_empty(),
        "directory refuse must not spawn the stub editor"
    );
}

#[test]
fn workspace_exec_file_edit_launches_stub() {
    let dir = tempfile::tempdir().expect("tempdir");
    let notes = dir.path().join("notes.txt");
    fs::write(&notes, b"alpha\n").expect("notes");
    let argv_log = dir.path().join("editor-argv.txt");
    let stub = write_stub_editor(dir.path(), &argv_log);

    let canonical = notes.canonicalize().expect("canonicalize");
    // `file.edit` takes a VFS path (`/C/…` on Windows).
    let path_json = serde_json::to_string(
        &quickthorn_vfs::VPath::from_os_path(&canonical)
            .expect("path maps into VFS space")
            .display(),
    )
    .expect("path JSON");
    let script = format!("exec file.edit {{\"path\":{path_json}}}\n");
    let out = run_workspace(dir.path(), &script, &stub);
    assert!(
        out.status.success(),
        "workspace exec file.edit must succeed, stderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let argv = wait_for_argv(&argv_log, Duration::from_secs(2));
    assert!(
        argv.contains(canonical.to_str().expect("utf-8 path")),
        "workspace file.edit stub argv must contain OS path, got:\n{argv}"
    );
}
