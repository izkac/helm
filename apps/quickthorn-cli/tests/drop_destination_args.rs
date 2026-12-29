//! `file.copy` / `file.move` accept a captured drop destination through
//! `quickthorn-cli workspace exec` (`pane-mouse-actions` 1.4).
//!
//! Core rules live in `crates/quickthorn-core/tests/drop_destination.rs`. This file
//! only proves the argument shape reaches core through the CLI's `exec`
//! directive against a real directory: a current child row lands the file
//! inside that child, and a destination captured before the pane re-listed is
//! refused with nothing written. The session is driven interactively in one
//! process, because a row identity is only valid for the listing that
//! produced it.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{json, Value};

struct Session {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    _stores: tempfile::TempDir,
}

impl Session {
    fn start(root: &Path) -> Self {
        let stores = tempfile::tempdir().unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
            .arg("workspace")
            .arg("--root")
            .arg(root)
            .arg("--session-store")
            .arg(stores.path().join("session.toml"))
            .arg("--connections-store")
            .arg(stores.path().join("connections.toml"))
            .arg("--settings-store")
            .arg(stores.path().join("settings.toml"))
            .arg("--hotlist-store")
            .arg(stores.path().join("hotlist.toml"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            input,
            output,
            _stores: stores,
        }
    }

    fn send(&mut self, line: &str) {
        writeln!(self.input, "{line}").unwrap();
        self.input.flush().unwrap();
    }

    fn query(&mut self, query: Value) -> Value {
        self.send(&format!("query-api {query}"));
        loop {
            let mut line = String::new();
            assert_ne!(
                self.output.read_line(&mut line).unwrap(),
                0,
                "quickthorn-cli ended early"
            );
            if let Some(json) = line.strip_prefix("result: ") {
                return serde_json::from_str(json).unwrap();
            }
        }
    }

    /// The destination a drop over the right pane's row `name` captures.
    fn right_row(&mut self, name: &str) -> Value {
        let workspace = self.query(json!({ "Workspace": null }));
        let right = &workspace["Workspace"]["right"];
        let tab = right["active_tab"].as_u64().unwrap();
        let path = right["tabs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["tab"].as_u64() == Some(tab))
            .unwrap()["path"]
            .clone();
        let window = self.query(json!({ "ListWindow": { "tab": tab, "offset": 0, "len": 256 } }))
            ["Window"]
            .clone();
        let rows = window["rows"].as_array().unwrap();
        let index = rows
            .iter()
            .position(|row| row["name"] == name)
            .unwrap_or_else(|| panic!("{name} must be in view: {rows:?}"));
        json!({
            "pane": "right",
            "tab": tab,
            "path": path,
            "source_id": window["source_id"],
            "row": {
                "index": index,
                "generation": window["generation"],
                "entry_token": rows[index]["entry_token"],
            },
        })
    }

    /// Cursor onto the left pane's row `name`.
    fn focus_left(&mut self, name: &str) {
        let workspace = self.query(json!({ "Workspace": null }));
        let tab = workspace["Workspace"]["left"]["active_tab"]
            .as_u64()
            .unwrap();
        let window = self.query(json!({ "ListWindow": { "tab": tab, "offset": 0, "len": 256 } }))
            ["Window"]
            .clone();
        let index = window["rows"]
            .as_array()
            .unwrap()
            .iter()
            .position(|row| row["name"] == name)
            .unwrap();
        self.send(&format!("exec cursor.to {}", json!({ "index": index })));
    }

    /// Close stdin and collect the exit status and stderr.
    fn finish(mut self) -> (bool, String) {
        drop(self.input);
        let mut rest = String::new();
        self.output.read_to_string(&mut rest).unwrap();
        let mut stderr = String::new();
        self.child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut stderr)
            .unwrap();
        (self.child.wait().unwrap().success(), stderr)
    }
}

fn fixture() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("child")).unwrap();
    fs::write(root.path().join("new.txt"), b"new bytes").unwrap();
    root
}

#[test]
fn exec_file_copy_with_a_child_row_destination_lands_inside_that_child() {
    let root = fixture();
    let mut session = Session::start(root.path());
    session.focus_left("new.txt");
    let destination = session.right_row("child");
    session.send(&format!(
        "exec file.copy {}",
        json!({ "destination": destination })
    ));

    let (ok, stderr) = session.finish();

    assert!(ok, "the captured destination must be accepted: {stderr}");
    assert_eq!(
        fs::read(root.path().join("child/new.txt")).unwrap(),
        b"new bytes"
    );
    assert_eq!(
        fs::read(root.path().join("new.txt")).unwrap(),
        b"new bytes",
        "copy keeps the source"
    );
}

#[test]
fn exec_file_move_with_a_stale_row_destination_refuses_and_writes_nothing() {
    let root = fixture();
    let mut session = Session::start(root.path());
    session.focus_left("new.txt");
    let stale = session.right_row("child");
    // Re-list the right pane: the captured listing identity is superseded.
    session.send("exec panel.switch");
    session.send("exec nav.refresh");
    session.send("exec panel.switch");
    // A fresh capture after the re-list is accepted by the same session, so the
    // refusal below is about staleness and not about the argument shape.
    let fresh = session.right_row("child");
    session.send(&format!(
        "exec file.copy {}",
        json!({ "destination": fresh })
    ));
    session.focus_left("new.txt");
    session.send(&format!(
        "exec file.move {}",
        json!({ "destination": stale })
    ));

    let (ok, stderr) = session.finish();

    assert!(!ok, "a stale destination must refuse");
    assert!(
        stderr.contains("ContextScopeStale") || stderr.contains("CursorGenerationMismatch"),
        "the refusal is the typed stale kind: {stderr}"
    );
    assert_eq!(
        fs::read(root.path().join("child/new.txt")).unwrap(),
        b"new bytes",
        "the fresh copy landed"
    );
    assert!(
        root.path().join("new.txt").exists(),
        "the refused move removed nothing"
    );
}
