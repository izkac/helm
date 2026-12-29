//! Integration coverage for `select.toggle_size` through `quickthorn-cli workspace`
//! (Phase 6f / tasks 3.1–3.2): cursor on a nested local folder, exec the
//! command, then assert `query window` reports the recursive byte total —
//! derived from the fixture file lengths, never a magic number.
//!
//! Cancel-on-navigate remains covered by quickthorn-core unit tests
//! (`cargo test -p quickthorn-core -- toggle_size`); this file does not re-prove
//! cancellation.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

/// Local tree: one nested directory with known file payloads (plus a sibling
/// file so the root listing is not a single-row coincidence).
struct SizeFixture {
    dir: tempfile::TempDir,
    nested_name: &'static str,
    /// Sum of every regular-file byte length under `nested/` (recursive).
    expected_nested_size: u64,
}

fn size_fixture() -> SizeFixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let nested_name = "nested";
    let nested = dir.path().join(nested_name);
    fs::create_dir(&nested).expect("create nested");

    // Distinct lengths so a wrong walk (e.g. only top-level files) cannot
    // accidentally equal the full recursive total.
    let top_payload = vec![0u8; 100];
    let deep_payload = vec![0u8; 50];
    let top_len = top_payload.len() as u64;
    let deep_len = deep_payload.len() as u64;

    fs::write(nested.join("a.bin"), &top_payload).expect("write a.bin");
    let deep = nested.join("deep");
    fs::create_dir(&deep).expect("create deep");
    fs::write(deep.join("b.bin"), &deep_payload).expect("write b.bin");

    // Sibling at root — not part of the nested total.
    fs::write(dir.path().join("sibling.txt"), vec![0u8; 7]).expect("write sibling");

    SizeFixture {
        dir,
        nested_name,
        expected_nested_size: top_len + deep_len,
    }
}

fn run_workspace_script(root: &Path, script: &str) -> Output {
    // Unique non-existent store path per spawn so a later process on the same
    // --root does not restore tabs from an earlier flush, and so we take the
    // missing-file → --root open path (not open_from_session on an empty file).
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

/// Parse `query window` lines as `(name, size)`. Size is the field before the
/// next tab, so the parent row `..\t0\tparent` parses and content rows stay
/// `name\tsize`.
fn window_entries(stdout: &str) -> Vec<(String, u64)> {
    stdout
        .lines()
        .filter(|line| line.contains('\t'))
        .map(|line| {
            let mut fields = line.split('\t');
            let name = fields
                .next()
                .expect("query window line must start with a name")
                .to_owned();
            let size = fields
                .next()
                .unwrap_or_else(|| panic!("query window line must carry a size field: {line:?}"));
            (
                name,
                size.parse::<u64>()
                    .unwrap_or_else(|_| panic!("size must be u64 in line {line:?}")),
            )
        })
        .collect()
}

/// quickthorn-cli-ls spec: workspace loop lands directory size in query window.
#[test]
fn toggle_size_lands_computed_size_in_query_window() {
    let fix = size_fixture();
    let output = run_workspace_script(
        fix.dir.path(),
        // Parent entry is view index 0; dirs sort first among content, so
        // `nested` is index 1.
        "exec cursor.to {\"index\":1}\n\
         exec select.toggle_size\n\
         query window left\n",
    );
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let entries = window_entries(&String::from_utf8_lossy(&output.stdout));
    let nested = entries
        .iter()
        .find(|(name, _)| name == fix.nested_name)
        .unwrap_or_else(|| panic!("window must list `{}`, got {entries:?}", fix.nested_name));

    assert_eq!(
        nested.1, fix.expected_nested_size,
        "select.toggle_size must land the recursive fixture total \
         (sum of nested file lengths) on the directory row; got {entries:?}"
    );

    // Discriminator: sibling file size is its own length, not the nested total.
    let sibling = entries
        .iter()
        .find(|(name, _)| name == "sibling.txt")
        .expect("sibling.txt must appear in the window");
    assert_ne!(
        sibling.1, fix.expected_nested_size,
        "sibling size must differ from the nested total so a swapped-row bug fails"
    );
}
