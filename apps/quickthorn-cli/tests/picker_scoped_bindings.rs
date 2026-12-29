//! Persisted picker bindings through the real CLI workspace transport.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use serde_json::{json, Value};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn cli(data: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
    command.env_clear().envs(
        ["SystemRoot", "TEMP", "TMP", "PATH"]
            .into_iter()
            .filter_map(|key| std::env::var_os(key).map(|value| (key, value))),
    );
    for key in ["HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "LOCALAPPDATA"] {
        command.env(key, data);
    }
    command
}

fn checked(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("stdout")
}

fn workspace(data: &Path, root: &Path, script: &str) -> Vec<Value> {
    let mut child = cli(data)
        .args([
            "workspace",
            "--no-auto-reconnect",
            "--fake-credentials",
            "--root",
        ])
        .arg(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("workspace");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(script.as_bytes())
        .expect("script");
    checked(child.wait_with_output().expect("workspace output"))
        .lines()
        .filter_map(|line| line.strip_prefix("result: "))
        .map(|line| serde_json::from_str(line).expect("typed result JSON"))
        .collect()
}

#[test]
fn persisted_scoped_rebind_reaches_cli_workspace_after_restart_and_live_mutation() {
    let fixture = tempfile::tempdir().expect("fixture");
    let root = fixture.path().join("root");
    let data = fixture.path().join("private-data");
    std::fs::create_dir_all(&root).expect("root");
    std::fs::create_dir_all(&data).expect("data");
    let query = "query-api \"FolderPickerBindings\"\nquery-api {\"ResolveChord\":{\"sequence\":[\"F5\"]}}\n";
    let before = workspace(&data, &root, query);
    assert_eq!(before[0]["FolderPickerBindings"]["copy_here"], json!("F5"));
    checked(
        cli(&data)
            .args(["keymap", "set", "Ctrl+Shift+C", "folders.copy_here"])
            .output()
            .expect("persist scoped rebind"),
    );
    let restarted = workspace(&data, &root, query);
    assert_eq!(
        restarted[0]["FolderPickerBindings"]["copy_here"],
        json!("Ctrl+Shift+C")
    );
    assert_eq!(
        restarted[1], before[1],
        "closed-picker global F5 keeps its meaning"
    );
    let live = workspace(&data, &root,
        "command {\"RebindKey\":{\"chord\":\"Ctrl+Shift+M\",\"command\":\"folders.move_here\"}}\nquery-api \"FolderPickerBindings\"\n");
    let metadata = live
        .iter()
        .find_map(|result| result.get("FolderPickerBindings"))
        .expect("metadata after mutation");
    assert_eq!(metadata["move_here"], json!("Ctrl+Shift+M"));
    let after = workspace(&data, &root, query);
    assert_eq!(
        after[0]["FolderPickerBindings"]["copy_here"],
        json!("Ctrl+Shift+C")
    );
    assert_eq!(
        after[0]["FolderPickerBindings"]["move_here"],
        json!("Ctrl+Shift+M")
    );
}

#[test]
fn workspace_keymap_mutations_refresh_the_global_context_enabled_by_store_attachment() {
    let fixture = tempfile::tempdir().expect("fixture");
    let root = fixture.path().join("root");
    let data = fixture.path().join("private-data");
    std::fs::create_dir_all(&root).expect("root");
    std::fs::create_dir_all(&data).expect("data");
    let result = workspace(&data, &root,
        "query-api {\"ResolveChord\":{\"sequence\":[\"Ctrl+Shift+G\"]}}\ncommand {\"RebindKey\":{\"chord\":\"Ctrl+Shift+G\",\"command\":\"nav.parent\"}}\nquery-api {\"ResolveChord\":{\"sequence\":[\"Ctrl+Shift+G\"]}}\ncommand {\"UnbindKey\":{\"chord\":\"Ctrl+Shift+G\"}}\nquery-api {\"ResolveChord\":{\"sequence\":[\"Ctrl+Shift+G\"]}}\ncommand {\"ResetKeymap\":{\"chord\":\"Ctrl+Shift+G\"}}\nquery-api {\"ResolveChord\":{\"sequence\":[\"Ctrl+Shift+G\"]}}\n");
    let resolutions: Vec<_> = result
        .iter()
        .filter_map(|result| result.get("ChordResolution"))
        .collect();
    assert_eq!(
        resolutions[1],
        &json!({"Command":{"id":"nav.parent","args":null}}),
        "an accepted global rebind changes actual workspace chord resolution"
    );
    assert_eq!(
        resolutions[2],
        &json!("Unbound"),
        "unbind changes the running context"
    );
    assert_eq!(
        resolutions[3], resolutions[0],
        "reset restores its measured default"
    );
}
