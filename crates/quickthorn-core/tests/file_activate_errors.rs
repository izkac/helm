//! Typed refusals for `file.activate`: missing path, handler, unsupported, stale.
#![allow(clippy::expect_used, clippy::panic)]

use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{ApiErrorKind, Command, PaneSide, WindowResult};
use quickthorn_core::{build_registry, handle_command, ListingSession, Registry, Workspace};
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

fn fixture_zip_with_member(member_name: &str, member_bytes: &[u8]) -> Vec<u8> {
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        use zip::write::SimpleFileOptions;
        use zip::{CompressionMethod, ZipWriter};
        let mut zip = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file(member_name, opts).expect("start member");
        zip.write_all(member_bytes).expect("write member");
        zip.finish().expect("finish zip");
    }
    cursor.into_inner()
}

/// FakeVfs has no OS path: typed refusal, no open or launch.
#[test]
fn activate_remote_or_fake_path_is_typed_without_handoff() {
    let vfs = FakeVfs::builder()
        .dir("/left")
        .file("/left/report.pdf", 8)
        .file("/left/other.txt", 2)
        .dir("/right")
        .build();
    let mut table = MountTable::new();
    table.mount(VPath::from_segments(Vec::new()), Arc::new(vfs));
    let mut ws = Workspace::new(table, vp("/left"), vp("/right")).expect("workspace");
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
    let (opener, launcher) = inject(&mut ws);
    let registry = build_registry().expect("registry");
    let report = index_of(&ws, "report.pdf");
    exec(&mut ws, &registry, "cursor.to", json!({ "index": report }));

    let err = exec_err(&mut ws, &registry, "file.activate", json!({}));
    assert_eq!(err.kind, ApiErrorKind::SystemOpenPathUnsupported);
    assert!(opener.opened().is_empty());
    assert!(launcher.launched().is_empty());
}

/// Archive member has no OS mapping: typed refusal, no open or launch.
#[test]
fn activate_archive_member_is_typed_without_handoff() {
    let member_name = "inside.txt";
    let zip_bytes = fixture_zip_with_member(member_name, b"from-zip");
    let vfs = FakeVfs::builder()
        .dir("/left")
        .file_with_content("/left/backup.zip", zip_bytes)
        .file("/left/notes.txt", 2)
        .dir("/right")
        .build();
    let mut table = MountTable::new();
    table.mount(VPath::from_segments(Vec::new()), Arc::new(vfs));
    let mut ws = Workspace::new(table, vp("/left"), vp("/right")).expect("workspace");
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
    let (opener, launcher) = inject(&mut ws);
    let registry = build_registry().expect("registry");
    let zip_index = index_of(&ws, "backup.zip");
    exec(
        &mut ws,
        &registry,
        "cursor.to",
        json!({ "index": zip_index }),
    );
    exec(&mut ws, &registry, "file.activate", json!({}));
    wait_listing(
        ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .session(),
    );
    let member_index = index_of(&ws, member_name);
    exec(
        &mut ws,
        &registry,
        "cursor.to",
        json!({ "index": member_index }),
    );

    let err = exec_err(&mut ws, &registry, "file.activate", json!({}));
    assert_eq!(err.kind, ApiErrorKind::SystemOpenPathUnsupported);
    assert!(opener.opened().is_empty());
    assert!(launcher.launched().is_empty());
}

/// Unreadable executable: typed launch error from classify, zero launches.
#[cfg(unix)]
#[test]
fn activate_unreadable_executable_is_typed_without_handoff() {
    use std::os::unix::fs::PermissionsExt;

    let mut pane = local_workspace(&[("locked.bin", b"#!/bin/sh\necho hi\n"), ("notes.txt", b"n")]);
    let opener = Arc::new(FakeOpener::new());
    pane.ws
        .set_system_opener(Arc::clone(&opener) as Arc<dyn SystemOpener>);
    let locked = os_path(&pane, "/left/locked.bin");
    let mut perms = std::fs::metadata(&locked).expect("stat").permissions();
    perms.set_mode(0o100);
    std::fs::set_permissions(&locked, perms).expect("chmod execute-only");
    let registry = build_registry().expect("registry");
    let locked_index = index_of(&pane.ws, "locked.bin");
    exec(
        &mut pane.ws,
        &registry,
        "cursor.to",
        json!({ "index": locked_index }),
    );

    let err = exec_err(&mut pane.ws, &registry, "file.activate", json!({}));
    assert_eq!(err.kind, ApiErrorKind::ExecutableLaunch);
    assert!(opener.opened().is_empty());
}

/// Missing local file: typed VFS error, no spawn.
#[test]
fn activate_missing_local_path_is_typed_without_handoff() {
    let mut pane = local_workspace(&[("echo.pdf", b"%PDF-echo")]);
    let (opener, launcher) = inject(&mut pane.ws);
    let registry = build_registry().expect("registry");
    let gone = os_path(&pane, "/left/echo.pdf");
    let echo = index_of(&pane.ws, "echo.pdf");
    exec(
        &mut pane.ws,
        &registry,
        "cursor.to",
        json!({ "index": echo }),
    );
    std::fs::remove_file(&gone).expect("unlink");

    let err = exec_err(&mut pane.ws, &registry, "file.activate", json!({}));
    assert_eq!(err.kind, ApiErrorKind::Vfs);
    assert!(opener.opened().is_empty());
    assert!(launcher.launched().is_empty());
}

/// Association opener missing/refused: typed launch error, zero opens.
#[test]
fn activate_missing_association_handler_is_typed_without_open() {
    let mut pane = local_workspace(&[("echo.pdf", b"%PDF-echo"), ("notes.txt", b"n")]);
    let (opener, launcher) = inject(&mut pane.ws);
    let expected = os_path(&pane, "/left/echo.pdf");
    opener.refuse_path(expected.clone());
    let registry = build_registry().expect("registry");
    let echo = index_of(&pane.ws, "echo.pdf");
    exec(
        &mut pane.ws,
        &registry,
        "cursor.to",
        json!({ "index": echo }),
    );

    let err = exec_err(&mut pane.ws, &registry, "file.activate", json!({}));
    assert_eq!(err.kind, ApiErrorKind::SystemOpenLaunch);
    assert!(opener.opened().is_empty());
    assert!(launcher.launched().is_empty());
}

/// Unsupported runnable: typed refusal, zero launches.
#[test]
fn activate_unsupported_runnable_is_typed_without_launch() {
    let mut pane = local_workspace(&[("run.bat", b"@echo off\n"), ("notes.txt", b"n")]);
    let (opener, launcher) = inject(&mut pane.ws);
    let expected = os_path(&pane, "/left/run.bat");
    launcher.treat_as_unsupported(expected, "Windows script files are not executed here");
    let registry = build_registry().expect("registry");
    let bat = index_of(&pane.ws, "run.bat");
    exec(
        &mut pane.ws,
        &registry,
        "cursor.to",
        json!({ "index": bat }),
    );

    let err = exec_err(&mut pane.ws, &registry, "file.activate", json!({}));
    assert_eq!(err.kind, ApiErrorKind::ExecutableUnsupported);
    assert!(opener.opened().is_empty());
    assert!(launcher.launched().is_empty());
}

/// Stale source identity refuses without opening a replacement file.
#[test]
fn activate_stale_source_id_refuses_without_opening() {
    let mut pane = local_workspace(&[("alpha.txt", b"loser"), ("echo.pdf", b"%PDF-echo")]);
    let (opener, launcher) = inject(&mut pane.ws);
    let registry = build_registry().expect("registry");
    let rendered = window(&pane.ws);
    let echo = index_of(&pane.ws, "echo.pdf");
    let stale = json!({
        "index": echo,
        "generation": rendered.generation,
        "source_id": rendered.source_id.wrapping_add(1).max(1),
        "pane": "left",
        "tab": pane.ws.column(PaneSide::Left).active().id(),
    });
    assert_ne!(
        rendered.source_id,
        stale["source_id"].as_u64().expect("source"),
        "fixture: stale source_id must differ from the live listing"
    );

    let err = exec_err(&mut pane.ws, &registry, "file.activate", stale);
    assert_eq!(err.kind, ApiErrorKind::ContextScopeStale);
    assert!(opener.opened().is_empty());
    assert!(launcher.launched().is_empty());
}

/// Fake launcher refuse: typed launch error, zero recorded launches.
#[test]
fn activate_refused_launch_is_typed_without_recorded_launch() {
    let mut pane = local_workspace(&[("run-me", b"#!/bin/sh\n"), ("notes.txt", b"n")]);
    let (opener, launcher) = inject(&mut pane.ws);
    let expected = os_path(&pane, "/left/run-me");
    launcher.treat_as_runnable(expected.clone());
    launcher.refuse_path(expected);
    let registry = build_registry().expect("registry");
    let run = index_of(&pane.ws, "run-me");
    exec(
        &mut pane.ws,
        &registry,
        "cursor.to",
        json!({ "index": run }),
    );

    let err = exec_err(&mut pane.ws, &registry, "file.activate", json!({}));
    assert_eq!(err.kind, ApiErrorKind::ExecutableLaunch);
    assert!(launcher.launched().is_empty());
    assert!(opener.opened().is_empty());
}

/// Fake platform records exactly one association open of the intended path.
#[test]
fn activate_records_exactly_one_fake_open_of_the_intended_path() {
    let mut pane = local_workspace(&[("echo.pdf", b"%PDF-echo"), ("notes.txt", b"n")]);
    let (opener, launcher) = inject(&mut pane.ws);
    let expected = os_path(&pane, "/left/echo.pdf");
    let notes = os_path(&pane, "/left/notes.txt");
    let registry = build_registry().expect("registry");
    let echo = index_of(&pane.ws, "echo.pdf");
    exec(
        &mut pane.ws,
        &registry,
        "cursor.to",
        json!({ "index": echo }),
    );

    exec(&mut pane.ws, &registry, "file.activate", json!({}));

    let opened = opener.opened();
    assert_eq!(opened.len(), 1);
    assert_eq!(opened[0], expected);
    assert_ne!(expected, notes);
    assert!(!opened.iter().any(|path| path == &notes));
    assert!(launcher.launched().is_empty());
}

/// Fake platform records exactly one launch of the intended executable.
#[test]
fn activate_records_exactly_one_fake_launch_of_the_intended_path() {
    let mut pane = local_workspace(&[("run-me", b"#!/bin/sh\n"), ("notes.txt", b"n")]);
    let (opener, launcher) = inject(&mut pane.ws);
    let expected = os_path(&pane, "/left/run-me");
    let notes = os_path(&pane, "/left/notes.txt");
    launcher.treat_as_runnable(expected.clone());
    let registry = build_registry().expect("registry");
    let run = index_of(&pane.ws, "run-me");
    exec(
        &mut pane.ws,
        &registry,
        "cursor.to",
        json!({ "index": run }),
    );

    exec(&mut pane.ws, &registry, "file.activate", json!({}));

    let launched = launcher.launched();
    assert_eq!(launched.len(), 1);
    assert_eq!(launched[0].program, expected);
    assert_ne!(expected, notes);
    assert!(!launched.iter().any(|record| record.program == notes));
    assert!(opener.opened().is_empty());
}
