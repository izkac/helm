//! Captured drop destinations (`pane-mouse-actions` 1.3/1.4).
//!
//! A drop names *where* it landed: the destination pane, its tab and folder,
//! the listing it was captured from, and — when the pointer was over a row —
//! that row's identity. Core resolves it once, for both entry points:
//!
//! - `file.copy` / `file.move` with `{"destination": …}` — the desktop's
//!   internal pane-to-pane drop (`CoreCommandGateway.transfer`);
//! - `Command::ImportFiles` with the same destination — external OS drops.
//!
//! Resolution: a real child directory row is the destination; background or an
//! ordinary file row means the pane's own folder; the synthetic parent row
//! refuses; any identity, tab, folder or listing mismatch refuses with no job
//! and no fallback; an internal drop onto its own source pane refuses. Omitting
//! the destination keeps the historical F5/F6 meaning (the other pane).
//!
//! Everything new is sent as JSON on purpose: the wire form is the contract
//! frontends use. Every refusal test first proves an equivalent *current*
//! destination is accepted, so a command that rejects every destination
//! cannot pass it, and then asserts the refused drop wrote nothing anywhere —
//! in particular not in the pane's own folder.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    ApiError, ApiErrorKind, Command, JobInfo, JobState, PaneSide, Query, QueryResult, TabId,
    WindowResult,
};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, Keymap, Registry, Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{DeleteMode, ListOptions, MountTable, VPath, VfsProvider};
use serde_json::{json, Value};

const LEFT: &str = "/left";
const RIGHT: &str = "/right";

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn side_name(pane: PaneSide) -> &'static str {
    match pane {
        PaneSide::Left => "left",
        PaneSide::Right => "right",
    }
}

fn until(what: &str, mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !predicate() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn assert_stale(err: &ApiError) {
    assert!(
        matches!(
            err.kind,
            ApiErrorKind::ContextScopeStale | ApiErrorKind::CursorGenerationMismatch { .. }
        ),
        "a stale captured destination must be a typed stale refusal, got {:?}",
        err.kind
    );
}

/// Sources on the left; on the right two child directories (so "which child"
/// is a real question), an ordinary file, and optionally a `..` directory row
/// standing in for the synthetic parent entry.
fn tree(with_parent_row: bool) -> Arc<FakeVfs> {
    let mut builder = FakeVfs::builder()
        .dir(LEFT)
        .dir(RIGHT)
        .file_with_content("/left/new.txt", b"new".to_vec())
        .file_with_content("/left/keep.txt", b"keep".to_vec())
        .file_with_content("/left/other.log", b"other".to_vec())
        .dir("/left/inner")
        .dir("/right/child")
        .dir("/right/docs")
        .file_with_content("/right/note.txt", b"note".to_vec());
    if with_parent_row {
        builder = builder.dir("/right/..");
    }
    Arc::new(builder.build())
}

struct Panel {
    ws: Workspace,
    registry: Registry<Workspace>,
    keymap: Keymap,
    vfs: Arc<FakeVfs>,
}

impl Panel {
    fn open() -> Self {
        Self::with_tree(tree(false))
    }

    fn open_with_parent_row() -> Self {
        Self::with_tree(tree(true))
    }

    fn with_tree(vfs: Arc<FakeVfs>) -> Self {
        let provider = Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>;
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), Arc::clone(&provider));
        let mut ws = Workspace::new(table, vp(LEFT), vp(RIGHT)).expect("workspace must open");
        let engine = quickthorn_ops::Engine::new(provider, ws.job_event_sink());
        ws.attach_engine(Arc::new(engine));
        let mut panel = Self {
            ws,
            registry: build_registry().expect("registry must build"),
            keymap: default_keymap().expect("shipped default keymap must load"),
            vfs,
        };
        panel.wait_listed();
        panel
    }

    fn wait_listed(&mut self) {
        until("both panes to finish enumerating", || {
            self.window(PaneSide::Left).complete && self.window(PaneSide::Right).complete
        });
    }

    fn ask(&mut self, query: Query) -> QueryResult {
        handle_query(Some(&mut self.ws), &self.registry, &self.keymap, query)
            .expect("query must answer")
    }

    fn exec(&mut self, id: &str, args: Value) -> Result<Option<QueryResult>, ApiError> {
        handle_command(
            &mut self.ws,
            &self.registry,
            Command::Execute {
                binding_chord: None,
                id: id.to_owned(),
                args,
            },
        )
    }

    fn tab(&mut self, pane: PaneSide) -> TabId {
        match self.ask(Query::Workspace) {
            QueryResult::Workspace(snapshot) => match pane {
                PaneSide::Left => snapshot.left.active_tab,
                PaneSide::Right => snapshot.right.active_tab,
            },
            other => panic!("expected QueryResult::Workspace, got {other:?}"),
        }
    }

    fn window(&mut self, pane: PaneSide) -> WindowResult {
        let tab = self.tab(pane);
        match self.ask(Query::ListWindow {
            tab,
            offset: 0,
            len: u32::MAX,
        }) {
            QueryResult::Window(window) => window,
            other => panic!("expected QueryResult::Window, got {other:?}"),
        }
    }

    fn index_of(&mut self, pane: PaneSide, name: &str) -> u64 {
        self.window(pane)
            .rows
            .iter()
            .position(|row| row.name == name)
            .unwrap_or_else(|| panic!("`{name}` must be visible in the {pane:?} pane"))
            as u64
    }

    /// Cursor onto a left-pane row, by the index the view reports.
    fn focus(&mut self, name: &str) {
        let index = self.index_of(PaneSide::Left, name);
        self.exec("cursor.to", json!({ "index": index }))
            .expect("cursor.to must succeed");
    }

    fn mark(&mut self, name: &str) {
        let index = self.index_of(PaneSide::Left, name);
        self.exec("select.toggle_at", json!({ "index": index }))
            .expect("select.toggle_at must succeed");
    }

    fn pane_path(&self, pane: PaneSide) -> String {
        self.ws
            .column(pane)
            .active()
            .file()
            .expect("file fixture")
            .path()
            .to_string()
    }

    /// The destination a drop over `pane`'s background captures.
    fn background(&mut self, pane: PaneSide) -> Value {
        let window = self.window(pane);
        let tab = self.tab(pane);
        json!({
            "pane": side_name(pane),
            "tab": tab.get(),
            "path": self.pane_path(pane),
            "source_id": window.source_id,
        })
    }

    /// The destination a drop over `pane`'s row `name` captures.
    fn row(&mut self, pane: PaneSide, name: &str) -> Value {
        let window = self.window(pane);
        let index = self.index_of(pane, name);
        let row = &window.rows[index as usize];
        // The parent entry has no listing id, so it carries no token. The
        // drop still names that view slot, and resolution refuses it.
        let token = if row.is_parent {
            None
        } else {
            Some(
                row.entry_token
                    .clone()
                    .expect("session windows carry entry tokens"),
            )
        };
        let mut destination = self.background(pane);
        destination["row"] = json!({
            "index": index,
            "generation": window.generation,
            "entry_token": token,
        });
        destination
    }

    fn transfer(&mut self, id: &str, destination: Value) -> Result<(), ApiError> {
        self.exec(id, json!({ "destination": destination }))
            .map(|_| ())
    }

    fn jobs(&mut self) -> Vec<JobInfo> {
        match self.ask(Query::Jobs) {
            QueryResult::Jobs(jobs) => jobs,
            other => panic!("expected QueryResult::Jobs, got {other:?}"),
        }
    }

    fn settle(&mut self) -> Vec<JobInfo> {
        until("every queued job to stop moving on its own", || {
            self.jobs()
                .iter()
                .all(|info| info.state.is_terminal() || info.state == JobState::AwaitingDecision)
        });
        self.jobs()
    }

    fn names(&self, dir: &str) -> Vec<String> {
        let mut names: Vec<String> = self
            .vfs
            .list(&vp(dir), ListOptions::default())
            .expect("list")
            .map(|entry| entry.expect("entry").name.display())
            .collect();
        names.sort();
        names
    }

    fn read(&self, path: &str) -> Vec<u8> {
        self.vfs
            .read(&vp(path))
            .expect("read must open")
            .read_to_end()
            .expect("read must drain")
    }

    /// Run `step` with the right pane active, then hand focus back to the left.
    fn on_right(&mut self, step: impl FnOnce(&mut Self)) {
        self.exec("panel.switch", Value::Null)
            .expect("panel.switch");
        step(self);
        self.wait_listed();
        self.exec("panel.switch", Value::Null)
            .expect("panel.switch");
    }

    /// A current destination is accepted: `other.log` copied into the right
    /// pane's current folder. Proves the command takes destinations at all
    /// before a refusal test's refusal can mean anything.
    fn accepted_control(&mut self) -> String {
        self.focus("other.log");
        let destination = self.background(PaneSide::Right);
        self.transfer("file.copy", destination)
            .expect("a current captured destination must be accepted");
        let jobs = self.settle();
        assert_eq!(jobs.len(), 1, "the control drop queues one job: {jobs:?}");
        assert_eq!(jobs[0].state, JobState::Completed, "{jobs:?}");
        let folder = self.pane_path(PaneSide::Right);
        assert_eq!(self.read(&format!("{folder}/other.log")), b"other");
        folder
    }

    /// The refused drop of `keep.txt` queued nothing and wrote it nowhere.
    fn assert_keep_landed_nowhere(&mut self, dirs: &[&str]) {
        let jobs = self.settle();
        assert_eq!(
            jobs.len(),
            1,
            "a refused drop queues no job beyond the control: {jobs:?}"
        );
        for dir in dirs {
            assert!(
                !self.names(dir).contains(&"keep.txt".to_owned()),
                "a refused drop must not write into {dir}"
            );
        }
        assert_eq!(self.read("/left/keep.txt"), b"keep", "the source is intact");
    }
}

// --- accepted destinations -------------------------------------------------

#[test]
fn copy_onto_a_child_directory_row_lands_inside_that_child() {
    let mut panel = Panel::open();
    panel.focus("new.txt");
    let destination = panel.row(PaneSide::Right, "child");

    panel
        .transfer("file.copy", destination)
        .expect("a current child row destination must be accepted");

    let jobs = panel.settle();
    assert_eq!(jobs.len(), 1, "exactly one copy job: {jobs:?}");
    assert_eq!(jobs[0].state, JobState::Completed, "{jobs:?}");
    assert_eq!(panel.read(&format!("{RIGHT}/child/new.txt")), b"new");
    assert!(
        !panel.names(RIGHT).contains(&"new.txt".to_owned()),
        "a child drop must not also land in the pane folder"
    );
    assert!(
        panel.names("/right/docs").is_empty(),
        "only the hovered child receives the file"
    );
    assert_eq!(panel.read("/left/new.txt"), b"new", "copy keeps the source");
}

#[test]
fn move_onto_a_child_directory_row_moves_the_selection_not_the_cursor_row() {
    let mut panel = Panel::open();
    panel.mark("keep.txt");
    panel.focus("other.log");
    let destination = panel.row(PaneSide::Right, "child");

    panel
        .transfer("file.move", destination)
        .expect("a current child row destination must be accepted");

    let jobs = panel.settle();
    assert_eq!(jobs.len(), 1, "exactly one move job: {jobs:?}");
    assert_eq!(jobs[0].state, JobState::Completed, "{jobs:?}");
    assert_eq!(
        panel.names("/right/child"),
        vec!["keep.txt"],
        "the marked row moves; the cursor row does not"
    );
    assert_eq!(panel.read(&format!("{RIGHT}/child/keep.txt")), b"keep");
    assert_eq!(
        panel.names(LEFT),
        vec!["inner", "new.txt", "other.log"],
        "move removes only the marked source"
    );
    assert!(!panel.names(RIGHT).contains(&"keep.txt".to_owned()));
}

#[test]
fn background_destination_targets_the_pane_folder() {
    let mut panel = Panel::open();
    panel.focus("new.txt");
    let destination = panel.background(PaneSide::Right);

    panel
        .transfer("file.copy", destination)
        .expect("a current background destination must be accepted");

    let jobs = panel.settle();
    assert_eq!(jobs.len(), 1, "exactly one copy job: {jobs:?}");
    assert_eq!(jobs[0].state, JobState::Completed, "{jobs:?}");
    let folder = panel.pane_path(PaneSide::Right);
    assert_eq!(panel.read(&format!("{folder}/new.txt")), b"new");
    assert!(panel.names("/right/child").is_empty());
}

#[test]
fn ordinary_file_row_targets_the_pane_folder_not_the_file() {
    let mut panel = Panel::open();
    panel.focus("new.txt");
    let destination = panel.row(PaneSide::Right, "note.txt");

    panel
        .transfer("file.copy", destination)
        .expect("a current file row destination must be accepted");

    let jobs = panel.settle();
    assert_eq!(jobs.len(), 1, "exactly one copy job: {jobs:?}");
    assert_eq!(
        jobs[0].state,
        JobState::Completed,
        "a file row resolves to its folder, never to the file itself: {jobs:?}"
    );
    let folder = panel.pane_path(PaneSide::Right);
    assert_eq!(panel.read(&format!("{folder}/new.txt")), b"new");
    assert_eq!(
        panel.read("/right/note.txt"),
        b"note",
        "the file row is untouched"
    );
    assert!(panel.names("/right/child").is_empty());
}

// --- refusals --------------------------------------------------------------

#[test]
fn synthetic_parent_row_refuses_without_a_job() {
    let mut panel = Panel::open_with_parent_row();
    let parent = panel.index_of(PaneSide::Right, "..");
    assert!(
        panel.window(PaneSide::Right).rows[parent as usize].is_dir,
        "fixture: the `..` row is a directory row, so only the parent rule can refuse it"
    );
    panel.accepted_control();

    panel.focus("keep.txt");
    let destination = panel.row(PaneSide::Right, "..");
    panel
        .transfer("file.copy", destination)
        .expect_err("the synthetic parent row is never a drop destination");

    panel.assert_keep_landed_nowhere(&[RIGHT, "/right/..", "/right/child", "/"]);
}

#[test]
fn replaced_child_refuses_instead_of_redirecting_to_the_pane_folder() {
    let mut panel = Panel::open();
    let captured = panel.row(PaneSide::Right, "child");

    // `child` stops being that directory: it is removed and a *file* of the
    // same name takes its place, and the pane re-lists.
    panel
        .vfs
        .delete(&vp("/right/child"), DeleteMode::Single)
        .expect("delete");
    let mut handle = panel
        .vfs
        .write(&vp("/right/child"), quickthorn_vfs::WriteOptions::default())
        .expect("write must open");
    handle.write_all(b"replacement").expect("write must land");
    handle.finish().expect("write must publish");
    panel.on_right(|panel| {
        panel.exec("nav.refresh", Value::Null).expect("nav.refresh");
    });
    let replacement = panel.index_of(PaneSide::Right, "child");
    assert!(
        !panel.window(PaneSide::Right).rows[replacement as usize].is_dir,
        "fixture: the re-listed `child` is the replacement file"
    );
    panel.accepted_control();

    panel.focus("keep.txt");
    let err = panel
        .transfer("file.copy", captured)
        .expect_err("a replaced child must refuse");

    assert_stale(&err);
    panel.assert_keep_landed_nowhere(&[RIGHT, "/right/docs"]);
    assert_eq!(
        panel.read("/right/child"),
        b"replacement",
        "the replacement is untouched"
    );
}

#[test]
fn a_row_identity_whose_token_names_another_object_refuses() {
    let mut panel = Panel::open();
    let child = panel.row(PaneSide::Right, "child");
    // `docs`'s current position and listing, carrying `child`'s object token:
    // exactly what a recycled row node would report.
    let mut recycled = panel.row(PaneSide::Right, "docs");
    recycled["row"]["entry_token"] = child["row"]["entry_token"].clone();
    assert_ne!(
        recycled["row"]["entry_token"],
        panel.row(PaneSide::Right, "docs")["row"]["entry_token"],
        "fixture: the two rows carry different object tokens"
    );
    panel.accepted_control();

    panel.focus("keep.txt");
    let err = panel
        .transfer("file.copy", recycled)
        .expect_err("a token for another object must refuse");

    assert_eq!(err.kind, ApiErrorKind::ContextScopeStale);
    panel.assert_keep_landed_nowhere(&[RIGHT, "/right/child", "/right/docs"]);
}

#[test]
fn a_navigated_destination_pane_refuses_background_and_row_destinations() {
    let mut panel = Panel::open();
    let background = panel.background(PaneSide::Right);
    let child = panel.row(PaneSide::Right, "child");

    panel.on_right(|panel| {
        handle_command(
            &mut panel.ws,
            &panel.registry,
            Command::Navigate {
                path: "/right/docs".into(),
            },
        )
        .expect("navigate");
    });
    assert_eq!(panel.pane_path(PaneSide::Right), "/right/docs");
    panel.accepted_control();

    panel.focus("keep.txt");
    // The clipboard-paste shape carries no listing identity: the tab and
    // folder checks alone must refuse it.
    let mut folder_only = background.clone();
    folder_only.as_object_mut().unwrap().remove("source_id");
    for stale in [background, folder_only, child] {
        let err = panel
            .transfer("file.copy", stale.clone())
            .expect_err("a destination captured before navigation must refuse");
        assert_stale(&err);
    }

    panel.assert_keep_landed_nowhere(&[RIGHT, "/right/child", "/right/docs"]);
}

#[test]
fn a_changed_destination_tab_refuses() {
    let mut panel = Panel::open();
    let background = panel.background(PaneSide::Right);
    let child = panel.row(PaneSide::Right, "child");

    panel.on_right(|panel| {
        panel.exec("tab.new", Value::Null).expect("tab.new");
    });
    assert_ne!(
        json!(panel.tab(PaneSide::Right).get()),
        background["tab"],
        "fixture: the right pane shows another tab"
    );
    panel.accepted_control();

    panel.focus("keep.txt");
    // The clipboard-paste shape carries no listing identity: the tab and
    // folder checks alone must refuse it.
    let mut folder_only = background.clone();
    folder_only.as_object_mut().unwrap().remove("source_id");
    for stale in [background, folder_only, child] {
        let err = panel
            .transfer("file.copy", stale.clone())
            .expect_err("a destination captured on another tab must refuse");
        assert_stale(&err);
    }

    panel.assert_keep_landed_nowhere(&[RIGHT, "/right/child", "/right/docs"]);
}

#[test]
fn a_row_captured_before_the_view_changed_refuses() {
    let mut panel = Panel::open();
    let before = panel.window(PaneSide::Right);
    let captured = panel.row(PaneSide::Right, "child");

    // Same listing, another view of it: the filter moves the generation.
    panel.on_right(|panel| {
        panel
            .exec("nav.quick_filter", json!({ "pattern": "c*" }))
            .expect("quick filter");
    });
    let after = panel.window(PaneSide::Right);
    assert_eq!(
        after.source_id, before.source_id,
        "fixture: the listing itself was not replaced"
    );
    assert_ne!(
        after.generation, before.generation,
        "fixture: the rendered view changed"
    );
    panel.accepted_control();

    panel.focus("keep.txt");
    let err = panel
        .transfer("file.copy", captured)
        .expect_err("a row captured from an older view must refuse");

    assert_stale(&err);
    panel.assert_keep_landed_nowhere(&[RIGHT, "/right/child", "/right/docs"]);
}

#[test]
fn same_pane_internal_drop_refuses() {
    let mut panel = Panel::open();
    panel.accepted_control();

    panel.focus("keep.txt");
    let background = panel.background(PaneSide::Left);
    let inner = panel.row(PaneSide::Left, "inner");
    for own_pane in [background, inner] {
        panel
            .transfer("file.copy", own_pane)
            .expect_err("an internal drop onto its own source pane must refuse");
    }

    panel.assert_keep_landed_nowhere(&[RIGHT, "/left/inner"]);
    assert_eq!(
        panel.names(LEFT),
        vec!["inner", "keep.txt", "new.txt", "other.log"],
        "nothing was copied beside the source either"
    );
}

// --- compatibility ---------------------------------------------------------

/// F5/F6, `quickthorn-cli` and the TUI send no destination: the other pane's folder.
#[test]
fn omitted_destination_keeps_the_other_pane_folder() {
    for id in ["file.copy", "file.move"] {
        let mut panel = Panel::open();
        panel.focus("new.txt");

        panel.exec(id, Value::Null).expect("bare dispatch");

        let jobs = panel.settle();
        assert_eq!(jobs.len(), 1, "{id}: one job: {jobs:?}");
        assert_eq!(jobs[0].state, JobState::Completed, "{id}: {jobs:?}");
        let folder = panel.pane_path(PaneSide::Right);
        assert_eq!(panel.read(&format!("{folder}/new.txt")), b"new", "{id}");
        assert!(panel.names("/right/child").is_empty(), "{id}");
    }
}

// --- external imports ------------------------------------------------------

struct Disk {
    ws: Workspace,
    reg: Registry<Workspace>,
    keys: Keymap,
    root: tempfile::TempDir,
}

impl Disk {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("src")).unwrap();
        std::fs::create_dir_all(root.path().join("dst/child")).unwrap();
        std::fs::write(root.path().join("src/alpha.txt"), "alpha").unwrap();
        std::fs::write(root.path().join("src/beta.txt"), "beta").unwrap();
        std::fs::write(root.path().join("dst/note.txt"), "note").unwrap();
        let mut ws = Workspace::new(
            MountTable::platform_local(),
            VPath::from_os_path(&root.path().join("src")).unwrap(),
            VPath::from_os_path(&root.path().join("dst")).unwrap(),
        )
        .unwrap();
        ws.attach_engine(Arc::new(quickthorn_ops::Engine::new(
            ws.vfs_provider(),
            ws.job_event_sink(),
        )));
        let mut disk = Self {
            ws,
            reg: build_registry().unwrap(),
            keys: default_keymap().unwrap(),
            root,
        };
        disk.wait_listed();
        disk
    }

    fn wait_listed(&mut self) {
        until("both panes to finish enumerating", || {
            self.window(PaneSide::Left).complete && self.window(PaneSide::Right).complete
        });
    }

    fn ask(&mut self, query: Query) -> QueryResult {
        handle_query(Some(&mut self.ws), &self.reg, &self.keys, query).unwrap()
    }

    fn window(&mut self, pane: PaneSide) -> WindowResult {
        let tab = self.ws.column(pane).active().id();
        match self.ask(Query::ListWindow {
            tab,
            offset: 0,
            len: u32::MAX,
        }) {
            QueryResult::Window(window) => window,
            other => panic!("expected a window, got {other:?}"),
        }
    }

    fn root(&self) -> &Path {
        self.root.path()
    }

    /// The destination an OS drop over the right pane's row `name` captures.
    fn row(&mut self, name: &str) -> Value {
        let window = self.window(PaneSide::Right);
        let index = window
            .rows
            .iter()
            .position(|row| row.name == name)
            .unwrap_or_else(|| panic!("`{name}` must be visible"));
        let tab = self.ws.column(PaneSide::Right).active();
        json!({
            "pane": "right",
            "tab": tab.id().get(),
            "path": tab.file().expect("file fixture").path().to_string(),
            "source_id": window.source_id,
            "row": {
                "index": index,
                "generation": window.generation,
                "entry_token": window.rows[index].entry_token.clone().expect("entry token"),
            },
        })
    }

    fn import(&mut self, destination: Value, name: &str) -> Result<Option<QueryResult>, ApiError> {
        let source = self.root().join("src").join(name);
        let command: Command = serde_json::from_value(json!({
            "ImportFiles": {
                "destination": destination,
                "sources": [source.to_str().unwrap()],
                "intent": "Copy",
                "conflict": "Fail",
                "error": "Stop",
            }
        }))
        .expect("ImportFiles with a captured destination row must be public API");
        handle_command(&mut self.ws, &self.reg, command)
    }

    fn settle(&mut self, id: quickthorn_api::JobId) -> JobInfo {
        let mut settled = None;
        until("the import job to settle", || {
            if let QueryResult::Job(Some(info)) = self.ask(Query::Job { job: id }) {
                if info.state.is_terminal() || info.state == JobState::AwaitingDecision {
                    settled = Some(info);
                    return true;
                }
            }
            false
        });
        settled.unwrap()
    }

    fn jobs(&mut self) -> Vec<JobInfo> {
        match self.ask(Query::Jobs) {
            QueryResult::Jobs(jobs) => jobs,
            other => panic!("expected jobs, got {other:?}"),
        }
    }

    fn queued(&mut self, outcome: Result<Option<QueryResult>, ApiError>) -> JobInfo {
        let Some(QueryResult::JobQueued(id)) = outcome.expect("the import must be accepted") else {
            panic!("an accepted import names its queued job");
        };
        self.settle(id)
    }
}

#[test]
fn import_onto_a_child_directory_row_lands_inside_that_child() {
    let mut disk = Disk::new();
    let destination = disk.row("child");

    let outcome = disk.import(destination, "alpha.txt");
    let job = disk.queued(outcome);

    assert_eq!(job.state, JobState::Completed, "{job:?}");
    let dst = disk.root().join("dst");
    assert_eq!(
        std::fs::read(dst.join("child/alpha.txt")).unwrap(),
        b"alpha"
    );
    assert!(
        !dst.join("alpha.txt").exists(),
        "a child drop must not also land in the pane folder"
    );
}

#[test]
fn import_with_a_stale_row_identity_refuses() {
    let mut disk = Disk::new();
    let stale = disk.row("child");
    handle_command(
        &mut disk.ws,
        &disk.reg,
        Command::Execute {
            binding_chord: None,
            id: "panel.switch".into(),
            args: Value::Null,
        },
    )
    .unwrap();
    handle_command(
        &mut disk.ws,
        &disk.reg,
        Command::Execute {
            binding_chord: None,
            id: "nav.refresh".into(),
            args: Value::Null,
        },
    )
    .unwrap();
    disk.wait_listed();

    let fresh = disk.row("child");
    let outcome = disk.import(fresh, "beta.txt");
    let control = disk.queued(outcome);
    assert_eq!(control.state, JobState::Completed, "{control:?}");

    let err = disk
        .import(stale, "alpha.txt")
        .expect_err("an import captured over a superseded listing must refuse");

    assert_stale(&err);
    assert_eq!(disk.jobs().len(), 1, "the refused import queued nothing");
    let dst = disk.root().join("dst");
    assert!(
        !dst.join("alpha.txt").exists(),
        "no fallback to the pane folder"
    );
    assert!(!dst.join("child/alpha.txt").exists());
    assert_eq!(std::fs::read(dst.join("child/beta.txt")).unwrap(), b"beta");
}
