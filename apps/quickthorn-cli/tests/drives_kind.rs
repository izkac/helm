//! Integration tests for `quickthorn-cli drives --kind` / `--require-network`
//! (Phase 5 assisted-network MVP). Uses an injectable drives fixture so CI
//! never needs a real NAS.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::process::Command;

fn write_fixture(path: &Path, entries: &[(&str, &str, &str)]) {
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
    .expect("write fixture");
}

#[test]
fn drives_kind_network_filters_fixture() {
    let dir = tempfile::tempdir().expect("tempdir");
    let home = dir.path().join("home");
    let data = dir.path().join("data");
    let nas = dir.path().join("nas");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&nas).unwrap();
    let fixture = dir.path().join("drives.json");
    write_fixture(
        &fixture,
        &[
            (home.to_str().unwrap(), "home", "system"),
            (data.to_str().unwrap(), "data", "local"),
            (nas.to_str().unwrap(), "nas", "network"),
        ],
    );

    let output = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args([
            "drives",
            "--kind",
            "network",
            "--drives-fixture",
            fixture.to_str().unwrap(),
        ])
        .output()
        .expect("spawn");
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = stdout.lines().filter(|l| !l.is_empty()).collect();
    let roots: Vec<&str> = lines
        .iter()
        .map(|line| {
            line.split_once('\t')
                .unwrap_or_else(|| panic!("drive row must contain capacity: `{line}`"))
                .0
        })
        .collect();
    assert_eq!(roots, vec![nas.to_str().unwrap()]);
}

#[test]
fn drives_require_network_fails_when_empty() {
    let dir = tempfile::tempdir().expect("tempdir");
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let fixture = dir.path().join("drives.json");
    write_fixture(&fixture, &[(home.to_str().unwrap(), "home", "system")]);

    let output = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args([
            "drives",
            "--require-network",
            "--drives-fixture",
            fixture.to_str().unwrap(),
        ])
        .output()
        .expect("spawn");
    assert!(
        !output.status.success(),
        "expected non-zero exit when no network mounts"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("no network mounts found"),
        "stderr:\n{stderr}"
    );
}

#[test]
fn drives_require_network_ok_with_fixture_nas() {
    let dir = tempfile::tempdir().expect("tempdir");
    let nas = dir.path().join("nas");
    fs::create_dir_all(&nas).unwrap();
    let fixture = dir.path().join("drives.json");
    write_fixture(&fixture, &[(nas.to_str().unwrap(), "nas", "network")]);

    let output = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args([
            "drives",
            "--require-network",
            "--drives-fixture",
            fixture.to_str().unwrap(),
        ])
        .output()
        .expect("spawn");
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains(nas.to_str().unwrap()));
}
