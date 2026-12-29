//! End-to-end headless product-loop tests for `tc-daily-ergonomics` via `quickthorn-cli`.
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

fn run_workspace(root: &Path, script: &str) -> Output {
    let session_dir = tempfile::tempdir().expect("session store dir");
    let mut child = quickthorn_cli()
        .arg("workspace")
        .arg("--root")
        .arg(root)
        .arg("--session-store")
        .arg(session_dir.path().join("session.toml"))
        .arg("--settings-store")
        .arg(session_dir.path().join("settings.toml"))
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
        .expect("quickthorn-cli workspace must finish")
}

#[test]
fn create_open_editor_creates_file_and_invokes_stub_editor() {
    let dir = tempfile::tempdir().expect("tempdir");
    let draft = dir.path().join("draft.txt");
    let argv_log = dir.path().join("editor-argv.txt");
    let stub = write_stub_editor(dir.path(), &argv_log);

    let out = quickthorn_cli()
        .args(["create", "--open-editor"])
        .arg(&draft)
        .env_remove("VISUAL")
        .env("EDITOR", &stub)
        .output()
        .expect("run quickthorn-cli create --open-editor");
    assert!(
        out.status.success(),
        "create --open-editor must exit 0, stderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(draft.is_file(), "created file must exist on disk");
    assert_eq!(fs::metadata(&draft).expect("meta").len(), 0);

    let argv = wait_for_argv(&argv_log, Duration::from_secs(3));
    let expected = draft.canonicalize().expect("canonicalize draft");
    let expected_str = expected.to_str().expect("utf-8 path");
    assert!(
        argv.contains("draft.txt")
            && (argv.contains(expected_str)
                || argv.contains(expected_str.trim_start_matches(r"\\?\"))),
        "stub editor argv must receive created OS path {expected:?}, got:\n{argv}"
    );

    // Existing file with --open-editor fails creation and must NOT invoke the editor.
    let existing = dir.path().join("existing.txt");
    fs::write(&existing, b"keep").expect("seed existing");
    let conflict_log = dir.path().join("conflict-argv.txt");
    let conflict_stub = write_stub_editor(dir.path(), &conflict_log);
    let conflict = quickthorn_cli()
        .args(["create", "--open-editor"])
        .arg(&existing)
        .env_remove("VISUAL")
        .env("EDITOR", &conflict_stub)
        .output()
        .expect("run conflicting create --open-editor");
    assert!(
        !conflict.status.success(),
        "conflicting create --open-editor must fail"
    );
    assert!(
        !conflict_log.exists(),
        "failed create must never launch the external editor"
    );
}

#[test]
fn settings_set_open_created_file_in_editor_round_trips() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = dir.path().join("settings.toml");

    let before = quickthorn_cli()
        .args(["settings", "--store"])
        .arg(&store)
        .output()
        .expect("settings before");
    assert!(
        before.status.success(),
        "settings must succeed, stderr:\n{}",
        String::from_utf8_lossy(&before.stderr)
    );
    let before_stdout = String::from_utf8_lossy(&before.stdout);
    assert!(
        before_stdout.contains("tools.open_created_file_in_editor=false"),
        "default must be false, got:\n{before_stdout}"
    );

    let set_out = quickthorn_cli()
        .args([
            "settings",
            "--store",
            store.to_str().expect("store str"),
            "set",
            "tools.open_created_file_in_editor",
            "true",
        ])
        .output()
        .expect("settings set");
    assert!(
        set_out.status.success(),
        "settings set must succeed, stderr:\n{}",
        String::from_utf8_lossy(&set_out.stderr)
    );

    let after = quickthorn_cli()
        .args(["settings", "--store"])
        .arg(&store)
        .output()
        .expect("settings after");
    assert!(after.status.success());
    let after_stdout = String::from_utf8_lossy(&after.stdout);
    assert!(
        after_stdout.contains("tools.open_created_file_in_editor=true"),
        "updated setting must read back true, got:\n{after_stdout}"
    );
    let toml_body = fs::read_to_string(&store).expect("read settings.toml");
    assert!(
        toml_body.contains("open_created_file_in_editor = true"),
        "persisted settings.toml must contain open_created_file_in_editor = true, got:\n{toml_body}"
    );
}

#[test]
fn same_extension_select_and_deselect_via_workspace() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::create_dir(dir.path().join("dir.rs")).expect("dir.rs");
    fs::write(dir.path().join("a.rs"), b"fn a() {}").expect("a.rs");
    fs::write(dir.path().join("b.rs"), b"fn b() {}").expect("b.rs");
    fs::write(dir.path().join("notes.md"), b"# notes").expect("notes.md");

    // Listing order (synthetic `..` first, then dirs, then files asc):
    // 0=.., 1=dir.rs, 2=a.rs, 3=b.rs, 4=notes.md
    let script = "\
exec select.pattern {\"pattern\":\"notes.md\"}\n\
exec cursor.to {\"index\":2}\n\
select-same-extension\n\
query selection left\n\
deselect-same-extension\n\
query selection left\n\
exec cursor.to {\"index\":1}\n\
exec-refused select.same_extension\n\
exec cursor.to {\"index\":0}\n\
exec-refused select.same_extension\n\
query selection left\n\
quit\n";
    let out = run_workspace(dir.path(), script);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "workspace must succeed, stderr:\n{}\nstdout:\n{stdout}",
        String::from_utf8_lossy(&out.stderr)
    );

    let selection_lines: Vec<&str> = stdout
        .lines()
        .filter(|line| line.starts_with("selection:"))
        .collect();
    assert_eq!(
        selection_lines.len(),
        3,
        "expected 3 selection snapshots, got:\n{stdout}"
    );
    assert!(
        selection_lines[0].contains("a.rs")
            && selection_lines[0].contains("b.rs")
            && selection_lines[0].contains("notes.md")
            && !selection_lines[0].contains("dir.rs"),
        "select-same-extension must mark a.rs, b.rs, notes.md and never dir.rs: {}",
        selection_lines[0]
    );
    assert!(
        selection_lines[1].contains("notes.md")
            && !selection_lines[1].contains("a.rs")
            && !selection_lines[1].contains("b.rs"),
        "deselect-same-extension must unmark a.rs and b.rs while keeping notes.md: {}",
        selection_lines[1]
    );
    assert!(
        stdout.contains("refused:"),
        "directory cursor must be refused, got:\n{stdout}"
    );
    assert_eq!(
        selection_lines[2], selection_lines[1],
        "refused directory cursor must leave selection unchanged"
    );
}

#[test]
fn match_other_pane_via_workspace() {
    let dir = tempfile::tempdir().expect("tempdir");
    let src = dir.path().join("work_src");
    let tmp = dir.path().join("tmp_dir");
    fs::create_dir(&src).expect("work_src");
    fs::create_dir(&tmp).expect("tmp_dir");
    fs::write(src.join("main.rs"), b"fn main() {}").expect("main.rs");

    // Start at root: move left into work_src, switch to right and move into tmp_dir,
    // switch back to left, then run match-other-pane.
    // Rows at root (synthetic `..` first, then dirs asc): 0=.., 1=tmp_dir, 2=work_src
    let script = "\
exec cursor.to {\"index\":2}\n\
exec nav.enter\n\
wait\n\
exec panel.switch\n\
exec cursor.to {\"index\":1}\n\
exec nav.enter\n\
wait\n\
exec panel.switch\n\
match-other-pane\n\
wait\n\
query path left\n\
query path right\n\
query-api \"Workspace\"\n\
quit\n";
    let out = run_workspace(dir.path(), script);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "workspace must succeed, stderr:\n{}\nstdout:\n{stdout}",
        String::from_utf8_lossy(&out.stderr)
    );
    let paths: Vec<&str> = stdout
        .lines()
        .filter(|line| line.starts_with("path:"))
        .collect();
    assert_eq!(
        paths.len(),
        2,
        "expected left and right paths, got:\n{stdout}"
    );
    assert!(
        paths[0].contains("work_src") && paths[1].contains("work_src"),
        "both panes must be at work_src after match-other-pane, got: {paths:?}"
    );
    assert!(
        stdout.contains("\"active_side\":\"left\""),
        "focus must remain on Left pane, got:\n{stdout}"
    );
}

#[test]
fn ergonomics_keymap_resolves_all_four_chords_via_cli() {
    let dir = tempfile::tempdir().expect("tempdir");
    let script = "\
query-api {\"ResolveChord\":{\"sequence\":[\"Ctrl+Equal\"]}}\n\
query-api {\"ResolveChord\":{\"sequence\":[\"Alt+Num +\"]}}\n\
query-api {\"ResolveChord\":{\"sequence\":[\"Alt+Num -\"]}}\n\
query-api {\"ResolveChord\":{\"sequence\":[\"Num /\"]}}\n\
query-api {\"ResolveChord\":{\"sequence\":[\"Shift+F4\"]}}\n\
quit\n";
    let out = run_workspace(dir.path(), script);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "workspace keymap resolution must succeed, stderr:\n{}\nstdout:\n{stdout}",
        String::from_utf8_lossy(&out.stderr)
    );
    let result_lines: Vec<&str> = stdout
        .lines()
        .filter(|line| line.starts_with("result:"))
        .collect();
    let expected = [
        ("Ctrl+Equal", "nav.match_other_pane"),
        ("Alt+Num +", "select.same_extension"),
        ("Alt+Num -", "select.deselect_same_extension"),
        ("Num /", "select.restore_previous"),
        ("Shift+F4", "file.create"),
    ];
    assert_eq!(
        result_lines.len(),
        expected.len(),
        "expected one ResolveChord result line per chord, got:\n{stdout}"
    );
    for (line, (chord, cmd)) in result_lines.iter().zip(expected.iter()) {
        assert!(
            line.contains(cmd),
            "chord {chord} must resolve to {cmd}, got line: {line}"
        );
    }
}
