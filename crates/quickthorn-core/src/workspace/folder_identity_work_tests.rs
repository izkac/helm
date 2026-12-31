//! F7 task 2.5: the real Workspace owns the physical identity-resolution slot.
use super::folder_identity_work::{
    IdentityAdmissionError, IdentityRequest, IdentityWorkOutcome, IdentityWorkStatus,
};
use super::*;
use crate::clock::test_support::LocalTestClock;
use quickthorn_platform::folder_identity::{
    FakeFolderIdentity, FakeIdentityPlacement, FakeIdentityStep, FolderIdentity,
    FolderIdentityPort, IdentityBudget, IdentityCancelToken, IdentityCapture, IdentityError,
    IdentityGate, IdentityPlatform, IdentityResolution,
};
use quickthorn_testkit::FakeVfs;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

fn until(mut ready: impl FnMut() -> bool) {
    let guard = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(Instant::now() < guard, "identity harness did not settle");
        std::thread::yield_now();
    }
}

fn entered(gate: &IdentityGate) {
    let gate = gate.clone();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        gate.wait_until_entered();
        let _ = tx.send(());
    });
    rx.recv_timeout(Duration::from_secs(30))
        .expect("worker entered Fake");
}

fn workspace() -> (Arc<Mutex<Workspace>>, Arc<LocalTestClock>) {
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(
            FakeVfs::builder()
                .dir("/a")
                .file("/a/mark", 7)
                .dir("/b")
                .build()
                .with_kind(quickthorn_vfs::ProviderKind::Local),
        ),
    );
    let clock = Arc::new(LocalTestClock::new());
    let mut ws = Workspace::new_with_clock(
        mounts,
        VPath::parse("/a").unwrap(),
        VPath::parse("/b").unwrap(),
        clock.clone(),
    )
    .unwrap();
    until(|| {
        [PaneSide::Left, PaneSide::Right].into_iter().all(|side| {
            ws.column(side)
                .active()
                .file()
                .unwrap()
                .session()
                .is_complete()
        })
    });
    ws.select_all().unwrap();
    assert!(!ws
        .column(PaneSide::Left)
        .active()
        .file()
        .unwrap()
        .selection()
        .is_empty());
    let old_route = ws.column(PaneSide::Right).active().route();
    ws.column_mut(PaneSide::Left)
        .active_mut()
        .seed_history(vec![old_route.clone()], vec![old_route]);
    (Arc::new(Mutex::new(ws)), clock)
}

fn saved_store(ws: &Arc<Mutex<Workspace>>) -> (tempfile::TempDir, PathBuf, Vec<u8>) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("favorites.json");
    let store = crate::HotlistStore::at(&path);
    store
        .upsert("Saved fixture", VPath::parse("/a").unwrap())
        .unwrap();
    ws.lock().unwrap().attach_hotlist_store(store).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    (dir, path, bytes)
}

fn domain(ws: &Workspace) -> serde_json::Value {
    let tabs = [PaneSide::Left, PaneSide::Right].map(|side| {
        ws.column(side)
            .tabs()
            .iter()
            .map(|tab| {
                let file = tab.file().unwrap();
                let mut marks: Vec<_> = file
                    .selection()
                    .iter()
                    .map(|id| format!("{id:?}"))
                    .collect();
                marks.sort_unstable();
                serde_json::json!({
                    "id": tab.id().get(), "route": tab.route(),
                    "back": tab.history().back(), "forward": tab.history().forward(),
                    "cursor": format!("{:?}", file.cursor()), "marks": marks,
                })
            })
            .collect::<Vec<_>>()
    });
    serde_json::json!({
        "tabs": tabs,
        "favorites": ws.hotlist().entries(), "revision": ws.hotlist().revision(),
    })
}

fn fixture(tag: u8) -> (FakeFolderIdentity, IdentityRequest, PathBuf) {
    let fake = FakeFolderIdentity::new();
    let identity =
        FolderIdentity::new(IdentityPlatform::Windows, &[1; 8], &[tag; 16], None).unwrap();
    let root = if cfg!(windows) {
        PathBuf::from("C:\\identity-fixture")
    } else {
        PathBuf::from("/identity-fixture")
    };
    let recorded_path = root.join(format!("old-{tag}"));
    let candidate = root.join(format!("new-{tag}"));
    fake.set_volume(&root, &identity, true);
    fake.insert_folder(
        &candidate,
        identity.clone(),
        FakeIdentityPlacement::Ordinary,
    );
    (
        fake,
        IdentityRequest {
            intent: "reusable-intent".into(),
            recorded_path,
            identity,
            timeout: Duration::from_secs(60),
        },
        candidate,
    )
}

fn start(
    ws: &Arc<Mutex<Workspace>>,
    fake: &FakeFolderIdentity,
    request: IdentityRequest,
) -> super::folder_identity_work::IdentityJobId {
    let mut ws = ws.lock().unwrap();
    ws.folder_work.identity.port = Arc::new(fake.clone());
    ws.begin_identity_resolution(request).unwrap()
}

fn returned(ws: &Arc<Mutex<Workspace>>) {
    until(|| {
        ws.lock()
            .unwrap()
            .folder_work
            .identity
            .physical
            .as_ref()
            .is_none_or(|p| p.worker.is_finished())
    });
}

fn retired(ws: &Arc<Mutex<Workspace>>) {
    until(|| {
        let mut ws = ws.lock().unwrap();
        ws.poll_folder_work();
        ws.folder_work.identity.physical.is_none()
    });
}

fn gated(
    fake: &FakeFolderIdentity,
    request: &IdentityRequest,
    candidate: &Path,
    cooperative: bool,
) -> IdentityGate {
    let gate = IdentityGate::new();
    fake.script_resolve(
        &request.recorded_path,
        FakeIdentityStep::gated(
            Ok(IdentityResolution::Found {
                path: candidate.to_owned(),
            }),
            gate.clone(),
            cooperative,
        ),
    );
    gate
}

#[test]
fn identity_worker_timeout_keeps_physical_slot_and_real_workspace_mutex_available() {
    let (ws, clock) = workspace();
    let (_dir, store_path, store_bytes) = saved_store(&ws);
    let (fake, request, candidate) = fixture(3);
    let gate = gated(&fake, &request, &candidate, false);
    let job = start(&ws, &fake, request.clone());
    entered(&gate);
    let before = {
        let mut locked = ws
            .try_lock()
            .expect("native work must not retain Workspace");
        super::commands::build_registry()
            .unwrap()
            .dispatch(&mut locked, "panel.switch", serde_json::Value::Null)
            .unwrap();
        assert_eq!(locked.active_side(), PaneSide::Right);
        domain(&locked)
    };
    clock.advance(Duration::from_secs(2));
    {
        let mut locked = ws
            .try_lock()
            .expect("poll must not await the native call or completion lock");
        locked.poll_folder_work();
        assert_eq!(
            locked.identity_resolution_status(job),
            Some(IdentityWorkStatus::Complete(IdentityWorkOutcome::TimedOut))
        );
        assert_eq!(domain(&locked), before);
        assert_eq!(
            locked.begin_identity_resolution(request.clone()),
            Err(IdentityAdmissionError::Busy)
        );
        assert_eq!(fake.resolve_count(), 1);
    }
    gate.release();
    retired(&ws);
    let mut locked = ws.lock().unwrap();
    assert_eq!(
        locked.identity_resolution_status(job),
        Some(IdentityWorkStatus::Complete(IdentityWorkOutcome::TimedOut))
    );
    assert_eq!(domain(&locked), before);
    assert_eq!(std::fs::read(store_path).unwrap(), store_bytes);
}

#[test]
fn identity_worker_cancellation_is_terminal_busy_and_intent_reuse_cannot_accept_old_candidate() {
    let (ws, _) = workspace();
    let (_dir, store_path, store_bytes) = saved_store(&ws);
    let (fake, request, old_candidate) = fixture(4);
    let gate = gated(&fake, &request, &old_candidate, false);
    let job = start(&ws, &fake, request.clone());
    entered(&gate);
    let before = domain(&ws.lock().unwrap());
    {
        let mut locked = ws.lock().unwrap();
        locked.cancel_folder_work(&request.intent).unwrap();
        assert_eq!(
            locked.identity_resolution_status(job),
            Some(IdentityWorkStatus::Complete(IdentityWorkOutcome::Cancelled))
        );
        assert_eq!(
            locked.begin_identity_resolution(request.clone()),
            Err(IdentityAdmissionError::Busy)
        );
        assert_eq!(domain(&locked), before);
    }
    gate.release();
    // No poll before admitting again: admission itself must retire the old physical call.
    returned(&ws);
    let (new_fake, new_request, new_candidate) = fixture(9);
    assert_ne!(old_candidate, new_candidate);
    let next = start(&ws, &new_fake, new_request);
    assert_ne!(
        job, next,
        "internal job identity must not reuse the user intent"
    );
    returned(&ws);
    let mut locked = ws.lock().unwrap();
    locked.poll_folder_work();
    assert_eq!(
        locked.identity_resolution_status(next),
        Some(IdentityWorkStatus::Complete(IdentityWorkOutcome::Port(Ok(
            IdentityResolution::Found {
                path: new_candidate
            }
        ))))
    );
    assert_eq!(
        locked.identity_resolution_status(job),
        Some(IdentityWorkStatus::Complete(IdentityWorkOutcome::Cancelled))
    );
    assert_eq!(domain(&locked), before);
    assert_eq!(std::fs::read(store_path).unwrap(), store_bytes);
}

#[test]
fn identity_worker_cooperative_cancel_wakes_gate_and_releases_only_after_return() {
    let (ws, _) = workspace();
    let (fake, request, candidate) = fixture(5);
    let gate = gated(&fake, &request, &candidate, true);
    let job = start(&ws, &fake, request.clone());
    entered(&gate);
    ws.lock()
        .unwrap()
        .cancel_folder_work(&request.intent)
        .unwrap();
    retired(&ws); // The gate was never released by the test.
    assert_eq!(
        ws.lock().unwrap().identity_resolution_status(job),
        Some(IdentityWorkStatus::Complete(IdentityWorkOutcome::Cancelled))
    );
}

#[test]
fn identity_worker_timely_completion_polled_after_deadline_keeps_actual_result() {
    let (ws, clock) = workspace();
    let (fake, request, candidate) = fixture(6);
    let job = start(&ws, &fake, request);
    returned(&ws);
    clock.advance(Duration::from_secs(20));
    let mut locked = ws.lock().unwrap();
    locked.poll_folder_work();
    assert_eq!(
        locked.identity_resolution_status(job),
        Some(IdentityWorkStatus::Complete(IdentityWorkOutcome::Port(Ok(
            IdentityResolution::Found { path: candidate }
        ))))
    );
}

#[test]
fn identity_worker_late_physical_completion_is_timeout_even_before_first_poll() {
    let (ws, clock) = workspace();
    let (fake, request, candidate) = fixture(7);
    let gate = gated(&fake, &request, &candidate, false);
    let job = start(&ws, &fake, request);
    entered(&gate);
    clock.advance(Duration::from_secs(2));
    gate.release();
    returned(&ws);
    let mut locked = ws.lock().unwrap();
    locked.poll_folder_work();
    assert_eq!(
        locked.identity_resolution_status(job),
        Some(IdentityWorkStatus::Complete(IdentityWorkOutcome::TimedOut))
    );
}

#[test]
fn identity_worker_preserves_shorter_deadline_and_caps_native_budget() {
    for supplied in [Duration::from_secs(60), Duration::from_millis(25)] {
        let (ws, clock) = workspace();
        let expected = supplied.min(if cfg!(target_os = "linux") {
            Duration::from_millis(500)
        } else {
            Duration::from_secs(2)
        });
        // Inspect the native budget without depending on the worker getting
        // scheduled before that real-time budget expires.
        let (report_budget, native_budget) = mpsc::sync_channel(1);
        let (release_worker, wait_for_release) = mpsc::channel();
        let job = ws
            .lock()
            .unwrap()
            .start_identity_work("budget-fixture".into(), supplied, move |_, budget, _| {
                let _ = report_budget.send(budget.timeout());
                let _ = wait_for_release.recv();
                IdentityWorkOutcome::Port(Ok(IdentityResolution::NotFound {
                    limited_coverage: false,
                }))
            })
            .unwrap();
        assert_eq!(
            native_budget
                .recv_timeout(Duration::from_secs(30))
                .expect("worker reported its native budget"),
            expected
        );
        clock.advance(expected - Duration::from_nanos(1));
        assert_eq!(
            ws.lock().unwrap().identity_resolution_status(job),
            Some(IdentityWorkStatus::Pending)
        );
        clock.advance(Duration::from_nanos(1));
        assert_eq!(
            ws.lock().unwrap().identity_resolution_status(job),
            Some(IdentityWorkStatus::Complete(IdentityWorkOutcome::TimedOut))
        );
        release_worker.send(()).unwrap();
        retired(&ws);
    }
}

#[test]
fn identity_worker_new_activation_cancels_resolution_without_identity_io() {
    let (ws, _) = workspace();
    let (fake, request, candidate) = fixture(10);
    let gate = gated(&fake, &request, &candidate, false);
    let job = start(&ws, &fake, request);
    entered(&gate);
    let mut locked = ws.lock().unwrap();
    let args = quickthorn_api::FolderOpenArgs {
        destination: quickthorn_api::FolderResolveArgs {
            target: Some(crate::favorite_local_target(&VPath::parse("/a").unwrap())),
            project: None,
            dynamic_resolution: None,
            favorite_id: None,
            path: None,
            source: Default::default(),
            context: None,
            side: None,
        },
        context: locked.capture_folder_context(None),
        intent: "new-activation".into(),
        generation: 1,
        mode: quickthorn_api::FolderOpenMode::Current,
        existing_tab: None,
        expected: None,
        alias_expectation: None,
    };
    assert_eq!(
        locked.begin_folder_open(args).unwrap().status,
        quickthorn_api::FolderWorkStatus::Unchanged
    );
    assert_eq!(
        locked.identity_resolution_status(job),
        Some(IdentityWorkStatus::Complete(IdentityWorkOutcome::Cancelled))
    );
    assert_eq!(fake.resolve_count(), 1);
    assert_eq!(fake.capture_count(), 0);
    drop(locked);
    gate.release();
    retired(&ws);
}

#[test]
fn identity_worker_replaying_same_activation_keeps_its_resolution_alive() {
    let (ws, _) = workspace();
    let (fake, request, candidate) = fixture(14);
    let args = {
        let mut locked = ws.lock().unwrap();
        let args = quickthorn_api::FolderOpenArgs {
            destination: quickthorn_api::FolderResolveArgs {
                target: Some(crate::favorite_local_target(&VPath::parse("/a").unwrap())),
                project: None,
                dynamic_resolution: None,
                favorite_id: None,
                path: None,
                source: Default::default(),
                context: None,
                side: None,
            },
            context: locked.capture_folder_context(None),
            intent: request.intent.clone(),
            generation: 1,
            mode: quickthorn_api::FolderOpenMode::Current,
            existing_tab: None,
            expected: None,
            alias_expectation: None,
        };
        assert_eq!(
            locked.begin_folder_open(args.clone()).unwrap().status,
            quickthorn_api::FolderWorkStatus::Unchanged
        );
        args
    };
    let gate = gated(&fake, &request, &candidate, false);
    let job = start(&ws, &fake, request);
    entered(&gate);
    let (status, before, after) = {
        let mut locked = ws.lock().unwrap();
        let before = domain(&locked);
        assert_eq!(
            locked.begin_folder_open(args).unwrap().status,
            quickthorn_api::FolderWorkStatus::Unchanged
        );
        (
            locked.identity_resolution_status(job),
            before,
            domain(&locked),
        )
    };
    gate.release();
    retired(&ws);
    assert_eq!(
        status,
        Some(IdentityWorkStatus::Pending),
        "an idempotent replay is not a newer activation"
    );
    assert_eq!(before, after);
    assert_eq!(fake.resolve_count(), 1);
    assert_eq!(
        ws.lock().unwrap().identity_resolution_status(job),
        Some(IdentityWorkStatus::Complete(IdentityWorkOutcome::Port(Ok(
            IdentityResolution::Found { path: candidate }
        ))))
    );
}

struct FailedPort;
impl FolderIdentityPort for FailedPort {
    fn capture(
        &self,
        _: &Path,
        _: &IdentityCancelToken,
    ) -> std::result::Result<IdentityCapture, IdentityError> {
        panic!("unexpected capture")
    }
    fn resolve(
        &self,
        _: &Path,
        _: &FolderIdentity,
        _: &IdentityBudget,
        _: &IdentityCancelToken,
    ) -> std::result::Result<IdentityResolution, IdentityError> {
        panic!("native worker failed")
    }
}

#[test]
fn identity_worker_unwind_reports_failure_and_releases_slot() {
    let (ws, _) = workspace();
    let (_, request, _) = fixture(11);
    let job = {
        let mut locked = ws.lock().unwrap();
        locked.folder_work.identity.port = Arc::new(FailedPort);
        locked.begin_identity_resolution(request).unwrap()
    };
    retired(&ws);
    assert_eq!(
        ws.lock().unwrap().identity_resolution_status(job),
        Some(IdentityWorkStatus::Complete(
            IdentityWorkOutcome::WorkerFailed
        ))
    );
    let (fake, request, candidate) = fixture(12);
    let next = start(&ws, &fake, request);
    retired(&ws);
    assert_eq!(
        ws.lock().unwrap().identity_resolution_status(next),
        Some(IdentityWorkStatus::Complete(IdentityWorkOutcome::Port(Ok(
            IdentityResolution::Found { path: candidate }
        ))))
    );
}

#[test]
fn identity_worker_drop_detaches_blocked_call_without_retaining_workspace() {
    let (ws, _) = workspace();
    let (fake, request, candidate) = fixture(13);
    let gate = gated(&fake, &request, &candidate, false);
    start(&ws, &fake, request);
    entered(&gate);
    let weak = Arc::downgrade(&ws);
    let worker_port = Arc::downgrade(&ws.lock().unwrap().folder_work.identity.port);
    let (tx, rx) = mpsc::channel();
    let dropper = std::thread::spawn(move || {
        drop(ws);
        tx.send(()).unwrap();
    });
    rx.recv_timeout(Duration::from_secs(30))
        .expect("Workspace drop must not join a blocked worker");
    assert!(weak.upgrade().is_none());
    gate.release();
    dropper.join().unwrap();
    until(|| worker_port.upgrade().is_none());
}
