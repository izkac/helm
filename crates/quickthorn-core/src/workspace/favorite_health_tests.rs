#![allow(clippy::expect_used)]
use super::*;
use crate::{ConnectionKind, ConnectionStore, FavoriteStore, SavedConnection};
use quickthorn_api::{FavoriteMutation, FavoriteTarget, HotlistGoArgs, PaneSide};
use quickthorn_platform::credentials::{
    sftp_account, CredentialStore, FakeCredentialStore, SFTP_SERVICE,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, ProviderKind, VPath, VfsError};
use std::time::{Duration, Instant};

fn remote_fixture(
    credentials_present: bool,
    failure: Option<VfsError>,
) -> (tempfile::TempDir, Workspace, FavoriteStore) {
    let dir = tempfile::tempdir().expect("directory");
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(
            FakeVfs::builder()
                .dir("/left")
                .dir("/right")
                .build()
                .with_kind(ProviderKind::Local),
        ),
    );
    let mut ws = Workspace::new(
        mounts,
        VPath::parse("/left").expect("path"),
        VPath::parse("/right").expect("path"),
    )
    .expect("workspace");
    let connections = ConnectionStore::at(dir.path().join("connections.toml"));
    let saved = connections
        .create(SavedConnection {
            id: String::new(),
            nickname: "Remote".into(),
            kind: ConnectionKind::Sftp,
            host: "fixture.invalid".into(),
            port: 22,
            username: "fixture".into(),
            remote_root: Some("/".into()),
            share: None,
            auto_reconnect: false,
            auth: Default::default(),
        })
        .expect("saved connection");
    ws.set_connection_store(connections);
    let credentials = Arc::new(FakeCredentialStore::new());
    if credentials_present {
        credentials
            .set(
                SFTP_SERVICE,
                &sftp_account("fixture", "fixture.invalid", 22),
                "fixture-only",
            )
            .expect("fake secret");
    }
    ws.set_credential_store(credentials);
    ws.set_sftp_connector(Arc::new(
        super::super::connection_attempts::StubSftpConnector::new(move |_| {
            if let Some(error) = &failure {
                Err(error.clone())
            } else {
                Ok(Box::new(
                    FakeVfs::builder()
                        .dir("/target")
                        .build()
                        .with_kind(ProviderKind::Sftp),
                ))
            }
        }),
    ));
    let store = FavoriteStore::at(dir.path().join("fav.toml"));
    store
        .mutate(
            None,
            FavoriteMutation::Add {
                record: FavoriteRecord::folder(
                    "remote",
                    "Remote",
                    FavoriteTarget::SavedConnection {
                        connection_id: saved.id,
                        relative_path: "target".into(),
                    },
                ),
            },
        )
        .expect("favorite");
    ws.attach_hotlist_store(store.clone()).expect("attach");
    ws.favorite_health_flush_handle()
        .expect("writer")
        .flush(Duration::from_secs(30))
        .expect("boot");
    ws.poll_favorite_health_cache();
    (dir, ws, store)
}

#[test]
fn saved_connection_actual_terminal_authentication_failure_is_recorded_but_credentials_prompt_is_not(
) {
    for credentials_present in [false, true] {
        let (_dir, mut ws, store) = remote_fixture(
            credentials_present,
            Some(VfsError::AuthenticationFailed {
                host: "fixture.invalid".into(),
                port: 22,
            }),
        );
        ws.begin_favorite_open(HotlistGoArgs {
            id: Some("remote".into()),
            intent: Some("remote-auth".into()),
            ..Default::default()
        })
        .expect("admit");
        assert!(ws
            .wait_folder_open("remote-auth", Duration::from_secs(5))
            .is_err());
        ws.favorite_health_flush_handle()
            .expect("writer")
            .flush(Duration::from_secs(30))
            .expect("drain");
        ws.poll_favorite_health_cache();
        let loaded = crate::favorite_state_store::FavoriteStateStore::for_favorites(&store)
            .load()
            .expect("state");
        if credentials_present {
            assert_eq!(
                loaded.favorite[0]
                    .health
                    .as_ref()
                    .expect("health")
                    .last_failure_cause,
                Some(quickthorn_api::FavoriteFailureCause::AuthenticationFailed)
            );
        } else {
            assert!(loaded.favorite.is_empty());
        }
    }
}

#[test]
fn successful_saved_connection_favorite_records_after_real_listing_completion() {
    let (_dir, mut ws, store) = remote_fixture(true, None);
    ws.begin_favorite_open(HotlistGoArgs {
        id: Some("remote".into()),
        intent: Some("remote-good".into()),
        ..Default::default()
    })
    .expect("admit");
    ws.wait_folder_open("remote-good", Duration::from_secs(5))
        .expect("opened");
    // The listing completes a moment before the recorder can see that it did.
    let until = Instant::now() + Duration::from_secs(5);
    let loaded = loop {
        ws.favorite_health_flush_handle()
            .expect("writer")
            .flush(Duration::from_secs(30))
            .expect("drain");
        let loaded = crate::favorite_state_store::FavoriteStateStore::for_favorites(&store)
            .load()
            .expect("state");
        if !loaded.favorite.is_empty() {
            break loaded;
        }
        assert!(Instant::now() < until, "the open was never recorded");
        std::thread::yield_now();
    };
    let file = ws.column(PaneSide::Left).active().file().expect("file");
    assert!(
        file.session().is_complete(),
        "recorded only once the listing completed"
    );
    assert!(loaded.favorite[0]
        .health
        .as_ref()
        .expect("health")
        .last_success
        .is_some());
    assert!(loaded.favorite[0].identity.is_none());
}

#[test]
fn workspace_remains_available_while_startup_and_real_health_writer_wait_on_os_lock() {
    let dir = tempfile::tempdir().expect("directory");
    let favorites = FavoriteStore::at(dir.path().join("fav.toml"));
    favorites
        .mutate(
            None,
            FavoriteMutation::Add {
                record: FavoriteRecord::folder(
                    "alpha",
                    "Alpha",
                    crate::favorite_local_target(&VPath::parse("/alpha").expect("path")),
                ),
            },
        )
        .expect("save");
    let runtime = Arc::new(crate::favorite_health_recorder::tests::GatedRuntime::new());
    let state = crate::favorite_state_store::FavoriteStateStore::for_favorites(&favorites)
        .with_runtime(runtime.clone());
    std::fs::write(state.path(), "invalid [").expect("corruption needs locked recovery");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(state.lock_path())
        .expect("OS lock file");
    lock.lock().expect("lock");
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(
            FakeVfs::builder()
                .dir("/left")
                .dir("/right")
                .dir("/alpha")
                .build()
                .with_kind(ProviderKind::Local),
        ),
    );
    let ws = Arc::new(std::sync::Mutex::new(
        Workspace::new(
            mounts,
            VPath::parse("/left").expect("left"),
            VPath::parse("/right").expect("right"),
        )
        .expect("workspace"),
    ));
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let attached = ws.clone();
    let loaded = state.clone();
    let store = favorites.clone();
    let attach = std::thread::spawn(move || {
        let mut ws = attached.lock().expect("workspace");
        ws.favorite_health.attach(loaded);
        ws.attach_hotlist_store(store).expect("metadata attach");
        // Before the message: the test tries this lock as soon as it arrives.
        drop(ws);
        tx.send(()).expect("attached");
    });
    runtime.wait();
    let completed = rx.recv_timeout(Duration::from_secs(30)).is_ok();
    let responsive = ws.try_lock().is_ok();
    lock.unlock().expect("unlock");
    runtime.release();
    attach.join().expect("attach exited");
    assert!(
        completed && responsive,
        "startup sidecar recovery must not hold Workspace"
    );
    let writer = ws
        .lock()
        .expect("workspace")
        .favorite_health_flush_handle()
        .expect("writer");
    assert!(
        matches!(
            writer.flush(Duration::from_secs(30)),
            Err(FavoriteStateDiagnostic::Invalid { .. })
        ),
        "recovery retains its separate nonfatal corruption diagnostic"
    );
    ws.lock().expect("workspace").poll_favorite_health_cache();
    runtime.rearm();
    lock.lock().expect("hold state lock");
    {
        let mut held = ws.lock().expect("workspace");
        held.begin_favorite_open(HotlistGoArgs {
            id: Some("alpha".into()),
            intent: Some("lock-responsive".into()),
            ..Default::default()
        })
        .expect("admit");
        held.wait_folder_open("lock-responsive", Duration::from_secs(5))
            .expect("actual opened activation");
    }
    runtime.wait();
    let mut held = ws.try_lock().expect("state writer must not own Workspace");
    held.navigate(PaneSide::Left, VPath::parse("/right").expect("right"))
        .expect("navigation while state writer is blocked");
    drop(held);
    lock.unlock().expect("unlock");
    runtime.release();
    writer.flush(Duration::from_secs(30)).expect("drain");
    assert_eq!(state.io_counts().publications(), 1);
    assert!(state.load().expect("fresh state").favorite[0]
        .health
        .as_ref()
        .expect("health")
        .last_success
        .is_some());
}

#[test]
fn replayed_retained_favorite_request_leaves_no_unused_health_admission() {
    let (_dir, mut ws, _store) = remote_fixture(true, None);
    let args = HotlistGoArgs {
        id: Some("remote".into()),
        intent: Some("retained-request".into()),
        context: Some(ws.capture_folder_context(None)),
        ..Default::default()
    };
    ws.begin_favorite_open(args.clone()).expect("admit");
    ws.wait_folder_open("retained-request", Duration::from_secs(5))
        .expect("opened");
    ws.begin_favorite_open(args).expect("same retained receipt");
    assert!(
        ws.favorite_health.admissions.is_empty(),
        "retained receipt is not new pending work"
    );
}

#[test]
fn rejected_same_intent_request_does_not_steal_original_pending_favorite_admission() {
    let (_dir, mut ws, store) = remote_fixture(true, None);
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let held = Arc::new(std::sync::Mutex::new(rx));
    ws.set_sftp_connector(Arc::new(
        super::super::connection_attempts::StubSftpConnector::new(move |_| {
            held.lock()
                .expect("connector gate")
                .recv()
                .expect("release");
            Err(VfsError::AuthenticationFailed {
                host: "fixture.invalid".into(),
                port: 22,
            })
        }),
    ));
    let args = HotlistGoArgs {
        id: Some("remote".into()),
        intent: Some("pending-request".into()),
        context: Some(ws.capture_folder_context(None)),
        ..Default::default()
    };
    ws.begin_favorite_open(args.clone())
        .expect("admit original");
    let original = ws
        .favorite_health
        .admissions
        .get("pending-request")
        .expect("pending admission")
        .valid
        .clone();
    let mut changed = args;
    changed.mode = quickthorn_api::FolderOpenMode::NewTab;
    let refused = ws.begin_favorite_open(changed).is_err();
    let preserved = ws
        .favorite_health
        .admissions
        .get("pending-request")
        .is_some_and(|admission| Arc::ptr_eq(&admission.valid, &original));
    tx.send(()).expect("release original connector");
    assert!(ws
        .wait_folder_open("pending-request", Duration::from_secs(5))
        .is_err());
    ws.favorite_health_flush_handle()
        .expect("writer")
        .flush(Duration::from_secs(30))
        .expect("drain");
    assert!(refused && preserved);
    assert_eq!(
        crate::favorite_state_store::FavoriteStateStore::for_favorites(&store)
            .load()
            .expect("state")
            .favorite[0]
            .health
            .as_ref()
            .expect("original outcome")
            .last_failure_cause,
        Some(quickthorn_api::FavoriteFailureCause::AuthenticationFailed)
    );
}

#[test]
fn absent_favorite_admission_never_invokes_group_failure_classifier() {
    let (_dir, mut ws, _store) = remote_fixture(true, None);
    let before = crate::favorite_health::classifications_for_test();
    ws.favorite_health_failed(
        None,
        &crate::CoreError::Vfs(VfsError::AccessDenied {
            path: "/ordinary".into(),
        }),
    );
    assert_eq!(
        crate::favorite_health::classifications_for_test() - before,
        0
    );
}

#[test]
fn reused_dynamic_intent_cannot_reuse_a_previous_connection_failure_kind() {
    let (_dir, mut ws, store) = remote_fixture(
        true,
        Some(VfsError::AuthenticationFailed {
            host: "fixture.invalid".into(),
            port: 22,
        }),
    );
    ws.begin_favorite_open(HotlistGoArgs {
        id: Some("remote".into()),
        intent: Some("reuse-terminal".into()),
        ..Default::default()
    })
    .expect("admit");
    assert!(ws
        .wait_folder_open("reuse-terminal", Duration::from_secs(5))
        .is_err());
    ws.favorite_health_flush_handle()
        .expect("writer")
        .flush(Duration::from_secs(30))
        .expect("failure recorded");
    let count = ws
        .favorite_state_store()
        .expect("state")
        .io_counts()
        .publications();
    assert!(count > 0);
    struct UndefinedEnv;
    impl crate::EnvLookup for UndefinedEnv {
        fn var_os(&self, _: &str) -> Option<std::ffi::OsString> {
            None
        }
    }
    ws.set_env_lookup(Arc::new(UndefinedEnv));
    store
        .mutate(
            None,
            FavoriteMutation::Edit {
                record: FavoriteRecord::folder(
                    "remote",
                    "Now unresolved configuration",
                    FavoriteTarget::Template {
                        template: "{env:QUICKTHORN_HEALTH_UNDEFINED}/child".into(),
                    },
                ),
            },
        )
        .expect("new target");
    let refreshed = ws.prepare_favorites_refresh().expect("prepare").perform();
    ws.finish_favorite_write(refreshed).expect("refresh");
    ws.begin_favorite_open(HotlistGoArgs {
        id: Some("remote".into()),
        intent: Some("reuse-terminal".into()),
        generation: 1,
        ..Default::default()
    })
    .expect("fresh dynamic generation");
    assert!(ws
        .wait_folder_open("reuse-terminal", Duration::from_secs(5))
        .is_err());
    ws.favorite_health_flush_handle()
        .expect("writer")
        .flush(Duration::from_secs(30))
        .expect("drain");
    assert_eq!(
        ws.favorite_state_store()
            .expect("state")
            .io_counts()
            .publications(),
        count,
        "configuration errors are not a new authentication failure"
    );
}

#[test]
fn partial_child_error_never_claims_the_favorite_folder_itself_is_missing() {
    use quickthorn_vfs::VfsProvider;
    struct Partial(FakeVfs);
    impl VfsProvider for Partial {
        fn kind(&self) -> ProviderKind {
            ProviderKind::Sftp
        }
        fn capabilities(&self) -> quickthorn_vfs::Capabilities {
            let mut capabilities = self.0.capabilities();
            capabilities.watch = false;
            capabilities
        }
        fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
            self.0.metadata(path)
        }
        fn list(
            &self,
            _: &VPath,
            _: quickthorn_vfs::ListOptions,
        ) -> quickthorn_vfs::Result<quickthorn_vfs::ListingStream> {
            Ok(quickthorn_vfs::ListingStream::from_iter(
                vec![Err(VfsError::NotFound {
                    path: "/target/vanished-child".into(),
                })]
                .into_iter(),
            ))
        }
    }
    let (_dir, mut ws, store) = remote_fixture(true, None);
    ws.set_sftp_connector(Arc::new(
        super::super::connection_attempts::StubSftpConnector::new(move |_| {
            Ok(Box::new(Partial(FakeVfs::builder().dir("/target").build())))
        }),
    ));
    ws.begin_favorite_open(HotlistGoArgs {
        id: Some("remote".into()),
        intent: Some("partial-children".into()),
        ..Default::default()
    })
    .expect("admit");
    ws.wait_folder_open("partial-children", Duration::from_secs(5))
        .expect("opened");
    let session = ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file")
        .session();
    let until = Instant::now() + Duration::from_secs(5);
    while !session.is_complete() {
        assert!(Instant::now() < until);
        std::thread::yield_now();
    }
    assert_eq!(
        session.enumeration_phase(),
        crate::EnumerationPhase::Complete
    );
    assert_eq!(session.error_count(), 1);
    ws.favorite_health_flush_handle()
        .expect("writer")
        .flush(Duration::from_secs(30))
        .expect("drain");
    assert!(
        crate::favorite_state_store::FavoriteStateStore::for_favorites(&store)
            .load()
            .expect("state")
            .favorite
            .is_empty()
    );
}
