//! Recorded requests execute through shared queries, ConfirmTransfer and the real engine.
#![allow(clippy::expect_used, clippy::panic)]

use quickthorn_api::{Command, JobId, JobState, PaneSide, Query, QueryResult, TransferDraft};
use quickthorn_core::{build_registry, default_keymap, handle_command, handle_query, Workspace};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath, VfsProvider};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

fn path(text: &str) -> VPath {
    VPath::parse(text).expect("fixture path")
}

fn query(ws: &mut Workspace, value: Value) -> QueryResult {
    handle_query(
        Some(ws),
        &build_registry().expect("registry"),
        &default_keymap().expect("keymap"),
        serde_json::from_value::<Query>(value).expect("production query"),
    )
    .expect("query succeeds")
}

fn command(ws: &mut Workspace, value: Value) -> Option<QueryResult> {
    handle_command(
        ws,
        &build_registry().expect("registry"),
        serde_json::from_value::<Command>(value).expect("production command"),
    )
    .expect("command succeeds")
}

fn record(ws: &mut Workspace, source: Value, operation: &str, destination: &str) -> TransferDraft {
    let QueryResult::TransferDraft(draft) = query(
        ws,
        json!({"PrepareRecordedTransfer": {
            "operation":operation,"source":source,"destination":destination
        }}),
    ) else {
        panic!("recorded draft")
    };
    draft
}

fn confirm(
    ws: &mut Workspace,
    draft: &TransferDraft,
    destination: &str,
) -> quickthorn_api::TransferConfirmation {
    let Some(QueryResult::TransferConfirmation(result)) = command(
        ws,
        json!({"ConfirmTransfer": {
            "capture":draft.capture,"destination":destination,"interpretation":"Directory"
        }}),
    ) else {
        panic!("confirmation")
    };
    result
}

fn settle(engine: &quickthorn_ops::Engine, id: JobId) -> quickthorn_ops::JobSummary {
    for _ in 0..100_000 {
        let job = engine.job(id).expect("job exists");
        if job.state.is_terminal() || job.state == JobState::AwaitingDecision {
            return job;
        }
        std::thread::yield_now();
    }
    panic!("worker did not settle")
}

fn wait_listing(ws: &Workspace, side: PaneSide) {
    while !ws
        .column(side)
        .active()
        .file()
        .expect("file tab")
        .session()
        .is_complete()
    {
        std::thread::yield_now();
    }
}

fn attach(
    ws: &mut Workspace,
    provider: Arc<dyn VfsProvider + Send + Sync>,
    journal: &std::path::Path,
) -> Arc<quickthorn_ops::Engine> {
    let engine = Arc::new(
        quickthorn_ops::Engine::open_with_provider_identity(
            provider,
            quickthorn_ops::ProviderIdentity::new("recorded:confirmation"),
            quickthorn_ops::Journal::open(journal).expect("journal"),
            ws.job_event_sink(),
        )
        .expect("operation engine"),
    );
    ws.attach_engine(engine.clone());
    engine
}

fn pane_source(ws: &Workspace, side: PaneSide, index: u64) -> Value {
    let tab = ws.column(side).active();
    let window = tab.file().expect("file").query_window(0, 100);
    json!({"kind":"pane","source":{"source_id":window.source_id,"pane":side,
        "tab":tab.id(),"generation":window.generation,"fallback_index":index}})
}

fn fake_fixture() -> (
    Workspace,
    Arc<FakeVfs>,
    Arc<quickthorn_ops::Engine>,
    tempfile::TempDir,
) {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/left")
            .dir("/right")
            .dir("/out")
            .file_with_content("/right/a", b"recorded first")
            .file_with_content("/right/b", b"recorded second differs")
            .file_with_content("/right/new", b"unrelated cursor and mark")
            .file_with_content("/left/ignore", b"wrong active pane")
            .build(),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let mut ws = Workspace::new(mounts, path("/left"), path("/right")).expect("workspace");
    for side in [PaneSide::Left, PaneSide::Right] {
        wait_listing(&ws, side);
    }
    let temp = tempfile::tempdir().expect("journal fixture");
    let engine = attach(&mut ws, vfs.clone(), &temp.path().join("queue.jsonl"));
    (ws, vfs, engine, temp)
}

fn index(ws: &Workspace, side: PaneSide, name: &str) -> u64 {
    ws.column(side)
        .active()
        .file()
        .expect("file pane")
        .query_window(0, 100)
        .rows
        .iter()
        .position(|row| row.name == name)
        .expect("fixture row") as u64
}

fn retyped_recorded_source_refuses_logical_descendant(multiple: bool) {
    let (mut ws, vfs, engine, _temp) = fake_fixture();
    ws.set_active_side(PaneSide::Right);
    let names = if multiple { vec!["a", "b"] } else { vec!["a"] };
    for name in &names {
        ws.toggle_selection_at(index(&ws, PaneSide::Right, name))
            .expect("recorded file mark");
    }
    ws.set_active_side(PaneSide::Left);
    let source = pane_source(&ws, PaneSide::Right, index(&ws, PaneSide::Right, "a"));
    let draft = record(&mut ws, source, "Copy", "/out/");
    assert_eq!(draft.count, names.len() as u64);
    vfs.delete(&path("/right/a"), quickthorn_vfs::DeleteMode::Single)
        .expect("replace recorded file");
    vfs.mkdir(&path("/right/a")).expect("replacement directory");
    let mut writer = vfs
        .write(
            &path("/right/a/leaf"),
            quickthorn_vfs::WriteOptions::default(),
        )
        .expect("replacement leaf");
    writer
        .write_all(b"new directory bytes")
        .expect("leaf bytes");
    writer.finish().expect("publish replacement leaf");
    ws.set_active_side(PaneSide::Right);
    ws.refresh()
        .expect("replace source listing after recording");
    wait_listing(&ws, PaneSide::Right);
    let before = vfs
        .inspect(&path("/right/a"))
        .expect("replacement snapshot");
    let QueryResult::TransferValidation(validation) = query(
        &mut ws,
        json!({"ValidateTransfer": {
            "capture":draft.capture,"destination":"/right/a/"
        }}),
    ) else {
        panic!("validation")
    };
    let confirmation = confirm(&mut ws, &draft, "/right/a/");
    assert_eq!(
        validation.refusal,
        Some(quickthorn_api::TransferRefusal::Descendant),
        "KF3: listed file kind is not current containment authority"
    );
    assert_eq!(
        confirmation.validation.refusal,
        Some(quickthorn_api::TransferRefusal::Descendant)
    );
    assert!(confirmation.job.is_none());
    assert!(engine.jobs().is_empty());
    assert_eq!(
        vfs.inspect(&path("/right/a"))
            .expect("unchanged replacement"),
        before
    );
    assert!(vfs.metadata(&path("/right/a/a")).is_err());
}

#[test]
fn recorded_single_file_replaced_by_directory_refuses_logical_descendant() {
    retyped_recorded_source_refuses_logical_descendant(false);
}

#[test]
fn recorded_multiple_files_with_directory_replacement_refuse_logical_descendant() {
    retyped_recorded_source_refuses_logical_descendant(true);
}

fn retyped_recorded_source_refuses_native_alias_descendant(multiple: bool) {
    let temp = tempfile::tempdir().expect("native fixture");
    for dir in ["src", "out"] {
        std::fs::create_dir(temp.path().join(dir)).expect("directory");
    }
    std::fs::write(temp.path().join("src/a"), b"original listed file").expect("source a");
    if multiple {
        std::fs::write(temp.path().join("src/b"), b"other recorded file").expect("source b");
    }
    let root = VPath::from_os_path(temp.path()).expect("native root");
    let src = VPath::from_os_path(&temp.path().join("src")).expect("source folder");
    let out = VPath::from_os_path(&temp.path().join("out")).expect("destination");
    let mut mounts = MountTable::new();
    mounts.mount(
        root,
        Arc::new(quickthorn_vfs::LocalProvider::new(temp.path().to_owned())),
    );
    // This alias is registered before capture, so it changes physical spelling
    // without changing the routing revision when the source becomes a folder.
    mounts.mount(
        path("/native-alias"),
        Arc::new(quickthorn_vfs::LocalProvider::new(
            temp.path().join("src").join("a"),
        )),
    );
    let mut ws = Workspace::new(mounts, src, out).expect("workspace");
    wait_listing(&ws, PaneSide::Left);
    ws.select_all().expect("record native files");
    let source = pane_source(&ws, PaneSide::Left, index(&ws, PaneSide::Left, "a"));
    let provider = ws.vfs_provider();
    let engine = attach(&mut ws, provider, &temp.path().join("queue.jsonl"));
    let draft = record(&mut ws, source, "Copy", "/native-alias/");
    assert_eq!(draft.count, if multiple { 2 } else { 1 });
    std::fs::remove_file(temp.path().join("src/a")).expect("remove listed file");
    std::fs::create_dir(temp.path().join("src/a")).expect("replacement directory");
    let payload = b"replacement native directory payload";
    std::fs::write(temp.path().join("src/a/leaf"), payload).expect("replacement leaf");
    ws.refresh().expect("replace source listing");
    wait_listing(&ws, PaneSide::Left);
    let QueryResult::TransferValidation(validation) = query(
        &mut ws,
        json!({"ValidateTransfer": {
            "capture":draft.capture,"destination":"/native-alias/"
        }}),
    ) else {
        panic!("validation")
    };
    let confirmation = confirm(&mut ws, &draft, "/native-alias/");
    assert_eq!(
        validation.refusal,
        Some(quickthorn_api::TransferRefusal::Descendant),
        "KF3: native parent evidence must not use frozen file kind"
    );
    assert_eq!(
        confirmation.validation.refusal,
        Some(quickthorn_api::TransferRefusal::Descendant)
    );
    assert!(confirmation.job.is_none());
    assert!(engine.jobs().is_empty());
    assert_eq!(
        std::fs::read(temp.path().join("src/a/leaf")).expect("unchanged leaf"),
        payload
    );
    assert_eq!(
        std::fs::read_dir(temp.path().join("src/a"))
            .expect("replacement children")
            .count(),
        1
    );
    assert!(!temp.path().join("src/a/a").exists());
}

#[test]
fn recorded_single_file_replaced_by_directory_refuses_native_alias_descendant() {
    retyped_recorded_source_refuses_native_alias_descendant(false);
}

#[test]
fn recorded_multiple_files_with_directory_replacement_refuse_native_alias_descendant() {
    retyped_recorded_source_refuses_native_alias_descendant(true);
}

struct KindProbeProvider {
    inner: Arc<dyn VfsProvider + Send + Sync>,
    leaf_calls: AtomicUsize,
    alias_kind: std::sync::atomic::AtomicU8,
}

impl VfsProvider for KindProbeProvider {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        quickthorn_vfs::Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }
    fn list(
        &self,
        path: &VPath,
        options: quickthorn_vfs::ListOptions,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::ListingStream> {
        self.inner.list(path, options)
    }
    fn metadata(&self, value: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        if value.segments().len() == 2 && value.segments()[0].display() == "src" {
            self.leaf_calls.fetch_add(1, Ordering::SeqCst);
        }
        let mut metadata = self.inner.metadata(value)?;
        if value == &path("/src/a") {
            match self.alias_kind.load(Ordering::SeqCst) {
                1 => {
                    metadata.file_type = quickthorn_vfs::FileType::Symlink {
                        target: Some(quickthorn_vfs::TargetKind::Dir),
                    }
                }
                2 => metadata.file_type = quickthorn_vfs::FileType::Symlink { target: None },
                _ => {}
            }
        }
        Ok(metadata)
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
fn recorded_uncertain_namespace_probes_current_kind_and_keeps_valid_multiple_files() {
    for scenario in [
        "directory",
        "directory_multiple",
        "file",
        "files",
        "directory_alias",
        "unknown_alias",
        "unavailable",
    ] {
        let source_vfs = Arc::new(
            FakeVfs::builder()
                .dir("/src")
                .file_with_content("/src/a", b"source a payload")
                .file_with_content("/src/b", b"different source b payload")
                .build(),
        );
        let source_provider = Arc::new(KindProbeProvider {
            inner: source_vfs.clone(),
            leaf_calls: AtomicUsize::new(0),
            alias_kind: std::sync::atomic::AtomicU8::new(0),
        });
        let target = Arc::new(FakeVfs::builder().dir("/out").build());
        let mut mounts = MountTable::new();
        mounts.mount(path("/source"), source_provider.clone());
        mounts.mount(path("/remote"), target.clone());
        let mut ws = Workspace::new(mounts, path("/source/src"), path("/remote/out"))
            .expect("cross-namespace workspace");
        wait_listing(&ws, PaneSide::Left);
        let multiple = scenario == "files" || scenario == "directory_multiple";
        ws.toggle_selection_at(index(&ws, PaneSide::Left, "a"))
            .expect("mark a");
        if multiple {
            ws.toggle_selection_at(index(&ws, PaneSide::Left, "b"))
                .expect("mark b");
        }
        let source = pane_source(&ws, PaneSide::Left, index(&ws, PaneSide::Left, "a"));
        let provider = ws.vfs_provider();
        let temp = tempfile::tempdir().expect("journal");
        let engine = attach(&mut ws, provider, &temp.path().join("queue.jsonl"));
        let draft = record(&mut ws, source, "Copy", "/remote/out/");
        match scenario {
            "directory" | "directory_multiple" => {
                source_vfs
                    .delete(&path("/src/a"), quickthorn_vfs::DeleteMode::Single)
                    .expect("remove captured file");
                source_vfs
                    .mkdir(&path("/src/a"))
                    .expect("replacement directory");
            }
            "directory_alias" => source_provider.alias_kind.store(1, Ordering::SeqCst),
            "unknown_alias" => source_provider.alias_kind.store(2, Ordering::SeqCst),
            "unavailable" => source_vfs.schedule(
                quickthorn_testkit::FaultRule::fail(
                    quickthorn_testkit::OpKind::Metadata,
                    quickthorn_vfs::VfsError::Io {
                        message: "permission denied for current source kind".into(),
                    },
                )
                .on_path(&path("/src/a")),
            ),
            _ => {}
        }
        source_provider.leaf_calls.store(0, Ordering::SeqCst);
        let prepared = ws.prepare_transfer_validation(draft.capture, "/remote/out/".into());
        let outcome = prepared.perform();
        let result = ws.finish_transfer_validation(outcome);
        let expected_calls = if multiple && scenario == "files" {
            draft.count as usize
        } else {
            1
        };
        let expected = match scenario {
            "unavailable" => Some(quickthorn_api::TransferRefusal::Unavailable),
            "directory_alias" => Some(quickthorn_api::TransferRefusal::UnsupportedSource),
            "directory" | "directory_multiple" | "unknown_alias" => {
                Some(quickthorn_api::TransferRefusal::IdentityUnavailable)
            }
            _ => None,
        };
        assert_eq!(result.refusal, expected, "{scenario}");
        assert_eq!(
            source_provider.leaf_calls.load(Ordering::SeqCst),
            expected_calls,
            "{scenario}: only uncertain cross-namespace sources need one fresh kind probe each"
        );
        let confirmation = confirm(&mut ws, &draft, "/remote/out/");
        assert_eq!(confirmation.validation.refusal, expected, "{scenario}");
        if expected.is_some() {
            assert!(confirmation.job.is_none());
            assert!(engine.jobs().is_empty());
            assert!(target
                .inspect(&path("/out"))
                .expect("unchanged target")
                .published
                .is_empty());
        } else {
            assert_eq!(
                settle(
                    &engine,
                    confirmation.job.expect("real cross-namespace file job")
                )
                .state,
                JobState::Completed
            );
            for (name, payload) in [
                ("a", b"source a payload".as_slice()),
                ("b", b"different source b payload".as_slice()),
            ]
            .into_iter()
            .take(draft.count as usize)
            {
                assert_eq!(
                    target
                        .read(&path(&format!("/out/{name}")))
                        .expect("copied remote-like file")
                        .read_to_end()
                        .expect("bytes"),
                    payload
                );
                assert_eq!(
                    source_vfs
                        .read(&path(&format!("/src/{name}")))
                        .expect("source intact")
                        .read_to_end()
                        .expect("bytes"),
                    payload
                );
            }
            assert_eq!(
                target
                    .inspect(&path("/out"))
                    .expect("exact target set")
                    .published
                    .len(),
                draft.count as usize
            );
        }
    }
}

#[test]
fn recorded_common_namespace_large_set_does_not_probe_each_leaf() {
    let mut builder = FakeVfs::builder().dir("/src").dir("/out");
    for item in 0..2_000 {
        builder = builder.file(&format!("/src/item{item}"), item);
    }
    let provider = Arc::new(KindProbeProvider {
        inner: Arc::new(builder.build()),
        leaf_calls: AtomicUsize::new(0),
        alias_kind: std::sync::atomic::AtomicU8::new(0),
    });
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), provider.clone());
    let mut ws = Workspace::new(mounts, path("/src"), path("/out")).expect("workspace");
    wait_listing(&ws, PaneSide::Left);
    ws.select_all().expect("large recorded selection");
    let source = pane_source(&ws, PaneSide::Left, 0);
    let draft = record(&mut ws, source, "Copy", "/out/");
    provider.leaf_calls.store(0, Ordering::SeqCst);
    for _ in 0..3 {
        let prepared = ws.prepare_transfer_validation(draft.capture, "/out/".into());
        let result = ws.finish_transfer_validation(prepared.perform());
        assert_eq!(result.refusal, None);
    }
    assert_eq!(
        provider.leaf_calls.load(Ordering::SeqCst),
        0,
        "KF3 containment must use shared namespace/parent evidence without per-source kind reads"
    );
}

#[test]
fn recorded_native_files_to_remote_like_provider_use_fresh_kind_and_keep_exact_bytes() {
    let temp = tempfile::tempdir().expect("native source fixture");
    std::fs::create_dir(temp.path().join("src")).expect("source folder");
    let payloads = [
        ("a", b"native source first".as_slice()),
        ("b", b"different native source second".as_slice()),
    ];
    for (name, payload) in payloads {
        std::fs::write(temp.path().join("src").join(name), payload).expect("native source bytes");
    }
    let source_provider = Arc::new(KindProbeProvider {
        inner: Arc::new(quickthorn_vfs::LocalProvider::new(temp.path().to_owned())),
        leaf_calls: AtomicUsize::new(0),
        alias_kind: std::sync::atomic::AtomicU8::new(0),
    });
    let target = Arc::new(FakeVfs::builder().dir("/out").build());
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::from_os_path(temp.path()).expect("native root"),
        source_provider.clone(),
    );
    mounts.mount(path("/remote"), target.clone());
    let mut ws = Workspace::new(
        mounts,
        VPath::from_os_path(&temp.path().join("src")).expect("native source"),
        path("/remote/out"),
    )
    .expect("workspace");
    wait_listing(&ws, PaneSide::Left);
    ws.select_all().expect("both native files");
    let source = pane_source(&ws, PaneSide::Left, index(&ws, PaneSide::Left, "a"));
    let provider = ws.vfs_provider();
    let engine = attach(&mut ws, provider, &temp.path().join("queue.jsonl"));
    let draft = record(&mut ws, source, "Copy", "/remote/out/");
    source_provider.leaf_calls.store(0, Ordering::SeqCst);
    let prepared = ws.prepare_transfer_validation(draft.capture, "/remote/out/".into());
    assert_eq!(
        ws.finish_transfer_validation(prepared.perform()).refusal,
        None
    );
    assert_eq!(
        source_provider.leaf_calls.load(Ordering::SeqCst),
        payloads.len(),
        "one necessary kind read per native file with an unproven remote namespace"
    );
    let confirmation = confirm(&mut ws, &draft, "/remote/out/");
    assert_eq!(confirmation.validation.refusal, None);
    assert_eq!(
        settle(&engine, confirmation.job.expect("real file job")).state,
        JobState::Completed
    );
    for (name, payload) in payloads {
        assert_eq!(
            target
                .read(&path(&format!("/out/{name}")))
                .expect("copied remote-like file")
                .read_to_end()
                .expect("bytes"),
            payload
        );
        assert_eq!(
            std::fs::read(temp.path().join("src").join(name)).expect("native source intact"),
            payload
        );
    }
    assert_eq!(
        target
            .inspect(&path("/out"))
            .expect("exact copied set")
            .published
            .len(),
        payloads.len()
    );
}

#[test]
fn recorded_cross_namespace_vanished_final_leaf_reaches_error_ask_for_pane_and_external() {
    for external in [false, true] {
        let temp = tempfile::tempdir().expect("native fixture");
        std::fs::create_dir(temp.path().join("src")).expect("source folder");
        let native_source = temp.path().join("src").join("a");
        std::fs::write(&native_source, b"vanishes after recording").expect("native source");
        let source_provider = Arc::new(KindProbeProvider {
            inner: Arc::new(quickthorn_vfs::LocalProvider::new(temp.path().to_owned())),
            leaf_calls: AtomicUsize::new(0),
            alias_kind: std::sync::atomic::AtomicU8::new(0),
        });
        let target = Arc::new(FakeVfs::builder().dir("/out").build());
        let mut mounts = MountTable::new();
        mounts.mount(
            VPath::from_os_path(temp.path()).expect("root"),
            source_provider.clone(),
        );
        mounts.mount(path("/remote"), target.clone());
        let mut ws = Workspace::new(
            mounts,
            VPath::from_os_path(&temp.path().join("src")).expect("source folder"),
            path("/remote/out"),
        )
        .expect("workspace");
        wait_listing(&ws, PaneSide::Left);
        let source = if external {
            json!({"kind":"external","paths":[native_source]})
        } else {
            pane_source(&ws, PaneSide::Left, index(&ws, PaneSide::Left, "a"))
        };
        let provider = ws.vfs_provider();
        let engine = attach(&mut ws, provider, &temp.path().join("queue.jsonl"));
        let draft = record(&mut ws, source, "Copy", "/remote/out/");
        std::fs::remove_file(&native_source).expect("vanished final leaf");
        source_provider.leaf_calls.store(0, Ordering::SeqCst);
        let prepared = ws.prepare_transfer_validation(draft.capture, "/remote/out/".into());
        let validation = ws.finish_transfer_validation(prepared.perform());
        assert_eq!(
            validation.refusal, None,
            "external={external}: a missing final leaf is not an existing directory"
        );
        assert_eq!(source_provider.leaf_calls.load(Ordering::SeqCst), 1);
        let confirmation = confirm(&mut ws, &draft, "/remote/out/");
        assert_eq!(confirmation.validation.refusal, None);
        let job = settle(
            &engine,
            confirmation.job.expect("missing source stays in real job"),
        );
        assert_eq!(job.state, JobState::AwaitingDecision);
        assert_eq!(job.progress.items_done, 0);
        assert_eq!(job.progress.bytes_done, 0);
        let QueryResult::Job(Some(info)) = query(&mut ws, json!({"Job":{"job":job.id}})) else {
            panic!("job info")
        };
        let failure = info.parked_failure.expect("normal missing source Ask");
        assert_eq!(failure.origin, quickthorn_api::FailureOrigin::Scan);
        assert_eq!(
            failure.source.expect("source path").as_str(),
            VPath::from_os_path(&native_source)
                .expect("source path")
                .display()
        );
        command(
            &mut ws,
            json!({"ResolveFailure":{"job":job.id,"decision":"Skip","expected_generation":job.generation}}),
        );
        let completed = settle(&engine, job.id);
        assert_eq!(completed.state, JobState::CompletedWithErrors);
        assert_eq!(completed.failure_count, 1);
        assert_eq!(completed.progress.items_done, 0);
        assert!(target
            .inspect(&path("/out"))
            .expect("no successful writes")
            .published
            .is_empty());
        let source = json!({"kind":"external","paths":[native_source]});
        let draft = record(&mut ws, source, "Copy", "/remote/out/");
        std::fs::remove_dir(temp.path().join("src")).expect("remove source parent");
        let refused = confirm(&mut ws, &draft, "/remote/out/");
        assert_eq!(
            refused.validation.refusal,
            Some(quickthorn_api::TransferRefusal::MissingDirectory)
        );
        assert!(refused.job.is_none());
        assert_eq!(engine.jobs().len(), 1);
    }
}

#[test]
fn recorded_copy_and_move_keep_original_set_after_selection_listing_and_navigation_changes() {
    for operation in ["Copy", "Move"] {
        let (mut ws, vfs, engine, _temp) = fake_fixture();
        ws.set_active_side(PaneSide::Right);
        for name in ["a", "b"] {
            let row = index(&ws, PaneSide::Right, name);
            ws.toggle_selection_at(row).expect("recorded mark");
        }
        ws.set_active_side(PaneSide::Left);
        let source = pane_source(&ws, PaneSide::Right, index(&ws, PaneSide::Right, "new"));
        let draft = record(&mut ws, source, operation, "/out/");
        assert_eq!(draft.count, 2);
        assert!(engine.jobs().is_empty());

        ws.set_active_side(PaneSide::Right);
        ws.clear_selection().expect("new selection");
        ws.navigate(PaneSide::Right, path("/left"))
            .expect("navigate away");
        wait_listing(&ws, PaneSide::Right);
        ws.navigate(PaneSide::Right, path("/right"))
            .expect("new listing");
        wait_listing(&ws, PaneSide::Right);
        let new = index(&ws, PaneSide::Right, "new");
        ws.cursor_to(new).expect("unrelated new cursor");
        ws.toggle_selection_at(new).expect("unrelated new mark");
        ws.set_active_side(PaneSide::Left);
        let QueryResult::TransferValidation(validation) = query(
            &mut ws,
            json!({"ValidateTransfer": {
                "capture":draft.capture,"destination":"/out/"
            }}),
        ) else {
            panic!("validation")
        };
        assert_eq!(validation.refusal, None);
        let confirmation = confirm(&mut ws, &draft, "/out/");
        assert_eq!(confirmation.validation.refusal, None);
        let job = confirmation.job.expect("recorded job");
        assert_eq!(settle(&engine, job).state, JobState::Completed);
        ws.reconcile_completed_operations();
        let window = ws
            .column(PaneSide::Right)
            .active()
            .file()
            .expect("right")
            .query_window(0, 100);
        assert_eq!(
            window
                .rows
                .iter()
                .filter(|row| row.selected)
                .map(|row| row.name.as_str())
                .collect::<Vec<_>>(),
            ["new"]
        );
        assert_eq!(window.cursor_index, Some(new));
        assert_eq!(ws.active_side(), PaneSide::Left);
        for (name, bytes) in [
            ("a", b"recorded first".as_slice()),
            ("b", b"recorded second differs".as_slice()),
        ] {
            assert_eq!(
                vfs.read(&path(&format!("/out/{name}")))
                    .expect("destination")
                    .read_to_end()
                    .expect("bytes"),
                bytes
            );
            if operation == "Copy" {
                assert_eq!(
                    vfs.read(&path(&format!("/right/{name}")))
                        .expect("source intact")
                        .read_to_end()
                        .expect("bytes"),
                    bytes
                );
            } else {
                assert!(vfs.metadata(&path(&format!("/right/{name}"))).is_err());
            }
        }
        assert!(vfs.metadata(&path("/out/new")).is_err());
        assert!(vfs.metadata(&path("/out/ignore")).is_err());
        assert_eq!(
            vfs.inspect(&path("/out"))
                .expect("destination entries")
                .published
                .len(),
            draft.count as usize
        );
        let again = confirm(&mut ws, &draft, "/out/");
        assert_eq!(
            again.validation.refusal,
            Some(quickthorn_api::TransferRefusal::StaleCapture)
        );
        assert!(again.job.is_none());
        assert_eq!(engine.jobs().len(), 1);
    }
}

#[test]
fn vanished_recorded_pane_leaf_is_not_refused_or_silently_discarded() {
    let (mut ws, vfs, engine, _temp) = fake_fixture();
    let window = ws
        .column(PaneSide::Right)
        .active()
        .file()
        .expect("right pane")
        .query_window(0, 100);
    let index = window
        .rows
        .iter()
        .position(|row| row.name == "a")
        .expect("record a") as u64;
    let source = pane_source(&ws, PaneSide::Right, index);
    let draft = record(&mut ws, source, "Copy", "/out/");
    vfs.delete(&path("/right/a"), quickthorn_vfs::DeleteMode::Single)
        .expect("source vanished");
    let confirmation = confirm(&mut ws, &draft, "/out/");
    assert_eq!(
        confirmation.validation.refusal, None,
        "missing recorded leaf belongs to job outcomes"
    );
    let job = settle(
        &engine,
        confirmation.job.expect("missing item is submitted"),
    );
    assert_eq!(job.state, JobState::AwaitingDecision);
    let QueryResult::Job(Some(info)) = query(&mut ws, json!({"Job":{"job":job.id}})) else {
        panic!("job info")
    };
    let failure = info.parked_failure.expect("ordinary Error Ask");
    assert_eq!(failure.origin, quickthorn_api::FailureOrigin::Scan);
    assert_eq!(
        failure
            .source
            .as_ref()
            .map(quickthorn_api::VPathRepr::as_str),
        Some("/right/a")
    );
    command(
        &mut ws,
        json!({"ResolveFailure":{"job":job.id,"decision":"Skip","expected_generation":job.generation}}),
    );
    let completed = settle(&engine, job.id);
    assert_eq!(completed.failure_count, 1);
    assert_eq!(completed.pending_failure_count, 0);
    assert!(vfs.metadata(&path("/out/a")).is_err());
    assert_eq!(engine.jobs().len(), 1);
}

#[test]
fn external_unknown_facts_are_probed_and_confirm_exact_file_and_directory_bytes() {
    let temp = tempfile::tempdir().expect("native fixture");
    for dir in ["src", "src/tree", "out"] {
        std::fs::create_dir(temp.path().join(dir)).expect("directory");
    }
    let file_bytes = b"external file payload";
    let leaf_bytes = b"external directory payload differs";
    std::fs::write(temp.path().join("src/a"), file_bytes).expect("file bytes");
    std::fs::write(temp.path().join("src/tree/leaf"), leaf_bytes).expect("leaf bytes");
    let root = VPath::from_os_path(temp.path()).expect("native root");
    let src = VPath::from_os_path(&temp.path().join("src")).expect("source path");
    let out = VPath::from_os_path(&temp.path().join("out")).expect("destination path");
    let mut mounts = MountTable::new();
    mounts.mount(
        root,
        Arc::new(quickthorn_vfs::LocalProvider::new(temp.path().to_owned())),
    );
    let mut ws = Workspace::new(mounts, src, out.clone()).expect("workspace");
    wait_listing(&ws, PaneSide::Left);
    let provider = ws.vfs_provider();
    let engine = attach(&mut ws, provider, &temp.path().join("queue.jsonl"));
    let external = [temp.path().join("src/a"), temp.path().join("src/tree")];
    let draft = record(
        &mut ws,
        json!({"kind":"external","paths":external}),
        "Move",
        &out.display(),
    );
    assert_eq!(draft.operation, quickthorn_api::TransferOperation::Copy);
    assert_eq!(draft.total_bytes, None);
    assert!(engine.jobs().is_empty(), "preparation creates no job");
    let confirmation = confirm(&mut ws, &draft, &out.display());
    assert_eq!(
        confirmation.validation.refusal, None,
        "external facts must be acquired off-lock"
    );
    let id = confirmation.job.expect("one real job");
    assert_eq!(settle(&engine, id).state, JobState::Completed);
    assert_eq!(
        std::fs::read(temp.path().join("out/a")).expect("copied file"),
        file_bytes
    );
    assert_eq!(
        std::fs::read(temp.path().join("out/tree/leaf")).expect("copied leaf"),
        leaf_bytes
    );
    assert_eq!(
        std::fs::read(temp.path().join("src/a")).expect("source retained"),
        file_bytes
    );
    assert_eq!(
        std::fs::read(temp.path().join("src/tree/leaf")).expect("source tree retained"),
        leaf_bytes
    );
    assert_eq!(engine.jobs().len(), 1);
}

#[test]
fn vanished_native_recorded_leaf_keeps_parent_safety_and_normal_error_ask() {
    for external in [false, true] {
        let temp = tempfile::tempdir().expect("native fixture");
        for dir in ["src", "out"] {
            std::fs::create_dir(temp.path().join(dir)).expect("directory");
        }
        let native_source = temp.path().join("src/a");
        std::fs::write(&native_source, b"recorded then removed").expect("source");
        let root = VPath::from_os_path(temp.path()).expect("native root");
        let src = VPath::from_os_path(&temp.path().join("src")).expect("source folder");
        let out = VPath::from_os_path(&temp.path().join("out")).expect("destination");
        let mut mounts = MountTable::new();
        mounts.mount(
            root,
            Arc::new(quickthorn_vfs::LocalProvider::new(temp.path().to_owned())),
        );
        let mut ws = Workspace::new(mounts, src, out.clone()).expect("workspace");
        wait_listing(&ws, PaneSide::Left);
        let provider = ws.vfs_provider();
        let engine = attach(&mut ws, provider, &temp.path().join("queue.jsonl"));
        let source = if external {
            json!({"kind":"external","paths":[native_source]})
        } else {
            pane_source(
                &ws,
                PaneSide::Left,
                ws.column(PaneSide::Left)
                    .active()
                    .file()
                    .expect("file")
                    .query_window(0, 100)
                    .rows
                    .iter()
                    .position(|row| !row.is_parent)
                    .expect("content row") as u64,
            )
        };
        let draft = record(&mut ws, source, "Copy", &out.display());
        std::fs::remove_file(&native_source).expect("vanished leaf");
        let confirmation = confirm(&mut ws, &draft, &out.display());
        assert_eq!(
            confirmation.validation.refusal, None,
            "external={external}: vanished native leaf must reach job"
        );
        let job = settle(&engine, confirmation.job.expect("source retained in job"));
        assert_eq!(job.state, JobState::AwaitingDecision);
        let QueryResult::Job(Some(info)) = query(&mut ws, json!({"Job":{"job":job.id}})) else {
            panic!("job info")
        };
        let failure = info.parked_failure.expect("normal failure");
        assert_eq!(failure.origin, quickthorn_api::FailureOrigin::Scan);
        assert_eq!(
            failure.source.expect("source path").as_str(),
            VPath::from_os_path(&native_source)
                .expect("native source")
                .display()
        );
        command(
            &mut ws,
            json!({"ResolveFailure":{"job":job.id,"decision":"Skip","expected_generation":job.generation}}),
        );
        assert_eq!(settle(&engine, job.id).failure_count, 1);
        assert!(!temp.path().join("out/a").exists());

        // A missing parent supplies no directory/storage proof: do not relax
        // parent evidence along with the now-optional leaf evidence.
        let source = json!({"kind":"external","paths":[native_source]});
        let draft = record(&mut ws, source, "Copy", &out.display());
        std::fs::remove_dir(temp.path().join("src")).expect("vanished parent");
        let refused = confirm(&mut ws, &draft, &out.display());
        assert!(refused.validation.refusal.is_some());
        assert!(refused.job.is_none());
        assert_eq!(engine.jobs().len(), 1);
    }
}

#[test]
fn recorded_conflict_uses_normal_ask_and_does_not_overwrite_until_answered() {
    let (mut ws, vfs, engine, _temp) = fake_fixture();
    let mut writer = vfs
        .write(&path("/out/a"), quickthorn_vfs::WriteOptions::default())
        .expect("occupant");
    writer
        .write_all(b"different existing target")
        .expect("occupant bytes");
    writer.finish().expect("publish occupant");
    let source = pane_source(&ws, PaneSide::Right, index(&ws, PaneSide::Right, "a"));
    let draft = record(&mut ws, source, "Copy", "/out/");
    let confirmation = confirm(&mut ws, &draft, "/out/");
    let job = settle(&engine, confirmation.job.expect("job"));
    assert_eq!(job.state, JobState::AwaitingDecision);
    assert_eq!(
        job.parked_on.expect("ordinary collision").target.as_str(),
        "/out/a"
    );
    assert_eq!(
        vfs.read(&path("/out/a"))
            .expect("unchanged target")
            .read_to_end()
            .expect("bytes"),
        b"different existing target"
    );
    command(
        &mut ws,
        json!({"ResolveConflict":{"job":job.id,"decision":"Overwrite","expected_generation":job.generation}}),
    );
    assert_eq!(settle(&engine, job.id).state, JobState::Completed);
    assert_eq!(
        vfs.read(&path("/out/a"))
            .expect("accepted overwrite")
            .read_to_end()
            .expect("bytes"),
        b"recorded first"
    );
    assert_eq!(
        vfs.read(&path("/right/a"))
            .expect("copy retains source")
            .read_to_end()
            .expect("bytes"),
        b"recorded first"
    );
}

#[test]
fn recorded_item_failure_uses_normal_error_ask_and_skip_outcome() {
    let (mut ws, vfs, engine, _temp) = fake_fixture();
    let source = pane_source(&ws, PaneSide::Right, index(&ws, PaneSide::Right, "a"));
    let draft = record(&mut ws, source, "Copy", "/out/");
    vfs.schedule(
        quickthorn_testkit::FaultRule::fail(
            quickthorn_testkit::OpKind::Read,
            quickthorn_vfs::VfsError::Other {
                message: "recorded source read refused".into(),
            },
        )
        .on_path(&path("/right/a")),
    );
    let job = settle(&engine, confirm(&mut ws, &draft, "/out/").job.expect("job"));
    assert_eq!(job.state, JobState::AwaitingDecision);
    let QueryResult::Job(Some(info)) = query(&mut ws, json!({"Job":{"job":job.id}})) else {
        panic!("job info")
    };
    let failure = info.parked_failure.expect("ordinary item failure");
    assert_eq!(failure.origin, quickthorn_api::FailureOrigin::Item);
    assert_eq!(failure.source.expect("source").as_str(), "/right/a");
    assert_eq!(failure.target.as_str(), "/out/a");
    assert_eq!(info.pending_failure_count, 1);
    assert_eq!(info.failure_count, 0);
    assert!(
        vfs.fault_reports().iter().any(|report| report.fired > 0),
        "read fault actually fired"
    );
    command(
        &mut ws,
        json!({"ResolveFailure":{"job":job.id,"decision":"Skip","expected_generation":job.generation}}),
    );
    let completed = settle(&engine, job.id);
    assert_eq!(completed.state, JobState::CompletedWithErrors);
    assert_eq!(completed.failure_count, 1);
    assert_eq!(completed.pending_failure_count, 0);
    assert_eq!(completed.progress.bytes_done, 0);
    assert!(vfs.metadata(&path("/right/a")).is_ok());
    assert!(vfs.metadata(&path("/out/a")).is_err());
}

#[test]
fn recorded_copy_and_move_use_durable_global_undo_after_engine_reopen() {
    for operation in ["Copy", "Move"] {
        let (mut ws, vfs, engine, temp) = fake_fixture();
        let source = pane_source(&ws, PaneSide::Right, index(&ws, PaneSide::Right, "a"));
        let draft = record(&mut ws, source, operation, "/out/");
        let job = confirm(&mut ws, &draft, "/out/").job.expect("job");
        assert_eq!(settle(&engine, job).state, JobState::Completed);
        assert_eq!(
            vfs.read(&path("/out/a"))
                .expect("destination before undo")
                .read_to_end()
                .expect("bytes"),
            b"recorded first"
        );
        drop(ws);
        drop(engine);
        let mut mounts = MountTable::new();
        mounts.mount(VPath::root(), vfs.clone());
        let mut ws =
            Workspace::new(mounts, path("/left"), path("/right")).expect("reopened workspace");
        let engine = attach(&mut ws, vfs.clone(), &temp.path().join("queue.jsonl"));
        let QueryResult::Undo(undo) = query(&mut ws, json!("Undo")) else {
            panic!("undo status")
        };
        assert_eq!(undo.state, quickthorn_api::UndoState::Ready);
        assert_eq!(undo.source_job_id, Some(job));
        command(&mut ws, json!({"Execute":{"id":"file.undo","args":null}}));
        let reverse = engine
            .jobs()
            .into_iter()
            .find(|j| j.id != job)
            .expect("ordinary reverse job");
        assert_eq!(reverse.verb, "undo");
        assert_eq!(settle(&engine, reverse.id).state, JobState::Completed);
        assert!(vfs.metadata(&path("/out/a")).is_err());
        assert_eq!(
            vfs.read(&path("/right/a"))
                .expect("original source after undo")
                .read_to_end()
                .expect("bytes"),
            b"recorded first"
        );
        assert_eq!(
            vfs.read(&path("/right/new"))
                .expect("unrelated source")
                .read_to_end()
                .expect("bytes"),
            b"unrelated cursor and mark"
        );
        assert_eq!(engine.jobs().len(), 2);
    }
}

#[test]
fn recorded_common_fences_refuse_jobs_while_ordinary_scope_stays_strict() {
    for action in [
        "routing", "release", "input", "meaning", "invalid", "same", "foreign",
    ] {
        let (mut ws, _vfs, engine, _temp) = fake_fixture();
        let source = pane_source(&ws, PaneSide::Right, index(&ws, PaneSide::Right, "a"));
        let draft = record(&mut ws, source, "Copy", "/out/");
        let destination = match action {
            "same" => "/right/",
            "invalid" => "/missing/",
            _ => "/out/",
        };
        let prepared = ws.prepare_transfer_validation(draft.capture, destination.into());
        let outcome = prepared.perform();
        let mut meaning = quickthorn_api::TransferInterpretation::Directory;
        match action {
            "routing" => ws
                .mounted_provider()
                .mount(path("/right/a"), Arc::new(FakeVfs::builder().build())),
            "release" => {
                query(
                    &mut ws,
                    json!({"ReleaseTransfer":{"capture":draft.capture}}),
                );
            }
            "input" => {
                let _newer = ws.prepare_transfer_validation(draft.capture, "/out/edited".into());
            }
            "meaning" => meaning = quickthorn_api::TransferInterpretation::ExactPath,
            "foreign" => {
                let (mut foreign, _, foreign_engine, _foreign_temp) = fake_fixture();
                let result = foreign
                    .finish_transfer_confirmation(outcome, meaning)
                    .expect("foreign refusal");
                assert!(result.validation.refusal.is_some());
                assert!(result.job.is_none());
                assert!(foreign_engine.jobs().is_empty());
                continue;
            }
            _ => {}
        }
        let refused = ws
            .finish_transfer_confirmation(outcome, meaning)
            .expect("typed refusal");
        let expected = match action {
            "meaning" => quickthorn_api::TransferRefusal::InterpretationChanged,
            "invalid" => quickthorn_api::TransferRefusal::MissingDirectory,
            "same" => quickthorn_api::TransferRefusal::SameSource,
            _ => quickthorn_api::TransferRefusal::StaleCapture,
        };
        assert_eq!(refused.validation.refusal, Some(expected), "{action}");
        assert!(refused.job.is_none(), "{action}");
        assert!(engine.jobs().is_empty(), "{action}");
    }
    let (mut ws, _, engine, _temp) = fake_fixture();
    ws.cursor_to(index(&ws, PaneSide::Left, "ignore"))
        .expect("ordinary source cursor");
    let QueryResult::TransferDraft(draft) =
        query(&mut ws, json!({"PrepareTransfer":{"operation":"Copy"}}))
    else {
        panic!("ordinary draft")
    };
    ws.select_all().expect("ordinary scope changed");
    let refused = confirm(&mut ws, &draft, "/out/");
    assert_eq!(
        refused.validation.refusal,
        Some(quickthorn_api::TransferRefusal::StaleCapture)
    );
    assert!(refused.job.is_none());
    assert!(engine.jobs().is_empty());
}

struct SafetyProvider {
    inner: Arc<FakeVfs>,
    readable: bool,
    writable: bool,
    alias_parent: std::sync::atomic::AtomicBool,
}

impl VfsProvider for SafetyProvider {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        let mut caps = self.inner.capabilities();
        caps.metadata_no_follow = false;
        caps.read_bounded_no_follow = false;
        caps.read = self.readable;
        caps.write = self.writable;
        caps
    }
    fn list(
        &self,
        path: &VPath,
        options: quickthorn_vfs::ListOptions,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::ListingStream> {
        self.inner.list(path, options)
    }
    fn metadata(&self, value: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        let mut metadata = self.inner.metadata(value)?;
        if self.alias_parent.load(Ordering::SeqCst) && value == &path("/src") {
            metadata.file_type = quickthorn_vfs::FileType::Symlink {
                target: Some(quickthorn_vfs::TargetKind::Dir),
            };
        }
        Ok(metadata)
    }
}

#[test]
fn recorded_directory_keeps_capability_alias_containment_and_positive_storage_identity_refusals() {
    use quickthorn_api::TransferRefusal as Refusal;
    for (action, expected) in [
        ("descendant", Refusal::Descendant),
        ("read_only", Refusal::ReadOnly),
        ("source_unsupported", Refusal::UnsupportedSource),
        ("source_parent_alias", Refusal::UnsupportedDirectoryAlias),
        ("unknown_storage", Refusal::IdentityUnavailable),
    ] {
        let inner = Arc::new(
            FakeVfs::builder()
                .dir("/src")
                .dir("/src/tree")
                .dir("/out")
                .build(),
        );
        let mut mounts = MountTable::new();
        let source_provider = Arc::new(SafetyProvider {
            inner: inner.clone(),
            readable: action != "source_unsupported",
            writable: true,
            alias_parent: std::sync::atomic::AtomicBool::new(false),
        });
        mounts.mount(VPath::root(), source_provider.clone());
        if action == "read_only" || action == "unknown_storage" {
            mounts.mount(
                path("/target"),
                Arc::new(SafetyProvider {
                    inner,
                    readable: true,
                    writable: action != "read_only",
                    alias_parent: std::sync::atomic::AtomicBool::new(false),
                }),
            );
        }
        let mut ws = Workspace::new(mounts, path("/src"), path("/out")).expect("workspace");
        wait_listing(&ws, PaneSide::Left);
        let provider = ws.vfs_provider();
        let temp = tempfile::tempdir().expect("journal");
        let engine = attach(&mut ws, provider, &temp.path().join("queue.jsonl"));
        let source = pane_source(&ws, PaneSide::Left, index(&ws, PaneSide::Left, "tree"));
        let destination = match action {
            "descendant" => "/src/tree/",
            "read_only" | "unknown_storage" => "/target/out/",
            _ => "/out/",
        };
        let draft = record(&mut ws, source, "Copy", destination);
        source_provider
            .alias_parent
            .store(action == "source_parent_alias", Ordering::SeqCst);
        let result = confirm(&mut ws, &draft, destination);
        assert_eq!(result.validation.refusal, Some(expected), "{action}");
        assert!(result.job.is_none());
        assert!(engine.jobs().is_empty());
    }
}

struct BlockSourceMetadata {
    inner: quickthorn_vfs::LocalProvider,
    entered: std::sync::mpsc::Sender<()>,
    release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
    calls: AtomicUsize,
}

impl VfsProvider for BlockSourceMetadata {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        quickthorn_vfs::Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }
    fn list(
        &self,
        path: &VPath,
        options: quickthorn_vfs::ListOptions,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::ListingStream> {
        self.inner.list(path, options)
    }
    fn metadata(&self, value: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        if value == &path("/src/a") && self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            self.entered.send(()).expect("signal source probe");
            self.release
                .lock()
                .expect("release lock")
                .recv()
                .expect("release source probe");
        }
        self.inner.metadata(value)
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
fn external_probe_reads_kind_once_off_workspace_lock_and_keeps_single_permit_and_release_fences() {
    let temp = tempfile::tempdir().expect("native fixture");
    for dir in ["src", "out"] {
        std::fs::create_dir(temp.path().join(dir)).expect("directory");
    }
    let native_source = temp.path().join("src/a");
    std::fs::write(&native_source, b"blocked original").expect("source");
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let provider = Arc::new(BlockSourceMetadata {
        inner: quickthorn_vfs::LocalProvider::new(temp.path().to_owned()),
        entered: entered_tx,
        release: std::sync::Mutex::new(release_rx),
        calls: AtomicUsize::new(0),
    });
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::from_os_path(temp.path()).expect("root"),
        provider.clone(),
    );
    let src = VPath::from_os_path(&temp.path().join("src")).expect("src");
    let out = VPath::from_os_path(&temp.path().join("out")).expect("out");
    let mut ws = Workspace::new(mounts, src, out.clone()).expect("workspace");
    for side in [PaneSide::Left, PaneSide::Right] {
        wait_listing(&ws, side);
    }
    let engine_provider = ws.vfs_provider();
    let engine = attach(&mut ws, engine_provider, &temp.path().join("queue.jsonl"));
    assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
    let draft = record(
        &mut ws,
        json!({"kind":"external","paths":[native_source]}),
        "Copy",
        &out.display(),
    );
    assert_eq!(
        provider.calls.load(Ordering::SeqCst),
        0,
        "recording has no metadata work"
    );
    let workspace = Arc::new(std::sync::Mutex::new(ws));
    let prepared = workspace
        .lock()
        .expect("workspace lock")
        .prepare_transfer_validation(draft.capture, out.display());
    assert!(prepared.requires_provider_work());
    let worker = std::thread::spawn(move || prepared.perform());
    entered_rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("source probe blocked");
    {
        let mut ws = workspace
            .try_lock()
            .expect("workspace lock must be released while provider waits");
        let _ = query(&mut ws, json!("Workspace"));
        ws.cursor_to(0)
            .expect("input remains live while probe waits");
        let duplicate = ws.prepare_transfer_validation(draft.capture, out.display());
        assert!(!duplicate.requires_provider_work(), "one provider permit");
        assert_eq!(
            ws.finish_transfer_validation(duplicate.perform()).refusal,
            Some(quickthorn_api::TransferRefusal::Busy)
        );
        assert_eq!(
            provider.calls.load(Ordering::SeqCst),
            1,
            "busy requests perform no additional metadata"
        );
        query(
            &mut ws,
            json!({"ReleaseTransfer":{"capture":draft.capture}}),
        );
        assert!(engine.jobs().is_empty());
    }
    release_tx.send(()).expect("release provider");
    let outcome = worker.join().expect("probe completed");
    assert_eq!(
        provider.calls.load(Ordering::SeqCst),
        1,
        "unknown leaf metadata is reused for identity checking"
    );
    let mut ws = workspace.lock().expect("workspace lock");
    let result = ws
        .finish_transfer_confirmation(outcome, quickthorn_api::TransferInterpretation::Directory)
        .expect("released refusal");
    assert_eq!(
        result.validation.refusal,
        Some(quickthorn_api::TransferRefusal::StaleCapture)
    );
    assert!(result.job.is_none());
    assert!(engine.jobs().is_empty());
    assert!(!temp.path().join("out/a").exists());
}
