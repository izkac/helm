#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use quickthorn_api::{FavoriteMutation, FavoriteMutationArgs, FavoriteRecord, FavoriteTarget};
use quickthorn_core::{
    favorite_local_target, FavoriteError, FavoriteSnapshot, FavoriteStore, Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, ProviderKind, VPath};
use std::sync::Arc;

fn record(id: &str, alias: Option<&str>, path: &str) -> FavoriteRecord {
    let mut row =
        FavoriteRecord::folder(id, id, favorite_local_target(&VPath::parse(path).unwrap()));
    row.alias = alias.map(str::to_owned);
    row
}

fn fixture(
    version: u32,
    records: Vec<FavoriteRecord>,
) -> (tempfile::TempDir, FavoriteStore, Workspace) {
    let temp = tempfile::tempdir().unwrap();
    let store = FavoriteStore::at(temp.path().join("favorites.toml"));
    // A prior writer's current-format document, not a new mutation, supplies legacy aliases.
    let snapshot: FavoriteSnapshot = serde_json::from_value(serde_json::json!({
        "version": version, "revision": 17, "favorite": records
    }))
    .unwrap();
    std::fs::write(store.path(), toml::to_string(&snapshot).unwrap()).unwrap();
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/")
            .dir("/active")
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs);
    let mut ws = Workspace::new(mounts, VPath::parse("/active").unwrap(), VPath::root()).unwrap();
    ws.attach_hotlist_store(store.clone()).unwrap();
    (temp, store, ws)
}

fn assert_fresh_process(store: &FavoriteStore, expected: &FavoriteSnapshot) {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "favorite_alias_store::store_reload_child",
            "--ignored",
            "--nocapture",
        ])
        .env("QUICKTHORN_ALIAS_TEST_STORE", store.path())
        .env(
            "QUICKTHORN_ALIAS_TEST_EXPECTED",
            serde_json::to_string(expected).unwrap(),
        )
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "only launched by the parent with an isolated fixture"]
fn store_reload_child() {
    let store = FavoriteStore::at(std::env::var_os("QUICKTHORN_ALIAS_TEST_STORE").unwrap());
    let expected: FavoriteSnapshot =
        serde_json::from_str(&std::env::var("QUICKTHORN_ALIAS_TEST_EXPECTED").unwrap()).unwrap();
    let actual = store.load().unwrap();
    assert_eq!(actual.revision(), expected.revision());
    assert_eq!(actual, expected);
}

#[test]
fn store_alias_add_and_changed_edit_refuse_invalid_tokens_atomically() {
    let aliases = [
        "logs/app".to_owned(),
        "logs\\app".into(),
        "LOGS".into(),
        "@x".into(),
        ".".into(),
        "..".into(),
        "my logs".into(),
        "white\u{2003}space".into(),
        "bad\ncontrol".into(),
        "".into(),
        "é".repeat(33),
    ];
    let mut failures = Vec::new();
    for alias in aliases {
        for add in [true, false] {
            let (_temp, store, mut ws) = fixture(
                2,
                vec![
                    record("logs", Some("logs"), "/logs"),
                    record("edited", None, "/other"),
                ],
            );
            let before = ws.hotlist().clone();
            let bytes = std::fs::read(store.path()).unwrap();
            let mut candidate = record(if add { "new" } else { "edited" }, Some(&alias), "/other");
            if add {
                candidate.place = quickthorn_api::FavoritePlace::Folder(local("/new").into());
            }
            let mutation = if add {
                FavoriteMutation::Add { record: candidate }
            } else {
                FavoriteMutation::Edit { record: candidate }
            };
            let write = ws
                .prepare_favorite_mutation(FavoriteMutationArgs {
                    native_variables: Default::default(),
                    expected_revision: before.revision(),
                    mutation,
                })
                .unwrap();
            let outcome = ws.finish_favorite_write(write.perform());
            if !matches!(&outcome, Err(quickthorn_core::CoreError::Favorite(FavoriteError::Validation { field, reason })) if field == "alias" && !reason.is_empty())
            {
                failures.push(format!("add={add} alias={alias:?}: {outcome:?}"));
                continue;
            }
            assert_eq!(ws.hotlist(), &before);
            assert_eq!(std::fs::read(store.path()).unwrap(), bytes);
            assert_eq!(store.load().unwrap(), before);
            assert!(ws.hotlist_window(0, 50, None).unwrap().mutations_available);
            assert_fresh_process(&store, &before);
        }
    }
    assert!(failures.is_empty(), "refused mutations: {failures:#?}");
}

fn local(path: &str) -> FavoriteTarget {
    favorite_local_target(&VPath::parse(path).unwrap())
}

#[test]
fn store_alias_invalid_add_cannot_hide_behind_duplicate_target() {
    let (_temp, store, _) = fixture(2, vec![record("saved", None, "/same")]);
    let before = store.load().unwrap();
    let outcome = store.mutate(
        Some(&before.revision()),
        FavoriteMutation::Add {
            record: record("new", Some("logs/app"), "/same"),
        },
    );
    assert!(matches!(outcome, Err(FavoriteError::Validation { field, .. }) if field == "alias"));
    assert_eq!(store.load().unwrap(), before);
}

#[test]
fn store_alias_valid_boundary_unicode_key_and_literal_typed_target() {
    let (_temp, store, mut ws) = fixture(2, vec![record("logs", Some("logs"), "/logs")]);
    let mut candidate = record("unicode", None, "/@literal");
    candidate.alias = Some("é".repeat(32));
    let (saved, _) = store
        .mutate(None, FavoriteMutation::Add { record: candidate })
        .unwrap();
    assert_eq!(saved.entries()[1].alias.as_ref().unwrap().len(), 64);
    assert_eq!(
        saved.entries()[1].folder_target(),
        Some(&local("/@literal"))
    );
    ws.attach_hotlist_store(store.clone()).unwrap();
    let args = serde_json::from_value(serde_json::json!({"path":"@LOGS/x"})).unwrap();
    assert_eq!(
        ws.resolve_folder_destination(args).unwrap().target,
        local("/logs/x")
    );
    // An unrelated transaction must still preserve a prior writer's invalid alias.
    let (_temp, store, _) = fixture(2, vec![record("legacy", Some("my logs"), "/legacy")]);
    let (saved, _) = store
        .mutate(
            None,
            FavoriteMutation::Add {
                record: record("other", Some("other"), "/other"),
            },
        )
        .unwrap();
    assert_eq!(saved.entries()[0].alias.as_deref(), Some("my logs"));
    assert_fresh_process(&store, &saved);
}

#[test]
fn store_alias_legacy_v2_v3_load_search_unrelated_edit_and_undo() {
    for version in [2, 3] {
        let mut legacy = record("legacy", Some("my logs"), "/legacy");
        if version == 3 {
            legacy.place = quickthorn_api::FavoritePlace::Pair {
                left: local("/left").into(),
                right: local("/right").into(),
            };
        }
        let (_temp, store, mut ws) = fixture(
            version,
            vec![legacy, record("valid", Some("logs"), "/logs")],
        );
        let original_bytes = std::fs::read(store.path()).unwrap();
        let original = ws.hotlist().clone();
        assert_eq!(store.load().unwrap(), original);
        assert_eq!(std::fs::read(store.path()).unwrap(), original_bytes);
        let manager = ws
            .hotlist_window_filtered(0, 50, None, Some("my logs"))
            .unwrap();
        assert_eq!(manager.entries.len(), 1);
        let observation = manager.entries[0].alias_token.as_ref().unwrap();
        assert!(!observation.usable);
        assert_eq!(
            observation.reason,
            Some(quickthorn_api::AliasPathInvalidReason::ForbiddenCharacter)
        );
        let found = ws
            .folder_search(quickthorn_api::FolderSearchArgs {
                text: "my logs".into(),
                source: quickthorn_api::FolderSearchSource::Favorites,
                ..Default::default()
            })
            .unwrap();
        if version == 3 {
            assert_eq!(found.pairs[0].alias_token, Some(observation.clone()));
        } else {
            assert_eq!(found.rows[0].alias_token, Some(observation.clone()));
        }
        let completion = ws
            .folder_search(quickthorn_api::FolderSearchArgs {
                text: "@my".into(),
                ..Default::default()
            })
            .unwrap();
        match completion.entry.unwrap() {
            quickthorn_api::FolderEntryObservation::Alias {
                completions: Some(window),
                ..
            } => assert!(window.rows.is_empty()),
            other => panic!("{other:?}"),
        }
        let mut edited = original.entries()[0].clone();
        edited.name = "Relabelled".into();
        let write = ws
            .prepare_favorite_mutation(FavoriteMutationArgs {
                native_variables: Default::default(),
                expected_revision: original.revision(),
                mutation: FavoriteMutation::Edit { record: edited },
            })
            .unwrap();
        let receipt = ws.finish_favorite_write(write.perform()).unwrap();
        assert_eq!(ws.hotlist().entries()[0].alias.as_deref(), Some("my logs"));
        let write = ws
            .prepare_favorite_mutation(FavoriteMutationArgs {
                native_variables: Default::default(),
                expected_revision: receipt.revision,
                mutation: FavoriteMutation::Undo {
                    token: receipt.undo_token.unwrap(),
                },
            })
            .unwrap();
        ws.finish_favorite_write(write.perform()).unwrap();
        assert_eq!(ws.hotlist().entries(), original.entries());
        assert_fresh_process(&store, ws.hotlist());
    }
}
