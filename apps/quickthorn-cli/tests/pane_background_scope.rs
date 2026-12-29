//! Product loop for pane background scope (`pane-mouse-actions` 1.2) through
//! `quickthorn-cli workspace`: `exec select.clear` really clears marks, and a folder
//! context captured with `exec select.context_prepare {"folder":true}` sends
//! Properties to the folder itself while the marks stay.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeSet;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

/// A scripted workspace whose session and connection stores live in temp
/// paths, so the developer's real config is never read.
struct Cli {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
    _stores: tempfile::TempDir,
}

impl Cli {
    fn start(root: &Path) -> Self {
        let stores = tempfile::tempdir().expect("store dir");
        let mut child = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
            .args(["workspace", "--root"])
            .arg(root)
            .arg("--session-store")
            .arg(stores.path().join("session.toml"))
            .arg("--connections-store")
            .arg(stores.path().join("connections.toml"))
            // Folder Properties is asked without the availability probe, the
            // desktop's shape; keep any real session bus out of it anyway.
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("quickthorn-cli workspace must spawn");
        let input = child.stdin.take();
        let output = BufReader::new(child.stdout.take().expect("stdout piped"));
        Self {
            child,
            input,
            output,
            _stores: stores,
        }
    }

    fn write(&mut self, line: &str) {
        let input = self.input.as_mut().expect("stdin open");
        writeln!(input, "{line}").expect("write directive");
        input.flush().expect("flush directive");
    }

    fn read_line(&mut self, prefix: &str) -> String {
        loop {
            let mut line = String::new();
            let read = self.output.read_line(&mut line).expect("read stdout");
            if read == 0 {
                let status = self.child.wait().expect("wait");
                let mut stderr = String::new();
                if let Some(mut err) = self.child.stderr.take() {
                    std::io::Read::read_to_string(&mut err, &mut stderr).ok();
                }
                panic!("CLI exited ({status}) before `{prefix}`; stderr:\n{stderr}");
            }
            if let Some(rest) = line.strip_prefix(prefix) {
                return rest.trim_end().to_owned();
            }
        }
    }

    fn json(&mut self, prefix: &str) -> serde_json::Value {
        serde_json::from_str(&self.read_line(prefix)).expect("JSON record")
    }

    fn selection(&mut self, pane: &str) -> BTreeSet<String> {
        self.write(&format!("query selection {pane}"));
        let rest = self.read_line("selection: ");
        if rest == "(none)" {
            BTreeSet::new()
        } else {
            rest.split(' ').map(str::to_owned).collect()
        }
    }

    fn cursor(&mut self, pane: &str) -> String {
        self.write(&format!("query cursor {pane}"));
        self.read_line("cursor: ")
    }

    fn finish(mut self) {
        self.input.take();
        let mut rest = String::new();
        std::io::Read::read_to_string(&mut self.output, &mut rest).ok();
        let result = self.child.wait_with_output().expect("CLI exits");
        assert!(
            result.status.success(),
            "stderr:\n{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
}

const FIXTURE: [(&str, usize); 4] = [
    ("alpha.txt", 50),
    ("bravo.txt", 10),
    ("charlie.log", 30),
    ("echo.txt", 40),
];

fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    for (name, size) in FIXTURE {
        fs::write(dir.path().join(name), vec![0u8; size]).expect("write fixture file");
    }
    dir
}

/// Row index under quickthorn's default local listing (files only, name ascending),
/// computed from the files this test wrote. The temp directory is not a root,
/// so the parent entry occupies index 0.
fn index_of(name: &str) -> usize {
    let mut names: Vec<&str> = FIXTURE.iter().map(|(name, _)| *name).collect();
    names.sort_unstable();
    1 + names
        .iter()
        .position(|candidate| *candidate == name)
        .unwrap_or_else(|| panic!("fixture row {name:?} must exist"))
}

#[test]
fn exec_select_clear_removes_the_marks_and_keeps_the_cursor() {
    let dir = fixture();
    let mut cli = Cli::start(dir.path());

    // Right pane marks first: clearing the left must not reach them.
    cli.write("exec panel.switch");
    let bravo = index_of("bravo.txt");
    cli.write(&format!("exec select.toggle_at {{\"index\":{bravo}}}"));
    let right_marks = cli.selection("right");
    assert_eq!(right_marks, BTreeSet::from(["bravo.txt".to_owned()]));
    cli.write("exec panel.switch");

    let alpha = index_of("alpha.txt");
    let charlie = index_of("charlie.log");
    let echo = index_of("echo.txt");
    cli.write(&format!("exec select.toggle_at {{\"index\":{alpha}}}"));
    cli.write(&format!("exec select.toggle_at {{\"index\":{charlie}}}"));
    cli.write(&format!("exec cursor.to {{\"index\":{echo}}}"));
    assert_eq!(cli.selection("left").len(), 2, "fixture marks two rows");
    let cursor = cli.cursor("left");
    assert_eq!(cursor, "echo.txt");

    cli.write("exec select.clear");

    assert!(cli.selection("left").is_empty(), "marks must really clear");
    assert_eq!(cli.cursor("left"), cursor, "the existing cursor stays");
    assert_eq!(cli.selection("right"), right_marks);
    cli.finish();
}

#[test]
fn folder_context_properties_target_the_folder_while_marks_remain() {
    let dir = fixture();
    let mut cli = Cli::start(dir.path());
    cli.write("exec select.all");
    let marks = cli.selection("left");
    assert_eq!(marks.len(), 4, "every fixture file is marked");

    cli.write("exec select.context_prepare {\"folder\":true}");
    let scope = cli.json("context-scope: ");
    let folder = scope["folder"].clone();
    cli.write("query path left");
    let pane_path = cli.read_line("path: ");
    assert_eq!(folder["path"], serde_json::json!(pane_path));

    cli.write(&format!(
        "query-api {}",
        serde_json::json!({ "FolderPropertiesRoute": { "folder": folder } })
    ));
    let result = cli.json("result: ");
    let expected = fs::canonicalize(dir.path()).expect("canonical root");
    assert_eq!(result["PropertiesRoute"]["route"], "System");
    assert_eq!(
        result["PropertiesRoute"]["paths"],
        serde_json::json!([expected.to_str().expect("UTF-8 temp path")]),
        "Properties names the folder, not the four marked files"
    );

    assert_eq!(cli.selection("left"), marks, "marks remain");
    cli.finish();
}
