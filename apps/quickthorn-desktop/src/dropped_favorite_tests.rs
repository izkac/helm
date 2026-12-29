//! Real bridge queries must release the workspace during external inspection.
use super::{ask, ask_async, dispatch};
use quickthorn_api::{Command, Query, QueryResult, RecordedTransferSource};
use quickthorn_vfs::{
    Capabilities, ListOptions, ListingStream, Metadata, MountTable, ProviderKind, VPath, VfsError,
    VfsProvider,
};
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    mpsc, Arc, Mutex,
};
use std::time::Duration;

struct BlockingNative {
    inner: quickthorn_testkit::FakeVfs,
    blocked: VPath,
    once: AtomicBool,
    reads: AtomicUsize,
    entered: mpsc::Sender<()>,
    release: Mutex<mpsc::Receiver<()>>,
}
impl VfsProvider for BlockingNative {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Local
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }
    fn list(&self, p: &VPath, o: ListOptions) -> Result<ListingStream, VfsError> {
        self.inner.list(p, o)
    }
    fn metadata(&self, p: &VPath) -> Result<Metadata, VfsError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        if p == &self.blocked && self.once.swap(false, Ordering::AcqRel) {
            self.entered.send(()).unwrap();
            self.release
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(15))
                .expect("provider released");
        }
        self.inner.metadata(p)
    }
    fn project_os_path(&self, p: &VPath) -> Result<std::path::PathBuf, VfsError> {
        #[cfg(windows)]
        {
            let mut parts = p.segments().iter();
            let mut result =
                std::path::PathBuf::from(format!("{}:\\", parts.next().unwrap().display()));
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

#[test]
fn dropped_favorite_sync_bridge_cancels_blocked_inspection_and_preserves_newer_offer() {
    blocked(false);
}
#[test]
fn dropped_favorite_async_ipc_cancels_blocked_inspection_and_preserves_newer_offer() {
    blocked(true);
}

fn blocked(asynchronous: bool) {
    let root = tempfile::tempdir().unwrap();
    let stores = tempfile::tempdir().unwrap();
    let state = Arc::new(crate::test_support::open_isolated(
        root.path(),
        stores.path(),
    ));
    let native = if cfg!(windows) { "C:\\drop" } else { "/drop" };
    let base = VPath::from_os_path(std::path::Path::new(native)).unwrap();
    let mut folder = base.clone();
    folder.push(quickthorn_vfs::VfsName::from("folder"));
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let provider = Arc::new(BlockingNative {
        inner: quickthorn_testkit::FakeVfs::builder()
            .dir(&base.display())
            .dir(&folder.display())
            .build(),
        blocked: folder,
        once: AtomicBool::new(false),
        reads: AtomicUsize::new(0),
        entered: entered_tx,
        release: Mutex::new(release_rx),
    });
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), provider.clone());
    let mut workspace = quickthorn_core::Workspace::new(mounts, base.clone(), base).unwrap();
    for side in [
        quickthorn_api::PaneSide::Left,
        quickthorn_api::PaneSide::Right,
    ] {
        while !workspace
            .column(side)
            .active()
            .file()
            .unwrap()
            .session()
            .is_complete()
        {
            std::thread::yield_now();
        }
    }
    let store = quickthorn_core::FavoriteStore::at(stores.path().join("dropped.toml"));
    workspace.attach_hotlist_store(store.clone()).unwrap();
    let tab = workspace.column(quickthorn_api::PaneSide::Left).active();
    let window = tab.file().unwrap().query_window(0, 10);
    let pane_source = quickthorn_api::FileSource {
        source_id: window.source_id,
        pane: quickthorn_api::PaneSide::Left,
        tab: tab.id(),
        generation: window.generation,
        fallback_index: Some(1),
    };
    state.with_workspace(|ws, _, _| *ws = workspace);
    provider.reads.store(0, Ordering::SeqCst);
    provider.once.store(true, Ordering::Release);
    let worker_state = state.clone();
    let external = std::path::Path::new(native)
        .join("folder")
        .to_str()
        .unwrap()
        .to_owned();
    let worker = std::thread::spawn(move || {
        let query:Query=serde_json::from_value(serde_json::json!({"PrepareDroppedFavorite":{"source":{"kind":"external","paths":[external]},"intent":"old-inspection"}})).unwrap();
        if asynchronous {
            tauri::async_runtime::block_on(ask_async(&worker_state, query))
        } else {
            ask(&worker_state, query)
        }
    });
    entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("bridge entered metadata");
    let query_state = state.clone();
    let (completed_tx, completed_rx) = mpsc::channel();
    let query_worker = std::thread::spawn(move || {
        let observation = ask(&query_state, Query::Workspace);
        let cancelled = ask(
            &query_state,
            serde_json::from_value(
                serde_json::json!({"CancelDroppedFavorite":{"intent":"old-inspection"}}),
            )
            .unwrap(),
        );
        let newer = ask(
            &query_state,
            Query::PrepareDroppedFavorite {
                source: RecordedTransferSource::Pane {
                    source: pane_source,
                },
                intent: "new-offer".into(),
            },
        );
        let stale_cancel = ask(
            &query_state,
            serde_json::from_value(
                serde_json::json!({"CancelDroppedFavorite":{"intent":"old-inspection"}}),
            )
            .unwrap(),
        );
        completed_tx
            .send((observation, cancelled, newer, stale_cancel))
            .unwrap();
    });
    let completed = completed_rx.recv_timeout(Duration::from_secs(5));
    release_tx.send(()).unwrap();
    query_worker.join().unwrap();
    let result = worker.join().unwrap();
    let (observation, cancelled, newer, stale_cancel) =
        completed.expect("query and cancellation finish before blocked metadata is released");
    assert!(matches!(observation, Ok(QueryResult::Workspace(_))));
    cancelled.unwrap();
    stale_cancel.unwrap();
    assert_eq!(
        result.expect_err("late inspection cannot offer").kind,
        quickthorn_api::ApiErrorKind::FolderTargetStale
    );
    let QueryResult::DroppedFavoriteDraft(draft) = newer.unwrap() else {
        panic!("newer offer");
    };
    assert_eq!(provider.reads.load(Ordering::SeqCst), 1);
    assert!(store.load().unwrap().entries().is_empty());
    dispatch(
        &state,
        Command::Execute {
            binding_chord: None,
            id: "hotlist.add".into(),
            args: serde_json::json!({"dropped_folder":draft.token}),
        },
    )
    .expect("ordinary off-lock Save");
    assert_eq!(store.load().unwrap().entries().len(), 1);
    assert_eq!(
        provider.reads.load(Ordering::SeqCst),
        1,
        "Save reuses inspected/listed authority"
    );
}
