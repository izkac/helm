//! F7 task 3.4: production saves and completed listings own capture admission.
#![allow(clippy::expect_used)]
use super::*;
use crate::favorite_state_store::{FavoriteStateDay, FavoriteStateDocument, FavoriteStateStore};
use quickthorn_api::{
    FavoriteMutation, FavoriteMutationArgs, FavoriteRecord, FolderOpenMode, FolderWorkStatus,
    HotlistGoArgs,
};
use quickthorn_platform::folder_identity::{
    FakeFolderIdentity, FakeIdentityPlacement, FakeIdentityStep, FolderIdentity, IdentityCapture,
    IdentityError, IdentityGate, IdentityPlatform, IdentityUnsupported,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::VfsProvider;
use std::time::{Duration, Instant};

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("fixture path")
}
fn identity() -> FolderIdentity {
    FolderIdentity::new(IdentityPlatform::Windows, &[7; 8], &[3; 16], None).expect("identity")
}
fn record(id: &str, name: &str) -> FavoriteRecord {
    FavoriteRecord::folder(
        id,
        id,
        crate::favorite_local_target(&path(&format!("/native/{name}"))),
    )
}
fn setup(
    health: bool,
) -> (
    tempfile::TempDir,
    crate::FavoriteStore,
    Workspace,
    FakeFolderIdentity,
) {
    let dir = tempfile::tempdir().expect("fixture");
    let native = dir.path().join("mounted-root");
    std::fs::create_dir_all(native.join("alpha")).expect("native projection fixture");
    std::fs::create_dir_all(native.join("beta")).expect("native projection fixture");
    let store = crate::FavoriteStore::at(dir.path().join("fav.toml"));
    store
        .mutate(
            None,
            FavoriteMutation::Add {
                record: record("alpha", "alpha"),
            },
        )
        .expect("legacy saved favorite");
    if !health {
        let document = FavoriteStateDocument {
            health_enabled: false,
            ..Default::default()
        };
        std::fs::write(
            FavoriteStateStore::for_favorites(&store).path(),
            toml::to_string(&document).expect("state"),
        )
        .expect("health off");
    }
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(FakeVfs::builder().dir("/left").dir("/right").build()),
    );
    let local = Arc::new(quickthorn_vfs::LocalProvider::new(native));
    let native = local
        .to_os_path(&VPath::root())
        .expect("native mount projection");
    mounts.mount(path("/native"), local);
    let mut ws = Workspace::new(mounts, path("/left"), path("/right")).expect("workspace");
    let port = FakeFolderIdentity::new();
    port.set_volume(native.clone(), &identity(), true);
    port.insert_folder(
        native.join("alpha"),
        identity(),
        FakeIdentityPlacement::Ordinary,
    );
    port.insert_folder(
        native.join("beta"),
        identity(),
        FakeIdentityPlacement::Ordinary,
    );
    ws.folder_work.identity.port = Arc::new(port.clone());
    ws.attach_hotlist_store(store.clone()).expect("attach");
    settle(&mut ws);
    ws.set_favorite_health_day_source(Arc::new(|| FavoriteStateDay::parse("2026-11-14")));
    (dir, store, ws, port)
}
fn settle(ws: &mut Workspace) {
    ws.poll_folder_work();
    let flushed = ws
        .favorite_health_flush_handle()
        .expect("writer")
        .flush(Duration::from_secs(30));
    assert!(
        !matches!(
            flushed,
            Err(crate::favorite_state_store::FavoriteStateDiagnostic::Busy)
        ),
        "worker completion"
    );
    ws.poll_favorite_health_cache();
}
fn open(ws: &mut Workspace, n: usize) {
    start_open(ws, n);
    settle(ws);
}
/// [`open`] for a favorite that is captured: the listing completes a moment
/// before the capture is queued, so one flush may still miss it.
fn open_and_capture(ws: &mut Workspace, port: &FakeFolderIdentity, n: usize) {
    let before = port.capture_count();
    open(ws, n);
    let until = Instant::now() + Duration::from_secs(5);
    while port.capture_count() == before {
        assert!(Instant::now() < until, "the open was never captured");
        std::thread::yield_now();
        settle(ws);
    }
    settle(ws);
}
fn start_open(ws: &mut Workspace, n: usize) {
    let intent = format!("capture-{n}");
    ws.begin_favorite_open(HotlistGoArgs {
        id: Some("alpha".into()),
        intent: Some(intent.clone()),
        mode: FolderOpenMode::NewTab,
        ..Default::default()
    })
    .expect("admission");
    assert_eq!(
        ws.wait_folder_open(&intent, Duration::from_secs(5))
            .expect("opened")
            .status,
        FolderWorkStatus::Opened
    );
    let until = Instant::now() + Duration::from_secs(5);
    while !ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file")
        .session()
        .is_complete()
    {
        assert!(Instant::now() < until, "listing settles");
        std::thread::yield_now();
    }
    ws.poll_folder_work();
}

fn native_alpha(ws: &Workspace) -> std::path::PathBuf {
    let (provider, relative) = ws.mounts.resolve(&path("/native/alpha")).expect("route");
    provider.to_os_path(&relative).expect("native path")
}
fn entered(gate: &IdentityGate) {
    let gate = gate.clone();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let waiter = std::thread::spawn(move || {
        gate.wait_until_entered();
        let _ = tx.send(());
    });
    rx.recv_timeout(Duration::from_secs(30))
        .expect("physical capture entered");
    waiter.join().expect("gate observer ended");
}

#[test]
fn favorite_capture_non_native_literal_local_records_typed_refusal_without_physical_capture() {
    let (_dir, store, mut ws, port) = setup(false);
    ws.mounts.mount(
        path("/native"),
        Arc::new(
            FakeVfs::builder()
                .dir("/alpha")
                .build()
                .with_kind(quickthorn_vfs::ProviderKind::Local),
        ),
    );
    open(&mut ws, 1);
    assert_eq!(port.capture_count(), 0);
    let state = FavoriteStateStore::for_favorites(&store)
        .load()
        .expect("state");
    assert_eq!(
        state.favorite.first().and_then(|r| r.identity_unsupported),
        Some(IdentityUnsupported::NonLocalRoute)
    );
    assert!(state.favorite[0].identity.is_none());
    let counts = ws.favorite_state_store().expect("state").io_counts();
    let writes = counts.publications();
    let attempts = counts.write_attempts();
    open(&mut ws, 2);
    assert_eq!(
        counts.publications(),
        writes,
        "unchanged typed refusal writes nothing"
    );
    assert_eq!(counts.write_attempts(), attempts);
    ws.mounts.mount(
        path("/native"),
        Arc::new(
            FakeVfs::builder()
                .dir("/beta")
                .build()
                .with_kind(quickthorn_vfs::ProviderKind::Sftp),
        ),
    );
    mutate(
        &mut ws,
        FavoriteMutation::Edit {
            record: record("alpha", "beta"),
        },
    );
    assert_eq!(
        port.capture_count(),
        0,
        "saved literal-local target on a non-local provider never calls the OS port"
    );
    assert_eq!(
        FavoriteStateStore::for_favorites(&store)
            .load()
            .expect("state")
            .favorite[0]
            .identity_unsupported,
        Some(IdentityUnsupported::NonLocalRoute)
    );
}

#[test]
fn favorite_capture_failure_preserves_identity_and_does_not_erase_health_or_diagnostic() {
    let (_dir, store, mut ws, port) = setup(true);
    open_and_capture(&mut ws, &port, 0);
    let original = FavoriteStateStore::for_favorites(&store)
        .load()
        .expect("state")
        .favorite[0]
        .clone();
    let native = native_alpha(&ws);
    port.script_capture(
        &native,
        FakeIdentityStep::immediate(Err(IdentityError::Io(std::io::ErrorKind::PermissionDenied))),
    );
    ws.set_favorite_health_day_source(Arc::new(|| FavoriteStateDay::parse("2026-11-15")));
    open_and_capture(&mut ws, &port, 1);
    let after = FavoriteStateStore::for_favorites(&store)
        .load()
        .expect("state")
        .favorite[0]
        .clone();
    assert_eq!(after.identity, original.identity);
    assert_eq!(after.captured_order, original.captured_order);
    assert_eq!(
        after
            .health
            .as_ref()
            .expect("health retained")
            .last_success
            .as_ref()
            .expect("new success")
            .as_str(),
        "2026-11-15"
    );
    assert!(
        matches!(
            ws.favorite_state_diagnostic(),
            Some(crate::favorite_state_store::FavoriteStateDiagnostic::Capture { .. })
        ),
        "capture failure remains separately observable after a valid health write"
    );
    port.script_capture(
        &native,
        FakeIdentityStep::immediate(Ok(IdentityCapture::Unsupported(
            IdentityUnsupported::AccessDenied,
        ))),
    );
    let counts = ws.favorite_state_store().expect("state").io_counts();
    let writes = counts.publications();
    open_and_capture(&mut ws, &port, 2);
    let after = FavoriteStateStore::for_favorites(&store)
        .load()
        .expect("state")
        .favorite[0]
        .clone();
    assert_eq!(after.identity, original.identity);
    assert_eq!(after.captured_order, original.captured_order);
    assert_eq!(
        counts.publications(),
        writes,
        "current AccessDenied preserves identity without a write"
    );
}

#[test]
fn favorite_capture_stale_navigation_mount_target_or_cancel_never_publishes_late_identity() {
    for action in ["navigation", "mount", "target", "cancel"] {
        let (_dir, store, mut ws, port) = setup(false);
        let gate = IdentityGate::new();
        port.script_capture(
            native_alpha(&ws),
            FakeIdentityStep::gated(
                Ok(IdentityCapture::Captured(identity())),
                gate.clone(),
                false,
            ),
        );
        let counts = ws.favorite_state_store().expect("state").io_counts();
        let lock_path = ws.favorite_state_store().expect("state").lock_path();
        start_open(&mut ws, 0);
        entered(&gate);
        let shared = Arc::new(std::sync::Mutex::new(ws));
        let lock_file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(lock_path)
            .expect("persistent lock");
        assert!(
            lock_file.try_lock().is_err(),
            "physical capture retains the OS state lock"
        );
        let mut target_revision = None;
        {
            let mut ws = shared.try_lock().expect("capture never owns Workspace");
            ws.navigate(PaneSide::Right, path("/left"))
                .expect("unrelated command progresses");
            match action {
                "navigation" => ws
                    .navigate(PaneSide::Left, path("/right"))
                    .expect("navigation progresses"),
                "mount" => ws.mounts.mount(
                    path("/native"),
                    Arc::new(quickthorn_vfs::LocalProvider::new(
                        _dir.path().join("replacement-root"),
                    )),
                ),
                "target" => {
                    target_revision = Some(ws.hotlist().revision());
                }
                "cancel" => {
                    let _ = ws.cancel_folder_work("capture-0");
                }
                _ => unreachable!(),
            }
            assert_eq!(port.capture_count(), 1, "one physical owner while blocked");
            assert_eq!(counts.publications(), 0);
        }
        if let Some(revision) = target_revision {
            store
                .mutate(
                    Some(&revision),
                    FavoriteMutation::Edit {
                        record: record("alpha", "beta"),
                    },
                )
                .expect("real target edit during capture");
        }
        gate.release();
        let mut ws = Arc::into_inner(shared)
            .expect("capture retains no Workspace owner")
            .into_inner()
            .expect("workspace");
        settle(&mut ws);
        assert_eq!(
            counts.publications(),
            0,
            "{action} invalidates the durable publication itself"
        );
        assert!(FavoriteStateStore::for_favorites(&store)
            .load()
            .expect("state")
            .favorite
            .iter()
            .all(|r| r.identity.is_none()));
        assert!(ws
            .cached_favorite_state("alpha")
            .is_none_or(|r| r.identity.is_none()));
        lock_file
            .try_lock()
            .expect("physical owner released only after return");
    }
}
fn mutate(
    ws: &mut Workspace,
    mutation: FavoriteMutation,
) -> quickthorn_api::FavoriteMutationResult {
    let write = ws
        .prepare_favorite_mutation(FavoriteMutationArgs {
            native_variables: Default::default(),
            expected_revision: ws.hotlist().revision(),
            mutation,
        })
        .expect("prepare");
    let result = ws
        .finish_favorite_write(write.perform())
        .expect("durable save");
    settle(ws);
    result
}

fn wait_listing(ws: &Workspace, side: PaneSide) {
    let until = Instant::now() + Duration::from_secs(5);
    while !ws
        .column(side)
        .active()
        .file()
        .expect("file")
        .session()
        .is_complete()
    {
        assert!(Instant::now() < until, "listing completion");
        std::thread::yield_now();
    }
}
fn refresh(ws: &mut Workspace) {
    let write = ws.prepare_favorites_refresh().expect("prepare").perform();
    ws.finish_favorite_write(write).expect("refresh");
}

struct ProjectingFake {
    vfs: FakeVfs,
    native: std::path::PathBuf,
    fail: bool,
    gate: Option<(
        std::sync::mpsc::SyncSender<()>,
        std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
    )>,
}
impl VfsProvider for ProjectingFake {
    fn kind(&self) -> quickthorn_vfs::ProviderKind {
        quickthorn_vfs::ProviderKind::Local
    }
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        self.vfs.capabilities()
    }
    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        self.vfs.metadata(path)
    }
    fn metadata_no_follow(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        self.vfs.metadata_no_follow(path)
    }
    fn list(
        &self,
        path: &VPath,
        opts: quickthorn_vfs::ListOptions,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::ListingStream> {
        self.vfs.list(path, opts)
    }
    fn to_os_path(&self, path: &VPath) -> quickthorn_vfs::Result<std::path::PathBuf> {
        if let Some((entered, release)) = &self.gate {
            entered.try_send(()).expect("projection entry");
            release
                .lock()
                .expect("projection gate")
                .recv()
                .expect("projection release");
        }
        if self.fail {
            return Err(quickthorn_vfs::VfsError::Io {
                message: "raw-projection-secret-sentinel".into(),
            });
        }
        let mut native = self.native.clone();
        for segment in path.segments() {
            native.push(segment.as_os_str());
        }
        Ok(native)
    }
}

#[test]
fn favorite_capture_projection_error_records_health_and_route_change_during_projection_prevents_physical_work(
) {
    for fail in [true, false] {
        let (dir, store, mut ws, port) = setup(fail);
        let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
        ws.mounts.mount(
            path("/native"),
            Arc::new(ProjectingFake {
                vfs: FakeVfs::builder().dir("/alpha").build(),
                native: dir.path().join("mounted-root"),
                fail,
                gate: (!fail).then_some((entered_tx, std::sync::Mutex::new(release_rx))),
            }),
        );
        let bytes = std::fs::read(store.path()).expect("metadata");
        start_open(&mut ws, 0);
        if !fail {
            entered_rx
                .recv_timeout(Duration::from_secs(30))
                .expect("projection entered off-lock");
            let shared = std::sync::Mutex::new(ws);
            {
                let ws = shared
                    .try_lock()
                    .expect("projection does not own Workspace");
                ws.mounts.mount(
                    path("/native"),
                    Arc::new(quickthorn_vfs::LocalProvider::new(
                        dir.path().join("replacement"),
                    )),
                );
            }
            release_tx.send(()).expect("physical projection return");
            ws = shared.into_inner().expect("workspace");
        }
        settle(&mut ws);
        assert_eq!(
            port.capture_count(),
            0,
            "failed or stale projection never calls the physical port"
        );
        let state = FavoriteStateStore::for_favorites(&store)
            .load()
            .expect("state");
        if fail {
            assert!(state.favorite[0]
                .health
                .as_ref()
                .expect("independent health")
                .last_success
                .is_some());
            assert!(matches!(
                ws.favorite_state_diagnostic(),
                Some(crate::favorite_state_store::FavoriteStateDiagnostic::Projection)
            ));
            assert!(!ws
                .favorite_state_diagnostic()
                .expect("diagnostic")
                .to_string()
                .contains("sentinel"));
        } else {
            assert!(
                state.favorite.is_empty(),
                "changed routing cannot publish even typed unsupported state"
            );
        }
        assert_eq!(std::fs::read(store.path()).expect("metadata"), bytes);
        refresh(&mut ws);
    }
}

#[test]
fn favorite_capture_actual_pair_and_saved_remote_success_never_capture() {
    let (dir, store, mut ws, port) = setup(false);
    let mut pair = record("pair", "alpha");
    pair.place = quickthorn_api::FavoritePlace::Pair {
        left: crate::favorite_local_target(&path("/native/alpha")).into(),
        right: crate::favorite_local_target(&path("/native/beta")).into(),
    };
    mutate(&mut ws, FavoriteMutation::Add { record: pair });
    let opened = ws
        .open_pair_favorite(HotlistGoArgs {
            id: Some("pair".into()),
            ..Default::default()
        })
        .expect("actual pair open");
    assert!(matches!(
        opened.left.outcome,
        quickthorn_api::PlaceOpenOutcome::Opened { .. }
    ));
    assert!(matches!(
        opened.right.outcome,
        quickthorn_api::PlaceOpenOutcome::Opened { .. }
    ));
    wait_listing(&ws, PaneSide::Left);
    wait_listing(&ws, PaneSide::Right);
    settle(&mut ws);
    let connections = crate::ConnectionStore::at(dir.path().join("connections.toml"));
    let connection = connections
        .create(crate::SavedConnection {
            id: String::new(),
            nickname: "Remote".into(),
            kind: crate::ConnectionKind::Sftp,
            host: "fixture.invalid".into(),
            port: 22,
            username: "fixture".into(),
            remote_root: Some("/".into()),
            share: None,
            auto_reconnect: false,
            auth: Default::default(),
        })
        .expect("connection");
    ws.set_connection_store(connections);
    let credentials = Arc::new(quickthorn_platform::credentials::FakeCredentialStore::new());
    quickthorn_platform::credentials::CredentialStore::set(
        credentials.as_ref(),
        quickthorn_platform::credentials::SFTP_SERVICE,
        &quickthorn_platform::credentials::sftp_account("fixture", "fixture.invalid", 22),
        "fixture-only",
    )
    .expect("fake credential");
    ws.set_credential_store(credentials);
    ws.set_sftp_connector(Arc::new(
        super::connection_attempts::StubSftpConnector::new(|_| {
            Ok(Box::new(
                FakeVfs::builder()
                    .dir("/alpha")
                    .build()
                    .with_kind(quickthorn_vfs::ProviderKind::Sftp),
            ))
        }),
    ));
    mutate(
        &mut ws,
        FavoriteMutation::Add {
            record: FavoriteRecord::folder(
                "remote",
                "Remote",
                quickthorn_api::FavoriteTarget::SavedConnection {
                    connection_id: connection.id,
                    relative_path: "alpha".into(),
                },
            ),
        },
    );
    ws.begin_favorite_open(HotlistGoArgs {
        id: Some("remote".into()),
        intent: Some("remote-capture-exclusion".into()),
        mode: FolderOpenMode::NewTab,
        ..Default::default()
    })
    .expect("remote admission");
    assert_eq!(
        ws.wait_folder_open("remote-capture-exclusion", Duration::from_secs(5))
            .expect("remote open")
            .status,
        FolderWorkStatus::Opened
    );
    wait_listing(&ws, PaneSide::Left);
    settle(&mut ws);
    assert_eq!(
        port.capture_count(),
        0,
        "actual saved pair and remote listing are ineligible"
    );
    assert!(FavoriteStateStore::for_favorites(&store)
        .load()
        .expect("state")
        .favorite
        .iter()
        .all(|r| r.identity.is_none() && r.identity_unsupported.is_none()));
}

#[test]
fn favorite_capture_actual_project_local_arrival_never_gains_saved_favorite_provenance() {
    let (dir, store, mut ws, port) = setup(false);
    let native = dir.path().join("mounted-root");
    std::fs::create_dir_all(native.join(".quickthorn")).expect("project directory");
    std::fs::write(
        native.join(".quickthorn/places.toml"),
        "version = 1\n[[place]]\nlabel = \"Beta\"\ntarget = \"beta\"\n",
    )
    .expect("project places");
    ws.navigate(PaneSide::Left, path("/native/alpha"))
        .expect("project source");
    wait_listing(&ws, PaneSide::Left);
    let until = Instant::now() + Duration::from_secs(5);
    while ws.project_places_state(PaneSide::Left).status
        != quickthorn_api::ProjectPlacesStatus::Active
    {
        assert!(Instant::now() < until, "project cache becomes active");
        std::thread::yield_now();
    }
    let context = ws.capture_folder_context(Some(PaneSide::Left));
    let row = ws
        .folder_search(quickthorn_api::FolderSearchArgs {
            source: quickthorn_api::FolderSearchSource::Project,
            context: Some(context.source.clone()),
            len: 20,
            ..Default::default()
        })
        .expect("project cache")
        .rows
        .into_iter()
        .find(|row| row.project.is_some())
        .expect("project place");
    let args = quickthorn_api::FolderOpenArgs {
        destination: quickthorn_api::FolderResolveArgs {
            project: Some(quickthorn_api::ProjectPlaceIdentity(row.id)),
            context: Some(context.clone()),
            source: quickthorn_api::FolderSearchSource::Project,
            dynamic_resolution: None,
            favorite_id: None,
            target: None,
            path: None,
            side: None,
        },
        context,
        intent: "project-capture-exclusion".into(),
        mode: FolderOpenMode::NewTab,
        generation: 0,
        expected: None,
        existing_tab: None,
        alias_expectation: None,
    };
    let probe = ws
        .prepare_project_place_activation(args)
        .expect("prepare")
        .expect("project work")
        .probe();
    ws.commit_project_place_activation(probe).expect("commit");
    assert_eq!(
        ws.wait_folder_open("project-capture-exclusion", Duration::from_secs(5))
            .expect("project open")
            .status,
        FolderWorkStatus::Opened
    );
    wait_listing(&ws, PaneSide::Left);
    settle(&mut ws);
    assert_eq!(port.capture_count(), 0);
    assert!(FavoriteStateStore::for_favorites(&store)
        .load()
        .expect("state")
        .favorite
        .is_empty());
}

#[test]
fn favorite_capture_actual_template_missing_creation_and_resumed_listing_stay_ineligible() {
    let (dir, store, mut ws, port) = setup(false);
    let mount = if cfg!(windows) {
        "/C/native"
    } else {
        "/native"
    };
    ws.mounts.mount(
        path(mount),
        Arc::new(quickthorn_vfs::LocalProvider::new(
            dir.path().join("mounted-root"),
        )),
    );
    let engine = Arc::new(
        quickthorn_ops::Engine::open_with_provider_identity(
            ws.vfs_provider(),
            quickthorn_ops::ProviderIdentity::new("native:capture-repair"),
            quickthorn_ops::Journal::open(dir.path().join("queue.jsonl")).expect("journal"),
            ws.job_event_sink(),
        )
        .expect("engine")
        .with_max_concurrent(1),
    );
    ws.attach_engine(engine.clone());
    let target = quickthorn_api::FavoriteTarget::Template {
        template: if cfg!(windows) {
            "C:/native/created".into()
        } else {
            "/native/created".into()
        },
    };
    mutate(
        &mut ws,
        FavoriteMutation::Add {
            record: FavoriteRecord::folder("repair", "Repair", target),
        },
    );
    let context = ws.capture_folder_context(None);
    ws.begin_favorite_open(HotlistGoArgs {
        id: Some("repair".into()),
        intent: Some("capture-repair".into()),
        context: Some(context.clone()),
        ..Default::default()
    })
    .expect("admit");
    let missing = ws
        .wait_folder_open("capture-repair", Duration::from_secs(5))
        .expect("missing receipt");
    assert_eq!(missing.status, FolderWorkStatus::MissingFolder);
    let quickthorn_api::ApiErrorKind::DynamicTarget { error } = missing.error.expect("error").kind
    else {
        unreachable!()
    };
    let quickthorn_api::DynamicTargetError::MissingFolder { plan } = *error else {
        unreachable!()
    };
    quickthorn_core_command(
        &mut ws,
        "hotlist.create_missing_folder",
        serde_json::json!({"id":"repair", "expected":plan.resolved.target, "capture":context, "intent":"capture-repair", "confirmed":true}),
    );
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let result = ws
            .missing_folder_creation_status("capture-repair")
            .expect("creation receipt");
        if result.status != quickthorn_api::MissingFolderCreationStatus::Pending {
            assert_eq!(
                result.status,
                quickthorn_api::MissingFolderCreationStatus::Opened
            );
            break;
        }
        assert!(Instant::now() < until, "actual Mkdir completes");
        std::thread::yield_now();
    }
    wait_listing(&ws, PaneSide::Left);
    settle(&mut ws);
    assert!(dir.path().join("mounted-root/created").is_dir());
    assert!(engine
        .jobs()
        .iter()
        .all(|job| job.state == quickthorn_ops::JobState::Completed));
    assert_eq!(
        port.capture_count(),
        0,
        "resolved native-local template never becomes literal-local provenance"
    );
    assert!(FavoriteStateStore::for_favorites(&store)
        .load()
        .expect("state")
        .favorite
        .iter()
        .all(|r| r.identity.is_none()));
}
fn quickthorn_core_command(ws: &mut Workspace, id: &str, args: serde_json::Value) {
    crate::handle_command(
        ws,
        &crate::build_registry().expect("registry"),
        quickthorn_api::Command::Execute {
            id: id.into(),
            args,
            binding_chord: None,
        },
    )
    .expect("actual command");
}

#[test]
fn favorite_capture_upgrade_backfill_and_each_success_ignore_health_off_and_same_day_skip() {
    for health in [true, false] {
        let (_dir, store, mut ws, port) = setup(health);
        let bytes = std::fs::read(store.path()).expect("metadata");
        let revision = ws.hotlist().revision();
        let refresh = ws.prepare_favorites_refresh().expect("refresh").perform();
        ws.finish_favorite_write(refresh).expect("refresh");
        assert_eq!(port.capture_count(), 0, "startup and refresh never probe");
        open_and_capture(&mut ws, &port, 0);
        assert_eq!(
            port.capture_count(),
            1,
            "actual listing must capture exactly once"
        );
        let state = FavoriteStateStore::for_favorites(&store)
            .load()
            .expect("fresh state");
        assert_eq!(state.favorite[0].identity.as_ref(), Some(&identity()));
        assert_eq!(state.favorite[0].health.is_some(), health);
        let counts = ws.favorite_state_store().expect("store").io_counts();
        let writes = counts.publications();
        let attempts = counts.write_attempts();
        assert_eq!(
            writes, 1,
            "initial identity and optional health share one physical publication"
        );
        assert_eq!(attempts, writes);
        let order = state.favorite[0].captured_order.clone();
        for n in 1..4 {
            open_and_capture(&mut ws, &port, n);
        }
        assert_eq!(
            port.capture_count(),
            4,
            "every actual eligible listing captures"
        );
        assert_eq!(
            ws.favorite_health_flush_handle()
                .expect("writer")
                .processed_updates(),
            if health { 4 } else { 0 },
            "combined captures account for their health work"
        );
        assert_eq!(
            counts.publications(),
            writes,
            "unchanged identity and health write nothing"
        );
        assert_eq!(
            counts.write_attempts(),
            attempts,
            "unchanged capture never attempts atomic replacement"
        );
        assert_eq!(
            FavoriteStateStore::for_favorites(&store)
                .load()
                .expect("fresh")
                .favorite[0]
                .captured_order,
            order
        );
        assert_eq!(std::fs::read(store.path()).expect("metadata"), bytes);
        assert_eq!(ws.hotlist().revision(), revision);
    }
}

#[test]
fn favorite_capture_ineligible_retargets_clear_identity_and_undo_restores_capture() {
    let mut pair = record("alpha", "alpha");
    pair.place = quickthorn_api::FavoritePlace::Pair {
        left: crate::favorite_local_target(&path("/native/alpha")).into(),
        right: crate::favorite_local_target(&path("/native/beta")).into(),
    };
    let template = if cfg!(windows) {
        "C:/native/alpha"
    } else {
        "/native/alpha"
    };
    for replacement in [
        FavoriteRecord::folder(
            "alpha",
            "Remote",
            quickthorn_api::FavoriteTarget::SavedConnection {
                connection_id: "saved".into(),
                relative_path: "alpha".into(),
            },
        ),
        FavoriteRecord::folder(
            "alpha",
            "Template",
            quickthorn_api::FavoriteTarget::Template {
                template: template.into(),
            },
        ),
        pair,
    ] {
        let (_dir, store, mut ws, port) = setup(false);
        open_and_capture(&mut ws, &port, 0);
        let changed = mutate(
            &mut ws,
            FavoriteMutation::Edit {
                record: replacement,
            },
        );
        assert_eq!(
            port.capture_count(),
            1,
            "ineligible retarget does no physical work"
        );
        assert!(ws
            .cached_favorite_state("alpha")
            .is_none_or(|r| r.identity.is_none() && r.target.is_none()));
        let state = FavoriteStateStore::for_favorites(&store)
            .load()
            .expect("state");
        assert!(state
            .favorite
            .iter()
            .all(|r| r.identity.is_none() && r.target.is_none() && r.captured_order.is_none()));
        mutate(
            &mut ws,
            FavoriteMutation::Undo {
                token: changed.undo_token.expect("undo token"),
            },
        );
        assert_eq!(port.capture_count(), 2, "durable restoration captures once");
        assert_eq!(
            ws.cached_favorite_state("alpha")
                .expect("restored state")
                .identity
                .as_ref(),
            Some(&identity())
        );
    }
}

#[test]
fn favorite_capture_external_edit_refresh_invalidates_digest_without_probe_then_backfills() {
    let (_dir, store, mut ws, port) = setup(false);
    open_and_capture(&mut ws, &port, 0);
    store
        .mutate(
            Some(&ws.hotlist().revision()),
            FavoriteMutation::Edit {
                record: record("alpha", "beta"),
            },
        )
        .expect("external target edit");
    let write = ws.prepare_favorites_refresh().expect("prepare").perform();
    ws.finish_favorite_write(write).expect("refresh");
    assert_eq!(port.capture_count(), 1, "refresh never captures");
    assert!(ws
        .cached_favorite_state("alpha")
        .is_none_or(|r| r.identity.is_none() && r.target.is_none()));
    let bytes = std::fs::read(store.path()).expect("metadata");
    open_and_capture(&mut ws, &port, 1);
    assert_eq!(port.capture_count(), 2);
    let state = FavoriteStateStore::for_favorites(&store)
        .load()
        .expect("state");
    let target = record("alpha", "beta");
    assert_eq!(
        state.favorite[0].target,
        Some(
            crate::favorite_identity::FavoriteTargetDigest::for_target(
                target.folder_target().expect("single")
            )
            .expect("digest")
        )
    );
    assert_eq!(std::fs::read(store.path()).expect("metadata"), bytes);
}

#[test]
fn favorite_capture_preset_is_eligible_but_preset_metadata_and_conflicting_save_do_not_capture() {
    let (_dir, store, mut ws, port) = setup(false);
    let mut preset = record("alpha", "alpha");
    let quickthorn_api::FavoritePlace::Folder(folder) = &mut preset.place else {
        unreachable!()
    };
    folder.view = Some(quickthorn_api::FavoriteViewPreset {
        filter: Some("*".into()),
        ..Default::default()
    });
    mutate(&mut ws, FavoriteMutation::Edit { record: preset });
    assert_eq!(port.capture_count(), 0, "preset-only edit is metadata");
    open_and_capture(&mut ws, &port, 0);
    assert_eq!(
        port.capture_count(),
        1,
        "preset-bearing single listing captures"
    );
    let prepared = ws
        .prepare_favorite_mutation(FavoriteMutationArgs {
            native_variables: Default::default(),
            expected_revision: ws.hotlist().revision(),
            mutation: FavoriteMutation::Edit {
                record: record("alpha", "beta"),
            },
        })
        .expect("prepare target edit");
    let mut external = ws.hotlist().get_id("alpha").expect("saved").clone();
    external.name = "External label".into();
    store
        .mutate(
            Some(&ws.hotlist().revision()),
            FavoriteMutation::Edit { record: external },
        )
        .expect("external durable edit");
    assert!(ws.finish_favorite_write(prepared.perform()).is_err());
    settle(&mut ws);
    assert_eq!(
        port.capture_count(),
        1,
        "conflict never pretends a save occurred"
    );
}

#[test]
fn favorite_capture_queue_is_compact_bounded_and_cancelled_jobs_never_take_physical_ownership() {
    use crate::favorite_capture::CaptureJob;
    use std::sync::atomic::{AtomicBool, Ordering};
    let (_dir, _store, mut ws, port) = setup(false);
    let oversized = crate::favorite_capture::CaptureJob {
        id: "x".repeat(129),
        guard: crate::favorite_identity::FavoriteHealthTargetGuard::for_record(
            ws.hotlist().get_id("alpha").expect("saved"),
        ),
        valid: Arc::new(AtomicBool::new(false)),
        route: ws.favorite_capture_route(),
        health: None,
    };
    assert!(
        ws.favorite_health_flush_handle()
            .expect("writer")
            .capture(oversized)
            .is_err(),
        "oversized IDs must be rejected before entering the bounded queue"
    );
    let gate = IdentityGate::new();
    port.script_capture(
        native_alpha(&ws),
        FakeIdentityStep::gated(
            Ok(IdentityCapture::Captured(identity())),
            gate.clone(),
            false,
        ),
    );
    start_open(&mut ws, 0);
    entered(&gate);
    let writer = ws.favorite_health_flush_handle().expect("writer");
    let valid = Arc::new(AtomicBool::new(true));
    let route = ws.favorite_capture_route();
    let saved = ws.hotlist().get_id("alpha").expect("saved");
    let guard = crate::favorite_identity::FavoriteHealthTargetGuard::for_record(saved);
    for _ in 0..crate::favorite_health_recorder::FAVORITE_HEALTH_QUEUE_EVENTS {
        writer
            .capture(CaptureJob {
                id: saved.id.clone(),
                guard,
                valid: valid.clone(),
                route: route.clone(),
                health: None,
            })
            .expect("bounded queue admission");
    }
    assert!(writer
        .capture(CaptureJob {
            id: saved.id.clone(),
            guard,
            valid: valid.clone(),
            route,
            health: None
        })
        .is_err());
    assert_eq!(
        port.capture_count(),
        1,
        "queued work cannot create another physical owner"
    );
    valid.store(false, Ordering::Release);
    let _ = ws.cancel_folder_work("capture-0");
    gate.release();
    settle(&mut ws);
    assert_eq!(
        port.capture_count(),
        1,
        "cancelled queue is drained without physical calls"
    );
    let per_job = std::mem::size_of::<CaptureJob>()
        + 128
        + 10
        + std::mem::size_of::<crate::favorite_capture::CaptureRoute>()
        + 6 * std::mem::size_of::<usize>();
    assert!(
        per_job
            <= crate::favorite_health_recorder::FAVORITE_HEALTH_QUEUE_BYTES
                / crate::favorite_health_recorder::FAVORITE_HEALTH_QUEUE_EVENTS
    );
}

#[test]
fn favorite_capture_epoch_change_skips_only_health_and_newer_version_refuses_physical_work() {
    let (_dir, store, mut ws, port) = setup(true);
    let state = ws.favorite_state_store().expect("state").clone();
    let disabled = FavoriteStateDocument {
        health_enabled: false,
        health_epoch: 1,
        ..Default::default()
    };
    // The loaded cache still admits health under epoch 0. The transaction must
    // honor this externally advanced epoch without suppressing identity.
    std::fs::write(
        state.path(),
        toml::to_string(&disabled).expect("disabled state"),
    )
    .expect("epoch transition fixture");
    open_and_capture(&mut ws, &port, 1);
    assert_eq!(port.capture_count(), 1);
    let loaded = FavoriteStateStore::for_favorites(&store)
        .load()
        .expect("state");
    assert!(loaded.favorite[0].identity.is_some());
    assert!(
        loaded.favorite[0].health.is_none(),
        "stale cached health admission cannot suppress identity"
    );
    std::fs::write(state.path(), "version = 2\n").expect("newer state");
    let refresh = ws.prepare_favorites_refresh().expect("prepare").perform();
    ws.finish_favorite_write(refresh)
        .expect("nonfatal read-only refresh");
    open(&mut ws, 2);
    assert_eq!(
        port.capture_count(),
        1,
        "read-only session refuses identity I/O"
    );
    assert_eq!(
        std::fs::read_to_string(state.path()).expect("state"),
        "version = 2\n"
    );
}

#[test]
fn favorite_capture_explicit_open_during_pending_startup_captures_without_guessing_health_epoch() {
    let (dir, _old_store, mut ws, port) = setup(true);
    let store = crate::FavoriteStore::at(dir.path().join("pending.toml"));
    store
        .mutate(
            None,
            FavoriteMutation::Add {
                record: record("alpha", "alpha"),
            },
        )
        .expect("pre-upgrade favorite");
    let runtime = Arc::new(crate::favorite_health_recorder::tests::GatedRuntime::new());
    let state = FavoriteStateStore::for_favorites(&store).with_runtime(runtime.clone());
    std::fs::write(state.path(), "malformed startup state").expect("recovery fixture");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(state.lock_path())
        .expect("persistent lock");
    lock.lock().expect("own OS state lock");
    // Install the existing injectable store before normal attachment. Same-path
    // attachment must preserve its writer and shared newer-version latch.
    ws.favorite_health.attach(state.clone());
    ws.attach_hotlist_store(store.clone())
        .expect("actual attachment");
    runtime.wait();
    let metadata = std::fs::read(store.path()).expect("metadata");
    start_open(&mut ws, 0);
    let shared = std::sync::Mutex::new(ws);
    {
        let mut ws = shared
            .try_lock()
            .expect("pending startup never owns Workspace");
        ws.navigate(PaneSide::Right, path("/left"))
            .expect("unrelated navigation progresses");
        assert!(matches!(
            ws.favorite_state_diagnostic(),
            Some(crate::favorite_state_store::FavoriteStateDiagnostic::Busy)
        ));
    }
    assert_eq!(
        port.capture_count(),
        0,
        "physical capture waits for its serialized owner"
    );
    lock.unlock().expect("release actual OS lock");
    runtime.release();
    let mut ws = shared.into_inner().expect("workspace");
    settle(&mut ws);
    assert_eq!(
        port.capture_count(),
        1,
        "explicit eligible open cannot lose capture while startup load is pending"
    );
    let loaded = state.load().expect("fresh state");
    assert!(loaded.favorite[0].identity.is_some());
    assert!(
        loaded.favorite[0].health.is_none(),
        "the early event has no observed health epoch"
    );
    assert_eq!(std::fs::read(store.path()).expect("metadata"), metadata);
}

#[test]
fn favorite_capture_durable_add_and_target_edit_but_not_metadata_or_duplicate() {
    let (_dir, store, mut ws, port) = setup(false);
    let panes = pane_state(&ws);
    let added = mutate(
        &mut ws,
        FavoriteMutation::Add {
            record: record("beta", "beta"),
        },
    );
    assert!(added.changed);
    assert_eq!(port.capture_count(), 1, "durable add captures");
    let mut saved = ws.hotlist().get_id("beta").expect("saved").clone();
    saved.name = "Renamed label".into();
    mutate(
        &mut ws,
        FavoriteMutation::Edit {
            record: saved.clone(),
        },
    );
    assert_eq!(port.capture_count(), 1, "metadata edit never captures");
    mutate(
        &mut ws,
        FavoriteMutation::Add {
            record: record("duplicate", "beta"),
        },
    );
    assert_eq!(port.capture_count(), 1, "duplicate reveal never captures");
    // A distinct literal spelling shares this fixture's native identity.
    saved.place = record("unused", "alpha").place;
    mutate(&mut ws, FavoriteMutation::Edit { record: saved });
    assert_eq!(port.capture_count(), 2, "target edit captures");
    let fresh = FavoriteStateStore::for_favorites(&store)
        .load()
        .expect("state");
    assert_eq!(
        fresh
            .favorite
            .iter()
            .find(|r| r.id == "beta")
            .expect("state record")
            .identity
            .as_ref(),
        Some(&identity())
    );
    assert_eq!(
        pane_state(&ws),
        panes,
        "saving/capturing never navigates or changes history"
    );
}

fn pane_state(ws: &Workspace) -> serde_json::Value {
    serde_json::json!([PaneSide::Left, PaneSide::Right].map(|side| ws.column(side).tabs().iter().map(|tab|
        serde_json::json!({"id":tab.id().get(), "route":tab.route(), "back":tab.history().back(), "forward":tab.history().forward()})
    ).collect::<Vec<_>>()))
}

#[test]
fn favorite_health_setting_capture_gate_suppresses_only_health_when_clear_fails() {
    let (dir, _store, mut ws, port) = setup(true);
    let state = ws.favorite_state_store().expect("state").clone();
    let document = FavoriteStateDocument {
        health_epoch: i64::MAX as u64,
        ..Default::default()
    };
    std::fs::write(state.path(), toml::to_string(&document).expect("state"))
        .expect("exhausted epoch");
    let refreshed = ws.prepare_favorites_refresh().expect("refresh").perform();
    ws.finish_favorite_write(refreshed).expect("refreshed");
    let settings = crate::SettingsStore::at(dir.path().join("settings.toml"));
    settings
        .save(&crate::Settings::default())
        .expect("settings");
    ws.set_settings_store(settings.clone());
    let gate = IdentityGate::new();
    port.script_capture(
        native_alpha(&ws),
        FakeIdentityStep::gated(
            Ok(IdentityCapture::Captured(identity())),
            gate.clone(),
            false,
        ),
    );
    start_open(&mut ws, 100);
    entered(&gate);
    let command =
        serde_json::from_value(serde_json::json!({"UpdateSettings":{"record_health":false}}))
            .expect("typed settings");
    let work = ws
        .prepare_favorite_health_settings(&command)
        .expect("prepare")
        .expect("work");
    let shared = std::sync::Mutex::new(ws);
    let worker = std::thread::spawn(move || work.perform());
    let until = Instant::now() + Duration::from_secs(5);
    while settings.load().expect("settings").favorites.record_health {
        assert!(
            Instant::now() < until,
            "off preference must persist before the blocked clear"
        );
        std::thread::yield_now();
    }
    {
        let mut ws = shared
            .try_lock()
            .expect("settings never owns Workspace during capture");
        assert!(ws
            .cached_favorite_state("alpha")
            .is_none_or(|record| record.health.is_none()));
        ws.navigate(PaneSide::Right, path("/left"))
            .expect("unrelated navigation");
        // An overlapping ordinary update must preserve the persisted false barrier.
        let update = serde_json::from_value(serde_json::json!({"UpdateSettings":{"theme":"dark"}}))
            .expect("ordinary settings");
        let work = ws
            .prepare_favorite_health_settings(&update)
            .expect("prepare ordinary")
            .expect("work");
        drop(ws);
        let outcome = work.perform();
        shared
            .lock()
            .expect("workspace")
            .finish_favorite_health_settings(outcome)
            .expect("ordinary save");
    }
    assert!(
        !settings
            .load()
            .expect("false barrier")
            .favorites
            .record_health
    );
    assert_eq!(
        settings.load().expect("theme").ui.theme,
        crate::ThemeChoice::Dark
    );
    gate.release();
    let outcome = worker.join().expect("settings worker returned");
    let mut ws = shared.into_inner().expect("workspace");
    assert!(
        ws.finish_favorite_health_settings(outcome).is_err(),
        "exhaustion is an honest failed clear"
    );
    settle(&mut ws);
    let loaded = state.load().expect("fresh state");
    assert!(
        loaded.health_enabled,
        "the durable clear failed; local suppression must carry this case"
    );
    assert_eq!(loaded.health_epoch, document.health_epoch);
    assert!(
        loaded.favorite[0].identity.is_some(),
        "health-off must not cancel valid capture"
    );
    assert_eq!(
        ws.cached_favorite_state("alpha")
            .and_then(|record| record.identity.as_ref()),
        loaded.favorite[0].identity.as_ref(),
        "failed clear cannot drop a valid identity cache completion"
    );
    assert!(
        loaded.favorite[0].health.is_none(),
        "optional capture health cannot publish under the old on-disk epoch"
    );
    for n in 101..106 {
        open_and_capture(&mut ws, &port, n);
    }
    assert_eq!(port.capture_count(), 6, "five real off opens still capture");
    assert!(state.load().expect("state").favorite[0].health.is_none());
    let enable =
        serde_json::from_value(serde_json::json!({"UpdateSettings":{"record_health":true}}))
            .expect("enable");
    let work = ws
        .prepare_favorite_health_settings(&enable)
        .expect("prepare")
        .expect("work");
    assert!(ws.finish_favorite_health_settings(work.perform()).is_err());
    assert!(
        !settings
            .load()
            .expect("failed enable stays off")
            .favorites
            .record_health
    );
}

#[test]
fn favorite_health_setting_older_enable_cannot_overwrite_newer_failed_disable() {
    let (dir, _original, mut ws, _port) = setup(true);
    let store = crate::FavoriteStore::at(dir.path().join("overlap.toml"));
    store
        .mutate(
            None,
            FavoriteMutation::Add {
                record: record("alpha", "alpha"),
            },
        )
        .expect("favorite");
    let runtime = Arc::new(crate::favorite_health_recorder::tests::GatedRuntime::new());
    let state = FavoriteStateStore::for_favorites(&store).with_runtime(runtime.clone());
    let document = FavoriteStateDocument {
        health_enabled: false,
        health_epoch: (i64::MAX as u64) - 1,
        ..Default::default()
    };
    std::fs::write(state.path(), toml::to_string(&document).expect("state")).expect("header");
    ws.favorite_health.attach(state.clone());
    ws.attach_hotlist_store(store).expect("attach");
    let settings = crate::SettingsStore::at(dir.path().join("overlap-settings.toml"));
    let mut preferences = crate::Settings::default();
    preferences.favorites.record_health = false;
    settings.save(&preferences).expect("off");
    ws.set_settings_store(settings.clone());
    settle(&mut ws);
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(state.lock_path())
        .expect("lock");
    lock.lock().expect("hold OS lock");
    let enable =
        serde_json::from_value(serde_json::json!({"UpdateSettings":{"record_health":true}}))
            .expect("enable");
    let work = ws
        .prepare_favorite_health_settings(&enable)
        .expect("prepare")
        .expect("work");
    let older = std::thread::spawn(move || work.perform());
    runtime.wait();
    let disable = serde_json::from_value(
        serde_json::json!({"UpdateSettings":{"record_health":false,"theme":"dark"}}),
    )
    .expect("disable");
    let work = ws
        .prepare_favorite_health_settings(&disable)
        .expect("prepare")
        .expect("work");
    let newer = std::thread::spawn(move || work.perform());
    let until = Instant::now() + Duration::from_secs(5);
    while settings.load().expect("preferences").ui.theme != crate::ThemeChoice::Dark {
        assert!(
            Instant::now() < until,
            "newer Disable saved while older Enable waits outside prefs gate"
        );
        std::thread::yield_now();
    }
    lock.unlock().expect("release actual state lock");
    runtime.release();
    assert!(
        ws.finish_favorite_health_settings(older.join().expect("old enable"))
            .is_err(),
        "superseded Enable must refuse durable true"
    );
    assert!(
        ws.finish_favorite_health_settings(newer.join().expect("new disable"))
            .is_err(),
        "epoch exhaustion refuses the newer clear honestly"
    );
    let loaded = settings.load().expect("durable preferences");
    assert!(
        !loaded.favorites.record_health,
        "older completion cannot overwrite the newer false restart barrier"
    );
    assert_eq!(
        loaded.ui.theme,
        crate::ThemeChoice::Dark,
        "unrelated new preference survives"
    );
    assert_eq!(state.load().expect("state").health_epoch, i64::MAX as u64);
}

#[test]
fn favorite_health_setting_legacy_gate_refuses_without_mutation() {
    let (dir, _store, mut ws, _port) = setup(true);
    let store = crate::SettingsStore::at(dir.path().join("settings.toml"));
    store.save(&crate::Settings::default()).expect("settings");
    ws.set_settings_store(store.clone());
    let before = std::fs::read(store.path()).expect("before");
    let gate = ws.favorite_health.settings_gate.clone();
    let _owned = gate.lock().expect("another settings owner");
    let command =
        serde_json::from_value(serde_json::json!({"Execute":{"id":"ui.theme_cycle","args":null}}))
            .expect("real legacy command");
    let registry = crate::build_registry().expect("registry");
    let error = crate::handle_command(&mut ws, &registry, command)
        .expect_err("legacy helper cannot bypass a busy settings owner");
    assert_eq!(error.kind, quickthorn_api::ApiErrorKind::SettingsIo);
    assert_eq!(
        std::fs::read(store.path()).expect("after"),
        before,
        "a refused legacy update changes no setting"
    );
}

#[test]
fn favorite_health_setting_capture_failure_cannot_fallback_to_suppressed_health() {
    let (dir, _store, mut ws, port) = setup(true);
    open_and_capture(&mut ws, &port, 201);
    let state = ws.favorite_state_store().expect("state").clone();
    let mut before = state.load().expect("initial identity and health");
    before.health_epoch = i64::MAX as u64;
    std::fs::write(state.path(), toml::to_string(&before).expect("header"))
        .expect("exhausted header");
    let refreshed = ws.prepare_favorites_refresh().expect("refresh").perform();
    ws.finish_favorite_write(refreshed).expect("refreshed");
    let settings = crate::SettingsStore::at(dir.path().join("settings.toml"));
    settings
        .save(&crate::Settings::default())
        .expect("settings");
    ws.set_settings_store(settings.clone());
    ws.set_favorite_health_day_source(Arc::new(|| FavoriteStateDay::parse("2026-11-15")));
    let gate = IdentityGate::new();
    port.script_capture(
        native_alpha(&ws),
        FakeIdentityStep::gated(
            Err(IdentityError::Io(std::io::ErrorKind::PermissionDenied)),
            gate.clone(),
            false,
        ),
    );
    start_open(&mut ws, 202);
    entered(&gate);
    let disable =
        serde_json::from_value(serde_json::json!({"UpdateSettings":{"record_health":false}}))
            .expect("disable");
    let work = ws
        .prepare_favorite_health_settings(&disable)
        .expect("prepare")
        .expect("work");
    let worker = std::thread::spawn(move || work.perform());
    let until = Instant::now() + Duration::from_secs(5);
    while settings
        .load()
        .expect("off barrier")
        .favorites
        .record_health
    {
        assert!(
            Instant::now() < until,
            "off is saved before the blocked clear"
        );
        std::thread::yield_now();
    }
    gate.release();
    assert!(ws
        .finish_favorite_health_settings(worker.join().expect("worker"))
        .is_err());
    settle(&mut ws);
    let loaded = state.load().expect("state");
    assert_eq!(
        loaded.favorite[0].health, before.favorite[0].health,
        "capture failure cannot publish the later day's fallback success after Disable"
    );
    assert_eq!(loaded.favorite[0].identity, before.favorite[0].identity);
    assert_eq!(
        loaded.favorite[0].captured_order,
        before.favorite[0].captured_order
    );
    assert!(ws
        .cached_favorite_state("alpha")
        .expect("cached identity")
        .health
        .is_none());
    assert_eq!(
        port.capture_count(),
        2,
        "Disable does not cancel the already admitted physical capture"
    );
}

#[test]
fn favorite_health_setting_stale_ordinary_finish_keeps_current_health() {
    let (dir, _store, mut ws, _port) = setup(true);
    let settings = crate::SettingsStore::at(dir.path().join("settings.toml"));
    settings
        .save(&crate::Settings::default())
        .expect("settings");
    ws.set_settings_store(settings);
    let registry = crate::build_registry().expect("registry");
    let ordinary = serde_json::from_value(serde_json::json!({"UpdateSettings":{"theme":"dark"}}))
        .expect("ordinary");
    let work = ws
        .prepare_favorite_health_settings(&ordinary)
        .expect("prepare")
        .expect("work");
    let held = work.perform();
    for enabled in [false, true] {
        let command =
            serde_json::from_value(serde_json::json!({"UpdateSettings":{"record_health":enabled}}))
                .expect("toggle");
        crate::handle_command(&mut ws, &registry, command).expect("toggle completes");
    }
    open(&mut ws, 301);
    let current = ws
        .cached_favorite_state("alpha")
        .expect("record")
        .health
        .clone()
        .expect("new success");
    ws.finish_favorite_health_settings(held)
        .expect("older ordinary finish");
    assert_eq!(
        ws.cached_favorite_state("alpha")
            .expect("record")
            .health
            .as_ref(),
        Some(&current),
        "old suppressed token cannot erase the current cache"
    );
}

#[test]
fn favorite_health_setting_stale_navigation_finish_keeps_latest_durable_controls() {
    let (dir, _store, mut ws, _port) = setup(true);
    let settings = crate::SettingsStore::at(dir.path().join("settings.toml"));
    settings
        .save(&crate::Settings::default())
        .expect("settings");
    ws.set_settings_store(settings.clone());
    let older = serde_json::from_value(serde_json::json!({"UpdateSettings":{"record_recent_folders":false,"project_places":false}})).expect("older navigation");
    let work = ws
        .prepare_favorite_health_settings(&older)
        .expect("prepare")
        .expect("work");
    let held = work.perform();
    let newer = serde_json::from_value(
        serde_json::json!({"UpdateSettings":{"record_recent_folders":true,"project_places":true}}),
    )
    .expect("newer navigation");
    let work = ws
        .prepare_favorite_health_settings(&newer)
        .expect("prepare")
        .expect("work");
    ws.finish_favorite_health_settings(work.perform())
        .expect("newer finishes first");
    ws.finish_favorite_health_settings(held)
        .expect("older finish");
    assert!(
        settings
            .load()
            .expect("latest durable")
            .navigation
            .project_places
    );
    assert_ne!(
        ws.project_places_state(PaneSide::Left).status,
        quickthorn_api::ProjectPlacesStatus::Disabled,
        "older runtime finish cannot overwrite the latest enabled control"
    );
    // A later unrelated save must carry the latest complete navigation snapshot.
    let off = serde_json::from_value(serde_json::json!({"UpdateSettings":{"record_recent_folders":false,"project_places":false}})).expect("off navigation");
    let work = ws
        .prepare_favorite_health_settings(&off)
        .expect("prepare")
        .expect("work");
    let held_off = work.perform();
    let theme = serde_json::from_value(serde_json::json!({"UpdateSettings":{"theme":"light"}}))
        .expect("theme");
    let work = ws
        .prepare_favorite_health_settings(&theme)
        .expect("prepare")
        .expect("work");
    ws.finish_favorite_health_settings(work.perform())
        .expect("theme finish");
    assert_eq!(
        ws.project_places_state(PaneSide::Left).status,
        quickthorn_api::ProjectPlacesStatus::Disabled,
        "latest unrelated snapshot must still apply a preceding navigation change"
    );
    ws.finish_favorite_health_settings(held_off)
        .expect("old off finish");
}

#[test]
fn favorite_health_setting_failed_off_settings_load_then_explicit_true_resets_safely() {
    let (dir, _store, mut ws, _port) = setup(true);
    open(&mut ws, 401);
    let state = ws.favorite_state_store().expect("state").clone();
    let before = state.load().expect("existing history");
    let settings = crate::SettingsStore::at(dir.path().join("settings.toml"));
    std::fs::write(settings.path(), "malformed settings").expect("malformed fixture");
    ws.set_settings_store(settings.clone());
    let registry = crate::build_registry().expect("registry");
    let disable =
        serde_json::from_value(serde_json::json!({"UpdateSettings":{"record_health":false}}))
            .expect("disable");
    assert!(crate::handle_command(&mut ws, &registry, disable).is_err());
    assert!(ws
        .cached_favorite_state("alpha")
        .expect("record")
        .health
        .is_none());
    settings
        .save(&crate::Settings::default())
        .expect("repair to true");
    let enable =
        serde_json::from_value(serde_json::json!({"UpdateSettings":{"record_health":true}}))
            .expect("enable");
    crate::handle_command(&mut ws, &registry, enable).expect("explicit repaired enable");
    let enabled = state.load().expect("fresh state");
    assert!(
        enabled.health_epoch > before.health_epoch,
        "local pending off requires a safe fresh epoch even when repaired disk preference is true"
    );
    assert!(enabled.favorite[0].health.is_none());
    assert_eq!(enabled.favorite[0].identity, before.favorite[0].identity);
    ws.set_favorite_health_day_source(Arc::new(|| FavoriteStateDay::parse("2026-11-15")));
    open(&mut ws, 402);
    assert_eq!(
        state.load().expect("new actual success").favorite[0]
            .health
            .as_ref()
            .expect("health")
            .last_success,
        Some(FavoriteStateDay::parse("2026-11-15").expect("day"))
    );
}
