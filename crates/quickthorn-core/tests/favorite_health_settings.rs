#![allow(clippy::expect_used)]
use quickthorn_api::{Command, FavoriteMutation, FavoriteRecord};
use quickthorn_core::favorite_identity::FavoriteHealthTargetGuard;
use quickthorn_core::favorite_state_store::{
    FavoriteHealthOutcome, FavoriteHealthUpdate, FavoriteStateDay, FavoriteStateStore,
};
use quickthorn_core::{build_registry, handle_command, FavoriteStore, SettingsStore, Workspace};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use std::sync::Arc;
use std::time::Duration;

fn path(text: &str) -> VPath {
    VPath::parse(text).expect("path")
}

#[test]
fn favorite_health_setting_disable_durably_clears_history_and_round_trips() {
    let dir = tempfile::tempdir().expect("fixture");
    let favorites = FavoriteStore::at(dir.path().join("custom-favorites.toml"));
    let record = FavoriteRecord::folder(
        "alpha",
        "Alpha",
        quickthorn_core::favorite_local_target(&path("/alpha")),
    );
    favorites
        .mutate(
            None,
            FavoriteMutation::Add {
                record: record.clone(),
            },
        )
        .expect("saved");
    let state = FavoriteStateStore::for_favorites(&favorites);
    let update = FavoriteHealthUpdate {
        id: record.id.clone(),
        target_guard: FavoriteHealthTargetGuard::for_record(&record),
        day: FavoriteStateDay::parse("2026-11-13").expect("day"),
        epoch: 0,
        outcome: FavoriteHealthOutcome::Success,
    };
    state
        .record_health(update.clone())
        .expect("success history");
    state
        .record_health(FavoriteHealthUpdate {
            outcome: FavoriteHealthOutcome::Failure(
                quickthorn_api::FavoriteFailureCause::AccessDenied,
            ),
            ..update
        })
        .expect("failure history");
    let mut seeded = state.load().expect("seeded state");
    seeded.favorite[0].target = Some(
        quickthorn_core::favorite_identity::FavoriteTargetDigest::for_target(
            record.folder_target().expect("target"),
        )
        .expect("digest"),
    );
    seeded.favorite[0].captured_order =
        Some(quickthorn_core::favorite_state_store::StateObservationOrder::new(1, [9; 16]));
    seeded.favorite[0].identity = Some(
        quickthorn_platform::folder_identity::FolderIdentity::new(
            quickthorn_platform::folder_identity::IdentityPlatform::Windows,
            &[8; 8],
            &[4; 16],
            None,
        )
        .expect("identity"),
    );
    std::fs::write(state.path(), toml::to_string(&seeded).expect("seed state"))
        .expect("seed identity");
    let metadata = std::fs::read(favorites.path()).expect("metadata");
    let revision = favorites.load().expect("saved").revision();
    let settings = SettingsStore::at(dir.path().join("settings.toml"));
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(
            FakeVfs::builder()
                .dir("/left")
                .dir("/right")
                .dir("/alpha")
                .build(),
        ),
    );
    let mut ws = Workspace::new(mounts, path("/left"), path("/right")).expect("workspace");
    ws.attach_hotlist_store(favorites.clone()).expect("attach");
    ws.set_settings_store(settings.clone());
    let registry = build_registry().expect("registry");
    let command: Command =
        serde_json::from_value(serde_json::json!({"UpdateSettings":{"record_health":false}}))
            .expect("typed command");
    handle_command(&mut ws, &registry, command).expect("disable");
    ws.favorite_health_flush_handle()
        .expect("writer")
        .flush(Duration::from_secs(5))
        .expect("clear settled");
    ws.poll_favorite_health_cache();
    let loaded = state.load().expect("fresh state");
    assert!(
        !loaded.health_enabled,
        "the typed preference must disable the real sidecar"
    );
    assert!(
        loaded.favorite.iter().all(|r| r.health.is_none()),
        "both success and failure are durably cleared"
    );
    assert_eq!(loaded.favorite[0].identity, seeded.favorite[0].identity);
    assert_eq!(loaded.favorite[0].target, seeded.favorite[0].target);
    assert_eq!(
        loaded.favorite[0].captured_order,
        seeded.favorite[0].captured_order
    );
    let saved = std::fs::read_to_string(settings.path()).expect("saved settings");
    assert!(saved.contains("[favorites]"));
    assert!(saved.contains("record_health = false"));
    let result = quickthorn_core::handle_query(
        Some(&mut ws),
        &registry,
        &quickthorn_core::default_keymap().expect("keymap"),
        quickthorn_api::Query::Settings,
    )
    .expect("typed settings query");
    let quickthorn_api::QueryResult::Settings(snapshot) = result else {
        panic!("settings response");
    };
    assert!(!snapshot.favorites.record_health);
    let mut old_wire = serde_json::to_value(snapshot).expect("snapshot wire");
    old_wire
        .as_object_mut()
        .expect("snapshot object")
        .remove("favorites");
    let old_snapshot: quickthorn_api::SettingsSnapshot =
        serde_json::from_value(old_wire).expect("older wire snapshot");
    assert!(old_snapshot.favorites.record_health);

    let enable =
        serde_json::from_value(serde_json::json!({"UpdateSettings":{"record_health":true}}))
            .expect("enable");
    handle_command(&mut ws, &registry, enable).expect("enable");
    let enabled = state.load().expect("enabled");
    assert!(enabled.health_enabled);
    assert!(enabled.health_epoch > loaded.health_epoch);
    assert!(enabled.favorite[0].health.is_none());
    assert_eq!(enabled.favorite[0].identity, seeded.favorite[0].identity);
    let next = FavoriteHealthUpdate {
        id: record.id.clone(),
        target_guard: FavoriteHealthTargetGuard::for_record(&record),
        day: FavoriteStateDay::parse("2026-11-14").expect("next day"),
        epoch: enabled.health_epoch,
        outcome: FavoriteHealthOutcome::Success,
    };
    assert!(matches!(
        state.record_health(FavoriteHealthUpdate {
            epoch: seeded.health_epoch,
            ..next.clone()
        }),
        Err(quickthorn_core::favorite_state_store::FavoriteStateDiagnostic::StaleHealthEpoch)
    ));
    state.record_health(next).expect("new epoch records");
    let with_health = state.load().expect("new history");
    let idempotent = serde_json::from_value(
        serde_json::json!({"UpdateSettings":{"record_health":true,"theme":"dark"}}),
    )
    .expect("idempotent");
    handle_command(&mut ws, &registry, idempotent).expect("already on");
    assert_eq!(
        state.load().expect("unchanged health"),
        with_health,
        "unrelated and idempotent updates keep history and epoch"
    );
    let invalid = serde_json::from_value(
        serde_json::json!({"UpdateSettings":{"record_health":false,"theme":"invalid"}}),
    )
    .expect("typed invalid");
    assert!(handle_command(&mut ws, &registry, invalid).is_err());
    assert_eq!(state.load().expect("atomic invalid update"), with_health);
    assert!(settings.load().expect("still on").favorites.record_health);
    assert_eq!(std::fs::read(favorites.path()).expect("metadata"), metadata);
    assert_eq!(favorites.load().expect("revision").revision(), revision);
}

#[test]
fn favorite_health_settings_defaults_false_roundtrip_and_strict_types() {
    let dir = tempfile::tempdir().expect("fixture");
    let store = SettingsStore::at(dir.path().join("settings.toml"));
    assert!(store.load().expect("missing").favorites.record_health);
    for source in ["version = 1\n", "version = 1\n[favorites]\n"] {
        std::fs::write(store.path(), source).expect("legacy settings");
        assert!(store.load().expect("legacy").favorites.record_health);
    }
    std::fs::write(
        store.path(),
        "version = 1\n[favorites]\nrecord_health = false\n",
    )
    .expect("false");
    let settings = store.load().expect("typed false");
    assert!(!settings.favorites.record_health);
    store.save(&settings).expect("save");
    assert!(!store.load().expect("roundtrip").favorites.record_health);
    std::fs::write(
        store.path(),
        "version = 1\n[favorites]\nrecord_health = \"false\"\n",
    )
    .expect("wrong type");
    assert!(matches!(
        store.load(),
        Err(quickthorn_core::SettingsError::Syntax { .. })
    ));
    let snapshot: quickthorn_api::FavoritesSettingsSnapshot =
        serde_json::from_value(serde_json::json!({})).expect("old wire section");
    assert!(snapshot.record_health);
}

#[test]
fn favorite_health_settings_newer_session_latch_and_corrupt_clear_recovery_are_honest() {
    let dir = tempfile::tempdir().expect("fixture");
    let favorites = FavoriteStore::at(dir.path().join("favorites.toml"));
    favorites
        .mutate(
            None,
            FavoriteMutation::Add {
                record: FavoriteRecord::folder(
                    "alpha",
                    "Alpha",
                    quickthorn_core::favorite_local_target(&path("/alpha")),
                ),
            },
        )
        .expect("favorite");
    let state = FavoriteStateStore::for_favorites(&favorites);
    let settings = SettingsStore::at(dir.path().join("settings.toml"));
    settings
        .save(&quickthorn_core::Settings::default())
        .expect("settings");
    std::fs::write(state.path(), "version = 2\n").expect("future state");
    let make = || {
        let mut mounts = MountTable::new();
        mounts.mount(
            VPath::root(),
            Arc::new(
                FakeVfs::builder()
                    .dir("/left")
                    .dir("/right")
                    .dir("/alpha")
                    .build(),
            ),
        );
        let mut ws = Workspace::new_with_settings(
            mounts,
            path("/left"),
            path("/right"),
            Some(settings.clone()),
        )
        .expect("workspace");
        ws.attach_hotlist_store(favorites.clone()).expect("attach");
        let _ = ws
            .favorite_health_flush_handle()
            .expect("writer")
            .flush(Duration::from_secs(5));
        ws.poll_favorite_health_cache();
        ws
    };
    let registry = build_registry().expect("registry");
    let command = |enabled| {
        serde_json::from_value::<Command>(
            serde_json::json!({"UpdateSettings":{"record_health":enabled}}),
        )
        .expect("typed command")
    };
    let mut ws = make();
    assert!(handle_command(&mut ws, &registry, command(false)).is_err());
    assert!(!settings.load().expect("off").favorites.record_health);
    assert_eq!(
        std::fs::read_to_string(state.path()).expect("future bytes"),
        "version = 2\n"
    );
    let supported =
        toml::to_string(&quickthorn_core::favorite_state_store::FavoriteStateDocument::default())
            .expect("supported fixture");
    std::fs::write(state.path(), &supported).expect("external supported replacement");
    assert!(
        handle_command(&mut ws, &registry, command(true)).is_err(),
        "same session cannot shed its newer-version latch"
    );
    assert_eq!(
        std::fs::read_to_string(state.path()).expect("supported bytes"),
        supported
    );
    assert!(
        !settings
            .load()
            .expect("refused enable")
            .favorites
            .record_health
    );
    drop(ws);
    let mut fresh = make();
    handle_command(&mut fresh, &registry, command(true)).expect("fresh session enable");
    std::fs::write(state.path(), "broken state").expect("corruption fixture");
    handle_command(&mut fresh, &registry, command(false))
        .expect("explicit durable clear after recovery");
    let loaded = state.load().expect("durable recovered header");
    assert!(!loaded.health_enabled);
    assert!(
        state.path().exists(),
        "empty recovery alone is not a durable clear"
    );
    assert!(
        fresh.favorite_state_diagnostic().is_some(),
        "recovery diagnostic stays separate and visible"
    );
    settings
        .save(&quickthorn_core::Settings::default())
        .expect("startup true");
    std::fs::write(state.path(), "startup corruption").expect("startup corruption fixture");
    let startup = make();
    assert!(
        startup.favorite_state_diagnostic().is_some(),
        "idempotent startup synchronization must retain the loader's recovery diagnostic"
    );
}
