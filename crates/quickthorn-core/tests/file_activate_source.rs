//! `file.activate` source identity / generation, and preserved `nav.enter`.
#![allow(clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{ApiErrorKind, Command, PaneSide, Query, QueryResult, WindowResult};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, ListingSession, Registry,
    Workspace,
};
use quickthorn_platform::launcher::{ExecutableLauncher, FakeLauncher};
use quickthorn_platform::opener::{FakeOpener, SystemOpener};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{LocalProvider, MountTable, VPath, VfsProvider};
use serde_json::{json, Value};

fn vp(s: &str) -> VPath {
    VPath::parse(s).expect("valid test path")
}

fn wait_listing(session: &ListingSession) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !session.is_complete() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(session.is_complete(), "listing never completed");
}

fn wait_find(session: &quickthorn_core::FindSession) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !session.is_complete() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(session.is_complete(), "find never completed");
}

fn mounts_fake(vfs: FakeVfs) -> MountTable {
    let mut table = MountTable::new();
    table.mount(VPath::from_segments(Vec::new()), Arc::new(vfs));
    table
}

fn fake_workspace(vfs: FakeVfs, left: &str, right: &str) -> Workspace {
    let ws = Workspace::new(mounts_fake(vfs), vp(left), vp(right)).expect("workspace");
    wait_listing(
        ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .session(),
    );
    wait_listing(
        ws.column(PaneSide::Right)
            .active()
            .file()
            .expect("file fixture")
            .session(),
    );
    ws
}

struct LocalPane {
    _dir: tempfile::TempDir,
    provider: Arc<LocalProvider>,
    ws: Workspace,
}

fn local_workspace(files: &[(&str, &[u8])]) -> LocalPane {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let left_os = dir.path().join("left");
    let right_os = dir.path().join("right");
    std::fs::create_dir(&left_os).expect("left");
    std::fs::create_dir(&right_os).expect("right");
    for (name, bytes) in files {
        std::fs::write(left_os.join(name), bytes).expect("seed file");
    }
    let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
    let provider_dyn = Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>;
    let mut table = MountTable::new();
    table.mount(VPath::from_segments(Vec::new()), provider_dyn);
    let ws = Workspace::new(table, vp("/left"), vp("/right")).expect("workspace");
    wait_listing(
        ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .session(),
    );
    wait_listing(
        ws.column(PaneSide::Right)
            .active()
            .file()
            .expect("file fixture")
            .session(),
    );
    LocalPane {
        _dir: dir,
        provider,
        ws,
    }
}

fn os_path(pane: &LocalPane, vpath: &str) -> PathBuf {
    pane.provider.to_os_path(&vp(vpath)).expect("local OS path")
}

fn window(ws: &Workspace) -> WindowResult {
    ws.column(PaneSide::Left)
        .active()
        .file()
        .expect("file fixture")
        .query_window(0, u32::MAX)
}

fn index_of(ws: &Workspace, name: &str) -> u64 {
    window(ws)
        .rows
        .iter()
        .position(|row| row.name == name)
        .unwrap_or_else(|| panic!("fixture row {name:?} must be visible")) as u64
}

fn cursor_name(ws: &Workspace) -> Option<String> {
    let rendered = window(ws);
    rendered
        .cursor_index
        .and_then(|index| rendered.rows.get(index as usize))
        .map(|row| row.name.clone())
}

fn exec(ws: &mut Workspace, registry: &Registry<Workspace>, id: &str, args: Value) {
    handle_command(
        ws,
        registry,
        Command::Execute {
            binding_chord: None,
            id: id.to_owned(),
            args,
        },
    )
    .unwrap_or_else(|error| panic!("{id} Execute must succeed, got {error:?}"));
    ws.apply_pending_executable_launch()
        .unwrap_or_else(|error| panic!("pending executable launch must succeed, got {error:?}"));
}

fn exec_err(
    ws: &mut Workspace,
    registry: &Registry<Workspace>,
    id: &str,
    args: Value,
) -> quickthorn_api::ApiError {
    match handle_command(
        ws,
        registry,
        Command::Execute {
            binding_chord: None,
            id: id.to_owned(),
            args,
        },
    ) {
        Err(error) => error,
        Ok(_) => match ws.apply_pending_executable_launch() {
            Err(error) => error.into(),
            Ok(()) => panic!("{id} must refuse"),
        },
    }
}

fn inject(ws: &mut Workspace) -> (Arc<FakeOpener>, Arc<FakeLauncher>) {
    let opener = Arc::new(FakeOpener::new());
    let launcher = Arc::new(FakeLauncher::new());
    ws.set_system_opener(Arc::clone(&opener) as Arc<dyn SystemOpener>);
    ws.set_executable_launcher(Arc::clone(&launcher) as Arc<dyn ExecutableLauncher>);
    (opener, launcher)
}

fn source_args(ws: &Workspace, index: u64) -> Value {
    let rendered = window(ws);
    let tab = ws.column(PaneSide::Left).active().id();
    json!({
        "index": index,
        "generation": rendered.generation,
        "source_id": rendered.source_id,
        "pane": "left",
        "tab": tab,
    })
}

fn list_window(ws: &mut Workspace, registry: &Registry<Workspace>) -> WindowResult {
    let tab = ws.column(PaneSide::Left).active().id();
    let keymap = default_keymap().expect("keymap");
    match handle_query(
        Some(ws),
        registry,
        &keymap,
        Query::ListWindow {
            tab,
            offset: 0,
            len: u32::MAX,
        },
    )
    .expect("ListWindow")
    {
        QueryResult::Window(window) => window,
        other => panic!("ListWindow must return a window, got {other:?}"),
    }
}

fn find_index(window: &WindowResult, suffix: &str) -> u64 {
    window
        .rows
        .iter()
        .position(|row| row.name.ends_with(suffix))
        .unwrap_or_else(|| panic!("fixture hit {suffix:?} must be visible in {window:?}"))
        as u64
}

fn wire_local(
    files: &[(&str, &[u8])],
) -> (
    LocalPane,
    Arc<FakeOpener>,
    Arc<FakeLauncher>,
    Registry<Workspace>,
) {
    let mut pane = local_workspace(files);
    let (opener, launcher) = inject(&mut pane.ws);
    let registry = build_registry().expect("registry");
    (pane, opener, launcher, registry)
}

/// Mouse-style args activate the indexed row, not whichever cursor happens
/// to sit on a different file.
#[test]
fn activate_mouse_args_open_the_indexed_file_not_the_cursor_loser() {
    let (mut pane, opener, launcher, registry) =
        wire_local(&[("alpha.txt", b"cursor-loser"), ("echo.pdf", b"%PDF-echo")]);
    let alpha = index_of(&pane.ws, "alpha.txt");
    exec(
        &mut pane.ws,
        &registry,
        "cursor.to",
        json!({ "index": alpha }),
    );
    assert_eq!(cursor_name(&pane.ws).as_deref(), Some("alpha.txt"));

    let echo = index_of(&pane.ws, "echo.pdf");
    let args = source_args(&pane.ws, echo);
    exec(&mut pane.ws, &registry, "file.activate", args);

    let expected = os_path(&pane, "/left/echo.pdf");
    let loser = os_path(&pane, "/left/alpha.txt");
    assert_eq!(opener.opened(), vec![expected.clone()]);
    assert_ne!(
        expected, loser,
        "fixture: winner and cursor loser must be distinct paths"
    );
    assert!(!opener.opened().contains(&loser));
    assert!(launcher.launched().is_empty());
    assert_eq!(cursor_name(&pane.ws).as_deref(), Some("echo.pdf"));
}

/// Stale listing generation refuses and does not spawn.
#[test]
fn activate_stale_generation_refuses_without_opening() {
    let (mut pane, opener, launcher, registry) =
        wire_local(&[("alpha.txt", b"stale-loser"), ("echo.pdf", b"%PDF-echo")]);
    let rendered = window(&pane.ws);
    let echo = index_of(&pane.ws, "echo.pdf");
    let stale = json!({
        "index": echo,
        "generation": rendered.generation.wrapping_add(1),
        "source_id": rendered.source_id,
        "pane": "left",
        "tab": pane.ws.column(PaneSide::Left).active().id(),
    });

    let err = exec_err(&mut pane.ws, &registry, "file.activate", stale);
    match err.kind {
        ApiErrorKind::CursorGenerationMismatch { .. } | ApiErrorKind::ContextScopeStale => {}
        other => panic!("stale click must be a typed refusal, got {other:?}"),
    }
    assert!(opener.opened().is_empty());
    assert!(launcher.launched().is_empty());
}

/// Explicit `nav.enter` stays navigation-only: ordinary files remain a no-op.
#[test]
fn nav_enter_on_an_ordinary_file_does_not_open_or_launch() {
    let (mut pane, opener, launcher, registry) =
        wire_local(&[("echo.pdf", b"%PDF-echo"), ("notes.txt", b"notes")]);
    let echo = index_of(&pane.ws, "echo.pdf");
    exec(
        &mut pane.ws,
        &registry,
        "cursor.to",
        json!({ "index": echo }),
    );

    exec(&mut pane.ws, &registry, "nav.enter", json!(null));

    assert_eq!(
        pane.ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .path(),
        &vp("/left")
    );
    assert!(opener.opened().is_empty());
    assert!(launcher.launched().is_empty());
}

/// `file.open_system` still association-opens the named path.
#[test]
fn file_open_system_is_unchanged_beside_activate() {
    let (mut pane, opener, launcher, registry) =
        wire_local(&[("echo.pdf", b"%PDF-echo"), ("notes.txt", b"notes")]);
    let expected = os_path(&pane, "/left/echo.pdf");

    exec(
        &mut pane.ws,
        &registry,
        "file.open_system",
        json!({ "path": "/left/echo.pdf" }),
    );

    assert_eq!(opener.opened(), vec![expected]);
    assert!(launcher.launched().is_empty());
}

fn start_two_hit_find(
    ws: &mut Workspace,
    registry: &Registry<Workspace>,
) -> (u64, u64, Value, Value) {
    exec(
        ws,
        registry,
        "find.start",
        json!({ "name": "winner.txt;loser-hit.txt", "root": "/" }),
    );
    wait_find(ws.find_session().expect("session"));
    exec(ws, registry, "find.feed_to_listbox", json!(null));
    let rendered = list_window(ws, registry);
    let winner = find_index(&rendered, "winner.txt");
    let loser = find_index(&rendered, "loser-hit.txt");
    assert_ne!(
        winner, loser,
        "fixture: winner and loser-hit must be distinct Find rows"
    );
    let winner_args = json!({
        "index": winner,
        "generation": rendered.generation,
        "source_id": rendered.source_id,
        "pane": "left",
        "tab": ws.column(PaneSide::Left).active().id(),
    });
    let loser_args = json!({
        "index": loser,
        "generation": rendered.generation,
        "source_id": rendered.source_id,
        "pane": "left",
        "tab": ws.column(PaneSide::Left).active().id(),
    });
    (winner, loser, winner_args, loser_args)
}

/// Stale Find generation refuses and does not reveal a hit.
#[test]
fn activate_find_stale_generation_refuses_without_navigating() {
    let vfs = FakeVfs::builder()
        .dir("/")
        .dir("/work")
        .dir("/nest")
        .dir("/other")
        .file("/nest/winner.txt", 1)
        .file("/other/loser-hit.txt", 1)
        .file("/work/decoy.txt", 1)
        .build();
    let mut ws = fake_workspace(vfs, "/work", "/");
    let (_opener, launcher) = inject(&mut ws);
    let registry = build_registry().expect("registry");
    let (_winner, _loser, mut winner_args, _loser_args) = start_two_hit_find(&mut ws, &registry);
    let live_generation = winner_args["generation"].as_u64().expect("generation");
    winner_args["generation"] = json!(live_generation.wrapping_add(1));
    assert_ne!(
        winner_args["generation"].as_u64().expect("stale"),
        live_generation,
        "fixture: stale generation must differ from the live Find window"
    );

    let err = exec_err(&mut ws, &registry, "file.activate", winner_args);
    match err.kind {
        ApiErrorKind::CursorGenerationMismatch { .. } | ApiErrorKind::ContextScopeStale => {}
        other => panic!("stale Find generation must be a typed refusal, got {other:?}"),
    }
    assert_eq!(
        ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .path(),
        &vp("/work"),
        "stale Find activate must not reveal winner.txt under /nest"
    );
    assert!(launcher.launched().is_empty());
}

/// Stale Find source_id refuses and does not reveal a hit.
#[test]
fn activate_find_stale_source_id_refuses_without_navigating() {
    let vfs = FakeVfs::builder()
        .dir("/")
        .dir("/work")
        .dir("/nest")
        .dir("/other")
        .file("/nest/winner.txt", 1)
        .file("/other/loser-hit.txt", 1)
        .file("/work/decoy.txt", 1)
        .build();
    let mut ws = fake_workspace(vfs, "/work", "/");
    let (_opener, launcher) = inject(&mut ws);
    let registry = build_registry().expect("registry");
    let (_winner, _loser, mut winner_args, _loser_args) = start_two_hit_find(&mut ws, &registry);
    let live_source = winner_args["source_id"].as_u64().expect("source");
    winner_args["source_id"] = json!(live_source.wrapping_add(1).max(1));
    assert_ne!(
        winner_args["source_id"].as_u64().expect("stale"),
        live_source,
        "fixture: stale source_id must differ from the live Find window"
    );

    let err = exec_err(&mut ws, &registry, "file.activate", winner_args);
    assert_eq!(err.kind, ApiErrorKind::ContextScopeStale);
    assert_eq!(
        ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .path(),
        &vp("/work"),
        "stale Find source_id must not reveal winner.txt under /nest"
    );
    assert!(launcher.launched().is_empty());
}

/// Mouse-style Find args reveal the indexed hit, not the previous Find cursor.
#[test]
fn activate_find_index_reveals_that_hit_not_the_cursor() {
    let vfs = FakeVfs::builder()
        .dir("/")
        .dir("/work")
        .dir("/nest")
        .dir("/other")
        .file("/nest/winner.txt", 1)
        .file("/other/loser-hit.txt", 1)
        .file("/work/decoy.txt", 1)
        .build();
    let mut ws = fake_workspace(vfs, "/work", "/");
    let (_opener, launcher) = inject(&mut ws);
    let registry = build_registry().expect("registry");
    let (_winner, loser, winner_args, _loser_args) = start_two_hit_find(&mut ws, &registry);
    exec(&mut ws, &registry, "cursor.to", json!({ "index": loser }));
    let rendered = list_window(&mut ws, &registry);
    let cursor = rendered
        .cursor_index
        .and_then(|index| rendered.rows.get(index as usize))
        .map(|row| row.name.as_str())
        .expect("Find cursor");
    assert!(
        cursor.ends_with("loser-hit.txt"),
        "fixture: Find cursor must sit on loser-hit, got {cursor}"
    );

    exec(&mut ws, &registry, "file.activate", winner_args);
    wait_listing(
        ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .session(),
    );

    assert_eq!(
        ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .path(),
        &vp("/nest"),
        "activating the winner index must reveal /nest, not loser's /other"
    );
    assert_eq!(cursor_name(&ws).as_deref(), Some("winner.txt"));
    assert!(launcher.launched().is_empty());
}
