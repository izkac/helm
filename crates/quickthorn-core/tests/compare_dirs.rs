//! Directory comparison through the workspace command and query API.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{Command, PaneSide, Query, QueryResult, WindowResult};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, Keymap, Registry, Workspace,
};
use quickthorn_testkit::{FakeVfs, OpKind};
use quickthorn_vfs::{Capabilities, ListOptions, ListingStream, MountTable, VPath, VfsProvider};
use serde_json::{json, Value};

struct DatedFake {
    tree: FakeVfs,
    insensitive_left: bool,
    insensitive_right: bool,
}

impl VfsProvider for DatedFake {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            list: true,
            metadata: true,
            metadata_no_follow: true,
            read: true,
            ..Capabilities::default()
        }
    }

    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        self.tree.metadata(path)
    }

    fn metadata_no_follow(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        self.tree.metadata_no_follow(path)
    }

    fn read(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::ReadHandle> {
        self.tree.read(path)
    }

    fn case_insensitive_names(&self, path: &VPath) -> bool {
        if path == &vp("/left") {
            self.insensitive_left
        } else {
            self.insensitive_right
        }
    }

    fn list(&self, path: &VPath, options: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
        let left = path == &vp("/left");
        Ok(ListingStream::from_iter(
            self.tree.list(path, options)?.map(move |entry| {
                let mut entry = entry?;
                entry.metadata.mtime = match entry.name.as_os_str().to_str() {
                    Some("new-left.txt") => Some(if left { 200 } else { 100 }),
                    Some("new-right.txt") => Some(if left { i64::MIN } else { i64::MAX }),
                    Some("same.txt" | "Case.txt" | "case.txt") => Some(100),
                    Some("near.txt") => Some(if left { 102 } else { 100 }),
                    Some("unknown.txt") if left => Some(200),
                    _ => None,
                };
                Ok(entry)
            }),
        ))
    }
}

fn vp(path: &str) -> VPath {
    VPath::parse(path).unwrap()
}

struct CompareWorkspace {
    ws: Workspace,
    registry: Registry<Workspace>,
    keymap: Keymap,
    vfs: Arc<DatedFake>,
}

impl CompareWorkspace {
    fn new(insensitive_left: bool, insensitive_right: bool) -> Self {
        let mut fixture = FakeVfs::builder()
            .dir("/left")
            .dir("/right")
            .dir("/left/folder.txt")
            .dir("/right/conflict.txt")
            .file_named("/right", "..", 99)
            .symlink("/right/link.txt", Some(quickthorn_vfs::TargetKind::File))
            .file("/left/conflict.txt", 1)
            .file("/left/only-left.txt", 1)
            .file("/right/only-right.txt", 1)
            .file("/left/Case.txt", 1)
            .file("/right/case.txt", 1)
            .file("/left/filtered.log", 1)
            .file("/right/filtered.log", 1)
            .hidden_file("/left/.hidden.txt", 1);
        for name in [
            "new-left.txt",
            "new-right.txt",
            "same.txt",
            "near.txt",
            "unknown.txt",
        ] {
            fixture = fixture
                .file(&format!("/left/{name}"), 1)
                .file(&format!("/right/{name}"), 2);
        }
        let vfs = Arc::new(DatedFake {
            tree: fixture.build(),
            insensitive_left,
            insensitive_right,
        });
        let mut table = MountTable::new();
        table.mount(vp("/"), vfs.clone());
        let mut result = Self {
            ws: Workspace::new(table, vp("/left"), vp("/right")).unwrap(),
            registry: build_registry().unwrap(),
            keymap: default_keymap().unwrap(),
            vfs,
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while !result.window(PaneSide::Left).complete || !result.window(PaneSide::Right).complete {
            assert!(Instant::now() < deadline, "both listings must finish");
            std::thread::sleep(Duration::from_millis(2));
        }
        result
    }

    fn query(&mut self, query: Query) -> QueryResult {
        handle_query(Some(&mut self.ws), &self.registry, &self.keymap, query).unwrap()
    }

    fn window(&mut self, pane: PaneSide) -> WindowResult {
        let QueryResult::Workspace(snapshot) = self.query(Query::Workspace) else {
            panic!("expected workspace");
        };
        let tab = match pane {
            PaneSide::Left => snapshot.left.active_tab,
            PaneSide::Right => snapshot.right.active_tab,
        };
        let QueryResult::Window(window) = self.query(Query::ListWindow {
            tab,
            offset: 0,
            len: 40,
        }) else {
            panic!("expected window");
        };
        window
    }

    fn exec(&mut self, id: &str, args: Value) {
        handle_command(
            &mut self.ws,
            &self.registry,
            Command::Execute {
                id: id.into(),
                args,
                binding_chord: None,
            },
        )
        .unwrap();
    }

    fn marks(&mut self, pane: PaneSide) -> BTreeSet<String> {
        self.window(pane)
            .rows
            .into_iter()
            .filter(|row| row.selected)
            .map(|row| row.name)
            .collect()
    }
}

fn names(expected: &[&str]) -> BTreeSet<String> {
    expected.iter().map(|name| (*name).into()).collect()
}

#[test]
fn compare_dirs_replaces_marks_in_both_panes_from_loaded_filtered_rows() {
    let mut fixture = CompareWorkspace::new(false, true);
    fixture.exec("select.all", Value::Null);
    fixture.exec("nav.quick_filter", json!({ "pattern": "*.txt" }));
    fixture.exec("cursor.to", json!({ "index": 2 }));
    fixture.exec("panel.switch", Value::Null);
    fixture.exec("select.all", Value::Null);
    fixture.exec("cursor.to", json!({ "index": 0 }));
    let before = fixture.query(Query::Workspace);
    let panes = [PaneSide::Left, PaneSide::Right];
    let cursors = panes.map(|pane| fixture.window(pane).cursor_index);
    let reads = [
        OpKind::List,
        OpKind::Metadata,
        OpKind::MetadataNoFollow,
        OpKind::Read,
    ];
    let before_reads = reads.map(|op| fixture.vfs.tree.call_count(op));

    fixture.exec("panel.compare_dirs", Value::Null);

    assert_eq!(fixture.query(Query::Workspace), before, "focus stays put");
    assert_eq!(panes.map(|pane| fixture.window(pane).cursor_index), cursors);
    assert_eq!(
        fixture.marks(PaneSide::Left),
        names(&["Case.txt", "near.txt", "new-left.txt", "only-left.txt"]),
    );
    assert_eq!(
        fixture.marks(PaneSide::Right),
        names(&[
            "case.txt",
            "filtered.log",
            "new-right.txt",
            "only-right.txt"
        ]),
    );
    fixture.exec("panel.switch", Value::Null);
    fixture.exec("nav.quick_filter", json!({ "pattern": "" }));
    assert!(!fixture.marks(PaneSide::Left).contains("filtered.log"));
    assert_eq!(
        reads.map(|op| fixture.vfs.tree.call_count(op)),
        before_reads
    );
}

#[test]
fn compare_dirs_folds_only_two_insensitive_panes_and_accepts_timestamp_tolerance() {
    let mut fixture = CompareWorkspace::new(true, true);
    fixture.exec(
        "panel.compare_dirs",
        json!({ "timestamp_tolerance_secs": 2 }),
    );
    assert_eq!(
        fixture.marks(PaneSide::Left),
        names(&["new-left.txt", "only-left.txt"])
    );
    assert_eq!(
        fixture.marks(PaneSide::Right),
        names(&["new-right.txt", "only-right.txt"])
    );
}

#[test]
fn compare_dirs_leaves_both_the_stored_dotdot_file_and_parent_row_unmarked() {
    let mut fixture = CompareWorkspace::new(false, false);
    fixture.exec("panel.compare_dirs", Value::Null);
    let window = fixture.window(PaneSide::Right);
    for is_parent in [true, false] {
        let row = window
            .rows
            .iter()
            .find(|row| row.name == ".." && row.is_parent == is_parent)
            .expect("the fixture has a virtual parent and a stored file named ..");
        assert!(!row.selected);
    }
}
