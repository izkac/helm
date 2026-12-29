//! `Query::RecoverySnapshot` in `bridge::ask_in_workspace` must observe a
//! settled remote tab's provider loss without issuing `Query::ListWindow`.
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    ConnectionAttemptWindow, EnumerationPhase, Event, PaneRoute, PaneSide, Query, QueryResult,
    RemoteRouteIdentity, UnavailableCause, VPathRepr,
};
use quickthorn_vfs::{
    Capabilities, ListOptions, ListingStream, Metadata, ProviderKind, VPath, VfsProvider,
};

struct RecoverableRemote {
    files: quickthorn_testkit::FakeVfs,
    lost: AtomicBool,
    recovery_reads: AtomicU32,
    list_calls: AtomicU32,
}

impl VfsProvider for RecoverableRemote {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Sftp
    }

    fn capabilities(&self) -> Capabilities {
        self.files.capabilities()
    }

    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
        self.files.metadata(path)
    }

    fn list(&self, path: &VPath, opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
        self.list_calls.fetch_add(1, Ordering::Relaxed);
        self.files.list(path, opts)
    }

    fn mkdir(&self, path: &VPath) -> quickthorn_vfs::Result<()> {
        self.files.mkdir(path)
    }

    fn lost_provider_signal(&self, _: &VPath) -> bool {
        self.recovery_reads.fetch_add(1, Ordering::Relaxed);
        self.lost.load(Ordering::Relaxed)
    }
}

fn active_right_route(state: &crate::ShellState) -> PaneRoute {
    match super::ask(state, Query::Workspace).expect("workspace snapshot") {
        QueryResult::Workspace(snapshot) => {
            snapshot
                .right
                .tabs
                .into_iter()
                .find(|tab| tab.tab == snapshot.right.active_tab)
                .expect("active right tab")
                .route
        }
        other => panic!("expected Workspace snapshot, got {other:?}"),
    }
}

#[test]
fn recovery_snapshot_polls_live_remote_recovery_without_list_window() {
    let root = tempfile::tempdir().expect("root");
    let stores = tempfile::tempdir().expect("stores");
    let state = crate::test_support::open_isolated(root.path(), stores.path());

    let remote = Arc::new(RecoverableRemote {
        files: quickthorn_testkit::FakeVfsBuilder::new()
            .file("/recent.zip", 3)
            .build(),
        lost: AtomicBool::new(false),
        recovery_reads: AtomicU32::new(0),
        list_calls: AtomicU32::new(0),
    });

    let right_tab = state.with_workspace(|ws, _, _| {
        let location = quickthorn_core::Location::sftp("fixture", "fixture.invalid", 22, "/");
        let path = VPath::from_os_path(&location.root).expect("remote path");
        ws.register_remote(location, remote.clone())
            .expect("register remote");
        ws.navigate_route(
            PaneSide::Right,
            PaneRoute::File {
                path: VPathRepr::from(path.display()),
                remote: Some(RemoteRouteIdentity::Sftp {
                    host: "fixture.invalid".into(),
                    port: 22,
                    username: "fixture".into(),
                    root: "/".into(),
                    relative_path: String::new(),
                }),
            },
        )
        .expect("navigate remote");
        ws.column(PaneSide::Right).active().id()
    });

    let settle_by = Instant::now() + Duration::from_secs(10);
    loop {
        let settled = matches!(
            super::ask(
                &state,
                Query::ListWindow {
                    tab: right_tab,
                    offset: 0,
                    len: 10,
                },
            )
            .expect("settle remote window"),
            QueryResult::Window(window) if window.enumeration_phase == EnumerationPhase::Complete
        );
        if settled {
            break;
        }
        assert!(Instant::now() < settle_by, "remote listing did not settle");
        std::thread::yield_now();
    }

    let events = state.subscribe();
    let _ = events.drain();

    // Healthy remote tab stays on PaneRoute::File when RecoverySnapshot polls.
    let list_calls_before_healthy = remote.list_calls.load(Ordering::Relaxed);
    let healthy_result = state
        .with_workspace(|ws, reg, km| {
            super::ask_in_workspace(
                ws,
                reg,
                km,
                Query::RecoverySnapshot {
                    window: ConnectionAttemptWindow::default(),
                },
            )
        })
        .expect("healthy recovery snapshot");
    assert!(matches!(healthy_result, QueryResult::RecoverySnapshot(_)));
    assert_eq!(
        remote.list_calls.load(Ordering::Relaxed),
        list_calls_before_healthy,
        "healthy recovery poll must not issue a listing read",
    );
    let healthy_route = active_right_route(&state);
    assert!(
        matches!(healthy_route, PaneRoute::File { .. }),
        "expected healthy tab to stay on PaneRoute::File, got {healthy_route:?}",
    );

    // Flip lost on the provider and call ask_in_workspace with Query::RecoverySnapshot
    // and NO ListWindow. The bridge must observe the loss and transition the tab.
    let _ = events.drain();
    let list_calls_before_lost = remote.list_calls.load(Ordering::Relaxed);
    let reads_before_lost = remote.recovery_reads.load(Ordering::Relaxed);
    remote.lost.store(true, Ordering::Relaxed);

    let lost_result = state
        .with_workspace(|ws, reg, km| {
            super::ask_in_workspace(
                ws,
                reg,
                km,
                Query::RecoverySnapshot {
                    window: ConnectionAttemptWindow::default(),
                },
            )
        })
        .expect("lost recovery snapshot");
    assert!(matches!(lost_result, QueryResult::RecoverySnapshot(_)));
    assert_eq!(
        remote.list_calls.load(Ordering::Relaxed),
        list_calls_before_lost,
        "recovery snapshot must observe provider loss without ListWindow",
    );
    assert!(
        remote.recovery_reads.load(Ordering::Relaxed) > reads_before_lost,
        "expected RecoverySnapshot to observe provider lost_provider_signal",
    );

    let route_after = active_right_route(&state);
    assert!(
        matches!(
            route_after,
            PaneRoute::Unavailable {
                cause: UnavailableCause::UnreachableHost,
                ..
            }
        ),
        "expected right tab to become Unavailable(UnreachableHost), got {route_after:?}",
    );

    // Another thread hands events out, so the event may still be on its way.
    let mut published = Vec::new();
    while !matches!(published.last(), Some(Event::RecoveryChanged { .. })) {
        let event = events
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|_| {
                panic!("expected Event::RecoveryChanged to be published, got {published:?}")
            });
        published.extend(quickthorn_core::to_api_event(event));
    }
}
