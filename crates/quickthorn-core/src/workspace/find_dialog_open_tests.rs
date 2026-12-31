// Some helpers serve only the tests that macOS leaves out.
#![cfg_attr(target_os = "macos", allow(dead_code, unused_imports))]
use super::*;
use crate::workspace::commands::build_registry;
use quickthorn_platform::editor::FakeEditor;
use quickthorn_vfs::{FileType, LocalProvider, MountTable, VfsName};
use serde_json::{json, Value};
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

fn workspace(root: &Path) -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(LocalProvider::new(root.to_owned())));
    Workspace::new(mounts, VPath::root(), VPath::root()).unwrap()
}

fn search(ws: &mut Workspace, args: Value) -> u64 {
    build_registry()
        .unwrap()
        .dispatch(ws, "find.start", args)
        .unwrap();
    let session = ws.find_session().unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !session.is_complete() {
        assert!(Instant::now() < deadline, "Find did not finish");
        std::thread::yield_now();
    }
    session.source_id()
}

// macOS refuses to create a name that is not UTF-8.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn find_dialog_open_preserves_native_filename_and_match_coordinates() {
    use std::ffi::OsString;
    #[cfg(unix)]
    use std::os::unix::ffi::OsStringExt as _;
    #[cfg(windows)]
    use std::os::windows::ffi::OsStringExt as _;

    #[cfg(unix)]
    let native = OsString::from_vec(b"hit\xff.txt".to_vec());
    #[cfg(windows)]
    let native = OsString::from_wide(&[104, 105, 116, 0xd800, 46, 116, 120, 116]);
    let root = tempfile::tempdir().unwrap();
    let raw_path = root.path().join(&native);
    let display = "hit\u{fffd}.txt";
    assert_eq!(native.to_string_lossy(), display);
    std::fs::write(&raw_path, "heading\n  needle\n").unwrap();
    std::fs::write(root.path().join(display), "sibling needle\n").unwrap();
    let mut ws = workspace(root.path());
    let session = search(
        &mut ws,
        json!({"name":"*.txt","content":"needle","index":"off"}),
    );
    let found = ws.find_session().unwrap();
    assert_eq!(found.hit_count(), 2);
    let first = found.hit_at(0).unwrap();
    let second = found.hit_at(1).unwrap();
    assert_eq!(first.path.display(), second.path.display());
    assert_ne!(first.path, second.path);
    let hit = u64::from(first.path.segments().last().unwrap().as_os_str() != native);
    let registry = build_registry().unwrap();

    let open = |ws: &mut Workspace, args: Value| registry.dispatch(ws, "view.open", args).unwrap();
    open(&mut ws, json!({"find_session": session, "find_hit": hit}));
    assert_eq!(ws.viewer_offset(), 1);
    assert_eq!(
        ws.query_view_text_window(1, 1).unwrap().lines[0].text,
        "  needle"
    );
    open(
        &mut ws,
        json!({"find_session": session, "find_hit": hit, "line": 1}),
    );
    assert_eq!(ws.viewer_offset(), 0);
    assert_eq!(
        ws.query_view_text_window(0, 1).unwrap().lines[0].text,
        "heading"
    );

    let editor = Arc::new(FakeEditor::new());
    ws.set_editor_launcher(editor.clone());
    let store = crate::SettingsStore::at(root.path().join("settings.toml"));
    let mut settings = crate::Settings::default();
    settings.tools.editor_line_args =
        Some(vec!["{path}".into(), "{line}".into(), "{column}".into()]);
    store.save(&settings).unwrap();
    ws.set_settings_store(store);
    let expected_path = ws
        .vfs_provider()
        .to_os_path(&VPath::from_segments(vec![VfsName::from(native.clone())]))
        .unwrap();
    assert_eq!(expected_path.file_name(), Some(native.as_os_str()));
    for (overrides, line, column) in [
        (json!({}), "2", "3"),
        (json!({"line": 1, "column": 4}), "1", "4"),
    ] {
        let mut args = json!({"find_session": session, "find_hit": hit, "editor": "code"});
        args.as_object_mut()
            .unwrap()
            .extend(overrides.as_object().unwrap().clone());
        registry.dispatch(&mut ws, "file.edit", args).unwrap();
        assert_eq!(
            editor.launched().last().unwrap().args,
            [
                expected_path.as_os_str().to_owned(),
                line.into(),
                column.into()
            ]
        );
    }

    std::fs::write(raw_path, "shorter\n").unwrap();
    open(&mut ws, json!({"find_session": session, "find_hit": hit}));
    assert_eq!(
        ws.viewer_session().unwrap().mode(),
        crate::viewer::ResolvedMode::Text
    );
    assert_eq!(ws.viewer_offset(), 0);
    assert_eq!(
        ws.query_view_text_window(0, 1).unwrap().lines[0].text,
        "shorter"
    );
}

#[test]
fn find_dialog_open_checks_session_and_hit_for_view_and_edit() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("hit.txt"), "hello\n").unwrap();
    let mut ws = workspace(root.path());
    let stale = search(&mut ws, json!({"name":"hit.txt", "index":"off"}));
    let session = search(&mut ws, json!({"name":"hit.txt", "index":"off"}));
    let registry = build_registry().unwrap();
    for command in ["view.open", "file.edit"] {
        for args in [
            json!({"find_session": session}),
            json!({"find_hit": 0}),
            json!({"find_session": session, "find_hit": 0, "path": ""}),
            json!({"find_session": session, "find_hit": 0, "path": "/hit.txt"}),
        ] {
            assert!(matches!(
                registry.dispatch(&mut ws, command, args),
                Err(CoreError::InvalidArguments { id, .. }) if id == command
            ));
        }
        assert!(matches!(
            registry.dispatch(&mut ws, command, json!({"find_session": stale, "find_hit": 0})),
            Err(CoreError::StaleFindSession { expected, actual }) if expected == stale && actual == session
        ));
        assert!(matches!(
            registry.dispatch(
                &mut ws,
                command,
                json!({"find_session": session, "find_hit": 1})
            ),
            Err(CoreError::FindHitOutOfRange { index: 1, total: 1 })
        ));
    }
}

#[test]
fn find_dialog_open_mounts_name_only_archive_hits_and_rolls_back_failed_seek() {
    let root = tempfile::tempdir().unwrap();
    let mut archive =
        zip::ZipWriter::new(std::fs::File::create(root.path().join("a.zip")).unwrap());
    archive
        .start_file("README.md", zip::write::SimpleFileOptions::default())
        .unwrap();
    archive.write_all(b"# Archive member\n").unwrap();
    archive.finish().unwrap();
    let mut ws = workspace(root.path());
    let session = search(
        &mut ws,
        json!({"name":"README.md", "search_archives":true, "index":"off"}),
    );
    let found = ws.find_session().unwrap();
    assert_eq!(found.hit_count(), 1);
    let hit = found.hit_at(0).unwrap();
    assert_eq!(hit.match_line, None);
    let archive_root = VPath::parse("/a.zip").unwrap();
    let archive_type =
        |ws: &Workspace| ws.vfs_provider().metadata(&archive_root).unwrap().file_type;
    assert_eq!(archive_type(&ws), FileType::File);

    let registry = build_registry().unwrap();
    assert!(matches!(
        registry.dispatch(
            &mut ws,
            "view.open",
            json!({"find_session": session, "find_hit": 0, "line": 99})
        ),
        Err(CoreError::ViewerLineOutOfRange { requested: 99, .. })
    ));
    assert!(ws.viewer_session().is_none());
    assert_eq!(archive_type(&ws), FileType::File);

    registry
        .dispatch(
            &mut ws,
            "view.open",
            json!({"find_session": session, "find_hit": 0}),
        )
        .unwrap();
    assert_eq!(ws.viewer_session().unwrap().path(), &hit.path);
    assert_eq!(
        ws.query_view_text_window(0, 1).unwrap().lines[0].text,
        "# Archive member"
    );
}

#[test]
fn find_dialog_edit_on_unmounted_read_only_archive_rolls_back_mount() {
    use sevenz_rust::{SevenZArchiveEntry, SevenZWriter};
    use std::io::Cursor;

    let root = tempfile::tempdir().unwrap();
    let mut archive = SevenZWriter::new(Cursor::new(Vec::new())).unwrap();
    archive.set_encrypt_header(false);
    let mut entry = SevenZArchiveEntry::new();
    entry.name = "README.md".into();
    entry.has_stream = true;
    archive
        .push_archive_entry(entry, Some(Cursor::new(b"# Archive member\n")))
        .unwrap();
    std::fs::write(
        root.path().join("a.7z"),
        archive.finish().unwrap().into_inner(),
    )
    .unwrap();

    let mut ws = workspace(root.path());
    let fake_editor = std::sync::Arc::new(quickthorn_platform::editor::FakeEditor::new());
    ws.set_editor_launcher(fake_editor.clone());

    let session = search(
        &mut ws,
        json!({"name": "README.md", "search_archives": true, "index": "off"}),
    );
    let archive_root = VPath::parse("/a.7z").unwrap();
    assert_eq!(
        ws.vfs_provider().metadata(&archive_root).unwrap().file_type,
        FileType::File
    );

    let registry = build_registry().unwrap();
    // F4 directly from Find dialog before any View action.
    let err = registry
        .dispatch(
            &mut ws,
            "file.edit",
            json!({"find_session": session, "find_hit": 0}),
        )
        .expect_err("archive hit must be refused for external editor");
    assert!(
        matches!(&err, CoreError::EditorPathUnsupported { path } if path.ends_with("/a.7z/README.md")),
        "expected EditorPathUnsupported, got {err:?}"
    );
    let api_err: quickthorn_api::ApiError = err.into();
    assert_eq!(
        api_err.kind,
        quickthorn_api::ApiErrorKind::EditorPathUnsupported
    );
    assert!(
        api_err.action.as_deref().is_some_and(|a| !a.is_empty()),
        "refusal must include actionable guidance: {api_err:?}"
    );
    assert!(fake_editor.launched().is_empty());
    assert_eq!(
        ws.vfs_provider().metadata(&archive_root).unwrap().file_type,
        FileType::File
    );

    // Same starting state via Feed to listbox + F4 ({}) before any View action.
    registry
        .dispatch(&mut ws, "find.feed_to_listbox", serde_json::Value::Null)
        .unwrap();
    let err = registry
        .dispatch(&mut ws, "file.edit", json!({}))
        .expect_err("fed archive hit must also return EditorPathUnsupported");
    assert!(
        matches!(&err, CoreError::EditorPathUnsupported { path } if path.ends_with("/a.7z/README.md")),
        "expected EditorPathUnsupported, got {err:?}"
    );
    assert!(fake_editor.launched().is_empty());
    assert_eq!(
        ws.vfs_provider().metadata(&archive_root).unwrap().file_type,
        FileType::File
    );
}

#[test]
fn find_dialog_edit_keeps_writable_zip_mounted_for_write_back() {
    let root = tempfile::tempdir().unwrap();
    let zip_path = root.path().join("a.zip");
    let mut archive = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
    archive
        .start_file("README.md", zip::write::SimpleFileOptions::default())
        .unwrap();
    archive.write_all(b"original").unwrap();
    archive.finish().unwrap();
    let mut ws = workspace(root.path());
    ws.set_edit_sessions_dir(root.path().join("sessions"))
        .unwrap();
    ws.set_editor_launcher(Arc::new(FakeEditor::new()));
    let engine = Arc::new(quickthorn_ops::Engine::new(
        Arc::new(ws.mounted_provider()),
        ws.job_event_sink(),
    ));
    ws.attach_engine(engine.clone());
    let session = search(
        &mut ws,
        json!({"name":"README.md","search_archives":true,"index":"off"}),
    );

    build_registry()
        .unwrap()
        .dispatch(
            &mut ws,
            "file.edit",
            json!({
                "find_session": session, "find_hit": 0, "editor": "test-editor"
            }),
        )
        .unwrap();
    let record = ws.edit_sessions().pop().unwrap();
    assert_eq!(std::fs::read(&record.temp_file).unwrap(), b"original");
    std::fs::write(&record.temp_file, "edited").unwrap();
    ws.reconcile_completed_operations();
    let job = ws.sync_edit_session(&record.id, false).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !engine.job(job).unwrap().state.is_terminal() {
        assert!(
            Instant::now() < deadline,
            "archive write-back did not settle"
        );
        std::thread::yield_now();
    }
    ws.reconcile_completed_operations();
    assert_eq!(ws.edit_sessions()[0].state, crate::EditSessionState::Clean);
    ws.close_edit_session(&record.id, false).unwrap();
    assert!(!ws.is_archive_mounted(&VPath::parse("/a.zip").unwrap()));

    use std::io::Read as _;
    let mut archive = zip::ZipArchive::new(std::fs::File::open(zip_path).unwrap()).unwrap();
    let mut text = String::new();
    archive
        .by_name("README.md")
        .unwrap()
        .read_to_string(&mut text)
        .unwrap();
    assert_eq!(text, "edited");
}
