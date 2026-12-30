//! Dropped-folder Add through the serialized headless production boundary.
#![allow(clippy::expect_used, clippy::panic)]
use quickthorn_api::{Command, Query, QueryResult};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, FavoriteStore, PaneSide,
    Workspace,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{MountTable, VPath};
use serde_json::{json, Value};
use std::sync::Arc;

fn path(text: &str) -> VPath {
    VPath::parse(text).expect("fixture path")
}
fn fixture() -> (Workspace, Arc<FakeVfs>, tempfile::TempDir, FavoriteStore) {
    let provider = Arc::new(
        FakeVfs::builder()
            .dir("/left")
            .dir("/left/folder")
            .file("/left/file", 7)
            .dir("/right")
            .build()
            .with_kind(quickthorn_vfs::ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(path("/"), provider.clone());
    let mut ws = Workspace::new(mounts, path("/left"), path("/right")).expect("workspace");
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
    let directory = tempfile::tempdir().expect("store dir");
    let store = FavoriteStore::at(directory.path().join("hotlist.toml"));
    ws.attach_hotlist_store(store.clone()).expect("store");
    (ws, provider, directory, store)
}
fn query(ws: Option<&mut Workspace>, value: Value) -> Result<Value, quickthorn_api::ApiError> {
    let q: Query = serde_json::from_value(value).expect("production query decodes");
    handle_query(
        ws,
        &build_registry().expect("registry"),
        &default_keymap().expect("keymap"),
        q,
    )
    .map(|r| serde_json::to_value(r).expect("result"))
}
fn command(
    ws: &mut Workspace,
    id: &str,
    args: Value,
) -> Result<Option<QueryResult>, quickthorn_api::ApiError> {
    handle_command(
        ws,
        &build_registry().expect("registry"),
        Command::Execute {
            binding_chord: None,
            id: id.into(),
            args,
        },
    )
}
fn source(ws: &Workspace, name: &str) -> Value {
    source_at(ws, PaneSide::Left, name)
}
fn source_at(ws: &Workspace, side: PaneSide, name: &str) -> Value {
    let tab = ws.column(side).active();
    let window = tab.file().expect("file").query_window(0, 10);
    let index = window
        .rows
        .iter()
        .position(|r| r.name == name)
        .expect("row");
    json!({"kind":"pane","source":{"pane":side,"tab":tab.id(),"source_id":window.source_id,"generation":window.generation,"fallback_index":index}})
}
fn prepare(ws: &mut Workspace, source: Value) -> Result<Value, quickthorn_api::ApiError> {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
    let intent = format!(
        "test-drop-{}",
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    query(
        Some(ws),
        json!({"PrepareDroppedFavorite":{"source":source,"intent":intent}}),
    )
    .map(|r| r["DroppedFavoriteDraft"].clone())
}

#[test]
fn dropped_listed_folder_saves_through_ordinary_add_and_undo_without_metadata() {
    let (mut ws, provider, _directory, store) = fixture();
    let before = store.load().expect("baseline").revision();
    provider.schedule(FaultRule::delay(
        OpKind::Metadata,
        std::time::Duration::ZERO,
    ));
    let input = source(&ws, "folder");
    let draft = prepare(&mut ws, input.clone()).expect("listed folder draft");
    assert_eq!(draft["name"], "folder");
    assert!(draft["target"].is_object());
    assert!(draft["saved_id"].is_null());
    assert_eq!(
        store.load().expect("offer does not save").revision(),
        before
    );
    let saved_result = command(
        &mut ws,
        "hotlist.add",
        json!({"dropped_folder":draft["token"]}),
    )
    .expect("ordinary Add");
    let snapshot = store.load().expect("persisted");
    assert_eq!(snapshot.entries().len(), 1);
    assert_eq!(snapshot.entries()[0].name, "folder");
    let Some(QueryResult::FavoriteMutation(result)) = saved_result else {
        panic!("save feedback");
    };
    assert!(result.undo_token.is_some());
    let duplicate = prepare(&mut ws, input).expect("existing target");
    assert_eq!(duplicate["saved_id"], snapshot.entries()[0].id);
    command(
        &mut ws,
        "hotlist.add",
        json!({"dropped_folder":duplicate["token"]}),
    )
    .expect("duplicate reveal");
    assert_eq!(
        store.load().expect("no duplicate").revision(),
        snapshot.revision()
    );
    command(&mut ws,"hotlist.undo",json!({"expected_revision":snapshot.revision(),"mutation":{"kind":"undo","token":result.undo_token.expect("token")}})).expect("ordinary Undo");
    assert!(store.load().expect("undone").entries().is_empty());
    assert!(provider.fault_reports().iter().all(|r| r.calls_seen == 0));
}

#[test]
fn dropped_files_multiple_stale_and_cancelled_drafts_never_write() {
    let (mut ws, _provider, _directory, store) = fixture();
    let before = store.load().expect("baseline").revision();
    let input = source(&ws, "file");
    assert!(prepare(&mut ws, input).is_err());
    ws.select_all().expect("multiple");
    let input = source(&ws, "folder");
    assert!(prepare(&mut ws, input).is_err());
    ws.clear_selection().expect("clear");
    let mut stale = source(&ws, "folder");
    stale["source"]["generation"] = json!(u64::MAX);
    assert!(prepare(&mut ws, stale).is_err());
    let input = source(&ws, "folder");
    let draft = prepare(&mut ws, input).expect("draft");
    query(
        Some(&mut ws),
        json!({"ReleaseDroppedFavorite":{"token":draft["token"]}}),
    )
    .expect("cancel");
    assert!(command(
        &mut ws,
        "hotlist.add",
        json!({"dropped_folder":draft["token"]})
    )
    .is_err());
    assert_eq!(store.load().expect("unchanged").revision(), before);
}

#[test]
fn dropped_folder_query_without_workspace_is_typed() {
    assert_eq!(query(None,json!({"PrepareDroppedFavorite":{"source":{"kind":"external","paths":[]},"intent":"none"}})).expect_err("workspace required").kind,quickthorn_api::ApiErrorKind::NoWorkspace);
}

struct NativeProvider {
    inner: FakeVfs,
    reads: std::sync::atomic::AtomicUsize,
    block: std::sync::Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
}
impl quickthorn_vfs::VfsProvider for NativeProvider {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        quickthorn_vfs::Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }
    fn kind(&self) -> quickthorn_vfs::ProviderKind {
        quickthorn_vfs::ProviderKind::Local
    }
    fn list(
        &self,
        p: &VPath,
        o: quickthorn_vfs::ListOptions,
    ) -> Result<quickthorn_vfs::ListingStream, quickthorn_vfs::VfsError> {
        self.inner.list(p, o)
    }
    fn metadata(&self, p: &VPath) -> Result<quickthorn_vfs::Metadata, quickthorn_vfs::VfsError> {
        self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let block = self.block.lock().expect("block").take();
        if let Some((entered, release)) = block {
            entered.send(()).expect("entered");
            release
                .recv_timeout(std::time::Duration::from_secs(15))
                .expect("released");
        }
        self.inner.metadata(p)
    }
    fn project_os_path(&self, p: &VPath) -> Result<std::path::PathBuf, quickthorn_vfs::VfsError> {
        #[cfg(windows)]
        {
            let mut parts = p.segments().iter();
            let mut result =
                std::path::PathBuf::from(format!("{}:\\", parts.next().expect("drive").display()));
            for part in parts {
                result.push(part.as_os_str());
            }
            Ok(result)
        }
        #[cfg(not(windows))]
        {
            Ok(p.display().into())
        }
    }
}
fn native_fixture() -> (
    Workspace,
    Arc<NativeProvider>,
    tempfile::TempDir,
    FavoriteStore,
) {
    let native = if cfg!(windows) { "C:\\drop" } else { "/drop" };
    let base = VPath::from_os_path(std::path::Path::new(native)).expect("native path");
    let folder = format!("{}/folder", base.display());
    let file = format!("{}/file", base.display());
    let provider = Arc::new(NativeProvider {
        inner: FakeVfs::builder()
            .dir(&base.display())
            .dir(&folder)
            .file(&file, 4)
            .build(),
        reads: std::sync::atomic::AtomicUsize::new(0),
        block: Default::default(),
    });
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), provider.clone());
    let mut ws = Workspace::new(mounts, base.clone(), base).expect("workspace");
    for side in [PaneSide::Left, PaneSide::Right] {
        while !ws
            .column(side)
            .active()
            .file()
            .expect("file")
            .session()
            .is_complete()
        {
            std::thread::yield_now();
        }
    }
    let directory = tempfile::tempdir().expect("store");
    let store = FavoriteStore::at(directory.path().join("hotlist.toml"));
    ws.attach_hotlist_store(store.clone()).expect("attach");
    provider.reads.store(0, std::sync::atomic::Ordering::SeqCst);
    (ws, provider, directory, store)
}
fn native(name: &str) -> String {
    if cfg!(windows) {
        format!("C:\\drop\\{name}")
    } else {
        format!("/drop/{name}")
    }
}
#[test]
fn dropped_external_folder_inspects_once_before_save_and_refusals_preserve_revision() {
    let (mut ws, provider, _directory, store) = native_fixture();
    let before = store.load().expect("baseline").revision();
    let draft = prepare(
        &mut ws,
        json!({"kind":"external","paths":[native("folder")]}),
    )
    .expect("external offer");
    assert_eq!(provider.reads.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(store.load().expect("offer only").revision(), before);
    command(
        &mut ws,
        "hotlist.add",
        json!({"dropped_folder":draft["token"]}),
    )
    .expect("save");
    assert_eq!(provider.reads.load(std::sync::atomic::Ordering::SeqCst), 1);
    let saved = store.load().expect("saved");
    assert_eq!(saved.entries().len(), 1);
    for paths in [
        vec![native("file")],
        vec![native("missing")],
        vec![native("folder"), native("file")],
    ] {
        assert!(prepare(&mut ws, json!({"kind":"external","paths":paths})).is_err());
        assert_eq!(
            store.load().expect("unchanged").revision(),
            saved.revision()
        );
    }
    assert_eq!(provider.reads.load(std::sync::atomic::Ordering::SeqCst), 3);
    let next = prepare(
        &mut ws,
        json!({"kind":"external","paths":[native("folder")]}),
    )
    .expect("failed classification releases its pending offer");
    query(
        Some(&mut ws),
        json!({"ReleaseDroppedFavorite":{"token":next["token"]}}),
    )
    .expect("cancel next valid offer");
}

#[test]
fn cancelled_external_inspection_keeps_workspace_usable_and_bounds_provider_work() {
    let (mut ws, provider, _directory, store) = native_fixture();
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    *provider.block.lock().expect("barrier") = Some((entered_tx, release_rx));
    let prepared = ws
        .prepare_dropped_favorite(
            quickthorn_api::RecordedTransferSource::External {
                paths: vec![native("folder")],
            },
            "blocking".into(),
        )
        .expect("inspection");
    let token = prepared.token();
    let workspace = Arc::new(std::sync::Mutex::new(ws));
    let worker = std::thread::spawn(move || prepared.perform());
    entered_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("metadata entered off-lock");
    let (busy, revision) = {
        let mut ws = workspace.lock().expect("workspace remains usable");
        ws.release_dropped_favorite(token);
        (
            ws.prepare_dropped_favorite(
                quickthorn_api::RecordedTransferSource::External {
                    paths: vec![native("folder")],
                },
                "blocked-second".into(),
            )
            .err(),
            store.load().expect("no save").revision(),
        )
    };
    release_tx.send(()).expect("unblock");
    let outcome = worker.join().expect("inspection done");
    let mut ws = workspace.lock().expect("finish");
    assert!(
        ws.finish_dropped_favorite(outcome).is_err(),
        "cancelled reply cannot offer"
    );
    assert!(
        matches!(busy, Some(quickthorn_core::CoreError::TransferCaptureBusy)),
        "a cancelled blocked syscall still owns its read permit"
    );
    assert_eq!(provider.reads.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(store.load().expect("unchanged").revision(), revision);
    let next = prepare(
        &mut ws,
        json!({"kind":"external","paths":[native("folder")]}),
    )
    .expect("next inspection after release");
    ws.release_dropped_favorite(token);
    command(
        &mut ws,
        "hotlist.add",
        json!({"dropped_folder":next["token"]}),
    )
    .expect("old cancellation cannot consume newer owner");
}

#[test]
fn dropped_retained_folder_borrows_listed_facts_without_stealing_transfer() {
    let (mut ws, provider, _directory, _store) = fixture();
    let input = source(&ws, "folder");
    provider.schedule(FaultRule::delay(
        OpKind::Metadata,
        std::time::Duration::ZERO,
    ));
    let recorded = query(
        Some(&mut ws),
        json!({"PrepareRecordedTransfer":{"source":input,"operation":"Copy","destination":""}}),
    )
    .expect("native start");
    let token = recorded["TransferDraft"]["capture"].clone();
    let offer =
        prepare(&mut ws, json!({"kind":"retained","capture":token})).expect("listed native folder");
    query(
        Some(&mut ws),
        json!({"ReleaseDroppedFavorite":{"token":offer["token"]}}),
    )
    .expect("cancel offer");
    query(Some(&mut ws),json!({"PrepareRecordedTransfer":{"source":{"kind":"retained","capture":token},"operation":"Move","destination":"/right/"}})).expect("transfer retained untouched");
    assert_eq!(
        prepare(&mut ws, json!({"kind":"retained","capture":token}))
            .expect_err("prepared transfer cannot be stolen")
            .kind,
        quickthorn_api::ApiErrorKind::TransferCaptureBusy
    );
    assert!(provider.fault_reports().iter().all(|r| r.calls_seen == 0));
}

#[test]
fn failed_favorite_persistence_retains_inspected_draft_for_retry() {
    let (mut ws, provider, directory, _store) = native_fixture();
    let blocked = directory.path().join("blocked");
    let store = FavoriteStore::at(blocked.join("hotlist.toml"));
    ws.attach_hotlist_store(store.clone())
        .expect("missing store");
    // Unix refuses to look inside a file, so the file comes after the attach.
    std::fs::write(&blocked, b"file").expect("blocked parent");
    let draft = prepare(
        &mut ws,
        json!({"kind":"external","paths":[native("folder")]}),
    )
    .expect("offer");
    let args = json!({"dropped_folder":draft["token"]});
    let write = ws
        .prepare_favorite_command(&build_registry().expect("registry"), "hotlist.add", &args)
        .expect("prepare Save")
        .expect("write");
    assert!(
        ws.finish_favorite_write(write.perform()).is_err(),
        "failed IO is not saved feedback"
    );
    std::fs::remove_file(&blocked).expect("repair");
    std::fs::create_dir(&blocked).expect("directory");
    ws.hotlist_refresh().expect("clear diagnostic");
    command(&mut ws, "hotlist.add", args).expect("retry authoritative draft");
    assert_eq!(store.load().expect("saved").entries().len(), 1);
    assert_eq!(
        provider.reads.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "retry does not inspect again"
    );
}

#[test]
fn unsaved_remote_drop_uses_shared_save_connection_and_checks_endpoint_identity() {
    use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_PASS, FIXTURE_USER};
    let server =
        FixtureServer::start(&[("base", FixtureNode::Dir(&[("deep", FixtureNode::Dir(&[]))]))]);
    let (mut ws, _provider, directory, store) = fixture();
    let connections =
        quickthorn_core::ConnectionStore::at(directory.path().join("connections.toml"));
    ws.set_connection_store(connections.clone());
    let location = ws
        .connect_sftp(quickthorn_vfs::SftpConnectOptions {
            host: server.addr().ip().to_string(),
            port: server.addr().port(),
            username: FIXTURE_USER.into(),
            auth: quickthorn_vfs::SftpAuth::Password(FIXTURE_PASS.into()),
            remote_root: "/base".into(),
            insecure_accept_any_host_key: true,
            accept_new_host_key: false,
            known_hosts_path: None,
        })
        .expect("live unsaved remote");
    ws.open_location(&location, PaneSide::Right)
        .expect("remote pane");
    while !ws
        .column(PaneSide::Right)
        .active()
        .file()
        .expect("remote")
        .session()
        .is_complete()
    {
        std::thread::yield_now();
    }
    let input = source_at(&ws, PaneSide::Right, "deep");
    let draft = prepare(&mut ws, input.clone()).expect("remote offer");
    let before = store.load().expect("before Save").revision();
    assert!(draft["target"].is_null());
    assert_eq!(draft["connection"]["relative_path"], "deep");
    assert!(
        command(
            &mut ws,
            "hotlist.add",
            json!({"dropped_folder":draft["token"]})
        )
        .is_err(),
        "save connection first"
    );
    let remote = &draft["connection"];
    for (attempt, nickname, root) in [
        (901, "Different root", "/elsewhere"),
        (902, "Dropped remote", "/base"),
    ] {
        command(&mut ws,"connections.attempt.begin",json!({"attempt":attempt,"action":"save_only","kind":"sftp","host":remote["host"],"port":remote["port"],"username":remote["username"],"remote_root":root,
            "save":{"nickname":nickname,"host":remote["host"],"port":remote["port"],"username":remote["username"],"remote_root":root}})).expect("existing shared Save connection");
    }
    let wrong = ws
        .saved_shortcut_id("Different root")
        .expect("different saved identity");
    let error = command(
        &mut ws,
        "hotlist.add",
        json!({"dropped_folder":draft["token"],"saved_connection_id":wrong}),
    )
    .expect_err("do not retarget the drop");
    assert!(
        matches!(error.kind,quickthorn_api::ApiErrorKind::FavoriteValidation { ref field } if field=="saved_connection_id")
    );
    assert_eq!(
        store.load().expect("wrong connection refused").revision(),
        before
    );
    let id = ws.saved_shortcut_id("Dropped remote").expect("saved id");
    command(
        &mut ws,
        "hotlist.add",
        json!({"dropped_folder":draft["token"],"saved_connection_id":id}),
    )
    .expect("ordinary Add after separate save");
    assert_eq!(
        *store.load().expect("durable remote").entries()[0]
            .folder_target()
            .expect("folder"),
        quickthorn_api::FavoriteTarget::SavedConnection {
            connection_id: id,
            relative_path: "deep".into()
        }
    );
    let duplicate = prepare(&mut ws, input).expect("existing remote");
    assert!(duplicate["saved_id"].is_string());
    assert_eq!(connections.list().expect("only explicit saves").len(), 2);
}

#[test]
fn unsupported_route_conflicting_add_inputs_and_revision_conflict_preserve_store() {
    let (mut ws, _provider, _directory, store) = fixture();
    let input = source(&ws, "folder");
    let draft = prepare(&mut ws, input).expect("offer");
    let before = store.load().expect("baseline").revision();
    for extra in [
        json!({"record":{"id":"","name":"Injected","target":draft["target"],"group_id":null,"alias":null,"quick_key":null}}),
        json!({"source":ws.capture_folder_pane(PaneSide::Left)}),
        json!({"folder_context":1}),
    ] {
        let mut args = extra;
        args["dropped_folder"] = draft["token"].clone();
        assert!(command(&mut ws, "hotlist.add", args).is_err());
        assert_eq!(store.load().expect("unchanged").revision(), before);
    }
    command(&mut ws, "hotlist.add", Value::Null).expect("separate ordinary Add");
    let changed = store.load().expect("changed").revision();
    assert_eq!(
        command(
            &mut ws,
            "hotlist.add",
            json!({"dropped_folder":draft["token"]})
        )
        .expect_err("captured editor revision")
        .kind,
        quickthorn_api::ApiErrorKind::FavoriteConflict
    );
    assert_eq!(
        store.load().expect("conflict leaves store").revision(),
        changed
    );
    command(
        &mut ws,
        "hotlist.add",
        json!({"dropped_folder":draft["token"],"expected_revision":changed}),
    )
    .expect("explicit retry on known revision");
    let archive = Arc::new(
        FakeVfs::builder()
            .dir("/archive")
            .dir("/archive/deep")
            .build()
            .with_kind(quickthorn_vfs::ProviderKind::Archive),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), archive);
    let mut unsupported =
        Workspace::new(mounts, path("/archive"), path("/archive")).expect("archive workspace");
    while !unsupported
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("archive")
        .session()
        .is_complete()
    {
        std::thread::yield_now();
    }
    let input = source(&unsupported, "deep");
    assert!(matches!(
        prepare(&mut unsupported, input)
            .expect_err("archive route not durable")
            .kind,
        quickthorn_api::ApiErrorKind::FavoriteValidation { .. }
    ));
}

#[test]
fn caller_known_intent_cancels_offer_without_affecting_newer_owner() {
    let (mut ws, _provider, _directory, store) = fixture();
    let before = store.load().expect("baseline").revision();
    let input = source(&ws, "folder");
    let old = query(
        Some(&mut ws),
        json!({"PrepareDroppedFavorite":{"source":input,"intent":"drop-old"}}),
    )
    .expect("first offer");
    query(
        Some(&mut ws),
        json!({"CancelDroppedFavorite":{"intent":"drop-old"}}),
    )
    .expect("caller knows intent before metadata starts");
    assert!(command(
        &mut ws,
        "hotlist.add",
        json!({"dropped_folder":old["DroppedFavoriteDraft"]["token"]})
    )
    .is_err());
    assert_eq!(store.load().expect("cancelled").revision(), before);
    let input = source(&ws, "folder");
    let new = query(
        Some(&mut ws),
        json!({"PrepareDroppedFavorite":{"source":input,"intent":"drop-new"}}),
    )
    .expect("new offer");
    query(
        Some(&mut ws),
        json!({"CancelDroppedFavorite":{"intent":"drop-old"}}),
    )
    .expect("late cancel");
    command(
        &mut ws,
        "hotlist.add",
        json!({"dropped_folder":new["DroppedFavoriteDraft"]["token"]}),
    )
    .expect("new owner survives");
}
