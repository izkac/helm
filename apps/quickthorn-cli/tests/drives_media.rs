//! `quickthorn-cli drives` prints cached media and accepts it on `--drives-fixture`.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::process::Command;

fn run_drives(fixture: &std::path::Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args(["drives", "--drives-fixture"])
        .arg(fixture)
        .output()
        .expect("spawn quickthorn-cli drives")
}

fn media_token<'a>(stdout: &'a str, root: &str) -> &'a str {
    assert!(
        stdout
            .lines()
            .any(|line| line.split('\t').next() == Some(root)),
        "missing drive row for {root} in:\n{stdout}"
    );
    let line = stdout
        .lines()
        .find(|line| line.split('\t').next() == Some(root))
        .expect("drive row");
    let mut columns = line.split('\t');
    let printed_root = columns.next().expect("root");
    assert_eq!(printed_root, root);
    let _space = columns.next().expect("capacity column");
    columns.next().expect("media column")
}

#[test]
fn drives_fixture_round_trips_media_and_legacy_rows_still_load() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixed = dir.path().join("fixed");
    let removable = dir.path().join("removable");
    let legacy = dir.path().join("legacy");
    fs::create_dir_all(&fixed).expect("fixed");
    fs::create_dir_all(&removable).expect("removable");
    fs::create_dir_all(&legacy).expect("legacy");
    let fixture = dir.path().join("drives.json");
    let entries = serde_json::json!([
        {
            "root": fixed,
            "label": "fixed",
            "kind": "local",
            "media": "fixed",
            "total_bytes": 2048,
            "available_bytes": 1024
        },
        {
            "root": removable,
            "label": "removable",
            "kind": "local",
            "media": "removable"
        },
        {
            "root": legacy,
            "label": "legacy",
            "kind": "network"
        }
    ]);
    fs::write(
        &fixture,
        serde_json::to_string_pretty(&entries).expect("json"),
    )
    .expect("write");

    let output = run_drives(&fixture);
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let fixed_root = fixed.to_str().expect("utf-8");
    let removable_root = removable.to_str().expect("utf-8");
    let legacy_root = legacy.to_str().expect("utf-8");
    assert_eq!(media_token(&stdout, fixed_root), "fixed");
    assert_eq!(media_token(&stdout, removable_root), "removable");
    assert_eq!(media_token(&stdout, legacy_root), "unknown");
    assert_ne!(
        media_token(&stdout, fixed_root),
        media_token(&stdout, removable_root)
    );
}

#[test]
fn drives_fixture_rejects_unknown_media_token() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("root");
    fs::create_dir_all(&root).expect("root");
    let fixture = dir.path().join("drives.json");
    let entries = serde_json::json!([{
        "root": root,
        "label": "root",
        "kind": "local",
        "media": "floppy"
    }]);
    fs::write(&fixture, serde_json::to_string(&entries).expect("json")).expect("write");

    let output = run_drives(&fixture);
    assert!(
        !output.status.success(),
        "unknown media token must be refused"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("media"),
        "stderr should name the media field:\n{stderr}"
    );
}
