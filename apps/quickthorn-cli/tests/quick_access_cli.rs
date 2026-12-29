//! Standalone binding administration uses real stores without a workspace.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use serde_json::{json, Value};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

struct Fixture {
    dir: tempfile::TempDir,
    root: PathBuf,
    settings: PathBuf,
    keymap: PathBuf,
    favorites: PathBuf,
    id: String,
    other_id: String,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("fixture");
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let favorites = dir.path().join("favorites.toml");
        let store = quickthorn_core::HotlistStore::at(&favorites);
        let path =
            quickthorn_vfs::VPath::from_os_path(&std::fs::canonicalize(&root).unwrap()).unwrap();
        let first = store.upsert("First \"favorite\"", path.clone()).unwrap();
        let id = first.entries()[0].id.clone();
        let other = root.join("other");
        std::fs::create_dir(&other).unwrap();
        let other_path =
            quickthorn_vfs::VPath::from_os_path(&std::fs::canonicalize(other).unwrap()).unwrap();
        let second = store.upsert("Second favorite", other_path).unwrap();
        let other_id = second
            .entries()
            .iter()
            .find(|entry| entry.id != id)
            .unwrap()
            .id
            .clone();
        Self {
            root,
            settings: dir.path().join("settings.toml"),
            keymap: dir.path().join("keymap.toml"),
            favorites,
            id,
            other_id,
            dir,
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
        for key in ["HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "LOCALAPPDATA"] {
            command.env(key, self.dir.path());
        }
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        // A standalone binding operation has no reason to create a temp root.
        let blocked = self.dir.path().join("not-a-temp-directory");
        std::fs::write(&blocked, b"file").unwrap();
        self.command()
            .env("TEMP", &blocked)
            .env("TMP", &blocked)
            .args(args)
            .arg("--settings-store")
            .arg(&self.settings)
            .arg("--keymap-store")
            .arg(&self.keymap)
            .arg("--hotlist-store")
            .arg(&self.favorites)
            .output()
            .unwrap()
    }

    fn set(&self, chord: &str, args: &Value) -> Output {
        self.run(&[
            "keymap",
            "set",
            chord,
            "hotlist.go",
            "--args",
            &args.to_string(),
        ])
    }

    fn seed_bindings(&self) {
        std::fs::write(
            &self.keymap,
            format!(
                "[[binding]]\nchord='Ctrl+Alt+R'\ncommand='hotlist.go'\nargs={{id='{}'}}\n\
             [[binding]]\nchord='Ctrl+Alt+S'\ncommand='hotlist.go'\nargs={{id='{}'}}\n\
             [[binding]]\nchord='Ctrl+Alt+T'\ncommand='hotlist.go'\nargs={{id='removed'}}\n",
                self.id, self.other_id
            ),
        )
        .unwrap();
    }
}

fn success(output: Output) -> String {
    assert!(
        output.status.success(),
        "exit {:?}: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn record(stdout: &str, prefix: &str) -> Value {
    serde_json::from_str(
        stdout
            .lines()
            .find_map(|line| line.strip_prefix(prefix))
            .expect("record"),
    )
    .unwrap()
}

fn columns(stdout: &str, id: &str) -> (String, Value, Value) {
    let line = stdout
        .lines()
        .find(|line| line.starts_with(&format!("{id} ")))
        .expect("command row");
    let mut fields = line.split('\t');
    let chords = fields.next().unwrap().to_owned();
    let args = serde_json::from_str(
        fields
            .next()
            .expect("argument column")
            .strip_prefix("args=")
            .unwrap(),
    )
    .unwrap();
    let targets = serde_json::from_str(
        fields
            .next()
            .expect("target column")
            .strip_prefix("targets=")
            .unwrap(),
    )
    .unwrap();
    assert!(fields.next().is_none());
    (chords, args, targets)
}

#[test]
fn safe_capture_persists_and_both_lists_correlate_each_chord_args_and_target() {
    let f = Fixture::new();
    let favorites_before = std::fs::read(&f.favorites).unwrap();
    success(f.set("Ctrl+Alt+R", &json!({"id": f.id})));
    success(f.set("Meta+K,H", &json!({"id": f.other_id})));
    let map = quickthorn_core::default_keymap_from_attached_stores_with_variant(
        quickthorn_core::KeymapSources {
            settings: Some(&quickthorn_core::SettingsStore::at(&f.settings)),
            user: Some(&quickthorn_core::UserKeymapStore::at(&f.keymap)),
        },
        quickthorn_core::KeymapVariant::Base,
    )
    .unwrap()
    .keymap;
    let rebound = map
        .bindings()
        .find(|(_, binding)| binding.args == json!({"id":f.other_id}))
        .unwrap()
        .1;
    assert_eq!(rebound.args, json!({"id": f.other_id}));
    let keymap = success(f.run(&["keymap", "list"]));
    let commands = success(f.run(&["commands", "list"]));
    assert_eq!(keymap, commands);
    let (chords, args, targets) = columns(&keymap, "hotlist.go");
    assert_eq!(chords, "hotlist.go Ctrl+Alt+R Ctrl+D Meta+K, H");
    assert_eq!(args["Ctrl+Alt+R"], json!({"id": f.id}));
    assert_eq!(args["Meta+K, H"], json!({"id": f.other_id}));
    assert_eq!(
        targets["Ctrl+Alt+R"],
        json!({"kind":"favorite","id":f.id,"name":"First \"favorite\""})
    );
    assert_eq!(targets["Meta+K, H"]["name"], "Second favorite");
    assert!(targets["Ctrl+D"].is_null());
    assert_eq!(std::fs::read(&f.favorites).unwrap(), favorites_before);
}

#[test]
fn lists_distinguish_loaded_missing_and_unavailable_and_preserve_argument_objects() {
    let f = Fixture::new();
    f.seed_bindings();
    for family in ["keymap", "commands"] {
        let (_, args, target) = columns(&success(f.run(&[family, "list"])), "hotlist.go");
        assert_eq!(args["Ctrl+Alt+R"], json!({"id":f.id}));
        assert_eq!(target["Ctrl+Alt+R"]["kind"], "favorite");
        assert_eq!(
            target["Ctrl+Alt+T"],
            json!({"kind":"missing","id":"removed"})
        );
    }
    std::fs::write(&f.favorites, b"invalid = [").unwrap();
    for family in ["keymap", "commands"] {
        let (_, args, target) = columns(&success(f.run(&[family, "list"])), "hotlist.go");
        assert_eq!(args["Ctrl+Alt+R"], json!({"id":f.id}));
        assert_eq!(target["Ctrl+Alt+R"]["kind"], "unavailable");
        assert!(target["Ctrl+Alt+R"]["diagnostic"].as_str().unwrap().len() > 5);
        assert_eq!(target["Ctrl+Alt+T"]["kind"], "unavailable");
    }
    std::fs::remove_file(&f.favorites).unwrap();
    let (_, _, targets) = columns(&success(f.run(&["commands", "list"])), "hotlist.go");
    assert_eq!(targets["Ctrl+Alt+R"]["kind"], "missing");
}

#[test]
fn preview_is_read_only_reports_both_maps_and_same_command_displacements() {
    let f = Fixture::new();
    f.seed_bindings();
    let before = std::fs::read(&f.keymap).unwrap();
    let favorites_before = std::fs::read(&f.favorites).unwrap();
    let args = json!({"id":f.other_id}).to_string();
    let preview = record(
        &success(f.run(&[
            "keymap",
            "preview",
            "Ctrl+Alt+R",
            "hotlist.go",
            "--args",
            &args,
        ])),
        "binding-preview: ",
    );
    assert_eq!(preview["target"]["name"], "Second favorite");
    assert_eq!(preview["host_warnings"], json!([]));
    for (index, composition) in ["desktop", "terminal"].into_iter().enumerate() {
        let map = &preview["compositions"][index];
        assert_eq!(map["composition"], composition);
        assert_eq!(map["displaced_bindings"][0]["command"], "hotlist.go");
        assert_eq!(
            map["displaced_bindings"][0]["binding"]["args"],
            json!({"id":f.id})
        );
    }
    let f2 = record(
        &success(f.run(&["keymap", "preview", "F2", "hotlist.quick_menu"])),
        "binding-preview: ",
    );
    // UX-13: the desktop composition's F2 is the default rename alias.
    assert_eq!(
        f2["compositions"][0]["displaced_bindings"][0]["command"],
        "file.rename"
    );
    assert_eq!(
        f2["compositions"][1]["displaced_bindings"][0]["command"],
        "queue.panel_open"
    );
    let unsupported = record(
        &success(f.run(&[
            "keymap",
            "preview",
            "Ctrl+Alt+R",
            "hotlist.go",
            "--args",
            r#"{"name":"First favorite"}"#,
        ])),
        "binding-preview: ",
    );
    assert_eq!(unsupported["target"]["kind"], "unsupported");
    for proposal in [
        ["Ctrl+Alt+R", "hotlist.go", "{"],
        ["Ctrl+NotAKey", "hotlist.go", "null"],
        ["Ctrl+Alt+R", "no.such.command", "null"],
        [
            "Ctrl+Alt+R",
            "hotlist.go",
            r#"{"id":"x","unexpected":true}"#,
        ],
    ] {
        let output = f.run(&[
            "keymap",
            "preview",
            proposal[0],
            proposal[1],
            "--args",
            proposal[2],
        ]);
        assert!(!output.status.success());
    }
    assert_eq!(std::fs::read(&f.keymap).unwrap(), before);
    assert_eq!(std::fs::read(&f.favorites).unwrap(), favorites_before);
    let output = success(f.set("Ctrl+Alt+R", &json!({"id":f.other_id})));
    let displaced = record(&output, "displaced-bindings: ");
    assert_eq!(displaced[0]["binding"]["args"], json!({"id":f.id}));
}

#[test]
fn typed_refusals_preserve_store_bytes_and_null_legacy_survives_unavailable_favorites() {
    let f = Fixture::new();
    f.seed_bindings();
    let before = std::fs::read(&f.keymap).unwrap();
    let favorites_before = std::fs::read(&f.favorites).unwrap();
    for (chord, command, args, error) in [
        ("Ctrl+Alt+R", "hotlist.go", "{", "invalid binding args JSON"),
        (
            "Ctrl+Alt+R",
            "hotlist.go",
            r#"{"id":"removed"}"#,
            "FavoriteNotFound",
        ),
        (
            "Ctrl+Alt+R",
            "hotlist.go",
            r#"{"id":"removed","path":"/"}"#,
            "InvalidArguments",
        ),
        (
            "A",
            "hotlist.go",
            &json!({"id":f.id}).to_string(),
            "InvalidChord",
        ),
        (
            "Ctrl+NotAKey",
            "hotlist.go",
            &json!({"id":f.id}).to_string(),
            "InvalidChord",
        ),
        ("Ctrl+Alt+R", "no.such.command", "null", "UnknownCommand"),
    ] {
        let output = f.run(&["keymap", "set", chord, command, "--args", args]);
        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr).starts_with(error),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(std::fs::read(&f.keymap).unwrap(), before);
        assert_eq!(std::fs::read(&f.favorites).unwrap(), favorites_before);
    }
    std::fs::write(&f.favorites, b"invalid = [").unwrap();
    let output = f.set("Ctrl+Alt+R", &json!({"id":f.id}));
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).starts_with("HotlistSyntax"));
    assert_eq!(std::fs::read(&f.keymap).unwrap(), before);
    let preview = record(
        &success(f.run(&[
            "keymap",
            "preview",
            "Ctrl+Alt+R",
            "hotlist.go",
            "--args",
            &json!({"id":f.id}).to_string(),
        ])),
        "binding-preview: ",
    );
    assert_eq!(preview["target"]["kind"], "unavailable");
    success(f.set("Ctrl+Alt+R", &Value::Null));
    assert_ne!(std::fs::read(&f.keymap).unwrap(), before);
    assert_eq!(std::fs::read(&f.favorites).unwrap(), b"invalid = [");
}

#[test]
fn workspace_named_quick_menu_and_chrome_expose_real_cached_favorites() {
    let f = Fixture::new();
    let mut child = f
        .command()
        .arg("workspace")
        .arg("--root")
        .arg(&f.root)
        .arg("--settings-store")
        .arg(&f.settings)
        .arg("--session-store")
        .arg(f.dir.path().join("session.toml"))
        .arg("--connections-store")
        .arg(f.dir.path().join("connections.toml"))
        .arg("--hotlist-store")
        .arg(&f.favorites)
        .arg("--no-auto-reconnect")
        .arg("--fake-credentials")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"query session\nquery path left\nquery favorites-quick-menu right\nquery pane-chrome right\nquery path left\nquery session\n").unwrap();
    let stdout = success(child.wait_with_output().unwrap());
    let menu = record(&stdout, "folder-quick-menu: ");
    assert_eq!(menu["favorites_total"], 2);
    assert!(menu["sections"][0]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["id"] == f.id));
    let chrome = record(&stdout, "pane-chrome: ");
    assert_eq!(chrome["pane"], "right");
    assert_eq!(chrome["saved_folder"]["kind"], "saved");
    let paths: Vec<_> = stdout
        .lines()
        .filter(|line| line.starts_with("path: "))
        .collect();
    assert_eq!(paths.len(), 2);
    assert_eq!(paths[0], paths[1]);
    let active: Vec<_> = stdout
        .lines()
        .filter(|line| line.starts_with("session: active_side="))
        .collect();
    assert_eq!(
        active,
        ["session: active_side=left", "session: active_side=left"]
    );
}
