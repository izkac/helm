//! Fresh-process product loop for favorite menus, bindings and undo.
#![allow(clippy::expect_used, clippy::panic)]

use quickthorn_api::{ChordResolution, FavoriteMutationResult, HotlistWindow, Query, QueryResult};
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

struct Fixture {
    dir: tempfile::TempDir,
    root: PathBuf,
    favorites: PathBuf,
    keymap: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("fixture");
        let root = dir.path().join("root");
        fs::create_dir(&root).expect("root");
        let profile = dir.path().join("profile");
        #[cfg(not(target_os = "macos"))]
        let data = profile.clone();
        #[cfg(target_os = "macos")]
        let data = profile.join("Library/Application Support");
        let keymap = data.join("quickthorn/keymap.toml");
        fs::create_dir_all(keymap.parent().expect("keymap parent")).expect("profile");
        fs::write(&keymap, "# isolated lifecycle overrides\n").expect("empty overrides");
        Self {
            favorites: dir.path().join("favorites.toml"),
            root,
            keymap,
            dir,
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
        command.env_clear().envs(
            ["SystemRoot", "PATH", "TEMP", "TMP"]
                .into_iter()
                .filter_map(|key| std::env::var_os(key).map(|value| (key, value))),
        );
        for key in ["HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "LOCALAPPDATA"] {
            command.env(key, self.dir.path().join("profile"));
        }
        command
    }

    fn workspace(&self, name: &str) -> Workspace {
        let mut command = self.command();
        command
            .arg("workspace")
            .arg("--root")
            .arg(&self.root)
            .arg("--settings-store")
            .arg(self.dir.path().join("settings.toml"))
            .arg("--session-store")
            .arg(self.dir.path().join(format!("{name}-session.toml")))
            .arg("--connections-store")
            .arg(self.dir.path().join("connections.toml"))
            .arg("--hotlist-store")
            .arg(&self.favorites)
            .arg("--no-auto-reconnect")
            .arg("--fake-credentials")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        Workspace::start(command)
    }

    fn run(&self, args: &[&str]) -> String {
        let output = self
            .command()
            .args(args)
            .arg("--settings-store")
            .arg(self.dir.path().join("settings.toml"))
            .arg("--hotlist-store")
            .arg(&self.favorites)
            .output()
            .expect("standalone CLI");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).expect("stdout")
    }
}

struct Workspace {
    child: Child,
    input: Option<ChildStdin>,
    lines: Receiver<String>,
}

impl Workspace {
    fn start(mut command: Command) -> Self {
        let mut child = command.spawn().expect("workspace starts");
        let input = child.stdin.take();
        let stdout = child.stdout.take().expect("stdout");
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stdout).lines() {
                if sender.send(line.expect("stdout line")).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            input,
            lines,
        }
    }

    fn send(&mut self, directive: &str) -> String {
        let input = self.input.as_mut().expect("stdin");
        // The existing session query is a response barrier, including commands
        // that return no result or several intermediate result records.
        writeln!(input, "{directive}\nquery session").expect("directive");
        input.flush().expect("flush");
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut output = String::new();
        loop {
            let line = self
                .lines
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .expect("bounded workspace response");
            if line.starts_with("session: active_side=") {
                return output;
            }
            output.push_str(&line);
            output.push('\n');
        }
    }

    fn api(&mut self, query: Query) -> QueryResult {
        serde_json::from_value(record(
            &self.send(&format!("query-api {}", json!(query))),
            "result: ",
        ))
        .expect("typed query result")
    }

    fn page(&mut self) -> HotlistWindow {
        serde_json::from_value(record(&self.send("query hotlist"), "hotlist: ")).expect("page")
    }

    fn mutate(&mut self, command: &str, revision: &str, mutation: Value) -> FavoriteMutationResult {
        serde_json::from_value(record(
            &self.send(&format!(
                "exec {command} {}",
                json!({"expected_revision":revision,"mutation":mutation})
            )),
            "favorite-mutation: ",
        ))
        .expect("mutation receipt")
    }

    fn navigate(&mut self, path: &Path) {
        self.send(&format!("navigate {}", json!(canonical(path))));
    }

    fn resolve(&mut self, chord: &str) -> ChordResolution {
        match self.api(Query::ResolveChord {
            sequence: vec![chord.into()],
        }) {
            QueryResult::ChordResolution(resolution) => resolution,
            other => panic!("resolution: {other:?}"),
        }
    }

    fn execute_binding(&mut self, chord: &str, favorite: &str, destination: &Path) {
        let resolution = self.resolve(chord);
        assert_eq!(
            resolution,
            ChordResolution::Command {
                id: "hotlist.go".into(),
                args: json!({"id":favorite})
            }
        );
        let ChordResolution::Command { id, args } = resolution else {
            panic!("binding")
        };
        let output = self.send(&format!(
            "command {}",
            json!(quickthorn_api::Command::Execute {
                id,
                args,
                binding_chord: Some(chord.into()),
            })
        ));
        let QueryResult::FolderOpen(mut opened) =
            serde_json::from_value(record(&output, "result: ")).expect("open receipt")
        else {
            panic!("folder open")
        };
        let deadline = Instant::now() + Duration::from_secs(20);
        while opened.status == quickthorn_api::FolderWorkStatus::Pending {
            assert!(Instant::now() < deadline, "folder open timed out");
            let QueryResult::FolderOpen(current) = self.api(Query::FolderOpen {
                intent: opened.intent.clone(),
            }) else {
                panic!("folder status")
            };
            opened = current;
        }
        assert_eq!(opened.status, quickthorn_api::FolderWorkStatus::Opened);
        assert!(opened.error.is_none());
        self.send("wait");
        self.assert_listing(destination, "arrived.txt");
    }

    fn assert_listing(&mut self, path: &Path, file: &str) {
        let QueryResult::Workspace(snapshot) = self.api(Query::Workspace) else {
            panic!("workspace")
        };
        let tab = snapshot.left.active_tab;
        assert_eq!(snapshot.active_side, quickthorn_api::PaneSide::Left);
        assert_eq!(
            snapshot
                .left
                .tabs
                .iter()
                .find(|item| item.tab == tab)
                .expect("active tab")
                .path
                .as_ref()
                .expect("path")
                .as_str(),
            canonical(path)
        );
        let QueryResult::Window(window) = self.api(Query::ListWindow {
            tab,
            offset: 0,
            len: 50,
        }) else {
            panic!("listing")
        };
        let has_parent = path.parent().is_some();
        assert_eq!(
            window.rows.iter().filter(|row| row.is_parent).count(),
            usize::from(has_parent)
        );
        let mut expected = vec![file];
        if has_parent {
            let parent = &window.rows[0];
            assert!(parent.is_parent);
            assert_eq!(parent.name, "..");
            assert_eq!(parent.size, 0);
            assert!(parent.is_dir);
            assert!(parent.entry_token.is_none());
            expected.insert(0, "..");
        }
        assert_eq!(
            window
                .rows
                .iter()
                .map(|row| row.name.as_str())
                .collect::<Vec<_>>(),
            expected
        );
    }

    fn finish(mut self) {
        drop(self.input.take());
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(status) = self.child.try_wait().expect("exit status") {
                let mut stderr = String::new();
                self.child
                    .stderr
                    .take()
                    .expect("stderr")
                    .read_to_string(&mut stderr)
                    .expect("stderr text");
                assert!(status.success(), "{status}: {stderr}");
                return;
            }
            assert!(Instant::now() < deadline, "workspace exit timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn canonical(path: &Path) -> String {
    quickthorn_vfs::VPath::from_os_path(&fs::canonicalize(path).expect("canonical fixture"))
        .expect("VFS path")
        .display()
}

fn record(stdout: &str, prefix: &str) -> Value {
    serde_json::from_str(
        stdout
            .lines()
            .find_map(|line| line.strip_prefix(prefix))
            .expect("record"),
    )
    .expect("JSON record")
}

fn binding(stdout: &str, chord: &str) -> (Value, Value) {
    let row = stdout
        .lines()
        .find(|line| line.starts_with("hotlist.go "))
        .expect("hotlist.go row");
    let fields: Vec<_> = row.split('\t').collect();
    assert!(fields[0].split_whitespace().any(|value| value == chord));
    assert_eq!(fields.len(), 3);
    let args: Value =
        serde_json::from_str(fields[1].strip_prefix("args=").expect("args")).expect("args JSON");
    let targets: Value = serde_json::from_str(fields[2].strip_prefix("targets=").expect("targets"))
        .expect("targets JSON");
    (args[chord].clone(), targets[chord].clone())
}

#[test]
fn fresh_process_favorite_menu_binding_remove_undo_reset_lifecycle() {
    let f = Fixture::new();
    fs::write(f.root.join("origin.txt"), "origin").expect("origin contents");
    let saved = f.dir.path().join("saved");
    let ungrouped = f.dir.path().join("ungrouped");
    let recent = f.dir.path().join("recent");
    for path in [&saved, &ungrouped, &recent] {
        fs::create_dir(path).expect("destination");
    }
    fs::write(saved.join("arrived.txt"), "destination").expect("destination contents");
    let store = quickthorn_core::FavoriteStore::at(&f.favorites);
    for (name, path) in [
        ("Grouped favorite", &saved),
        ("Ungrouped favorite", &ungrouped),
    ] {
        store
            .upsert(
                name,
                quickthorn_vfs::VPath::from_os_path(&fs::canonicalize(path).expect("path"))
                    .expect("VFS path"),
            )
            .expect("seed distinct targets");
    }
    let mut seed = f.workspace("seed");
    let page = seed.page();
    let group = seed.mutate(
        "hotlist.group_save",
        &page.revision,
        json!({"kind":"save_group","group":{"id":"","name":"Work"}}),
    );
    let grouped = seed.page();
    let mut favorite = store.load().expect("records").entries()[0].clone();
    favorite.group_id = Some(grouped.groups[0].id.clone());
    favorite.quick_key = Some(3);
    seed.mutate(
        "hotlist.edit",
        &group.revision,
        json!({"kind":"edit","record":favorite}),
    );
    let expected = seed.page();
    let chord = "Ctrl+F";
    let lower = seed.resolve(chord);
    assert!(
        matches!(&lower, ChordResolution::Command { id, args } if id != "hotlist.go" && args.is_null())
    );
    seed.finish();

    let initial_overrides = fs::read(&f.keymap).expect("overrides");
    let favorites_before_preview = fs::read(&f.favorites).expect("favorites");
    let args = json!({"id":favorite.id}).to_string();
    let preview = record(
        &f.run(&["keymap", "preview", chord, "hotlist.go", "--args", &args]),
        "binding-preview: ",
    );
    assert_eq!(
        preview["target"],
        json!({"kind":"favorite","id":favorite.id,"name":favorite.name})
    );
    let ChordResolution::Command { id: lower_id, .. } = &lower else {
        panic!("lower binding")
    };
    assert_eq!(
        preview["compositions"]
            .as_array()
            .expect("compositions")
            .iter()
            .map(|composition| composition["composition"]
                .as_str()
                .expect("composition name"))
            .collect::<Vec<_>>(),
        ["desktop", "terminal"]
    );
    for composition in preview["compositions"].as_array().expect("compositions") {
        assert!(composition["displaced_bindings"]
            .as_array()
            .expect("displacements")
            .iter()
            .any(|binding| binding["command"] == *lower_id));
    }
    assert_eq!(fs::read(&f.keymap).expect("overrides"), initial_overrides);
    assert_eq!(
        fs::read(&f.favorites).expect("favorites"),
        favorites_before_preview
    );
    f.run(&["keymap", "set", chord, "hotlist.go", "--args", &args]);
    let bound_overrides = fs::read(&f.keymap).expect("persisted binding");
    assert_ne!(bound_overrides, initial_overrides);
    let persisted = fs::read_to_string(&f.keymap).expect("TOML overrides");
    assert!(
        persisted.contains(chord)
            && persisted.contains("hotlist.go")
            && persisted.contains(&favorite.id)
    );
    assert_eq!(
        binding(&f.run(&["keymap", "list"]), chord),
        (json!({"id":favorite.id}), preview["target"].clone())
    );

    let mut cli = f.workspace("lifecycle");
    let mut bound_expected = expected.clone();
    bound_expected.entries[0].bindings = vec![chord.into()];
    assert_eq!(cli.page(), bound_expected);
    // Recents belong to the live workspace: seed them through real navigation.
    cli.navigate(&recent);
    cli.navigate(&saved);
    cli.navigate(&f.root);
    let menu = record(
        &cli.send("query favorites-quick-menu left"),
        "folder-quick-menu: ",
    );
    assert_eq!(menu["store_revision"], expected.revision);
    assert_eq!(menu["store"]["kind"], "loaded");
    let favorite_count = expected.entries.len() as u64;
    assert_eq!(menu["favorites_total"], favorite_count);
    assert_eq!(menu["favorites_shown"], favorite_count);
    assert_eq!(menu["favorites_omitted"], 0);
    let sections = menu["sections"].as_array().expect("sections");
    assert_eq!(
        sections
            .iter()
            .map(|section| section["kind"].as_str().expect("kind"))
            .collect::<Vec<_>>(),
        ["ungrouped", "group", "recent"]
    );
    assert_eq!(sections[0]["rows"][0]["id"], expected.entries[1].id);
    assert_eq!(sections[1]["name"], "Work");
    assert_eq!(sections[1]["rows"][0]["id"], favorite.id);
    assert_eq!(sections[1]["rows"][0]["bindings"], json!([chord]));
    assert_eq!(
        menu["quick_keys"],
        json!([{"slot":3,"id":favorite.id,"name":favorite.name}])
    );
    assert_eq!(
        sections[2]["rows"].as_array().expect("recents").len(),
        [&recent].len()
    );
    assert_eq!(sections[2]["rows"][0]["path"], canonical(&recent));
    assert_eq!(
        record(&cli.send("query pane-chrome left"), "pane-chrome: ").get("saved_folder"),
        Some(&Value::Null)
    );
    cli.execute_binding(chord, &favorite.id, &saved);
    let chrome = record(&cli.send("query pane-chrome left"), "pane-chrome: ");
    assert_eq!(
        chrome["saved_folder"],
        json!({"kind":"saved","id":favorite.id,"name":favorite.name,"group":"Work","other_names":[],"other_count":0})
    );

    let removed = cli.mutate(
        "hotlist.remove",
        &expected.revision,
        json!({"kind":"remove","id":favorite.id}),
    );
    assert!(removed.changed);
    let missing_page = cli.page();
    assert_eq!(missing_page.total, favorite_count - 1);
    assert!(!missing_page
        .entries
        .iter()
        .any(|entry| entry.id == favorite.id));
    assert_eq!(
        binding(&f.run(&["commands", "list"]), chord),
        (
            json!({"id":favorite.id}),
            json!({"kind":"missing","id":favorite.id})
        )
    );
    assert_eq!(
        cli.resolve(chord),
        ChordResolution::Command {
            id: "hotlist.go".into(),
            args: json!({"id":favorite.id})
        }
    );
    assert_eq!(
        fs::read(&f.keymap).expect("binding survives removal"),
        bound_overrides
    );
    assert_eq!(
        record(&cli.send("query pane-chrome left"), "pane-chrome: ").get("saved_folder"),
        Some(&Value::Null)
    );
    let undone = cli.mutate(
        "hotlist.undo",
        &removed.revision,
        json!({"kind":"undo","token":removed.undo_token.expect("actual undo token")}),
    );
    assert!(undone.changed);
    let restored = cli.page();
    // The binding open above records machine-local health/identity
    // asynchronously; Undo restores the favorite metadata, not observations.
    let metadata = |entries: &[quickthorn_api::HotlistEntry]| {
        let mut entries = entries.to_vec();
        for entry in &mut entries {
            entry.health = None;
            entry.identity = None;
        }
        entries
    };
    assert_eq!(
        metadata(&restored.entries),
        metadata(&bound_expected.entries)
    );
    assert_eq!(restored.revision, undone.revision);
    cli.navigate(&f.root);
    cli.assert_listing(&f.root, "origin.txt");
    cli.execute_binding(chord, &favorite.id, &saved);
    assert_eq!(
        fs::read(&f.keymap).expect("binding survives undo"),
        bound_overrides
    );
    cli.finish();

    let reset_output = f
        .command()
        .args(["keymap", "reset", "--chord", chord])
        .output()
        .expect("reset CLI");
    assert!(
        reset_output.status.success(),
        "{}",
        String::from_utf8_lossy(&reset_output.stderr)
    );
    let reset = fs::read_to_string(&f.keymap).expect("reset overrides");
    assert!(!reset.contains(chord) && !reset.contains(&favorite.id));
    let mut restarted = f.workspace("reset");
    assert_eq!(restarted.resolve(chord), lower);
    assert_eq!(
        metadata(&restarted.page().entries),
        metadata(&expected.entries)
    );
    restarted.finish();
}
