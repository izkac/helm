//! Headless product-loop (P2) integration coverage for space usage through
//! `quickthorn-cli workspace` (`openspec/changes/space-usage`, task 5.1).
//!
//! Uses a real temporary directory tree to exercise:
//! - starting a scan (`exec select.calculate_all_dir_sizes`),
//! - waiting for completion (`wait-usage`),
//! - querying the root window with its `usage` decoration (exact totals derived
//!   from fixture file lengths, `subfolders_done` / `subfolders_total` counts,
//!   and basis-point shares),
//! - drilling down into a subfolder (`nav.enter`) and verifying its `done`
//!   child totals without starting another walk,
//! - rescanning in place after a file grows on disk and observing ancestor
//!   totals update,
//! - returning to root (`nav.parent`) and clearing (`exec select.clear_dir_sizes`),
//!   verifying the `usage` decoration is absent afterward.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Output, Stdio};

use serde_json::Value;

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

struct UsageFixture {
    dir: tempfile::TempDir,
    alpha_top_len: u64,
    alpha_deep_len: u64,
    beta_len: u64,
    root_file_len: u64,
}

impl UsageFixture {
    fn alpha_total(&self) -> u64 {
        self.alpha_top_len + self.alpha_deep_len
    }

    fn root_total(&self) -> u64 {
        self.alpha_total() + self.beta_len + self.root_file_len
    }
}

fn usage_fixture() -> UsageFixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let alpha = dir.path().join("alpha");
    let alpha_sub = alpha.join("sub");
    let beta = dir.path().join("beta");
    fs::create_dir_all(&alpha_sub).expect("create alpha/sub");
    fs::create_dir_all(&beta).expect("create beta");

    let alpha_deep = vec![0u8; 300];
    let alpha_top = vec![0u8; 200];
    let beta_bytes = vec![0u8; 400];
    let root_bytes = vec![0u8; 100];

    fs::write(alpha_sub.join("deep.bin"), &alpha_deep).expect("write deep.bin");
    fs::write(alpha.join("top.bin"), &alpha_top).expect("write top.bin");
    fs::write(beta.join("b.bin"), &beta_bytes).expect("write b.bin");
    fs::write(dir.path().join("root_file.bin"), &root_bytes).expect("write root_file.bin");
    crate::folder_news::let_folder_news_pass();

    UsageFixture {
        dir,
        alpha_top_len: alpha_top.len() as u64,
        alpha_deep_len: alpha_deep.len() as u64,
        beta_len: beta_bytes.len() as u64,
        root_file_len: root_bytes.len() as u64,
    }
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
        .expect("write script");
    child
        .wait_with_output()
        .expect("quickthorn-cli workspace must exit")
}

type WindowRow = (String, u64, bool);

/// Extract each `query window` block's `(rows, json_meta)` from stdout.
fn parse_window_blocks(stdout: &str) -> Vec<(Vec<WindowRow>, Value)> {
    let mut blocks = Vec::new();
    let mut current_rows: Vec<(String, u64, bool)> = Vec::new();
    for line in stdout.lines() {
        if let Some(json_str) = line.strip_prefix("window: ") {
            let meta: Value = serde_json::from_str(json_str)
                .unwrap_or_else(|e| panic!("invalid window json `{json_str}`: {e}"));
            blocks.push((std::mem::take(&mut current_rows), meta));
        } else if line.contains('\t') {
            let mut parts = line.split('\t');
            let name = parts.next().unwrap().to_owned();
            let size: u64 = parts
                .next()
                .expect("size column")
                .parse()
                .expect("numeric size");
            let is_parent = parts.next() == Some("parent");
            current_rows.push((name, size, is_parent));
        }
    }
    blocks
}

#[test]
fn dual_pane_usage_keeps_both_layouts_and_totals_until_cleared() {
    let fix = usage_fixture();
    let output = run_workspace_script(
        fix.dir.path(),
        "exec cursor.to {\"index\":1}\nexec nav.enter\nexec view.space_usage\n\
         exec panel.switch\nexec cursor.to {\"index\":2}\nexec nav.enter\nexec view.space_usage\n\
         wait-usage\nquery window left\nquery window right\n\
         exec select.clear_dir_sizes\nquery window left\nquery window right\n",
    );
    assert!(output.status.success());
    let blocks = parse_window_blocks(&String::from_utf8_lossy(&output.stdout));
    assert_eq!(blocks.len(), 4);
    for (index, bytes) in [
        (0, fix.alpha_total()),
        (1, fix.beta_len),
        (2, fix.alpha_total()),
    ] {
        let meta = &blocks[index].1;
        assert_eq!(meta["view_mode"], "space_usage");
        assert_eq!(meta["usage"]["folder"]["bytes"], bytes);
        assert_eq!(meta["usage"]["scan"], "finished");
    }
    assert!(blocks[3].1.get("usage").is_none());
}

#[test]
fn space_usage_cli_drill_down_rescan_and_clear() {
    let fix = usage_fixture();
    let output = run_workspace_script(
        fix.dir.path(),
        "exec select.calculate_all_dir_sizes\n\
         wait-usage\n\
         query window left\n\
         exec cursor.to {\"index\":1}\n\
         exec nav.enter\n\
         query window left\n\
         exec nav.parent\n\
         exec select.clear_dir_sizes\n\
         query window left\n",
    );
    assert!(
        output.status.success(),
        "quickthorn-cli workspace failed.\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    let blocks = parse_window_blocks(&stdout);
    assert_eq!(
        blocks.len(),
        3,
        "expected 3 query window outputs:\n{stdout}"
    );

    // 1. Root window after full scan.
    let (root_rows, root_meta) = &blocks[0];
    let root_usage = root_meta
        .get("usage")
        .expect("root query window must include usage decoration");
    assert_eq!(root_usage["scan"], "finished");
    assert_eq!(root_usage["detail_retained"], true);
    assert_eq!(root_usage["folder"]["state"], "done");
    assert_eq!(root_usage["folder"]["bytes"], fix.root_total());
    assert_eq!(root_usage["subfolders_done"], 2);
    assert_eq!(root_usage["subfolders_total"], 2);
    let root_usage_rows = root_usage["rows"].as_array().expect("usage.rows array");
    assert_eq!(root_usage_rows.len(), root_rows.len());

    let alpha_idx = root_rows
        .iter()
        .position(|(n, _, _)| n == "alpha")
        .expect("alpha row");
    assert_eq!(root_rows[alpha_idx].1, fix.alpha_total());
    assert_eq!(root_usage_rows[alpha_idx]["state"], "done");
    assert_eq!(root_usage_rows[alpha_idx]["bytes"], fix.alpha_total());
    assert_eq!(root_usage_rows[alpha_idx]["share_bps"], 5000);

    let beta_idx = root_rows
        .iter()
        .position(|(n, _, _)| n == "beta")
        .expect("beta row");
    assert_eq!(root_rows[beta_idx].1, fix.beta_len);
    assert_eq!(root_usage_rows[beta_idx]["share_bps"], 4000);

    let file_idx = root_rows
        .iter()
        .position(|(n, _, _)| n == "root_file.bin")
        .expect("root_file.bin");
    assert_eq!(root_usage_rows[file_idx]["share_bps"], 1000);

    // 2. Drilled-down subfolder (`alpha`) reuses retained totals with 1-of-1 subfolder count.
    let (alpha_rows, alpha_meta) = &blocks[1];
    let alpha_usage = alpha_meta
        .get("usage")
        .expect("drilled-down subfolder window must include usage decoration");
    assert_eq!(alpha_usage["folder"]["state"], "done");
    assert_eq!(alpha_usage["folder"]["bytes"], fix.alpha_total());
    assert_eq!(alpha_usage["subfolders_done"], 1);
    assert_eq!(alpha_usage["subfolders_total"], 1);
    let alpha_usage_rows = alpha_usage["rows"].as_array().expect("usage.rows array");
    assert_eq!(alpha_usage_rows.len(), alpha_rows.len());
    let parent_idx = alpha_rows
        .iter()
        .position(|(_, _, is_parent)| *is_parent)
        .expect("parent row");
    assert!(
        alpha_usage_rows[parent_idx].is_null(),
        "parent '..' row must have null usage entry"
    );
    let sub_idx = alpha_rows
        .iter()
        .position(|(n, _, _)| n == "sub")
        .expect("sub row");
    assert_eq!(alpha_rows[sub_idx].1, fix.alpha_deep_len);
    assert_eq!(alpha_usage_rows[sub_idx]["state"], "done");
    assert_eq!(alpha_usage_rows[sub_idx]["bytes"], fix.alpha_deep_len);
    assert_eq!(alpha_usage_rows[sub_idx]["share_bps"], 6000);

    // 3. After clearing, usage decoration is absent.
    let (_cleared_rows, cleared_meta) = &blocks[2];
    assert!(
        cleared_meta.get("usage").is_none(),
        "usage decoration must be absent after select.clear_dir_sizes, got {cleared_meta}"
    );
}

#[test]
fn space_usage_cli_in_place_rescan_updates_ancestor_totals() {
    let fix = usage_fixture();
    let session_dir = tempfile::tempdir().expect("session store dir");
    let session_path = session_dir.path().join("session.toml");
    let mut child = quickthorn_cli()
        .arg("workspace")
        .arg("--root")
        .arg(fix.dir.path())
        .arg("--session-store")
        .arg(&session_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn quickthorn-cli workspace");

    let mut stdin = child.stdin.take().expect("stdin");
    let stdout = child.stdout.take().expect("stdout");
    let mut reader = BufReader::new(stdout);

    let read_next_window = |reader: &mut BufReader<_>| -> Value {
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line).expect("read stdout");
            assert!(n > 0, "unexpected EOF waiting for window JSON");
            if let Some(json_str) = line.trim().strip_prefix("window: ") {
                return serde_json::from_str(json_str).expect("valid window JSON");
            }
        }
    };

    // Start scan at root, wait, enter `alpha`, query initial `alpha` total.
    writeln!(stdin, "exec select.calculate_all_dir_sizes").unwrap();
    writeln!(stdin, "wait-usage").unwrap();
    writeln!(stdin, "exec cursor.to {{\"index\":1}}").unwrap();
    writeln!(stdin, "exec nav.enter").unwrap();
    writeln!(stdin, "query window left").unwrap();
    stdin.flush().unwrap();

    let before_alpha = read_next_window(&mut reader);
    assert_eq!(before_alpha["usage"]["folder"]["bytes"], fix.alpha_total());

    // Grow `alpha/sub/deep.bin` by 100 bytes on disk, rescan in place from `alpha`,
    // then go back to root and assert root grew by exactly 100 bytes.
    let grown = vec![0u8; (fix.alpha_deep_len + 100) as usize];
    fs::write(
        fix.dir.path().join("alpha").join("sub").join("deep.bin"),
        &grown,
    )
    .expect("grow deep.bin");

    writeln!(stdin, "exec select.calculate_all_dir_sizes").unwrap();
    writeln!(stdin, "wait-usage").unwrap();
    writeln!(stdin, "exec nav.parent").unwrap();
    writeln!(stdin, "query window left").unwrap();
    writeln!(stdin, "quit").unwrap();
    stdin.flush().unwrap();

    let after_root = read_next_window(&mut reader);
    assert_eq!(
        after_root["usage"]["folder"]["bytes"],
        fix.root_total() + 100,
        "in-place rescan of alpha must grow root total by exactly 100 bytes"
    );

    let status = child.wait().expect("wait child");
    assert!(status.success(), "quickthorn-cli workspace must exit 0");
}
