//! Task 1.3: on-demand archive chain mounting for `find.jump`, `Query::FindPreview`,
//! and fed `FindResults` operations (`view.open`, `file.copy`, `file.copy_path`).

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::io::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{ApiErrorKind, Command, PaneSide, Query, QueryResult};
use quickthorn_core::{build_registry, default_keymap, handle_command, handle_query, Workspace};
use quickthorn_ops::{Engine, Journal};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{DeleteMode, MountTable, VPath, VfsProvider};
use serde_json::json;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

const POLL_TIMEOUT: Duration = Duration::from_secs(10);

fn vp(s: &str) -> VPath {
    VPath::parse(s).expect("valid VPath")
}

fn build_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (name, body) in files {
            writer.start_file(*name, opts).expect("start zip file");
            writer.write_all(body).expect("write zip body");
        }
        writer.finish().expect("finish zip");
    }
    cursor.into_inner()
}

fn wait_find_complete(ws: &Workspace) {
    let deadline = Instant::now() + POLL_TIMEOUT;
    loop {
        if ws
            .find_session()
            .is_some_and(quickthorn_core::FindSession::is_complete)
        {
            return;
        }
        assert!(Instant::now() < deadline, "find session must complete");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn open_workspace(
    vfs: Arc<FakeVfs>,
) -> (
    Workspace,
    quickthorn_core::Registry<Workspace>,
    quickthorn_core::Keymap,
) {
    let mut table = MountTable::new();
    table.mount(VPath::from_segments(Vec::new()), vfs);
    let ws = Workspace::new(table, vp("/work"), vp("/dest")).expect("open workspace");
    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");
    (ws, registry, keymap)
}

fn active_cursor_path(
    ws: &mut Workspace,
    registry: &quickthorn_core::Registry<Workspace>,
    keymap: &quickthorn_core::Keymap,
) -> Option<String> {
    match handle_query(Some(ws), registry, keymap, Query::CursorPath).expect("Query::CursorPath") {
        QueryResult::CursorPath(path) => path.map(|p| p.as_str().to_owned()),
        other => panic!("expected CursorPath, got {other:?}"),
    }
}

#[test]
fn find_jump_mounts_archive_and_lands_cursor_on_matched_member() {
    let zip_bytes = build_zip(&[
        ("conf/app.toml", b"port = 8080\n"),
        ("conf/other.toml", b"port = 9000\n"),
    ]);
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/")
            .dir("/work")
            .dir("/dest")
            .file_with_content("/work/bundle.zip", zip_bytes)
            .build(),
    );
    let (mut ws, registry, keymap) = open_workspace(vfs);

    handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            id: "find.start".into(),
            binding_chord: None,
            args: json!({
                "name": "*.toml",
                "content": "port = 8080",
                "search_archives": true
            }),
        },
    )
    .expect("find.start");
    wait_find_complete(&ws);

    // Search itself must NOT have polluted MountTable with /work/bundle.zip.
    assert!(
        ws.vfs_provider()
            .metadata(&vp("/work/bundle.zip/conf/app.toml"))
            .is_err(),
        "archive must remain unmounted after walk before jump"
    );

    handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            id: "find.jump".into(),
            binding_chord: None,
            args: json!({}),
        },
    )
    .expect("find.jump into archive");

    let active_tab = ws.column(PaneSide::Left).active().file().expect("file tab");
    assert_eq!(active_tab.path().display(), "/work/bundle.zip/conf");
    assert_eq!(
        active_cursor_path(&mut ws, &registry, &keymap).as_deref(),
        Some("/work/bundle.zip/conf/app.toml")
    );
}

#[test]
fn find_jump_mounts_nested_archive_chain_on_demand() {
    let inner = build_zip(&[("sub/deep.toml", b"port = 8080\n")]);
    let outer = build_zip(&[("inner.zip", &inner)]);
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/")
            .dir("/work")
            .dir("/dest")
            .file_with_content("/work/outer.zip", outer)
            .build(),
    );
    let (mut ws, registry, keymap) = open_workspace(vfs);

    handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            id: "find.start".into(),
            binding_chord: None,
            args: json!({
                "name": "*.toml",
                "content": "port = 8080",
                "search_archives": true,
                "max_archive_depth": 2
            }),
        },
    )
    .expect("find.start");
    wait_find_complete(&ws);

    handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            id: "find.jump".into(),
            binding_chord: None,
            args: json!({}),
        },
    )
    .expect("find.jump into nested archive");

    let active_tab = ws.column(PaneSide::Left).active().file().expect("file tab");
    assert_eq!(active_tab.path().display(), "/work/outer.zip/inner.zip/sub");
    assert_eq!(
        active_cursor_path(&mut ws, &registry, &keymap).as_deref(),
        Some("/work/outer.zip/inner.zip/sub/deep.toml")
    );
}

#[test]
fn fed_archive_hit_supports_view_copy_path_and_copy_out() {
    let zip_bytes = build_zip(&[("conf/app.toml", b"port = 8080\n")]);
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/")
            .dir("/work")
            .dir("/dest")
            .file_with_content("/work/bundle.zip", zip_bytes)
            .build(),
    );
    let (mut ws, registry, keymap) = open_workspace(Arc::clone(&vfs));

    // Attach an operation queue so `file.copy` runs through the real engine.
    let queue_dir = tempfile::tempdir().expect("queue dir");
    let journal = Journal::open(queue_dir.path().join("queue.jsonl")).expect("journal");
    let engine = Engine::open(ws.vfs_provider(), journal, |_| {}).expect("open engine");
    ws.attach_engine(Arc::new(engine));

    handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            id: "find.start".into(),
            binding_chord: None,
            args: json!({
                "name": "*.toml",
                "content": "port = 8080",
                "search_archives": true
            }),
        },
    )
    .expect("find.start");
    wait_find_complete(&ws);

    // `Query::FindPreview` previews the archive hit without leaking a mount.
    let session_id = ws.find_session().expect("session").source_id();
    let preview = handle_query(
        Some(&mut ws),
        &registry,
        &keymap,
        Query::FindPreview {
            session: session_id,
            hit: 0,
        },
    )
    .expect("Query::FindPreview");
    match preview {
        QueryResult::FindPreview(p) => {
            assert_eq!(p.path, "/work/bundle.zip/conf/app.toml");
            assert!(
                matches!(p.content, quickthorn_api::FindPreviewContent::Text { .. }),
                "expected text preview for archive hit, got {:?}",
                p.content
            );
        }
        other => panic!("expected FindPreview, got {other:?}"),
    }
    assert!(
        ws.vfs_provider()
            .metadata(&vp("/work/bundle.zip/conf/app.toml"))
            .is_err(),
        "preview must not leak a mount into MountTable"
    );

    // Feed to listbox while archive is still unmounted.
    handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            id: "find.feed_to_listbox".into(),
            binding_chord: None,
            args: json!(null),
        },
    )
    .expect("feed_to_listbox");

    // `file.copy_path` works on fed archive hit.
    handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            id: "file.copy_path".into(),
            binding_chord: None,
            args: json!({}),
        },
    )
    .expect("file.copy_path");

    // `F5` Copy out mounts archive on demand and copies member to `/dest/app.toml`.
    handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            id: "file.copy".into(),
            binding_chord: None,
            args: json!({}),
        },
    )
    .expect("file.copy from fed archive hit");

    // Wait for copy job to publish `/dest/app.toml`.
    let deadline = Instant::now() + POLL_TIMEOUT;
    loop {
        if vfs.metadata(&vp("/dest/app.toml")).is_ok() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "copy job must publish /dest/app.toml"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut handle = vfs.read(&vp("/dest/app.toml")).expect("read copied file");
    let mut copied = Vec::new();
    let mut buf = [0u8; 256];
    loop {
        let n = handle.read(&mut buf).expect("read");
        if n == 0 {
            break;
        }
        copied.extend_from_slice(&buf[..n]);
    }
    assert_eq!(copied, b"port = 8080\n");

    // `F3` View opens the fed archive hit cleanly.
    handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            id: "view.open".into(),
            binding_chord: None,
            args: json!({}),
        },
    )
    .expect("view.open on fed archive hit");
    let view = handle_query(
        Some(&mut ws),
        &registry,
        &keymap,
        Query::View { offset: 0, len: 20 },
    )
    .expect("Query::View");
    match view {
        QueryResult::View(v) => {
            assert_eq!(v.path.as_str(), "/work/bundle.zip/conf/app.toml");
        }
        other => panic!("expected View, got {other:?}"),
    }
}

#[test]
fn jump_returns_clean_not_found_if_archive_disappeared_after_search() {
    let zip_bytes = build_zip(&[("conf/app.toml", b"port = 8080\n")]);
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/")
            .dir("/work")
            .dir("/dest")
            .file_with_content("/work/bundle.zip", zip_bytes)
            .build(),
    );
    let (mut ws, registry, _keymap) = open_workspace(Arc::clone(&vfs));

    handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            id: "find.start".into(),
            binding_chord: None,
            args: json!({
                "name": "*.toml",
                "content": "port = 8080",
                "search_archives": true
            }),
        },
    )
    .expect("find.start");
    wait_find_complete(&ws);

    // Archive disappears before jump.
    vfs.delete(&vp("/work/bundle.zip"), DeleteMode::Single)
        .expect("delete archive");

    let err = handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            id: "find.jump".into(),
            binding_chord: None,
            args: json!({}),
        },
    )
    .expect_err("missing archive must return clean error");
    assert!(
        matches!(err.kind, ApiErrorKind::Vfs),
        "expected ApiErrorKind::Vfs, got {err:?}"
    );
    assert_eq!(
        ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("tab")
            .path()
            .display(),
        "/work",
        "pane path must stay untouched on failed jump"
    );
}
