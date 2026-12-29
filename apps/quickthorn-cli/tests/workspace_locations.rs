//! Integration tests for `quickthorn-cli workspace` locations list/open (Phase 5
//! Tier 1 / tasks 3.1): injectable drive fixtures so CI never needs a real
//! NAS, `query locations` surfaces ids/labels via `Query::Locations` /
//! `handle_query` (same wire as desktop), and `locations.open` moves the
//! pane path (asserted via `query path`).
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn write_drives_fixture(path: &Path, entries: &[(&str, &str, &str)]) {
    let mut items = Vec::new();
    for (root, label, kind) in entries {
        items.push(serde_json::json!({
            "root": root,
            "label": label,
            "kind": kind,
        }));
    }
    fs::write(
        path,
        serde_json::to_string_pretty(&serde_json::Value::Array(items)).expect("json"),
    )
    .expect("write drives fixture");
}

fn run_workspace_script(root: &Path, drives_fixture: &Path, script: &str) -> Output {
    // Path must not exist yet — an empty NamedTempFile would be treated as a
    // present store and open_from_session would fall back to VFS `/`.
    let session_dir = tempfile::tempdir().expect("session store dir");
    let session_path = session_dir.path().join("session.toml");
    let home = session_dir.path().join("home");
    let config = session_dir.path().join("config");
    let data = session_dir.path().join("data");
    fs::create_dir_all(&home).expect("HOME");
    fs::create_dir_all(&config).expect("XDG_CONFIG_HOME");
    fs::create_dir_all(&data).expect("XDG_DATA_HOME");
    let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
    command
        .env_clear()
        // Windows needs these to find a temp dir and load system DLLs.
        .envs(
            ["SystemRoot", "TEMP", "TMP"]
                .into_iter()
                .filter_map(|key| std::env::var_os(key).map(|value| (key, value))),
        )
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", config)
        .env("XDG_DATA_HOME", &data)
        .env("LOCALAPPDATA", data);
    let mut child = command
        .arg("workspace")
        .arg("--root")
        .arg(root)
        .arg("--session-store")
        .arg(&session_path)
        .arg("--connections-store")
        .arg(session_dir.path().join("connections.toml"))
        .arg("--settings-store")
        .arg(session_dir.path().join("settings.toml"))
        .arg("--no-auto-reconnect")
        .arg("--drives-fixture")
        .arg(drives_fixture)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("quickthorn-cli workspace must spawn");
    child
        .stdin
        .take()
        .expect("stdin must be piped")
        .write_all(script.as_bytes())
        .expect("write script to stdin");
    child
        .wait_with_output()
        .expect("quickthorn-cli workspace must run to completion")
}

/// The workspace API reports VFS paths (`/C/...` on Windows), not OS paths.
fn vfs(path: &Path) -> String {
    quickthorn_vfs::VPath::from_os_path(path)
        .expect("fixture path must map to a VFS path")
        .display()
        .to_string()
}

fn location_records(stdout: &str) -> Vec<serde_json::Value> {
    stdout
        .lines()
        .filter_map(|line| line.strip_prefix("location: "))
        .map(|payload| serde_json::from_str(payload).expect("location JSON DTO"))
        .collect()
}

fn fixture_tree() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let home = dir.path().join("home");
    let nas = dir.path().join("mnt").join("nas");
    fs::create_dir_all(&home).expect("home");
    fs::create_dir_all(&nas).expect("nas");
    fs::write(home.join("marker-home.txt"), b"home").expect("home marker");
    fs::write(nas.join("marker-nas.txt"), b"nas").expect("nas marker");
    let fixture = dir.path().join("drives.json");
    write_drives_fixture(
        &fixture,
        &[
            (home.to_str().expect("utf8 home"), "home", "system"),
            (nas.to_str().expect("utf8 nas"), "nas", "network"),
        ],
    );
    (dir, home, nas, fixture)
}

/// `query locations` must print injected ids/labels/kinds/roots through
/// `Query::Locations` / `handle_query` — not an empty success from a
/// discarded `locations.list` command result, and not a
/// `Workspace::list_locations` bypass that skips the wire query.
#[test]
fn query_locations_lists_injected_fixture_ids_and_labels() {
    let (_dir, home, nas, fixture) = fixture_tree();
    let output = run_workspace_script(
        &home,
        &fixture,
        "exec locations.list {\"refresh\":false}\nquery locations\n",
    );
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let locations = location_records(&stdout);
    assert!(
        locations.iter().any(|location| {
            location["kind"] == "Network"
                && location["label"] == "nas"
                && location["root"] == vfs(&nas)
        }),
        "expected network nas location in:\n{stdout}"
    );
    assert!(
        locations
            .iter()
            .any(|location| { location["kind"] == "System" && location["label"] == "home" }),
        "expected system home location in:\n{stdout}"
    );
}

/// Product loop: list → open network location → pane path is the NAS root
/// and its listing shows the fixture marker (domain side effects).
#[test]
fn locations_open_moves_pane_path_to_injected_network_root() {
    let (_dir, home, nas, fixture) = fixture_tree();
    let nas_disp = vfs(&nas);

    let list = run_workspace_script(
        &home,
        &fixture,
        "exec locations.list {\"refresh\":false}\nquery locations\n",
    );
    assert!(
        list.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&list.stderr)
    );
    let stdout = String::from_utf8_lossy(&list.stdout);
    let locations = location_records(&stdout);
    let id = locations
        .iter()
        .find(|location| location["label"] == "nas" && location["kind"] == "Network")
        .and_then(|location| location["id"].as_str())
        .unwrap_or_else(|| panic!("missing nas location DTO in:\n{stdout}"));

    let args = serde_json::json!({"id": id, "pane": "left"});
    let script = format!(
        "exec locations.open {args}\n\
         query path left\n\
         query window left\n"
    );

    let output = run_workspace_script(&home, &fixture, &script);
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let out = String::from_utf8_lossy(&output.stdout);
    assert!(
        out.lines().any(|l| l == format!("path: {nas_disp}")
            || l == format!("path: {}", nas_disp.trim_end_matches('/'))),
        "expected path: {nas_disp} in:\n{out}"
    );
    assert!(
        out.lines()
            .any(|l| l == "marker-nas.txt" || l.starts_with("marker-nas.txt\t")),
        "expected nas listing marker in:\n{out}"
    );
    assert!(
        !out.lines()
            .any(|l| l == "marker-home.txt" || l.starts_with("marker-home.txt\t")),
        "home marker must not appear after open; got:\n{out}"
    );
}
