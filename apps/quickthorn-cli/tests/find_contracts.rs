//! workspace-find-redesign 2.4: the CLI consumes the find API contracts added
//! in 2.1–2.3 — `find.close_results`, the typed walk `outcome`, the bounded
//! submitted-query summary and the row-free `Query::FindStatus`.
//!
//! Drives the built binary against a real temp tree and asserts domain state
//! (listing rows, session identity, hit counts derived from the fixture), not
//! exit codes alone.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

const NAME: &str = "target.txt";
const CONTENT: &str = "name-only";
const MAX_DEPTH: u64 = 3;

/// `nest/target.txt` holds the needle; `docs/target.txt` has the name but not
/// the content; `nest/other.txt` has neither — so only the full criteria
/// (name AND content) select the hit set.
fn fixture_tree() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::create_dir_all(dir.path().join("nest")).expect("nest");
    fs::write(dir.path().join("nest").join(NAME), CONTENT).expect("hit");
    fs::write(dir.path().join("nest/other.txt"), CONTENT).expect("other");
    fs::create_dir_all(dir.path().join("docs")).expect("docs");
    fs::write(dir.path().join("docs").join(NAME), b"no needle").expect("name only");
    dir
}

/// Hits the criteria select, computed from the fixture on disk.
fn expected_hits(root: &Path) -> Vec<std::path::PathBuf> {
    let mut hits = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).expect("read fixture dir") {
            let path = entry.expect("fixture entry").path();
            if path.is_dir() {
                stack.push(path);
            } else if path.file_name().is_some_and(|name| name == NAME)
                && fs::read_to_string(&path)
                    .expect("fixture file")
                    .contains(CONTENT)
            {
                hits.push(path);
            }
        }
    }
    hits
}

fn start_args() -> String {
    serde_json::json!({ "name": NAME, "content": CONTENT, "max_depth": MAX_DEPTH }).to_string()
}

/// An interactive `quickthorn-cli workspace`: the session flushes every directive's
/// output, so a test can read an answer before sending the next directive.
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

    /// Send `directive` and parse the JSON after `prefix` on its answer line.
    fn json(&mut self, directive: &str, prefix: &str) -> serde_json::Value {
        self.send(directive);
        let lines = self.read_until(prefix);
        let last = lines.last().expect("answer line");
        serde_json::from_str(&last[prefix.len()..]).expect("answer is JSON")
    }

    /// `query window <pane>` rows (`name\tsize`), without the summary line.
    fn window_rows(&mut self, pane: &str) -> Vec<String> {
        self.send(&format!("query window {pane}"));
        self.read_until("window: ")
            .into_iter()
            .filter(|line| line.contains('\t'))
            .collect()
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
}

fn left_tab(snapshot: &serde_json::Value) -> &serde_json::Value {
    let left = &snapshot["Workspace"]["left"];
    left["tabs"]
        .as_array()
        .expect("left tabs")
        .iter()
        .find(|tab| tab["tab"] == left["active_tab"])
        .expect("left active tab in snapshot")
}

#[test]
fn find_status_reports_outcome_and_submitted_query_without_rows_and_refuses_a_replaced_session() {
    let dir = fixture_tree();
    let hits = expected_hits(dir.path());
    let mut session = Session::open(dir.path());

    session.send(&format!("exec find.start {}", start_args()));
    session.send("query find-status");
    let line = session
        .read_until("find-status: ")
        .pop()
        .expect("status line");
    assert!(
        !line.contains("\"rows\""),
        "the status query must not carry hit rows, got {line}"
    );
    let status: serde_json::Value =
        serde_json::from_str(&line["find-status: ".len()..]).expect("status JSON");
    assert_eq!(status["outcome"], "exhausted", "{status}");
    assert_eq!(status["complete"], true, "{status}");
    assert_eq!(status["total"], hits.len() as u64, "{status}");
    assert_eq!(
        status["query"]["name"],
        serde_json::json!({ "text": NAME, "truncated": false })
    );
    assert_eq!(
        status["query"]["content"],
        serde_json::json!({ "text": CONTENT, "truncated": false })
    );
    assert_eq!(status["query"]["max_depth"], MAX_DEPTH);
    assert_eq!(status["query"]["match_case"], false);

    // Session identity is the find window's `source_id`.
    let find = session.json(r#"query-api {"Find":{"offset":0,"len":0}}"#, "result: ");
    assert_eq!(status["session"], find["Find"]["window"]["source_id"]);
    assert_eq!(find["Find"]["outcome"], "exhausted");
    assert_eq!(find["Find"]["query"], status["query"]);
    let first = status["session"].as_u64().expect("session id");

    // A replacement search gets a new identity; naming it answers, naming the
    // replaced one is refused with the typed stale-session error.
    session.send(r#"exec find.start {"name":"other.txt"}"#);
    let replaced = session.json("query find-status", "find-status: ");
    let second = replaced["session"].as_u64().expect("session id");
    assert_ne!(first, second, "find.start must mint a new session");
    assert_eq!(replaced["query"]["name"]["text"], "other.txt");
    let named = session.json(
        &format!("query find-status --session {second}"),
        "find-status: ",
    );
    assert_eq!(named["session"], second);

    session.send(&format!("query find-status --session {first}"));
    let (success, stderr) = session.finish();
    assert!(!success, "a replaced session must be refused");
    assert!(
        stderr.contains("StaleFindSession")
            && stderr.contains(&format!("expected: {first}"))
            && stderr.contains(&format!("actual: {second}")),
        "stderr must name the typed stale-session refusal, got:\n{stderr}"
    );
}

#[test]
fn close_results_by_tab_restores_the_directory_and_keeps_the_search() {
    let dir = fixture_tree();
    let hits = expected_hits(dir.path());
    let mut session = Session::open(dir.path());

    let directory_rows = session.window_rows("left");
    session.send(&format!("exec find.start {}", start_args()));
    session.send("exec find.feed_to_listbox");
    let fed_rows = session.window_rows("left");
    assert_eq!(
        fed_rows.len(),
        hits.len(),
        "fed pane lists the hits: {fed_rows:?}"
    );
    assert_ne!(fed_rows, directory_rows);
    let before = session.json("query find-status", "find-status: ");

    let snapshot = session.json(r#"query-api {"Workspace":null}"#, "result: ");
    let tab = left_tab(&snapshot)["tab"].as_u64().expect("left tab id");
    assert_eq!(left_tab(&snapshot)["listing_kind"], "find_results");

    // Close from the other pane: the addressed tab closes, focus stays put.
    session.send("exec panel.switch");
    session.send(&format!(r#"exec find.close_results {{"tab":{tab}}}"#));

    assert_eq!(session.window_rows("left"), directory_rows);
    let snapshot = session.json(r#"query-api {"Workspace":null}"#, "result: ");
    assert_eq!(snapshot["Workspace"]["active_side"], "right");
    assert_eq!(left_tab(&snapshot)["tab"], tab);
    assert_eq!(left_tab(&snapshot)["listing_kind"], "directory");

    let after = session.json("query find-status", "find-status: ");
    assert_eq!(after["session"], before["session"], "the search survives");
    assert_eq!(after["total"], hits.len() as u64);
    session.send("query find");
    session.send("flush-session");
    let (success, stderr) = session.finish();
    assert!(success, "stderr:\n{stderr}");
}

#[test]
fn one_shot_find_appends_outcome_and_submitted_query_after_its_summary() {
    let dir = fixture_tree();
    let hits = expected_hits(dir.path());
    let output = quickthorn_cli()
        .arg("find")
        .arg("--root")
        .arg(dir.path())
        .args(["--name", NAME, "--content", CONTENT])
        .args(["--max-depth", &MAX_DEPTH.to_string()])
        .output()
        .expect("quickthorn-cli find runs");
    assert!(
        output.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    let total = lines
        .iter()
        .position(|line| line.starts_with("total: "))
        .expect("total line");
    // Existing lines keep their place: hit rows, then total, then scanned.
    assert_eq!(total, hits.len(), "{stdout}");
    assert_eq!(lines[total], format!("total: {}", hits.len()));
    assert!(lines[total + 1].starts_with("scanned: "), "{stdout}");
    assert_eq!(lines[total + 2], "outcome: exhausted", "{stdout}");
    let query: serde_json::Value = serde_json::from_str(
        lines[total + 3]
            .strip_prefix("query: ")
            .expect("query line after outcome"),
    )
    .expect("query JSON");
    assert_eq!(query["name"]["text"], NAME);
    assert_eq!(query["content"]["text"], CONTENT);
    assert_eq!(query["max_depth"], MAX_DEPTH);
}
