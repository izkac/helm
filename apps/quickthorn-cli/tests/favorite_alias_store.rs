//! Store-mutation product seam: every invocation is a fresh headless process.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn run(root: &Path, store: &Path, script: &str) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
    command
        .args(["workspace", "--root"])
        .arg(root)
        .arg("--hotlist-store")
        .arg(store)
        .arg("--session-store")
        .arg(root.join("session.toml"))
        .arg("--connections-store")
        .arg(root.join("connections.toml"))
        .arg("--settings-store")
        .arg(root.join("settings.toml"))
        .args(["--no-auto-reconnect", "--fake-credentials"])
        .env("HOME", root)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("LOCALAPPDATA", root.join("local-data"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(script.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn page(root: &Path, store: &Path) -> quickthorn_api::HotlistWindow {
    let output = run(root, store, "query hotlist\n");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let json = stdout
        .lines()
        .find_map(|line| line.strip_prefix("hotlist: "))
        .unwrap();
    serde_json::from_str(json).unwrap()
}

#[test]
fn invalid_alias_mutations_and_raw_target_strings_leave_store_unchanged_across_processes() {
    let temp = tempfile::tempdir().unwrap();
    let store = temp.path().join("favorites.toml");
    let fixture = "version=2\nrevision=17\n[[favorite]]\nid='legacy'\nname='Old logs'\nalias='my logs'\n[favorite.target]\nkind='local'\nsegments=[{kind='text',value='legacy'}]\n";
    std::fs::write(&store, fixture).unwrap();
    let before = page(temp.path(), &store);
    assert_eq!(before.entries[0].alias.as_deref(), Some("my logs"));
    assert!(!before.entries[0].alias_token.as_ref().unwrap().usable);
    for (command, arguments) in [
        (
            "hotlist.add",
            serde_json::json!({"record":{"id":"new","name":"New","alias":"logs/app","target":{"kind":"local","segments":[]}}}),
        ),
        (
            "hotlist.edit",
            serde_json::json!({"expected_revision":before.revision,"mutation":{"kind":"edit","record":{"id":"legacy","name":"Old logs","alias":"@x","target":{"kind":"local","segments":[]}}}}),
        ),
        (
            "hotlist.add",
            serde_json::json!({"record":{"id":"new","name":"New","target":"@logs/app"}}),
        ),
        (
            "hotlist.edit",
            serde_json::json!({"expected_revision":before.revision,"mutation":{"kind":"edit","record":{"id":"legacy","name":"Old logs","target":"@logs/app"}}}),
        ),
    ] {
        let output = run(
            temp.path(),
            &store,
            &format!("exec {command} {arguments}\n"),
        );
        assert!(
            !output.status.success(),
            "{command} unexpectedly accepted {arguments}"
        );
        let error = String::from_utf8_lossy(&output.stderr);
        if arguments.to_string().contains("alias") {
            assert!(error.contains("alias"), "{error}");
        }
        assert_eq!(std::fs::read_to_string(&store).unwrap(), fixture);
        let after = page(temp.path(), &store);
        assert_eq!(after.revision, before.revision);
        assert_eq!(after.entries, before.entries);
    }
}
