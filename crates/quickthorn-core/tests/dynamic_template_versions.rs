//! favorite-dynamic-targets task 2.4: content-derived versions and rollback safety.
#![allow(clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::Arc;

use quickthorn_api::{
    ApiError, ApiErrorKind, FavoriteMutation, FavoriteMutationArgs, FavoritePlace,
    FavoritePlaceTarget, FavoriteRecord, FavoriteTarget, FavoriteViewPreset,
};
use quickthorn_core::{
    favorite_local_target, FavoriteError, FavoriteSnapshot, FavoriteStore, Workspace,
    HOTLIST_SCHEMA_VERSION,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, ProviderKind, VPath};

fn literal(id: &str) -> FavoriteRecord {
    FavoriteRecord::folder(
        id,
        id,
        favorite_local_target(&VPath::parse(&format!("/{id}")).expect("path")),
    )
}

fn dynamic(id: &str, remote: bool) -> FavoriteRecord {
    let target = if remote {
        FavoriteTarget::RemoteTemplate {
            connection_id: "server-a".into(),
            template: "logs/{yyyy-mm-dd}".into(),
        }
    } else {
        FavoriteTarget::Template {
            template: "{documents}/Reports/{yyyy}".into(),
        }
    };
    FavoriteRecord::folder(id, id, target)
}

fn pair(id: &str, left: FavoriteRecord, right: FavoriteRecord) -> FavoriteRecord {
    FavoriteRecord {
        place: FavoritePlace::Pair {
            left: left.folder_target().expect("left").clone().into(),
            right: right.folder_target().expect("right").clone().into(),
        },
        ..literal(id)
    }
}

fn preset() -> FavoriteRecord {
    FavoriteRecord {
        place: FavoritePlace::Folder(FavoritePlaceTarget {
            target: literal("preset").folder_target().expect("literal").clone(),
            view: Some(FavoriteViewPreset {
                filter: Some("*.log".into()),
                ..Default::default()
            }),
        }),
        ..literal("preset")
    }
}

fn encoded(version: u32, records: &[FavoriteRecord]) -> String {
    #[derive(serde::Serialize)]
    struct Document<'a> {
        version: u32,
        revision: u64,
        favorite: &'a [FavoriteRecord],
    }
    toml::to_string_pretty(&Document {
        version,
        revision: 7,
        favorite: records,
    })
    .expect("encode document")
}

fn fixture(version: u32, records: &[FavoriteRecord]) -> (tempfile::TempDir, FavoriteStore) {
    let directory = tempfile::tempdir().expect("tempdir");
    let store = FavoriteStore::at(directory.path().join("hotlist.toml"));
    std::fs::write(store.path(), encoded(version, records)).expect("seed");
    (directory, store)
}

fn backup(store: &FavoriteStore, version: u32) -> PathBuf {
    store
        .path()
        .with_file_name(format!("hotlist.toml.v{version}.bak"))
}

fn bytes(store: &FavoriteStore) -> Vec<u8> {
    std::fs::read(store.path()).expect("store bytes")
}

fn fresh(store: &FavoriteStore, version: u32) -> FavoriteSnapshot {
    let document: toml::Value =
        toml::from_str(std::str::from_utf8(&bytes(store)).expect("utf8")).expect("document");
    assert_eq!(document["version"].as_integer(), Some(i64::from(version)));
    FavoriteStore::at(store.path())
        .load()
        .expect("fresh handle")
}

fn add(record: FavoriteRecord) -> FavoriteMutation {
    FavoriteMutation::Add { record }
}

fn remove(id: &str) -> FavoriteMutation {
    FavoriteMutation::Remove { id: id.into() }
}

fn workspace(store: &FavoriteStore) -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(FakeVfs::builder().build().with_kind(ProviderKind::Local)),
    );
    let mut workspace = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");
    workspace
        .attach_hotlist_store(store.clone())
        .expect("attach");
    workspace
}

#[test]
fn fresh_dynamic_stores_publish_v4_without_a_nonexistent_prior_backup() {
    assert_eq!(HOTLIST_SCHEMA_VERSION, 4);
    for remote in [false, true] {
        let directory = tempfile::tempdir().expect("tempdir");
        let store = FavoriteStore::at(directory.path().join("hotlist.toml"));
        let record = dynamic("dynamic", remote);
        let (saved, result) = store.mutate(None, add(record.clone())).expect("first save");
        assert!(result.changed);
        assert_eq!(fresh(&store, 4), saved);
        assert_eq!(saved.entries(), &[record]);
        for version in [1, 2, 3] {
            assert!(!backup(&store, version).exists());
        }
    }
}

#[test]
fn the_first_dynamic_add_or_edit_backs_up_the_exact_prior_v2_or_v3_document() {
    for version in [2, 3] {
        for remote in [false, true] {
            for edit in [false, true] {
                let mut records = vec![literal("kept")];
                if version == 3 {
                    records.push(preset());
                }
                let (_directory, store) = fixture(version, &records);
                let before = store.load().expect("before");
                let prior = bytes(&store);
                let id = if edit { "kept" } else { "dynamic" };
                let record = dynamic(id, remote);
                let mutation = if edit {
                    FavoriteMutation::Edit {
                        record: record.clone(),
                    }
                } else {
                    add(record.clone())
                };
                let (saved, result) = store
                    .mutate(Some(&before.revision()), mutation)
                    .expect("safe upgrade");
                assert!(result.changed);
                assert_ne!(saved.revision(), before.revision());
                assert_eq!(fresh(&store, 4), saved);
                assert_eq!(saved.get_id(id), Some(&record));
                assert_eq!(
                    std::fs::read(backup(&store, version)).expect("backup"),
                    prior
                );
                assert_eq!(
                    FavoriteStore::at(backup(&store, version))
                        .load()
                        .expect("recover"),
                    before
                );
            }
        }
    }
}

#[test]
fn either_pair_side_requires_v4_and_replacing_its_last_template_returns_to_v3() {
    for remote in [false, true] {
        for dynamic_left in [false, true] {
            let (_directory, store) = fixture(2, &[literal("kept")]);
            let prior = bytes(&store);
            let dynamic = dynamic("dynamic", remote);
            let literal = literal("side");
            let record = if dynamic_left {
                pair("pair", dynamic, literal)
            } else {
                pair("pair", literal, dynamic)
            };
            let (saved, _) = store
                .mutate(None, add(record.clone()))
                .expect("dynamic pair");
            assert_eq!(fresh(&store, 4), saved);
            assert_eq!(saved.get_id("pair"), Some(&record));
            let plain = pair("pair", self::literal("left"), self::literal("right"));
            let (saved, _) = store
                .mutate(
                    None,
                    FavoriteMutation::Edit {
                        record: plain.clone(),
                    },
                )
                .expect("replace side");
            assert_eq!(fresh(&store, 3), saved);
            assert_eq!(saved.get_id("pair"), Some(&plain));
            assert_eq!(
                std::fs::read(backup(&store, 2)).expect("first backup"),
                prior
            );
            assert!(!backup(&store, 3).exists(), "downgrades do not back up v4");
        }
    }
}

#[test]
fn removal_keeps_v4_until_the_last_dynamic_then_uses_the_remaining_content_version() {
    for remaining in [
        vec![literal("kept")],
        vec![preset()],
        vec![pair("pair", literal("left"), literal("right"))],
        vec![],
    ] {
        let needed = if remaining.iter().any(|record| {
            matches!(record.place, FavoritePlace::Pair { .. })
                || record.place.targets().any(|target| target.view.is_some())
        }) {
            3
        } else {
            2
        };
        let mut records = remaining.clone();
        records.extend([dynamic("local", false), dynamic("remote", true)]);
        let (_directory, store) = fixture(4, &records);
        let (first, _) = store.mutate(None, remove("local")).expect("one remains");
        assert_eq!(fresh(&store, 4), first);
        let (last, _) = store.mutate(None, remove("remote")).expect("last removed");
        assert_eq!(fresh(&store, needed), last);
        assert_eq!(last.entries(), remaining);
        assert!(!backup(&store, 2).exists());
        assert!(!backup(&store, 3).exists());
    }
}

#[test]
fn existing_backups_and_the_first_upgrade_backup_survive_repeated_raises() {
    for version in [2, 3] {
        let records = if version == 2 {
            vec![literal("kept")]
        } else {
            vec![preset()]
        };
        let (_directory, store) = fixture(version, &records);
        let preserved = b"an older recoverable document, never overwritten";
        for earlier in 1..=version {
            std::fs::write(backup(&store, earlier), preserved).expect("older backup");
        }
        store
            .mutate(None, add(dynamic("dynamic", false)))
            .expect("existing regular backup is kept");
        fresh(&store, 4);
        store.mutate(None, remove("dynamic")).expect("lower");
        fresh(&store, version);
        store
            .mutate(None, add(dynamic("dynamic", true)))
            .expect("raise again");
        fresh(&store, 4);
        for earlier in 1..=version {
            assert_eq!(
                std::fs::read(backup(&store, earlier)).expect("preserved"),
                preserved
            );
        }
    }

    let (_directory, store) = fixture(2, &[literal("kept")]);
    let original = bytes(&store);
    store
        .mutate(None, add(dynamic("dynamic", false)))
        .expect("first raise");
    store.mutate(None, remove("dynamic")).expect("lower");
    assert_ne!(bytes(&store), original, "revision advances on removal");
    store
        .mutate(None, add(dynamic("dynamic", true)))
        .expect("second raise");
    assert_eq!(
        std::fs::read(backup(&store, 2)).expect("original backup"),
        original
    );
}

#[test]
fn unchanged_v4_mutations_and_v4_edits_do_not_create_upgrade_backups() {
    let original = dynamic("dynamic", false);
    let (_directory, store) = fixture(4, std::slice::from_ref(&original));
    let before = store.load().expect("v4");
    let prior = bytes(&store);
    let (unchanged, result) = store
        .mutate(Some(&before.revision()), add(original.clone()))
        .expect("duplicate");
    assert!(!result.changed);
    assert_eq!(unchanged, before);
    assert_eq!(bytes(&store), prior);
    let mut edited = original;
    edited.name = "Renamed".into();
    let (saved, _) = store
        .mutate(
            Some(&before.revision()),
            FavoriteMutation::Edit {
                record: edited.clone(),
            },
        )
        .expect("edit v4");
    assert_eq!(fresh(&store, 4), saved);
    assert_eq!(saved.entries(), &[edited]);
    for version in [1, 2, 3] {
        assert!(!backup(&store, version).exists());
    }
}

#[test]
fn backup_failure_aborts_dynamic_add_and_edit_without_publishing_live_or_durable_state() {
    for version in [2, 3] {
        for edit in [false, true] {
            let mut records = vec![literal("kept")];
            if version == 3 {
                records.push(preset());
            }
            let (_directory, store) = fixture(version, &records);
            std::fs::create_dir(backup(&store, version)).expect("block exclusive backup");
            let mut workspace = workspace(&store);
            let before = workspace.hotlist().clone();
            let prior = bytes(&store);
            let record = dynamic(if edit { "kept" } else { "dynamic" }, false);
            let mutation = if edit {
                FavoriteMutation::Edit { record }
            } else {
                add(record)
            };
            let error = ApiError::from(
                workspace
                    .hotlist_mutate(FavoriteMutationArgs {
                        native_variables: Default::default(),
                        expected_revision: before.revision(),
                        mutation,
                    })
                    .expect_err("backup creation must fail"),
            );
            assert_eq!(error.kind, ApiErrorKind::HotlistIo, "{error:?}");
            assert_eq!(
                error.target.as_deref(),
                Some(backup(&store, version).to_str().expect("path"))
            );
            assert_eq!(workspace.hotlist(), &before);
            assert_eq!(bytes(&store), prior);
            assert_eq!(fresh(&store, version), before);
            assert!(backup(&store, version).is_dir());
        }
    }
}

#[test]
fn undo_raises_with_a_backup_of_the_actual_prior_document_and_can_lower_again() {
    for version in [2, 3] {
        let mut records = vec![literal("kept"), dynamic("dynamic", false)];
        if version == 3 {
            records.push(preset());
        }
        let (_directory, store) = fixture(4, &records);
        let mut workspace = workspace(&store);
        let original = workspace.hotlist().clone();
        workspace
            .hotlist_mutate(FavoriteMutationArgs {
                native_variables: Default::default(),
                expected_revision: original.revision(),
                mutation: remove("dynamic"),
            })
            .expect("remove");
        let removed = workspace
            .take_favorite_mutation_result()
            .expect("remove receipt");
        let prior = bytes(&store);
        let lower = fresh(&store, version);
        workspace
            .hotlist_mutate(FavoriteMutationArgs {
                native_variables: Default::default(),
                expected_revision: removed.revision,
                mutation: FavoriteMutation::Undo {
                    token: removed.undo_token.expect("undo"),
                },
            })
            .expect("restore dynamic");
        let restored = fresh(&store, 4);
        assert_eq!(workspace.hotlist(), &restored);
        assert_eq!(restored.entries(), original.entries());
        assert_ne!(restored.revision(), original.revision());
        assert_eq!(
            std::fs::read(backup(&store, version)).expect("actual prior bytes"),
            prior
        );
        assert_eq!(
            FavoriteStore::at(backup(&store, version))
                .load()
                .expect("recover"),
            lower
        );
        let lowered = store
            .restore(&restored.revision(), &lower)
            .expect("restore lower content");
        assert_eq!(fresh(&store, version), lowered);
        assert_eq!(lowered.entries(), lower.entries());
        assert_eq!(
            std::fs::read(backup(&store, version)).expect("backup kept"),
            prior
        );
    }
}

#[test]
fn undo_backup_failure_retains_the_lower_document_live_state_and_retry_token() {
    let (_directory, store) = fixture(4, &[literal("kept"), dynamic("dynamic", false)]);
    let mut workspace = workspace(&store);
    workspace
        .hotlist_mutate(FavoriteMutationArgs {
            native_variables: Default::default(),
            expected_revision: workspace.hotlist().revision(),
            mutation: remove("dynamic"),
        })
        .expect("remove");
    let result = workspace.take_favorite_mutation_result().expect("receipt");
    let token = result.undo_token.expect("undo token");
    let before = workspace.hotlist().clone();
    let prior = bytes(&store);
    std::fs::create_dir(backup(&store, 2)).expect("block backup");
    let args = FavoriteMutationArgs {
        native_variables: Default::default(),
        expected_revision: result.revision,
        mutation: FavoriteMutation::Undo { token },
    };
    let error = ApiError::from(
        workspace
            .hotlist_mutate(args.clone())
            .expect_err("undo cannot back up"),
    );
    assert_eq!(error.kind, ApiErrorKind::HotlistIo);
    assert_eq!(workspace.hotlist(), &before);
    assert_eq!(bytes(&store), prior);
    assert_eq!(fresh(&store, 2), before);
    std::fs::remove_dir(backup(&store, 2)).expect("repair backup destination");
    workspace.hotlist_refresh().expect("re-enable mutations");
    workspace.hotlist_mutate(args).expect("retry retained undo");
    assert_eq!(fresh(&store, 4).entries().len(), before.entries().len() + 1);
    assert_eq!(std::fs::read(backup(&store, 2)).expect("backup"), prior);
}

#[test]
fn earlier_declared_versions_reject_dynamic_folders_and_both_pair_sides_untouched() {
    for remote in [false, true] {
        for record in [
            dynamic("folder", remote),
            pair("left", dynamic("dynamic", remote), literal("right")),
            pair("right", literal("left"), dynamic("dynamic", remote)),
        ] {
            for version in [2, 3] {
                let (_directory, store) = fixture(version, std::slice::from_ref(&record));
                let prior = bytes(&store);
                for error in [
                    store.load().expect_err("earlier version"),
                    store
                        .mutate(None, add(literal("new")))
                        .expect_err("mutations fail closed"),
                ] {
                    assert!(matches!(error, FavoriteError::Syntax { .. }), "{error:?}");
                }
                assert_eq!(bytes(&store), prior);
                assert!(!backup(&store, 2).exists());
                assert!(!backup(&store, 3).exists());
            }
        }
    }
}

#[test]
fn unsupported_versions_are_reported_before_decoding_unknown_targets_without_rewriting() {
    let (_directory, store) = fixture(5, &[literal("kept")]);
    let body =
        encoded(5, &[literal("kept")]).replace("kind = \"local\"", "kind = \"future_target\"");
    assert!(body.contains("future_target"));
    std::fs::write(store.path(), &body).expect("future document");
    for error in [
        store.load().expect_err("future version"),
        store
            .mutate(None, add(literal("new")))
            .expect_err("future mutation"),
    ] {
        assert_eq!(
            error,
            FavoriteError::UnsupportedVersion {
                found: 5,
                supported: 4
            }
        );
    }
    assert_eq!(bytes(&store), body.as_bytes());
    assert!(!backup(&store, 2).exists());
    assert!(!backup(&store, 3).exists());
}

/// Portable fixture of the pre-v4 reader's envelope gate, before target decode.
/// This does not stand in for the separately preserved, executed older CLI.
fn version_three_reader(store: &FavoriteStore) -> Result<FavoriteSnapshot, FavoriteError> {
    let body = std::fs::read_to_string(store.path()).expect("old reader input");
    let value: toml::Value = toml::from_str(&body).expect("old reader envelope");
    let found = u64::try_from(value["version"].as_integer().expect("version")).expect("unsigned");
    if !matches!(found, 1..=3) {
        return Err(FavoriteError::UnsupportedVersion {
            found,
            supported: 3,
        });
    }
    toml::from_str(&body).map_err(|error| FavoriteError::Syntax {
        path: store.path().display().to_string(),
        reason: error.to_string(),
    })
}

#[test]
fn an_older_version_reader_reports_the_new_writers_version_without_rewriting() {
    let (_directory, store) = fixture(2, &[literal("kept")]);
    let before = version_three_reader(&store).expect("older reader accepts v2 fixture");
    let prior = bytes(&store);
    store
        .mutate(Some(&before.revision()), add(dynamic("dynamic", true)))
        .expect("new writer");
    let published = bytes(&store);
    assert_eq!(
        version_three_reader(&store).expect_err("older reader refuses v4"),
        FavoriteError::UnsupportedVersion {
            found: 4,
            supported: 3
        }
    );
    assert_eq!(bytes(&store), published);
    assert_eq!(std::fs::read(backup(&store, 2)).expect("rollback"), prior);
    assert_eq!(
        version_three_reader(&FavoriteStore::at(backup(&store, 2)))
            .expect("older reader can recover"),
        before
    );
    assert_eq!(fresh(&store, 4).entries().len(), before.entries().len() + 1);
}
