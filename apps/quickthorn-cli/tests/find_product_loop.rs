//! workspace-find-redesign 2.5: the find → feed → close product loop, driven
//! through `quickthorn-cli workspace` against a real temp tree the way a user would.
//!
//! Every assertion reads domain state back through the product's own queries
//! (`query window|selection|cursor|pane-chrome|tab-history|find-status`,
//! `query-api`) and compares it with what the same queries answered before the
//! feed, or with counts derived from the fixture on disk:
//!
//! * closing a tab's results restores the real directory — same path, rows,
//!   cursor entry, selection, filter and sort — without navigating (history
//!   and Back unchanged) and keeps the shared search queryable;
//! * with two fed tabs, closing one leaves the other fed;
//! * a search that ran out of work reads `exhausted`, and a later `find.stop`
//!   does not rewrite that into `stopped` on requery.
//!
//! A deterministic mid-walk stop cannot be produced on real disk from the CLI
//! (no provider gate is reachable from `quickthorn-cli workspace`); that half is
//! proven at the core wire level with a `quickthorn-testkit` hang gate in
//! `crates/quickthorn-core/src/find/outcome_tests.rs`
//! (`find_outcome_stop_remains_distinguishable_after_requery`). The stale
//! session refusal is covered by `tests/find_contracts.rs`.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

/// Subfolder the loop navigates into; the find walks from there.
const WORK: &str = "work";
/// Name fragment the find matches.
const NEEDLE: &str = "needle";
/// Quick filter the loop sets on the directory before feeding it.
const FILTER: &str = "txt";

/// `root/work` holds files of distinct sizes (so a size sort is observable),
/// one file the `txt` filter hides, a direct hit and nested hits;
/// `root/needle-outside.txt` sits outside the walk root and must never be a
/// hit.
fn fixture_tree() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    let work = dir.path().join(WORK);
    fs::create_dir_all(work.join("deep/deeper")).expect("work tree");
    let files: [(&str, usize); 8] = [
        ("alpha.txt", 10),
        ("bravo.txt", 400),
        ("charlie.txt", 200),
        ("echo.log", 300),
        ("needle-one.txt", 100),
        ("deep/needle-two.txt", 5),
        ("deep/other.txt", 7),
        ("deep/deeper/needle-three.md", 3),
    ];
    for (name, size) in files {
        fs::write(work.join(name), vec![b'x'; size]).expect("fixture file");
    }
    fs::write(dir.path().join("needle-outside.txt"), b"x").expect("outside hit");
    dir
}

/// Files under `root` whose name contains [`NEEDLE`], from the disk.
fn expected_hits(root: &Path) -> Vec<PathBuf> {
    let mut hits = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).expect("read fixture dir") {
            let path = entry.expect("fixture entry").path();
            if path.is_dir() {
                stack.push(path);
            } else if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.contains(NEEDLE))
            {
                hits.push(path);
            }
        }
    }
    hits
}

/// An interactive `quickthorn-cli workspace`: every directive's output is flushed,
/// so the test reads an answer before sending the next directive.
struct Session {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    _store: tempfile::TempDir,
}

impl Session {
    fn open(root: &Path) -> Self {
        let store = tempfile::tempdir().expect("session store dir");
        let mut child = quickthorn_cli()
            .arg("workspace")
            .arg("--root")
            .arg(root)
            .arg("--session-store")
            .arg(store.path().join("session.toml"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("quickthorn-cli workspace must spawn");
        let stdin = child.stdin.take();
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        Self {
            child,
            stdin,
            stdout,
            _store: store,
        }
    }

    fn send(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("stdin still open");
        writeln!(stdin, "{line}").expect("write directive");
        stdin.flush().expect("flush directive");
    }

    /// Lines up to and including the first starting with `prefix`.
    fn read_until(&mut self, prefix: &str) -> Vec<String> {
        let mut lines = Vec::new();
        loop {
            let mut line = String::new();
            let read = self.stdout.read_line(&mut line).expect("read stdout");
            assert!(
                read > 0,
                "workspace ended before printing `{prefix}`; got {lines:?}; stderr:\n{}",
                self.finish().1
            );
            let line = line.trim_end_matches(['\r', '\n']).to_owned();
            let done = line.starts_with(prefix);
            lines.push(line);
            if done {
                return lines;
            }
        }
    }

    /// Send `directive`; return its one answer line with `prefix` stripped.
    fn line(&mut self, directive: &str, prefix: &str) -> String {
        self.send(directive);
        let last = self.read_until(prefix).pop().expect("answer line");
        last[prefix.len()..].to_owned()
    }

    /// Send `directive` and parse the JSON after `prefix` on its answer line.
    fn json(&mut self, directive: &str, prefix: &str) -> serde_json::Value {
        let text = self.line(directive, prefix);
        serde_json::from_str(&text).expect("answer is JSON")
    }

    /// `query window <pane>` row names, in listing order.
    fn window_names(&mut self, pane: &str) -> Vec<String> {
        self.send(&format!("query window {pane}"));
        self.read_until("window: ")
            .into_iter()
            .filter_map(|line| line.split_once('\t').map(|(name, _)| name.to_owned()))
            .collect()
    }

    /// `query tab-history` for the active tab: every `back:`/`forward:` line.
    fn history(&mut self) -> Vec<String> {
        self.send("query tab-history");
        self.read_until("forward: ")
    }

    fn workspace(&mut self) -> serde_json::Value {
        self.json(r#"query-api {"Workspace":null}"#, "result: ")
    }

    /// Hit rows of the shared search, straight from the wire.
    fn find_rows(&mut self) -> usize {
        let find = self.json(r#"query-api {"Find":{"offset":0,"len":1000}}"#, "result: ");
        find["Find"]["window"]["rows"]
            .as_array()
            .expect("find rows")
            .len()
    }

    /// Close stdin and wait: (success, stderr).
    fn finish(&mut self) -> (bool, String) {
        drop(self.stdin.take());
        let mut rest = String::new();
        let _ = std::io::Read::read_to_string(&mut self.stdout, &mut rest);
        let status = self.child.wait().expect("workspace exits");
        let mut stderr = String::new();
        if let Some(mut err) = self.child.stderr.take() {
            let _ = std::io::Read::read_to_string(&mut err, &mut stderr);
        }
        (status.success(), stderr)
    }

    fn finish_ok(mut self) {
        let (success, stderr) = self.finish();
        assert!(success, "workspace must end cleanly; stderr:\n{stderr}");
    }
}

fn column<'a>(snapshot: &'a serde_json::Value, side: &str) -> &'a serde_json::Value {
    &snapshot["Workspace"][side]
}

fn active_tab_id(snapshot: &serde_json::Value, side: &str) -> u64 {
    column(snapshot, side)["active_tab"]
        .as_u64()
        .expect("active tab id")
}

/// The tab with `id` in `side`'s strip, whether or not it is active.
fn tab<'a>(snapshot: &'a serde_json::Value, side: &str, id: u64) -> &'a serde_json::Value {
    column(snapshot, side)["tabs"]
        .as_array()
        .expect("tab strip")
        .iter()
        .find(|tab| tab["tab"] == id)
        .unwrap_or_else(|| panic!("tab {id} in the {side} strip of {snapshot}"))
}

fn index_of(names: &[String], name: &str) -> usize {
    names
        .iter()
        .position(|row| row == name)
        .unwrap_or_else(|| panic!("`{name}` listed in {names:?}"))
}

/// The directory-side state a close must hand back untouched.
#[derive(Debug, PartialEq)]
struct PaneState {
    rows: Vec<String>,
    selection: String,
    cursor: String,
    chrome: serde_json::Value,
    history: Vec<String>,
    tab: serde_json::Value,
}

fn pane_state(session: &mut Session, id: u64) -> PaneState {
    let rows = session.window_names("left");
    let selection = session.line("query selection left", "selection: ");
    let cursor = session.line("query cursor left", "cursor: ");
    let chrome = session.json("query pane-chrome left", "pane-chrome: ");
    let history = session.history();
    let snapshot = session.workspace();
    PaneState {
        rows,
        selection,
        cursor,
        chrome,
        history,
        tab: tab(&snapshot, "left", id).clone(),
    }
}

#[test]
fn close_results_restores_the_navigated_directory_state_and_keeps_the_search() {
    let dir = fixture_tree();
    let work = dir.path().join(WORK);
    let hits = expected_hits(&work);
    let mut session = Session::open(dir.path());

    // Navigate into the subfolder the way a user does: cursor onto it, Enter.
    let root_path = session.line("query path left", "path: ");
    let root_rows = session.window_names("left");
    session.send(&format!(
        r#"exec cursor.to {{"index":{}}}"#,
        index_of(&root_rows, WORK)
    ));
    session.send("exec nav.enter");
    let work_path = session.line("query path left", "path: ");
    assert_ne!(work_path, root_path);
    assert!(work_path.ends_with(WORK), "{work_path}");

    // Directory state a user builds up: filter, sort, two marks, a cursor.
    session.send(&format!(
        r#"exec nav.quick_filter {{"pattern":"{FILTER}"}}"#
    ));
    session.send(r#"exec view.sort {"key":"Size","direction":"Desc"}"#);
    let rows = session.window_names("left");
    let mut filtered: Vec<(u64, String)> = fs::read_dir(&work)
        .expect("read work")
        .map(|entry| entry.expect("work entry"))
        .filter(|entry| entry.path().is_file())
        .map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            (entry.metadata().expect("metadata").len(), name)
        })
        .filter(|(_, name)| name.contains(FILTER))
        .collect();
    filtered.sort_by(|a, b| b.cmp(a));
    let files: Vec<String> = filtered.into_iter().map(|(_, name)| name).collect();
    let listed_files: Vec<String> = rows
        .iter()
        .filter(|name| work.join(name.as_str()).is_file())
        .cloned()
        .collect();
    assert_eq!(listed_files, files, "filtered, size-descending listing");
    let marked = [files[0].clone(), files[2].clone()];
    for name in &marked {
        session.send(&format!(
            r#"exec select.toggle_at {{"index":{}}}"#,
            index_of(&rows, name)
        ));
    }
    let cursor_name = files[1].clone();
    session.send(&format!(
        r#"exec cursor.to {{"index":{}}}"#,
        index_of(&rows, &cursor_name)
    ));

    let snapshot = session.workspace();
    let id = active_tab_id(&snapshot, "left");
    let before = pane_state(&mut session, id);
    let mut expected_selection = marked.to_vec();
    expected_selection.sort_unstable();
    assert_eq!(before.selection, expected_selection.join(" "));
    assert_eq!(before.cursor, cursor_name);
    assert_eq!(before.chrome["filter"], FILTER);
    assert_eq!(before.chrome["sort_key"], "Size");
    assert_eq!(before.chrome["sort_direction"], "Desc");
    assert_eq!(before.tab["listing_kind"], "directory");
    assert!(
        before
            .history
            .iter()
            .any(|line| line.starts_with("back: ") && line != "back: (none)"),
        "entering the subfolder recorded Back: {:?}",
        before.history
    );

    // Find from the subfolder, feed this tab, work inside the results.
    session.send(&format!(r#"exec find.start {{"name":"{NEEDLE}"}}"#));
    session.send("exec find.feed_to_listbox");
    let fed = session.window_names("left");
    assert_eq!(fed.len(), hits.len(), "the fed tab lists the hits: {fed:?}");
    assert!(
        fed.iter().all(|row| row.contains(NEEDLE)),
        "fed rows are hits: {fed:?}"
    );
    session.send("exec cursor.last");
    let fed_cursor = session.line("query cursor left", "cursor: ");
    assert!(fed_cursor.contains(NEEDLE), "{fed_cursor}");
    let search = session.json("query find-status", "find-status: ");
    assert_eq!(search["total"], hits.len() as u64);
    assert_eq!(search["outcome"], "exhausted");
    assert_eq!(
        tab(&session.workspace(), "left", id)["listing_kind"],
        "find_results"
    );

    session.send(&format!(r#"exec find.close_results {{"tab":{id}}}"#));

    let after = pane_state(&mut session, id);
    assert_eq!(
        after, before,
        "close must hand back the directory as it was"
    );

    // The search outlives the close: same session, same total, rows served.
    let kept = session.json("query find-status", "find-status: ");
    assert_eq!(kept["session"], search["session"]);
    assert_eq!(kept["total"], hits.len() as u64);
    assert_eq!(kept["outcome"], "exhausted");
    assert_eq!(session.find_rows(), hits.len());

    // Back goes where it went before the feed.
    session.send("exec nav.history_back");
    assert_eq!(session.line("query path left", "path: "), root_path);
    session.finish_ok();
}

#[test]
fn closing_one_fed_tab_leaves_the_other_fed() {
    let dir = fixture_tree();
    let hits = expected_hits(dir.path());
    let mut session = Session::open(dir.path());

    let directory = session.window_names("left");
    let first = active_tab_id(&session.workspace(), "left");
    session.send(&format!(r#"exec find.start {{"name":"{NEEDLE}"}}"#));
    session.send("exec find.feed_to_listbox");
    session.send("exec tab.new");
    let snapshot = session.workspace();
    let second = active_tab_id(&snapshot, "left");
    assert_ne!(first, second, "tab.new opens a second tab");
    session.send("exec find.feed_to_listbox");
    let snapshot = session.workspace();
    assert_eq!(
        tab(&snapshot, "left", first)["listing_kind"],
        "find_results"
    );
    assert_eq!(
        tab(&snapshot, "left", second)["listing_kind"],
        "find_results"
    );
    let search = session.json("query find-status", "find-status: ");

    // Close the inactive fed tab by id.
    session.send(&format!(r#"exec find.close_results {{"tab":{first}}}"#));

    let snapshot = session.workspace();
    assert_eq!(tab(&snapshot, "left", first)["listing_kind"], "directory");
    assert_eq!(
        tab(&snapshot, "left", second)["listing_kind"],
        "find_results",
        "the other fed tab stays fed"
    );
    assert_eq!(active_tab_id(&snapshot, "left"), second, "no activation");
    assert_eq!(snapshot["Workspace"]["active_side"], "left");
    assert_eq!(session.window_names("left").len(), hits.len());

    session.send(&format!(r#"exec tab.activate {{"tab":{first}}}"#));
    assert_eq!(session.window_names("left"), directory);
    let kept = session.json("query find-status", "find-status: ");
    assert_eq!(kept["session"], search["session"]);
    assert_eq!(kept["total"], hits.len() as u64);
    session.finish_ok();
}

#[test]
fn an_exhausted_search_stays_exhausted_when_stopped_afterwards() {
    let dir = fixture_tree();
    let work = dir.path().join(WORK);
    let hits = expected_hits(&work);
    let mut session = Session::open(dir.path());

    let root_rows = session.window_names("left");
    session.send(&format!(
        r#"exec cursor.to {{"index":{}}}"#,
        index_of(&root_rows, WORK)
    ));
    session.send("exec nav.enter");

    // `exec` returns once the walk settled: it ran out of work.
    session.send(&format!(r#"exec find.start {{"name":"{NEEDLE}"}}"#));
    let done = session.json("query find-status", "find-status: ");
    assert_eq!(done["outcome"], "exhausted", "{done}");
    assert_eq!(done["complete"], true);
    assert_eq!(done["total"], hits.len() as u64);
    assert!(done["progress"]["elapsed_ms"].is_u64());

    // A stop that arrives after exhaustion must not rewrite the outcome.
    session.send("exec find.stop");
    let requery = session.json("query find-status", "find-status: ");
    assert_eq!(requery["session"], done["session"]);
    assert_eq!(requery["progress"], done["progress"]);
    assert_eq!(requery["outcome"], "exhausted", "{requery}");
    assert_eq!(requery["total"], hits.len() as u64);
    let find = session.json(r#"query-api {"Find":{"offset":0,"len":1000}}"#, "result: ");
    assert_eq!(find["Find"]["outcome"], "exhausted");
    assert_eq!(
        find["Find"]["window"]["rows"]
            .as_array()
            .expect("rows")
            .len(),
        hits.len()
    );
    // A replacement search counts checked candidates across subfolders,
    // even when none contains the requested text.
    session.send(r#"exec find.start {"name":"*.txt","content":"absent"}"#);
    let status = session.json("query find-status", "find-status: ");
    assert_eq!(status["total"], 0);
    assert_eq!(status["progress"]["content"]["processed"], 6);
    assert_eq!(status["progress"]["content"]["discovered"], 6);
    assert_eq!(status["progress"]["content"]["discovery_complete"], true);
    session.finish_ok();
}

/// UX-10: fed find results are a working file list. Sort them, mark two of
/// three hits from different folders with Insert, and Copy (F5): exactly the
/// marked files land in the other pane's folder, from both source folders,
/// and the sources stay where they were.
#[test]
fn marked_fed_results_from_several_folders_copy_to_the_other_pane() {
    let dir = tempfile::tempdir().expect("tempdir");
    let src = dir.path().join("src");
    for (folder, name, body) in [
        ("a", "one.log", "first"),
        ("b", "two.log", "second"),
        ("c", "three.log", "third"),
        ("b", "skip.txt", "not a hit"),
    ] {
        fs::create_dir_all(src.join(folder)).expect("source folder");
        fs::write(src.join(folder).join(name), body).expect("source file");
    }
    let out = dir.path().join("out");
    fs::create_dir(&out).expect("destination folder");
    let mut session = Session::open(dir.path());

    // The right pane shows `out`, the copy's destination.
    session.send("exec panel.switch");
    let right_rows = session.window_names("right");
    session.send(&format!(
        r#"exec cursor.to {{"index":{}}}"#,
        index_of(&right_rows, "out")
    ));
    session.send("exec nav.enter");
    session.send("exec panel.switch");

    session.send(r#"exec find.start {"name":"*.log"}"#);
    session.send("exec find.feed_to_listbox");
    session.send(r#"exec view.sort {"key":"Name","direction":"Asc"}"#);
    let rows = session.window_names("left");
    let leaves: Vec<&str> = rows
        .iter()
        .map(|row| row.rsplit(['/', '\\']).next().unwrap_or(row))
        .collect();
    assert_eq!(leaves, ["one.log", "three.log", "two.log"], "{rows:?}");

    // The cursor stays on the hit that was found first, and folders are
    // searched in no fixed order, so start from the top.
    session.send(r#"exec cursor.to {"index":0}"#);
    // Insert on one.log (moves down), skip three.log, Insert on two.log.
    session.send("exec select.toggle");
    session.send("exec cursor.down");
    session.send("exec select.toggle");
    let tab = active_tab_id(&session.workspace(), "left");
    let summary = session.json(
        &format!(r#"query-api {{"SelectionSummary":{{"tab":{tab}}}}}"#),
        "result: ",
    );
    assert_eq!(
        summary["SelectionSummary"]["selected_count"], 2,
        "{summary}"
    );

    session.send("exec file.copy");
    session.finish_ok();

    let mut copied: Vec<String> = fs::read_dir(&out)
        .expect("read out")
        .map(|entry| {
            entry
                .expect("out entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    copied.sort();
    assert_eq!(
        copied,
        ["one.log", "two.log"],
        "only the marked hits are copied"
    );
    assert_eq!(
        fs::read_to_string(out.join("one.log")).expect("one"),
        "first"
    );
    assert_eq!(
        fs::read_to_string(out.join("two.log")).expect("two"),
        "second"
    );
    assert!(src.join("a/one.log").exists() && src.join("b/two.log").exists());
}
