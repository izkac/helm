//! `pane-mouse-actions` 3.1: product-loop proof of captured nested
//! destinations through `quickthorn-cli`/queued operations against a real
//! directory tree.
//!
//! `apps/quickthorn-cli/tests/drop_destination_args.rs` already proves the
//! argument shape for one child-row copy and one stale refusal; it built the
//! captured destination by hand from `Workspace` + `ListWindow` queries. This
//! file extends coverage (several files, two-level nesting, `ImportFiles`,
//! file-row/background parity, a replaced child, and no-args F5/F6) and, per
//! the group-1 reviewer note, proves the `query destination <pane>
//! [<row-name>]` directive itself: before this change it could only capture
//! a pane's background folder (`source_id`/`row` always `null`), so a script
//! had no way to name a row's captured destination except reimplementing the
//! `Workspace`+`ListWindow` hand-assembly `right_row()` used privately.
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

    fn read_prefixed(&mut self, prefix: &str) -> Value {
        loop {
            let mut line = String::new();
            assert_ne!(
                self.output.read_line(&mut line).unwrap(),
                0,
                "quickthorn-cli ended early waiting for `{prefix}`"
            );
            if let Some(json) = line.strip_prefix(prefix) {
                return serde_json::from_str(json).unwrap();
            }
        }
    }

    fn query(&mut self, query: Value) -> Value {
        self.send(&format!("query-api {query}"));
        self.read_prefixed("result: ")
    }

    /// `query destination <pane>[ <row-name>]` — the directive under test.
    fn destination(&mut self, pane: &str, row: Option<&str>) -> Value {
        match row {
            Some(name) => self.send(&format!("query destination {pane} {name}")),
            None => self.send(&format!("query destination {pane}")),
        }
        self.read_prefixed("destination: ")
    }

    fn window(&mut self, pane: &str) -> Value {
        let workspace = self.query(json!({ "Workspace": null }));
        let tab = workspace["Workspace"][pane]["active_tab"].as_u64().unwrap();
        self.query(json!({ "ListWindow": { "tab": tab, "offset": 0, "len": 256 } }))["Window"]
            .clone()
    }

    /// Navigate `pane` (not necessarily active) to `path`, restoring
    /// whichever pane was active before the call. `navigate` always acts on
    /// the currently active pane, so a `right`-pane navigation switches over
    /// and back; `left` is assumed active on entry (true right after
    /// `Session::start`, and preserved by every helper here).
    fn navigate(&mut self, pane: &str, path: &Path) {
        let switch = pane == "right";
        if switch {
            self.send("exec panel.switch");
        }
        self.send(&format!(
            "navigate {}",
            json!(quickthorn_vfs::VPath::from_os_path(path)
                .unwrap()
                .to_string())
        ));
        if switch {
            self.send("exec panel.switch");
        }
    }

    /// Toggle-mark `names` in `pane` by current view index, restoring the
    /// active pane afterward (same convention as [`Session::navigate`]).
    fn mark(&mut self, pane: &str, names: &[&str]) {
        let window = self.window(pane);
        let rows = window["rows"].as_array().unwrap();
        let switch = pane == "right";
        if switch {
            self.send("exec panel.switch");
        }
        for name in names {
            let index = rows
                .iter()
                .position(|row| row["name"] == *name)
                .unwrap_or_else(|| panic!("{name} must be in {pane}'s view: {rows:?}"));
            self.send(&format!(
                "exec select.toggle_at {}",
                json!({ "index": index })
            ));
        }
        if switch {
            self.send("exec panel.switch");
        }
    }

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

fn write_files(dir: &Path, names: &[&str]) -> Vec<(String, Vec<u8>)> {
    fs::create_dir_all(dir).unwrap();
    names
        .iter()
        .map(|name| {
            let bytes = format!("bytes-of-{name}-{}", name.len() * 17).into_bytes();
            fs::write(dir.join(name), &bytes).unwrap();
            (name.to_string(), bytes)
        })
        .collect()
}

/// The `query destination` extension itself: naming a row must capture its
/// `source_id`/`row` identity, not just the pane folder. Before task 3.1 this
/// directive only ever printed `source_id: null, row: null`.
#[test]
fn query_destination_names_a_row_and_captures_its_identity() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("child")).unwrap();
    let mut session = Session::start(root.path());
    let background = session.destination("right", None);
    let row_destination = session.destination("right", Some("child"));

    let (ok, stderr) = session.finish();
    assert!(ok, "{stderr}");

    assert_eq!(
        background["source_id"],
        Value::Null,
        "no row name: no source_id"
    );
    assert_eq!(
        background["row"],
        Value::Null,
        "no row name: no row identity"
    );
    assert_ne!(
        row_destination["source_id"],
        Value::Null,
        "naming a row must capture the listing's source_id"
    );
    assert_eq!(
        row_destination["row"]["index"].as_u64(),
        Some(1),
        "child is the only content row, after the parent entry"
    );
    assert!(
        row_destination["row"]["generation"].is_u64(),
        "captured row carries the listing generation"
    );
}

#[test]
fn file_copy_of_several_marked_files_lands_byte_identical_in_the_captured_child() {
    let root = tempfile::tempdir().unwrap();
    let src = root.path().join("src");
    let files = write_files(&src, &["a.txt", "b.txt", "c.txt"]);
    let dst = root.path().join("dst");
    fs::create_dir(&dst).unwrap();
    fs::create_dir(dst.join("child")).unwrap();

    let mut session = Session::start(&src);
    session.navigate("right", &dst);
    session.mark("left", &["a.txt", "b.txt"]);
    let destination = session.destination("right", Some("child"));
    session.send(&format!(
        "exec file.copy {}",
        json!({ "destination": destination })
    ));

    let (ok, stderr) = session.finish();
    assert!(ok, "{stderr}");

    for (name, bytes) in &files[..2] {
        assert_eq!(
            &fs::read(dst.join("child").join(name)).unwrap(),
            bytes,
            "{name} must land byte-identical in the captured child"
        );
        assert_eq!(
            &fs::read(src.join(name)).unwrap(),
            bytes,
            "copy keeps {name}'s source"
        );
    }
    assert!(
        !dst.join(&files[0].0).exists(),
        "copy must write nothing directly in the pane folder"
    );
    assert!(
        !dst.join(&files[1].0).exists(),
        "copy must write nothing directly in the pane folder"
    );
    assert!(
        !dst.join("child").join(&files[2].0).exists(),
        "the unmarked file must not move"
    );
}

#[test]
fn file_move_into_a_captured_child_removes_sources_and_matches_bytes() {
    let root = tempfile::tempdir().unwrap();
    let src = root.path().join("src");
    let files = write_files(&src, &["m1.txt", "m2.txt"]);
    let dst = root.path().join("dst");
    fs::create_dir(&dst).unwrap();
    fs::create_dir(dst.join("child")).unwrap();

    let mut session = Session::start(&src);
    session.navigate("right", &dst);
    session.mark("left", &["m1.txt", "m2.txt"]);
    let destination = session.destination("right", Some("child"));
    session.send(&format!(
        "exec file.move {}",
        json!({ "destination": destination })
    ));

    let (ok, stderr) = session.finish();
    assert!(ok, "{stderr}");

    for (name, bytes) in &files {
        assert_eq!(&fs::read(dst.join("child").join(name)).unwrap(), bytes);
        assert!(
            !src.join(name).exists(),
            "move must remove the source {name}"
        );
    }
}

#[test]
fn two_level_nesting_lands_inside_child_grandchild() {
    let root = tempfile::tempdir().unwrap();
    let src = root.path().join("src");
    let files = write_files(&src, &["deep.txt"]);
    let dst = root.path().join("dst");
    let child = dst.join("child");
    let grandchild = child.join("grandchild");
    fs::create_dir_all(&grandchild).unwrap();

    let mut session = Session::start(&src);
    session.navigate("right", &dst);
    // Navigate the destination pane into `child`, then capture `grandchild`.
    session.navigate("right", &child);
    session.mark("left", &["deep.txt"]);
    let destination = session.destination("right", Some("grandchild"));
    session.send(&format!(
        "exec file.copy {}",
        json!({ "destination": destination })
    ));

    let (ok, stderr) = session.finish();
    assert!(ok, "{stderr}");

    let (name, bytes) = &files[0];
    assert_eq!(&fs::read(grandchild.join(name)).unwrap(), bytes);
    assert!(
        !child.join(name).exists(),
        "must not land in child directly"
    );
    assert!(!dst.join(name).exists(), "must not land in the pane root");
}

#[test]
fn import_files_command_with_a_row_identity_destination_lands_inside_the_child() {
    let root = tempfile::tempdir().unwrap();
    let src = root.path().join("src");
    let files = write_files(&src, &["import-me.txt"]);
    let dst = root.path().join("dst");
    fs::create_dir(&dst).unwrap();
    fs::create_dir(dst.join("child")).unwrap();

    let mut session = Session::start(&src);
    session.navigate("right", &dst);
    let destination = session.destination("right", Some("child"));
    let source_path = src.join("import-me.txt");
    let command = json!({"ImportFiles": {
        "destination": destination,
        "sources": [source_path],
        "intent": "Copy",
        "conflict": "Fail",
        "error": "Stop",
    }});
    session.send(&format!("command {command}"));

    let (ok, stderr) = session.finish();
    assert!(ok, "{stderr}");

    let (name, bytes) = &files[0];
    assert_eq!(&fs::read(dst.join("child").join(name)).unwrap(), bytes);
    assert!(source_path.exists(), "Copy intent keeps the source");
}

#[test]
fn a_file_row_and_a_background_destination_both_land_in_the_pane_folder() {
    let root = tempfile::tempdir().unwrap();
    let src = root.path().join("src");
    let files = write_files(&src, &["onto-file-row.txt", "onto-background.txt"]);
    let dst = root.path().join("dst");
    // An ordinary file already present in the destination pane's folder —
    // its row is the destination capture target for the "onto a file row"
    // case, which must still resolve to the pane folder.
    write_files(&dst, &["ordinary.txt"]);

    let mut session = Session::start(&src);
    session.navigate("right", &dst);

    session.mark("left", &["onto-file-row.txt"]);
    let file_row_destination = session.destination("right", Some("ordinary.txt"));
    session.send(&format!(
        "exec file.copy {}",
        json!({ "destination": file_row_destination })
    ));
    session.send("exec select.clear");

    session.mark("left", &["onto-background.txt"]);
    let background_destination = session.destination("right", None);
    session.send(&format!(
        "exec file.copy {}",
        json!({ "destination": background_destination })
    ));

    let (ok, stderr) = session.finish();
    assert!(ok, "{stderr}");

    for (name, bytes) in &files {
        assert_eq!(
            &fs::read(dst.join(name)).unwrap(),
            bytes,
            "{name} must land directly in the pane folder, not \"inside\" the file row"
        );
    }
}

#[test]
fn a_replaced_child_refuses_and_writes_nothing_anywhere() {
    let root = tempfile::tempdir().unwrap();
    let src = root.path().join("src");
    let files = write_files(&src, &["would-be-lost.txt"]);
    let dst = root.path().join("dst");
    fs::create_dir(&dst).unwrap();
    fs::create_dir(dst.join("child")).unwrap();

    let mut session = Session::start(&src);
    session.navigate("right", &dst);
    let stale = session.destination("right", Some("child"));

    // Replace the captured child directory with a file of the same name,
    // then force the right pane to re-list so the capture goes stale.
    fs::remove_dir(dst.join("child")).unwrap();
    fs::write(dst.join("child"), b"now a file, not the captured directory").unwrap();
    session.send("exec panel.switch");
    session.send("exec nav.refresh");
    session.send("exec panel.switch");

    session.mark("left", &["would-be-lost.txt"]);
    session.send(&format!(
        "exec file.copy {}",
        json!({ "destination": stale })
    ));

    let (ok, stderr) = session.finish();
    assert!(!ok, "a replaced child must refuse");
    assert!(
        stderr.contains("ContextScopeStale") || stderr.contains("CursorGenerationMismatch"),
        "the refusal is the typed stale kind: {stderr}"
    );
    let (name, bytes) = &files[0];
    assert_eq!(
        &fs::read(src.join(name)).unwrap(),
        bytes,
        "refused copy leaves the source untouched"
    );
    assert!(
        !dst.join(name).exists(),
        "refused copy writes nothing in the pane folder"
    );
    assert_eq!(
        fs::read(dst.join("child")).unwrap(),
        b"now a file, not the captured directory",
        "refused copy writes nothing into the replaced path either"
    );
}

#[test]
fn file_copy_with_no_args_still_targets_the_other_pane() {
    let root = tempfile::tempdir().unwrap();
    let src = root.path().join("src");
    let files = write_files(&src, &["f5-f6.txt"]);
    let dst = root.path().join("dst");
    fs::create_dir(&dst).unwrap();

    let mut session = Session::start(&src);
    session.navigate("right", &dst);
    session.mark("left", &["f5-f6.txt"]);
    session.send("exec file.copy");

    let (ok, stderr) = session.finish();
    assert!(ok, "{stderr}");

    let (name, bytes) = &files[0];
    assert_eq!(
        &fs::read(dst.join(name)).unwrap(),
        bytes,
        "no-args file.copy targets the other pane"
    );
    assert_eq!(
        &fs::read(src.join(name)).unwrap(),
        bytes,
        "copy keeps the source"
    );
}
