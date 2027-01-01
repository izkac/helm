//! Product-loop coverage for `select.context_prepare` / `select.context_validate`
//! via quickthorn-cli `exec`.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeSet;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

fn sample_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    for (name, size) in fixture_order().into_iter().skip(1).zip([50, 10, 30, 40]) {
        fs::write(dir.path().join(name), vec![0u8; size]).expect("write fixture file");
    }
    crate::folder_news::let_folder_news_pass();
    dir
}

fn start_workspace(root: &Path, stores: &Path) -> Child {
    quickthorn_cli()
        .arg("workspace")
        .arg("--root")
        .arg(root)
        .arg("--session-store")
        .arg(stores.join("session.toml"))
        .arg("--settings-store")
        .arg(stores.join("settings.toml"))
        .arg("--connections-store")
        .arg(stores.join("connections.toml"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("quickthorn-cli workspace must spawn")
}

fn run_workspace_script(root: &Path, script: &str) -> Output {
    let session_dir = tempfile::tempdir().expect("session store dir");
    let mut child = start_workspace(root, session_dir.path());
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

fn names<I, S>(slice: I) -> BTreeSet<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    slice
        .into_iter()
        .map(|name| name.as_ref().to_owned())
        .collect()
}

fn parse_selection(stdout: &str) -> BTreeSet<String> {
    selection_records(stdout)
        .next_back()
        .expect("selection record")
}

fn selection_records(stdout: &str) -> impl DoubleEndedIterator<Item = BTreeSet<String>> + '_ {
    stdout
        .lines()
        .filter_map(|line| line.strip_prefix("selection: "))
        .map(|rest| {
            if rest == "(none)" {
                BTreeSet::new()
            } else {
                rest.split(' ').map(str::to_owned).collect()
            }
        })
}

fn parse_context_scope(stdout: &str) -> serde_json::Value {
    let line = stdout
        .lines()
        .find(|line| line.starts_with("context-scope: "))
        .expect("context-scope record from exec select.context_prepare");
    serde_json::from_str(line.strip_prefix("context-scope: ").expect("prefix"))
        .expect("context-scope JSON")
}

fn parse_export_names(stdout: &str) -> BTreeSet<String> {
    export_records(stdout).next_back().expect("export record")
}

fn export_records(stdout: &str) -> impl DoubleEndedIterator<Item = BTreeSet<String>> + '_ {
    stdout
        .lines()
        .filter_map(|line| line.strip_prefix("export: "))
        .map(|record| {
            let json: serde_json::Value = serde_json::from_str(record).expect("export JSON");
            json["entries"]
                .as_array()
                .expect("entries")
                .iter()
                .map(|entry| entry["name"].as_str().expect("entry name").to_owned())
                .collect()
        })
}

fn index_of(order: &[&str], name: &str) -> usize {
    order
        .iter()
        .position(|candidate| *candidate == name)
        .expect("fixture row must exist")
}

/// Visible order of this fixture under quickthorn's default local listing (files,
/// name-asc). Expected names come from the files we wrote, not the brief.
/// The temp directory is not a root, so the parent entry is index 0.
fn fixture_order() -> [&'static str; 5] {
    ["..", "alpha.txt", "bravo.txt", "charlie.log", "echo.txt"]
}

#[test]
fn context_menu_keeps_marks_through_copy_and_release() {
    let source = sample_dir();
    let destination = tempfile::tempdir().expect("destination pane dir");
    let stores = tempfile::tempdir().expect("session store dir");
    let right_path = quickthorn_vfs::VPath::from_os_path(
        &destination
            .path()
            .canonicalize()
            .expect("canonical destination"),
    )
    .expect("destination VPath");
    let right_json = serde_json::to_string(&right_path.display()).expect("destination JSON");
    let order = fixture_order();
    let alpha = index_of(&order, "alpha.txt");
    let charlie = index_of(&order, "charlie.log");
    let echo = index_of(&order, "echo.txt");
    let marked = names([order[alpha], order[charlie]]);
    let pointed = names([order[echo]]);

    let mut child = start_workspace(source.path(), stores.path());
    let mut input = child.stdin.take().expect("stdin piped");
    let mut output = BufReader::new(child.stdout.take().expect("stdout piped"));
    writeln!(
        input,
        "exec panel.switch\n\
         navigate {right_json}\n\
         exec panel.switch\n\
         exec select.toggle_at {{\"index\":{alpha}}}\n\
         exec select.toggle_at {{\"index\":{charlie}}}\n\
         exec select.context_prepare {{\"index\":{echo}}}"
    )
    .expect("prepare a scope through stdin");
    let Some(scope_line) = output
        .by_ref()
        .lines()
        .map(|line| line.expect("read workspace output"))
        .find(|line| line.starts_with("context-scope: "))
    else {
        let result = child.wait_with_output().expect("workspace exits");
        panic!(
            "workspace exited ({}) before returning a scope; stderr:\n{}",
            result.status,
            String::from_utf8_lossy(&result.stderr)
        );
    };
    let scope = parse_context_scope(&scope_line);
    let token = scope["token"].as_u64().expect("scope token");
    // `exec` waits for the copy job before running the next directive.
    writeln!(
        input,
        "query export left\n\
         exec file.copy\n\
         query selection left\n\
         exec select.context_release {{\"token\":{token}}}\n\
         query export left"
    )
    .expect("copy and release through stdin");
    drop(input);
    let mut stdout = String::new();
    output
        .read_to_string(&mut stdout)
        .expect("read workspace output");
    let result = child.wait_with_output().expect("workspace exits");
    assert!(
        result.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&result.stderr)
    );

    let landed = names(
        fs::read_dir(destination.path())
            .expect("read destination")
            .map(|entry| {
                entry
                    .expect("destination entry")
                    .file_name()
                    .into_string()
                    .expect("fixture name")
            }),
    );
    assert_eq!(landed, pointed, "Copy lands only the pointed file");
    assert_eq!(parse_selection(&stdout), marked);
    assert_eq!(
        export_records(&stdout).collect::<Vec<_>>(),
        [pointed, marked]
    );
}

#[test]
fn exec_prepare_on_a_marked_row_keeps_the_batch() {
    let dir = sample_dir();
    let order = fixture_order();
    let marked = names(["alpha.txt", "charlie.log"]);
    let charlie = index_of(&order, "charlie.log");
    let alpha = index_of(&order, "alpha.txt");
    let script = format!(
        "exec select.toggle_at {{\"index\":{alpha}}}\n\
         exec select.toggle_at {{\"index\":{charlie}}}\n\
         exec select.context_prepare {{\"index\":{charlie}}}\n\
         query selection left\n\
         query export left\n"
    );
    let output = run_workspace_script(dir.path(), &script);
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let scope = parse_context_scope(&stdout);
    let selected = parse_selection(&stdout);
    assert_eq!(selected, marked);
    assert_eq!(
        scope["count"].as_u64().expect("count"),
        selected.len() as u64
    );
    assert_eq!(scope["name"].as_str(), Some("charlie.log"));
    assert!(scope["token"].as_u64().is_some());
    assert_eq!(parse_export_names(&stdout), marked);
}

#[test]
fn exec_prepare_on_an_unmarked_row_keeps_hidden_marks() {
    let dir = sample_dir();
    let order = fixture_order();
    let alpha = index_of(&order, "alpha.txt");
    let charlie = index_of(&order, "charlie.log");
    // A quick filter keeps the pinned parent entry at index 0.
    let filtered = ["..", "alpha.txt", "bravo.txt", "echo.txt"];
    let echo = index_of(&filtered, "echo.txt");
    let script = format!(
        "exec select.toggle_at {{\"index\":{alpha}}}\n\
         exec select.toggle_at {{\"index\":{charlie}}}\n\
         exec nav.quick_filter {{\"pattern\":\"*.txt\"}}\n\
         exec select.context_prepare {{\"index\":{echo}}}\n\
         query selection left\n\
         query export left\n\
         exec nav.quick_filter {{\"pattern\":\"\"}}\n\
         query selection left\n"
    );
    let output = run_workspace_script(dir.path(), &script);
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let only_echo = names([filtered[echo]]);
    let scope = parse_context_scope(&stdout);
    assert_eq!(
        selection_records(&stdout).collect::<Vec<_>>(),
        [names([order[alpha]]), names([order[alpha], order[charlie]])]
    );
    assert_eq!(
        scope["count"].as_u64().expect("count"),
        only_echo.len() as u64
    );
    assert_eq!(scope["name"].as_str(), Some(filtered[echo]));
    assert_eq!(parse_export_names(&stdout), only_echo);
}

/// A dismissed menu releases its row target and leaves the marks alone.
/// The script releases token 1, which a fresh workspace returns for its first scope.
#[test]
fn exec_release_ends_the_row_target_and_keeps_the_marks() {
    let dir = sample_dir();
    let order = fixture_order();
    let alpha = index_of(&order, "alpha.txt");
    let charlie = index_of(&order, "charlie.log");
    let echo = index_of(&order, "echo.txt");
    let script = format!(
        "exec select.toggle_at {{\"index\":{alpha}}}\n\
         exec select.toggle_at {{\"index\":{charlie}}}\n\
         exec select.context_prepare {{\"index\":{echo}}}\n\
         query export left\n\
         query selection left\n\
         exec select.context_release {{\"token\":1}}\n\
         query export left\n\
         query selection left\n"
    );
    let output = run_workspace_script(dir.path(), &script);
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(parse_context_scope(&stdout)["token"].as_u64(), Some(1));
    let marked = names([order[alpha], order[charlie]]);
    assert_eq!(
        selection_records(&stdout).collect::<Vec<_>>(),
        [marked.clone(), marked.clone()]
    );
    assert_eq!(
        export_records(&stdout).collect::<Vec<_>>(),
        [names([order[echo]]), marked]
    );
}

#[test]
fn keyboard_prepare_on_the_parent_uses_the_marks() {
    let dir = sample_dir();
    let order = fixture_order();
    let alpha = index_of(&order, "alpha.txt");
    let charlie = index_of(&order, "charlie.log");
    let parent = index_of(&order, "..");
    let script = format!(
        "exec select.toggle_at {{\"index\":{alpha}}}\n\
         exec select.toggle_at {{\"index\":{charlie}}}\n\
         exec cursor.to {{\"index\":{parent}}}\n\
         exec select.context_prepare\n\
         query selection left\n\
         query export left\n"
    );
    let output = run_workspace_script(dir.path(), &script);
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let scope = parse_context_scope(&stdout);
    let marked = names([order[alpha], order[charlie]]);
    assert_eq!(scope["parent_only"].as_bool(), Some(false));
    assert_eq!(scope["name"].as_str(), Some(order[parent]));
    assert_eq!(scope["count"].as_u64(), Some(marked.len() as u64));
    assert_eq!(parse_selection(&stdout), marked);
    assert_eq!(parse_export_names(&stdout), marked);
}
