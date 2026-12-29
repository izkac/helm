//! workspace-find-redesign 7.6: the CLI's minimal exposure of the find hit
//! preview — `query find-preview --session S --hit H` over
//! `Query::FindPreview` — driven against a real temp tree.
//!
//! The product loop: a content search finds a file, the preview locates
//! the match (line, context, span) inside a bounded read, and after the file
//! is rewritten on disk the same hit's preview says it changed since the
//! search instead of passing the new text off as the searched file. Every
//! expected line and number is derived from the file written here.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

/// An interactive `quickthorn-cli workspace`: one answer is read before the next
/// directive is sent.
struct Session {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    _store: tempfile::TempDir,
}

impl Session {
    fn open(root: &Path) -> Self {
        let store = tempfile::tempdir().expect("session store dir");
        let mut child = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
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

    /// The JSON after `prefix` on `directive`'s answer line.
    fn json(&mut self, directive: &str, prefix: &str) -> serde_json::Value {
        self.send(directive);
        let mut seen = Vec::new();
        loop {
            let mut line = String::new();
            let read = self.stdout.read_line(&mut line).expect("read stdout");
            assert!(
                read > 0,
                "workspace ended before printing `{prefix}`; got {seen:?}; stderr:\n{}",
                self.finish().1
            );
            let line = line.trim_end_matches(['\r', '\n']).to_owned();
            if let Some(json) = line.strip_prefix(prefix) {
                return serde_json::from_str(json).expect("answer is JSON");
            }
            seen.push(line);
        }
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

#[test]
fn query_find_preview_locates_the_match_and_flags_a_changed_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let lines: Vec<String> = (0..30)
        .map(|index| {
            if index == 17 {
                format!("row {index}: the needle is here")
            } else {
                format!("row {index}: nothing to see")
            }
        })
        .collect();
    let file = dir.path().join("notes.txt");
    fs::write(&file, lines.join("\n") + "\n").expect("write fixture");
    fs::write(dir.path().join("other.txt"), "no match\n").expect("write fixture");

    let mut session = Session::open(dir.path());
    session.send("exec find.start {\"content\":\"needle\"}");
    let status = session.json("query find-status", "find-status: ");
    let id = status["session"].as_u64().expect("session id");
    assert_eq!(status["total"], 1, "one content hit: {status}");

    let preview = session.json(
        &format!("query find-preview --session {id} --hit 0"),
        "find-preview: ",
    );
    assert_eq!(preview["session"], id);
    assert_eq!(preview["hit"], 0);
    assert!(
        preview["path"]
            .as_str()
            .expect("path")
            .ends_with("notes.txt"),
        "{preview}"
    );
    assert_eq!(preview["changed"], false);
    let at = lines
        .iter()
        .position(|line| line.contains("needle"))
        .unwrap();
    let content = &preview["content"];
    assert_eq!(content["kind"], "text", "{preview}");
    assert_eq!(content["match_line"], at as u64);
    let shown: Vec<&str> = content["lines"]
        .as_array()
        .expect("lines")
        .iter()
        .map(|line| line["text"].as_str().expect("text"))
        .collect();
    assert!(
        shown.contains(&lines[at].as_str()) && shown.len() > 1,
        "the matching line with context: {shown:?}"
    );
    let column = lines[at].find("needle").unwrap() as u64;
    let matching = content["lines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|line| line["line"] == at as u64)
        .expect("the matching line is shown");
    assert_eq!(matching["matches"][0]["start"], column);

    // Rewritten after the search: the same hit now says so.
    fs::write(
        &file,
        "rewritten, much longer than before, and no longer matching\n",
    )
    .expect("rewrite");
    let preview = session.json(
        &format!("query find-preview --session {id} --hit 0"),
        "find-preview: ",
    );
    assert_eq!(preview["changed"], true, "{preview}");
    assert!(preview["content"]["match_line"].is_null(), "{preview}");

    let (ok, stderr) = session.finish();
    assert!(ok, "workspace exits cleanly: {stderr}");
}

#[test]
fn query_find_preview_needs_a_session_and_a_hit() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("a.txt"), b"a").expect("write");
    let mut session = Session::open(dir.path());
    session.send("exec find.start {\"name\":\"*.txt\"}");
    session.send("query find-preview --hit 0");
    let (ok, stderr) = session.finish();
    assert!(!ok, "a preview without its session must fail");
    assert!(
        stderr.contains("query find-preview: `--session` is required"),
        "stderr names the missing flag: {stderr}"
    );
}
