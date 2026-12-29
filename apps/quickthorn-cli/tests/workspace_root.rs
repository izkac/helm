//! `quickthorn-cli workspace --root DIR` works in `DIR` (F130). It used to reopen the
//! folders the app had saved, so a scripted move or delete hit the wrong files.
#![allow(clippy::expect_used)]

use std::fs;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Output, Stdio};

/// Run `script` in a workspace on `root`, with `data` as the app's data folder.
fn workspace(data: &Path, root: &Path, session: Option<&Path>, script: &str) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
    for key in ["HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "LOCALAPPDATA"] {
        command.env(key, data);
    }
    command.args(["workspace", "--root"]).arg(root);
    if let Some(session) = session {
        command.arg("--session-store").arg(session);
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("quickthorn-cli starts");
    let mut stdin = child.stdin.take().expect("stdin");
    stdin.write_all(script.as_bytes()).expect("script");
    drop(stdin);
    child.wait_with_output().expect("quickthorn-cli ends")
}

#[test]
fn the_root_wins_over_the_apps_saved_folders() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (data, first, second) = (
        dir.path().join("data"),
        dir.path().join("first"),
        dir.path().join("second"),
    );
    for folder in [&data, &first, &second] {
        fs::create_dir(folder).expect("folder");
    }
    // Save a session the way the app does: in a file that shows `first`.
    let saved = dir.path().join("saved.toml");
    let paths = "wait\nquery path left\nquery path right\n";
    let out = workspace(&data, &first, Some(&saved), paths);
    assert!(out.status.success(), "{out:?}");

    // The app keeps its session in its data folder, wherever the system puts it.
    let app = [
        data.join("quickthorn"),
        data.join("Library/Application Support/quickthorn"),
    ];
    for folder in &app {
        fs::create_dir_all(folder).expect("app folder");
        fs::copy(&saved, folder.join("session.toml")).expect("app session");
    }

    let out = workspace(&data, &second, None, paths);
    assert!(out.status.success(), "{out:?}");
    let shown = String::from_utf8_lossy(&out.stdout);
    assert_eq!(shown.matches("second").count(), 2, "{shown}");
    assert!(!shown.contains("first"), "{shown}");
    for folder in &app {
        assert_eq!(
            fs::read(folder.join("session.toml")).expect("app session"),
            fs::read(&saved).expect("saved"),
            "a script leaves the app's tabs alone"
        );
    }

    // A session file named on the command line is reopened, and says so.
    let out = workspace(&data, &second, Some(&saved), paths);
    assert!(out.status.success(), "{out:?}");
    let shown = String::from_utf8_lossy(&out.stdout);
    assert_eq!(shown.matches("first").count(), 2, "{shown}");
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("not --root"), "{said}");
}
