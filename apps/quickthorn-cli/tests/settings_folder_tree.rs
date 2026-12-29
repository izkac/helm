#![allow(clippy::unwrap_used)]

use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn settings(store: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .args(["settings", "--store"])
        .arg(store)
        .args(args)
        .output()
        .unwrap()
}

fn json_output(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn folder_tree_settings_cli_previews_sets_and_reads_back_layout() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("settings.toml");
    let original = b"version = 1\n# Preserve during dry run.\n";
    fs::write(&store, original).unwrap();
    let field = "ui.folder_tree";

    let preview = settings(&store, &["set", field, "shared", "--dry-run", "--json"]);
    assert_eq!(
        json_output(preview),
        json!({"field": field, "before": "off", "value": "shared", "dry_run": true})
    );
    assert_eq!(fs::read(&store).unwrap(), original);

    let result = settings(&store, &["set", field, "per_pane", "--json"]);
    assert_eq!(
        json_output(result),
        json!({"field": field, "value": "per_pane", "dry_run": false})
    );
    let written = fs::read(&store).unwrap();
    let result = settings(&store, &["get", field, "--json", "--dry-run"]);
    assert_eq!(
        json_output(result),
        json!({"field": field, "value": "per_pane"})
    );
    assert_eq!(
        json_output(settings(&store, &["show", "--json"]))["ui"]["folder_tree"],
        "per_pane"
    );
    let invalid = settings(&store, &["set", field, "left", "--json"]);
    assert!(!invalid.status.success());
    let error = String::from_utf8(invalid.stderr).unwrap();
    for word in [field, "off", "shared", "per_pane"] {
        assert!(error.contains(word), "{error}");
    }
    assert_eq!(fs::read(&store).unwrap(), written);
}
