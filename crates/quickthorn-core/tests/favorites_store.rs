//! V2 identity, transaction and migration contracts.
#![allow(clippy::expect_used)]
use std::fs;
use std::process::Command;

use quickthorn_api::{FavoriteGroup, FavoriteMutation, FavoriteRecord, FavoriteTarget};
use quickthorn_core::{favorite_local_path, favorite_local_target, FavoriteError, FavoriteStore};
use quickthorn_vfs::VPath;

fn record(name: &str, path: &str) -> FavoriteRecord {
    FavoriteRecord {
        id: String::new(),
        name: name.into(),
        place: quickthorn_api::FavoritePlace::Folder(
            favorite_local_target(&VPath::parse(path).expect("path")).into(),
        ),
        group_id: None,
        alias: None,
        quick_key: None,
    }
}

#[test]
fn group_alias_and_component_limits_reject_without_truncation() {
    let dir = tempfile::tempdir().expect("directory");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    let before = add(&store, record("kept", "/a"));
    let bytes = fs::read(store.path()).expect("document");
    let mut edited = before.entries()[0].clone();
    edited.alias = Some("é".repeat(33));
    assert!(
        matches!(store.mutate(Some(&before.revision()), FavoriteMutation::Edit { record: edited }), Err(FavoriteError::Validation { field, .. }) if field == "alias")
    );
    assert_eq!(fs::read(store.path()).expect("not truncated"), bytes);
    let mut document = String::from("version=2\nrevision=0\n");
    for n in 0..257 {
        document.push_str(&format!("[[group]]\nid='g{n}'\nname='Group {n}'\n"));
    }
    fs::write(store.path(), &document).expect("too many groups");
    assert!(
        matches!(store.load(), Err(FavoriteError::Limit { field, max: 256 }) if field == "groups")
    );
    assert_eq!(
        fs::read_to_string(store.path()).expect("not truncated"),
        document
    );
    for value in ["a/b", ".", "..", "a\0b"] {
        let target = FavoriteTarget::Local {
            segments: vec![quickthorn_api::FavoritePathSegment::Text {
                value: value.into(),
            }],
        };
        assert!(favorite_local_path(&target).is_err());
    }
    #[cfg(windows)]
    for value in ["a\\b", "C:", "\\absolute"] {
        let target = FavoriteTarget::Local {
            segments: vec![quickthorn_api::FavoritePathSegment::Text {
                value: value.into(),
            }],
        };
        assert!(
            favorite_local_path(&target).is_err(),
            "invalid Windows component {value}"
        );
    }
}

#[cfg(windows)]
#[test]
fn replacement_failure_preserves_v2_and_failed_migration_keeps_exclusive_backup() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = tempfile::tempdir().expect("directory");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    let before = add(&store, record("kept", "/a"));
    let original = fs::read(store.path()).expect("original");
    // Allow readers/writers but refuse deleting this inode, so the unique
    // temporary write succeeds and actual atomic replacement fails.
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(0x1 | 0x2)
        .open(store.path())
        .expect("held original");
    assert!(matches!(
        store.mutate(
            Some(&before.revision()),
            FavoriteMutation::Add {
                record: record("second", "/b")
            }
        ),
        Err(FavoriteError::Io { .. })
    ));
    assert_eq!(fs::read(store.path()).expect("unchanged"), original);
    drop(held);
    let legacy = "version=1\n[[entry]]\nname='kept'\npath='/a'\n";
    fs::write(store.path(), legacy).expect("legacy");
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(0x1 | 0x2)
        .open(store.path())
        .expect("held legacy");
    assert!(matches!(store.load(), Err(FavoriteError::Io { .. })));
    assert_eq!(
        fs::read_to_string(store.path()).expect("legacy intact"),
        legacy
    );
    assert_eq!(
        fs::read_to_string(store.backup_path()).expect("rollback intact"),
        legacy
    );
    assert_eq!(
        fs::read_dir(dir.path()).expect("siblings").count(),
        3,
        "failed writers remove only their unique temporary file"
    );
    drop(held);
    assert_eq!(
        store
            .load()
            .expect("retry migration reuses exact backup")
            .entries()
            .len(),
        1
    );
}

fn add(store: &FavoriteStore, record: FavoriteRecord) -> quickthorn_core::FavoriteSnapshot {
    store
        .mutate(None, FavoriteMutation::Add { record })
        .expect("save favorite")
        .0
}

#[test]
fn missing_file_stays_missing_and_same_label_paths_have_durable_ids() {
    let dir = tempfile::tempdir().expect("directory");
    let store = FavoriteStore::at(dir.path().join("nested/hotlist.toml"));
    assert!(store.load().expect("empty").entries().is_empty());
    assert!(!store.path().exists());
    assert!(!store.path().parent().expect("parent").exists());
    let first = add(&store, record("src", "/client-a/src"));
    let second = add(&store, record("src", "/client-b/src"));
    assert_eq!(second.entries().len(), 2);
    assert_ne!(second.entries()[0].id, second.entries()[1].id);
    assert_eq!(first.entries()[0].id, second.entries()[0].id);
    assert_eq!(
        FavoriteStore::at(store.path()).load().expect("fresh read"),
        second
    );
    assert!(matches!(
        second.get_name("src"),
        Err(FavoriteError::Ambiguous { .. })
    ));
    let (same, result) = store
        .mutate(
            None,
            FavoriteMutation::Add {
                record: record("renamed?", "/client-a/src"),
            },
        )
        .expect("same target");
    assert!(!result.changed);
    assert_eq!(same, second);
    assert_eq!(
        result.record_id.as_deref(),
        Some(second.entries()[0].id.as_str())
    );
}

#[test]
fn versionless_and_v1_migrate_once_preserving_aliases_order_and_exact_backup() {
    for version in ["", "version = 1\n"] {
        let dir = tempfile::tempdir().expect("directory");
        let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
        let legacy = format!("{version}# user comment\n[[entry]]\nname = 'first'\npath = '/same'\n[[entry]]\nname = 'alias'\npath = '/same'\n[[entry]]\nname = 'remote'\npath = '/remote/sftp/temporary/deep'\n");
        fs::write(store.path(), &legacy).expect("legacy fixture");
        let snapshot = store.load().expect("migrate");
        assert_eq!(
            snapshot
                .entries()
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            ["first", "alias", "remote"]
        );
        assert_eq!(
            *snapshot.entries()[0].folder_target().expect("folder"),
            *snapshot.entries()[1].folder_target().expect("folder")
        );
        assert_ne!(snapshot.entries()[0].id, snapshot.entries()[1].id);
        assert!(matches!(
            *snapshot.entries()[2].folder_target().expect("folder"),
            FavoriteTarget::UnresolvedLegacy { .. }
        ));
        assert_eq!(
            fs::read_to_string(store.backup_path()).expect("backup"),
            legacy
        );
        assert_eq!(
            FavoriteStore::at(store.path())
                .load()
                .expect("second handle"),
            snapshot
        );
        assert!(fs::read_to_string(store.path())
            .expect("v2 document")
            .starts_with("version = 2"));
    }
}

#[test]
fn ambiguous_legacy_archive_routes_remain_repairable_but_cannot_be_added() {
    let dir = tempfile::tempdir().expect("directory");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    let legacy = "version=1\n[[entry]]\nname='Archive folder'\npath='/files/example.zip/deep'\n";
    fs::write(store.path(), legacy).expect("legacy");
    let snapshot = store.load().expect("retain ambiguity");
    assert!(
        matches!(snapshot.entries()[0].folder_target().expect("folder"), FavoriteTarget::UnresolvedLegacy {path, reason} if path == "/files/example.zip/deep" && reason.contains("archive"))
    );
    let mut record = snapshot.entries()[0].clone();
    record.id.clear();
    assert!(
        matches!(store.mutate(None, FavoriteMutation::Add { record }), Err(FavoriteError::Validation { field, .. }) if field == "target")
    );
    assert_eq!(store.load().expect("unchanged"), snapshot);
}

#[test]
fn invalid_or_oversized_legacy_and_backup_failure_preserve_original() {
    for legacy in [
        "[[entry]]\nname='same'\npath='/a'\n[[entry]]\nname='same'\npath='/b'\n".to_owned(),
        "version=42\n".to_owned(),
        "version=1\nunknown=true\n".to_owned(),
        format!("[[entry]]\nname='{}'\npath='/a'\n", "x".repeat(257)),
        "[[entry]]\nname='a'\npath='relative'\n".to_owned(),
    ] {
        let dir = tempfile::tempdir().expect("directory");
        let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
        fs::write(store.path(), &legacy).expect("fixture");
        assert!(store.load().is_err());
        assert_eq!(fs::read_to_string(store.path()).expect("unchanged"), legacy);
        assert!(!store.backup_path().exists());
    }
    let dir = tempfile::tempdir().expect("directory");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    let legacy = "[[entry]]\nname='kept'\npath='/a'\n";
    fs::write(store.path(), legacy).expect("fixture");
    fs::write(store.backup_path(), "another older snapshot").expect("existing backup");
    assert!(matches!(store.load(), Err(FavoriteError::Io { .. })));
    assert_eq!(fs::read_to_string(store.path()).expect("unchanged"), legacy);
    assert_eq!(
        fs::read_to_string(store.backup_path()).expect("kept backup"),
        "another older snapshot"
    );
}

#[test]
fn edits_group_removal_reorder_and_undo_require_the_observed_revision() {
    let dir = tempfile::tempdir().expect("directory");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    let first = add(&store, record("first", "/a"));
    let (grouped, _) = store
        .mutate(
            Some(&first.revision()),
            FavoriteMutation::SaveGroup {
                group: FavoriteGroup {
                    id: String::new(),
                    name: "Work".into(),
                },
            },
        )
        .expect("group");
    let group_id = grouped.groups()[0].id.clone();
    let mut edited = grouped.entries()[0].clone();
    edited.name = "Changed label".into();
    edited.alias = Some("Src".into());
    edited.quick_key = Some(3);
    edited.group_id = Some(group_id.clone());
    let (changed, _) = store
        .mutate(
            Some(&grouped.revision()),
            FavoriteMutation::Edit {
                record: edited.clone(),
            },
        )
        .expect("edit");
    assert_eq!(changed.entries()[0].id, first.entries()[0].id);
    assert_eq!(
        favorite_local_path(changed.entries()[0].folder_target().expect("folder"))
            .expect("path")
            .display(),
        "/a"
    );
    assert!(matches!(
        store.mutate(
            Some(&first.revision()),
            FavoriteMutation::Remove {
                id: edited.id.clone()
            }
        ),
        Err(FavoriteError::Conflict)
    ));
    let before = add(&store, record("second", "/b"));
    let (reordered, _) = store
        .mutate(
            Some(&before.revision()),
            FavoriteMutation::Reorder {
                id: before.entries()[1].id.clone(),
                before: Some(before.entries()[0].id.clone()),
            },
        )
        .expect("reorder");
    assert_eq!(reordered.entries()[0].name, "second");
    let restored = store
        .restore(&reordered.revision(), &before)
        .expect("revision checked undo");
    assert_eq!(restored.entries(), before.entries());
    assert_ne!(restored.revision(), before.revision());
    assert!(matches!(
        store.restore(&reordered.revision(), &before),
        Err(FavoriteError::Conflict)
    ));
    let (ungrouped, _) = store
        .mutate(
            Some(&restored.revision()),
            FavoriteMutation::RemoveGroup { id: group_id },
        )
        .expect("remove group");
    assert!(ungrouped.groups().is_empty());
    assert!(ungrouped
        .entries()
        .iter()
        .all(|entry| entry.group_id.is_none()));
}

#[test]
fn alias_slot_field_and_target_errors_never_publish_partial_state() {
    let dir = tempfile::tempdir().expect("directory");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    let mut first = record("a", "/a");
    first.alias = Some("ÄSRC".into());
    first.quick_key = Some(1);
    let saved = add(&store, first);
    let before = fs::read(store.path()).expect("bytes");
    let mut cases = vec![];
    let mut alias = record("b", "/b");
    alias.alias = Some("äsRc".into());
    cases.push(alias);
    let mut slot = record("b", "/b");
    slot.quick_key = Some(1);
    cases.push(slot);
    let mut too_long = record("b", "/b");
    too_long.name = "x".repeat(257);
    cases.push(too_long);
    let mut bad_slot = record("b", "/b");
    bad_slot.quick_key = Some(10);
    cases.push(bad_slot);
    let mut absent_group = record("b", "/b");
    absent_group.group_id = Some("gone".into());
    cases.push(absent_group);
    let mut traversal = record("b", "/b");
    traversal.place = quickthorn_api::FavoritePlace::Folder(
        FavoriteTarget::SavedConnection {
            connection_id: "saved".into(),
            relative_path: "../secret".into(),
        }
        .into(),
    );
    cases.push(traversal);
    for record in cases {
        assert!(store
            .mutate(Some(&saved.revision()), FavoriteMutation::Add { record })
            .is_err());
        assert_eq!(fs::read(store.path()).expect("unchanged"), before);
    }
}

#[test]
fn os_lock_returns_busy_and_stale_temporary_files_are_not_data() {
    let dir = tempfile::tempdir().expect("directory");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    let saved = add(&store, record("kept", "/a"));
    let stale = dir.path().join("hotlist.toml.999999-99.tmp");
    fs::write(&stale, "partial").expect("stale file");
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(dir.path().join("hotlist.toml.lock"))
        .expect("lock file");
    lock.lock().expect("hold OS lock");
    assert_eq!(store.load().expect("read while writer holds lock"), saved);
    assert!(matches!(
        store.mutate(
            None,
            FavoriteMutation::Add {
                record: record("busy", "/b")
            }
        ),
        Err(FavoriteError::Busy)
    ));
    drop(lock);
    let next = add(&store, record("second", "/b"));
    assert_eq!(next.entries().len(), 2);
    assert_eq!(
        fs::read_to_string(&stale).expect("unpublished temporary"),
        "partial"
    );
}

#[test]
fn favorites_store_child_writer() {
    let Some(path) = std::env::var_os("QUICKTHORN_TEST_FAVORITE_STORE") else {
        return;
    };
    let number = std::env::var("QUICKTHORN_TEST_FAVORITE_WRITER").expect("writer identity");
    let store = FavoriteStore::at(path);
    for index in 0..8 {
        let draft = record("src", &format!("/writer-{number}/{index}"));
        let mut saved = false;
        // Busy is an explicit, bounded outcome under competition. A caller
        // retries the same intent; it must never lose another writer's data.
        for _ in 0..16 {
            match store.mutate(
                None,
                FavoriteMutation::Add {
                    record: draft.clone(),
                },
            ) {
                Ok(_) => {
                    saved = true;
                    break;
                }
                Err(FavoriteError::Busy) => {}
                Err(error) => panic!("writer failed: {error}"),
            }
        }
        assert!(saved, "writer could not retry its bounded busy outcome");
    }
}

#[test]
fn cooperating_processes_reload_under_the_same_os_lock() {
    let dir = tempfile::tempdir().expect("directory");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    let executable = std::env::current_exe().expect("test executable");
    let mut processes: Vec<_> = (0..4)
        .map(|number| {
            Command::new(&executable)
                .args([
                    "--exact",
                    "favorites_store::favorites_store_child_writer",
                    "--nocapture",
                ])
                .env("QUICKTHORN_TEST_FAVORITE_STORE", store.path())
                .env("QUICKTHORN_TEST_FAVORITE_WRITER", number.to_string())
                .stdout(std::process::Stdio::null())
                .spawn()
                .expect("writer process")
        })
        .collect();
    let outcomes: Vec<_> = processes
        .iter_mut()
        .map(|process| process.wait().expect("writer result"))
        .collect();
    assert!(outcomes.iter().all(|outcome| outcome.success()));
    let saved = store.load().expect("all writers");
    assert_eq!(
        saved.entries().len(),
        32,
        "serialized reloads preserve every independent write"
    );
    let ids: std::collections::HashSet<_> =
        saved.entries().iter().map(|record| &record.id).collect();
    assert_eq!(ids.len(), 32);
}

#[test]
fn manual_edit_without_revision_increment_still_conflicts() {
    let dir = tempfile::tempdir().expect("directory");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    let saved = add(&store, record("before", "/a"));
    let text = fs::read_to_string(store.path())
        .expect("document")
        .replace("name = \"before\"", "name = \"manual\"");
    fs::write(store.path(), &text).expect("external edit");
    assert!(matches!(
        store.mutate(
            Some(&saved.revision()),
            FavoriteMutation::Remove {
                id: saved.entries()[0].id.clone()
            }
        ),
        Err(FavoriteError::Conflict)
    ));
    assert_eq!(fs::read_to_string(store.path()).expect("preserved"), text);
}

#[test]
fn native_identity_survives_serialization_without_lossy_display_reparsing() {
    let dir = tempfile::tempdir().expect("directory");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    let (encoding, hex) = if cfg!(windows) {
        ("windows-utf16le", "610000d8")
    } else {
        ("unix-bytes", "61ff")
    };
    let mut draft = record("native name", "/a");
    draft.place = quickthorn_api::FavoritePlace::Folder(
        FavoriteTarget::Local {
            segments: vec![quickthorn_api::FavoritePathSegment::Native {
                encoding: encoding.into(),
                hex: hex.into(),
            }],
        }
        .into(),
    );
    let original =
        favorite_local_path(draft.folder_target().expect("folder")).expect("exact native path");
    assert!(original.segments()[0].as_os_str().to_str().is_none());
    let snapshot = add(&store, draft);
    let reloaded = FavoriteStore::at(store.path()).load().expect("reopen");
    let exact = favorite_local_path(reloaded.entries()[0].folder_target().expect("folder"))
        .expect("decoded target");
    assert_eq!(exact, original);
    assert_ne!(
        VPath::parse(&exact.display()).expect("display is a different path"),
        exact
    );
    assert_eq!(snapshot.entries(), reloaded.entries());
}

#[test]
fn count_target_and_file_bounds_refuse_without_truncating_input() {
    let dir = tempfile::tempdir().expect("directory");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    let mut draft = record("huge", "/a");
    draft.place = quickthorn_api::FavoritePlace::Folder(
        FavoriteTarget::SavedConnection {
            connection_id: "saved".into(),
            relative_path: "x".repeat(64 * 1024),
        }
        .into(),
    );
    assert!(matches!(
        store.mutate(None, FavoriteMutation::Add { record: draft }),
        Err(FavoriteError::Limit { .. })
    ));
    assert!(!store.path().exists());
    let entries: Vec<_> = (0..10_001)
        .map(|index| {
            let mut entry = record("src", &format!("/folder/{index}"));
            entry.id = format!("f{index}");
            entry
        })
        .collect();
    let document: quickthorn_core::FavoriteSnapshot = serde_json::from_value(
        serde_json::json!({"version": 2, "revision": 0, "favorite": entries}),
    )
    .expect("typed fixture");
    let body = toml::to_string(&document).expect("TOML fixture");
    fs::write(store.path(), &body).expect("oversized collection");
    assert!(matches!(
        store.load(),
        Err(FavoriteError::Limit { max: 10_000, .. })
    ));
    assert_eq!(
        fs::read_to_string(store.path()).expect("full original retained"),
        body
    );
    let file = fs::File::create(store.path()).expect("oversized file");
    file.set_len(16 * 1024 * 1024 + 1).expect("file bound");
    drop(file);
    assert!(matches!(
        store.load(),
        Err(FavoriteError::Limit {
            max: 16_777_216,
            ..
        })
    ));
    assert_eq!(
        fs::metadata(store.path()).expect("unchanged size").len(),
        16 * 1024 * 1024 + 1
    );
}
