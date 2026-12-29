//! favorite-places task 2.1: pair records and per-target presets in the store.
//!
//! The store reads v3 documents (task 2.1) and writes the lowest version its
//! content needs, backing up the v2 document before the first v3 publish
//! (task 2.2). A v3 fixture is encoded with the same record codec the store
//! publishes with and written straight to the file. Every assertion then goes
//! through a fresh `FavoriteStore` handle or the shared command dispatch.
#![allow(clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use quickthorn_api::{
    ApiErrorKind, Command, FavoriteGroup, FavoriteHiddenEntries, FavoriteLanding, FavoriteMutation,
    FavoritePlace, FavoritePlaceTarget, FavoriteRecord, FavoriteSortDirection, FavoriteSortKey,
    FavoriteTarget, FavoriteViewPreset, FavoriteViewSort, QueryResult,
};
use quickthorn_core::{
    build_registry, favorite_local_target, handle_command, FavoriteError, FavoriteStore, Workspace,
    MAX_FAVORITE_TARGET_BYTES,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, ProviderKind, VPath};
use serde::Serialize;
use serde_json::json;

fn local(path: &str) -> FavoriteTarget {
    favorite_local_target(&VPath::parse(path).expect("path"))
}

fn saved(connection: &str, relative: &str) -> FavoriteTarget {
    FavoriteTarget::SavedConnection {
        connection_id: connection.into(),
        relative_path: relative.into(),
    }
}

fn with_view(target: FavoriteTarget, view: FavoriteViewPreset) -> FavoritePlaceTarget {
    FavoritePlaceTarget {
        target,
        view: Some(view),
    }
}

fn pair_record(
    id: &str,
    name: &str,
    left: impl Into<FavoritePlaceTarget>,
    right: impl Into<FavoritePlaceTarget>,
) -> FavoriteRecord {
    FavoriteRecord {
        place: FavoritePlace::Pair {
            left: left.into(),
            right: right.into(),
        },
        ..FavoriteRecord::folder(id, name, local("/unused"))
    }
}

/// The store's own record codec in the document layout `publish` writes.
#[derive(Serialize)]
struct Document<'a> {
    version: u32,
    revision: u64,
    group: &'a [FavoriteGroup],
    favorite: &'a [FavoriteRecord],
}

fn encode(version: u32, groups: &[FavoriteGroup], records: &[FavoriteRecord]) -> String {
    toml::to_string_pretty(&Document {
        version,
        revision: 4,
        group: groups,
        favorite: records,
    })
    .expect("encode")
}

fn group() -> FavoriteGroup {
    FavoriteGroup {
        id: "group-photos".into(),
        name: "Photos".into(),
    }
}

/// Partial preset: only sort `mtime` `desc` and the `newest-file` landing.
fn partial_preset() -> FavoriteViewPreset {
    FavoriteViewPreset {
        sort: Some(FavoriteViewSort {
            key: FavoriteSortKey::Mtime,
            direction: FavoriteSortDirection::Desc,
        }),
        landing: Some(FavoriteLanding::NewestFile),
        ..Default::default()
    }
}

fn full_preset() -> FavoriteViewPreset {
    FavoriteViewPreset {
        sort: Some(FavoriteViewSort {
            key: FavoriteSortKey::Size,
            direction: FavoriteSortDirection::Asc,
        }),
        filter: Some(".jpg".into()),
        hidden: Some(FavoriteHiddenEntries::Hide),
        landing: Some(FavoriteLanding::NewestFile),
    }
}

/// A folder with a partial preset, then a fully described pair whose sides
/// differ in target form, preset and content.
fn place_records() -> Vec<FavoriteRecord> {
    let folder = FavoriteRecord {
        place: FavoritePlace::Folder(with_view(local("/var/log"), partial_preset())),
        quick_key: Some(2),
        ..FavoriteRecord::folder("favorite-logs", "Logs", local("/unused"))
    };
    let pair = FavoriteRecord {
        group_id: Some("group-photos".into()),
        alias: Some("imp".into()),
        quick_key: Some(5),
        ..pair_record(
            "pair-import",
            "Import to library",
            with_view(
                local("/home/me/camera/import"),
                FavoriteViewPreset {
                    hidden: Some(FavoriteHiddenEntries::Show),
                    ..Default::default()
                },
            ),
            with_view(saved("conn-nas", "photos/2026"), full_preset()),
        )
    };
    vec![folder, pair]
}

struct Fixture {
    store: FavoriteStore,
    _dir: tempfile::TempDir,
}

fn fixture_with(records: &[FavoriteRecord]) -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    std::fs::write(store.path(), encode(3, &[group()], records)).expect("seed v3");
    Fixture { store, _dir: dir }
}

fn bytes(store: &FavoriteStore) -> Vec<u8> {
    std::fs::read(store.path()).expect("file")
}

fn add(record: FavoriteRecord) -> FavoriteMutation {
    FavoriteMutation::Add { record }
}

fn assert_field(error: FavoriteError, expected: &str) {
    match error {
        FavoriteError::Validation { field, .. } | FavoriteError::Limit { field, .. } => {
            assert_eq!(field, expected);
        }
        other => panic!("expected a field error on `{expected}`, got {other:?}"),
    }
}

#[test]
fn v3_document_round_trips_pairs_presets_and_order_through_a_fresh_handle() {
    let records = place_records();
    let fixture = fixture_with(&records);
    let written = bytes(&fixture.store);

    let loaded = FavoriteStore::at(fixture.store.path())
        .load()
        .expect("v3 loads");

    // Order and every field survive; the loaded values are the encoded ones.
    assert_eq!(loaded.entries(), records.as_slice());
    assert_eq!(loaded.groups(), [group()].as_slice());
    assert_eq!(bytes(&fixture.store), written, "loading never rewrites");

    let folder = &loaded.entries()[0];
    assert_eq!(folder.quick_key, Some(2));
    let FavoritePlace::Folder(place) = &folder.place else {
        panic!("first record is a folder");
    };
    assert_eq!(place.target, local("/var/log"));
    let view = place.view.as_ref().expect("partial preset");
    // Exactly the two set fields; the others stay absent.
    assert_eq!(view.sort, partial_preset().sort);
    assert_eq!(view.landing, Some(FavoriteLanding::NewestFile));
    assert_eq!(view.filter, None);
    assert_eq!(view.hidden, None);

    let pair = loaded.get_id("pair-import").expect("pair");
    assert_eq!(pair.name, "Import to library");
    assert_eq!(pair.group_id.as_deref(), Some("group-photos"));
    assert_eq!(pair.alias.as_deref(), Some("imp"));
    assert_eq!(pair.quick_key, Some(5));
    let FavoritePlace::Pair { left, right } = &pair.place else {
        panic!("second record is a pair");
    };
    assert_eq!(left.target, local("/home/me/camera/import"));
    assert_eq!(right.target, saved("conn-nas", "photos/2026"));
    assert_eq!(
        left.view,
        Some(FavoriteViewPreset {
            hidden: Some(FavoriteHiddenEntries::Show),
            ..Default::default()
        })
    );
    assert_eq!(right.view, Some(full_preset()));
}

/// The layout frozen in the task 1.3 contract (hand-typed, not encoded).
#[test]
fn the_frozen_v3_layout_loads_with_each_target_on_its_own_side() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    std::fs::write(
        store.path(),
        r#"version = 3
revision = 4

[[group]]
id = "group-photos"
name = "Photos"

[[favorite]]
id = "favorite-logs"
name = "Logs"
quick_key = 2
[favorite.target]
kind = "local"
segments = [{ kind = "text", value = "var" }, { kind = "text", value = "log" }]
[favorite.target.view]
filter = ".log"
landing = "newest-file"
[favorite.target.view.sort]
key = "mtime"
direction = "desc"

[[favorite]]
id = "pair-import"
name = "Import to library"
kind = "pair"
group_id = "group-photos"
[favorite.left]
kind = "local"
segments = [{ kind = "text", value = "home" }, { kind = "text", value = "me" }, { kind = "text", value = "camera" }, { kind = "text", value = "import" }]
[favorite.left.view]
hidden = "show"
[favorite.right]
kind = "saved_connection"
connection_id = "conn-nas"
relative_path = "photos/2026"
[favorite.right.view.sort]
key = "name"
direction = "asc"
"#,
    )
    .expect("seed");
    let loaded = store.load().expect("frozen layout loads");
    let [logs, import] = loaded.entries() else {
        panic!("two records");
    };
    let view = logs.place.targets().next().and_then(|t| t.view.clone());
    assert_eq!(
        view,
        Some(FavoriteViewPreset {
            filter: Some(".log".into()),
            ..partial_preset()
        })
    );
    let FavoritePlace::Pair { left, right } = &import.place else {
        panic!("pair");
    };
    assert_eq!(left.target, local("/home/me/camera/import"));
    assert_eq!(right.target, saved("conn-nas", "photos/2026"));
    assert_eq!(
        right.view.as_ref().and_then(|v| v.sort),
        Some(FavoriteViewSort {
            key: FavoriteSortKey::Name,
            direction: FavoriteSortDirection::Asc,
        })
    );
}

#[test]
fn unknown_fields_and_malformed_places_in_a_v3_file_fail_and_leave_it_untouched() {
    let valid = encode(3, &[group()], &place_records());
    let cases = [
        (
            "record",
            valid.replacen("name = \"Logs\"", "name = \"Logs\"\nbogus = 1", 1),
        ),
        (
            "view",
            valid.replacen(
                "landing = \"newest-file\"",
                "landing = \"newest-file\"\nbogus = 1",
                1,
            ),
        ),
        // A sort key without a direction cannot decode.
        (
            "sort direction",
            valid.replacen("direction = \"desc\"\n", "", 1),
        ),
        (
            "landing literal",
            valid.replacen("newest-file", "newest_file", 1),
        ),
        (
            "pair kind folder",
            valid.replacen("kind = \"pair\"", "kind = \"folder\"", 1),
        ),
        (
            "version above 4",
            valid.replacen("version = 3", "version = 5", 1),
        ),
    ];
    for (label, document) in cases {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
        std::fs::write(store.path(), &document).expect("seed");
        let error = store.load().expect_err(label);
        let ok = if label == "version above 4" {
            matches!(error, FavoriteError::UnsupportedVersion { found: 5, .. })
        } else {
            matches!(error, FavoriteError::Syntax { .. })
        };
        assert!(ok, "{label}: {error:?}");
        assert_eq!(
            std::fs::read_to_string(store.path()).expect("file"),
            document,
            "{label}"
        );
    }
}

#[test]
fn a_loaded_v3_document_validates_every_side_and_preset() {
    let oversized = FavoriteTarget::Local {
        segments: vec![quickthorn_api::FavoritePathSegment::Text {
            value: "x".repeat(MAX_FAVORITE_TARGET_BYTES + 1),
        }],
    };
    let unresolved = FavoriteTarget::UnresolvedLegacy {
        path: "/remote/old".into(),
        reason: "legacy".into(),
    };
    let escape = FavoriteTarget::Local {
        segments: vec![quickthorn_api::FavoritePathSegment::Text { value: "..".into() }],
    };
    let filter = |value: &str| FavoriteViewPreset {
        filter: Some(value.into()),
        ..Default::default()
    };
    let cases: Vec<(&str, FavoriteRecord, &str)> = vec![
        (
            "oversized right",
            pair_record("p", "P", local("/a"), oversized.clone()),
            "right",
        ),
        (
            "oversized left",
            pair_record("p", "P", oversized, local("/a")),
            "left",
        ),
        (
            "unresolved right",
            pair_record("p", "P", local("/a"), unresolved.clone()),
            "right",
        ),
        (
            "unresolved left",
            pair_record("p", "P", unresolved, local("/a")),
            "left",
        ),
        (
            "escaping left",
            pair_record("p", "P", escape, local("/a")),
            "left",
        ),
        (
            "filter too long on the right",
            pair_record(
                "p",
                "P",
                local("/a"),
                with_view(local("/b"), filter(&"f".repeat(257))),
            ),
            "right",
        ),
        (
            "empty filter on the left",
            pair_record("p", "P", with_view(local("/a"), filter("")), local("/b")),
            "left",
        ),
        (
            "newline filter on a folder",
            FavoriteRecord {
                place: FavoritePlace::Folder(with_view(local("/a"), filter("a\nb"))),
                ..FavoriteRecord::folder("f", "F", local("/unused"))
            },
            "view",
        ),
    ];
    for (label, record, field) in cases {
        let fixture = fixture_with(&[record]);
        let before = bytes(&fixture.store);
        let error = fixture.store.load().expect_err(label);
        match &error {
            FavoriteError::Validation { field: got, .. }
            | FavoriteError::Limit { field: got, .. } => {
                assert_eq!(got, field, "{label}: {error:?}");
            }
            other => panic!("{label}: expected a field error, got {other:?}"),
        }
        assert_eq!(bytes(&fixture.store), before, "{label}");
    }
}

#[test]
fn a_filter_of_exactly_256_bytes_and_every_sort_pair_are_accepted() {
    let mut records = vec![FavoriteRecord {
        place: FavoritePlace::Folder(with_view(
            local("/edge"),
            FavoriteViewPreset {
                // 256 UTF-8 bytes: 128 two-byte characters.
                filter: Some("é".repeat(128)),
                ..Default::default()
            },
        )),
        ..FavoriteRecord::folder("edge", "Edge", local("/unused"))
    }];
    for (n, key) in [
        FavoriteSortKey::Name,
        FavoriteSortKey::Ext,
        FavoriteSortKey::Size,
        FavoriteSortKey::Mtime,
    ]
    .into_iter()
    .enumerate()
    {
        for (m, direction) in [FavoriteSortDirection::Asc, FavoriteSortDirection::Desc]
            .into_iter()
            .enumerate()
        {
            records.push(FavoriteRecord {
                place: FavoritePlace::Folder(with_view(
                    local(&format!("/sorted{n}{m}")),
                    FavoriteViewPreset {
                        sort: Some(FavoriteViewSort { key, direction }),
                        ..Default::default()
                    },
                )),
                ..FavoriteRecord::folder(format!("sorted-{n}-{m}"), "S", local("/unused"))
            });
        }
    }
    let fixture = fixture_with(&records);
    let loaded = fixture.store.load().expect("boundary values are valid");
    assert_eq!(loaded.entries(), records.as_slice());
}

#[test]
fn an_empty_preset_is_stored_as_no_preset() {
    // Loading normalizes an empty `view` table.
    let mut empty = FavoriteRecord {
        place: FavoritePlace::Folder(with_view(local("/a"), FavoriteViewPreset::default())),
        ..FavoriteRecord::folder("empty", "Empty", local("/unused"))
    };
    let fixture = fixture_with(std::slice::from_ref(&empty));
    assert!(std::fs::read_to_string(fixture.store.path())
        .expect("file")
        .contains("favorite.target.view"));
    let loaded = fixture.store.load().expect("loads");
    empty.place = FavoritePlace::Folder(local("/a").into());
    assert_eq!(loaded.entries(), [empty.clone()].as_slice());

    // Adding one needs no v3: the empty preset is dropped before the write.
    let dir = tempfile::tempdir().expect("tempdir");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    let with_empty = FavoriteRecord {
        place: FavoritePlace::Folder(with_view(local("/a"), FavoriteViewPreset::default())),
        ..FavoriteRecord::folder("", "Empty", local("/unused"))
    };
    let (snapshot, result) = store.mutate(None, add(with_empty)).expect("v2 write");
    assert!(result.changed);
    assert_eq!(snapshot.entries()[0].place, empty.place);
    let written = std::fs::read_to_string(store.path()).expect("file");
    assert!(written.contains("version = 2"), "{written}");
    assert!(!written.contains("view"), "{written}");
}

#[test]
fn an_invalid_side_rejects_the_whole_mutation_and_names_the_side() {
    let fixture = fixture_with(&place_records());
    let before = bytes(&fixture.store);
    let revision = fixture.store.load().expect("load").revision();
    let oversized = FavoriteTarget::Local {
        segments: vec![quickthorn_api::FavoritePathSegment::Text {
            value: "x".repeat(MAX_FAVORITE_TARGET_BYTES + 1),
        }],
    };
    let unresolved = FavoriteTarget::UnresolvedLegacy {
        path: "/remote/old".into(),
        reason: "legacy".into(),
    };
    let bad_filter = FavoriteViewPreset {
        filter: Some("a\nb".into()),
        ..Default::default()
    };
    let cases = [
        (
            "oversized right",
            pair_record("", "P", local("/a"), oversized.clone()),
            "right",
        ),
        (
            "unresolved right",
            pair_record("", "P", local("/a"), unresolved.clone()),
            "right",
        ),
        (
            "unresolved left",
            pair_record("", "P", unresolved, local("/a")),
            "left",
        ),
        (
            "bad preset on the left",
            pair_record("", "P", with_view(local("/a"), bad_filter), local("/b")),
            "left",
        ),
        // Both sides are checked in order, so the left is reported first.
        (
            "both bad",
            pair_record("", "P", oversized.clone(), oversized),
            "left",
        ),
    ];
    for (label, record, side) in cases {
        let error = fixture
            .store
            .mutate(Some(&revision), add(record))
            .expect_err(label);
        assert_field(error, side);
        assert_eq!(bytes(&fixture.store), before, "{label}: durable bytes");
        let fresh = FavoriteStore::at(fixture.store.path())
            .load()
            .expect("fresh");
        assert_eq!(fresh.revision(), revision, "{label}: revision");
    }

    // Edit takes the same validation.
    let mut edited = place_records().remove(1);
    edited.place = FavoritePlace::Pair {
        left: local("/home/me/camera/import").into(),
        right: with_view(
            saved("conn-nas", "photos"),
            FavoriteViewPreset {
                filter: Some(String::new()),
                ..Default::default()
            },
        ),
    };
    let error = fixture
        .store
        .mutate(Some(&revision), FavoriteMutation::Edit { record: edited })
        .expect_err("edit");
    assert_field(error, "right");
    assert_eq!(bytes(&fixture.store), before);
}

/// Task 2.2 replaced 2.1's write-time refusal: a valid new pair as the first
/// record of a store with no file is published as v3. No v2 document existed,
/// so there is nothing to back up.
#[test]
fn a_valid_new_pair_in_an_empty_store_is_published_as_v3_without_a_backup() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    // The same target may appear on both sides: that is valid content.
    let pair = pair_record("", "Same", local("/a"), local("/a"));
    let (_, result) = store.mutate(None, add(pair.clone())).expect("first pair");
    assert!(result.changed);
    assert_eq!(declared(&store), 3);
    assert!(!v2_backup(&store).exists());
    let expected = FavoriteRecord {
        id: result.record_id.expect("id"),
        ..pair
    };
    assert_eq!(fresh(&store).entries(), [expected]);
}

#[test]
fn adding_the_same_pair_returns_the_first_one_unchanged() {
    let target = |name: &str| local(&format!("/{name}"));
    let records = vec![
        // Same left, different right: not the same pair.
        pair_record("decoy-right", "Decoy right", target("a"), target("c")),
        // Swapped sides: not the same pair.
        pair_record("decoy-swapped", "Decoy swapped", target("b"), target("a")),
        // A single-folder favorite sharing a target stays independent.
        FavoriteRecord::folder("folder-a", "Folder A", target("a")),
        pair_record("first", "First", target("a"), target("b")),
        pair_record("second", "Second", target("a"), target("b")),
    ];
    let fixture = fixture_with(&records);
    let before = bytes(&fixture.store);
    let loaded = fixture.store.load().expect("load");

    // The request differs in label, ID, presets and order-irrelevant metadata.
    let request = FavoriteRecord {
        alias: Some("other".into()),
        ..pair_record(
            "",
            "Requested",
            with_view(target("a"), full_preset()),
            target("b"),
        )
    };
    let (snapshot, result) = fixture
        .store
        .mutate(Some(&loaded.revision()), add(request))
        .expect("reveal");
    assert_eq!(result.record_id.as_deref(), Some("first"));
    assert!(!result.changed);
    assert_eq!(snapshot.entries(), loaded.entries());
    assert_eq!(bytes(&fixture.store), before);
    assert_eq!(result.revision, loaded.revision());

    // A folder add reveals the folder, never a pair that shares its target.
    let (_, result) = fixture
        .store
        .mutate(None, add(FavoriteRecord::folder("", "Again", target("a"))))
        .expect("folder reveal");
    assert_eq!(result.record_id.as_deref(), Some("folder-a"));
    assert!(!result.changed);

    // With no folder favorite, a pair side's target is not a folder identity:
    // the folder is a new record and the pair is kept beside it.
    let only_pair = fixture_with(&[pair_record("only", "Only", target("a"), target("b"))]);
    let (snapshot, result) = only_pair
        .store
        .mutate(None, add(FavoriteRecord::folder("", "New", target("a"))))
        .expect("a new folder is not the pair");
    assert!(result.changed);
    assert_ne!(result.record_id.as_deref(), Some("only"));
    assert_eq!(snapshot.entries().len(), 2);
    assert_eq!(declared(&only_pair.store), 3, "the pair keeps v3");
}

// -- the real mutation path: shared command dispatch ----------------------

fn workspace(fixture: &Fixture) -> Workspace {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/left")
            .dir("/right")
            .dir("/a")
            .dir("/b")
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs);
    let mut ws = Workspace::new(
        mounts,
        VPath::parse("/left").expect("path"),
        VPath::parse("/right").expect("path"),
    )
    .expect("workspace");
    ws.attach_hotlist_store(fixture.store.clone())
        .expect("attach");
    ws
}

fn execute(
    ws: &mut Workspace,
    id: &str,
    args: serde_json::Value,
) -> Result<Option<QueryResult>, quickthorn_api::ApiError> {
    let command: Command =
        serde_json::from_value(json!({"Execute": {"id": id, "args": args}})).expect("wire");
    handle_command(ws, &build_registry().expect("registry"), command)
}

fn live_revision(ws: &Workspace) -> String {
    ws.hotlist_window(0, 0, None).expect("window").revision
}

fn target_json(target: &FavoriteTarget) -> serde_json::Value {
    serde_json::to_value(FavoritePlaceTarget::from(target.clone())).expect("target")
}

#[test]
fn hotlist_add_validates_each_pair_side_before_anything_else() {
    let fixture = fixture_with(&place_records());
    let mut ws = workspace(&fixture);
    let before = bytes(&fixture.store);
    let revision = live_revision(&ws);
    let oversized = FavoriteTarget::Local {
        segments: vec![quickthorn_api::FavoritePathSegment::Text {
            value: "x".repeat(MAX_FAVORITE_TARGET_BYTES + 1),
        }],
    };
    let unresolved = FavoriteTarget::UnresolvedLegacy {
        path: "/remote/old".into(),
        reason: "legacy".into(),
    };
    let valid = local("/a");

    // Local and unresolved sides fail in the shared command path.
    for (label, left, right, expected) in [
        (
            "right too large",
            target_json(&valid),
            target_json(&oversized),
            ApiErrorKind::FavoriteLimit {
                field: "right".into(),
                max: MAX_FAVORITE_TARGET_BYTES as u64,
            },
        ),
        (
            "left unresolved",
            target_json(&unresolved),
            target_json(&valid),
            ApiErrorKind::FavoriteValidation {
                field: "left".into(),
            },
        ),
        (
            "right names no valid form",
            target_json(&valid),
            json!({"kind": "local", "segments": [{"kind": "text", "value": ".."}]}),
            ApiErrorKind::FavoriteValidation {
                field: "right".into(),
            },
        ),
        (
            "right preset filter has a newline",
            target_json(&valid),
            {
                let mut right = target_json(&local("/b"));
                right["view"] = json!({"filter": "a\nb"});
                right
            },
            ApiErrorKind::FavoriteValidation {
                field: "right".into(),
            },
        ),
    ] {
        let error = execute(
            &mut ws,
            "hotlist.add",
            json!({"record": {"id": "", "name": "P", "kind": "pair", "left": left, "right": right}}),
        )
        .expect_err(label);
        assert_eq!(error.kind, expected, "{label}: {error:?}");
        assert_eq!(live_revision(&ws), revision, "{label}: live collection");
        assert_eq!(bytes(&fixture.store), before, "{label}: durable bytes");
    }
}

#[test]
fn hotlist_add_of_an_existing_pair_reveals_it_and_edit_validates_presets() {
    let target = |name: &str| local(&format!("/{name}"));
    let fixture = fixture_with(&[
        pair_record("first", "First", target("a"), target("b")),
        pair_record("second", "Second", target("a"), target("b")),
    ]);
    let mut ws = workspace(&fixture);
    let before = bytes(&fixture.store);
    let revision = live_revision(&ws);

    let result = execute(
        &mut ws,
        "hotlist.add",
        json!({"record": {"id": "", "name": "Again", "kind": "pair",
            "left": target_json(&target("a")), "right": target_json(&target("b"))},
            "expected_revision": revision}),
    )
    .expect("reveal");
    match result {
        Some(QueryResult::FavoriteMutation(result)) => {
            assert_eq!(result.record_id.as_deref(), Some("first"));
            assert!(!result.changed);
        }
        other => panic!("expected the existing pair, got {other:?}"),
    }
    assert_eq!(live_revision(&ws), revision);
    assert_eq!(bytes(&fixture.store), before);

    // An invalid preset on a pair edit is refused with the side named.
    let mut right = target_json(&target("b"));
    right["view"] = json!({"filter": ""});
    let error = execute(
        &mut ws,
        "hotlist.edit",
        json!({"expected_revision": revision, "mutation": {"kind": "edit", "record": {
            "id": "second", "name": "Second", "kind": "pair",
            "left": target_json(&target("a")), "right": right}}}),
    )
    .expect_err("empty filter");
    assert_eq!(
        error.kind,
        ApiErrorKind::FavoriteValidation {
            field: "right".into()
        }
    );
    assert_eq!(live_revision(&ws), revision);
    assert_eq!(bytes(&fixture.store), before);
}

/// Validation runs before the duplicate reveal (round-1 finding R1): an
/// invalid preset on an already saved target or pair is an error, never an
/// "unchanged" reveal of the saved record.
#[test]
fn validation_runs_before_the_duplicate_reveal_in_the_store() {
    let records = place_records();
    let fixture = fixture_with(&records);
    let before = bytes(&fixture.store);
    let bad = FavoriteViewPreset {
        filter: Some("a\nb".into()),
        ..Default::default()
    };
    let FavoritePlace::Pair { left, right } = &records[1].place else {
        panic!("pair");
    };
    let duplicate_folder = FavoriteRecord {
        place: FavoritePlace::Folder(with_view(local("/var/log"), bad.clone())),
        ..FavoriteRecord::folder("", "Again", local("/unused"))
    };
    let duplicate_pair = pair_record(
        "",
        "Again",
        left.target.clone(),
        with_view(right.target.clone(), bad),
    );
    for (label, record, field) in [
        ("folder", duplicate_folder, "view"),
        ("pair", duplicate_pair, "right"),
    ] {
        let error = fixture.store.mutate(None, add(record)).expect_err(label);
        assert_field(error, field);
        assert_eq!(bytes(&fixture.store), before, "{label}");
    }
}

/// A pair side naming a saved connection the workspace does not know is an
/// invalid side: the error names it, nothing is written, and no connection
/// attempt starts. A single-folder favorite keeps the generic error.
#[test]
fn hotlist_add_names_the_side_whose_saved_connection_is_unknown() {
    let fixture = fixture_with(&place_records());
    let mut ws = workspace(&fixture);
    let before = bytes(&fixture.store);
    let revision = live_revision(&ws);
    let attempts = (
        ws.connection_attempts().generation(),
        ws.connection_attempts().retained_count(),
    );
    let unknown = target_json(&saved("conn-missing", "photos"));
    let known_local = target_json(&local("/a"));

    for (side, left, right) in [
        ("right", known_local.clone(), unknown.clone()),
        ("left", unknown.clone(), known_local.clone()),
    ] {
        let error = execute(
            &mut ws,
            "hotlist.add",
            json!({"record": {"id": "", "name": "P", "kind": "pair", "left": left, "right": right}}),
        )
        .expect_err(side);
        assert_eq!(
            error.kind,
            ApiErrorKind::FavoriteValidation { field: side.into() },
            "{side}: {error:?}"
        );
        assert_eq!(error.target.as_deref(), Some(side));
        assert_eq!(live_revision(&ws), revision, "{side}: live collection");
        assert_eq!(bytes(&fixture.store), before, "{side}: durable bytes");
        assert_eq!(
            (
                ws.connection_attempts().generation(),
                ws.connection_attempts().retained_count()
            ),
            attempts,
            "{side}: no connection attempt"
        );
    }

    // A single-folder favorite keeps the generic typed error.
    let error = execute(
        &mut ws,
        "hotlist.add",
        json!({"record": {"id": "", "name": "F", "target": unknown}}),
    )
    .expect_err("folder");
    assert!(
        !matches!(error.kind, ApiErrorKind::FavoriteValidation { .. }),
        "{error:?}"
    );
    assert_eq!(live_revision(&ws), revision);
}

/// favorite-places task 4.1 (frontend-api): mutation arguments that create or
/// edit pairs or presets carry the expected store revision, a stale one is
/// refused with nothing written, and the store's bounds apply at the boundary.
#[test]
fn place_mutations_carry_and_enforce_the_expected_store_revision() {
    let fixture = fixture_with(&place_records());
    let mut ws = workspace(&fixture);
    let read = live_revision(&ws);
    let pair = json!({"id": "", "name": "P", "kind": "pair",
        "left": target_json(&local("/a")), "right": target_json(&local("/b"))});
    let mut preset_target = target_json(&local("/b"));
    preset_target["view"] = json!({"landing": "newest-file"});
    let preset = json!({"id": "", "name": "F", "target": preset_target});

    // Without a revision, a pair or a preset is refused by name and nothing
    // is written.
    let before = bytes(&fixture.store);
    for (label, record) in [("pair", &pair), ("preset", &preset)] {
        let error = execute(&mut ws, "hotlist.add", json!({"record": record})).expect_err(label);
        assert_eq!(
            error.kind,
            ApiErrorKind::FavoriteValidation {
                field: "expected_revision".into()
            },
            "{label}: {error:?}"
        );
        assert_eq!(live_revision(&ws), read, "{label}: live collection");
        assert_eq!(bytes(&fixture.store), before, "{label}: durable bytes");
    }

    // Another writer moves the store on: the revision this editor read is
    // stale, so its add and its edit are refused as conflicts.
    fixture
        .store
        .mutate(
            None,
            add(FavoriteRecord::folder("", "Other", local("/left"))),
        )
        .expect("out-of-band write");
    let before = bytes(&fixture.store);
    let mut edited = serde_json::to_value(&place_records()[0]).expect("record");
    edited["target"]["view"] = json!({"hidden": "show"});
    for (label, id, args) in [
        (
            "stale add",
            "hotlist.add",
            json!({"record": pair, "expected_revision": read}),
        ),
        (
            "stale edit",
            "hotlist.edit",
            json!({"expected_revision": read, "mutation": {"kind": "edit", "record": edited}}),
        ),
    ] {
        let error = execute(&mut ws, id, args).expect_err(label);
        assert_eq!(error.kind, ApiErrorKind::FavoriteConflict, "{label}");
        assert_eq!(bytes(&fixture.store), before, "{label}: durable bytes");
    }

    // An oversized preset filter is the store's typed field error at the
    // boundary, even with a current revision.
    let current = fresh(&fixture.store).revision();
    edited["target"]["view"] =
        json!({"filter": "f".repeat(quickthorn_core::MAX_FAVORITE_FILTER_BYTES + 1)});
    let error = execute(
        &mut ws,
        "hotlist.edit",
        json!({"expected_revision": current, "mutation": {"kind": "edit", "record": edited}}),
    )
    .expect_err("oversized filter");
    assert_eq!(
        error.kind,
        ApiErrorKind::FavoriteValidation {
            field: "view".into()
        }
    );
    assert_eq!(
        bytes(&fixture.store),
        before,
        "oversized filter: durable bytes"
    );

    // With the current revision the pair is published; a legacy folder Add
    // without a preset still needs none.
    execute(
        &mut ws,
        "hotlist.add",
        json!({"record": pair, "expected_revision": current}),
    )
    .expect("current revision");
    execute(
        &mut ws,
        "hotlist.add",
        json!({"record": {"id": "", "name": "Plain", "target": target_json(&local("/right"))}}),
    )
    .expect("a plain folder needs no revision");
    let names: Vec<_> = fresh(&fixture.store)
        .entries()
        .iter()
        .map(|record| record.name.clone())
        .collect();
    assert!(names.contains(&"P".to_string()), "{names:?}");
    assert!(names.contains(&"Plain".to_string()), "{names:?}");
}

// -- task 2.2: the lowest-version writer, the v2 backup and the downgrade --

/// The frozen backup name (contract freeze section 7), next to the store.
fn v2_backup(store: &FavoriteStore) -> std::path::PathBuf {
    store.path().with_file_name("hotlist.toml.v2.bak")
}

/// The `version` the document on disk declares.
fn declared(store: &FavoriteStore) -> i64 {
    toml::from_str::<toml::Table>(&std::fs::read_to_string(store.path()).expect("file"))
        .expect("toml")["version"]
        .as_integer()
        .expect("version")
}

/// A fresh handle, as another process would load the file.
fn fresh(store: &FavoriteStore) -> quickthorn_core::FavoriteSnapshot {
    FavoriteStore::at(store.path()).load().expect("fresh load")
}

/// A v2 store written by the store itself: a group, a grouped folder `A` with
/// an alias and a quick key, and a plain folder `B`.
fn v2_seeded() -> (Fixture, quickthorn_core::FavoriteSnapshot) {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    let (snapshot, _) = store
        .mutate(
            None,
            FavoriteMutation::SaveGroup {
                group: FavoriteGroup {
                    id: String::new(),
                    name: "Work".into(),
                },
            },
        )
        .expect("group");
    let group_id = snapshot.groups()[0].id.clone();
    store
        .mutate(
            None,
            add(FavoriteRecord {
                group_id: Some(group_id),
                alias: Some("a".into()),
                quick_key: Some(1),
                ..FavoriteRecord::folder("", "A", local("/a"))
            }),
        )
        .expect("a");
    let (snapshot, _) = store
        .mutate(None, add(FavoriteRecord::folder("", "B", local("/b"))))
        .expect("b");
    assert_eq!(declared(&store), 2);
    assert!(!v2_backup(&store).exists());
    (Fixture { store, _dir: dir }, snapshot)
}

fn named<'a>(snapshot: &'a quickthorn_core::FavoriteSnapshot, name: &str) -> &'a FavoriteRecord {
    snapshot
        .entries()
        .iter()
        .find(|record| record.name == name)
        .expect("record")
}

/// `record` with its single folder target carrying `view`.
fn with_folder_view(record: &FavoriteRecord, view: Option<FavoriteViewPreset>) -> FavoriteRecord {
    let FavoritePlace::Folder(folder) = &record.place else {
        panic!("folder");
    };
    FavoriteRecord {
        place: FavoritePlace::Folder(FavoritePlaceTarget {
            target: folder.target.clone(),
            view,
        }),
        ..record.clone()
    }
}

#[test]
fn ordinary_edits_of_a_v2_store_stay_v2_and_create_no_backup() {
    let (fixture, snapshot) = v2_seeded();
    let store = &fixture.store;
    let a = named(&snapshot, "A").clone();
    let b = named(&snapshot, "B").clone();
    let mutations = [
        ("add", add(FavoriteRecord::folder("", "C", local("/c")))),
        (
            "reorder",
            FavoriteMutation::Reorder {
                id: b.id.clone(),
                before: Some(a.id.clone()),
            },
        ),
        (
            "group",
            FavoriteMutation::SaveGroup {
                group: FavoriteGroup {
                    id: String::new(),
                    name: "Home".into(),
                },
            },
        ),
        (
            "reorder group",
            FavoriteMutation::ReorderGroup {
                id: snapshot.groups()[0].id.clone(),
                before: None,
            },
        ),
        (
            "edit",
            FavoriteMutation::Edit {
                record: FavoriteRecord {
                    group_id: None,
                    ..a.clone()
                },
            },
        ),
        // An empty preset means no preset, so it never upgrades the file.
        (
            "empty preset",
            FavoriteMutation::Edit {
                record: with_folder_view(&b, Some(FavoriteViewPreset::default())),
            },
        ),
    ];
    for (label, mutation) in mutations {
        store.mutate(None, mutation).expect(label);
        assert_eq!(declared(store), 2, "{label}");
        assert!(!v2_backup(store).exists(), "{label}: no backup");
    }
    let loaded = fresh(store);
    assert_eq!(loaded.groups().len(), 2);
    assert_eq!(loaded.entries().len(), 3);
    assert!(loaded.entries().iter().all(
        |record| matches!(&record.place, FavoritePlace::Folder(folder) if folder.view.is_none())
    ));
}

/// The first pair, and separately the first preset, back up the exact prior
/// v2 bytes and publish `version = 3`; a fresh handle returns every earlier
/// record unchanged plus the place, and the backup itself loads as the earlier
/// collection.
#[test]
fn the_first_pair_or_preset_backs_up_the_exact_v2_bytes_then_publishes_v3() {
    for label in ["pair", "preset"] {
        let (fixture, earlier) = v2_seeded();
        let store = &fixture.store;
        let v2 = bytes(store);
        let a = named(&earlier, "A");
        let (mutation, mut expected) = if label == "pair" {
            let pair = pair_record(
                "",
                "A and B",
                local("/a"),
                with_view(saved("conn-b", "reports"), partial_preset()),
            );
            let mut expected = earlier.entries().to_vec();
            expected.push(pair.clone());
            (add(pair), expected)
        } else {
            let edited = with_folder_view(a, Some(full_preset()));
            let expected = earlier
                .entries()
                .iter()
                .map(|record| {
                    if record.id == edited.id {
                        edited.clone()
                    } else {
                        record.clone()
                    }
                })
                .collect();
            (FavoriteMutation::Edit { record: edited }, expected)
        };
        let (_, result) = store
            .mutate(Some(&earlier.revision()), mutation)
            .expect(label);
        assert!(result.changed, "{label}");
        assert_eq!(
            std::fs::read(v2_backup(store)).expect("backup"),
            v2,
            "{label}: the backup holds the exact prior v2 bytes"
        );
        assert_eq!(declared(store), 3, "{label}");
        if label == "pair" {
            let last = expected.last_mut().expect("pair");
            last.id = result.record_id.clone().expect("id");
        }
        let loaded = fresh(store);
        assert_eq!(loaded.entries(), expected.as_slice(), "{label}");
        assert_eq!(loaded.groups(), earlier.groups(), "{label}");
        let recovered = FavoriteStore::at(v2_backup(store))
            .load()
            .expect("the backup is a loadable v2 document");
        assert_eq!(recovered, earlier, "{label}");
    }
}

/// An existing backup, identical or not (for example one kept from an earlier
/// upgrade), is left byte-untouched and the v3 publish proceeds.
#[test]
fn an_existing_backup_is_kept_untouched_and_the_upgrade_proceeds() {
    let first_pair = || add(pair_record("", "Pair", local("/a"), local("/b")));

    let (fixture, earlier) = v2_seeded();
    let v2 = bytes(&fixture.store);
    std::fs::write(v2_backup(&fixture.store), &v2).expect("identical backup");
    fixture
        .store
        .mutate(Some(&earlier.revision()), first_pair())
        .expect("an identical backup is kept");
    assert_eq!(declared(&fixture.store), 3);
    assert_eq!(std::fs::read(v2_backup(&fixture.store)).expect("kept"), v2);

    let (fixture, earlier) = v2_seeded();
    let v2 = bytes(&fixture.store);
    // An older v2 document that differs from the current one in one label.
    let older =
        String::from_utf8(v2.clone())
            .expect("utf8")
            .replacen("name = \"B\"", "name = \"C\"", 1);
    assert_ne!(older.as_bytes(), v2.as_slice());
    std::fs::write(v2_backup(&fixture.store), &older).expect("different backup");
    let (_, result) = fixture
        .store
        .mutate(Some(&earlier.revision()), first_pair())
        .expect("a different backup does not block the upgrade");
    assert!(result.changed);
    assert_eq!(declared(&fixture.store), 3);
    assert_eq!(
        std::fs::read_to_string(v2_backup(&fixture.store)).expect("kept"),
        older,
        "the existing backup is never overwritten"
    );
    assert_eq!(
        fresh(&fixture.store).entries().len(),
        earlier.entries().len() + 1
    );
}

/// Upgrade, downgrade, then upgrade again: each publish succeeds, the file
/// declares the version its content needs, and the backup taken by the first
/// upgrade keeps its original bytes throughout.
#[test]
fn upgrade_downgrade_and_upgrade_again_keep_the_first_backup() {
    let (fixture, earlier) = v2_seeded();
    let store = &fixture.store;
    let original = bytes(store);
    let pair = || add(pair_record("", "Pair", local("/a"), local("/b")));

    let (_, added) = store.mutate(None, pair()).expect("first upgrade");
    assert_eq!(declared(store), 3);
    assert_eq!(std::fs::read(v2_backup(store)).expect("backup"), original);

    store
        .mutate(
            None,
            FavoriteMutation::Remove {
                id: added.record_id.expect("pair id"),
            },
        )
        .expect("downgrade");
    assert_eq!(declared(store), 2);
    let downgraded = bytes(store);
    assert_ne!(downgraded, original, "the downgrade advanced the revision");

    let (_, again) = store.mutate(None, pair()).expect("re-upgrade");
    assert!(again.changed);
    assert_eq!(declared(store), 3);
    assert_eq!(
        std::fs::read(v2_backup(store)).expect("backup"),
        original,
        "the first backup is never replaced"
    );
    let loaded = fresh(store);
    assert_eq!(
        &loaded.entries()[..earlier.entries().len()],
        earlier.entries()
    );
    assert_eq!(loaded.entries().len(), earlier.entries().len() + 1);
}

/// The v2 backup cannot be created (a directory occupies its path) while the
/// first preset is added through the shared dispatch: a typed `HotlistIo`
/// naming the backup, no success, the live collection and the v2 bytes as
/// they were.
#[test]
fn a_backup_that_cannot_be_created_blocks_the_first_preset_and_keeps_v2() {
    let (fixture, earlier) = v2_seeded();
    std::fs::create_dir(v2_backup(&fixture.store)).expect("occupy the backup path");
    let mut ws = workspace(&fixture);
    let before = bytes(&fixture.store);
    let revision = live_revision(&ws);
    let a = with_folder_view(
        named(&earlier, "A"),
        Some(FavoriteViewPreset {
            landing: Some(FavoriteLanding::NewestFile),
            ..Default::default()
        }),
    );
    let error = execute(
        &mut ws,
        "hotlist.edit",
        json!({"expected_revision": revision, "mutation": {"kind": "edit", "record": a}}),
    )
    .expect_err("the backup cannot be created");
    assert_eq!(error.kind, ApiErrorKind::HotlistIo, "{error:?}");
    assert!(
        error
            .target
            .as_deref()
            .is_some_and(|path| path.ends_with("hotlist.toml.v2.bak")),
        "{error:?}"
    );
    assert_eq!(
        bytes(&fixture.store),
        before,
        "the v2 document is unchanged"
    );
    assert_eq!(declared(&fixture.store), 2);
    assert!(v2_backup(&fixture.store).is_dir());
    assert_eq!(
        ws.hotlist().revision(),
        revision,
        "live collection unchanged"
    );
    assert_eq!(fresh(&fixture.store), earlier);
}

/// Removing the only pair keeps v3 while a preset remains; clearing the only
/// preset in a later transaction publishes v2, which a fresh handle loads
/// under v2 rules. The backup is never touched on the way down.
#[test]
fn removing_the_last_pair_then_clearing_the_last_preset_returns_to_v2() {
    let (fixture, earlier) = v2_seeded();
    let store = &fixture.store;
    let v2 = bytes(store);
    let (_, added) = store
        .mutate(None, add(pair_record("", "Pair", local("/a"), local("/b"))))
        .expect("pair");
    let a = named(&earlier, "A");
    store
        .mutate(
            None,
            FavoriteMutation::Edit {
                record: with_folder_view(a, Some(partial_preset())),
            },
        )
        .expect("preset");
    assert_eq!(declared(store), 3);

    store
        .mutate(
            None,
            FavoriteMutation::Remove {
                id: added.record_id.expect("pair id"),
            },
        )
        .expect("remove the pair");
    assert_eq!(declared(store), 3, "a preset is still stored");

    store
        .mutate(
            None,
            FavoriteMutation::Edit {
                record: with_folder_view(a, None),
            },
        )
        .expect("clear the preset");
    assert_eq!(declared(store), 2, "nothing needs v3 any more");
    let body = std::fs::read_to_string(store.path()).expect("file");
    assert!(!body.contains("pair") && !body.contains("view"), "{body}");
    assert_eq!(fresh(store).entries(), earlier.entries());
    assert_eq!(
        std::fs::read(v2_backup(store)).expect("backup"),
        v2,
        "the backup is untouched by the downgrade"
    );
}

/// Version 5 is a typed unsupported version naming the supported maximum; a
/// v2 document holding a pair or a preset is a typed syntax error. Neither a
/// load nor a mutation replaces the file or creates a backup.
#[test]
fn version_five_and_v2_documents_with_places_are_refused_untouched() {
    let preset_folder = FavoriteRecord {
        place: FavoritePlace::Folder(with_view(local("/a"), partial_preset())),
        ..FavoriteRecord::folder("folder-a", "A", local("/unused"))
    };
    let cases = [
        ("version 5", encode(5, &[group()], &place_records())),
        (
            "v2 pair",
            encode(
                2,
                &[],
                &[pair_record("pair", "P", local("/a"), local("/b"))],
            ),
        ),
        ("v2 view", encode(2, &[], &[preset_folder])),
    ];
    for (label, document) in cases {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
        std::fs::write(store.path(), &document).expect("seed");
        let loaded = store.load().expect_err(label);
        let mutated = store
            .mutate(None, add(FavoriteRecord::folder("", "New", local("/new"))))
            .expect_err(label);
        for error in [loaded, mutated] {
            let ok = if label == "version 5" {
                matches!(
                    error,
                    FavoriteError::UnsupportedVersion {
                        found: 5,
                        supported: 4
                    }
                )
            } else {
                matches!(error, FavoriteError::Syntax { .. })
            };
            assert!(ok, "{label}: {error:?}");
        }
        assert_eq!(
            std::fs::read_to_string(store.path()).expect("file"),
            document,
            "{label}"
        );
        assert!(!v2_backup(&store).exists(), "{label}");
    }
}

fn mutation_result(result: Option<QueryResult>) -> quickthorn_api::FavoriteMutationResult {
    match result {
        Some(QueryResult::FavoriteMutation(result)) => result,
        other => panic!("expected a mutation result, got {other:?}"),
    }
}

/// Store-mutation Undo of the first pair add, through the shared dispatch,
/// restores the earlier records as a v2 document and leaves the backup alone.
/// Undo of an edit over a v3 file keeps every place.
#[test]
fn undo_publishes_the_version_its_restored_content_needs() {
    let (fixture, earlier) = v2_seeded();
    let mut ws = workspace(&fixture);
    let v2 = bytes(&fixture.store);
    let read = live_revision(&ws);
    let added = mutation_result(
        execute(
            &mut ws,
            "hotlist.add",
            json!({"record": {"id": "", "name": "Pair", "kind": "pair",
                "left": target_json(&local("/a")), "right": target_json(&local("/b"))},
                "expected_revision": read}),
        )
        .expect("the first pair is published"),
    );
    assert!(added.changed);
    assert_eq!(declared(&fixture.store), 3);
    assert_eq!(
        std::fs::read(v2_backup(&fixture.store)).expect("backup"),
        v2
    );
    assert_eq!(ws.hotlist().entries().len(), earlier.entries().len() + 1);
    execute(
        &mut ws,
        "hotlist.undo",
        json!({"expected_revision": added.revision,
            "mutation": {"kind": "undo", "token": added.undo_token.expect("undo token")}}),
    )
    .expect("undo");
    assert_eq!(declared(&fixture.store), 2);
    assert_eq!(fresh(&fixture.store).entries(), earlier.entries());
    assert_eq!(ws.hotlist().entries(), earlier.entries());
    assert_eq!(
        std::fs::read(v2_backup(&fixture.store)).expect("backup"),
        v2
    );

    let records = place_records();
    let fixture = fixture_with(&records);
    let mut ws = workspace(&fixture);
    let revision = live_revision(&ws);
    let renamed = FavoriteRecord {
        name: "Renamed".into(),
        ..records[0].clone()
    };
    let renamed = mutation_result(
        execute(
            &mut ws,
            "hotlist.edit",
            json!({"expected_revision": revision, "mutation": {"kind": "edit", "record": renamed}}),
        )
        .expect("rename the preset folder"),
    );
    execute(
        &mut ws,
        "hotlist.undo",
        json!({"expected_revision": renamed.revision,
            "mutation": {"kind": "undo", "token": renamed.undo_token.expect("undo token")}}),
    )
    .expect("undo");
    assert_eq!(declared(&fixture.store), 3);
    assert_eq!(fresh(&fixture.store).entries(), records.as_slice());
    assert!(
        !v2_backup(&fixture.store).exists(),
        "v3 over v3 needs no backup"
    );
}
