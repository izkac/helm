//! workspace-find-redesign 7.1: `quickthorn-cli workspace` drives the saved-search
//! store — `exec find.saved.save|rename|delete`, `query saved-searches` and
//! `query saved-search <JSON name>` — against `--saved-searches-store`.
//!
//! The expected draft is what core's own validation makes of the saved
//! arguments (`FindStartArgs::saved_criteria().draft()`), never a hand-typed
//! copy; the active search is compared through `query find-status` before
//! and after.
//!
//! Task 7.3 adds the product loop: a saved search loaded while another search
//! is active changes nothing until an explicit start; a failed write or a
//! newer file leaves the file and the active search alone (`exec-refused`
//! proves the state after the refusal within the same process).
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use serde_json::{json, Value};

fn fixture_tree() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    for relative in [
        "logs/a.log",
        "logs/deep/b.log",
        "docs/readme.md",
        "docs/notes.txt",
    ] {
        let path = dir.path().join(relative);
        fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        fs::write(path, "text").expect("file");
    }
    dir
}

/// Run one workspace process over `script`; stdout, stderr and success.
fn run_script(root: &Path, stores: &Path, script: &[String]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
        .arg("workspace")
        .arg("--root")
        .arg(root)
        .arg("--session-store")
        .arg(stores.join("session.toml"))
        .arg("--hotlist-store")
        .arg(stores.join("hotlist.toml"))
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

fn records(stdout: &str, prefix: &str) -> Vec<Value> {
    stdout
        .lines()
        .filter_map(|line| line.strip_prefix(prefix))
        .map(|json| serde_json::from_str(json).expect("record is JSON"))
        .collect()
}

/// `path` as the workspace names it (a virtual path display).
fn vpath(path: &Path) -> String {
    let canonical = fs::canonicalize(path).expect("canonicalize");
    quickthorn_vfs::VPath::from_os_path(&canonical)
        .expect("virtual path")
        .display()
}

fn saved_criteria(root: &Path) -> Value {
    let docs = vpath(&root.join("docs"));
    let logs = vpath(&root.join("logs"));
    json!({
        "roots": [{ "path": docs }, { "path": logs }],
        "name": "*.md; *.txt",
        "content": "text",
        "content_mode": "not_contains",
        "extension_groups": ["documents"],
        "modified": { "kind": "range", "from": "2026-01-01", "to": "2026-12-31", "timezone": "local" },
        "hidden": "exclude",
        "max_depth": 3,
        "exclude_files": ["*.bak"],
        "exclude_folders": ["deep"]
    })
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

#[test]
fn workspace_saves_lists_loads_renames_and_deletes_without_touching_the_search() {
    let tree = fixture_tree();
    let stores = tempfile::tempdir().expect("stores");
    let criteria = saved_criteria(tree.path());
    let find_root = vpath(&tree.path().join("logs"));

    let first = run_script(
        tree.path(),
        stores.path(),
        &[
            format!(
                "exec find.start {}",
                json!({ "name": "*.log", "root": find_root })
            ),
            "query find-status".to_owned(),
            format!(
                "exec find.saved.save {}",
                json!({ "name": "Docs without text", "criteria": criteria })
            ),
            "query saved-searches".to_owned(),
            "query saved-search \"docs WITHOUT text\"".to_owned(),
            "query find-status".to_owned(),
        ],
    );
    let stdout = String::from_utf8_lossy(&first.stdout);
    assert!(
        first.status.success(),
        "stdout:\n{stdout}\nstderr:\n{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let statuses = records(&stdout, "find-status: ");
    assert_eq!(statuses.len(), 2, "{stdout}");
    assert_eq!(statuses[0]["total"], json!(2), "both logs were found");
    assert_eq!(
        statuses[0], statuses[1],
        "saving and loading must leave the active search as it was"
    );
    assert_eq!(
        records(&stdout, "saved-searches: "),
        [json!({
            "name": "Docs without text",
            "scope": "custom",
            "criteria": expected_draft(&criteria)
        })]
    );
    let loaded = records(&stdout, "saved-search: ");
    assert_eq!(loaded.len(), 1, "{stdout}");
    assert_eq!(loaded[0]["name"], json!("Docs without text"));
    assert_eq!(loaded[0]["criteria"], expected_draft(&criteria));
    assert_eq!(loaded[0]["roots"], json!(["available", "available"]));

    // A second process reads the same store; rename and delete persist.
    let second = run_script(
        tree.path(),
        stores.path(),
        &[
            format!(
                "exec find.saved.rename {}",
                json!({ "name": "docs without text", "new_name": "Docs" })
            ),
            "query saved-search \"Docs\"".to_owned(),
            format!("exec find.saved.delete {}", json!({ "name": "DOCS" })),
            "query saved-searches".to_owned(),
        ],
    );
    let stdout = String::from_utf8_lossy(&second.stdout);
    assert!(
        second.status.success(),
        "stdout:\n{stdout}\nstderr:\n{}",
        String::from_utf8_lossy(&second.stderr)
    );
    let renamed = records(&stdout, "saved-search: ");
    assert_eq!(renamed[0]["name"], json!("Docs"));
    assert_eq!(renamed[0]["criteria"], expected_draft(&criteria));
    assert!(records(&stdout, "saved-searches: ").is_empty(), "{stdout}");
    let document: Value = serde_json::from_str(
        &fs::read_to_string(stores.path().join("saved-searches.json")).expect("store file"),
    )
    .expect("store JSON");
    assert_eq!(document, json!({ "version": 1, "searches": [] }));
}

#[test]
fn a_duplicate_name_fails_typed_and_keeps_the_saved_entry() {
    let tree = fixture_tree();
    let stores = tempfile::tempdir().expect("stores");
    let criteria = saved_criteria(tree.path());
    let save = format!(
        "exec find.saved.save {}",
        json!({ "name": "Docs", "criteria": criteria })
    );
    let first = run_script(tree.path(), stores.path(), std::slice::from_ref(&save));
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let before = fs::read(stores.path().join("saved-searches.json")).expect("store file");

    let duplicate = run_script(
        tree.path(),
        stores.path(),
        &[format!(
            "exec find.saved.save {}",
            json!({ "name": " docs ", "criteria": { "name": "*.rs" } })
        )],
    );
    let stderr = String::from_utf8_lossy(&duplicate.stderr);
    assert!(!duplicate.status.success(), "a duplicate name must fail");
    assert!(stderr.contains("SavedSearchNameTaken"), "{stderr}");
    assert_eq!(
        fs::read(stores.path().join("saved-searches.json")).expect("store file"),
        before
    );
}

// ----------------------------------- workspace-find-redesign 7.3: round trip ---

/// One fixture file: relative path and contents. The names and contents are
/// chosen so the saved criteria and the "different" search below match
/// different sets — a load that ran or replaced anything would show.
const TREE: [(&str, &str); 5] = [
    ("logs/a.log", "alpha first"),
    ("logs/deep/b.log", "alpha second"),
    ("logs/c.log", "gamma"),
    ("docs/readme.md", "alpha docs"),
    ("docs/notes.txt", "beta"),
];

fn content_tree() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    for (relative, text) in TREE {
        let path = dir.path().join(relative);
        fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
        fs::write(path, text).expect("file");
    }
    dir
}

/// Criteria over two folders with a content rule and an excluded folder:
/// `*.md` / `*.log` files containing `alpha`, never under `deep`.
fn alpha_criteria(root: &Path) -> Value {
    json!({
        "roots": [
            { "path": vpath(&root.join("docs")) },
            { "path": vpath(&root.join("logs")) }
        ],
        "name": "*.md; *.log",
        "content": "alpha",
        "exclude_folders": ["deep"],
        "max_depth": 3
    })
}

/// What `alpha_criteria` finds in `TREE`, computed from the fixture itself.
fn alpha_matches() -> usize {
    TREE.iter()
        .filter(|(relative, text)| {
            (relative.ends_with(".md") || relative.ends_with(".log"))
                && text.contains("alpha")
                && !relative.contains("/deep/")
        })
        .count()
}

/// What a plain `*.log` search of `logs` finds — the "different" search.
fn log_matches() -> usize {
    TREE.iter()
        .filter(|(relative, _)| relative.starts_with("logs/") && relative.ends_with(".log"))
        .count()
}

fn find_status(stdout: &str) -> Vec<Value> {
    records(stdout, "find-status: ")
}

/// Run `script` as its own process over the given stores: stdout, stderr and
/// whether it exited successfully.
fn run_after(tree: &Path, stores: &Path, script: &[String]) -> (String, String, bool) {
    let output = run_script(tree, stores, script);
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
        output.status.success(),
    )
}

#[test]
fn loading_a_saved_search_changes_nothing_until_an_explicit_start_runs_it() {
    let tree = content_tree();
    let stores = tempfile::tempdir().expect("stores");
    let criteria = alpha_criteria(tree.path());
    let draft = expected_draft(&criteria);
    let logs = vpath(&tree.path().join("logs"));
    assert_ne!(
        alpha_matches(),
        log_matches(),
        "the fixture must tell the saved search from the other one"
    );

    let (stdout, stderr, ok) = run_after(
        tree.path(),
        stores.path(),
        &[
            // A completed search whose criteria are saved.
            format!(
                "exec find.start {}",
                json!({ "name": "*.log", "root": logs })
            ),
            "query find-status".to_owned(),
            format!(
                "exec find.saved.save {}",
                json!({ "name": "Alpha", "criteria": criteria })
            ),
            // A different search becomes the active one.
            format!(
                "exec find.start {}",
                json!({ "name": "*.log", "root": logs, "max_depth": 0 })
            ),
            "query find-status".to_owned(),
            // Load the saved criteria.
            "query saved-search \"alpha\"".to_owned(),
            "query find-status".to_owned(),
            // Only now is the loaded draft submitted.
            format!("exec find.start {draft}"),
            "query find-status".to_owned(),
        ],
    );
    assert!(ok, "stdout:\n{stdout}\nstderr:\n{stderr}");
    let statuses = find_status(&stdout);
    assert_eq!(statuses.len(), 4, "{stdout}");
    let (first, other, after_load, submitted) =
        (&statuses[0], &statuses[1], &statuses[2], &statuses[3]);

    assert_eq!(first["total"], json!(log_matches()));
    assert_ne!(
        first["session"], other["session"],
        "the second search replaced the first"
    );
    assert_eq!(
        other, after_load,
        "loading returns a draft: same session, total, outcome and submitted query"
    );
    assert_ne!(after_load["session"], submitted["session"]);
    assert_eq!(
        submitted["total"],
        json!(alpha_matches()),
        "the explicit start ran the loaded criteria"
    );
    let loaded = records(&stdout, "saved-search: ");
    assert_eq!(loaded.len(), 1, "{stdout}");
    assert_eq!(
        loaded[0]["criteria"], draft,
        "the complete criteria round-trip through the file"
    );
}

#[test]
fn a_failed_save_keeps_the_file_and_the_active_search_and_a_retry_succeeds() {
    let tree = content_tree();
    let stores = tempfile::tempdir().expect("stores");
    let store_file = stores.path().join("saved-searches.json");
    let criteria = alpha_criteria(tree.path());
    let logs = vpath(&tree.path().join("logs"));
    let (_, stderr, ok) = run_after(
        tree.path(),
        stores.path(),
        &[format!(
            "exec find.saved.save {}",
            json!({ "name": "Kept", "criteria": criteria })
        )],
    );
    assert!(ok, "{stderr}");
    let before = fs::read(&store_file).expect("store file");
    // A folder where the write lock goes: no writer can take it, so the write
    // cannot happen (the same injection the core store tests use).
    let blocker = stores.path().join("saved-searches.json.lock");
    fs::create_dir(&blocker).expect("block the write lock");

    let lost = json!({ "name": "Lost", "criteria": { "name": "*.md" } });
    let (stdout, stderr, ok) = run_after(
        tree.path(),
        stores.path(),
        &[
            format!(
                "exec find.start {}",
                json!({ "name": "*.log", "root": logs })
            ),
            "query find-status".to_owned(),
            format!("exec-refused find.saved.save {lost}"),
            format!(
                "exec-refused find.saved.rename {}",
                json!({ "name": "Kept", "new_name": "Renamed" })
            ),
            format!(
                "exec-refused find.saved.delete {}",
                json!({ "name": "Kept" })
            ),
            "query find-status".to_owned(),
            "query saved-searches".to_owned(),
        ],
    );
    assert!(ok, "stdout:\n{stdout}\nstderr:\n{stderr}");
    let refused = records(&stdout, "refused: ");
    assert_eq!(refused.len(), 3, "{stdout}");
    for record in &refused {
        assert!(
            record["error"]
                .as_str()
                .is_some_and(|text| text.contains("SavedSearchIo")),
            "an actionable typed write error, got {record}"
        );
    }
    let statuses = find_status(&stdout);
    assert_eq!(statuses.len(), 2, "{stdout}");
    assert_eq!(statuses[0]["total"], json!(log_matches()));
    assert_eq!(
        statuses[0], statuses[1],
        "refused writes leave the active search as it was"
    );
    assert_eq!(
        records(&stdout, "saved-searches: "),
        [json!({
            "name": "Kept",
            "scope": "custom",
            "criteria": expected_draft(&criteria)
        })],
        "the saved entries are as they were"
    );
    assert_eq!(fs::read(&store_file).expect("store file"), before);

    // The user fixes the cause and retries: the same save now lands.
    fs::remove_dir(&blocker).expect("unblock");
    let (stdout, stderr, ok) = run_after(
        tree.path(),
        stores.path(),
        &[
            format!("exec find.saved.save {lost}"),
            "query saved-searches".to_owned(),
        ],
    );
    assert!(ok, "stdout:\n{stdout}\nstderr:\n{stderr}");
    let names: Vec<Value> = records(&stdout, "saved-searches: ")
        .into_iter()
        .map(|entry| entry["name"].clone())
        .collect();
    assert_eq!(names, [json!("Kept"), json!("Lost")]);
}

#[test]
fn a_future_version_file_is_reported_typed_and_never_overwritten() {
    let tree = content_tree();
    let stores = tempfile::tempdir().expect("stores");
    let store_file = stores.path().join("saved-searches.json");
    let future = r#"{"version": 2, "searches": [{"name": "Kept", "criteria": {}, "pinned": true}], "sync": {}}"#;
    fs::write(&store_file, future).expect("future file");
    let logs = vpath(&tree.path().join("logs"));

    let (stdout, stderr, ok) = run_after(
        tree.path(),
        stores.path(),
        &[
            format!(
                "exec find.start {}",
                json!({ "name": "*.log", "root": logs })
            ),
            "query find-status".to_owned(),
            format!(
                "exec-refused find.saved.save {}",
                json!({ "name": "New", "criteria": { "name": "*.md" } })
            ),
            format!(
                "exec-refused find.saved.delete {}",
                json!({ "name": "Kept" })
            ),
            "query find-status".to_owned(),
        ],
    );
    assert!(ok, "stdout:\n{stdout}\nstderr:\n{stderr}");
    let refused = records(&stdout, "refused: ");
    assert_eq!(refused.len(), 2, "{stdout}");
    for record in &refused {
        let text = record["error"].as_str().unwrap_or_default();
        assert!(
            text.contains("SavedSearchUnsupportedVersion"),
            "the refusal names the unsupported version, got {record}"
        );
    }
    let statuses = find_status(&stdout);
    assert_eq!(statuses.len(), 2, "{stdout}");
    assert_eq!(
        statuses[0], statuses[1],
        "the active search is untouched by a refused write"
    );
    assert_eq!(
        fs::read_to_string(&store_file).expect("store file"),
        future,
        "a file of a newer schema is preserved byte for byte"
    );

    // Reading it is refused with the same typed error.
    let (_, stderr, ok) = run_after(
        tree.path(),
        stores.path(),
        &["query saved-searches".to_owned()],
    );
    assert!(!ok, "a newer file cannot be listed");
    assert!(stderr.contains("SavedSearchUnsupportedVersion"), "{stderr}");
    assert_eq!(fs::read_to_string(&store_file).expect("store file"), future);
}
