#![allow(clippy::expect_used)]
use super::*;
use quickthorn_api::{
    FavoriteMutation, FavoriteRecord, FavoriteTarget, PaneSide, PlaceOpenOutcome,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::MountTable;
use std::time::Duration;

#[test]
fn ordinary_connection_leader_keeps_typed_deadline_for_actual_favorite_follower() {
    let dir = tempfile::tempdir().expect("directory");
    let store = crate::FavoriteStore::at(dir.path().join("fav.toml"));
    let target = FavoriteTarget::SavedConnection {
        connection_id: "saved".into(),
        relative_path: "target".into(),
    };
    let record = FavoriteRecord::folder("follower", "Follower", target.clone());
    store
        .mutate(
            None,
            FavoriteMutation::Add {
                record: record.clone(),
            },
        )
        .expect("favorite");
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
        VPath::parse("/left").expect("left"),
        VPath::parse("/right").expect("right"),
    )
    .expect("workspace");
    ws.attach_hotlist_store(store.clone()).expect("attach");
    ws.favorite_health_flush_handle()
        .expect("writer")
        .flush(Duration::from_secs(30))
        .expect("boot");
    ws.poll_favorite_health_cache();
    let args: FolderOpenArgs = serde_json::from_value(serde_json::json!({"intent":"favorite-follower", "context":ws.capture_folder_context(Some(PaneSide::Left)), "destination":{"target":target,"source":"favorites"}})).expect("follower arguments");
    let admission = ws.favorite_health_admission(&record);
    ws.track_place_health(
        admission,
        &[&PlaceOpenOutcome::PendingConnection {
            intent: args.intent.clone(),
            tab: None,
            connection_attempt: Some(7),
        }],
    );
    let failure = crate::ConnectionAttemptFailure::Deadline;
    ws.folder_work.connected.push_front((
        "ordinary-leader".into(),
        Err((
            7,
            super::super::connection_attempts::attempt_failure_core_error(&failure),
            crate::favorite_health::FavoriteFailureEvidence::from_connection(&failure),
        )),
    ));
    ws.folder_work.queued.push_back(Queued {
        args,
        after: Some("ordinary-leader".into()),
    });
    ws.feed_queued_folder_opens();
    ws.poll_favorite_health();
    ws.favorite_health_flush_handle()
        .expect("writer")
        .flush(Duration::from_secs(30))
        .expect("drain");
    let loaded = crate::favorite_state_store::FavoriteStateStore::for_favorites(&store)
        .load()
        .expect("state");
    assert_eq!(
        loaded
            .favorite
            .first()
            .expect("favorite follower outcome")
            .health
            .as_ref()
            .expect("health")
            .last_failure_cause,
        Some(quickthorn_api::FavoriteFailureCause::Unreachable)
    );
}
