//! The quick-menu command returns domain rows through the real CLI transport.
#![allow(clippy::expect_used)]
use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn exec_quick_menu_returns_cached_favorite_with_effective_binding() {
    let directory = tempfile::tempdir().expect("fixture");
    let root = directory.path().join("root");
    std::fs::create_dir(&root).expect("root");
    let hotlist = directory.path().join("hotlist.toml");
    let store = quickthorn_core::HotlistStore::at(hotlist.clone());
    let path =
        quickthorn_vfs::VPath::from_os_path(&std::fs::canonicalize(&root).expect("canonical root"))
            .expect("VFS path");
    let snapshot = store.upsert("CLI favorite", path).expect("seed favorite");
    let id = &snapshot.entries()[0].id;
    // The workspace resolves its keymap from the isolated platform data root.
    for data in [
        directory.path().join("quickthorn"),
        directory
            .path()
            .join("Library/Application Support/quickthorn"),
    ] {
        std::fs::create_dir_all(&data).expect("data directory");
        std::fs::write(data.join("keymap.toml"), format!("[[binding]]\nchord = 'Ctrl+Alt+R'\ncommand = 'hotlist.go'\nargs = {{ id = '{id}' }}\n")).expect("custom map");
    }
    let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
    for key in ["HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "LOCALAPPDATA"] {
        command.env(key, directory.path());
    }
    command
        .arg("workspace")
        .arg("--root")
        .arg(&root)
        .arg("--settings-store")
        .arg(directory.path().join("settings.toml"))
        .arg("--session-store")
        .arg(directory.path().join("session.toml"))
        .arg("--connections-store")
        .arg(directory.path().join("connections.toml"))
        .arg("--hotlist-store")
        .arg(hotlist)
        .arg("--no-auto-reconnect")
        .arg("--fake-credentials")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().expect("CLI");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(b"exec hotlist.quick_menu\n")
        .expect("script");
    let output = child.wait_with_output().expect("CLI output");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("UTF8");
    let record = stdout
        .lines()
        .find_map(|line| line.strip_prefix("folder-quick-menu: "))
        .expect("the command must print its real menu");
    let menu: Value = serde_json::from_str(record).expect("menu JSON");
    assert_eq!(menu["favorites_shown"], 1);
    let row = &menu["sections"][0]["rows"][0];
    assert_eq!(row["id"], *id);
    assert_eq!(row["name"], "CLI favorite");
    assert_eq!(row["bindings"], json!(["Ctrl+Alt+R"]));
}
