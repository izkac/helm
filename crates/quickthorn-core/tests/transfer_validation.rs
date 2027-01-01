//! Transfer preflight through the real headless query boundary.
#![allow(clippy::expect_used, clippy::panic)]

use quickthorn_api::Query;
use quickthorn_core::{build_registry, default_keymap, handle_query, PaneSide, Workspace};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{
    Capabilities, FileType, ListOptions, ListingStream, Metadata, VfsError, VfsProvider,
};
use quickthorn_vfs::{MountTable, VPath};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

const PAYLOAD: &[u8] = b"payload";

fn path(s: &str) -> VPath {
    VPath::parse(s).expect("fixture path")
}

fn fixture(
    directory: bool,
) -> (
    Workspace,
    Arc<FakeVfs>,
    Arc<quickthorn_ops::Engine>,
    tempfile::TempDir,
) {
    let mut builder = FakeVfs::builder().dir("/src").dir("/out");
    builder = if directory {
        builder
            .dir("/src/tree")
            .file_with_content("/src/tree/leaf", PAYLOAD)
    } else {
        builder.file_with_content("/src/a", PAYLOAD)
    };
    let vfs = Arc::new(builder.build());
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let mut ws = Workspace::new(mounts, path("/src"), path("/out")).expect("workspace");
    while !ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file")
        .session()
        .is_complete()
    {
        std::thread::yield_now();
    }
    ws.select_all().expect("choose source");
    let temp = tempfile::tempdir().expect("queue directory");
    let engine = Arc::new(
        quickthorn_ops::Engine::open_with_provider_identity(
            vfs.clone(),
            quickthorn_ops::ProviderIdentity::new("fake:transfer-validation"),
            quickthorn_ops::Journal::open(temp.path().join("queue.jsonl")).expect("journal"),
            ws.job_event_sink(),
        )
        .expect("engine"),
    );
    ws.attach_engine(engine.clone());
    (ws, vfs, engine, temp)
}

fn query(ws: &mut Workspace, value: Value) -> Value {
    let q: Query = serde_json::from_value(value).expect("production query exists");
    serde_json::to_value(
        handle_query(
            Some(ws),
            &build_registry().expect("registry"),
            &default_keymap().expect("keymap"),
            q,
        )
        .expect("query executes"),
    )
    .expect("wire result")
}

fn draft(ws: &mut Workspace) -> Value {
    query(ws, json!({"PrepareTransfer":{"operation":"Copy"}}))["TransferDraft"].clone()
}

fn validate(ws: &mut Workspace, capture: &Value, destination: &str) -> Value {
    query(
        ws,
        json!({"ValidateTransfer":{"capture":capture,"destination":destination}}),
    )["TransferValidation"]
        .clone()
}

#[test]
fn ux_d6_transfer_capture_survives_a_listing_generation_change() {
    let (mut ws, _, _, _) = fixture(false);
    let d = draft(&mut ws);
    let session = ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file")
        .session();
    let generation = session.generation();
    session.set_sort(
        quickthorn_core::SortKey::Size,
        quickthorn_core::SortDirection::Desc,
    );
    assert_ne!(session.generation(), generation);
    assert_eq!(
        validate(&mut ws, &d["capture"], "/out")["refusal"],
        Value::Null
    );
    ws.clear_selection().expect("changed choice");
    assert_eq!(
        validate(&mut ws, &d["capture"], "/out")["refusal"],
        "StaleCapture"
    );
}

#[test]
fn ux_d6_refresh_keeps_survivors_but_refuses_a_recycled_chosen_slot() {
    let (mut ws, vfs, _, _) = fixture(false);
    let d = draft(&mut ws);
    let script = vfs.watch_script(&path("/src"));
    let generation = || {
        ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file")
            .session()
            .generation()
    };
    let before = generation();
    script.emit(quickthorn_vfs::WatchEvent {
        path: path("/src"),
        kind: quickthorn_vfs::WatchEventKind::Rescan,
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while generation() == before {
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert_eq!(
        validate(&mut ws, &d["capture"], "/out")["refusal"],
        Value::Null
    );
    vfs.delete(&path("/src/a"), quickthorn_vfs::DeleteMode::Single)
        .expect("remove chosen");
    let before = ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file")
        .session()
        .generation();
    script.emit(quickthorn_vfs::WatchEvent {
        path: path("/src/a"),
        kind: quickthorn_vfs::WatchEventKind::Deleted,
    });
    while ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file")
        .session()
        .generation()
        == before
    {
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
    let mut writer = vfs
        .write(&path("/src/a"), quickthorn_vfs::WriteOptions::default())
        .expect("replacement");
    writer.write_all(b"replacement").expect("bytes");
    writer.finish().expect("publish");
    let before = ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file")
        .session()
        .generation();
    script.emit(quickthorn_vfs::WatchEvent {
        path: path("/src/a"),
        kind: quickthorn_vfs::WatchEventKind::Created,
    });
    while ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file")
        .session()
        .generation()
        == before
    {
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert_eq!(
        validate(&mut ws, &d["capture"], "/out")["refusal"],
        "StaleCapture",
        "a generation change may preserve a choice, never alias its recycled slot"
    );
}

#[test]
fn ux_d4_confirm_reuses_only_the_current_successful_preview() {
    let (mut ws, _, engine, _temp) = fixture(false);
    let d = draft(&mut ws);
    let token = d["capture"].as_u64().expect("capture");
    assert_eq!(
        validate(&mut ws, &d["capture"], "/out")["refusal"],
        Value::Null
    );
    let prepared = ws
        .prepare_transfer_confirmation(token, "/out".into(), None)
        .expect("confirmation");
    assert!(
        !prepared.requires_provider_work(),
        "UX D4: Enter must not repeat the preview's provider work"
    );
    let confirmed = ws
        .finish_transfer_confirmation(
            prepared.perform(),
            quickthorn_api::TransferInterpretation::Directory,
        )
        .expect("accepted");
    let job = confirmed.job.expect("one job");
    assert_eq!(engine.wait(job), Some(quickthorn_api::JobState::Completed));
    assert_eq!(engine.jobs().len(), 1);
    let consumed = ws
        .prepare_transfer_confirmation(token, "/out".into(), None)
        .expect("consumed")
        .perform();
    assert_eq!(
        ws.finish_transfer_confirmation(
            consumed,
            quickthorn_api::TransferInterpretation::Directory
        )
        .expect("refused")
        .validation
        .refusal,
        Some(quickthorn_api::TransferRefusal::StaleCapture)
    );
    assert_eq!(engine.jobs().len(), 1);

    let d = draft(&mut ws);
    let token = d["capture"].as_u64().expect("capture");
    validate(&mut ws, &d["capture"], "/out");
    let edited = ws
        .prepare_transfer_confirmation(token, "/out/new".into(), None)
        .expect("edited");
    assert!(
        edited.requires_provider_work(),
        "new destination needs its own observation"
    );
    drop(edited);
}

#[test]
fn ux_d4_recorded_sources_keep_their_fresh_confirmation_probe() {
    let (mut ws, _, _, _temp) = fixture(false);
    let tab = ws.column(PaneSide::Left).active();
    let file = tab.file().expect("file");
    let source = quickthorn_api::FileSource {
        pane: PaneSide::Left,
        tab: tab.id(),
        source_id: file.query_window(0, 1).source_id,
        generation: file.session().generation(),
        fallback_index: None,
    };
    let draft = ws
        .prepare_recorded_transfer(
            quickthorn_api::TransferOperation::Copy,
            quickthorn_api::RecordedTransferSource::Pane { source },
            "/out".into(),
        )
        .expect("recorded capture");
    let outcome = ws
        .prepare_transfer_validation(draft.capture, "/out".into())
        .perform();
    assert!(ws.finish_transfer_validation(outcome).refusal.is_none());
    let prepared = ws
        .prepare_transfer_confirmation(draft.capture, "/out".into(), None)
        .expect("confirmation");
    assert!(
        prepared.requires_provider_work(),
        "recorded paths can change kind without a scoped identity fence"
    );
}

#[test]
fn transfer_validation_interprets_targets_and_never_submits_or_writes() {
    let (mut ws, vfs, engine, temp) = fixture(false);
    for operation in [
        OpKind::Write,
        OpKind::WriteChunk,
        OpKind::Mkdir,
        OpKind::Delete,
        OpKind::Rename,
        OpKind::NoReplacePublish,
        OpKind::StashUndoBackup,
    ] {
        vfs.schedule(FaultRule::delay(operation, std::time::Duration::ZERO));
    }
    let before_queue = format!("{:?}", engine.queue_summary());
    let before_jobs = format!("{:?}", engine.jobs());
    let before_src = vfs.inspect(&path("/src")).expect("source snapshot");
    let before_out = vfs.inspect(&path("/out")).expect("target snapshot");
    let journal = std::fs::read(temp.path().join("queue.jsonl")).expect("journal bytes");
    let d = draft(&mut ws);
    assert_eq!(d["count"], before_src.published.len() as u64);
    assert_eq!(d["total_bytes"], PAYLOAD.len() as u64);
    assert_eq!(d["destination"], "/out");
    for _ in 0..3 {
        let directory = validate(&mut ws, &d["capture"], "/out");
        assert_eq!(directory["interpretation"], "Directory");
        assert_eq!(directory["refusal"], Value::Null);
        let exact = validate(&mut ws, &d["capture"], "/out/new");
        assert_eq!(exact["interpretation"], "ExactPath");
        assert_eq!(exact["refusal"], Value::Null);
        let absent = validate(&mut ws, &d["capture"], "/missing/");
        assert_eq!(absent["interpretation"], "Directory");
        assert_eq!(absent["refusal"], "MissingDirectory");
        assert_eq!(
            validate(&mut ws, &d["capture"], "/src")["refusal"],
            "SameSource"
        );
        assert_eq!(
            validate(&mut ws, &d["capture"], "/src/a")["refusal"],
            "SameSource"
        );
    }
    assert_eq!(format!("{:?}", engine.queue_summary()), before_queue);
    assert_eq!(format!("{:?}", engine.jobs()), before_jobs);
    assert_eq!(
        vfs.inspect(&path("/src")).expect("source after"),
        before_src
    );
    assert_eq!(
        vfs.inspect(&path("/out")).expect("target after"),
        before_out
    );
    assert_eq!(
        std::fs::read(temp.path().join("queue.jsonl")).expect("journal after"),
        journal
    );
    assert!(
        vfs.fault_reports()
            .iter()
            .all(|report| report.calls_seen == 0),
        "a write-and-abandon probe is forbidden even if snapshots look unchanged: {:?}",
        vfs.fault_reports()
    );
}

#[test]
fn transfer_validation_refuses_descendants_and_stale_or_foreign_captures() {
    let (mut ws, _, _, _) = fixture(true);
    let d = draft(&mut ws);
    assert_eq!(d["total_bytes"], Value::Null, "directory total is unknown");
    assert_eq!(
        validate(&mut ws, &d["capture"], "/src/tree")["refusal"],
        "Descendant"
    );
    assert_eq!(
        validate(&mut ws, &d["capture"], "/src/tree/new")["refusal"],
        "Descendant"
    );
    ws.clear_selection().expect("change chosen set");
    // A fresh capture evicts the old capture; unrelated workspaces never own it.
    let (mut foreign, _, _, _) = fixture(false);
    assert_eq!(
        validate(&mut foreign, &d["capture"], "/out")["refusal"],
        "StaleCapture"
    );
    ws.cursor_first().expect("move source cursor");
    ws.select_all().expect("restore marks changes revision");
    assert_eq!(
        validate(&mut ws, &d["capture"], "/out")["refusal"],
        "StaleCapture"
    );
}

#[test]
fn transfer_validation_many_items_always_need_an_existing_directory() {
    let (mut ws, _, _, _) = fixture(false);
    // Mounting a real fake with two files keeps the chosen set inside Rust.
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .dir("/out")
            .file("/src/a", 11)
            .file("/src/b", 23)
            .build(),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let mut many = Workspace::new(mounts, path("/src"), path("/out")).expect("many workspace");
    while !many
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file")
        .session()
        .is_complete()
    {
        std::thread::yield_now();
    }
    many.select_all().expect("choose all");
    let source = vfs.inspect(&path("/src")).expect("fixture entries");
    let d = draft(&mut many);
    assert_eq!(d["count"], source.published.len() as u64);
    assert_eq!(
        d["total_bytes"],
        source
            .published
            .iter()
            .map(|e| e.metadata.size)
            .sum::<u64>()
    );
    let result = validate(&mut many, &d["capture"], "/out/missing");
    assert_eq!(result["interpretation"], "Directory");
    assert_eq!(result["refusal"], "MissingDirectory");
    assert_eq!(
        validate(&mut ws, &d["capture"], "/out")["refusal"],
        "StaleCapture"
    );
}

#[test]
fn transfer_validation_ownership_bounds_and_path_normalization() {
    let (mut ws, _, _, _) = fixture(false);
    let d = draft(&mut ws);
    assert_eq!(
        validate(&mut ws, &d["capture"], "/out/../out/./new")["resolved_destination"],
        "/out/new"
    );
    assert_eq!(
        validate(&mut ws, &d["capture"], "relative")["refusal"],
        "InvalidPath"
    );
    assert_eq!(
        validate(&mut ws, &d["capture"], &"x".repeat(1025))["refusal"],
        "InvalidPath"
    );
    let obsolete =
        ws.prepare_transfer_validation(d["capture"].as_u64().expect("id"), "/out/old".into());
    let busy = validate(&mut ws, &d["capture"], "/out/new");
    assert_eq!(
        busy["refusal"], "Busy",
        "retention alone does not bound in-flight probes"
    );
    let old = obsolete.perform();
    assert_eq!(
        serde_json::to_value(ws.finish_transfer_validation(old)).expect("old result")["refusal"],
        "StaleCapture"
    );
    assert_eq!(
        validate(&mut ws, &d["capture"], "/out/new")["refusal"],
        Value::Null
    );
    let replacement = draft(&mut ws);
    assert_ne!(d["capture"], replacement["capture"]);
    assert_eq!(
        validate(&mut ws, &d["capture"], "/out")["refusal"],
        "StaleCapture"
    );
    query(
        &mut ws,
        json!({"ReleaseTransfer":{"capture":replacement["capture"]}}),
    );
    assert_eq!(
        validate(&mut ws, &replacement["capture"], "/out")["refusal"],
        "StaleCapture"
    );
    assert_eq!(
        validate(&mut ws, &replacement["capture"], &"x".repeat(1025))["destination"],
        ""
    );
}

struct RenameOnlyProvider(Arc<FakeVfs>);
impl VfsProvider for RenameOnlyProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            list: true,
            metadata: true,
            rename: true,
            ..Capabilities::default()
        }
    }
    fn list(&self, p: &VPath, options: ListOptions) -> Result<ListingStream, VfsError> {
        self.0.list(p, options)
    }
    fn metadata(&self, p: &VPath) -> Result<Metadata, VfsError> {
        self.0.metadata(p)
    }
    fn rename(
        &self,
        a: &VPath,
        b: &VPath,
        options: quickthorn_vfs::RenameOptions,
    ) -> Result<(), VfsError> {
        self.0.rename(a, b, options)
    }
}

struct SharedNamespaceProvider {
    inner: Arc<FakeVfs>,
    namespace: Option<&'static str>,
}

#[test]
fn ux_d5_shared_folder_proof_does_not_cover_a_nested_source_mount() {
    let provider = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file("/src/a", 3)
            .file("/src/b", 5)
            .dir("/out")
            .build(),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), provider);
    mounts.mount(
        path("/src/a"),
        Arc::new(RenameOnlyProvider(Arc::new(
            FakeVfs::builder().dir("/").build(),
        ))),
    );
    let mut ws = Workspace::new(mounts, path("/src"), path("/out")).expect("workspace");
    while !ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file")
        .session()
        .is_complete()
    {
        std::thread::yield_now();
    }
    ws.select_all().expect("choose both");
    let d = draft(&mut ws);
    assert_eq!(d["count"], 2);
    assert_eq!(
        validate(&mut ws, &d["capture"], "/out")["refusal"],
        "UnsupportedSource"
    );
}
impl VfsProvider for SharedNamespaceProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }
    fn stable_undo_identity(&self) -> Option<String> {
        self.namespace.map(str::to_owned)
    }
    fn list(&self, p: &VPath, options: ListOptions) -> Result<ListingStream, VfsError> {
        self.inner.list(p, options)
    }
    fn metadata(&self, p: &VPath) -> Result<Metadata, VfsError> {
        self.inner.metadata(p)
    }
}

#[test]
fn transfer_validation_distinct_provider_handles_do_not_prove_disjoint_storage() {
    for (source_namespace, target_namespace, expected) in [
        (None, None, "IdentityUnavailable"),
        (
            Some("fake:source"),
            Some("fake:target"),
            "IdentityUnavailable",
        ),
        (Some("fake:shared"), Some("fake:shared"), "Descendant"),
    ] {
        let inner = Arc::new(
            FakeVfs::builder()
                .dir("/src")
                .dir("/src/tree")
                .dir("/out")
                .build(),
        );
        let mut mounts = MountTable::new();
        mounts.mount(
            path("/left"),
            Arc::new(SharedNamespaceProvider {
                inner: inner.clone(),
                namespace: source_namespace,
            }),
        );
        mounts.mount(
            path("/right"),
            Arc::new(SharedNamespaceProvider {
                inner,
                namespace: target_namespace,
            }),
        );
        let mut ws = Workspace::new(mounts, path("/left/src"), path("/right/out"))
            .expect("shared alias workspace");
        while !ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file")
            .session()
            .is_complete()
        {
            std::thread::yield_now();
        }
        ws.select_all().expect("choose directory");
        let d = draft(&mut ws);
        assert_eq!(
            validate(&mut ws, &d["capture"], "/right/src/tree")["refusal"],
            expected,
            "separate handles can expose the very same directory tree"
        );
    }
}

#[test]
fn transfer_validation_move_uses_real_rename_capabilities_and_cross_provider_fallback_rules() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .dir("/src/tree")
            .file("/src/tree/leaf", 7)
            .dir("/out")
            .build(),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(RenameOnlyProvider(vfs.clone())));
    let mut ws = Workspace::new(mounts, path("/src"), path("/out")).expect("rename-only workspace");
    while !ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file")
        .session()
        .is_complete()
    {
        std::thread::yield_now();
    }
    ws.select_all().expect("choose directory");
    let d =
        query(&mut ws, json!({"PrepareTransfer":{"operation":"Move"}}))["TransferDraft"].clone();
    let proposed = validate(&mut ws, &d["capture"], "/out");
    // This is an actual supported Engine move, not an imagined flag combination.
    let queue = tempfile::tempdir().expect("queue");
    let engine = quickthorn_ops::Engine::open_with_provider_identity(
        ws.vfs_provider(),
        quickthorn_ops::ProviderIdentity::new("fake:rename-only"),
        quickthorn_ops::Journal::open(queue.path().join("queue.jsonl")).expect("journal"),
        ws.job_event_sink(),
    )
    .expect("engine");
    let job = engine
        .submit(quickthorn_ops::JobSpec::new(
            quickthorn_ops::JobRequest::Move {
                sources: vec![path("/src/tree")],
                destination: path("/out"),
            },
            quickthorn_api::ConflictPolicy::Fail,
        ))
        .expect("move");
    assert_eq!(engine.wait(job), Some(quickthorn_api::JobState::Completed));
    assert!(vfs.metadata(&path("/out/tree/leaf")).is_ok());
    assert!(vfs.metadata(&path("/src/tree")).is_err());
    assert_eq!(
        proposed["refusal"],
        Value::Null,
        "preflight must accept the move the real engine can complete"
    );

    let mut mounts = MountTable::new();
    mounts.mount(
        path("/src"),
        Arc::new(RenameOnlyProvider(Arc::new(
            FakeVfs::builder().file("/a", 3).build(),
        ))),
    );
    mounts.mount(path("/out"), Arc::new(FakeVfs::builder().dir("/").build()));
    let mut ws =
        Workspace::new(mounts, path("/src"), path("/out")).expect("cross-provider workspace");
    while !ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file")
        .session()
        .is_complete()
    {
        std::thread::yield_now();
    }
    ws.select_all().expect("source");
    let d =
        query(&mut ws, json!({"PrepareTransfer":{"operation":"Move"}}))["TransferDraft"].clone();
    assert_eq!(
        validate(&mut ws, &d["capture"], "/out")["refusal"],
        "UnsupportedSource",
        "cross-provider move needs copy/delete fallback"
    );
}

struct CountingProvider {
    inner: FakeVfs,
    metadata_calls: AtomicUsize,
    projection_calls: AtomicUsize,
    alias: bool,
}
impl VfsProvider for CountingProvider {
    fn project_os_path(&self, _: &VPath) -> Result<std::path::PathBuf, VfsError> {
        self.projection_calls.fetch_add(1, Ordering::Relaxed);
        Err(VfsError::Unsupported {
            op: "project_os_path",
        })
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }
    fn list(&self, p: &VPath, options: ListOptions) -> Result<ListingStream, VfsError> {
        self.inner.list(p, options)
    }
    fn metadata(&self, p: &VPath) -> Result<Metadata, VfsError> {
        self.metadata_calls.fetch_add(1, Ordering::Relaxed);
        let mut m = self.inner.metadata(p)?;
        if self.alias && p == &path("/out/alias") {
            m.file_type = FileType::Symlink { target: None };
        }
        if self.alias && p == &path("/out/known") {
            m.file_type = FileType::Symlink {
                target: Some(quickthorn_vfs::TargetKind::Dir),
            };
        }
        Ok(m)
    }
}

#[test]
fn transfer_validation_provider_work_does_not_grow_with_large_chosen_set() {
    let mut builder = FakeVfs::builder().dir("/src").dir("/out");
    for i in 0..2000 {
        builder = builder.file(&format!("/src/item{i}"), i);
    }
    let provider = Arc::new(CountingProvider {
        inner: builder.build(),
        metadata_calls: AtomicUsize::new(0),
        projection_calls: AtomicUsize::new(0),
        alias: false,
    });
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), provider.clone());
    let mut ws = Workspace::new(mounts, path("/src"), path("/out")).expect("large workspace");
    while !ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file")
        .session()
        .is_complete()
    {
        std::thread::yield_now();
    }
    ws.select_all().expect("large chosen set");
    let d = draft(&mut ws);
    provider.metadata_calls.store(0, Ordering::Relaxed);
    provider.projection_calls.store(0, Ordering::Relaxed);
    for _ in 0..3 {
        assert_eq!(
            validate(&mut ws, &d["capture"], "/out")["refusal"],
            Value::Null
        );
    }
    let calls = provider.metadata_calls.load(Ordering::Relaxed);
    assert!(calls <= 30, "three shallow preflights must use bounded shared-folder evidence, got {calls} metadata calls");
    let projections = provider.projection_calls.load(Ordering::Relaxed);
    assert!(
        projections <= 30,
        "UX D5: shared-folder projections must not scale with 2000 sources, got {projections}"
    );
}

#[test]
fn transfer_validation_unknown_symlink_and_alias_ancestors_are_refused() {
    let provider = Arc::new(CountingProvider {
        inner: FakeVfs::builder()
            .dir("/src")
            .file("/src/a", 3)
            .dir("/out")
            .dir("/out/alias")
            .dir("/out/alias/nested")
            .dir("/out/known")
            .build(),
        metadata_calls: AtomicUsize::new(0),
        projection_calls: AtomicUsize::new(0),
        alias: true,
    });
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), provider);
    let mut ws = Workspace::new(mounts, path("/src"), path("/out")).expect("alias workspace");
    while !ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file")
        .session()
        .is_complete()
    {
        std::thread::yield_now();
    }
    ws.select_all().expect("choose source");
    let d = draft(&mut ws);
    assert_eq!(
        validate(&mut ws, &d["capture"], "/out/alias")["refusal"],
        "UnsupportedDirectoryAlias"
    );
    assert_eq!(
        validate(&mut ws, &d["capture"], "/out/alias/nested")["refusal"],
        "UnsupportedDirectoryAlias"
    );
    let known = validate(&mut ws, &d["capture"], "/out/known");
    assert_eq!(known["interpretation"], "Directory");
    assert_eq!(known["refusal"], "UnsupportedDirectoryAlias");
}

#[test]
fn transfer_validation_nested_mount_rerouting_invalidates_capture_and_inflight_result() {
    let (mut ws, _, _, _) = fixture(false);
    let d = draft(&mut ws);
    let nested = Arc::new(FakeVfs::builder().dir("/").build());
    ws.mounted_provider().mount(path("/src/a"), nested.clone());
    assert_eq!(
        validate(&mut ws, &d["capture"], "/out")["refusal"],
        "StaleCapture"
    );

    let (mut ws, _, _, _) = fixture(false);
    let d = draft(&mut ws);
    let prepared =
        ws.prepare_transfer_validation(d["capture"].as_u64().expect("capture id"), "/out".into());
    let outcome = prepared.perform();
    ws.mounted_provider().mount(path("/src/a"), nested);
    assert_eq!(
        serde_json::to_value(ws.finish_transfer_validation(outcome)).expect("result")["refusal"],
        "StaleCapture"
    );
}

struct InsensitiveProvider(FakeVfs);
impl VfsProvider for InsensitiveProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.0.capabilities()
        }
    }
    fn list(&self, p: &VPath, options: ListOptions) -> Result<ListingStream, VfsError> {
        self.0
            .list(&path(&p.display().to_ascii_lowercase()), options)
    }
    fn metadata(&self, p: &VPath) -> Result<Metadata, VfsError> {
        self.0.metadata(&path(&p.display().to_ascii_lowercase()))
    }
    fn case_insensitive_names(&self, _: &VPath) -> bool {
        true
    }
}

#[test]
fn transfer_validation_case_aliases_obey_the_selected_provider() {
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(InsensitiveProvider(
            FakeVfs::builder()
                .dir("/src")
                .dir("/src/tree")
                .dir("/out")
                .build(),
        )),
    );
    let mut ws = Workspace::new(mounts, path("/src"), path("/out")).expect("insensitive workspace");
    while !ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file")
        .session()
        .is_complete()
    {
        std::thread::yield_now();
    }
    ws.select_all().expect("choose directory");
    let d = draft(&mut ws);
    assert_eq!(
        validate(&mut ws, &d["capture"], "/SRC/TREE/new")["refusal"],
        "Descendant"
    );
    assert_eq!(
        validate(&mut ws, &d["capture"], "/SRC")["refusal"],
        "SameSource"
    );
}

#[test]
fn transfer_validation_native_geometry_is_provider_owned() {
    let (mut ws, _, _, _) = fixture(false);
    let d = draft(&mut ws);
    assert_eq!(
        validate(&mut ws, &d["capture"], "/out/valid:leaf")["refusal"],
        Value::Null
    );
    if cfg!(windows) {
        ws.mounted_provider()
            .mount(path("/C"), Arc::new(FakeVfs::builder().dir("/out").build()));
        let windows = draft(&mut ws);
        assert_eq!(
            validate(&mut ws, &windows["capture"], "c:\\out\\folder\\..\\new")
                ["resolved_destination"],
            "/C/out/new"
        );
        assert_eq!(
            validate(&mut ws, &windows["capture"], "C:\\..\\escape")["refusal"],
            "InvalidPath"
        );
        assert_eq!(
            validate(&mut ws, &windows["capture"], "C:relative")["refusal"],
            "InvalidPath"
        );
        let missing = validate(&mut ws, &windows["capture"], "C:\\missing\\");
        assert_eq!(missing["interpretation"], "Directory");
        assert_eq!(missing["refusal"], "MissingDirectory");
    }

    let temp = tempfile::tempdir().expect("owned native fixture");
    std::fs::create_dir(temp.path().join("src")).expect("source dir");
    std::fs::create_dir(temp.path().join("out")).expect("target dir");
    std::fs::write(temp.path().join("src/a"), PAYLOAD).expect("source payload");
    // macOS reports a change to a folder a moment after it happened, also to a
    // watcher that started later, and that would make the draft stale.
    if cfg!(target_os = "macos") {
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(quickthorn_vfs::LocalProvider::new(temp.path().to_owned())),
    );
    let mut native = Workspace::new(mounts, path("/src"), path("/out")).expect("native workspace");
    while !native
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file")
        .session()
        .is_complete()
    {
        std::thread::yield_now();
    }
    native.select_all().expect("source");
    let d = draft(&mut native);
    assert_eq!(
        validate(&mut native, &d["capture"], "/out/new")["refusal"],
        Value::Null
    );
    assert_eq!(
        validate(&mut native, &d["capture"], "/src")["refusal"],
        "SameSource"
    );
    if cfg!(windows) {
        assert_eq!(
            validate(&mut native, &d["capture"], "/out/bad?leaf")["refusal"],
            "InvalidPath"
        );
    }
    assert!(
        !temp.path().join("out/new").exists(),
        "preflight must never publish a native target"
    );
}

/// Windows shows a share Quickthorn opened itself as `\\host\share`. Copy and Move
/// start with that text, so it must be read back as the same folder.
#[cfg(windows)]
#[test]
fn a_network_folder_is_accepted_as_it_is_shown() {
    let temp = tempfile::tempdir().expect("fixture");
    let (local, share) = (temp.path().join("local"), temp.path().join("share"));
    std::fs::create_dir(&local).expect("local");
    std::fs::create_dir_all(share.join("Movies")).expect("share");
    std::fs::write(local.join("a.txt"), PAYLOAD).expect("payload");
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(quickthorn_vfs::LocalProvider::new(local.clone())),
    );
    let mut ws = Workspace::new(mounts, path("/"), path("/")).expect("workspace");
    ws.register_remote(
        quickthorn_core::Location::smb_unc("nas.example", "Media").expect("location"),
        Arc::new(quickthorn_vfs::LocalProvider::new(share.clone())),
    )
    .expect("open share");
    let session_done = |ws: &Workspace| {
        let tab = ws.column(PaneSide::Left).active();
        tab.file().expect("file").session().is_complete()
    };
    while !session_done(&ws) {
        std::thread::yield_now();
    }
    ws.select_all().expect("choose source");
    let engine = Arc::new(quickthorn_ops::Engine::new(
        ws.vfs_provider(),
        ws.job_event_sink(),
    ));
    ws.attach_engine(engine.clone());

    let d =
        query(&mut ws, json!({"PrepareTransfer":{"operation":"Move"}}))["TransferDraft"].clone();
    for (shown, resolved) in [
        (r"\\nas.example\Media", "/remote/smb/nas.example/Media"),
        (r"\\NAS.example\Media\", "/remote/smb/nas.example/Media"),
        // Windows does not care about capital letters in a share name.
        (
            r"\\nas.example\mediA\Movies",
            "/remote/smb/nas.example/Media/Movies",
        ),
        (
            r"\\nas.example\Media\Movies\new.txt",
            "/remote/smb/nas.example/Media/Movies/new.txt",
        ),
    ] {
        let checked = validate(&mut ws, &d["capture"], shown);
        assert_eq!(checked["refusal"], Value::Null, "{shown}");
        assert_eq!(checked["resolved_destination"], resolved, "{shown}");
    }
    for refused in [
        r"\\nas.example",
        r"\\nas.example\",
        r"\\nas.example\Media\..\Other",
        r"\\?\C:\out",
        r"\\.\C:\out",
    ] {
        assert_eq!(
            validate(&mut ws, &d["capture"], refused)["refusal"],
            "InvalidPath",
            "{refused}"
        );
    }

    let token = d["capture"].as_u64().expect("capture");
    let prepared = ws
        .prepare_transfer_confirmation(token, r"\\nas.example\Media\Movies".into(), None)
        .expect("confirmation");
    let confirmed = ws
        .finish_transfer_confirmation(
            prepared.perform(),
            quickthorn_api::TransferInterpretation::Directory,
        )
        .expect("accepted");
    let job = confirmed.job.expect("one job");
    assert_eq!(engine.wait(job), Some(quickthorn_api::JobState::Completed));
    assert_eq!(
        std::fs::read(share.join(r"Movies\a.txt")).expect("moved"),
        PAYLOAD
    );
    assert!(!local.join("a.txt").exists(), "a move leaves no source");
}

#[test]
fn transfer_validation_raw_source_names_do_not_turn_into_lossy_decoys() {
    #[cfg(windows)]
    let raw = {
        use std::os::windows::ffi::OsStringExt;
        std::ffi::OsString::from_wide(&[b'a' as u16, 0xd800])
    };
    #[cfg(unix)]
    let raw = {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(vec![b'a', 0xff])
    };
    let display = raw.to_string_lossy().to_string();
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .dir("/out")
            .file_named("/src", raw.clone(), 5)
            .file_named("/src", display.clone(), 9)
            .build(),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let mut ws = Workspace::new(mounts, path("/src"), path("/out")).expect("raw workspace");
    while !ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file")
        .session()
        .is_complete()
    {
        std::thread::yield_now();
    }
    let entries = vfs
        .inspect(&path("/src"))
        .expect("raw source entries")
        .published;
    let raw_index = entries
        .iter()
        .position(|e| e.name.as_os_str() == raw.as_os_str())
        .expect("raw identity exists");
    // Both display names collide; stable listing order follows fixture order.
    let parent = u64::from(
        ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file")
            .query_window(0, 1)
            .has_parent_entry,
    );
    ws.cursor_to(raw_index as u64 + parent)
        .expect("choose raw source");
    let d = draft(&mut ws);
    assert_eq!(d["total_bytes"], entries[raw_index].metadata.size);
    assert_eq!(
        validate(&mut ws, &d["capture"], &format!("/src/{display}"))["refusal"],
        Value::Null,
        "a different entry with the same display string is not the captured source"
    );
}

/// Set `QUICKTHORN_TEST_SHARE` to a share, `\\server\share`. Only looks at it.
#[cfg(windows)]
#[test]
#[ignore = "needs a network share in QUICKTHORN_TEST_SHARE"]
fn a_real_share_is_a_destination_without_opening_it_first() {
    let share = std::env::var("QUICKTHORN_TEST_SHARE").expect("QUICKTHORN_TEST_SHARE");
    let temp = tempfile::tempdir().expect("fixture");
    std::fs::write(temp.path().join("a.txt"), PAYLOAD).expect("payload");
    let start = VPath::from_os_path(temp.path()).expect("path");
    let mut ws =
        Workspace::new(MountTable::platform_local(), start.clone(), start).expect("workspace");
    while !ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file")
        .session()
        .is_complete()
    {
        std::thread::yield_now();
    }
    ws.select_all().expect("choose source");
    let engine = quickthorn_ops::Engine::new(ws.vfs_provider(), ws.job_event_sink());
    ws.attach_engine(Arc::new(engine));
    let d =
        query(&mut ws, json!({"PrepareTransfer":{"operation":"Copy"}}))["TransferDraft"].clone();
    for typed in [share.clone(), format!("{}\\", share.to_lowercase())] {
        let checked = validate(&mut ws, &d["capture"], &typed);
        assert_eq!(checked["refusal"], Value::Null, "{checked}");
    }
    let missing = validate(
        &mut ws,
        &d["capture"],
        &format!("{share}-quickthorn-no-such-share"),
    );
    assert_eq!(missing["refusal"], "Unavailable");
}
