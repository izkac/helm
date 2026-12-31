//! Desktop file tools: exact bounded exports and addressed queued imports.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
use quickthorn_api::{Command, JobState, PaneSide, Query, QueryResult};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, Keymap, Registry, Workspace,
};
use quickthorn_vfs::{MountTable, VPath};
use serde_json::{json, Value};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

struct Harness {
    ws: Workspace,
    reg: Registry<Workspace>,
    keys: Keymap,
    root: tempfile::TempDir,
}
impl Harness {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("src")).unwrap();
        std::fs::create_dir(root.path().join("dst")).unwrap();
        for (name, bytes) in [
            ("alpha.txt", "alpha"),
            ("beta.txt", "beta"),
            ("cursor.log", "cursor"),
        ] {
            std::fs::write(root.path().join("src").join(name), bytes).unwrap();
        }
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
        let mut h = Self {
            ws,
            reg: build_registry().unwrap(),
            keys: default_keymap().unwrap(),
            root,
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let w = h.window();
            if w.complete {
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        h
    }
    fn ask(&mut self, q: Query) -> QueryResult {
        handle_query(Some(&mut self.ws), &self.reg, &self.keys, q).unwrap()
    }
    fn window(&mut self) -> quickthorn_api::WindowResult {
        let tab = self.ws.column(PaneSide::Left).active().id();
        match self.ask(Query::ListWindow {
            tab,
            offset: 0,
            len: 100,
        }) {
            QueryResult::Window(w) => w,
            _ => panic!(),
        }
    }
    fn exec(&mut self, id: &str, args: Value) {
        handle_command(
            &mut self.ws,
            &self.reg,
            Command::Execute {
                binding_chord: None,
                id: id.into(),
                args,
            },
        )
        .unwrap();
    }
    fn export_query(&mut self, native: bool) -> Query {
        let w = self.window();
        serde_json::from_value(json!({"ExportFiles": {"pane":"left", "tab": self.ws.column(PaneSide::Left).active().id(), "generation": w.generation, "source_id": w.source_id, "fallback_index":null, "require_native": native}})).expect("ExportFiles must be a public query")
    }
}

#[test]
fn desktop_file_tools_export_selection_is_exact_and_beats_cursor() {
    let mut h = Harness::new();
    h.exec("cursor.to", json!({"index":2}));
    h.exec("select.pattern", json!({"pattern":"*.txt"}));
    let q = h.export_query(true);
    let value = serde_json::to_value(h.ask(q)).unwrap();
    let entries = value["FileExport"]["entries"].as_array().unwrap();
    assert_eq!(
        entries
            .iter()
            .map(|e| e["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["alpha.txt", "beta.txt"]
    );
    for e in entries {
        let expected = h.root.path().join("src").join(e["name"].as_str().unwrap());
        assert_eq!(
            VPath::from_os_path(std::path::Path::new(e["os_path"].as_str().unwrap())).unwrap(),
            VPath::from_os_path(&expected).unwrap()
        );
        assert_eq!(
            e["path"],
            VPath::from_os_path(&expected).unwrap().to_string()
        );
    }
}

impl Harness {
    fn import(&mut self, names: &[&str], intent: &str) -> Command {
        serde_json::from_value(json!({"ImportFiles": {"destination": {"pane":"right", "tab": self.ws.column(PaneSide::Right).active().id(), "path": self.ws.column(PaneSide::Right).active().file().expect("file fixture").path().to_string()}, "sources":names.iter().map(|name| self.root.path().join("src").join(name).to_str().unwrap().to_owned()).collect::<Vec<_>>(), "intent": intent, "conflict":"Fail", "error":"Stop"}})).expect("ImportFiles must be a public command")
    }
    fn settle(&mut self, id: quickthorn_api::JobId) -> quickthorn_api::JobInfo {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let QueryResult::Job(Some(info)) = self.ask(Query::Job { job: id }) {
                if info.state.is_terminal() || info.state == JobState::AwaitingDecision {
                    return info;
                }
            }
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
    }
}
#[test]
fn desktop_file_tools_import_copies_and_moves_real_content() {
    for intent in ["Copy", "Move"] {
        let mut h = Harness::new();
        let command = h.import(&["alpha.txt"], intent);
        let Some(QueryResult::JobQueued(id)) = handle_command(&mut h.ws, &h.reg, command).unwrap()
        else {
            panic!()
        };
        assert_eq!(h.settle(id).state, JobState::Completed);
        assert_eq!(
            std::fs::read(h.root.path().join("dst/alpha.txt")).unwrap(),
            b"alpha"
        );
        assert_eq!(
            h.root.path().join("src/alpha.txt").exists(),
            intent == "Copy"
        );
    }
}

#[test]
fn desktop_file_tools_refuses_stale_exports_and_invalid_imports_without_jobs() {
    let mut h = Harness::new();
    let q = h.export_query(true);
    h.exec("cursor.to", json!({"index":0}));
    handle_command(
        &mut h.ws,
        &h.reg,
        Command::SetFilter {
            pattern: "*.txt".into(),
        },
    )
    .unwrap();
    assert!(handle_query(Some(&mut h.ws), &h.reg, &h.keys, q).is_err());
    let import = h.import(&["alpha.txt"], "Copy");
    for sources in [
        json!([]),
        json!(["https://example.test/file"]),
        json!(["file:///tmp/file"]),
        json!(["relative"]),
        json!(["/tmp/../bad"]),
        json!(["/tmp/\u{0}bad"]),
        #[cfg(windows)]
        json!([r"\\server\share\folder\.\archive.zip"]),
        #[cfg(windows)]
        json!([r"\\server\share\archive.zip:stream"]),
        #[cfg(windows)]
        json!([r"\\?\GLOBALROOT\Device\HarddiskVolume1\archive.zip"]),
        #[cfg(windows)]
        json!([r"\\.\pipe\archive.zip"]),
    ] {
        let mut value = serde_json::to_value(&import).unwrap();
        value["ImportFiles"]["sources"] = sources;
        let command = serde_json::from_value(value).unwrap();
        assert!(handle_command(&mut h.ws, &h.reg, command).is_err());
    }
    h.exec("panel.switch", json!(null));
    handle_command(
        &mut h.ws,
        &h.reg,
        Command::Navigate {
            path: VPath::from_os_path(h.root.path())
                .unwrap()
                .to_string()
                .into(),
        },
    )
    .unwrap();
    assert!(handle_command(&mut h.ws, &h.reg, import).is_err());
    assert_eq!(h.ask(Query::Jobs), QueryResult::Jobs(vec![]));
    assert!(!h.root.path().join("dst/alpha.txt").exists());
}

// macOS refuses to create a name that is not UTF-8.
#[cfg(target_os = "linux")]
#[test]
fn desktop_file_tools_never_aliases_non_utf8_names() {
    use std::os::unix::ffi::OsStringExt;
    let mut h = Harness::new();
    let bad = std::ffi::OsString::from_vec(b"bad\xff.txt".to_vec());
    std::fs::write(h.root.path().join("dst").join(&bad), b"exact").unwrap();
    std::fs::write(h.root.path().join("dst/bad\u{fffd}.txt"), b"different").unwrap();
    handle_command(
        &mut h.ws,
        &h.reg,
        Command::Navigate {
            path: VPath::from_os_path(&h.root.path().join("dst"))
                .unwrap()
                .to_string()
                .into(),
        },
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !h.window().complete {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    h.exec("select.all", json!(null));
    for native in [true, false] {
        let q = h.export_query(native);
        let err = handle_query(Some(&mut h.ws), &h.reg, &h.keys, q)
            .map(|_| ())
            .expect_err("handoff must refuse");
        assert!(err.reason.contains("UTF-8"), "{err:?}");
    }
}

#[test]
fn desktop_file_tools_export_refuses_replaced_listing_even_at_same_path_and_generation() {
    let mut h = Harness::new();
    handle_command(
        &mut h.ws,
        &h.reg,
        Command::Navigate {
            path: VPath::from_os_path(&h.root.path().join("src"))
                .unwrap()
                .to_string()
                .into(),
        },
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !h.window().complete {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    h.exec("cursor.first", json!(null));
    let query = h.export_query(true);
    for folder in ["dst", "src"] {
        handle_command(
            &mut h.ws,
            &h.reg,
            Command::Navigate {
                path: VPath::from_os_path(&h.root.path().join(folder))
                    .unwrap()
                    .to_string()
                    .into(),
            },
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !h.window().complete {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
    }
    h.exec("cursor.first", json!(null));
    assert!(
        handle_query(Some(&mut h.ws), &h.reg, &h.keys, query).is_err(),
        "navigation replaced the source even though path and generation can match"
    );
}

#[test]
fn desktop_file_tools_exports_find_hit_full_path_and_refuses_replaced_search() {
    let mut h = Harness::new();
    let expected = h.root.path().join("dst/nested.txt");
    std::fs::write(&expected, b"found outside pane directory").unwrap();
    h.exec(
        "find.start",
        json!({"root":VPath::from_os_path(h.root.path()).unwrap().to_string(),"name":"nested.txt"}),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while !h.ws.find_session().unwrap().is_complete() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    h.exec("find.feed_to_listbox", json!(null));
    let q = h.export_query(true);
    let old = q.clone();
    let export = serde_json::to_value(h.ask(q)).unwrap();
    assert_eq!(export["FileExport"]["entries"][0]["name"], "nested.txt");
    assert_eq!(
        export["FileExport"]["entries"][0]["path"],
        VPath::from_os_path(&expected).unwrap().to_string()
    );
    h.exec(
        "find.start",
        json!({"root":VPath::from_os_path(h.root.path()).unwrap().to_string(),"name":"alpha.txt"}),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while !h.ws.find_session().unwrap().is_complete() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert!(handle_query(Some(&mut h.ws), &h.reg, &h.keys, old).is_err());
}

#[test]
fn desktop_file_tools_oversized_selection_is_refused_before_export() {
    let mut h = Harness::new();
    let mut builder = quickthorn_testkit::FakeVfs::builder().dir("/src");
    for i in 0..=quickthorn_api::MAX_FILE_HANDOFF_ENTRIES {
        builder = builder.file(&format!("/src/file{i}"), 1);
    }
    let mut mounts = MountTable::new();
    mounts.mount(VPath::from_segments(vec![]), Arc::new(builder.build()));
    h.ws = Workspace::new(
        mounts,
        VPath::parse("/src").unwrap(),
        VPath::parse("/src").unwrap(),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !h.window().complete {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    h.exec("select.all", json!(null));
    let q = h.export_query(false);
    let err = handle_query(Some(&mut h.ws), &h.reg, &h.keys, q)
        .map(|_| ())
        .expect_err("handoff must refuse");
    assert!(err.reason.contains("smaller batch"), "{err:?}");
}

#[test]
fn desktop_file_tools_import_bounds_count_and_encoded_bytes_without_jobs() {
    let mut h = Harness::new();
    let import = h.import(&["alpha.txt"], "Copy");
    for sources in [
        vec!["/a".to_owned(); quickthorn_api::MAX_FILE_HANDOFF_ENTRIES + 1],
        vec![format!(
            "/{}",
            "\n".repeat(quickthorn_api::MAX_FILE_HANDOFF_BYTES / 2)
        )],
    ] {
        let mut value = serde_json::to_value(&import).unwrap();
        value["ImportFiles"]["sources"] = json!(sources);
        let command = serde_json::from_value(value).unwrap();
        let err = handle_command(&mut h.ws, &h.reg, command)
            .map(|_| ())
            .expect_err("handoff must refuse");
        assert!(err.reason.contains("smaller batch"), "{err:?}");
    }
    assert_eq!(h.ask(Query::Jobs), QueryResult::Jobs(vec![]));
}

#[test]
fn desktop_file_tools_import_uses_existing_conflict_resolution() {
    let mut h = Harness::new();
    std::fs::write(h.root.path().join("dst/alpha.txt"), b"existing").unwrap();
    let command = h.import(&["alpha.txt"], "Copy");
    let mut value = serde_json::to_value(command).unwrap();
    value["ImportFiles"]["conflict"] = json!("Ask");
    let Some(QueryResult::JobQueued(id)) =
        handle_command(&mut h.ws, &h.reg, serde_json::from_value(value).unwrap()).unwrap()
    else {
        panic!()
    };
    assert_eq!(h.settle(id).state, JobState::AwaitingDecision);
    assert_eq!(
        std::fs::read(h.root.path().join("dst/alpha.txt")).unwrap(),
        b"existing"
    );
    handle_command(
        &mut h.ws,
        &h.reg,
        Command::ResolveConflict {
            job: id,
            decision: quickthorn_api::ConflictDecision::Overwrite,
            apply_to_all: false,
            expected_generation: None,
        },
    )
    .unwrap();
    assert_eq!(h.settle(id).state, JobState::Completed);
    assert_eq!(
        std::fs::read(h.root.path().join("dst/alpha.txt")).unwrap(),
        b"alpha"
    );
}

#[test]
fn desktop_file_tools_native_export_refuses_virtual_provider_but_text_export_is_exact() {
    let mut h = Harness::new();
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::from_segments(vec![]),
        Arc::new(
            quickthorn_testkit::FakeVfs::builder()
                .dir("/src")
                .file("/src/remote.txt", 1)
                .build(),
        ),
    );
    h.ws = Workspace::new(
        mounts,
        VPath::parse("/src").unwrap(),
        VPath::parse("/src").unwrap(),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !h.window().complete {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    h.exec("cursor.first", json!(null));
    h.exec("cursor.down", json!(null));
    let q = h.export_query(false);
    let export = serde_json::to_value(h.ask(q)).unwrap();
    assert_eq!(
        export["FileExport"]["entries"][0],
        json!({"name":"remote.txt","path":"/src/remote.txt","os_path":null})
    );
    let q = h.export_query(true);
    let err = handle_query(Some(&mut h.ws), &h.reg, &h.keys, q)
        .map(|_| ())
        .expect_err("handoff must refuse");
    assert!(err.reason.contains("native file path"));
}

#[test]
fn desktop_file_tools_import_refuses_reinterpreted_native_paths() {
    let mut h = Harness::new();
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::from_segments(vec![]),
        Arc::new(quickthorn_vfs::LocalProvider::new(
            h.root.path().to_path_buf(),
        )),
    );
    h.ws = Workspace::new(
        mounts,
        VPath::parse("/src").unwrap(),
        VPath::parse("/dst").unwrap(),
    )
    .unwrap();
    h.ws.attach_engine(Arc::new(quickthorn_ops::Engine::new(
        h.ws.vfs_provider(),
        h.ws.job_event_sink(),
    )));
    let command = h.import(&["alpha.txt"], "Copy");
    let err = handle_command(&mut h.ws, &h.reg, command)
        .map(|_| ())
        .expect_err("handoff must refuse");
    assert!(err.reason.contains("different file"), "{err:?}");
    assert_eq!(h.ask(Query::Jobs), QueryResult::Jobs(vec![]));
}

#[test]
fn desktop_file_tools_drag_fallback_is_checked_and_selection_wins() {
    let mut h = Harness::new();
    h.exec("cursor.first", json!(null));
    let mut query = h.export_query(true);
    let Query::ExportFiles { fallback_index, .. } = &mut query else {
        panic!()
    };
    *fallback_index = Some(3);
    let export = serde_json::to_value(h.ask(query.clone())).unwrap();
    assert_eq!(export["FileExport"]["entries"][0]["name"], "cursor.log");
    h.exec("select.pattern", json!({"pattern":"*.txt"}));
    let export = serde_json::to_value(h.ask(query.clone())).unwrap();
    assert_eq!(export["FileExport"]["entries"].as_array().unwrap().len(), 2);
    assert_eq!(export["FileExport"]["entries"][0]["name"], "alpha.txt");
    let mut legacy = query.clone();
    let Query::ExportFiles { source_id, .. } = &mut legacy else {
        panic!()
    };
    *source_id = 0;
    assert!(handle_query(Some(&mut h.ws), &h.reg, &h.keys, legacy).is_err());
    let Query::ExportFiles { pane, .. } = &mut query else {
        panic!()
    };
    *pane = PaneSide::Right;
    assert!(handle_query(Some(&mut h.ws), &h.reg, &h.keys, query).is_err());
}

#[test]
fn desktop_file_tools_export_counts_repeated_paths_in_byte_limit() {
    let mut h = Harness::new();
    let component = "q".repeat(1024);
    let mut builder = quickthorn_testkit::FakeVfs::builder().dir("/src");
    let count = quickthorn_api::MAX_FILE_HANDOFF_BYTES / component.len();
    assert!(count < quickthorn_api::MAX_FILE_HANDOFF_ENTRIES);
    // Raw basenames fit under the cap, but repeated name/path fields do not.
    let count = count / 2 + 1;
    for i in 0..count {
        builder = builder.file(&format!("/src/{component}{i}"), 1);
    }
    let mut mounts = MountTable::new();
    mounts.mount(VPath::from_segments(vec![]), Arc::new(builder.build()));
    h.ws = Workspace::new(
        mounts,
        VPath::parse("/src").unwrap(),
        VPath::parse("/src").unwrap(),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !h.window().complete {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    h.exec("select.all", json!(null));
    let query = h.export_query(false);
    let error = handle_query(Some(&mut h.ws), &h.reg, &h.keys, query)
        .map(|_| ())
        .expect_err("handoff must refuse");
    assert!(error.reason.contains("byte limit"), "{error:?}");
}

#[cfg(debug_assertions)]
#[test]
fn desktop_file_tools_handoffs_do_not_probe_owned_looking_paths_under_workspace_lock() {
    let mut h = Harness::new();
    let name = ".quickthorn-undo-v1.user.0123456789abcdef0123456789abcdef";
    std::fs::write(h.root.path().join("src").join(name), b"ordinary user file").unwrap();
    h.exec("nav.refresh", json!(null));
    h.exec("panel.toggle_hidden", json!(null));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !h.window().complete {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    h.exec("select.pattern", json!({"pattern":name}));
    let query = h.export_query(true);
    let before = quickthorn_vfs::LocalProvider::ownership_probe_test_count();
    let _ = h.ask(query);
    assert_eq!(
        quickthorn_vfs::LocalProvider::ownership_probe_test_count(),
        before,
        "export must not run native ownership reads under the workspace lock"
    );
    let command = h.import(&[name], "Copy");
    let before = quickthorn_vfs::LocalProvider::ownership_probe_test_count();
    let Some(QueryResult::JobQueued(id)) = handle_command(&mut h.ws, &h.reg, command).unwrap()
    else {
        panic!()
    };
    assert_eq!(
        quickthorn_vfs::LocalProvider::ownership_probe_test_count(),
        before,
        "import validation must not probe before queueing"
    );
    assert_eq!(h.settle(id).state, JobState::Completed);
    assert_eq!(
        std::fs::read(h.root.path().join("dst").join(name)).unwrap(),
        b"ordinary user file"
    );
}

#[test]
fn desktop_file_tools_find_export_matches_clamped_rendered_cursor() {
    let mut h = Harness::new();
    for pattern in ["*", "alpha.txt"] {
        h.exec("find.start", json!({"name":pattern}));
        let deadline = Instant::now() + Duration::from_secs(10);
        while !h.ws.find_session().unwrap().is_complete() {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        if pattern == "*" {
            h.exec("find.feed_to_listbox", json!(null));
            h.exec("cursor.last", json!(null));
        }
    }
    assert_eq!(h.window().cursor_index, Some(0));
    let query = h.export_query(true);
    let export = serde_json::to_value(h.ask(query.clone())).unwrap();
    assert_eq!(export["FileExport"]["entries"][0]["name"], "alpha.txt");
    let mut explicit = query;
    let Query::ExportFiles { fallback_index, .. } = &mut explicit else {
        panic!()
    };
    *fallback_index = Some(1);
    assert!(handle_query(Some(&mut h.ws), &h.reg, &h.keys, explicit).is_err());
}

struct BlockMetadata {
    inner: Arc<dyn quickthorn_vfs::VfsProvider + Send + Sync>,
    target: VPath,
    entered: std::sync::mpsc::Sender<()>,
    release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
    blocked: std::sync::atomic::AtomicBool,
}
impl quickthorn_vfs::VfsProvider for BlockMetadata {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        quickthorn_vfs::Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }
    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        if path == &self.target && !self.blocked.swap(true, std::sync::atomic::Ordering::SeqCst) {
            self.entered.send(()).unwrap();
            self.release.lock().unwrap().recv().unwrap();
        }
        self.inner.metadata(path)
    }
    fn list(
        &self,
        path: &VPath,
        options: quickthorn_vfs::ListOptions,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::ListingStream> {
        self.inner.list(path, options)
    }
    fn read(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::ReadHandle> {
        self.inner.read(path)
    }
    fn write(
        &self,
        path: &VPath,
        options: quickthorn_vfs::WriteOptions,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::WriteHandle> {
        self.inner.write(path, options)
    }
    fn project_os_path(&self, path: &VPath) -> quickthorn_vfs::Result<std::path::PathBuf> {
        self.inner.project_os_path(path)
    }
}

#[test]
fn desktop_file_tools_blocked_planning_keeps_workspace_live_and_cancel_safe() {
    let mut h = Harness::new();
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let provider = Arc::new(BlockMetadata {
        inner: h.ws.vfs_provider(),
        target: VPath::from_os_path(&h.root.path().join("src/alpha.txt")).unwrap(),
        entered: entered_tx,
        release: std::sync::Mutex::new(release_rx),
        blocked: std::sync::atomic::AtomicBool::new(false),
    });
    h.ws.attach_engine(Arc::new(quickthorn_ops::Engine::new(
        provider,
        h.ws.job_event_sink(),
    )));
    let command = h.import(&["alpha.txt"], "Copy");
    let (returned_tx, returned_rx) = std::sync::mpsc::channel();
    let caller = std::thread::spawn(move || {
        let result = handle_command(&mut h.ws, &h.reg, command);
        assert!(returned_tx.send((h, result)).is_ok());
    });
    entered_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    let returned = returned_rx.recv_timeout(Duration::from_secs(2));
    if returned.is_err() {
        release_tx.send(()).unwrap();
        caller.join().unwrap();
        panic!("import must return a queued job while metadata is blocked");
    }
    let (mut h, result) = returned.unwrap();
    caller.join().unwrap();
    let Some(QueryResult::JobQueued(id)) = result.unwrap() else {
        panic!()
    };
    let window = h.window();
    assert!(window.complete);
    h.exec("cursor.last", json!(null));
    handle_command(
        &mut h.ws,
        &h.reg,
        Command::Navigate {
            path: VPath::from_os_path(h.root.path())
                .unwrap()
                .to_string()
                .into(),
        },
    )
    .unwrap();
    assert!(matches!(h.ask(Query::Workspace), QueryResult::Workspace(_)));
    let second = h.import(&["alpha.txt"], "Copy");
    let Some(QueryResult::JobQueued(second_id)) =
        handle_command(&mut h.ws, &h.reg, second).unwrap()
    else {
        panic!()
    };
    let QueryResult::Job(Some(second_info)) = h.ask(Query::Job { job: second_id }) else {
        panic!()
    };
    assert_eq!(
        second_info.state,
        JobState::Queued,
        "planning shares the worker admission limit"
    );
    for job in [id, second_id] {
        handle_command(&mut h.ws, &h.reg, Command::CancelJob { job }).unwrap();
    }
    release_tx.send(()).unwrap();
    assert_eq!(h.settle(id).state, JobState::Cancelled);
    assert_eq!(h.settle(second_id).state, JobState::Cancelled);
    assert!(!h.root.path().join("dst/alpha.txt").exists());
    assert_eq!(
        std::fs::read(h.root.path().join("src/alpha.txt")).unwrap(),
        b"alpha"
    );
}

#[test]
fn desktop_file_tools_pending_and_partial_plans_recover_real_copy_intent() {
    use std::io::Write;
    let mut h = Harness::new();
    let journal_dir = tempfile::tempdir().unwrap();
    let journal_path = journal_dir.path().join("live.jsonl");
    let inner = h.ws.vfs_provider();
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let source = VPath::from_os_path(&h.root.path().join("src/alpha.txt")).unwrap();
    let provider = Arc::new(BlockMetadata {
        inner: Arc::clone(&inner),
        target: source.clone(),
        entered: entered_tx,
        release: std::sync::Mutex::new(release_rx),
        blocked: std::sync::atomic::AtomicBool::new(false),
    });
    h.ws.attach_engine(Arc::new(
        quickthorn_ops::Engine::open(
            provider,
            quickthorn_ops::Journal::open(&journal_path).unwrap(),
            h.ws.job_event_sink(),
        )
        .unwrap(),
    ));
    let command = h.import(&["alpha.txt"], "Copy");
    let Some(QueryResult::JobQueued(id)) = handle_command(&mut h.ws, &h.reg, command).unwrap()
    else {
        panic!()
    };
    entered_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    // This is exactly the durable request left by a process stopped during scan.
    let pending = std::fs::read(&journal_path).unwrap();
    handle_command(&mut h.ws, &h.reg, Command::CancelJob { job: id }).unwrap();
    release_tx.send(()).unwrap();
    assert_eq!(h.settle(id).state, JobState::Cancelled);
    for partial in [false, true] {
        let recovered_path = journal_dir
            .path()
            .join(format!("recovered-{partial}.jsonl"));
        std::fs::write(&recovered_path, &pending).unwrap();
        if partial {
            let record_path = |path: &VPath| json!({"segments":path.segments().iter().map(|name|name.display()).collect::<Vec<_>>(),"exact":true});
            let wrong = VPath::from_os_path(&h.root.path().join("dst/wrong.txt")).unwrap();
            let item = json!({"Item":{"job":id.get(),"action":"CopyFile","source":record_path(&source),"target":record_path(&wrong),"bytes":5,"guarded":false}});
            writeln!(
                std::fs::OpenOptions::new()
                    .append(true)
                    .open(&recovered_path)
                    .unwrap(),
                "{item}"
            )
            .unwrap();
        }
        let recovered = quickthorn_ops::Engine::open(
            Arc::clone(&inner),
            quickthorn_ops::Journal::open(&recovered_path).unwrap(),
            |_| {},
        )
        .unwrap();
        assert_eq!(recovered.job(id).unwrap().state, JobState::Queued);
        assert!(!h.root.path().join("dst/alpha.txt").exists());
        recovered.resume_recovered_job(id).unwrap();
        assert_eq!(recovered.wait(id), Some(JobState::Completed));
        assert_eq!(
            std::fs::read(h.root.path().join("dst/alpha.txt")).unwrap(),
            b"alpha"
        );
        assert!(
            !h.root.path().join("dst/wrong.txt").exists(),
            "a partial plan must be discarded before rescanning"
        );
        std::fs::remove_file(h.root.path().join("dst/alpha.txt")).unwrap();
    }
}

#[test]
fn clipboard_registry_commands_return_chosen_capture_and_keep_other_pane_bindings() {
    let mut h = Harness::new();
    h.exec("cursor.to", json!({"index":2}));
    h.exec("select.pattern", json!({"pattern":"*.txt"}));
    for id in [
        "file.clipboard_copy",
        "file.clipboard_cut",
        "file.copy_path",
        "file.copy_names",
    ] {
        let result = handle_command(
            &mut h.ws,
            &h.reg,
            Command::Execute {
                binding_chord: None,
                id: id.into(),
                args: Value::Null,
            },
        )
        .unwrap();
        let Some(QueryResult::FileExport(export)) = result else {
            panic!("{id} must return a useful coherent capture")
        };
        assert_eq!(
            export
                .entries
                .iter()
                .map(|e| e.name.as_str())
                .collect::<Vec<_>>(),
            vec!["alpha.txt", "beta.txt"]
        );
    }
    for (chord, id) in [
        ("Ctrl+C", "file.clipboard_copy"),
        ("Ctrl+X", "file.clipboard_cut"),
        ("Ctrl+V", "file.clipboard_paste"),
        ("F5", "file.copy"),
        ("F6", "file.move"),
    ] {
        let result = h.ask(Query::ResolveChord {
            sequence: vec![chord.into()],
        });
        let value = serde_json::to_value(result).unwrap();
        assert_eq!(value["ChordResolution"]["Command"]["id"], id);
    }
    assert!(
        handle_command(
            &mut h.ws,
            &h.reg,
            Command::Execute {
                binding_chord: None,
                id: "file.clipboard_paste".into(),
                args: Value::Null
            }
        )
        .is_err(),
        "headless paste must explain the missing native adapter"
    );
}
