//! Real CLI product loops for external edits of non-local files.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::Duration;

use quickthorn_api::{ApiError, ApiErrorKind, EditSessionSnapshot, EditSessionState};
use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_PASS, FIXTURE_USER};
use serde_json::{json, Value};

const ORIGINAL: &[u8] = b"v1\n";
const EDITED: &[u8] = b"v2-from-editor\n";

fn cli(stores: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
    command
        .env("LOCALAPPDATA", stores)
        .env("XDG_DATA_HOME", stores)
        .env("HOME", stores);
    command
}

fn assert_ok(output: Output) -> String {
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[cfg(unix)]
fn stub_editor(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("editor.sh");
    fs::write(&path, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}

#[cfg(windows)]
fn stub_editor(dir: &Path) -> PathBuf {
    let path = dir.join("editor.cmd");
    fs::write(&path, "@exit /b 0\r\n").unwrap();
    path
}

struct WorkspaceCli {
    child: Child,
    input: Option<ChildStdin>,
    output: Receiver<String>,
}

impl WorkspaceCli {
    fn start(root: &Path, stores: &Path) -> Self {
        let queue = stores.join("queue");
        fs::create_dir(&queue).unwrap();
        let mut child = cli(stores)
            .args(["workspace", "--root"])
            .arg(root)
            .arg("--queue")
            .arg(queue)
            .arg("--settings-store")
            .arg(stores.join("settings.toml"))
            .arg("--session-store")
            .arg(stores.join("session.toml"))
            .arg("--hotlist-store")
            .arg(stores.join("hotlist.toml"))
            .arg("--connections-store")
            .arg(stores.join("connections.toml"))
            .arg("--saved-searches-store")
            .arg(stores.join("saved-searches.json"))
            .args(["--no-auto-reconnect", "--fake-credentials"])
            .env_remove("VISUAL")
            .env("EDITOR", stub_editor(stores))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (lines, output) = mpsc::channel();
        std::thread::spawn(move || {
            for line in stdout.lines() {
                if lines.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            input,
            output,
        }
    }

    fn send(&mut self, line: &str) {
        writeln!(self.input.as_mut().unwrap(), "{line}").unwrap();
    }

    fn line(&mut self, prefix: &str) -> String {
        let mut seen = Vec::new();
        loop {
            let line = match self.output.recv_timeout(Duration::from_secs(30)) {
                Ok(line) => line,
                Err(RecvTimeoutError::Disconnected) => {
                    let error = self.read_stderr();
                    panic!("CLI ended before {prefix:?}: {error}\nstdout: {seen:?}");
                }
                Err(RecvTimeoutError::Timeout) => {
                    panic!("CLI did not print {prefix:?}\nstdout: {seen:?}");
                }
            };
            if line.starts_with(prefix) {
                return line;
            }
            seen.push(line);
        }
    }

    fn sessions(&mut self, query: &str) -> Vec<EditSessionSnapshot> {
        self.send(query);
        serde_json::from_str(&self.line("[")).unwrap()
    }

    fn only_session(&mut self, query: &str, state: EditSessionState) -> EditSessionSnapshot {
        let mut sessions = self.sessions(query);
        assert_eq!(sessions.len(), 1, "{sessions:?}");
        let session = sessions.pop().unwrap();
        assert_eq!(session.state, state, "{session:?}");
        session
    }

    fn refuse(&mut self, id: &str, args: Value, expected: ApiErrorKind) {
        let command = json!({"Execute": {"id": id, "args": args}});
        self.send(&format!("command-refused {command}"));
        let line = self.line("command-refused: ");
        let error: ApiError = serde_json::from_str(&line["command-refused: ".len()..]).unwrap();
        assert_eq!(error.kind, expected, "{error:?}");
        assert!(error.action.is_some(), "{error:?}");
    }

    fn finish(mut self) {
        self.input.take();
        let error = self.read_stderr();
        assert!(self.child.wait().unwrap().success(), "{error}");
    }

    fn read_stderr(&mut self) -> String {
        let mut error = String::new();
        self.child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut error)
            .unwrap();
        error
    }
}

impl Drop for WorkspaceCli {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn select_archive_member(workspace: &mut WorkspaceCli) {
    for command in ["exec cursor.down", "exec nav.enter", "exec cursor.down"] {
        workspace.send(command);
    }
}

fn assert_session_removed(workspace: &mut WorkspaceCli, local: &Path) {
    assert!(workspace.sessions("edit-sessions --json").is_empty());
    assert!(!local.exists(), "editor copy still exists: {local:?}");
    assert!(
        !local.parent().unwrap().exists(),
        "private folder still exists"
    );
}

fn create_zip(path: &Path) {
    let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
    zip.start_file("config.txt", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(ORIGINAL).unwrap();
    zip.finish().unwrap();
}

fn zip_member_bytes(path: &Path) -> Vec<u8> {
    let mut archive = zip::ZipArchive::new(File::open(path).unwrap()).unwrap();
    let mut contents = Vec::new();
    archive
        .by_name("config.txt")
        .unwrap()
        .read_to_end(&mut contents)
        .unwrap();
    contents
}

#[test]
fn zip_edit_session_writes_back_and_removes_private_copy() {
    let root = tempfile::tempdir().unwrap();
    let stores = tempfile::tempdir().unwrap();
    let archive_path = root.path().join("test.zip");
    create_zip(&archive_path);

    let mut workspace = WorkspaceCli::start(root.path(), stores.path());
    select_archive_member(&mut workspace);
    workspace.send("exec file.edit");
    let clean = workspace.only_session("query edit-sessions --json", EditSessionState::Clean);
    let local = Path::new(&clean.temp_path);
    assert_eq!(local.file_name().unwrap(), "config.txt");
    assert_eq!(
        local.ancestors().nth(2).unwrap().canonicalize().unwrap(),
        stores.path().join("edit-sessions").canonicalize().unwrap()
    );
    assert_eq!(fs::read(local).unwrap(), ORIGINAL);
    fs::write(local, EDITED).unwrap();
    let dirty = workspace.only_session(
        "edit-sessions --json",
        EditSessionState::ModifiedPendingSync,
    );
    assert!(dirty.dirty);
    assert_eq!(dirty.id, clean.id);
    workspace.send("edit-sessions");
    let text = workspace.line("edit-session: ");
    for field in [
        "id=",
        "state=",
        "dirty=true",
        "conflict=false",
        "source_path=",
        "temp_path=",
        "last_error=",
    ] {
        assert!(text.contains(field), "{text}");
    }
    workspace.send(&format!("edit-session-sync {}", clean.id));
    workspace.send("wait");
    let synced = workspace.only_session("query edit-sessions --json", EditSessionState::Clean);
    assert!(!synced.dirty && synced.active_job_id.is_none());
    assert_eq!(zip_member_bytes(&archive_path), EDITED);
    workspace.send(&format!("edit-session-close {}", clean.id));
    assert_session_removed(&mut workspace, local);
    workspace.finish();
}

fn connect_sftp(workspace: &mut WorkspaceCli, server: &FixtureServer) {
    let args = json!({
        "host": server.addr().ip().to_string(),
        "port": server.addr().port(),
        "username": FIXTURE_USER,
        "password": FIXTURE_PASS,
        "insecure_accept_any_host_key": true,
        "store_secret": false,
        "pane": "left",
    });
    workspace.send(&format!("exec locations.connect {args}"));
    workspace.send("exec cursor.down");
}

#[test]
fn sftp_conflict_preserves_both_copies_until_forced_sync() {
    let root = tempfile::tempdir().unwrap();
    let stores = tempfile::tempdir().unwrap();
    let server = FixtureServer::start(&[("remote.txt", FixtureNode::File(ORIGINAL))]);
    let backing = server.root_path().join("remote.txt");
    let mut workspace = WorkspaceCli::start(root.path(), stores.path());
    connect_sftp(&mut workspace, &server);
    workspace.send("exec file.edit");
    let clean = workspace.only_session("query edit-sessions --json", EditSessionState::Clean);
    let local = Path::new(&clean.temp_path);
    assert_eq!(local.file_name().unwrap(), "remote.txt");
    assert_eq!(fs::read(local).unwrap(), ORIGINAL);
    fs::write(local, EDITED).unwrap();
    let dirty = workspace.only_session(
        "edit-sessions --json",
        EditSessionState::ModifiedPendingSync,
    );
    assert!(dirty.dirty);

    let external = b"independent remote changes\n";
    fs::write(&backing, external).unwrap();
    workspace.refuse(
        "edit_session.sync",
        json!({"id": clean.id}),
        ApiErrorKind::EditSessionConflict,
    );
    let conflict = workspace.only_session("edit-sessions --json", EditSessionState::Conflict);
    assert!(conflict.conflict && conflict.dirty && conflict.last_error.is_some());
    assert_eq!(fs::read(&backing).unwrap(), external);
    assert_eq!(fs::read(local).unwrap(), EDITED);

    workspace.send(&format!("edit-session-sync {} --force", clean.id));
    workspace.send("wait");
    let synced = workspace.only_session("edit-sessions --json", EditSessionState::Clean);
    assert!(!synced.conflict && synced.last_error.is_none());
    assert_eq!(fs::read(&backing).unwrap(), EDITED);

    fs::write(local, b"discard me\n").unwrap();
    workspace.send(&format!("edit-session-discard {}", clean.id));
    let reset = workspace.only_session("edit-sessions --json", EditSessionState::Clean);
    assert_eq!(fs::read(local).unwrap(), EDITED);
    assert_eq!(fs::read(&backing).unwrap(), EDITED);
    workspace.send(&format!(
        "invoke edit_session.close {}",
        json!({"id": reset.id})
    ));
    assert_session_removed(&mut workspace, local);
    workspace.finish();
}

#[test]
fn readonly_7z_member_refuses_without_materializing_an_edit_session() {
    let root = tempfile::tempdir().unwrap();
    let stores = tempfile::tempdir().unwrap();
    let source = stores.path().join("config.txt");
    fs::write(&source, ORIGINAL).unwrap();
    assert_ok(
        cli(stores.path())
            .arg("pack")
            .arg(source)
            .arg("--dest")
            .arg(root.path().join("test.7z"))
            .output()
            .unwrap(),
    );

    let mut workspace = WorkspaceCli::start(root.path(), stores.path());
    select_archive_member(&mut workspace);
    workspace.refuse("file.edit", json!({}), ApiErrorKind::EditorPathUnsupported);
    assert!(workspace.sessions("query edit-sessions --json").is_empty());
    let temp_root = stores.path().join("edit-sessions");
    assert!(!temp_root.exists() || fs::read_dir(temp_root).unwrap().next().is_none());
    workspace.finish();
}

fn settings(store: &Path, args: &[&str]) -> Output {
    cli(store.parent().unwrap())
        .args(["settings", "--store"])
        .arg(store)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn settings_preview_validate_and_persist_remote_edit_options() {
    let stores = tempfile::tempdir().unwrap();
    let store = stores.path().join("settings.toml");
    for (field, key, initial, new, expected, invalid) in [
        (
            "tools.remote_edit_sync_mode",
            "remote_edit_sync_mode",
            json!("prompt"),
            "auto",
            json!("auto"),
            "bogus",
        ),
        (
            "tools.remote_edit_max_bytes",
            "remote_edit_max_bytes",
            json!(67_108_864),
            "1048576",
            json!(1_048_576),
            "0",
        ),
    ] {
        let before = fs::read(&store).ok();
        let preview = assert_ok(settings(
            &store,
            &["set", field, new, "--dry-run", "--json"],
        ));
        let preview: Value = serde_json::from_str(&preview).unwrap();
        assert_eq!(
            preview,
            json!({"field": field, "before": initial, "value": expected, "dry_run": true})
        );
        assert_eq!(fs::read(&store).ok(), before, "dry run changed the store");

        let saved = assert_ok(settings(&store, &["set", field, new, "--json"]));
        assert_eq!(
            serde_json::from_str::<Value>(&saved).unwrap(),
            json!({"field": field, "value": expected, "dry_run": false})
        );
        let get = assert_ok(settings(&store, &["get", field, "--json"]));
        assert_eq!(
            serde_json::from_str::<Value>(&get).unwrap(),
            json!({"field": field, "value": expected})
        );
        assert_eq!(
            assert_ok(settings(&store, &["get", field])).trim_end(),
            format!("{field}={new}")
        );
        let persisted = fs::read_to_string(&store).unwrap();
        let document: toml::Value = toml::from_str(&persisted).unwrap();
        assert_eq!(
            serde_json::to_value(&document["tools"][key]).unwrap(),
            expected
        );
        let refusal = settings(&store, &["set", field, invalid, "--json"]);
        assert!(!refusal.status.success());
        let refusal: ApiError = serde_json::from_slice(&refusal.stderr).unwrap();
        assert_eq!(refusal.target.as_deref(), Some(field), "{refusal:?}");
        assert_eq!(fs::read_to_string(&store).unwrap(), persisted);
    }
}
