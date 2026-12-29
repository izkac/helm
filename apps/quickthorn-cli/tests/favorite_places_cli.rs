//! favorite-places task 4.3: every place action is reachable through
//! `quickthorn-cli workspace`, and its answers print as records.
//!
//! One interactive session per test against a real directory tree and a real
//! favorites store. Assertions read the store file, the `query hotlist` records
//! and the workspace tab strips; the printed record is parsed, never matched
//! as text. The full product loop (sort, filter, cursor, fresh process) is
//! task 4.4.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use quickthorn_api::{
    FavoriteGroup, FavoriteLanding, FavoriteMutation, FavoriteMutationArgs, FavoritePlace,
    FavoritePlaceTarget, FavoriteRecord, FavoriteTarget, FavoriteViewPreset,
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

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    store: quickthorn_core::FavoriteStore,
}

impl Fixture {
    /// `root/<name>` folders, each holding one file.
    fn new(names: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        for name in names {
            fs::create_dir_all(root.join(name)).unwrap();
            fs::write(root.join(name).join("file.txt"), b"x").unwrap();
        }
        let store = quickthorn_core::FavoriteStore::at(dir.path().join("hotlist.toml"));
        Self {
            _dir: dir,
            root,
            store,
        }
    }

    fn dir(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    fn start(&self) -> Session {
        let stores = self._dir.path().join("stores");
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

    /// Seed a record or group straight into the store file.
    fn mutate(&self, mutation: FavoriteMutation) -> quickthorn_api::FavoriteMutationResult {
        let revision = self.store.load().unwrap().revision();
        self.store.mutate(Some(&revision), mutation).unwrap().1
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
            self.mutate(FavoriteMutation::Add {
                record: FavoriteRecord {
                    group_id: Some(id.clone()),
                    ..FavoriteRecord::folder("", *folder, local(&self.dir(folder)))
                },
            });
        }
        id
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

    /// Every tab of `pane`: (id, path), and the active tab's id.
    fn tabs(&mut self, pane: &str) -> (Vec<(u64, String)>, u64) {
        let snapshot = self.query_api(&json!({"Workspace": null}));
        let side = &snapshot["Workspace"][pane];
        let tabs = side["tabs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tab| {
                (
                    tab["tab"].as_u64().unwrap(),
                    tab["path"].as_str().unwrap().to_owned(),
                )
            })
            .collect();
        (tabs, side["active_tab"].as_u64().unwrap())
    }

    fn paths(&mut self, pane: &str) -> Vec<String> {
        self.tabs(pane)
            .0
            .into_iter()
            .map(|(_, path)| path)
            .collect()
    }

    fn revision(&mut self) -> String {
        self.record("query hotlist", "hotlist")["revision"]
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

fn outcome_kind(outcome: &Value) -> &str {
    outcome["outcome"]["kind"].as_str().unwrap()
}

/// Add both panes, preset, pair activation (new, current, swapped, pick-only),
/// group open (with and without truncation) and Undo open, all through `exec`.
#[test]
fn cli_drives_every_place_action() {
    let names: Vec<String> = (0..17).map(|n| format!("g{n:02}")).collect();
    let mut all: Vec<&str> = vec!["left", "right", "x", "y", "t0", "t1", "t2"];
    all.extend(names.iter().map(String::as_str));
    let fx = Fixture::new(&all);
    let mut session = fx.start();
    session.arrange(&fx, "left", "right");

    // Add both panes.
    let context = session.record("query folder-context", "folder-context");
    let revision = session.revision();
    let added = session.record(
        &format!(
            "exec hotlist.add {}",
            json!({"both_panes": context, "expected_revision": revision})
        ),
        "favorite-mutation",
    );
    let id = added["record_id"].as_str().unwrap().to_owned();
    let saved = fx.store.load().unwrap();
    let record = saved.entries().iter().find(|r| r.id == id).unwrap().clone();
    let FavoritePlace::Pair { left, right } = &record.place else {
        panic!("expected a pair, got {record:?}");
    };
    assert_eq!(left.target, local(&fx.dir("left")));
    assert_eq!(right.target, local(&fx.dir("right")));

    // `query hotlist` prints the record's kind and both sides.
    let hotlist = session.record("query hotlist", "hotlist");
    let entry = &hotlist["entries"][0];
    assert_eq!(entry["id"], id.as_str());
    assert_eq!(entry["kind"], "pair");
    assert_eq!(
        entry["pair"]["left"]["target"],
        serde_json::to_value(local(&fx.dir("left"))).unwrap()
    );
    assert_eq!(
        entry["pair"]["right"]["target"],
        serde_json::to_value(local(&fx.dir("right"))).unwrap()
    );

    // Set a preset on the left side through the edit command.
    let mut edited = record.clone();
    edited.place = FavoritePlace::Pair {
        left: FavoritePlaceTarget {
            target: left.target.clone(),
            view: Some(FavoriteViewPreset {
                landing: Some(FavoriteLanding::NewestFile),
                ..FavoriteViewPreset::default()
            }),
        },
        right: right.clone(),
    };
    let revision = session.revision();
    let edit = FavoriteMutationArgs {
        native_variables: Default::default(),
        expected_revision: revision,
        mutation: FavoriteMutation::Edit { record: edited },
    };
    session.run(&format!(
        "exec hotlist.edit {}",
        serde_json::to_string(&edit).unwrap()
    ));
    let hotlist = session.record("query hotlist", "hotlist");
    assert_eq!(
        hotlist["entries"][0]["pair"]["left"]["view"]["landing"],
        "newest-file"
    );
    assert!(hotlist["entries"][0]["pair"]["right"]["view"].is_null());
    // ... and clear it again.
    let mut cleared = fx.store.load().unwrap().entries()[0].clone();
    cleared.place = record.place.clone();
    let revision = session.revision();
    session.run(&format!(
        "exec hotlist.edit {}",
        serde_json::to_string(&FavoriteMutationArgs {
            native_variables: Default::default(),
            expected_revision: revision,
            mutation: FavoriteMutation::Edit { record: cleared },
        })
        .unwrap()
    ));
    let hotlist = session.record("query hotlist", "hotlist");
    assert!(hotlist["entries"][0]["pair"]["left"]["view"].is_null());

    // Pick-only side: a destination, and no workspace change.
    let before = (session.paths("left"), session.paths("right"));
    let pick = session.record(
        &format!("exec hotlist.go {}", json!({"id": id, "side": "right"})),
        "folder-destination",
    );
    assert_eq!(pick["path"], canonical(&fx.dir("right")).as_str());
    assert_eq!((session.paths("left"), session.paths("right")), before);

    // Activate in new tabs: each pane gains a tab at its side's folder.
    session.arrange(&fx, "x", "y");
    let opened = session.record(
        &format!("exec hotlist.go {}", json!({"id": id})),
        "pair-open",
    );
    assert_eq!(opened["id"], id.as_str());
    assert_eq!(opened["mode"], "new_tabs");
    assert_eq!(opened["swapped"], false);
    assert_eq!(opened["undo_available"], true);
    assert_eq!(opened["left"]["pane"], "left");
    assert_eq!(opened["right"]["pane"], "right");
    assert_eq!(outcome_kind(&opened["left"]), "opened");
    let (tabs, active) = session.tabs("left");
    assert_eq!(tabs.len(), 2);
    assert_eq!(tabs.last().unwrap().1, canonical(&fx.dir("left")));
    assert_eq!(opened["left"]["outcome"]["tab"], active);

    // Swapped, in the current tabs: the sides exchange panes.
    let swapped = session.record(
        &format!(
            "exec hotlist.go {}",
            json!({"id": id, "pair_mode": "current_tabs", "swap": true})
        ),
        "pair-open",
    );
    assert_eq!(swapped["mode"], "current_tabs");
    assert_eq!(swapped["swapped"], true);
    assert_eq!(swapped["left"]["pane"], "right");
    assert_eq!(swapped["right"]["pane"], "left");
    let (left_tabs, left_active) = session.tabs("left");
    let active_path = &left_tabs
        .iter()
        .find(|(tab, _)| *tab == left_active)
        .unwrap()
        .1;
    assert_eq!(*active_path, canonical(&fx.dir("right")));

    // Open a three-entry group as tabs in the invoking (left) pane.
    let group = fx.group("Three", &["t0", "t1", "t2"]);
    session.run("exec hotlist.refresh");
    session.focus("left");
    let before = session.paths("left");
    let group_open = session.record(
        &format!("exec hotlist.open_group {}", json!({"group_id": group})),
        "group-open",
    );
    assert_eq!(group_open["eligible"], 3);
    assert_eq!(group_open["not_attempted"], 0);
    let entries = group_open["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 3);
    assert!(entries.iter().all(|entry| outcome_kind(entry) == "opened"));
    let paths = session.paths("left");
    assert_eq!(
        paths[before.len()..],
        names_as_paths(&fx, &["t0", "t1", "t2"])
    );

    // An oversized group is refused until truncation is accepted.
    let big = fx.group("Big", &names.iter().map(String::as_str).collect::<Vec<_>>());
    session.run("exec hotlist.refresh");
    let refused = session.run(&format!(
        "exec-refused hotlist.open_group {}",
        json!({"group_id": big})
    ));
    assert!(
        refused
            .iter()
            .any(|text| text.starts_with("refused: ") && text.contains("GroupExceedsTabLimit")),
        "{refused:?}"
    );
    let tab_count = session.paths("left").len();
    let truncated = session.record(
        &format!(
            "exec hotlist.open_group {}",
            json!({"group_id": big, "accept_truncation": true})
        ),
        "group-open",
    );
    assert_eq!(truncated["eligible"], 17);
    assert_eq!(truncated["entries"].as_array().unwrap().len(), 16);
    assert_eq!(truncated["not_attempted"], 1);
    assert_eq!(session.paths("left").len(), tab_count + 16);

    // Availability reflects the receipt, then Undo open consumes it.
    let state = session.record("query place-availability", "place-availability");
    assert_eq!(state["undo_open"]["state"], "available");
    let undone = session.record("exec hotlist.undo_open", "undo-open");
    let tabs = undone["tabs"].as_array().unwrap();
    assert_eq!(tabs.len(), 16);
    assert!(tabs.iter().all(|tab| tab["outcome"] == "closed"));
    assert_eq!(session.paths("left").len(), tab_count);
    let state = session.record("query place-availability", "place-availability");
    assert_eq!(state["undo_open"]["state"], "unavailable");
    assert_eq!(state["undo_open"]["reasons"][0]["kind"], "no_receipt");
    session.finish();
}

fn names_as_paths(fx: &Fixture, names: &[&str]) -> Vec<String> {
    names.iter().map(|name| canonical(&fx.dir(name))).collect()
}

/// A catalogue pane cannot become a pair side: availability names the pane and
/// `exec` saves nothing.
#[test]
fn catalogue_pane_is_reported_and_saves_nothing() {
    let fx = Fixture::new(&["left", "right"]);
    let mut session = fx.start();
    session.arrange(&fx, "left", "right");
    session.run(r#"exec locations.browse_network {"pane":"right"}"#);
    let state = session.record("query place-availability", "place-availability");
    assert_eq!(state["add_both_panes"]["state"], "unavailable");
    assert_eq!(
        state["add_both_panes"]["reasons"],
        json!([{"kind": "pane_not_durable", "pane": "right"}])
    );
    assert!(state.get("open_group").is_none(), "no group was named");
    let context = session.record("query folder-context", "folder-context");
    let revision = session.revision();
    let printed = session.run(&format!(
        "exec-refused hotlist.add {}",
        json!({"both_panes": context, "expected_revision": revision})
    ));
    assert!(
        printed.iter().any(|text| text.starts_with("refused: ")
            && text.contains("FavoriteValidation")
            && text.contains("right")),
        "{printed:?}"
    );
    assert!(fx.store.load().unwrap().entries().is_empty());
    session.finish();
}

/// Open group names its unavailable reasons by group.
#[test]
fn place_availability_reports_group_reasons() {
    let fx = Fixture::new(&["left", "right", "g"]);
    let empty = fx.group("Empty", &[]);
    let full = fx.group("Full", &["g"]);
    let mut session = fx.start();
    let state = session.record(
        &format!("query place-availability {full}"),
        "place-availability",
    );
    assert_eq!(state["open_group"]["state"], "available");
    let state = session.record(
        &format!("query place-availability {empty}"),
        "place-availability",
    );
    assert_eq!(
        state["open_group"]["reasons"],
        json!([{"kind": "group_empty", "group_id": empty}])
    );
    session.finish();
}
