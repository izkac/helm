//! Product-loop coverage for the bounded selection-summary query.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

fn sample_dir() -> (tempfile::TempDir, u64, u64) {
    let dir = tempfile::tempdir().expect("tempdir");
    let alpha = vec![0u8; 900];
    let beta = vec![0u8; 10];
    let gamma = vec![0u8; 400];
    fs::write(dir.path().join("alpha.txt"), &alpha).expect("write alpha.txt");
    fs::write(dir.path().join("beta.txt"), &beta).expect("write beta.txt");
    fs::write(dir.path().join("gamma.log"), &gamma).expect("write gamma.log");
    fs::create_dir(dir.path().join("sub")).expect("create sub");
    fs::write(dir.path().join("sub").join("inner.txt"), vec![0u8; 5]).expect("write inner.txt");
    let known_bytes = (alpha.len() + beta.len() + gamma.len()) as u64;
    let file_count = 3_u64;
    (dir, known_bytes, file_count)
}

fn run_workspace_script(root: &Path, script: &str) -> Output {
    let session_dir = tempfile::tempdir().expect("session store dir");
    let session_path = session_dir.path().join("session.toml");
    let mut child = quickthorn_cli()
        .arg("workspace")
        .arg("--root")
        .arg(root)
        .arg("--session-store")
        .arg(&session_path)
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

#[test]
fn selection_summary_directive_returns_aggregates_not_names() {
    let (dir, known_file_bytes, file_count) = sample_dir();
    let expected_selected = file_count + 1;
    let output = run_workspace_script(
        dir.path(),
        "exec select.all\nquery selection-summary left\n",
    );
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let line = stdout
        .lines()
        .find(|line| line.starts_with("selection-summary: "))
        .expect("selection-summary record");
    let json: serde_json::Value =
        serde_json::from_str(line.strip_prefix("selection-summary: ").expect("prefix"))
            .expect("selection-summary JSON");
    assert_eq!(json["selected_count"], expected_selected);
    assert_eq!(json["hidden_selected_count"], 0);
    assert_eq!(json["known_bytes"], known_file_bytes);
    assert_eq!(json["unknown_size_count"], 1);
    assert!(json.get("ids").is_none());
    assert!(json.get("names").is_none());
    assert!(json.get("rows").is_none());
    assert!(
        !stdout.contains("alpha.txt"),
        "bounded summary must not dump selected names, got:\n{stdout}"
    );
}

#[test]
fn query_api_selection_summary_is_bounded() {
    let (dir, known_file_bytes, file_count) = sample_dir();
    let expected_selected = file_count + 1;
    let output = run_workspace_script(
        dir.path(),
        "exec select.all\nquery-api {\"SelectionSummary\":{\"tab\":0}}\n",
    );
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let line = stdout
        .lines()
        .find(|line| line.starts_with("result: "))
        .expect("query-api result");
    let json: serde_json::Value =
        serde_json::from_str(line.strip_prefix("result: ").expect("prefix")).expect("result JSON");
    let payload = json
        .get("SelectionSummary")
        .expect("SelectionSummary result");
    assert_eq!(payload["selected_count"], expected_selected);
    assert_eq!(payload["known_bytes"], known_file_bytes);
    assert_eq!(payload["unknown_size_count"], 1);
    assert!(payload.get("ids").is_none());
    assert!(payload.get("names").is_none());
    assert!(
        !stdout.contains("alpha.txt"),
        "query-api summary must not dump names, got:\n{stdout}"
    );
}
