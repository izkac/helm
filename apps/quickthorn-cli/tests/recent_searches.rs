//! workspace-find-redesign 7.2: `quickthorn-cli` drives the recent-searches
//! history — the `find.record_recent_searches` setting (`command
//! {"UpdateSettings":…}` in a workspace, `quickthorn-cli settings set` outside
//! one), `query recent-searches`, `query recent-search <index>` and
//! `exec find.recent.clear` — against `--settings-store` and
//! `--saved-searches-store`.
//!
//! The expected entries are what core's own validation makes of the
//! submitted arguments (`FindStartArgs::saved_criteria().draft()`), never a
//! hand-typed copy.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use serde_json::{json, Value};

fn fixture_tree() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    for relative in ["logs/a.log", "logs/deep/b.log", "docs/readme.md"] {
        let path = dir.path().join(relative);
        fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        fs::write(path, "text").expect("file");
    }
    dir
}

/// Run one workspace process over `script`.
fn run_script(root: &Path, stores: &Path, script: &[String]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .arg("workspace")
        .arg("--root")
        .arg(root)
        .arg("--session-store")
        .arg(stores.join("session.toml"))
        .arg("--hotlist-store")
        .arg(stores.join("hotlist.toml"))
        .arg("--settings-store")
        .arg(stores.join("settings.toml"))
        .arg("--saved-searches-store")
        .arg(stores.join("saved-searches.json"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("quickthorn-cli workspace spawns");
    {
        let stdin = child.stdin.as_mut().expect("stdin");
        for line in script {
            writeln!(stdin, "{line}").expect("write directive");
        }
    }
    child.wait_with_output().expect("workspace exits")
}

fn succeeded(output: &Output) -> String {
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        output.status.success(),
        "stdout:\n{stdout}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    stdout
}

fn records(stdout: &str, prefix: &str) -> Vec<Value> {
    stdout
        .lines()
        .filter_map(|line| line.strip_prefix(prefix))
        .map(|json| serde_json::from_str(json).expect("record is JSON"))
        .collect()
}

fn vpath(path: &Path) -> String {
    let canonical = fs::canonicalize(path).expect("canonicalize");
    quickthorn_vfs::VPath::from_os_path(&canonical)
        .expect("virtual path")
        .display()
}

fn expected_draft(criteria: &Value) -> Value {
    let args: quickthorn_core::FindStartArgs =
        serde_json::from_value(criteria.clone()).expect("fixture args");
    serde_json::to_value(
        args.saved_criteria()
            .expect("fixture criteria are valid")
            .draft(),
    )
    .expect("draft json")
}

fn recording(enabled: bool) -> String {
    format!(
        "command {}",
        json!({ "UpdateSettings": { "record_recent_searches": enabled } })
    )
}

#[test]
fn enable_search_twice_list_load_and_clear() {
    let tree = fixture_tree();
    let stores = tempfile::tempdir().expect("stores");
    let logs = json!({ "roots": [{ "path": vpath(&tree.path().join("logs")) }], "name": "*.log" });
    let docs = json!({
        "roots": [{ "path": vpath(&tree.path().join("docs")) }],
        "name": "*.md",
        "content": "text"
    });

    // Off by default: a search is not recorded.
    let off = succeeded(&run_script(
        tree.path(),
        stores.path(),
        &[
            format!("exec find.start {logs}"),
            "query recent-searches".to_owned(),
        ],
    ));
    let listed = records(&off, "recent-searches: ");
    assert_eq!(
        listed,
        [json!({ "recording": false, "entries": [], "record_error": null })]
    );

    let first = succeeded(&run_script(
        tree.path(),
        stores.path(),
        &[
            recording(true),
            format!("exec find.start {logs}"),
            format!("exec find.start {docs}"),
            "query find-status".to_owned(),
            "query recent-searches".to_owned(),
            "query recent-search 1".to_owned(),
            "query find-status".to_owned(),
        ],
    ));
    let listed = records(&first, "recent-searches: ");
    assert_eq!(listed.len(), 1, "{first}");
    assert_eq!(listed[0]["recording"], json!(true));
    assert_eq!(
        listed[0]["entries"],
        json!([expected_draft(&docs), expected_draft(&logs)]),
        "newest first"
    );
    let loaded = records(&first, "recent-search: ");
    assert_eq!(loaded[0]["index"], json!(1));
    assert_eq!(loaded[0]["criteria"], expected_draft(&logs));
    assert_eq!(loaded[0]["roots"], json!(["available"]));
    let statuses = records(&first, "find-status: ");
    assert_eq!(
        statuses[0], statuses[1],
        "loading a recent entry leaves the active search as it was"
    );

    // A second process reads the same history, then clears it.
    let second = succeeded(&run_script(
        tree.path(),
        stores.path(),
        &[
            "query recent-searches".to_owned(),
            "exec find.recent.clear".to_owned(),
            "query recent-searches".to_owned(),
        ],
    ));
    let listed = records(&second, "recent-searches: ");
    assert_eq!(listed[0]["entries"].as_array().map(Vec::len), Some(2));
    assert_eq!(listed[1]["entries"], json!([]));
    assert_eq!(listed[1]["recording"], json!(true));
    let document: Value = serde_json::from_str(
        &fs::read_to_string(stores.path().join("saved-searches.recent.json"))
            .expect("history file"),
    )
    .expect("history JSON");
    assert_eq!(document, json!({ "version": 1, "recent": [] }));
}

#[test]
fn settings_set_toggles_recording_and_disabling_clears_the_history() {
    let tree = fixture_tree();
    let stores = tempfile::tempdir().expect("stores");
    let settings = stores.path().join("settings.toml");
    let saved = stores.path().join("saved-searches.json");
    let settings_cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
            .arg("settings")
            .arg("--store")
            .arg(&settings)
            .arg("--saved-searches-store")
            .arg(&saved)
            .args(args)
            .output()
            .expect("quickthorn-cli settings runs")
    };

    let enabled = succeeded(&settings_cli(&[
        "set",
        "find.record_recent_searches",
        "true",
    ]));
    assert!(
        enabled.contains("set: find.record_recent_searches=true"),
        "{enabled}"
    );
    let shown = succeeded(&settings_cli(&[]));
    assert!(
        shown.contains("find.record_recent_searches=true"),
        "{shown}"
    );

    let logs = json!({ "roots": [{ "path": vpath(&tree.path().join("logs")) }], "name": "*.log" });
    let searched = succeeded(&run_script(
        tree.path(),
        stores.path(),
        &[
            format!("exec find.start {logs}"),
            "query recent-searches".to_owned(),
        ],
    ));
    assert_eq!(
        records(&searched, "recent-searches: ")[0]["entries"],
        json!([expected_draft(&logs)])
    );

    let disabled = succeeded(&settings_cli(&[
        "set",
        "find.record_recent_searches",
        "false",
    ]));
    assert!(disabled.contains("recent searches cleared"), "{disabled}");
    let after = succeeded(&run_script(
        tree.path(),
        stores.path(),
        &[
            format!("exec find.start {logs}"),
            "query recent-searches".to_owned(),
        ],
    ));
    assert_eq!(
        records(&after, "recent-searches: "),
        [json!({ "recording": false, "entries": [], "record_error": null })]
    );
}
