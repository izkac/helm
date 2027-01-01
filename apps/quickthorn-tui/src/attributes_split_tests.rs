#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath, VfsProvider};
use std::sync::Arc;

fn press(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
}

fn type_str(app: &mut App, text: &str) {
    for ch in text.chars() {
        app.handle_key(press(KeyCode::Char(ch)));
    }
}

fn render_text(app: &mut App) -> String {
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 32)).unwrap();
    let frame = terminal.draw(|frame| app.draw(frame)).unwrap();
    frame
        .buffer
        .content
        .iter()
        .map(|c| c.symbol())
        .collect::<String>()
}

fn wait_for_jobs(engine: &quickthorn_ops::Engine, expected_count: usize) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while std::time::Instant::now() < deadline {
        let jobs = engine.jobs();
        if jobs.len() >= expected_count && jobs.iter().all(|j| j.state.is_terminal()) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("jobs did not settle: {:?}", engine.jobs());
}

fn fixture_with_vfs(
    vfs: Arc<FakeVfs>,
    left: &str,
    right: &str,
) -> (
    crate::test_support::IsolatedApp,
    Arc<quickthorn_ops::Engine>,
    tempfile::TempDir,
) {
    let tmp = tempfile::tempdir().unwrap();
    let app = crate::test_support::open_isolated_app(tmp.path());
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let mut ws = quickthorn_core::Workspace::new(
        mounts,
        VPath::parse(left).unwrap(),
        VPath::parse(right).unwrap(),
    )
    .unwrap();
    while !ws
        .column(PaneSide::Left)
        .active()
        .file()
        .unwrap()
        .session()
        .is_complete()
    {
        std::thread::yield_now();
    }
    let engine = Arc::new(
        quickthorn_ops::Engine::open_with_provider_identity(
            vfs,
            quickthorn_ops::ProviderIdentity::new("fake:tui-attributes-split"),
            quickthorn_ops::Journal::open(tmp.path().join("fake-queue.jsonl")).unwrap(),
            ws.job_event_sink(),
        )
        .unwrap(),
    );
    ws.attach_engine(engine.clone());
    app.shell.with_workspace_mut(|current, _| *current = ws);
    (app, engine, tmp)
}

#[test]
fn attributes_split_change_attributes_applies_mtime_and_windows_attrs() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .dir("/out")
            .file_with_content("/src/sample.txt", b"hello attributes")
            .build(),
    );
    let (mut app, engine, _tmp) = fixture_with_vfs(vfs.clone(), "/src", "/out");
    app.shell.with_workspace_mut(|ws, _| {
        ws.select_all().unwrap();
    });

    app.route_resolved_command("file.change_attributes".into(), serde_json::Value::Null);
    assert_eq!(app.mode, UiMode::ChangeAttributes);
    let screen = render_text(&mut app);
    assert!(
        screen.contains("Change attributes"),
        "expected Change attributes dialog, got:\n{screen}"
    );

    // Field 0: Set time to now -> Down to Field 1: Custom mtime
    app.handle_key(press(KeyCode::Down));
    type_str(&mut app, "1700000000");
    // Down to Field 2: Custom atime -> Down to Field 3: Reference file -> Down to Field 4: Read-only
    app.handle_key(press(KeyCode::Down));
    app.handle_key(press(KeyCode::Down));
    app.handle_key(press(KeyCode::Down));
    app.handle_key(press(KeyCode::Char(' ')));
    // Submit on Enter
    app.handle_key(press(KeyCode::Enter));

    assert_eq!(app.mode, UiMode::Normal);
    wait_for_jobs(&engine, 1);

    let attrs = vfs
        .attributes_of(&VPath::parse("/src/sample.txt").unwrap())
        .unwrap();
    assert_eq!(attrs.mtime, Some(1_700_000_000));
    assert!(attrs.read_only);
    assert!(!attrs.hidden);
}

#[test]
fn attributes_split_change_attributes_reflects_restricted_capabilities_and_esc_cancels() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .with_set_mtime(false)
            .with_set_windows_attrs(false)
            .with_set_posix_mode(false)
            .dir("/arc")
            .dir("/out")
            .file_with_content("/arc/entry.txt", b"inside archive")
            .build(),
    );
    let (mut app, engine, _tmp) = fixture_with_vfs(vfs, "/arc", "/out");
    app.shell.with_workspace_mut(|ws, _| {
        ws.select_all().unwrap();
    });

    app.route_resolved_command("file.change_attributes".into(), serde_json::Value::Null);
    assert_eq!(app.mode, UiMode::ChangeAttributes);
    let screen = render_text(&mut app);
    assert!(
        screen.to_lowercase().contains("unsupported"),
        "expected unsupported capability notice, got:\n{screen}"
    );

    // Enter must refuse cleanly and create zero jobs
    app.handle_key(press(KeyCode::Enter));
    assert_eq!(app.mode, UiMode::ChangeAttributes);
    assert!(engine.jobs().is_empty());

    // Esc cancels cleanly back to Normal
    app.handle_key(press(KeyCode::Esc));
    assert_eq!(app.mode, UiMode::Normal);
}

#[test]
fn attributes_split_split_and_combine_round_trip_with_sha256_manifest() {
    let original: Vec<u8> = (0..256_000usize).map(|i| (i % 251) as u8).collect();
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .dir("/parts")
            .dir("/restored")
            .file_with_content("/src/big.bin", original.clone())
            .build(),
    );
    let (mut app, engine, _tmp) = fixture_with_vfs(vfs.clone(), "/src", "/parts");
    app.shell.with_workspace_mut(|ws, _| {
        ws.select_all().unwrap();
    });

    app.route_resolved_command("file.split".into(), serde_json::Value::Null);
    assert_eq!(app.mode, UiMode::SplitFile);
    let screen = render_text(&mut app);
    assert!(screen.contains("Split file"), "got:\n{screen}");

    // Move to Part size (field 1), clear with Ctrl+U, enter < 64 KiB -> refused inline
    app.handle_key(press(KeyCode::Down));
    app.handle_key(ctrl('u'));
    type_str(&mut app, "32K");
    app.handle_key(press(KeyCode::Enter));
    assert_eq!(app.mode, UiMode::SplitFile);
    assert!(engine.jobs().is_empty());
    let err_screen = render_text(&mut app);
    assert!(
        err_screen.contains("64"),
        "expected 64 KiB floor error, got:\n{err_screen}"
    );

    // Replace with 100K, move to Manifest (field 2), cycle None -> Crc -> Sha256, submit
    app.handle_key(ctrl('u'));
    type_str(&mut app, "100K");
    app.handle_key(press(KeyCode::Down));
    app.handle_key(press(KeyCode::Char(' '))); // Crc
    app.handle_key(press(KeyCode::Char(' '))); // Sha256
    app.handle_key(press(KeyCode::Enter));

    assert_eq!(app.mode, UiMode::Normal);
    wait_for_jobs(&engine, 1);

    assert_eq!(
        vfs.read(&VPath::parse("/parts/big.bin.001").unwrap())
            .unwrap()
            .read_to_end()
            .unwrap()
            .len(),
        102_400
    );
    assert_eq!(
        vfs.read(&VPath::parse("/parts/big.bin.002").unwrap())
            .unwrap()
            .read_to_end()
            .unwrap()
            .len(),
        102_400
    );
    assert_eq!(
        vfs.read(&VPath::parse("/parts/big.bin.003").unwrap())
            .unwrap()
            .read_to_end()
            .unwrap()
            .len(),
        51_200
    );
    assert!(vfs
        .read(&VPath::parse("/parts/big.bin.sha256").unwrap())
        .is_ok());

    // Navigate left pane to /parts and right pane to /restored, focus big.bin.001
    app.shell.with_workspace_mut(|ws, _| {
        ws.navigate(PaneSide::Left, VPath::parse("/parts").unwrap())
            .unwrap();
        ws.navigate(PaneSide::Right, VPath::parse("/restored").unwrap())
            .unwrap();
        while !ws
            .column(PaneSide::Left)
            .active()
            .file()
            .unwrap()
            .session()
            .is_complete()
        {
            std::thread::yield_now();
        }
    });
    let starter_idx = app.shell.with_workspace(|ws, reg, km| {
        let tab = ws.column(PaneSide::Left).active().id();
        match handle_query(
            Some(ws),
            reg,
            km,
            Query::ListWindow {
                tab,
                offset: 0,
                len: 20,
            },
        )
        .unwrap()
        {
            QueryResult::Window(w) => w
                .rows
                .iter()
                .position(|r| r.name == "big.bin.001")
                .expect("big.bin.001 in /parts"),
            other => panic!("unexpected {other:?}"),
        }
    });
    app.shell.with_workspace_mut(|ws, _| {
        ws.cursor_to(starter_idx as u64).unwrap();
    });

    // Open CombineFiles, check default verify=true + Esc cancellation
    app.route_resolved_command("file.combine".into(), serde_json::Value::Null);
    assert_eq!(app.mode, UiMode::CombineFiles);
    let combine_screen = render_text(&mut app);
    assert!(
        combine_screen.contains("Combine files"),
        "got:\n{combine_screen}"
    );
    assert!(
        combine_screen.contains("/restored/big.bin"),
        "expected derived destination prefill, got:\n{combine_screen}"
    );
    app.handle_key(press(KeyCode::Esc));
    assert_eq!(app.mode, UiMode::Normal);
    assert_eq!(engine.jobs().len(), 1);

    // Reopen and submit on Enter
    app.route_resolved_command("file.combine".into(), serde_json::Value::Null);
    assert_eq!(app.mode, UiMode::CombineFiles);
    app.handle_key(press(KeyCode::Enter));
    assert_eq!(app.mode, UiMode::Normal);
    wait_for_jobs(&engine, 2);

    let recombined = vfs
        .read(&VPath::parse("/restored/big.bin").unwrap())
        .unwrap()
        .read_to_end()
        .unwrap();
    assert_eq!(recombined, original);
}

#[test]
fn attributes_split_stem_and_byte_size_helpers() {
    use attributes_split::{derive_combine_stem, parse_byte_size, parse_mtime_seconds};

    assert_eq!(derive_combine_stem("archive.tar.001"), Some("archive.tar"));
    assert_eq!(derive_combine_stem("big.bin.999"), Some("big.bin"));
    assert_eq!(derive_combine_stem("big.bin.1000"), Some("big.bin"));
    assert_eq!(derive_combine_stem("big.bin.000"), None);
    assert_eq!(derive_combine_stem("big.bin.0001"), None);
    assert_eq!(derive_combine_stem("big.bin.01"), None);
    assert_eq!(derive_combine_stem(".001"), None);
    assert_eq!(derive_combine_stem("notes.txt"), None);

    assert_eq!(parse_byte_size("65536").ok(), Some(65536));
    assert_eq!(parse_byte_size("64K").ok(), Some(65536));
    assert_eq!(parse_byte_size("10 MiB").ok(), Some(10 * 1024 * 1024));
    assert_eq!(parse_byte_size("1G").ok(), Some(1024 * 1024 * 1024));
    assert!(parse_byte_size("bad").is_err());

    // ISO-8601 UTC + explicit offset parity with Desktop parseMtimeSeconds.
    assert_eq!(
        parse_mtime_seconds("2026-01-15T12:30:00").ok(),
        Some(1_768_480_200)
    );
    assert_eq!(
        parse_mtime_seconds("2026-01-15 12:30:00").ok(),
        Some(1_768_480_200)
    );
    assert_eq!(
        parse_mtime_seconds("2026-01-15T12:30:00Z").ok(),
        Some(1_768_480_200)
    );
    assert_eq!(
        parse_mtime_seconds("2026-01-15T14:30:00+02:00").ok(),
        Some(1_768_480_200)
    );
    assert!(parse_mtime_seconds("2026-02-30T00:00:00Z").is_err());
}

#[test]
fn attributes_split_change_attributes_supports_reference_path_and_combine_multi_select_non_part_cursor(
) {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .dir("/out")
            .file_with_content("/src/ref.txt", b"reference")
            .file_with_content("/src/target.txt", b"target")
            .file_with_content("/src/notes.txt", b"cursor sits here")
            .file_with_content("/src/clip.bin.001", b"part-one-")
            .file_with_content("/src/clip.bin.002", b"part-two")
            .build(),
    );
    vfs.set_attributes(
        &VPath::parse("/src/ref.txt").unwrap(),
        &quickthorn_vfs::SetAttributesRequest {
            mtime: Some(1_712_345_678),
            ..Default::default()
        },
    )
    .unwrap();

    let (mut app, engine, _tmp) = fixture_with_vfs(vfs.clone(), "/src", "/out");

    let row_index = |app: &App, name: &str| -> u64 {
        app.shell.with_workspace(|ws, reg, km| {
            let tab = ws.column(PaneSide::Left).active().id();
            match handle_query(
                Some(ws),
                reg,
                km,
                Query::ListWindow {
                    tab,
                    offset: 0,
                    len: 32,
                },
            )
            .unwrap()
            {
                QueryResult::Window(w) => w
                    .rows
                    .iter()
                    .position(|r| r.name == name)
                    .unwrap_or_else(|| panic!("row `{name}` missing"))
                    as u64,
                other => panic!("unexpected {other:?}"),
            }
        })
    };

    // 1. Focus target.txt and copy mtime from /src/ref.txt via TUI Reference file field (field 3).
    let target_idx = row_index(&app, "target.txt");
    app.shell
        .with_workspace_mut(|ws, _| ws.cursor_to(target_idx).unwrap());
    app.route_resolved_command("file.change_attributes".into(), serde_json::Value::Null);
    assert_eq!(app.mode, UiMode::ChangeAttributes);
    let screen = render_text(&mut app);
    assert!(
        screen.contains("Reference"),
        "expected Reference file field in TUI Change Attributes modal, got:\n{screen}"
    );
    app.handle_key(press(KeyCode::Down)); // 1: Custom mtime
    app.handle_key(press(KeyCode::Down)); // 2: Custom atime
    app.handle_key(press(KeyCode::Down)); // 3: Reference file
    type_str(&mut app, "/src/ref.txt");
    app.handle_key(press(KeyCode::Enter));
    assert_eq!(app.mode, UiMode::Normal);
    wait_for_jobs(&engine, 1);
    assert_eq!(
        vfs.attributes_of(&VPath::parse("/src/target.txt").unwrap())
            .unwrap()
            .mtime,
        Some(1_712_345_678)
    );

    // 2. Multi-select clip.bin.001 + clip.bin.002 while leaving cursor on non-part notes.txt.
    // Combine dialog must leave destination empty (NOT `/out`) so core derives `/out/clip.bin`.
    let p1 = row_index(&app, "clip.bin.001");
    let p2 = row_index(&app, "clip.bin.002");
    let notes = row_index(&app, "notes.txt");
    app.shell.with_workspace_mut(|ws, _| {
        ws.cursor_to(p1).unwrap();
        ws.toggle_selection().unwrap();
        ws.cursor_to(p2).unwrap();
        ws.toggle_selection().unwrap();
        ws.cursor_to(notes).unwrap();
    });

    app.route_resolved_command("file.combine".into(), serde_json::Value::Null);
    assert_eq!(app.mode, UiMode::CombineFiles);
    assert_eq!(
        app.combine_files_dialog
            .as_ref()
            .unwrap()
            .destination_input,
        "",
        "combine dialog must omit destination rather than prefilling bare folder when cursor is not a part"
    );
    app.handle_key(press(KeyCode::Enter));
    assert_eq!(app.mode, UiMode::Normal);
    wait_for_jobs(&engine, 2);
    let combined = vfs
        .read(&VPath::parse("/out/clip.bin").unwrap())
        .unwrap()
        .read_to_end()
        .unwrap();
    assert_eq!(combined, b"part-one-part-two");

    // 3. Single selection (`movie.bin.001`) while cursor sits on a DIFFERENT stem (`clip.bin.001`):
    // Combine must label "1 selected part", omit destination (NOT `/out/clip.bin`), and publish `/out/movie.bin`.
    let vfs2 = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .dir("/out")
            .file_with_content("/src/movie.bin.001", b"movie-1-")
            .file_with_content("/src/movie.bin.002", b"movie-2")
            .file_with_content("/src/clip.bin.001", b"clip-1")
            .build(),
    );
    let (mut app2, engine2, _tmp2) = fixture_with_vfs(vfs2.clone(), "/src", "/out");
    let movie_idx = row_index(&app2, "movie.bin.001");
    let clip_idx = row_index(&app2, "clip.bin.001");
    app2.shell.with_workspace_mut(|ws, _| {
        ws.cursor_to(movie_idx).unwrap();
        ws.toggle_selection().unwrap();
        ws.cursor_to(clip_idx).unwrap();
    });

    app2.route_resolved_command("file.combine".into(), serde_json::Value::Null);
    assert_eq!(app2.mode, UiMode::CombineFiles);
    let dlg = app2.combine_files_dialog.as_ref().unwrap();
    assert_eq!(dlg.input_summary, "1 selected part");
    assert_eq!(
        dlg.destination_input, "",
        "single-selected combine with cursor on a different stem must omit destination"
    );
    app2.handle_key(press(KeyCode::Enter));
    assert_eq!(app2.mode, UiMode::Normal);
    wait_for_jobs(&engine2, 1);
    assert!(
        vfs2.metadata(&VPath::parse("/out/clip.bin").unwrap())
            .is_err(),
        "must not publish selected movie bytes under cursor stem /out/clip.bin"
    );
    let movie_combined = vfs2
        .read(&VPath::parse("/out/movie.bin").unwrap())
        .unwrap()
        .read_to_end()
        .unwrap();
    assert_eq!(movie_combined, b"movie-1-movie-2");
}
