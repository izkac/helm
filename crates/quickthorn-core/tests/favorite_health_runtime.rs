#![allow(clippy::expect_used)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    FavoriteMutation, FavoriteRecord, FolderOpenMode, FolderWorkStatus, HotlistGoArgs, PaneSide,
};
use quickthorn_core::favorite_state_store::{FavoriteStateDay, FavoriteStateStore};
use quickthorn_core::{favorite_local_target, FavoriteStore, Workspace};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("path")
}
fn listing(ws: &Workspace) {
    let until = Instant::now() + Duration::from_secs(5);
    let session = ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file")
        .session();
    while !session.is_complete() {
        assert!(Instant::now() < until);
        std::thread::yield_now();
    }
}
fn setup() -> (tempfile::TempDir, FavoriteStore, Workspace) {
    setup_provider(Arc::new(
        FakeVfs::builder()
            .dir("/left")
            .dir("/right")
            .dir("/alpha")
            .build()
            .with_kind(quickthorn_vfs::ProviderKind::Local),
    ))
}
fn setup_provider(provider: Arc<FakeVfs>) -> (tempfile::TempDir, FavoriteStore, Workspace) {
    let dir = tempfile::tempdir().expect("directory");
    let store = FavoriteStore::at(dir.path().join("fav.toml"));
    store
        .mutate(
            None,
            FavoriteMutation::Add {
                record: FavoriteRecord::folder(
                    "alpha",
                    "Alpha",
                    favorite_local_target(&path("/alpha")),
                ),
            },
        )
        .expect("save");
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), provider);
    let mut ws = Workspace::new(mounts, path("/left"), path("/right")).expect("workspace");
    ws.attach_hotlist_store(store.clone()).expect("attach");
    flush(&mut ws);
    ws.set_favorite_health_day_source(Arc::new(|| FavoriteStateDay::parse("2026-11-13")));
    (dir, store, ws)
}
fn flush(ws: &mut Workspace) {
    ws.poll_folder_work();
    ws.favorite_health_flush_handle()
        .expect("writer")
        .flush(Duration::from_secs(30))
        .expect("bounded flush");
    ws.poll_favorite_health();
}
fn open(ws: &mut Workspace, n: usize) {
    let intent = format!("health-{n}");
    ws.begin_favorite_open(HotlistGoArgs {
        id: Some("alpha".into()),
        intent: Some(intent.clone()),
        mode: FolderOpenMode::NewTab,
        ..Default::default()
    })
    .expect("admitted");
    assert_eq!(
        ws.wait_folder_open(&intent, Duration::from_secs(5))
            .expect("open")
            .status,
        FolderWorkStatus::Opened
    );
    listing(ws);
    flush(ws);
}

#[test]
fn completed_favorite_opens_publish_once_and_invalidate_without_metadata_revision() {
    let (_dir, store, mut ws) = setup();
    let bytes = std::fs::read(store.path()).expect("metadata");
    let revision = ws.hotlist().revision();
    let before = ws.favorite_health_generation();
    let counts = ws.favorite_state_store().expect("state").io_counts();
    let writes = counts.publications();
    for n in 0..5 {
        open(&mut ws, n);
    }
    assert_eq!(counts.publications() - writes, 1);
    assert!(ws.favorite_health_generation() > before);
    let loaded = FavoriteStateStore::for_favorites(&store)
        .load()
        .expect("fresh state");
    assert_eq!(
        loaded.favorite[0]
            .health
            .as_ref()
            .expect("health")
            .last_success
            .as_ref()
            .expect("success")
            .as_str(),
        "2026-11-13"
    );
    assert_eq!(ws.cached_favorite_state("alpha"), loaded.favorite.first());
    assert_eq!(std::fs::read(store.path()).expect("metadata"), bytes);
    assert_eq!(ws.hotlist().revision(), revision);
}

#[test]
fn ordinary_navigation_and_noop_do_not_record_health() {
    let (_dir, store, mut ws) = setup();
    ws.navigate(PaneSide::Left, path("/alpha"))
        .expect("ordinary navigation");
    listing(&ws);
    flush(&mut ws);
    let result = ws
        .begin_favorite_open(HotlistGoArgs {
            id: Some("alpha".into()),
            ..Default::default()
        })
        .expect("same folder");
    assert_eq!(result.status, FolderWorkStatus::Unchanged);
    flush(&mut ws);
    assert!(!FavoriteStateStore::for_favorites(&store).path().exists());
}

#[test]
fn missing_favorite_records_typed_failure_without_failing_navigation_diagnostics() {
    let (_dir, store, mut ws) = setup();
    store
        .mutate(
            Some(&ws.hotlist().revision()),
            FavoriteMutation::Add {
                record: FavoriteRecord::folder(
                    "gone",
                    "Gone",
                    favorite_local_target(&path("/gone")),
                ),
            },
        )
        .expect("save missing");
    let refresh = ws.prepare_favorites_refresh().expect("refresh").perform();
    ws.finish_favorite_write(refresh).expect("cache refresh");
    let result = ws
        .begin_favorite_open(HotlistGoArgs {
            id: Some("gone".into()),
            intent: Some("missing".into()),
            ..Default::default()
        })
        .expect("admit missing");
    assert_eq!(result.status, FolderWorkStatus::Pending);
    assert!(ws
        .wait_folder_open("missing", Duration::from_secs(5))
        .is_err());
    flush(&mut ws);
    let document = FavoriteStateStore::for_favorites(&store)
        .load()
        .expect("state");
    let health = document
        .favorite
        .iter()
        .find(|r| r.id == "gone")
        .expect("missing outcome")
        .health
        .as_ref()
        .expect("health");
    assert_eq!(
        health.last_failure_cause,
        Some(quickthorn_api::FavoriteFailureCause::NotFound)
    );
    assert!(health.last_success.is_none());
}

#[test]
fn pair_record_waits_for_completed_listing() {
    let (_dir, store, mut ws) = setup();
    store
        .mutate(
            Some(&ws.hotlist().revision()),
            FavoriteMutation::Add {
                record: FavoriteRecord {
                    id: "pair".into(),
                    name: "Pair".into(),
                    place: quickthorn_api::FavoritePlace::Pair {
                        left: favorite_local_target(&path("/alpha")).into(),
                        right: favorite_local_target(&path("/left")).into(),
                    },
                    group_id: None,
                    alias: None,
                    quick_key: None,
                },
            },
        )
        .expect("pair save");
    let refresh = ws.prepare_favorites_refresh().expect("refresh").perform();
    ws.finish_favorite_write(refresh).expect("refresh");
    let opened = ws
        .open_pair_favorite(HotlistGoArgs {
            id: Some("pair".into()),
            ..Default::default()
        })
        .expect("pair opened");
    assert!(matches!(
        opened.left.outcome,
        quickthorn_api::PlaceOpenOutcome::Opened { .. }
    ));
    listing(&ws);
    let right = ws
        .column(PaneSide::Right)
        .active()
        .file()
        .expect("right")
        .session();
    let until = Instant::now() + Duration::from_secs(5);
    while !right.is_complete() {
        assert!(Instant::now() < until);
        std::thread::yield_now();
    }
    flush(&mut ws);
    assert!(FavoriteStateStore::for_favorites(&store)
        .load()
        .expect("state")
        .favorite
        .iter()
        .any(|r| r.id == "pair" && r.health.as_ref().is_some_and(|h| h.last_success.is_some())));
}

#[test]
fn mixed_reuse_pair_waits_for_other_side_and_route_change_cancels_it() {
    for (replace_reused_side, rescan_phase) in [
        (false, "none"),
        (true, "none"),
        (false, "before"),
        (true, "before"),
        (false, "during"),
    ] {
        let provider = Arc::new(
            FakeVfs::builder()
                .dir("/left")
                .dir("/right")
                .dir("/alpha")
                .build()
                .with_kind(quickthorn_vfs::ProviderKind::Local),
        );
        let (rule, gate) = quickthorn_testkit::FaultRule::hang(quickthorn_testkit::OpKind::List);
        provider.schedule(rule.on_path(&path("/alpha")));
        let (_dir, store, mut ws) = setup_provider(provider.clone());
        listing(&ws);
        let rescan = |ws: &Workspace| {
            let session = ws
                .column(PaneSide::Left)
                .active()
                .file()
                .expect("left")
                .session();
            let before = session.generation();
            provider
                .watch_script(&path("/left"))
                .emit(quickthorn_vfs::WatchEvent {
                    path: path("/left"),
                    kind: quickthorn_vfs::WatchEventKind::Rescan,
                });
            let until = Instant::now() + Duration::from_secs(5);
            while session.generation() == before {
                assert!(Instant::now() < until, "real rescan must finish");
                std::thread::yield_now();
            }
        };
        if rescan_phase == "before" {
            rescan(&ws);
        }
        store
            .mutate(
                Some(&ws.hotlist().revision()),
                FavoriteMutation::Add {
                    record: FavoriteRecord {
                        id: "mixed".into(),
                        name: "Mixed".into(),
                        place: quickthorn_api::FavoritePlace::Pair {
                            left: favorite_local_target(&path("/left")).into(),
                            right: favorite_local_target(&path("/alpha")).into(),
                        },
                        group_id: None,
                        alias: None,
                        quick_key: None,
                    },
                },
            )
            .expect("pair");
        let refresh = ws.prepare_favorites_refresh().expect("prepare").perform();
        ws.finish_favorite_write(refresh).expect("refresh");
        let result = ws
            .open_pair_favorite(HotlistGoArgs {
                id: Some("mixed".into()),
                ..Default::default()
            })
            .expect("pair");
        assert!(matches!(
            result.left.outcome,
            quickthorn_api::PlaceOpenOutcome::Reused { .. }
        ));
        assert!(matches!(
            result.right.outcome,
            quickthorn_api::PlaceOpenOutcome::Opened { .. }
        ));
        assert!(gate.wait_until_entered(Duration::from_secs(5)));
        if rescan_phase == "during" {
            rescan(&ws);
        }
        flush(&mut ws);
        assert!(
            FavoriteStateStore::for_favorites(&store)
                .load()
                .expect("state")
                .favorite
                .is_empty(),
            "first side cannot certify pair"
        );
        if replace_reused_side {
            ws.navigate(PaneSide::Left, path("/right"))
                .expect("replace selected route");
        } else if rescan_phase == "none" {
            assert!(matches!(
                ws.close_tab(PaneSide::Left, 0),
                Err(quickthorn_core::CoreError::LastTabInColumn { .. })
            ));
        }
        gate.release();
        let until = Instant::now() + Duration::from_secs(5);
        while !ws
            .column(PaneSide::Right)
            .active()
            .file()
            .expect("right")
            .session()
            .is_complete()
        {
            assert!(Instant::now() < until);
            std::thread::yield_now();
        }
        flush(&mut ws);
        let loaded = FavoriteStateStore::for_favorites(&store)
            .load()
            .expect("state");
        assert_eq!(
            loaded
                .favorite
                .iter()
                .any(|r| r.id == "mixed"
                    && r.health.as_ref().is_some_and(|h| h.last_success.is_some())),
            // A rescan keeps the reused side's listing (UX audit 2026-11-17
            // reconcile), so only replacing that side's route cancels the pair.
            !replace_reused_side,
            "replace={replace_reused_side} rescan={rescan_phase}"
        );
    }
}

#[test]
fn each_attempted_group_record_has_its_own_outcome_and_pairs_are_not_certified() {
    let (_dir, store, mut ws) = setup();
    store
        .mutate(
            None,
            FavoriteMutation::SaveGroup {
                group: quickthorn_api::FavoriteGroup {
                    id: String::new(),
                    name: "Group".into(),
                },
            },
        )
        .expect("group");
    let snapshot = store.load().expect("snapshot");
    let group_id = snapshot.groups()[0].id.clone();
    let mut alpha = snapshot.get_id("alpha").expect("alpha").clone();
    alpha.group_id = Some(group_id.clone());
    store
        .mutate(None, FavoriteMutation::Edit { record: alpha })
        .expect("membership");
    let mut gone = FavoriteRecord::folder("gone", "Gone", favorite_local_target(&path("/gone")));
    gone.group_id = Some(group_id.clone());
    store
        .mutate(None, FavoriteMutation::Add { record: gone })
        .expect("missing member");
    store
        .mutate(
            None,
            FavoriteMutation::Add {
                record: FavoriteRecord {
                    id: "skipped-pair".into(),
                    name: "Skipped".into(),
                    group_id: Some(group_id.clone()),
                    alias: None,
                    quick_key: None,
                    place: quickthorn_api::FavoritePlace::Pair {
                        left: favorite_local_target(&path("/left")).into(),
                        right: favorite_local_target(&path("/right")).into(),
                    },
                },
            },
        )
        .expect("pair");
    let refresh = ws.prepare_favorites_refresh().expect("prepare").perform();
    ws.finish_favorite_write(refresh).expect("refresh");
    let result = ws
        .open_group_tabs(
            serde_json::from_value(serde_json::json!({"group_id":group_id})).expect("args"),
        )
        .expect("mixed group");
    assert_eq!(result.entries.len(), 2);
    assert_eq!(result.skipped_pairs, 1);
    listing(&ws);
    flush(&mut ws);
    let loaded = FavoriteStateStore::for_favorites(&store)
        .load()
        .expect("state");
    assert!(loaded
        .favorite
        .iter()
        .find(|r| r.id == "alpha")
        .expect("alpha health")
        .health
        .as_ref()
        .expect("health")
        .last_success
        .is_some());
    assert_eq!(
        loaded
            .favorite
            .iter()
            .find(|r| r.id == "gone")
            .expect("gone health")
            .health
            .as_ref()
            .expect("health")
            .last_failure_cause,
        Some(quickthorn_api::FavoriteFailureCause::NotFound)
    );
    assert!(!loaded.favorite.iter().any(|r| r.id == "skipped-pair"));
}

#[test]
fn cancelled_listing_and_stale_saved_target_never_record_success() {
    for stale_target in [false, true] {
        let provider = Arc::new(
            FakeVfs::builder()
                .dir("/left")
                .dir("/right")
                .dir("/alpha")
                .build()
                .with_kind(quickthorn_vfs::ProviderKind::Local),
        );
        let (rule, gate) = quickthorn_testkit::FaultRule::hang(quickthorn_testkit::OpKind::List);
        provider.schedule(rule.on_path(&path("/alpha")));
        let (_dir, store, mut ws) = setup_provider(provider);
        ws.begin_favorite_open(HotlistGoArgs {
            id: Some("alpha".into()),
            intent: Some("cancel-stale".into()),
            mode: FolderOpenMode::NewTab,
            ..Default::default()
        })
        .expect("admit");
        ws.wait_folder_open("cancel-stale", Duration::from_secs(5))
            .expect("opened");
        assert!(gate.wait_until_entered(Duration::from_secs(5)));
        if stale_target {
            store
                .mutate(
                    None,
                    FavoriteMutation::Edit {
                        record: FavoriteRecord::folder(
                            "alpha",
                            "Moved target",
                            favorite_local_target(&path("/right")),
                        ),
                    },
                )
                .expect("target edit");
            let refresh = ws.prepare_favorites_refresh().expect("prepare").perform();
            ws.finish_favorite_write(refresh).expect("refresh");
        } else {
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file")
                .session()
                .cancel_enumeration();
        }
        gate.release();
        listing(&ws);
        flush(&mut ws);
        assert!(FavoriteStateStore::for_favorites(&store)
            .load()
            .expect("state")
            .favorite
            .is_empty());
    }
}

#[test]
fn delayed_completion_cannot_restore_health_after_newer_epoch_refresh() {
    let (_dir, store, mut ws) = setup();
    ws.begin_favorite_open(HotlistGoArgs {
        id: Some("alpha".into()),
        intent: Some("old-completion".into()),
        mode: FolderOpenMode::NewTab,
        ..Default::default()
    })
    .expect("admit");
    ws.wait_folder_open("old-completion", Duration::from_secs(5))
        .expect("open");
    listing(&ws);
    ws.poll_folder_work();
    ws.favorite_health_flush_handle()
        .expect("writer")
        .flush(Duration::from_secs(30))
        .expect("write without consuming completion");
    let state = FavoriteStateStore::for_favorites(&store);
    let mut document = state.load().expect("success");
    assert!(document.favorite[0].health.is_some());
    document.health_epoch += 1;
    document.health_enabled = false;
    for record in &mut document.favorite {
        record.health = None;
    }
    std::fs::write(
        state.path(),
        toml::to_string(&document).expect("clear document"),
    )
    .expect("durable external clear");
    let refreshed = ws.prepare_favorites_refresh().expect("prepare").perform();
    ws.finish_favorite_write(refreshed).expect("refresh");
    ws.poll_favorite_health();
    assert!(ws
        .cached_favorite_state("alpha")
        .expect("record")
        .health
        .is_none());
    let count = ws
        .favorite_state_store()
        .expect("store")
        .io_counts()
        .publications();
    open(&mut ws, 999);
    assert_eq!(
        ws.favorite_state_store()
            .expect("store")
            .io_counts()
            .publications(),
        count
    );
}

#[test]
fn recovered_or_missing_sidecar_resets_cache_and_discards_older_completion() {
    let (_dir, store, mut ws) = setup();
    open(&mut ws, 400);
    let state = FavoriteStateStore::for_favorites(&store);
    let mut document = state.load().expect("health");
    document.health_epoch = 7;
    std::fs::write(state.path(), toml::to_string(&document).expect("document")).expect("epoch");
    let refresh = ws.prepare_favorites_refresh().expect("prepare").perform();
    ws.finish_favorite_write(refresh).expect("refresh epoch");
    ws.begin_favorite_open(HotlistGoArgs {
        id: Some("alpha".into()),
        intent: Some("before-corruption".into()),
        mode: FolderOpenMode::NewTab,
        ..Default::default()
    })
    .expect("admit");
    ws.wait_folder_open("before-corruption", Duration::from_secs(5))
        .expect("open");
    listing(&ws);
    ws.poll_folder_work();
    ws.favorite_health_flush_handle()
        .expect("writer")
        .flush(Duration::from_secs(30))
        .expect("finish old completion");
    std::fs::write(state.path(), "malformed [").expect("corruption");
    let refresh = ws.prepare_favorites_refresh().expect("prepare").perform();
    ws.finish_favorite_write(refresh)
        .expect("recovery is nonfatal");
    ws.poll_favorite_health();
    assert!(
        ws.cached_favorite_state("alpha").is_none(),
        "recovery must be observed as empty"
    );
    assert!(state.corrupt_path().exists());
    open(&mut ws, 401);
    std::fs::remove_file(state.path()).expect("external removal");
    let refresh = ws.prepare_favorites_refresh().expect("prepare").perform();
    ws.finish_favorite_write(refresh).expect("observe missing");
    ws.poll_favorite_health();
    assert!(ws.cached_favorite_state("alpha").is_none());
}

#[test]
fn recents_disabled_still_records_actual_favorite_completion() {
    let (dir, store, mut ws) = setup();
    let settings = quickthorn_core::SettingsStore::at(dir.path().join("settings.toml"));
    let mut value = quickthorn_core::Settings::default();
    value.navigation.record_recent_folders = false;
    value.navigation.folder_suggestions = Some(false);
    settings
        .save(&value)
        .expect("disable recents and suggestions");
    ws.set_settings_store(settings);
    open(&mut ws, 100);
    assert!(FavoriteStateStore::for_favorites(&store)
        .load()
        .expect("state")
        .favorite[0]
        .health
        .as_ref()
        .expect("health")
        .last_success
        .is_some());
}

#[test]
fn idle_listing_completion_records_without_workspace_queries_or_polls() {
    let provider = Arc::new(
        FakeVfs::builder()
            .dir("/left")
            .dir("/right")
            .dir("/alpha")
            .build()
            .with_kind(quickthorn_vfs::ProviderKind::Local),
    );
    let (rule, gate) = quickthorn_testkit::FaultRule::hang(quickthorn_testkit::OpKind::List);
    provider.schedule(rule.on_path(&path("/alpha")));
    let (_dir, store, mut ws) = setup_provider(provider);
    ws.begin_favorite_open(HotlistGoArgs {
        id: Some("alpha".into()),
        intent: Some("idle-complete".into()),
        mode: FolderOpenMode::NewTab,
        ..Default::default()
    })
    .expect("admit");
    ws.wait_folder_open("idle-complete", Duration::from_secs(5))
        .expect("install");
    assert!(gate.wait_until_entered(Duration::from_secs(5)));
    gate.release();
    listing(&ws);
    // No query, promotion or workspace poll after the enumeration completes.
    ws.favorite_health_flush_handle()
        .expect("writer")
        .flush(Duration::from_secs(30))
        .expect("drain completed work");
    let state = FavoriteStateStore::for_favorites(&store)
        .load()
        .expect("state");
    assert!(state
        .favorite
        .iter()
        .any(|r| r.id == "alpha" && r.health.as_ref().is_some_and(|h| h.last_success.is_some())));
}

#[test]
fn dynamic_missing_folder_records_not_found_but_no_match_does_not() {
    let (_dir, store, mut ws) = setup();
    let target = quickthorn_api::FavoriteTarget::Template {
        template: if cfg!(windows) {
            "C:/alpha/{yyyy}".into()
        } else {
            "/alpha/{yyyy}".into()
        },
    };
    store
        .mutate(
            Some(&ws.hotlist().revision()),
            FavoriteMutation::Add {
                record: FavoriteRecord::folder("dynamic", "Dynamic", target),
            },
        )
        .expect("save dynamic");
    let refresh = ws.prepare_favorites_refresh().expect("refresh").perform();
    ws.finish_favorite_write(refresh).expect("refresh");
    ws.begin_favorite_open(HotlistGoArgs {
        id: Some("dynamic".into()),
        intent: Some("dynamic-missing".into()),
        ..Default::default()
    })
    .expect("dynamic admitted");
    let until = Instant::now() + Duration::from_secs(5);
    let result = loop {
        let result = ws.folder_open_result("dynamic-missing").expect("result");
        if result.status != FolderWorkStatus::Pending {
            break result;
        }
        assert!(Instant::now() < until);
        std::thread::yield_now();
    };
    assert_eq!(result.status, FolderWorkStatus::MissingFolder);
    flush(&mut ws);
    let state = FavoriteStateStore::for_favorites(&store)
        .load()
        .expect("state");
    assert_eq!(
        state
            .favorite
            .iter()
            .find(|r| r.id == "dynamic")
            .expect("dynamic health")
            .health
            .as_ref()
            .expect("health")
            .last_failure_cause,
        Some(quickthorn_api::FavoriteFailureCause::NotFound)
    );
    let provider = Arc::new(
        FakeVfs::builder()
            .dir("/left")
            .dir("/right")
            .dir("/alpha")
            .dir("/C/alpha")
            .build()
            .with_kind(quickthorn_vfs::ProviderKind::Local),
    );
    let (_dir, store, mut ws) = setup_provider(provider);
    let target = quickthorn_api::FavoriteTarget::Template {
        template: if cfg!(windows) {
            "C:/alpha/{newest:*}".into()
        } else {
            "/alpha/{newest:*}".into()
        },
    };
    store
        .mutate(
            None,
            FavoriteMutation::Add {
                record: FavoriteRecord::folder("no-match", "No match", target),
            },
        )
        .expect("save");
    let refresh = ws.prepare_favorites_refresh().expect("prepare").perform();
    ws.finish_favorite_write(refresh).expect("refresh");
    ws.begin_favorite_open(HotlistGoArgs {
        id: Some("no-match".into()),
        intent: Some("no-match".into()),
        ..Default::default()
    })
    .expect("admit");
    assert!(ws
        .wait_folder_open("no-match", Duration::from_secs(5))
        .is_err());
    let result = ws.folder_open_result("no-match").expect("result");
    assert!(
        matches!(result.error.expect("typed error").kind, quickthorn_api::ApiErrorKind::DynamicTarget { error } if matches!(error.as_ref(), quickthorn_api::DynamicTargetError::NoMatch { .. }))
    );
    flush(&mut ws);
    assert!(FavoriteStateStore::for_favorites(&store)
        .load()
        .expect("state")
        .favorite
        .is_empty());
}

#[test]
fn same_path_reattach_and_explicit_refresh_keep_newer_version_read_only_latch() {
    let (_dir, store, mut ws) = setup();
    let state = FavoriteStateStore::for_favorites(&store);
    std::fs::write(state.path(), "version = 2\n").expect("newer sidecar");
    let refresh = ws.prepare_favorites_refresh().expect("prepare").perform();
    ws.finish_favorite_write(refresh).expect("nonfatal refresh");
    assert!(matches!(
        ws.favorite_state_diagnostic(),
        Some(
            quickthorn_core::favorite_state_store::FavoriteStateDiagnostic::UnsupportedVersion {
                found: 2
            }
        )
    ));
    let replacement =
        toml::to_string(&quickthorn_core::favorite_state_store::FavoriteStateDocument::default())
            .expect("v1");
    std::fs::write(state.path(), &replacement).expect("replace externally");
    ws.attach_hotlist_store(store.clone()).expect("same store");
    let refresh = ws.prepare_favorites_refresh().expect("prepare").perform();
    ws.finish_favorite_write(refresh)
        .expect("metadata refresh succeeds");
    ws.begin_favorite_open(HotlistGoArgs {
        id: Some("alpha".into()),
        intent: Some("read-only".into()),
        ..Default::default()
    })
    .expect("navigation remains admitted");
    ws.wait_folder_open("read-only", Duration::from_secs(5))
        .expect("navigation succeeds");
    listing(&ws);
    assert!(ws
        .favorite_health_flush_handle()
        .expect("writer")
        .flush(Duration::from_secs(30))
        .is_err());
    assert_eq!(
        std::fs::read_to_string(state.path()).expect("unchanged"),
        replacement
    );
}

#[test]
fn literal_navigation_with_favorites_source_and_pick_only_never_infer_provenance() {
    let (_dir, store, mut ws) = setup();
    let context = ws.capture_folder_context(None);
    let target = favorite_local_target(&path("/alpha"));
    ws.resolve_folder_destination(
        serde_json::from_value(
            serde_json::json!({"favorite_id":"alpha", "source":"favorites", "context":context}),
        )
        .expect("resolve args"),
    )
    .expect("pick only");
    let args = serde_json::from_value(serde_json::json!({"intent":"literal-open-once", "context":context, "mode":"new_tab", "destination":{"target":target, "source":"favorites"}})).expect("open args");
    ws.begin_folder_open(args).expect("literal");
    assert_eq!(
        ws.wait_folder_open("literal-open-once", Duration::from_secs(5))
            .expect("actual open")
            .status,
        FolderWorkStatus::Opened
    );
    listing(&ws);
    flush(&mut ws);
    assert!(FavoriteStateStore::for_favorites(&store)
        .load()
        .expect("state")
        .favorite
        .is_empty());
}

#[test]
fn terminal_listing_failure_after_opened_admission_records_its_typed_cause() {
    let provider = Arc::new(
        FakeVfs::builder()
            .dir("/left")
            .dir("/right")
            .dir("/alpha")
            .build()
            .with_kind(quickthorn_vfs::ProviderKind::Local),
    );
    provider.schedule(
        quickthorn_testkit::FaultRule::fail(
            quickthorn_testkit::OpKind::List,
            quickthorn_vfs::VfsError::AccessDenied {
                path: "/alpha".into(),
            },
        )
        .on_path(&path("/alpha")),
    );
    let (_dir, store, mut ws) = setup_provider(provider);
    ws.begin_favorite_open(HotlistGoArgs {
        id: Some("alpha".into()),
        intent: Some("listing-failure".into()),
        mode: FolderOpenMode::NewTab,
        ..Default::default()
    })
    .expect("admit");
    assert_eq!(
        ws.wait_folder_open("listing-failure", Duration::from_secs(5))
            .expect("session installed")
            .status,
        FolderWorkStatus::Opened
    );
    listing(&ws);
    flush(&mut ws);
    let loaded = FavoriteStateStore::for_favorites(&store)
        .load()
        .expect("state");
    let health = loaded.favorite[0]
        .health
        .as_ref()
        .expect("failed listing health");
    assert_eq!(
        health.last_failure_cause,
        Some(quickthorn_api::FavoriteFailureCause::AccessDenied)
    );
    assert!(health.last_success.is_none());
}

#[test]
fn actual_name_search_quick_key_and_binding_routes_preserve_saved_favorite_id() {
    for source in ["name", "search", "quick-key", "binding"] {
        let (_dir, store, mut ws) = setup();
        let mut record = store
            .load()
            .expect("snapshot")
            .get_id("alpha")
            .expect("record")
            .clone();
        record.quick_key = Some(3);
        store
            .mutate(None, FavoriteMutation::Edit { record })
            .expect("quick key");
        let refresh = ws.prepare_favorites_refresh().expect("prepare").perform();
        ws.finish_favorite_write(refresh).expect("refresh");
        let intent = format!("source-{source}");
        let keymap = quickthorn_core::load_keymap(&format!("[[binding]]\nchord = 'Ctrl+J'\ncommand = 'hotlist.go'\nargs = {{ id = 'alpha', mode = 'new_tab', intent = '{intent}' }}\n"), &quickthorn_core::phase2a_commands()).expect("actual keymap loader");
        let (id, args, chord) = match source {
            "name" => (
                "hotlist.go".to_owned(),
                serde_json::json!({"name":"Alpha", "mode":"new_tab", "intent":intent}),
                None,
            ),
            "search" => {
                let rows = ws
                    .folder_search(
                        serde_json::from_value(
                            serde_json::json!({"text":"Alpha", "source":"favorites"}),
                        )
                        .expect("query"),
                    )
                    .expect("cached search");
                let favorite_id = rows.rows[0].favorite_id.as_ref().expect("saved provenance");
                (
                    "folders.open".to_owned(),
                    serde_json::json!({"intent":intent, "mode":"new_tab", "context":ws.capture_folder_context(None), "destination":{"favorite_id":favorite_id, "source":"favorites"}}),
                    None,
                )
            }
            "quick-key" => {
                let menu = ws
                    .folder_quick_menu(ws.capture_folder_context(None), &keymap)
                    .expect("menu");
                let key = menu
                    .quick_keys
                    .iter()
                    .find(|key| key.slot == 3)
                    .expect("assigned quick key");
                (
                    "hotlist.go".to_owned(),
                    serde_json::json!({"id":key.id, "mode":"new_tab", "intent":intent}),
                    None,
                )
            }
            _ => {
                let quickthorn_core::Resolution::Command { id, args } =
                    keymap.resolver().feed("Ctrl+J".parse().expect("chord"))
                else {
                    unreachable!("binding must resolve")
                };
                (id, args, Some("Ctrl+J".into()))
            }
        };
        assert_eq!(
            ws.favorite_state_store()
                .expect("state")
                .io_counts()
                .publications(),
            0
        );
        let registry = quickthorn_core::build_registry().expect("registry");
        let response = quickthorn_core::handle_command_with_keymap(
            &mut ws,
            &registry,
            &keymap,
            quickthorn_api::Command::Execute {
                id,
                args,
                binding_chord: chord,
            },
        )
        .expect("actual command");
        assert!(matches!(
            response,
            Some(quickthorn_api::QueryResult::FolderOpen(_))
        ));
        assert_eq!(
            ws.wait_folder_open(&intent, Duration::from_secs(5))
                .expect("actual open")
                .status,
            FolderWorkStatus::Opened
        );
        listing(&ws);
        flush(&mut ws);
        assert!(FavoriteStateStore::for_favorites(&store)
            .load()
            .expect("state")
            .favorite[0]
            .health
            .as_ref()
            .expect("health")
            .last_success
            .is_some());
    }
}

#[test]
fn repaired_saved_dynamic_favorite_records_success_from_actual_mkdir_and_resumed_open() {
    let base = if cfg!(windows) {
        "C:/health-repair"
    } else {
        "/health-repair"
    };
    let base_path = quickthorn_vfs::VPath::from_os_path(std::path::Path::new(base)).expect("base");
    let provider = Arc::new(
        FakeVfs::builder()
            .dir("/left")
            .dir("/right")
            .dir("/alpha")
            .dir(&base_path.display())
            .build()
            .with_kind(quickthorn_vfs::ProviderKind::Local),
    );
    let (dir, store, mut ws) = setup_provider(provider.clone());
    let engine = Arc::new(
        quickthorn_ops::Engine::open_with_provider_identity(
            provider.clone(),
            quickthorn_ops::ProviderIdentity::new("fake:health-repair"),
            quickthorn_ops::Journal::open(dir.path().join("jobs.jsonl")).expect("journal"),
            ws.job_event_sink(),
        )
        .expect("engine")
        .with_max_concurrent(1),
    );
    ws.attach_engine(engine.clone());
    let env = Arc::new(quickthorn_testkit::FakeEnvLookup::default());
    env.set(
        "ROOT",
        Some(std::path::PathBuf::from(base).into_os_string()),
    );
    ws.set_env_lookup(env);
    store
        .mutate(
            None,
            FavoriteMutation::Add {
                record: FavoriteRecord::folder(
                    "repair",
                    "Repair",
                    quickthorn_api::FavoriteTarget::Template {
                        template: "{env:ROOT}/new".into(),
                    },
                ),
            },
        )
        .expect("favorite");
    let refresh = ws.prepare_favorites_refresh().expect("prepare").perform();
    ws.finish_favorite_write(refresh).expect("refresh");
    let context = ws.capture_folder_context(None);
    ws.begin_favorite_open(HotlistGoArgs {
        id: Some("repair".into()),
        intent: Some("repair-open".into()),
        context: Some(context.clone()),
        ..Default::default()
    })
    .expect("admit");
    let missing = ws
        .wait_folder_open("repair-open", Duration::from_secs(5))
        .expect("typed missing-folder receipt");
    assert_eq!(missing.status, FolderWorkStatus::MissingFolder);
    let quickthorn_api::ApiErrorKind::DynamicTarget { error } =
        missing.error.expect("typed error").kind
    else {
        unreachable!("dynamic missing")
    };
    let quickthorn_api::DynamicTargetError::MissingFolder { plan } = *error else {
        unreachable!("missing plan")
    };
    flush(&mut ws);
    let command = quickthorn_api::Command::Execute {
        id: "hotlist.create_missing_folder".into(),
        binding_chord: None,
        args: serde_json::json!({"id":"repair", "expected":plan.resolved.target, "capture":context, "intent":"repair-open", "confirmed":true}),
    };
    quickthorn_core::handle_command(
        &mut ws,
        &quickthorn_core::build_registry().expect("registry"),
        command,
    )
    .expect("actual create command");
    let until = Instant::now() + Duration::from_secs(5);
    let creation = loop {
        let result = ws
            .missing_folder_creation_status("repair-open")
            .expect("creation");
        if result.status != quickthorn_api::MissingFolderCreationStatus::Pending {
            break result;
        }
        assert!(Instant::now() < until);
        std::thread::yield_now();
    };
    assert_eq!(
        creation.status,
        quickthorn_api::MissingFolderCreationStatus::Opened
    );
    assert!(engine
        .jobs()
        .iter()
        .all(|job| job.state == quickthorn_ops::JobState::Completed));
    assert_eq!(engine.jobs().len(), plan.missing.len());
    listing(&ws);
    flush(&mut ws);
    let loaded = FavoriteStateStore::for_favorites(&store)
        .load()
        .expect("state");
    let health = loaded
        .favorite
        .iter()
        .find(|record| record.id == "repair")
        .expect("repair health")
        .health
        .as_ref()
        .expect("health");
    assert!(health.last_success.is_some());
    assert_eq!(
        health.last_outcome,
        quickthorn_core::favorite_state_store::FavoriteRecordedOutcome::Success
    );
}
