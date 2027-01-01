//! Alias preview/commit through the real, isolated workspace stdin entry point.
//! Transfer confirmation uses the same live source capture across stale refusals.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use quickthorn_api::{AliasPathExpectation, FavoriteMutation, FavoritePlace, FavoriteRecord};
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

struct Fixture {
    _temp: tempfile::TempDir,
    source: PathBuf,
    base: PathBuf,
    changed: PathBuf,
    stores: PathBuf,
    queue: PathBuf,
}

fn local(path: &Path) -> quickthorn_api::FavoriteTarget {
    quickthorn_core::favorite_local_target(
        &quickthorn_vfs::VPath::from_os_path(&fs::canonicalize(path).unwrap()).unwrap(),
    )
}

fn canonical(path: &Path) -> String {
    quickthorn_vfs::VPath::from_os_path(&fs::canonicalize(path).unwrap())
        .unwrap()
        .display()
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let base = temp.path().join("project");
        let changed = temp.path().join("replacement");
        let stores = temp.path().join("stores");
        let queue = temp.path().join("queue");
        for path in [&source, &base, &changed, &stores, &queue] {
            fs::create_dir(path).unwrap();
        }
        fs::create_dir(source.join("@types")).unwrap();
        fs::write(source.join("marked.txt"), b"keep my selection").unwrap();
        fs::write(source.join("@types/literal.txt"), b"literal child").unwrap();
        for root in [&base, &changed] {
            fs::create_dir(root.join("src")).unwrap();
        }
        for (name, bytes) in [
            ("alpha.rs", b"first rust hit".as_slice()),
            ("beta.rs", b"second distinct rust hit".as_slice()),
            ("ignored.txt", b"non rust decoy".as_slice()),
        ] {
            fs::write(base.join("src").join(name), bytes).unwrap();
        }
        fs::write(changed.join("src/replacement.rs"), b"changed target").unwrap();
        let fixture = Self {
            _temp: temp,
            source,
            base,
            changed,
            stores,
            queue,
        };
        fixture.add(fixture.project(&fixture.base));
        let mut other = FavoriteRecord::folder("other", "Unrelated", local(&fixture.changed));
        other.alias = Some("other".into());
        fixture.add(other);
        fixture.add(FavoriteRecord {
            id: "pair".into(),
            name: "Two folders".into(),
            place: FavoritePlace::Pair {
                left: local(&fixture.base).into(),
                right: local(&fixture.changed).into(),
            },
            group_id: None,
            alias: Some("pair".into()),
            quick_key: None,
        });
        fixture
    }

    fn project(&self, path: &Path) -> FavoriteRecord {
        let mut record = FavoriteRecord::folder("proj", "Project label", local(path));
        record.alias = Some("proj".into());
        if let FavoritePlace::Folder(folder) = &mut record.place {
            folder.view = Some(quickthorn_api::FavoriteViewPreset {
                filter: Some("no-file-matches-this-preset".into()),
                ..Default::default()
            });
        }
        record
    }

    fn store(&self) -> quickthorn_core::FavoriteStore {
        quickthorn_core::FavoriteStore::at(self.stores.join("hotlist.toml"))
    }

    fn add(&self, record: FavoriteRecord) {
        self.store()
            .mutate(None, FavoriteMutation::Add { record })
            .unwrap();
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"));
        command.env_clear().envs(
            ["SystemRoot", "TEMP", "TMP", "PATH"]
                .into_iter()
                .filter_map(|key| std::env::var_os(key).map(|value| (key, value))),
        );
        for key in ["HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "LOCALAPPDATA"] {
            command.env(key, &self.stores);
        }
        command
            .arg("workspace")
            .arg("--root")
            .arg(&self.source)
            .arg("--queue")
            .arg(&self.queue)
            .arg("--session-store")
            .arg(self.stores.join("session.toml"))
            .arg("--settings-store")
            .arg(self.stores.join("settings.toml"))
            .arg("--connections-store")
            .arg(self.stores.join("connections.toml"))
            .arg("--hotlist-store")
            .arg(self.store().path())
            .arg("--no-auto-reconnect")
            .arg("--fake-credentials")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn journal(&self) -> Vec<u8> {
        fs::read(self.queue.join("queue.jsonl")).unwrap()
    }
}

struct LiveCli {
    child: Child,
    input: Option<ChildStdin>,
    lines: Receiver<String>,
    errors: Option<std::thread::JoinHandle<String>>,
}

impl LiveCli {
    fn start(mut command: Command) -> Self {
        let mut child = command.spawn().unwrap();
        let input = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let mut stderr = child.stderr.take().unwrap();
        let errors = std::thread::spawn(move || {
            let mut text = String::new();
            stderr.read_to_string(&mut text).unwrap();
            text
        });
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stdout).lines() {
                if tx.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        let mut cli = Self {
            child,
            input,
            lines,
            errors: Some(errors),
        };
        cli.send("wait");
        cli.workspace();
        cli
    }

    fn send(&mut self, text: &str) {
        writeln!(self.input.as_mut().unwrap(), "{text}").unwrap();
        self.input.as_mut().unwrap().flush().unwrap();
    }

    fn record(&mut self, prefix: &str) -> Value {
        loop {
            let line = self
                .lines
                .recv_timeout(Duration::from_secs(30))
                .unwrap_or_else(|error| {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    let errors = self.errors.take().unwrap().join().unwrap();
                    panic!("waiting for {prefix}: {error}: {errors}")
                });
            if let Some(value) = line.strip_prefix(&format!("{prefix}: ")) {
                return serde_json::from_str(value).unwrap();
            }
        }
    }

    fn query(&mut self, query: Value) -> Value {
        let _: quickthorn_api::Query = serde_json::from_value(query.clone()).unwrap();
        self.send(&format!("query-api {query}"));
        let value = self.record("result");
        let _: quickthorn_api::QueryResult = serde_json::from_value(value.clone()).unwrap();
        value
    }

    fn workspace(&mut self) -> Value {
        self.query(json!("Workspace"))["Workspace"].clone()
    }
    fn window(&mut self, tab: &Value) -> Value {
        let mut window =
            self.query(json!({"ListWindow":{"tab":tab,"offset":0,"len":50}}))["Window"].clone();
        // Windows may republish a directory after another pane opens its child.
        // Refresh tokens can change while all user-visible source state is identical.
        window.as_object_mut().unwrap().remove("generation");
        for row in window["rows"].as_array_mut().unwrap() {
            row.as_object_mut().unwrap().remove("entry_token");
        }
        window
    }
    fn context(&mut self) -> Value {
        self.send("query folder-context left");
        self.record("folder-context")
    }
    fn resolve(&mut self, text: &str, context: &Value) -> Value {
        self.send(&format!(
            "exec folders.resolve {}",
            json!({"path":text,"context":context})
        ));
        let value = self.record("folder-destination");
        let _: quickthorn_api::ResolvedFolderDestination =
            serde_json::from_value(value.clone()).unwrap();
        value
    }
    fn preview(&mut self, text: &str, context: &Value) -> Value {
        let query = self.query(json!({"FolderSearch":{"query":{"text":text,"generation":37}}}));
        let window = &query["FolderSearch"];
        assert_eq!(window["generation"], 37);
        assert_eq!(window["entry"]["kind"], "alias");
        let outcome = &window["entry"]["outcome"];
        assert_eq!(outcome["kind"], "resolved", "{outcome}");
        let picked = self.resolve(text, context);
        assert_eq!(picked["alias"], outcome["resolution"]);
        assert_eq!(picked["target"], picked["alias"]["target"]);
        picked["alias"].clone()
    }
    fn open(&mut self, args: &Value) -> Value {
        let _: quickthorn_api::FolderOpenArgs = serde_json::from_value(args.clone()).unwrap();
        self.send(&format!("exec folders.open {args}"));
        self.record("folder-open")
    }
    fn refuse(&mut self, id: &str, args: Value, kind: &str) -> Value {
        self.send(&format!("exec-refused {id} {args}"));
        let result = self.record("refused");
        assert!(result["error"].as_str().unwrap().contains(kind), "{result}");
        result
    }
    fn observations(&mut self) -> Value {
        let workspace = self.workspace();
        let left = self.window(&workspace["left"]["active_tab"]);
        let right = self.window(&workspace["right"]["active_tab"]);
        let recent = self.query(json!({"FolderSearch":{"query":{"source":"recent"}}}));
        // The search revision also hashes asynchronously discovered system locations.
        // Compare the recent-folder domain data, rather than that inventory fence.
        let recent = &recent["FolderSearch"];
        json!({"workspace":workspace,"left":left,"right":right,
            "recent":{"rows":recent["rows"],"pairs":recent["pairs"],"total":recent["total"],"pairs_total":recent["pairs_total"]},
            "attempts":self.query(json!({"ConnectionAttempts":{"query":{}}})),
            "connections":self.query(json!("Connections")), "jobs":self.query(json!("Jobs"))})
    }
    fn finish(mut self) {
        self.input.take();
        let status = self.child.wait().unwrap();
        let errors = self.errors.take().unwrap().join().unwrap();
        assert!(status.success(), "{errors}");
    }
}

impl Drop for LiveCli {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn expectation(resolution: &Value) -> Value {
    // Copy the typed identity from the displayed resolution; never parse display text.
    serde_json::to_value(AliasPathExpectation {
        dynamic_resolution: None,
        text: resolution["text"].as_str().unwrap().into(),
        store_revision: resolution["store_revision"].as_str().unwrap().into(),
        target: serde_json::from_value(resolution["target"].clone()).unwrap(),
        directory_intent: resolution["directory_intent"].as_bool().unwrap(),
        bare: resolution["bare"].as_bool().unwrap(),
    })
    .unwrap()
}

#[test]
fn alias_transfer_same_capture_refusal_then_fresh_confirm_writes_once() {
    let fixture = Fixture::new();
    let connections = quickthorn_core::ConnectionStore::at(fixture.stores.join("connections.toml"));
    let saved = connections
        .create(quickthorn_core::SavedConnection {
            id: String::new(),
            nickname: "Offline archive".into(),
            kind: quickthorn_core::ConnectionKind::Sftp,
            host: "offline.invalid".into(),
            port: 22,
            username: "fixture".into(),
            remote_root: None,
            share: None,
            auto_reconnect: false,
            auth: Default::default(),
        })
        .unwrap();
    let mut remote = FavoriteRecord::folder(
        "offline",
        "Offline",
        quickthorn_api::FavoriteTarget::SavedConnection {
            connection_id: saved.id,
            relative_path: "archive".into(),
        },
    );
    remote.alias = Some("server".into());
    fixture.add(remote);
    let mut cli = LiveCli::start(fixture.command());
    cli.send("exec select.pattern {\"pattern\":\"marked.txt\"}");
    let draft = cli.query(json!({"PrepareTransfer":{"operation":"Copy"}}))["TransferDraft"].clone();
    let preview = cli
        .query(json!({"ValidateTransfer":{"capture":draft["capture"],"destination":"@proj"}}))
        ["TransferValidation"]
        .clone();
    let before = cli.observations();
    let journal = fixture.journal();
    for (text, kind) in [
        ("@missing", "unknown_alias"),
        ("@proj/../escape", "invalid_alias_path"),
        ("@server/in", "not_connected"),
    ] {
        let mut command = json!({"ConfirmTransfer":{"capture":draft["capture"],"destination":text,"interpretation":"Directory"}});
        if text == "@server/in" {
            let resolved = cli.query(json!({"FolderSearch":{"query":{"text":text}}}));
            command["ConfirmTransfer"]["alias_expectation"] =
                expectation(&resolved["FolderSearch"]["entry"]["outcome"]["resolution"]);
        }
        cli.send(&format!("command-refused {command}"));
        let refused = cli.record("command-refused");
        let _: quickthorn_api::ApiError = serde_json::from_value(refused.clone()).unwrap();
        assert_eq!(refused["kind"]["AliasPath"]["error"]["kind"], kind);
        assert_eq!(cli.observations(), before);
        assert_eq!(fixture.journal(), journal);
        assert!(!fixture.base.join("marked.txt").exists());
        assert!(!fixture.changed.join("marked.txt").exists());
    }
    fixture
        .store()
        .mutate(
            None,
            FavoriteMutation::Edit {
                record: fixture.project(&fixture.changed),
            },
        )
        .unwrap();
    cli.send("exec hotlist.refresh");
    cli.workspace();
    let confirm = |resolution: &Value| json!({"ConfirmTransfer":{"capture":draft["capture"],"destination":"@proj","interpretation":"Directory","alias_expectation":expectation(resolution)}});
    cli.send(&format!("command-refused {}", confirm(&preview["alias"])));
    let refused = cli.record("command-refused");
    let error: quickthorn_api::ApiError = serde_json::from_value(refused).unwrap();
    assert!(
        matches!(error.kind, quickthorn_api::ApiErrorKind::AliasPath { error } if matches!(*error, quickthorn_api::AliasPathError::StaleResolution { .. }))
    );
    assert_eq!(cli.observations(), before);
    assert_eq!(fixture.journal(), journal);
    assert!(!fixture.base.join("marked.txt").exists());
    assert!(!fixture.changed.join("marked.txt").exists());
    let fresh = cli
        .query(json!({"ValidateTransfer":{"capture":draft["capture"],"destination":"@proj"}}))
        ["TransferValidation"]
        .clone();
    assert_eq!(
        fresh["alias"]["target"],
        serde_json::to_value(local(&fixture.changed)).unwrap()
    );
    cli.send(&format!("command {}", confirm(&fresh["alias"])));
    let result = cli.record("result");
    assert!(
        result["TransferConfirmation"]["job"].is_number(),
        "{result}"
    );
    let jobs = cli.query(json!("Jobs"));
    let jobs = jobs["Jobs"].as_array().unwrap();
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0]["state"], "Completed");
    assert!(!serde_json::to_string(jobs).unwrap().contains("@proj"));
    assert!(!String::from_utf8(fixture.journal())
        .unwrap()
        .contains("@proj"));
    cli.send("flush-session");
    cli.workspace();
    assert!(!fs::read_to_string(fixture.stores.join("session.toml"))
        .unwrap()
        .contains("@proj"));
    assert_eq!(
        fs::read(fixture.changed.join("marked.txt")).unwrap(),
        fs::read(fixture.source.join("marked.txt")).unwrap()
    );
    assert!(!fixture.base.join("marked.txt").exists());
    cli.finish();
}

#[test]
fn command_refused_observes_typed_errors_and_rejects_success_or_malformed_input() {
    for (directive, success, diagnostic) in [
        ("command-refused {\"ConfirmTransfer\":{\"capture\":999,\"destination\":\"@missing\",\"interpretation\":\"Directory\"}}", true, "command-refused: "),
        ("command {\"ConfirmTransfer\":{\"capture\":999,\"destination\":\"@missing\",\"interpretation\":\"Directory\"}}", false, "UnknownAlias"),
        ("command-refused {\"SessionFlush\":null}", false, "was accepted"),
        ("command-refused {broken", false, "invalid JSON Command"),
    ] {
        let fixture = Fixture::new();
        let mut child = fixture.command().spawn().unwrap();
        writeln!(child.stdin.take().unwrap(), "{directive}").unwrap();
        let output = child.wait_with_output().unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert_eq!(output.status.success(), success, "{text}");
        assert!(text.contains(diagnostic), "{text}");
    }
}

fn open_args(text: &str, context: &Value, resolution: &Value, mode: &str, intent: &str) -> Value {
    json!({"destination":{"path":text,"context":context},"context":context,
        "alias_expectation":expectation(resolution),"mode":mode,"intent":intent})
}

fn assert_parent_row(window: &Value, path: &Path) -> bool {
    let rows = window["rows"].as_array().unwrap();
    let has_parent = path.parent().is_some();
    assert_eq!(
        rows.iter().filter(|row| row["is_parent"] == true).count(),
        usize::from(has_parent)
    );
    if has_parent {
        let parent = &rows[0];
        assert_eq!(parent["is_parent"], true);
        assert_eq!(parent["name"], "..");
        assert_eq!(parent["size"], 0);
        assert_eq!(parent["is_dir"], true);
        assert!(parent["entry_token"].is_null());
    }
    has_parent
}

fn assert_listing(cli: &mut LiveCli, tab: &Value, path: &Path) {
    let window = cli.window(tab);
    let mut expected: Vec<_> = fs::read_dir(path)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (
                entry.file_name().into_string().unwrap(),
                entry.metadata().unwrap().len(),
            )
        })
        .collect();
    expected.sort();
    if assert_parent_row(&window, path) {
        expected.insert(0, ("..".to_owned(), 0));
    }
    let actual: Vec<_> = window["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["name"].as_str().unwrap().to_owned(),
                row["size"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        actual, expected,
        "actual destination listing must match the fixture"
    );
}

#[test]
fn alias_preview_and_every_folder_open_mode_use_exact_target_and_ignore_presets() {
    for mode in ["current", "new_tab", "other", "other_new_tab"] {
        let fixture = Fixture::new();
        let mut cli = LiveCli::start(fixture.command());
        cli.send("exec select.pattern {\"pattern\":\"marked.txt\"}");
        let context = cli.context();
        let before = cli.observations();
        let source = &before["workspace"]["left"]["active_tab"];
        assert!(before["left"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["name"] == "marked.txt" && row["selected"] == true));
        let journal = fixture.journal();
        let store = fs::read(fixture.store().path()).unwrap();
        let resolution = cli.preview("@PrOj/src/", &context);
        assert_eq!(
            resolution["target"],
            serde_json::to_value(local(&fixture.base.join("src"))).unwrap()
        );
        assert_eq!(resolution["label"], "Project label");
        assert_eq!(resolution["alias"], "proj");
        assert_eq!(resolution["directory_intent"], true);
        assert_eq!(cli.observations(), before);
        assert_eq!(fixture.journal(), journal);
        assert_eq!(fs::read(fixture.store().path()).unwrap(), store);
        let opened = cli.open(&open_args(
            "@PrOj/src/",
            &context,
            &resolution,
            mode,
            "alias-open",
        ));
        assert_eq!(opened["status"], "opened");
        let after = cli.workspace();
        let side = if mode.starts_with("other") {
            "right"
        } else {
            "left"
        };
        let tab = &after[side]["active_tab"];
        let tabs = after[side]["tabs"].as_array().unwrap();
        let target = tabs.iter().find(|entry| entry["tab"] == *tab).unwrap();
        assert_eq!(target["path"], canonical(&fixture.base.join("src")));
        assert_eq!(after["active_side"], "left");
        assert_eq!(tabs.len(), if mode.ends_with("new_tab") { 2 } else { 1 });
        assert_listing(&mut cli, tab, &fixture.base.join("src"));
        if mode != "current" {
            assert_eq!(cli.window(source), before["left"]);
        }
        if side == "left" {
            assert_eq!(after["right"], before["workspace"]["right"]);
        }
        if mode == "current" || mode == "other" {
            assert_eq!(*tab, before["workspace"][side]["active_tab"]);
        }

        // SwitchTab is the fifth mode: reopen the alias into the exact existing tab.
        let context = cli.context();
        let resolution = cli.preview("@proj/src/", &context);
        let mut switch = open_args(
            "@proj/src/",
            &context,
            &resolution,
            "switch_tab",
            "alias-switch",
        );
        let target_context = cli.query(json!({"FolderContext":{"pane":side}}));
        switch["existing_tab"] = target_context["FolderContext"]["source"].clone();
        let windows = (
            cli.window(&after["left"]["active_tab"]),
            cli.window(&after["right"]["active_tab"]),
        );
        let result = cli.open(&switch);
        assert_eq!(result["status"], "switched");
        assert_eq!(result["tab"], *tab);
        let switched = cli.workspace();
        assert_eq!(switched["left"], after["left"]);
        assert_eq!(switched["right"], after["right"]);
        assert_eq!(switched["active_side"], side);
        assert_eq!(cli.window(&after["left"]["active_tab"]), windows.0);
        assert_eq!(cli.window(&after["right"]["active_tab"]), windows.1);
        cli.finish();
    }
}

#[test]
fn literal_escape_and_pair_or_unknown_refusals_preserve_workspace() {
    let fixture = Fixture::new();
    let mut cli = LiveCli::start(fixture.command());
    cli.send("exec select.pattern {\"pattern\":\"marked.txt\"}");
    let context = cli.context();
    let before = cli.observations();
    let journal = fixture.journal();
    for (text, kind) in [
        ("@pair", "not_a_folder_destination"),
        ("@missing", "unknown_alias"),
        ("@proj/../escape", "invalid_alias_path"),
    ] {
        let query = cli.query(json!({"FolderSearch":{"query":{"text":text}}}));
        assert_eq!(
            query["FolderSearch"]["entry"]["outcome"]["error"]["kind"],
            kind
        );
        cli.refuse("folders.open", json!({"destination":{"path":text},"context":context,"mode":"other_new_tab","intent":kind}), "AliasPath");
        assert_eq!(cli.observations(), before);
        assert_eq!(fixture.journal(), journal);
    }
    let ordinary = cli.query(json!({"FolderSearch":{"query":{"text":"./@types"}}}));
    assert_eq!(ordinary["FolderSearch"]["entry"]["kind"], "path");
    let picked = cli.resolve("./@types", &context);
    assert!(picked.get("alias").is_none());
    assert_eq!(
        picked["target"],
        serde_json::to_value(local(&fixture.source.join("@types"))).unwrap()
    );
    assert_eq!(cli.observations(), before);
    cli.open(&json!({"destination":{"path":"./@types","context":context},"context":context,"mode":"other","intent":"literal"}));
    let after = cli.workspace();
    assert_listing(
        &mut cli,
        &after["right"]["active_tab"],
        &fixture.source.join("@types"),
    );
    assert_eq!(
        cli.window(&before["workspace"]["left"]["active_tab"]),
        before["left"]
    );
    cli.finish();
}

#[test]
fn alias_resolution_from_virtual_route_needs_no_filesystem_base() {
    let fixture = Fixture::new();
    let mut cli = LiveCli::start(fixture.command());
    cli.send("command {\"NavigateRoute\":{\"pane\":\"left\",\"route\":{\"kind\":\"network\",\"view\":\"saved_connected\",\"filter\":\"\",\"cursor\":null}}}");
    let before = cli.workspace();
    assert_eq!(before["left"]["tabs"][0]["route"]["kind"], "network");
    let context = cli.context();
    let attempts = cli.query(json!({"ConnectionAttempts":{"query":{}}}));
    let journal = fixture.journal();
    let resolution = cli.preview("@proj/src", &context);
    assert_eq!(
        resolution["target"],
        serde_json::to_value(local(&fixture.base.join("src"))).unwrap()
    );
    cli.refuse(
        "folders.resolve",
        json!({"path":"./x","context":context}),
        "This route has no current folder",
    );
    assert_eq!(cli.workspace(), before);
    assert_eq!(
        cli.query(json!({"ConnectionAttempts":{"query":{}}})),
        attempts
    );
    assert_eq!(fixture.journal(), journal);
    println!("virtual Network route: @proj/src resolved exact typed folder; ./x refused; workspace/connection attempts/journal unchanged");
    cli.finish();
}

#[test]
fn literal_listing_row_named_at_types_opens_its_actual_directory() {
    let fixture = Fixture::new();
    let mut decoy = FavoriteRecord::folder("types", "Alias decoy", local(&fixture.changed));
    decoy.alias = Some("types".into());
    fixture.add(decoy);
    let mut cli = LiveCli::start(fixture.command());
    let before = cli.observations();
    let source_tab = &before["workspace"]["left"]["active_tab"];
    let index = before["left"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .position(|row| row["name"] == "@types")
        .unwrap();
    cli.send(&format!("exec cursor.to {}", json!({"index":index})));
    cli.send("exec nav.enter");
    cli.send("wait");
    let after = cli.workspace();
    assert_eq!(after["left"]["active_tab"], *source_tab);
    assert_eq!(
        after["left"]["tabs"][0]["path"],
        canonical(&fixture.source.join("@types"))
    );
    assert_eq!(after["right"], before["workspace"]["right"]);
    assert_listing(&mut cli, source_tab, &fixture.source.join("@types"));
    println!(
        "literal listing activation: nav.enter row @types -> {} (alias decoy {})",
        canonical(&fixture.source.join("@types")),
        canonical(&fixture.changed)
    );
    cli.finish();
}

#[test]
fn literal_name_rename_at_draft_and_mkdir_at_eadir_keep_exact_names() {
    let fixture = Fixture::new();
    let mut decoy = FavoriteRecord::folder("eaDir", "Alias decoy", local(&fixture.changed));
    decoy.alias = Some("eaDir".into());
    fixture.add(decoy);
    let bytes = fs::read(fixture.source.join("marked.txt")).unwrap();
    let mut cli = LiveCli::start(fixture.command());
    let before = cli.observations();
    let source_tab = &before["workspace"]["left"]["active_tab"];
    let index = before["left"]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .position(|row| row["name"] == "marked.txt")
        .unwrap();
    cli.send(&format!("exec cursor.to {}", json!({"index":index})));
    cli.send("exec file.rename {\"name\":\"@draft.txt\"}");
    cli.send("exec file.mkdir {\"name\":\"@eaDir\"}");
    cli.send("wait");
    cli.send("exec nav.refresh");
    cli.send("wait");
    let after = cli.workspace();
    for side in ["left", "right"] {
        assert_eq!(
            after[side]["active_tab"],
            before["workspace"][side]["active_tab"]
        );
        assert_eq!(after[side]["tabs"].as_array().unwrap().len(), 1);
        assert_eq!(after[side]["tabs"][0]["path"], canonical(&fixture.source));
    }
    assert_eq!(fs::read(fixture.source.join("@draft.txt")).unwrap(), bytes);
    assert!(!fixture.source.join("marked.txt").exists());
    assert!(fixture.source.join("@eaDir").is_dir());
    assert_eq!(
        fs::read_dir(fixture.source.join("@eaDir")).unwrap().count(),
        0
    );
    assert!(!fixture.changed.join("@draft.txt").exists());
    assert!(!fixture.changed.join("@eaDir").exists());
    let window = cli.window(source_tab);
    let mut names: Vec<_> = window["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["name"].as_str().unwrap().to_owned())
        .collect();
    names.sort();
    let mut expected: Vec<_> = fs::read_dir(&fixture.source)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    if assert_parent_row(&window, &fixture.source) {
        expected.push("..".to_owned());
    }
    expected.sort();
    assert_eq!(names, expected);
    let jobs = cli.query(json!("Jobs"));
    assert_eq!(jobs["Jobs"].as_array().unwrap().len(), 2);
    println!("literal name effects: file.rename marked.txt -> @draft.txt ({} exact bytes); file.mkdir @eaDir; jobs={jobs}", bytes.len());
    cli.finish();
}

#[test]
fn switch_alias_selects_the_exact_inactive_tab_without_replacing_source_marks() {
    let fixture = Fixture::new();
    let mut cli = LiveCli::start(fixture.command());
    cli.send("exec select.pattern {\"pattern\":\"marked.txt\"}");
    let context = cli.context();
    let resolution = cli.preview("@proj/src", &context);
    cli.open(&open_args(
        "@proj/src",
        &context,
        &resolution,
        "other_new_tab",
        "prepare-switch",
    ));
    let prepared = cli.workspace();
    let target_tab = prepared["right"]["active_tab"].clone();
    let existing =
        cli.query(json!({"FolderContext":{"pane":"right"}}))["FolderContext"]["source"].clone();
    let original_right = context["other"]["tab"].clone();
    cli.send(&format!(
        "exec tab.activate {}",
        json!({"tab":original_right})
    ));
    cli.send(&format!(
        "exec tab.activate {}",
        json!({"tab":context["source"]["tab"]})
    ));
    let before = cli.observations();
    assert_eq!(before["workspace"]["active_side"], "left");
    assert_eq!(before["workspace"]["right"]["active_tab"], original_right);
    let context = cli.context();
    let resolution = cli.preview("@proj/src", &context);
    let mut args = open_args(
        "@proj/src",
        &context,
        &resolution,
        "switch_tab",
        "inactive-switch",
    );
    args["existing_tab"] = existing;
    let result = cli.open(&args);
    assert_eq!(result["tab"], target_tab);
    assert_eq!(result["status"], "switched");
    let after = cli.workspace();
    assert_eq!(after["active_side"], "right");
    assert_eq!(after["right"]["active_tab"], target_tab);
    assert_eq!(after["right"]["tabs"], before["workspace"]["right"]["tabs"]);
    assert_eq!(after["left"], before["workspace"]["left"]);
    assert_eq!(cli.window(&context["source"]["tab"]), before["left"]);
    assert_listing(&mut cli, &target_tab, &fixture.base.join("src"));
    cli.finish();
}

#[test]
fn repointed_alias_requires_second_commit_but_unrelated_revision_does_not() {
    let fixture = Fixture::new();
    let mut cli = LiveCli::start(fixture.command());
    cli.send("exec select.pattern {\"pattern\":\"marked.txt\"}");
    let context = cli.context();
    let resolution = cli.preview("@proj/src/", &context);
    let mut unrelated =
        FavoriteRecord::folder("other", "Renamed unrelated", local(&fixture.changed));
    unrelated.alias = Some("other".into());
    fixture
        .store()
        .mutate(None, FavoriteMutation::Edit { record: unrelated })
        .unwrap();
    cli.send("exec hotlist.refresh");
    cli.workspace();
    let refreshed = cli.preview("@proj/src/", &context);
    assert_ne!(refreshed["store_revision"], resolution["store_revision"]);
    assert_eq!(refreshed["target"], resolution["target"]);
    cli.open(&open_args(
        "@proj/src/",
        &context,
        &resolution,
        "other",
        "unrelated-edit",
    ));
    let current = cli.workspace();
    assert_listing(
        &mut cli,
        &current["right"]["active_tab"],
        &fixture.base.join("src"),
    );
    let context = cli.context();
    let resolution = cli.preview("@proj/src/", &context);
    fixture
        .store()
        .mutate(
            None,
            FavoriteMutation::Edit {
                record: fixture.project(&fixture.changed),
            },
        )
        .unwrap();
    cli.send("exec hotlist.refresh");
    cli.workspace();
    let before = cli.observations();
    let journal = fixture.journal();
    let args = open_args(
        "@proj/src/",
        &context,
        &resolution,
        "other_new_tab",
        "stale-first",
    );
    let refusal = cli.refuse("folders.open", args, "StaleResolution");
    assert!(
        refusal["error"].as_str().unwrap().contains("replacement"),
        "{refusal}"
    );
    assert_eq!(cli.observations(), before);
    assert_eq!(fixture.journal(), journal);
    // Merely displaying the new target does not navigate. Deliberately commit again.
    let replacement = cli.preview("@proj/src/", &context);
    assert_eq!(
        replacement["target"],
        serde_json::to_value(local(&fixture.changed.join("src"))).unwrap()
    );
    assert_eq!(cli.observations(), before);
    cli.open(&open_args(
        "@proj/src/",
        &context,
        &replacement,
        "other_new_tab",
        "stale-second",
    ));
    let after = cli.workspace();
    assert_listing(
        &mut cli,
        &after["right"]["active_tab"],
        &fixture.changed.join("src"),
    );
    assert_eq!(
        cli.window(&before["workspace"]["left"]["active_tab"]),
        before["left"]
    );
    assert_eq!(
        after["right"]["tabs"].as_array().unwrap().len(),
        before["workspace"]["right"]["tabs"]
            .as_array()
            .unwrap()
            .len()
            + 1
    );
    cli.finish();
}

#[test]
fn remote_alias_pick_only_returns_saved_identity_and_never_connects() {
    use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_USER};
    let server = FixtureServer::start(&[(
        "base",
        FixtureNode::Dir(&[(
            "logs",
            FixtureNode::Dir(&[("remote.log", FixtureNode::File(b"remote fixture"))]),
        )]),
    )]);
    let fixture = Fixture::new();
    let saved = quickthorn_core::ConnectionStore::at(fixture.stores.join("connections.toml"))
        .create(quickthorn_core::SavedConnection {
            id: String::new(),
            nickname: "Loopback server".into(),
            kind: quickthorn_core::ConnectionKind::Sftp,
            host: server.addr().ip().to_string(),
            port: server.addr().port(),
            username: FIXTURE_USER.into(),
            remote_root: Some("/base".into()),
            share: None,
            auto_reconnect: false,
            auth: Default::default(),
        })
        .unwrap();
    let mut favorite = FavoriteRecord::folder(
        "server",
        "Remote logs",
        quickthorn_api::FavoriteTarget::SavedConnection {
            connection_id: saved.id.clone(),
            relative_path: String::new(),
        },
    );
    favorite.alias = Some("server".into());
    fixture.add(favorite);
    let mut cli = LiveCli::start(fixture.command());
    cli.send("exec select.pattern {\"pattern\":\"marked.txt\"}");
    let context = cli.context();
    let before = cli.observations();
    let journal = fixture.journal();
    let hotlist = fs::read(fixture.store().path()).unwrap();
    let connections = fs::read(fixture.stores.join("connections.toml")).unwrap();
    let remote_bytes = fs::read(server.root_path().join("base/logs/remote.log")).unwrap();
    let resolution = cli.preview("@server/logs", &context);
    let target = json!({"kind":"saved_connection","connection_id":saved.id,"relative_path":"logs"});
    assert_eq!(resolution["target"], target);
    assert_eq!(resolution["connection_label"], saved.nickname);
    let transfer = cli.query(json!({"ResolveTransferDestination":{"query":{"input":{"kind":"path","text":"@server/logs"},"context":context,"generation":72}}}));
    assert_eq!(transfer["TransferDestination"]["alias"], resolution);
    assert_eq!(
        transfer["TransferDestination"]["destination"]["target"],
        target
    );
    assert_eq!(
        transfer["TransferDestination"]["destination"]["availability"]["kind"],
        "not_connected"
    );
    assert!(transfer["TransferDestination"]["destination"]["editable_text"].is_null());
    assert_eq!(cli.observations(), before);
    let prior = find(
        &mut cli,
        json!({"root":canonical(&fixture.base.join("src")),"name":"*.rs"}),
    );
    let prior_status = cli.query(json!({"FindStatus":{}}));
    cli.refuse("find.start", json!({"root":"@server/logs","name":"*.log","alias_expectations":[{"root_index":0,"expectation":expectation(&resolution)}]}), "NotConnected");
    assert_eq!(
        cli.query(json!({"FindResults":{"len":50}}))["FindResults"],
        prior
    );
    assert_eq!(cli.query(json!({"FindStatus":{}})), prior_status);
    assert_eq!(cli.observations(), before);
    let attempts = &before["attempts"]["ConnectionAttempts"];
    assert_eq!(attempts["pending"], json!([]), "{attempts}");
    assert_eq!(attempts["terminal"], json!([]), "{attempts}");
    assert_eq!(attempts["pending_total"], 0);
    assert_eq!(attempts["terminal_total"], 0);
    assert_eq!(fixture.journal(), journal);
    assert_eq!(fs::read(fixture.store().path()).unwrap(), hotlist);
    assert_eq!(
        fs::read(fixture.stores.join("connections.toml")).unwrap(),
        connections
    );
    assert_eq!(
        fs::read(server.root_path().join("base/logs/remote.log")).unwrap(),
        remote_bytes
    );
    cli.finish();
}

// macOS refuses to create a name that is not UTF-8.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn native_favorite_identity_survives_typed_workspace_alias_navigation() {
    let fixture = Fixture::new();
    #[cfg(windows)]
    let name = {
        use std::os::windows::ffi::OsStringExt;
        std::ffi::OsString::from_wide(&[110, 0xd800])
    };
    #[cfg(unix)]
    let name = {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(vec![b'n', 0xff])
    };
    let native = fixture.base.join(name);
    fs::create_dir(&native).unwrap();
    fs::write(native.join("native-child.txt"), b"native target payload").unwrap();
    // A display-identical decoy catches any reconstruction from lossy strings.
    let decoy = fixture
        .base
        .join(native.file_name().unwrap().to_string_lossy().as_ref());
    fs::create_dir(&decoy).unwrap();
    fs::write(decoy.join("wrong-display-child.txt"), b"wrong target").unwrap();
    let target = local(&native);
    assert_ne!(target, local(&decoy));
    let mut favorite = FavoriteRecord::folder("native", "Native identity", target.clone());
    favorite.alias = Some("native".into());
    fixture.add(favorite);
    let mut cli = LiveCli::start(fixture.command());
    cli.send("exec select.pattern {\"pattern\":\"marked.txt\"}");
    let context = cli.context();
    let before = cli.observations();
    let resolution = cli.preview("@native", &context);
    assert_eq!(resolution["target"], serde_json::to_value(&target).unwrap());
    assert_eq!(cli.observations(), before);
    cli.open(&open_args(
        "@native",
        &context,
        &resolution,
        "other",
        "native-alias",
    ));
    let after = cli.workspace();
    assert_listing(&mut cli, &after["right"]["active_tab"], &native);
    assert_eq!(cli.window(&context["source"]["tab"]), before["left"]);
    cli.finish();
}

fn find(cli: &mut LiveCli, args: Value) -> Value {
    cli.send(&format!("exec find.start {args}"));
    cli.query(json!({"FindResults":{"len":50}}))["FindResults"].clone()
}

#[test]
fn find_alias_roots_produce_exact_hits_and_refusals_keep_prior_session() {
    let fixture = Fixture::new();
    let mut cli = LiveCli::start(fixture.command());
    let absolute = find(
        &mut cli,
        json!({"root":canonical(&fixture.base.join("src")),"name":"*.rs"}),
    );
    let expected: Vec<_> = ["alpha.rs", "beta.rs"]
        .iter()
        .map(|name| canonical(&fixture.base.join("src").join(name)))
        .collect();
    let paths = |page: &Value| -> Vec<String> {
        let mut paths: Vec<_> = page["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|hit| hit["path"].as_str().unwrap().to_owned())
            .collect();
        paths.sort();
        paths
    };
    assert!(absolute["complete"].as_bool().unwrap());
    assert_eq!(paths(&absolute), expected);
    for legacy in [true, false] {
        let decoy = find(
            &mut cli,
            json!({"root":canonical(&fixture.changed.join("src")),"name":"*.rs"}),
        );
        assert_eq!(
            paths(&decoy),
            vec![canonical(&fixture.changed.join("src/replacement.rs"))]
        );
        let context = cli.context();
        let resolution = cli.preview("@proj/src", &context);
        let mut args = json!({"name":"*.rs","alias_expectations":[{"root_index":0,"expectation":expectation(&resolution)}]});
        if legacy {
            args["root"] = json!("@proj/src");
        } else {
            args["roots"] = json!([{"path":"@proj/src"}]);
        }
        let page = find(&mut cli, args);
        assert_eq!(paths(&page), expected);
        assert_eq!(paths(&page), paths(&absolute));
        assert_ne!(page["session"], decoy["session"]);
        let status = cli.query(json!({"FindStatus":{}}));
        assert!(!status.to_string().contains("@proj"));
        assert_eq!(
            status["FindStatus"]["query"]["root"]["text"],
            canonical(&fixture.base.join("src"))
        );
        assert_eq!(
            status["FindStatus"]["query"]["roots"][0]["path"]["text"],
            canonical(&fixture.base.join("src"))
        );
        let before = cli.observations();
        let journal = fixture.journal();
        for root in ["@missing", "@proj/../escape"] {
            cli.refuse(
                "find.start",
                json!({"roots":[{"path":canonical(&fixture.source)},{"path":root}],"name":"*.rs"}),
                "AliasPath",
            );
            assert_eq!(
                cli.query(json!({"FindResults":{"len":50}}))["FindResults"],
                page
            );
            assert_eq!(cli.query(json!({"FindStatus":{}})), status);
            assert_eq!(cli.observations(), before);
            assert_eq!(fixture.journal(), journal);
        }
    }
    cli.finish();
}
