use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn workspace_script_keeps_catalogue_and_file_routes_independent() {
    let root = tempfile::tempdir().expect("root");
    std::fs::write(root.path().join("marker.txt"), b"marker").expect("marker");
    let state = tempfile::tempdir().expect("state");
    let mut child = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args(["workspace", "--root"])
        .arg(root.path())
        .arg("--session-store")
        .arg(state.path().join("session.toml"))
        .arg("--connections-store")
        .arg(state.path().join("connections.toml"))
        .arg("--settings-store")
        .arg(state.path().join("settings.toml"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(b"exec locations.browse_network {\"pane\":\"left\"}\nquery-api \"Workspace\"\n")
        .expect("script");
    let output = child.wait_with_output().expect("output");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let snapshot: serde_json::Value = stdout
        .lines()
        .filter_map(|line| line.strip_prefix("result: "))
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("JSON"))
        .find_map(|value| value.get("Workspace").cloned())
        .expect("workspace snapshot");
    // Browse network navigates the active tab in place (UX-17, NW12).
    assert_eq!(snapshot["left"]["tabs"].as_array().expect("tabs").len(), 1);
    assert_eq!(snapshot["left"]["tabs"][0]["route"]["kind"], "network");
    assert!(snapshot["left"]["tabs"][0]["path"].is_null());
    assert_eq!(snapshot["right"]["tabs"][0]["route"]["kind"], "file");
}
