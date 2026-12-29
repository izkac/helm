//! favorite-places task 4.4: the local product loop through the real
//! `quickthorn-cli workspace` binary.
//!
//! Every step drives the child process over stdin with `exec` / `query`
//! directives against a real directory tree and a real favorites store, then
//! reads the effect back from somewhere other than the mutating command's own
//! answer: the store file's `version` header and its v2 backup, `query hotlist`
//! from a fresh process, the `Workspace` tab strips (`query-api`), the
//! `query window` rows, `query cursor` and `query tab-history`. Expected values
//! are computed from the fixture files the test wrote, never typed in.
//!
//! The remote variants of these loops live in `favorite_places_remote.rs`.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, UNIX_EPOCH};

use quickthorn_api::{
    FavoriteGroup, FavoriteLanding, FavoriteMutation, FavoriteMutationArgs, FavoritePlace,
    FavoritePlaceTarget, FavoriteRecord, FavoriteSortDirection, FavoriteSortKey, FavoriteTarget,
    FavoriteViewPreset, FavoriteViewSort,
};
use serde_json::{json, Value};

/// The VFS path the CLI reports for `path`.
fn canonical(path: &Path) -> String {
    quickthorn_vfs::VPath::from_os_path(
        &fs::canonicalize(path).expect("fixture path canonicalizes"),
    )
    .expect("fixture path maps into VFS space")
    .display()
}

fn local(path: &Path) -> FavoriteTarget {
    quickthorn_core::favorite_local_target(
        &quickthorn_vfs::VPath::from_os_path(&fs::canonicalize(path).unwrap()).unwrap(),
    )
}

/// One fixture file: name, byte size, and modification time in whole days.
#[derive(Clone, Copy)]
struct Spec {
    name: &'static str,
    size: usize,
    day: u64,
}

/// `left` folder. `bravo.log` is the newest file overall but fails the
/// `*.txt` preset filter, so a landing that ignored the filter would pick it;
/// size order, name order and mtime order all differ from one another.
const LEFT_FILES: [Spec; 5] = [
    Spec {
        name: "alpha.txt",
        size: 1,
        day: 1,
    },
    Spec {
        name: "bravo.log",
        size: 5000,
        day: 9,
    },
    Spec {
        name: "charlie.txt",
        size: 50,
        day: 5,
    },
    Spec {
        name: "delta.log",
        size: 10,
        day: 6,
    },
    Spec {
        name: "echo.txt",
        size: 700,
        day: 3,
    },
];

/// `right` folder: name order (r1 r2 r3) is the reverse of mtime order.
const RIGHT_FILES: [Spec; 3] = [
    Spec {
        name: "r1.txt",
        size: 3,
        day: 3,
    },
    Spec {
        name: "r2.txt",
        size: 7,
        day: 1,
    },
    Spec {
        name: "r3.txt",
        size: 5,
        day: 2,
    },
];

fn write_files(dir: &Path, files: &[Spec]) {
    fs::create_dir_all(dir).unwrap();
    for spec in files {
        let path = dir.join(spec.name);
        fs::write(&path, vec![b'x'; spec.size]).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_000 + spec.day * 86_400))
            .unwrap();
    }
}

/// The left side's arrival preset: `*.txt` only, largest first, cursor on the
/// newest remaining file.
fn left_preset() -> FavoriteViewPreset {
    FavoriteViewPreset {
        sort: Some(FavoriteViewSort {
            key: FavoriteSortKey::Size,
            direction: FavoriteSortDirection::Desc,
        }),
        filter: Some("*.txt".into()),
        landing: Some(FavoriteLanding::NewestFile),
        ..FavoriteViewPreset::default()
    }
}

/// The right side's preset: oldest first, no filter, no landing.
fn right_preset() -> FavoriteViewPreset {
    FavoriteViewPreset {
        sort: Some(FavoriteViewSort {
            key: FavoriteSortKey::Mtime,
            direction: FavoriteSortDirection::Asc,
        }),
        ..FavoriteViewPreset::default()
    }
}

/// What `left_preset` shows, computed from the files.
fn left_rows() -> Vec<&'static str> {
    let mut shown: Vec<Spec> = LEFT_FILES
        .iter()
        .copied()
        .filter(|spec| spec.name.ends_with(".txt"))
        .collect();
    shown.sort_by_key(|spec| std::cmp::Reverse(spec.size));
    shown.iter().map(|spec| spec.name).collect()
}

fn left_newest() -> &'static str {
    LEFT_FILES
        .iter()
        .filter(|spec| spec.name.ends_with(".txt"))
        .max_by_key(|spec| spec.day)
        .unwrap()
        .name
}

/// What `right_preset` shows, computed from the files.
fn right_rows() -> Vec<&'static str> {
    let mut shown = RIGHT_FILES.to_vec();
    shown.sort_by_key(|spec| spec.day);
    shown.iter().map(|spec| spec.name).collect()
}

fn names(files: &[Spec]) -> Vec<&'static str> {
    let mut names: Vec<_> = files.iter().map(|spec| spec.name).collect();
    names.sort_unstable();
    names
}

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    store: quickthorn_core::FavoriteStore,
    sessions: std::cell::Cell<u32>,
}

impl Fixture {
    fn new(plain_folders: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        write_files(&root.join("left"), &LEFT_FILES);
        write_files(&root.join("right"), &RIGHT_FILES);
        for name in plain_folders {
            fs::create_dir_all(root.join(name)).unwrap();
            fs::write(root.join(name).join("file.txt"), b"x").unwrap();
        }
        let store = quickthorn_core::FavoriteStore::at(dir.path().join("hotlist.toml"));
        Self {
            _dir: dir,
            root,
            store,
            sessions: std::cell::Cell::new(0),
        }
    }

    fn dir(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    /// A new `quickthorn-cli workspace` process. Session, connection and settings
    /// stores are private to each process, so nothing but the favorites store
    /// carries over to the next one.
    fn start(&self) -> Session {
        let number = self.sessions.get();
        self.sessions.set(number + 1);
        let stores = self._dir.path().join(format!("stores-{number}"));
        fs::create_dir_all(&stores).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_quickthorn-cli"))
            .arg("workspace")
            .arg("--root")
            .arg(&self.root)
            .arg("--session-store")
            .arg(stores.join("session.toml"))
            .arg("--connections-store")
            .arg(stores.join("connections.toml"))
            .arg("--settings-store")
            .arg(stores.join("settings.toml"))
            .arg("--hotlist-store")
            .arg(self.store.path())
            .arg("--no-auto-reconnect")
            .arg("--fake-credentials")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        Session {
            child,
            input,
            output,
        }
    }

    /// Seed v2 content straight into the store file.
    fn mutate(&self, mutation: FavoriteMutation) {
        let revision = self.store.load().unwrap().revision();
        self.store.mutate(Some(&revision), mutation).unwrap();
    }

    fn folder(&self, name: &str, group: Option<&str>) {
        self.mutate(FavoriteMutation::Add {
            record: FavoriteRecord {
                group_id: group.map(str::to_owned),
                ..FavoriteRecord::folder("", name, local(&self.dir(name)))
            },
        });
    }

    fn group(&self, name: &str, folders: &[&str]) -> String {
        self.mutate(FavoriteMutation::SaveGroup {
            group: FavoriteGroup {
                id: String::new(),
                name: name.into(),
            },
        });
        let id = self
            .store
            .load()
            .unwrap()
            .groups()
            .iter()
            .find(|group| group.name == name)
            .unwrap()
            .id
            .clone();
        for folder in folders {
            self.folder(folder, Some(&id));
        }
        id
    }

    /// The declared `version = N` of the favorites file on disk.
    fn version(&self) -> u32 {
        let text = fs::read_to_string(self.store.path()).unwrap();
        let first = text.lines().next().unwrap();
        first
            .strip_prefix("version = ")
            .unwrap_or_else(|| panic!("no version header in {first:?}"))
            .parse()
            .unwrap()
    }

    fn backup(&self) -> PathBuf {
        self.store.path().with_file_name("hotlist.toml.v2.bak")
    }
}

struct Session {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Session {
    /// Send `line`, then return what it printed. A trailing `query-api` read
    /// marks the end of the line's own output.
    fn run(&mut self, line: &str) -> Vec<String> {
        writeln!(self.input, "{line}").unwrap();
        writeln!(
            self.input,
            "query-api {}",
            json!({"Commands": {"query": "zzzz"}})
        )
        .unwrap();
        self.input.flush().unwrap();
        let mut printed = Vec::new();
        loop {
            let mut text = String::new();
            assert_ne!(
                self.output.read_line(&mut text).unwrap(),
                0,
                "quickthorn-cli ended early after `{line}`"
            );
            if text.starts_with("result: ") {
                return printed;
            }
            printed.push(text.trim_end().to_owned());
        }
    }

    /// The one `<prefix>: <json>` record `line` printed.
    fn record(&mut self, line: &str, prefix: &str) -> Value {
        let printed = self.run(line);
        let tag = format!("{prefix}: ");
        let records: Vec<_> = printed
            .iter()
            .filter_map(|text| text.strip_prefix(&tag))
            .collect();
        assert_eq!(records.len(), 1, "`{line}` printed {printed:?}");
        serde_json::from_str(records[0]).unwrap()
    }

    fn query_api(&mut self, query: &Value) -> Value {
        writeln!(self.input, "query-api {query}").unwrap();
        self.input.flush().unwrap();
        loop {
            let mut text = String::new();
            assert_ne!(self.output.read_line(&mut text).unwrap(), 0, "ended early");
            if let Some(json) = text.strip_prefix("result: ") {
                return serde_json::from_str(json).unwrap();
            }
        }
    }

    /// The tab strip of `pane`: every tab snapshot, and the active tab's id.
    fn strip(&mut self, pane: &str) -> (Vec<Value>, u64) {
        let snapshot = self.query_api(&json!({"Workspace": null}));
        let side = &snapshot["Workspace"][pane];
        (
            side["tabs"].as_array().unwrap().clone(),
            side["active_tab"].as_u64().unwrap(),
        )
    }

    fn paths(&mut self, pane: &str) -> Vec<String> {
        self.strip(pane)
            .0
            .iter()
            .map(|tab| tab["path"].as_str().unwrap().to_owned())
            .collect()
    }

    /// The active tab's snapshot in `pane`.
    fn active(&mut self, pane: &str) -> Value {
        let (tabs, active) = self.strip(pane);
        tabs.into_iter()
            .find(|tab| tab["tab"].as_u64() == Some(active))
            .expect("the active tab is in the strip")
    }

    /// The row names `query window <pane>` printed, in order.
    fn rows(&mut self, pane: &str) -> Vec<String> {
        let printed = self.run(&format!("query window {pane}"));
        let summary = printed
            .iter()
            .position(|line| line.starts_with("window: "))
            .unwrap_or_else(|| panic!("no window summary in {printed:?}"));
        printed[..summary]
            .iter()
            .map(|row| row.split('\t').next().unwrap().to_owned())
            .collect()
    }

    fn cursor(&mut self, pane: &str) -> String {
        let printed = self.run(&format!("query cursor {pane}"));
        printed
            .iter()
            .find_map(|line| line.strip_prefix("cursor: "))
            .unwrap_or_else(|| panic!("no cursor line in {printed:?}"))
            .to_owned()
    }

    /// The back stack of the active tab of the active pane.
    fn back(&mut self) -> Vec<String> {
        self.run("query tab-history")
            .iter()
            .filter_map(|line| line.strip_prefix("back: "))
            .filter(|path| *path != "(none)")
            .map(str::to_owned)
            .collect()
    }

    fn hotlist(&mut self) -> Value {
        self.record(r#"query hotlist {"len":200}"#, "hotlist")
    }

    fn revision(&mut self) -> String {
        self.record(r#"query hotlist {"len":0}"#, "hotlist")["revision"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    /// Make `pane` the active pane.
    fn focus(&mut self, pane: &str) {
        let snapshot = self.query_api(&json!({"Workspace": null}));
        if snapshot["Workspace"]["active_side"] != pane {
            self.run("exec panel.switch");
        }
    }

    /// Navigate `pane` to the fixture folder `name`.
    fn go(&mut self, fx: &Fixture, pane: &str, name: &str) {
        self.focus(pane);
        self.run(&format!(
            "navigate {}",
            serde_json::to_string(&canonical(&fx.dir(name))).unwrap()
        ));
    }

    /// Left on `left`, right on `right`; the right pane ends active.
    fn arrange(&mut self, fx: &Fixture, left: &str, right: &str) {
        self.go(fx, "left", left);
        self.go(fx, "right", right);
    }

    fn finish(mut self) {
        drop(self.input);
        let mut rest = String::new();
        self.output.read_to_string(&mut rest).unwrap();
        let mut stderr = String::new();
        self.child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut stderr)
            .unwrap();
        assert!(self.child.wait().unwrap().success(), "stderr: {stderr}");
    }
}

fn strs(values: &[String]) -> Vec<&str> {
    values.iter().map(String::as_str).collect()
}

/// The strip shape a preset tab must show: sort, filter and exact row total.
fn view_of(tab: &Value) -> (String, String, Option<String>, u64) {
    (
        tab["path"].as_str().unwrap().to_owned(),
        format!(
            "{}/{}",
            tab["sort_key"].as_str().unwrap(),
            tab["sort_direction"].as_str().unwrap()
        ),
        tab["filter"].as_str().map(str::to_owned),
        tab["total"].as_u64().unwrap(),
    )
}

fn plain_view(path: String, total: u64) -> (String, String, Option<String>, u64) {
    (path, "Name/Asc".into(), None, total)
}

fn left_view(fx: &Fixture) -> (String, String, Option<String>, u64) {
    (
        canonical(&fx.dir("left")),
        "Size/Desc".into(),
        Some("*.txt".into()),
        left_rows().len() as u64,
    )
}

fn right_view(fx: &Fixture) -> (String, String, Option<String>, u64) {
    (
        canonical(&fx.dir("right")),
        "Mtime/Asc".into(),
        None,
        RIGHT_FILES.len() as u64,
    )
}

/// Assert `pane`'s active tab shows `view`, rows and cursor (read through
/// `query window` and `query cursor`, after the listing settles).
fn assert_pane(
    session: &mut Session,
    pane: &str,
    view: (String, String, Option<String>, u64),
    rows: &[&str],
    cursor: &str,
) {
    session.run("wait");
    let active = session.active(pane);
    assert_eq!(view_of(&active), view, "{pane} tab strip");
    let mut listed = Vec::with_capacity(rows.len() + 1);
    listed.push("..");
    listed.extend_from_slice(rows);
    assert_eq!(strs(&session.rows(pane)), listed, "{pane} window rows");
    assert_eq!(session.cursor(pane), cursor, "{pane} cursor");
}

#[test]
fn favorite_folder_open_keeps_tab_sort_unless_arrival_specifies_one() {
    let fx = Fixture::new(&["start", "plain"]);
    let mut record = FavoriteRecord::folder("", "with sort", local(&fx.dir("left")));
    let FavoritePlace::Folder(place) = &mut record.place else {
        panic!("expected a folder favorite");
    };
    place.view = Some(left_preset());
    fx.mutate(FavoriteMutation::Add { record });
    fx.folder("plain", None);

    let mut session = fx.start();
    session.go(&fx, "left", "start");
    let (_, original_tab) = session.strip("left");
    session.run(r#"exec view.sort {"key":"Ext","direction":"Desc"}"#);

    session.run(r#"exec hotlist.go {"name":"with sort","mode":"current"}"#);
    session.run("wait");
    assert_eq!(view_of(&session.active("left")), left_view(&fx));

    session.run(r#"exec hotlist.go {"name":"plain","mode":"current"}"#);
    session.run("wait");
    assert_eq!(
        view_of(&session.active("left")),
        (canonical(&fx.dir("plain")), "Ext/Desc".into(), None, 1)
    );
    assert_eq!(session.strip("left").1, original_tab);
    session.finish();
}

/// Add both panes (v2 store -> v3 with a backup), a preset, new-tabs / current
/// tabs / swapped activation, Undo open, then removal back to v2, each step
/// observed from the store file, a fresh process or a later query.
#[test]
fn pair_preset_activation_loop_across_fresh_processes() {
    let fx = Fixture::new(&["x", "y", "seed"]);
    // A v2 favorites store with a real folder in it, so the upgrade has
    // something to back up.
    fx.folder("seed", None);
    assert_eq!(fx.version(), 2);
    let v2_bytes = fs::read(fx.store.path()).unwrap();
    assert!(!fx.backup().exists());

    // Process 1: add both panes (left pane on `left`, right pane on `right`).
    let mut session = fx.start();
    session.arrange(&fx, "left", "right");
    let context = session.record("query folder-context", "folder-context");
    let revision = session.revision();
    session.run(&format!(
        "exec hotlist.add {}",
        json!({"both_panes": context, "expected_revision": revision})
    ));
    session.finish();

    // The store file now declares v3, and the backup holds the v2 bytes.
    assert_eq!(fx.version(), 3);
    assert_eq!(fs::read(fx.backup()).unwrap(), v2_bytes);

    // Process 2 (fresh) reads the pair back; then sets a preset on each side.
    let mut session = fx.start();
    let hotlist = session.hotlist();
    assert_eq!(hotlist["total"], 2);
    let entries = hotlist["entries"].as_array().unwrap();
    let pair = entries
        .iter()
        .find(|entry| entry["kind"] == "pair")
        .expect("the pair survived the process");
    let id = pair["id"].as_str().unwrap().to_owned();
    assert_eq!(
        pair["pair"]["left"]["target"],
        serde_json::to_value(local(&fx.dir("left"))).unwrap()
    );
    assert_eq!(
        pair["pair"]["right"]["target"],
        serde_json::to_value(local(&fx.dir("right"))).unwrap()
    );
    assert!(pair["pair"]["left"]["view"].is_null());
    let mut record = fx
        .store
        .load()
        .unwrap()
        .entries()
        .iter()
        .find(|entry| entry.id == id)
        .unwrap()
        .clone();
    let FavoritePlace::Pair { left, right } = record.place.clone() else {
        panic!("{record:?} is not a pair");
    };
    record.place = FavoritePlace::Pair {
        left: FavoritePlaceTarget {
            view: Some(left_preset()),
            ..left.clone()
        },
        right: FavoritePlaceTarget {
            view: Some(right_preset()),
            ..right.clone()
        },
    };
    let edit = FavoriteMutationArgs {
        native_variables: Default::default(),
        expected_revision: session.revision(),
        mutation: FavoriteMutation::Edit { record },
    };
    session.run(&format!(
        "exec hotlist.edit {}",
        serde_json::to_string(&edit).unwrap()
    ));
    session.finish();
    assert_eq!(fx.version(), 3);

    // Process 3 (fresh): the presets came back from disk; activate in new tabs.
    let mut session = fx.start();
    let hotlist = session.hotlist();
    let pair = hotlist["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == id.as_str())
        .unwrap()
        .clone();
    assert_eq!(pair["pair"]["left"]["view"]["landing"], "newest-file");
    assert_eq!(pair["pair"]["left"]["view"]["filter"], "*.txt");
    assert_eq!(pair["pair"]["right"]["view"]["sort"]["key"], "mtime");
    let saved_revision = hotlist["revision"].as_str().unwrap().to_owned();

    session.arrange(&fx, "x", "y");
    let (before_left, before_left_active) = session.strip("left");
    let (before_right, before_right_active) = session.strip("right");
    assert_eq!(before_left.len(), 1);
    session.run(&format!("exec hotlist.go {}", json!({"id": id})));
    session.run("wait");

    // Both panes gained a tab; the prior tabs are untouched.
    let (left_tabs, left_active) = session.strip("left");
    let (right_tabs, right_active) = session.strip("right");
    assert_eq!(left_tabs.len(), 2);
    assert_eq!(right_tabs.len(), 2);
    assert_eq!(left_tabs[0], before_left[0]);
    assert_eq!(right_tabs[0], before_right[0]);
    assert_ne!(left_active, before_left_active);
    assert_ne!(right_active, before_right_active);
    assert_eq!(
        view_of(&left_tabs[0]),
        plain_view(canonical(&fx.dir("x")), 1)
    );
    // The preset's sort, filter, row order and newest-file cursor, per side.
    assert_pane(
        &mut session,
        "left",
        left_view(&fx),
        &left_rows(),
        left_newest(),
    );
    assert_pane(&mut session, "right", right_view(&fx), &right_rows(), "..");
    // The default order and the unfiltered total are not what is shown.
    assert_ne!(left_rows(), names(&LEFT_FILES));
    assert_ne!(right_rows(), names(&RIGHT_FILES));
    assert_ne!(left_newest(), "bravo.log");

    // Undo open closes the two created tabs and restores the active ones.
    let state = session.record("query place-availability", "place-availability");
    assert_eq!(state["undo_open"]["state"], "available");
    session.run("exec hotlist.undo_open");
    assert_eq!(
        session.strip("left"),
        (before_left.clone(), before_left_active)
    );
    assert_eq!(
        session.strip("right"),
        (before_right.clone(), before_right_active)
    );
    let state = session.record("query place-availability", "place-availability");
    assert_eq!(state["undo_open"]["reasons"][0]["kind"], "no_receipt");

    // Current tabs: the active tabs navigate, and their history keeps where
    // they were.
    session.run(&format!(
        "exec hotlist.go {}",
        json!({"id": id, "pair_mode": "current_tabs"})
    ));
    session.run("wait");
    assert_eq!(session.strip("left").0.len(), 1);
    assert_eq!(session.strip("right").0.len(), 1);
    assert_pane(
        &mut session,
        "left",
        left_view(&fx),
        &left_rows(),
        left_newest(),
    );
    assert_pane(&mut session, "right", right_view(&fx), &right_rows(), "..");
    session.focus("right");
    assert_eq!(
        session.back(),
        [canonical(&fx.root), canonical(&fx.dir("y"))]
    );
    session.focus("left");
    assert_eq!(
        session.back(),
        [canonical(&fx.root), canonical(&fx.dir("x"))]
    );

    // Swapped: the sides exchange panes, presets travel with their side, and
    // the saved record does not change.
    session.run(&format!(
        "exec hotlist.go {}",
        json!({"id": id, "pair_mode": "current_tabs", "swap": true})
    ));
    session.run("wait");
    assert_pane(&mut session, "left", right_view(&fx), &right_rows(), "..");
    assert_pane(
        &mut session,
        "right",
        left_view(&fx),
        &left_rows(),
        left_newest(),
    );
    let after = session.hotlist();
    assert_eq!(after["revision"], saved_revision.as_str());
    let kept = after["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == id.as_str())
        .unwrap();
    assert_eq!(
        kept["pair"]["left"]["target"],
        serde_json::to_value(local(&fx.dir("left"))).unwrap()
    );
    session.finish();

    // Activation saved nothing.
    assert_eq!(fx.version(), 3);

    // Process 4 (fresh): drop the presets (still a pair, still v3), then the
    // pair itself, which lets the file return to v2.
    let mut session = fx.start();
    let mut record = fx
        .store
        .load()
        .unwrap()
        .entries()
        .iter()
        .find(|entry| entry.id == id)
        .unwrap()
        .clone();
    record.place = FavoritePlace::Pair { left, right };
    let edit = FavoriteMutationArgs {
        native_variables: Default::default(),
        expected_revision: session.revision(),
        mutation: FavoriteMutation::Edit { record },
    };
    session.run(&format!(
        "exec hotlist.edit {}",
        serde_json::to_string(&edit).unwrap()
    ));
    let cleared = session.hotlist();
    let pair = cleared["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == id.as_str())
        .unwrap();
    assert!(pair["pair"]["left"]["view"].is_null());
    assert!(pair["pair"]["right"]["view"].is_null());
    session.finish();
    assert_eq!(fx.version(), 3, "a pair without presets still needs v3");

    let mut session = fx.start();
    let remove = FavoriteMutationArgs {
        native_variables: Default::default(),
        expected_revision: session.revision(),
        mutation: FavoriteMutation::Remove { id: id.clone() },
    };
    session.run(&format!(
        "exec hotlist.remove {}",
        serde_json::to_string(&remove).unwrap()
    ));
    session.finish();
    assert_eq!(fx.version(), 2, "no pair left: the lowest version writes");
    assert!(fx.backup().exists(), "the backup is kept");

    // Process 5 (fresh) sees only the seeded folder.
    let mut session = fx.start();
    let hotlist = session.hotlist();
    assert_eq!(hotlist["total"], 1);
    assert_eq!(hotlist["entries"][0]["name"], "seed");
    assert_ne!(hotlist["entries"][0]["kind"], "pair");
    session.finish();
}

/// A three-entry group opens in saved order with the first tab active; an
/// oversized group is refused until truncation is accepted, then opens 16; and
/// Undo open closes what was opened and reactivates what was active.
#[test]
fn group_open_oversized_and_undo_loop() {
    let big: Vec<String> = (0..17).map(|n| format!("g{n:02}")).collect();
    let mut folders: Vec<&str> = vec!["x", "y", "t0", "t1", "t2"];
    folders.extend(big.iter().map(String::as_str));
    let fx = Fixture::new(&folders);
    let three = fx.group("Three", &["t2", "t0", "t1"]);
    let oversized = fx.group("Big", &big.iter().map(String::as_str).collect::<Vec<_>>());

    let mut session = fx.start();
    session.arrange(&fx, "x", "y");
    session.focus("left");
    let (before, before_active) = session.strip("left");
    let right_before = session.strip("right");
    assert_eq!(before.len(), 1);

    // Three entries: tabs in saved (not name) order, the first one active.
    session.run(&format!(
        "exec hotlist.open_group {}",
        json!({"group_id": three})
    ));
    session.run("wait");
    let saved_order = ["t2", "t0", "t1"];
    let expected: Vec<String> = std::iter::once(canonical(&fx.dir("x")))
        .chain(saved_order.iter().map(|name| canonical(&fx.dir(name))))
        .collect();
    assert_eq!(session.paths("left"), expected);
    let (tabs, active) = session.strip("left");
    assert_eq!(
        tabs[1]["tab"].as_u64().unwrap(),
        active,
        "first entry is active"
    );
    assert_eq!(
        session.strip("right"),
        right_before,
        "the other pane is untouched"
    );
    let rows = session.rows("left");
    assert_eq!(
        strs(&rows),
        ["..", "file.txt"],
        "the active group tab lists its folder"
    );

    // Undo open: the three tabs close and the earlier tab is active again.
    session.run("exec hotlist.undo_open");
    assert_eq!(session.strip("left"), (before.clone(), before_active));
    let state = session.record("query place-availability", "place-availability");
    assert_eq!(state["undo_open"]["reasons"][0]["kind"], "no_receipt");

    // Oversized, without acceptance: the typed limit error, and no new tabs.
    let refused = session.run(&format!(
        "exec-refused hotlist.open_group {}",
        json!({"group_id": oversized})
    ));
    assert!(
        refused
            .iter()
            .any(|line| line.starts_with("refused: ") && line.contains("GroupExceedsTabLimit")),
        "{refused:?}"
    );
    assert_eq!(session.strip("left"), (before.clone(), before_active));
    let state = session.record("query place-availability", "place-availability");
    assert_eq!(state["undo_open"]["reasons"][0]["kind"], "no_receipt");

    // With acceptance: the first 16 open, one is reported not attempted.
    let opened = session.record(
        &format!(
            "exec hotlist.open_group {}",
            json!({"group_id": oversized, "accept_truncation": true})
        ),
        "group-open",
    );
    assert_eq!(opened["eligible"], big.len());
    assert_eq!(opened["not_attempted"], 1);
    session.run("wait");
    let sixteen: Vec<String> = std::iter::once(canonical(&fx.dir("x")))
        .chain(big[..16].iter().map(|name| canonical(&fx.dir(name))))
        .collect();
    let on_screen = session.paths("left");
    assert_eq!(on_screen, sixteen);
    assert!(!on_screen.contains(&canonical(&fx.dir(&big[16]))));

    // Undo open closes all 16 at once.
    session.run("exec hotlist.undo_open");
    assert_eq!(session.strip("left"), (before, before_active));
    assert_eq!(session.strip("right"), right_before);
    session.finish();

    // Opening groups wrote nothing: the file is still v2 with no backup.
    assert_eq!(fx.version(), 2);
    assert!(!fx.backup().exists());
}
