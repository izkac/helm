//! Go to search product loop (go-to-search task 3.1): recent folders kept
//! across processes, clear and off, loose matches and saved connections,
//! driven through fresh `quickthorn-cli workspace` processes.
#![cfg(feature = "dev-fixtures")]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use quickthorn_api::{ConnectionKind, FolderSearchRow, FolderSearchWindow};
use serde_json::json;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const RECENTS: &str = "recent-folders.toml";

struct Fixture {
    stores: tempfile::TempDir,
    // Recents keep only folders on local fixed drives, so these live outside
    // the platform temporary roots.
    folders: tempfile::TempDir,
}

fn canonical(path: &Path) -> String {
    quickthorn_vfs::VPath::from_os_path(&fs::canonicalize(path).unwrap())
        .unwrap()
        .display()
}

fn navigate(path: &Path) -> String {
    format!("navigate {}\n", json!(canonical(path)))
}

fn query(text: &str, source: &str) -> String {
    format!(
        "query folders {}\n",
        json!({"mode":"browse","generation":1,"text":text,"source":source,"offset":0,"len":50,"expected_revision":null})
    )
}

impl Fixture {
    fn new() -> Self {
        let fixture = Self {
            stores: tempfile::tempdir().unwrap(),
            folders: tempfile::Builder::new()
                .prefix("quickthorn-recent-folders-")
                .tempdir_in(env!("CARGO_MANIFEST_DIR"))
                .unwrap(),
        };
        for directory in ["home", "data", "local", "config"] {
            fs::create_dir(fixture.path(directory)).unwrap();
        }
        fs::write(
            fixture.path("settings.toml"),
            "version = 1\n[navigation]\nrecord_recent_folders = true\n",
        )
        .unwrap();
        let drives = json!([{"root":fixture.folders.path(),"kind":"local","media":"fixed","label":"local","access":"reachable"}]);
        fs::write(fixture.path("drives.json"), drives.to_string()).unwrap();
        fixture
    }

    fn path(&self, name: &str) -> PathBuf {
        self.stores.path().join(name)
    }

    fn folder(&self, name: &str) -> PathBuf {
        let path = self.folders.path().join(name);
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn binary(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
        command
            .env_clear()
            .envs(
                ["SystemRoot", "TEMP", "TMP", "PATH"]
                    .into_iter()
                    .filter_map(|key| std::env::var_os(key).map(|value| (key, value))),
            )
            .env("HOME", self.path("home"))
            .env("USERPROFILE", self.path("home"))
            .env("XDG_DATA_HOME", self.path("data"))
            .env("LOCALAPPDATA", self.path("local"))
            .env("XDG_CONFIG_HOME", self.path("config"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    /// One fresh workspace process running `script`, then quitting.
    fn browse(&self, script: &str) -> String {
        let mut command = self.binary();
        command
            .arg("workspace")
            .arg("--root")
            .arg(self.folders.path())
            .arg("--suggestions-store")
            .arg(self.path("folder-suggestions.toml"))
            .arg("--settings-store")
            .arg(self.path("settings.toml"))
            .arg("--hotlist-store")
            .arg(self.path("hotlist.toml"))
            .arg("--session-store")
            .arg(self.path("session.toml"))
            .arg("--connections-store")
            .arg(self.path("connections.toml"))
            .arg("--saved-searches-store")
            .arg(self.path("searches.json"))
            .arg("--drives-fixture")
            .arg(self.path("drives.json"))
            .arg("--no-auto-reconnect")
            .arg("--fake-credentials");
        stdout(run(command, &format!("{script}quit\n")))
    }

    fn rows(&self, text: &str, source: &str) -> Vec<FolderSearchRow> {
        let out = self.browse(&query(text, source));
        let page: FolderSearchWindow = record(&out, "folders");
        page.rows
    }

    fn recent_paths(&self) -> Vec<String> {
        let prefix = canonical(self.folders.path());
        self.rows("", "recent")
            .into_iter()
            .map(|row| row.path.as_str().to_owned())
            .filter(|path| path.starts_with(&prefix) && path != &prefix)
            .collect()
    }
}

fn run(mut command: Command, script: &str) -> Output {
    let mut child = command.spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(script.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "status={} stderr={} stdout={}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    output
}

fn stdout(output: Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn record<T: serde::de::DeserializeOwned>(out: &str, prefix: &str) -> T {
    let prefix = format!("{prefix}: ");
    out.lines()
        .find_map(|line| line.strip_prefix(prefix.as_str()))
        .map(|json| serde_json::from_str(json).unwrap())
        .unwrap_or_else(|| panic!("no `{prefix}` record in {out}"))
}

#[test]
fn recents_survive_restart_newest_first_and_clear_deletes_them() {
    let fixture = Fixture::new();
    let folders = ["alpha", "bravo", "charlie"].map(|name| fixture.folder(name));
    fixture.browse(&folders.iter().map(|f| navigate(f)).collect::<String>());
    assert!(fixture.path(RECENTS).exists(), "saved on exit");

    let expected: Vec<_> = folders.iter().rev().map(|f| canonical(f)).collect();
    assert_eq!(
        fixture.recent_paths(),
        expected,
        "new process, newest first"
    );

    let out = fixture.browse("exec folders.recent_clear null\n");
    let cleared: serde_json::Value = record(&out, "recent-folders-cleared");
    assert_eq!(cleared, json!({"kind":"deleted"}));
    assert!(!fixture.path(RECENTS).exists(), "file deleted");
    assert!(fixture.recent_paths().is_empty(), "a new process sees none");
}

#[test]
fn turning_recents_off_from_settings_deletes_the_file() {
    let fixture = Fixture::new();
    fixture.browse(&navigate(&fixture.folder("alpha")));
    assert!(fixture.path(RECENTS).exists());

    let mut command = fixture.binary();
    command
        .arg("settings")
        .arg("--store")
        .arg(fixture.path("settings.toml"))
        .arg("--suggestions-store")
        .arg(fixture.path("folder-suggestions.toml"))
        .args(["set", "navigation.record_recent_folders", "false", "--json"]);
    let out: serde_json::Value = serde_json::from_str(&stdout(run(command, ""))).unwrap();
    assert_eq!(
        out["suggestions"]["SuggestionSettingsUpdated"]["recent_folders"],
        json!({"kind":"deleted"}),
        "{out}"
    );
    assert!(!fixture.path(RECENTS).exists());
}

#[test]
fn loose_matches_follow_direct_ones() {
    let fixture = Fixture::new();
    let loose = fixture.folder("charlie-delta");
    let direct = fixture.folder("chd-files");
    fixture.browse(&format!("{}{}", navigate(&loose), navigate(&direct)));

    let paths: Vec<_> = fixture
        .rows("chd", "all")
        .into_iter()
        .map(|row| row.path.as_str().to_owned())
        .collect();
    // The fixture root also matches loosely through its full path.
    assert_eq!(paths[..2], [canonical(&direct), canonical(&loose)]);
}

#[test]
fn saved_connection_is_found_by_nickname_without_connecting() {
    let fixture = Fixture::new();
    let saved = quickthorn_core::ConnectionStore::at(fixture.path("connections.toml"))
        .create(quickthorn_core::SavedConnection {
            id: String::new(),
            nickname: "nas-backup".into(),
            kind: quickthorn_core::ConnectionKind::Sftp,
            host: "files.example".into(),
            port: 22,
            username: "me".into(),
            remote_root: None,
            share: None,
            auto_reconnect: false,
            auth: Default::default(),
        })
        .unwrap();

    let out = fixture.browse(&format!(
        "{}query connection-attempts\n",
        query("nas-backup", "all")
    ));
    let page: FolderSearchWindow = record(&out, "folders");
    let row = page
        .rows
        .iter()
        .find(|row| row.connection.is_some())
        .unwrap_or_else(|| panic!("no connection row in {out}"));
    assert_eq!(row.name, "nas-backup");
    assert_eq!(
        row.target,
        quickthorn_api::FavoriteTarget::SavedConnection {
            connection_id: saved.id,
            relative_path: String::new(),
        }
    );
    let connection = row.connection.as_ref().unwrap();
    assert_eq!(connection.kind, ConnectionKind::Sftp);
    assert!(!connection.connected);
    let attempts: serde_json::Value = record(&out, "connection-attempts");
    assert_eq!(
        attempts.to_string().matches("\"pending_total\":0").count(),
        1,
        "{attempts}"
    );
    assert_eq!(
        attempts.to_string().matches("\"terminal_total\":0").count(),
        1,
        "{attempts}"
    );
}
