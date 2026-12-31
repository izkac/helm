//! Product loop for workspace `query project-places` and the project commands.
//!
//! The script is the shipping `quickthorn-cli workspace` entry. It reads the cached
//! observation, activates one place into the other pane, then checks listings,
//! the favorites file, reload, and the disabled setting.
#![allow(clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use quickthorn_core::{
    favorite_local_target, favorite_target_display, FavoriteStore, SCHEMA_VERSION,
};
use quickthorn_vfs::VPath;
use serde_json::Value;

const GUIDE: &str = "guide.txt";
const GUIDE_BODY: &str = "guide-body";
const KEEP: &str = "keep.txt";
const KEEP_BODY: &str = "keep-body";
const NOTE: &str = "note.txt";
const DOCS_LABEL: &str = "Docs";
const NOTES_LABEL: &str = "Notes";
const RENAMED_LABEL: &str = "Atlas";
const NOTES_GROUP: &str = "Lattice";

struct ProjectTree {
    launch: PathBuf,
    docs: PathBuf,
    places: PathBuf,
    original: String,
    _dir: tempfile::TempDir,
}

struct WorkspaceScript {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    stderr: Arc<Mutex<String>>,
    _dirs: Vec<tempfile::TempDir>,
}

fn quickthorn_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
}

fn places_document(docs_label: &str) -> String {
    format!(
        "version = 1\n\n[[place]]\nlabel = \"{docs_label}\"\ntarget = \"docs\"\n\n[[place]]\nlabel = \"{NOTES_LABEL}\"\ngroup = \"{NOTES_GROUP}\"\ntarget = \"notes\"\n"
    )
}

fn write_project() -> ProjectTree {
    let dir = tempfile::tempdir().expect("project dir");
    let launch = dir.path().join("src");
    let docs = dir.path().join("docs");
    let notes = dir.path().join("notes");
    let quickthorn = dir.path().join(".quickthorn");
    let places = quickthorn.join("places.toml");
    let original = places_document(DOCS_LABEL);
    std::fs::create_dir_all(&launch).expect("src");
    std::fs::create_dir_all(&docs).expect("docs");
    std::fs::create_dir_all(&notes).expect("notes");
    std::fs::create_dir_all(&quickthorn).expect(".quickthorn");
    std::fs::write(launch.join(KEEP), KEEP_BODY).expect("keep");
    std::fs::write(docs.join(GUIDE), GUIDE_BODY).expect("guide");
    std::fs::write(notes.join(NOTE), "note-body").expect("note");
    std::fs::write(&places, &original).expect("places");
    ProjectTree {
        launch,
        docs,
        places,
        original,
        _dir: dir,
    }
}

impl WorkspaceScript {
    fn spawn(root: &Path, settings: &Path, hotlist: &Path) -> Self {
        let session_dir = tempfile::tempdir().expect("session dir");
        let session = session_dir.path().join("session.toml");
        let mut child = quickthorn_cli()
            .arg("workspace")
            .arg("--root")
            .arg(root)
            .arg("--session-store")
            .arg(&session)
            .arg("--settings-store")
            .arg(settings)
            .arg("--hotlist-store")
            .arg(hotlist)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("workspace must spawn");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let stderr = child.stderr.take().expect("stderr");
        let (send, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let line = line.unwrap_or_else(|error| format!("stdout read failed: {error}"));
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        let stderr_log = Arc::new(Mutex::new(String::new()));
        let log = Arc::clone(&stderr_log);
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines() {
                let line = line.unwrap_or_else(|error| format!("stderr read failed: {error}"));
                log.lock().expect("stderr lock").push_str(&line);
                log.lock().expect("stderr lock").push('\n');
            }
        });
        Self {
            child,
            stdin: Some(stdin),
            lines,
            stderr: stderr_log,
            _dirs: vec![session_dir],
        }
    }

    fn send(&mut self, directive: &str) {
        let stdin = self.stdin.as_mut().expect("stdin remains open");
        stdin
            .write_all(format!("{directive}\n").as_bytes())
            .expect("write directive");
        stdin.flush().expect("flush directive");
    }

    fn line_with_prefix(&mut self, prefix: &str) -> String {
        let mut seen = Vec::new();
        let deadline = Duration::from_secs(15);
        loop {
            match self.lines.recv_timeout(deadline) {
                Ok(line) => {
                    if line.starts_with(prefix) {
                        return line;
                    }
                    seen.push(line);
                }
                Err(error) => self.fail(&format!(
                    "timed out waiting for `{prefix}` ({error}); seen:\n{}",
                    seen.join("\n")
                )),
            }
        }
    }

    fn next_line(&mut self) -> String {
        match self.lines.recv_timeout(Duration::from_secs(15)) {
            Ok(line) => line,
            Err(error) => self.fail(&format!("stdout ended while reading a line ({error})")),
        }
    }

    fn json_line(&mut self, prefix: &str) -> Value {
        let line = self.line_with_prefix(prefix);
        let payload = line
            .strip_prefix(prefix)
            .expect("prefix")
            .trim_start()
            .to_owned();
        match serde_json::from_str(&payload) {
            Ok(value) => value,
            Err(error) => self.fail(&format!(
                "invalid JSON after `{prefix}`: {error}; line: {line}"
            )),
        }
    }

    fn window(&mut self, pane: &str) -> (Vec<String>, Value) {
        self.send(&format!("query window {pane}"));
        let mut rows = Vec::new();
        loop {
            let line = self.next_line();
            if let Some(payload) = line.strip_prefix("window:") {
                let summary = match serde_json::from_str(payload.trim_start()) {
                    Ok(value) => value,
                    Err(error) => self.fail(&format!("window JSON: {error}; {line}")),
                };
                return (rows, summary);
            }
            rows.push(line);
        }
    }

    fn text_line(&mut self, prefix: &str) -> String {
        self.line_with_prefix(prefix)
    }

    fn cached_places(&mut self, pane: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut last = Value::Null;
        while Instant::now() < deadline {
            self.send(&format!("query project-places {pane}"));
            last = self.json_line("project-places:");
            if last["status"] != "pending" {
                return last;
            }
            std::thread::yield_now();
        }
        self.fail(&format!("project places stayed pending; last: {last}"))
    }

    fn fail(&mut self, why: &str) -> ! {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let stderr = self.stderr.lock().expect("stderr lock").clone();
        panic!("{why}\nstderr:\n{stderr}");
    }

    fn finish(mut self) {
        drop(self.stdin.take());
        let status = self.child.wait().expect("workspace must exit");
        let stderr = self.stderr.lock().expect("stderr lock").clone();
        assert!(
            status.success(),
            "workspace exit {status}\nstderr:\n{stderr}"
        );
    }
}

impl Drop for WorkspaceScript {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn entry<'a>(snapshot: &'a Value, target: &str) -> &'a Value {
    snapshot["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .find(|entry| entry["relative_target"] == target)
        .unwrap_or_else(|| panic!("missing place target {target} in {snapshot}"))
}

fn exec_json(script: &mut WorkspaceScript, command: &str, args: &Value) {
    let payload = serde_json::to_string(args).expect("exec args");
    script.send(&format!("exec {command} {payload}"));
}

fn row(name: &str, body: &str) -> String {
    format!("{name}\t{}", body.len())
}

#[test]
fn workspace_query_opens_a_place_and_keeps_the_source_pane() {
    let project = write_project();
    let stores = tempfile::tempdir().expect("stores");
    let settings = stores.path().join("settings.toml");
    let hotlist = stores.path().join("hotlist.toml");
    let mut script = WorkspaceScript::spawn(&project.launch, &settings, &hotlist);
    script.send("wait");

    let snapshot = script.cached_places("left");
    assert_eq!(snapshot["status"], "active", "{snapshot}");
    assert_eq!(snapshot["entries"].as_array().expect("entries").len(), 2);
    let docs = entry(&snapshot, "docs");
    let notes = entry(&snapshot, "notes");
    assert_eq!(docs["label"], DOCS_LABEL);
    assert!(docs["group"].is_null(), "{docs}");
    assert_eq!(notes["label"], NOTES_LABEL);
    assert_eq!(notes["group"], NOTES_GROUP);
    let docs_id = docs["id"].as_str().expect("docs id").to_owned();
    let notes_id = notes["id"].as_str().expect("notes id").to_owned();
    assert!(docs_id.starts_with("project:"), "{docs_id}");
    assert_ne!(docs_id, notes_id);
    assert!(
        docs["destination"]
            .as_str()
            .expect("destination")
            .ends_with("/docs"),
        "{docs}"
    );
    assert!(
        notes["destination"]
            .as_str()
            .expect("destination")
            .ends_with("/notes"),
        "{notes}"
    );

    let (left_rows, left_window) = script.window("left");
    assert_eq!(left_window["total"], 1, "{left_window}");
    assert!(left_rows.contains(&row(KEEP, KEEP_BODY)), "{left_rows:?}");
    assert!(
        !left_rows.iter().any(|row| row.starts_with(GUIDE)),
        "{left_rows:?}"
    );
    let keep_index = left_rows
        .iter()
        .position(|row| row.starts_with(&format!("{KEEP}\t")))
        .expect("keep.txt row");
    exec_json(
        &mut script,
        "select.toggle_at",
        &serde_json::json!({ "index": keep_index }),
    );
    script.send("query path left");
    let left_path = script.text_line("path:");
    script.send("query selection left");
    let left_selection = script.text_line("selection:");
    script.send("query cursor left");
    let left_cursor = script.text_line("cursor:");
    assert_eq!(left_selection, format!("selection: {KEEP}"));
    assert_eq!(left_cursor, format!("cursor: {KEEP}"));
    assert!(left_path.ends_with("/src"), "{left_path}");

    // A late file report makes the pane look for its project places again.
    assert_eq!(script.cached_places("left")["status"], "active");
    script.send("query folder-context left");
    let context = script.json_line("folder-context:");
    exec_json(
        &mut script,
        "folders.open",
        &serde_json::json!({
            "destination": {
                "project": docs_id,
                "source": "project",
                "context": context,
            },
            "context": context,
            "mode": "other",
            "intent": "open-docs"
        }),
    );
    let opened = script.json_line("folder-open:");
    assert_eq!(opened["status"], "opened", "{opened}");
    assert!(opened["error"].is_null(), "{opened}");

    script.send("query path right");
    let right_path = script.text_line("path:");
    assert!(right_path.ends_with("/docs"), "{right_path}");
    let (right_rows, right_window) = script.window("right");
    assert_eq!(right_window["total"], 1, "{right_window}");
    assert_eq!(right_window["complete"], true, "{right_window}");
    assert!(
        right_rows.contains(&row(GUIDE, GUIDE_BODY)),
        "{right_rows:?}"
    );
    assert!(
        !right_rows.iter().any(|row| row.starts_with(KEEP)),
        "{right_rows:?}"
    );
    assert!(
        !right_rows.iter().any(|row| row.starts_with(NOTE)),
        "{right_rows:?}"
    );

    script.send("query path left");
    assert_eq!(script.text_line("path:"), left_path);
    script.send("query selection left");
    assert_eq!(script.text_line("selection:"), left_selection);
    script.send("query cursor left");
    assert_eq!(script.text_line("cursor:"), left_cursor);
    let (left_after, _) = script.window("left");
    assert_eq!(left_after, left_rows);

    // A late file report makes the pane look for its project places again.
    assert_eq!(script.cached_places("left")["status"], "active");
    script.send("query folder-context left");
    let captured = script.json_line("folder-context:");
    exec_json(
        &mut script,
        "hotlist.project_add_favorite",
        &serde_json::json!({
            "context": captured["source"],
            "id": docs_id,
        }),
    );
    script.send("query path left");
    assert_eq!(script.text_line("path:"), left_path);
    let saved_bytes = std::fs::read(&hotlist).expect("favorites file");
    let saved_text = String::from_utf8(saved_bytes).expect("favorites utf-8");
    assert!(saved_text.contains(DOCS_LABEL), "{saved_text}");
    assert!(!saved_text.contains(NOTES_LABEL), "{saved_text}");
    let saved = FavoriteStore::at(&hotlist).load().expect("load favorites");
    assert_eq!(saved.entries().len(), 1);
    assert_eq!(saved.entries()[0].name, DOCS_LABEL);
    let canonical = project.docs.canonicalize().expect("docs folder");
    let expected = favorite_target_display(&favorite_local_target(
        &VPath::from_os_path(&canonical).expect("docs vpath"),
    ));
    let actual =
        favorite_target_display(saved.entries()[0].folder_target().expect("folder favorite"));
    assert_eq!(actual, expected);

    // A late file report makes the pane look for its project places again.
    assert_eq!(script.cached_places("left")["status"], "active");
    script.send("query folder-context left");
    let show_context = script.json_line("folder-context:");
    exec_json(
        &mut script,
        "hotlist.project_show_file",
        &serde_json::json!({ "context": show_context["source"] }),
    );
    script.send("query path left");
    let shown = script.text_line("path:");
    assert!(shown.ends_with("/.quickthorn"), "{shown}");
    script.send("query cursor left");
    assert_eq!(script.text_line("cursor:"), "cursor: places.toml");
    let (shown_rows, shown_window) = script.window("left");
    assert_eq!(shown_window["total"], 1, "{shown_window}");
    assert!(
        shown_rows
            .iter()
            .any(|row| row.starts_with("places.toml\t")),
        "{shown_rows:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&project.places).expect("places unchanged"),
        project.original
    );

    let renamed = places_document(RENAMED_LABEL);
    std::fs::write(&project.places, &renamed).expect("edit places");
    script.send("exec hotlist.project_reload");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut reloaded = Value::Null;
    while Instant::now() < deadline {
        script.send("query project-places left");
        reloaded = script.json_line("project-places:");
        if reloaded["status"] == "active" && entry(&reloaded, "docs")["label"] == RENAMED_LABEL {
            break;
        }
        std::thread::yield_now();
    }
    assert_eq!(
        entry(&reloaded, "docs")["label"],
        RENAMED_LABEL,
        "{reloaded}"
    );
    assert_eq!(entry(&reloaded, "docs")["id"], docs_id, "{reloaded}");
    assert_eq!(
        entry(&reloaded, "notes")["label"],
        NOTES_LABEL,
        "{reloaded}"
    );
    assert!(
        !reloaded["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .any(|entry| entry["label"] == DOCS_LABEL),
        "{reloaded}"
    );
    assert_eq!(
        std::fs::read_to_string(&project.places).expect("places after reload"),
        renamed
    );
    script.finish();
}

#[test]
fn workspace_query_is_disabled_while_list_stays_active() {
    let project = write_project();
    let stores = tempfile::tempdir().expect("stores");
    let settings = stores.path().join("settings.toml");
    let hotlist = stores.path().join("hotlist.toml");
    std::fs::write(
        &settings,
        format!("version = {SCHEMA_VERSION}\n\n[navigation]\nproject_places = false\n"),
    )
    .expect("settings");
    let mut script = WorkspaceScript::spawn(&project.launch, &settings, &hotlist);
    script.send("wait");
    let snapshot = script.cached_places("left");
    assert_eq!(snapshot["status"], "disabled", "{snapshot}");
    assert_eq!(snapshot["entries"].as_array().expect("entries").len(), 0);
    assert!(snapshot["root"].is_null(), "{snapshot}");
    assert!(snapshot["file"].is_null(), "{snapshot}");
    script.finish();

    let listed = quickthorn_cli()
        .arg("project-places")
        .arg("list")
        .arg(&project.launch)
        .arg("--json")
        .output()
        .expect("list must run");
    assert!(
        listed.status.success(),
        "list exit {}\n{}",
        listed.status,
        String::from_utf8_lossy(&listed.stderr)
    );
    let stdout = String::from_utf8(listed.stdout).expect("list utf-8");
    let line = stdout
        .lines()
        .find(|line| line.starts_with("project-places:"))
        .expect("list record");
    let snapshot: Value =
        serde_json::from_str(line.trim_start_matches("project-places:").trim()).expect("list json");
    assert_eq!(snapshot["status"], "active", "{snapshot}");
    assert_eq!(entry(&snapshot, "docs")["label"], DOCS_LABEL);
}
