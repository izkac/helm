//! The installed worker callback must publish recorded observations to an idle shell.
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use quickthorn_api::{
    Command, FavoriteMutation, FavoriteRecord, FavoriteTarget, Query, QueryResult,
};

use crate::{bridge, ShellState};

fn fixture() -> (tempfile::TempDir, tempfile::TempDir, Arc<ShellState>) {
    let root = tempfile::tempdir().expect("root");
    let stores = tempfile::tempdir().expect("stores");
    quickthorn_core::FavoriteStore::at(stores.path().join("hotlist.toml"))
        .mutate(
            None,
            FavoriteMutation::Add {
                record: FavoriteRecord::folder(
                    "remote",
                    "Offline favorite",
                    FavoriteTarget::SavedConnection {
                        connection_id: "missing".into(),
                        relative_path: String::new(),
                    },
                ),
            },
        )
        .expect("favorite");
    let state = Arc::new(crate::test_support::open_isolated(
        root.path(),
        stores.path(),
    ));
    (root, stores, state)
}
fn open(state: &ShellState, intent: &str) {
    let _ = bridge::dispatch(
        state,
        Command::Execute {
            binding_chord: None,
            id: "hotlist.go".into(),
            args: serde_json::json!({"id":"remote", "intent":intent}),
        },
    );
}
fn cached(state: &ShellState) -> quickthorn_api::HotlistWindow {
    let QueryResult::Hotlist(page) = bridge::ask(state, Query::hotlist()).expect("cached query")
    else {
        panic!("page")
    };
    page
}
fn subscribe(state: &Arc<ShellState>) -> mpsc::Receiver<quickthorn_api::HotlistWindow> {
    let (send, receive) = mpsc::channel();
    let weak = Arc::downgrade(state);
    state.set_favorites_notifier(Arc::new(move || {
        let state = weak.upgrade().expect("live shell");
        // Re-enter through the real query boundary: no workspace/writer lock may be held.
        send.send(cached(&state)).expect("subscriber");
    }));
    receive
}
#[test]
fn recorded_observation_worker_wakes_idle_shell_and_catches_pre_registration_completion() {
    for before_registration in [false, true] {
        let (_root, _stores, state) = fixture();
        let before = cached(&state);
        let writer =
            state.with_workspace(|ws, _, _| ws.favorite_health_flush_handle().expect("writer"));
        let receive = if before_registration {
            open(&state, "before-register");
            writer
                .flush(Duration::from_secs(5))
                .expect("completion before registration");
            subscribe(&state)
        } else {
            let receive = subscribe(&state);
            open(&state, "after-register");
            receive
        };
        let published = receive
            .recv_timeout(Duration::from_secs(5))
            .expect("worker must wake idle consumer");
        assert_eq!(
            published.revision, before.revision,
            "health never changes metadata revision"
        );
        assert_eq!(
            published.entries[0]
                .health
                .as_ref()
                .expect("recorded failure")
                .last_failure_cause,
            Some(quickthorn_api::FavoriteFailureCause::ConnectionMissing)
        );
        writer.flush(Duration::from_secs(5)).expect("drain");
    }
}

#[test]
fn recorded_observation_external_state_refresh_is_independent_of_cached_browsing() {
    use quickthorn_core::favorite_identity::FavoriteHealthTargetGuard;
    use quickthorn_core::favorite_state_store::{
        FavoriteHealthOutcome, FavoriteHealthUpdate, FavoriteStateDay, FavoriteStateStore,
    };
    let (_root, stores, state) = fixture();
    let receive = subscribe(&state);
    let before = cached(&state);
    let counts =
        state.with_workspace(|ws, _, _| ws.favorite_state_store().expect("state").io_counts());
    let identities = quickthorn_platform::folder_identity::FakeFolderIdentity::new();
    state.with_workspace(|ws, _, _| ws.set_folder_identity_port(Arc::new(identities.clone())));
    let external = FavoriteStateStore::for_favorites(&quickthorn_core::FavoriteStore::at(
        stores.path().join("hotlist.toml"),
    ));
    let record = FavoriteRecord::folder(
        "remote",
        "Offline favorite",
        FavoriteTarget::SavedConnection {
            connection_id: "missing".into(),
            relative_path: String::new(),
        },
    );
    external
        .record_health(FavoriteHealthUpdate {
            id: record.id.clone(),
            target_guard: FavoriteHealthTargetGuard::for_record(&record),
            day: FavoriteStateDay::parse("2026-11-14").expect("day"),
            epoch: 0,
            outcome: FavoriteHealthOutcome::Success,
        })
        .expect("external sidecar update");
    let reads = counts.reads();
    let writes = counts.write_attempts();
    for text in ["", "Offline", "no match"] {
        bridge::ask(
            &state,
            Query::FolderSearch {
                query: quickthorn_api::FolderSearchArgs {
                    text: text.into(),
                    ..Default::default()
                },
            },
        )
        .expect("cached search");
        bridge::ask(
            &state,
            Query::Favorite {
                id: "remote".into(),
            },
        )
        .expect("cached editor");
        assert_eq!(
            cached(&state),
            before,
            "queries must not refresh external observations"
        );
    }
    assert_eq!(
        counts.reads(),
        reads,
        "browsing performs zero sidecar reads"
    );
    assert_eq!(
        counts.write_attempts(),
        writes,
        "browsing performs zero state writes"
    );
    assert_eq!(identities.capture_count(), 0);
    assert_eq!(identities.resolve_count(), 0);
    assert!(
        crate::favorites_watch::observe(&state),
        "the independent external observer must publish equal-revision state changes"
    );
    let updated = receive
        .recv_timeout(Duration::from_secs(5))
        .expect("external invalidation");
    assert_eq!(updated.revision, before.revision);
    assert_eq!(
        updated.entries[0]
            .health
            .as_ref()
            .expect("external health")
            .last_success
            .as_deref(),
        Some("2026-11-14")
    );
    assert!(
        !crate::favorites_watch::observe(&state),
        "unchanged external state does not invalidate"
    );
    assert!(receive.try_recv().is_err());
}

#[test]
fn recorded_observation_unchanged_same_day_success_completion_does_not_invalidate() {
    let root = tempfile::tempdir().expect("root");
    let stores = tempfile::tempdir().expect("stores");
    let target = root.path().join("target");
    std::fs::create_dir(&target).expect("target");
    let store = quickthorn_core::FavoriteStore::at(stores.path().join("hotlist.toml"));
    store
        .upsert(
            "Local",
            quickthorn_vfs::VPath::from_os_path(&target).expect("target path"),
        )
        .expect("saved local");
    let state = Arc::new(crate::test_support::open_isolated(
        root.path(),
        stores.path(),
    ));
    let id = cached(&state).entries[0].id.clone();
    let receive = subscribe(&state);
    let writer =
        state.with_workspace(|ws, _, _| ws.favorite_health_flush_handle().expect("writer"));
    for intent in ["first-success", "unchanged-success"] {
        bridge::dispatch(
            &state,
            Command::Execute {
                binding_chord: None,
                id: "hotlist.go".into(),
                args: serde_json::json!({"id":id, "intent":intent, "mode":"new_tab"}),
            },
        )
        .expect("activate");
        state
            .with_workspace(|ws, _, _| ws.wait_folder_open(intent, Duration::from_secs(5)))
            .expect("navigation");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !state.with_workspace(|ws, _, _| {
            ws.column(quickthorn_api::PaneSide::Left)
                .active()
                .file()
                .expect("file")
                .session()
                .is_complete()
        }) {
            assert!(Instant::now() < deadline, "listing completion");
            std::thread::yield_now();
        }
        writer
            .flush(Duration::from_secs(5))
            .expect("complete worker");
        if intent == "first-success" {
            let mut seen = receive
                .recv_timeout(Duration::from_secs(5))
                .expect("first observed state");
            while seen.entries[0].health.is_none() {
                seen = receive
                    .recv_timeout(Duration::from_secs(5))
                    .expect("success health");
            }
            while receive.try_recv().is_ok() {}
        } else {
            assert!(
                receive.try_recv().is_err(),
                "unchanged success and identity must not emit a full refresh"
            );
        }
    }
}
