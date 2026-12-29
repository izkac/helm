//! favorite-places task 3.6: pairs in folder search and the hotlist
//! observation, group eligible counts, and pick-only resolution of a pair side.
//!
//! Places are stored through a real `FavoriteStore` file and read back through
//! the shared queries and dispatch. Search, observation and pick-only must make
//! no provider call and change no workspace state.
#![allow(clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    ApiErrorKind, Command, FavoriteGroup, FavoriteMutation, FavoritePlace, FavoritePlaceTarget,
    FavoriteRecord, FavoriteRecordKind, FavoriteSortDirection, FavoriteSortKey, FavoriteTarget,
    FavoriteViewPreset, FavoriteViewSort, FolderSearchArgs, FolderSearchSource, FolderSearchWindow,
    HotlistWindow, PairSide, PairSideDisplays, PaneSide, Query, QueryResult, TabId,
};
use quickthorn_core::{
    build_registry, default_keymap, favorite_local_target, favorite_target_display, handle_command,
    handle_query, ConnectionKind, ConnectionStore, FavoriteStore, SavedConnection, Workspace,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{MountTable, ProviderKind, VPath};
use serde_json::{json, Value};

const CAMERA: &str = "/home/me/camera/import";
const PHOTOS: &str = "/home/me/photos/2026";

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("path")
}

fn local(value: &str) -> FavoriteTarget {
    favorite_local_target(&path(value))
}

struct Fixture {
    ws: Workspace,
    store: FavoriteStore,
    vfs: Arc<FakeVfs>,
    dir: tempfile::TempDir,
}

fn fixture() -> Fixture {
    let mut builder = FakeVfs::builder()
        .dir("/left")
        .file("/left/l.txt", 1)
        .dir("/right")
        .file("/right/r.txt", 1);
    for dir in [CAMERA, PHOTOS] {
        builder = builder.dir(dir).file(&format!("{dir}/here.txt"), 1);
    }
    let vfs = Arc::new(builder.build().with_kind(ProviderKind::Local));
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let dir = tempfile::tempdir().expect("tempdir");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    let mut ws = Workspace::new(mounts, path("/left"), path("/right")).expect("workspace");
    for side in [PaneSide::Left, PaneSide::Right] {
        let session = ws.column(side).active().file().expect("file").session();
        let until = Instant::now() + Duration::from_secs(10);
        while !session.is_complete() && Instant::now() < until {
            std::thread::yield_now();
        }
        assert!(session.is_complete());
    }
    ws.attach_hotlist_store(store.clone()).expect("store");
    Fixture {
        ws,
        store,
        vfs,
        dir,
    }
}

/// From here on every provider listing, metadata or read is counted.
fn count_provider_calls(fx: &Fixture) {
    for op in [OpKind::List, OpKind::Metadata, OpKind::Read] {
        fx.vfs.schedule(FaultRule::delay(op, Duration::ZERO));
    }
}

fn provider_calls(fx: &Fixture) -> u64 {
    fx.vfs
        .fault_reports()
        .iter()
        .map(|report| report.calls_seen)
        .sum()
}

fn mutate(fx: &Fixture, mutation: FavoriteMutation) -> String {
    let current = fx.store.load().expect("load");
    fx.store
        .mutate(Some(&current.revision()), mutation)
        .expect("stored")
        .1
        .record_id
        .unwrap_or_default()
}

fn execute(
    ws: &mut Workspace,
    id: &str,
    args: Value,
) -> Result<Option<QueryResult>, quickthorn_api::ApiError> {
    let command: Command =
        serde_json::from_value(json!({"Execute": {"id": id, "args": args}})).expect("wire");
    handle_command(ws, &build_registry().expect("registry"), command)
}

fn refresh(fx: &mut Fixture) {
    execute(&mut fx.ws, "hotlist.refresh", Value::Null).expect("refresh");
}

fn add_group(fx: &Fixture, name: &str) -> String {
    mutate(
        fx,
        FavoriteMutation::SaveGroup {
            group: FavoriteGroup {
                id: String::new(),
                name: name.into(),
            },
        },
    );
    fx.store
        .load()
        .expect("load")
        .groups()
        .iter()
        .find(|group| group.name == name)
        .expect("group")
        .id
        .clone()
}

fn add_folder(fx: &Fixture, name: &str, target: FavoriteTarget, group: Option<&str>) -> String {
    mutate(
        fx,
        FavoriteMutation::Add {
            record: FavoriteRecord {
                group_id: group.map(Into::into),
                ..FavoriteRecord::folder("", name, target)
            },
        },
    )
}

fn newest_first() -> FavoriteViewPreset {
    FavoriteViewPreset {
        sort: Some(FavoriteViewSort {
            key: FavoriteSortKey::Mtime,
            direction: FavoriteSortDirection::Desc,
        }),
        filter: Some(".jpg".into()),
        ..FavoriteViewPreset::default()
    }
}

fn pair_record(
    name: &str,
    left: FavoritePlaceTarget,
    right: FavoritePlaceTarget,
    alias: Option<&str>,
    group: Option<&str>,
) -> FavoriteRecord {
    FavoriteRecord {
        id: String::new(),
        name: name.into(),
        place: FavoritePlace::Pair { left, right },
        group_id: group.map(Into::into),
        alias: alias.map(Into::into),
        quick_key: None,
    }
}

fn add_pair(fx: &Fixture, record: FavoriteRecord) -> String {
    mutate(fx, FavoriteMutation::Add { record })
}

/// The photo import pair: camera on the left, library with a preset on the
/// right.
fn import_pair(fx: &Fixture, group: Option<&str>) -> String {
    add_pair(
        fx,
        pair_record(
            "Import to library",
            FavoritePlaceTarget {
                target: local(CAMERA),
                view: None,
            },
            FavoritePlaceTarget {
                target: local(PHOTOS),
                view: Some(newest_first()),
            },
            Some("ingest"),
            group,
        ),
    )
}

fn search(fx: &mut Fixture, text: &str) -> FolderSearchWindow {
    let query = FolderSearchArgs {
        text: text.into(),
        ..Default::default()
    };
    match handle_query(
        Some(&mut fx.ws),
        &build_registry().expect("registry"),
        &default_keymap().expect("keymap"),
        Query::FolderSearch { query },
    )
    .expect("search")
    {
        QueryResult::FolderSearch(window) => window,
        other => panic!("expected a search window, got {other:?}"),
    }
}

fn pair_ids(window: &FolderSearchWindow) -> Vec<&str> {
    window.pairs.iter().map(|pair| pair.id.as_str()).collect()
}

/// Spec "Search across both sides": `import photos` matches the pair once,
/// with both targets, their sides and each side's preset, and no provider call.
#[test]
fn import_photos_matches_the_pair_once_with_both_sides_and_no_provider_call() {
    let mut fx = fixture();
    let folder = add_folder(&fx, "Camera", local(CAMERA), None);
    let pair = import_pair(&fx, None);
    refresh(&mut fx);
    count_provider_calls(&fx);

    let window = search(&mut fx, "import photos");
    assert_eq!(pair_ids(&window), vec![pair.as_str()]);
    assert_eq!(window.pairs_total, 1);
    let row = &window.pairs[0];
    assert_eq!(row.name, "Import to library");
    assert_eq!(row.alias.as_deref(), Some("ingest"));
    assert_eq!(
        (row.left.side, &row.left.target, &row.left.view),
        (PairSide::Left, &local(CAMERA), &None)
    );
    assert_eq!(
        (row.right.side, &row.right.target, &row.right.view),
        (PairSide::Right, &local(PHOTOS), &Some(newest_first()))
    );
    assert_eq!(row.left.path.as_str(), CAMERA);
    assert_eq!(row.right.path.as_str(), PHOTOS);
    assert!(
        window
            .rows
            .iter()
            .all(|row| row.favorite_id.as_deref() != Some(pair.as_str())),
        "the pair is never a folder row"
    );
    assert!(
        window
            .rows
            .iter()
            .all(|row| row.favorite_id.as_deref() != Some(folder.as_str())),
        "the folder favorite does not match `photos`"
    );
    assert_eq!(provider_calls(&fx), 0, "search touches no provider");
}

/// Spec "Pair does not hide a folder favorite": a folder favorite and a pair
/// side at the same target stay distinct results with their own record IDs,
/// and the pair's words never match the folder row.
#[test]
fn a_folder_favorite_and_a_pair_side_at_one_target_stay_distinct() {
    let mut fx = fixture();
    let folder = add_folder(&fx, "Camera", local(CAMERA), None);
    let pair = import_pair(&fx, None);
    refresh(&mut fx);
    count_provider_calls(&fx);

    let window = search(&mut fx, "");
    let at_camera: Vec<_> = window
        .rows
        .iter()
        .filter(|row| row.target == local(CAMERA))
        .collect();
    assert_eq!(at_camera.len(), 1, "{:?}", window.rows);
    assert_eq!(at_camera[0].favorite_id.as_deref(), Some(folder.as_str()));
    assert_eq!(at_camera[0].name, "Camera");
    assert_eq!(pair_ids(&window), vec![pair.as_str()]);

    // The pair's label is not merged into the folder row for its left side.
    let window = search(&mut fx, "library");
    assert!(window.rows.is_empty(), "{:?}", window.rows);
    assert_eq!(pair_ids(&window), vec![pair.as_str()]);
    // And the folder's label does not pull the pair in.
    let window = search(&mut fx, "camera");
    assert_eq!(
        pair_ids(&window),
        vec![pair.as_str()],
        "matched by its path"
    );
    let window = search(&mut fx, "Camera import nomatch");
    assert!(window.pairs.is_empty());
    assert_eq!(provider_calls(&fx), 0);
}

/// Every query word must match somewhere in the pair: label, alias, group or
/// either side's path; pairs never appear in recent or open-tab sources.
#[test]
fn pair_words_match_alias_group_and_both_paths_and_every_word_must_match() {
    let mut fx = fixture();
    let group = add_group(&fx, "Studio");
    let pair = import_pair(&fx, Some(&group));
    refresh(&mut fx);
    count_provider_calls(&fx);

    for query in ["ingest", "studio 2026", "camera photos", "ingest studio"] {
        assert_eq!(
            pair_ids(&search(&mut fx, query)),
            vec![pair.as_str()],
            "{query}"
        );
    }
    for query in ["ingest elsewhere", "videos"] {
        assert!(search(&mut fx, query).pairs.is_empty(), "{query}");
    }
    for source in [FolderSearchSource::Recent, FolderSearchSource::OpenTabs] {
        let window = fx
            .ws
            .folder_search(FolderSearchArgs {
                source,
                ..Default::default()
            })
            .expect("search");
        assert!(window.pairs.is_empty(), "{source:?}");
    }
    assert_eq!(provider_calls(&fx), 0);
}

/// Group results expose how many entries Open group as tabs would consider.
#[test]
fn group_summaries_report_the_eligible_count_and_pairs() {
    let mut fx = fixture();
    let work = add_group(&fx, "Work");
    let empty = add_group(&fx, "Empty");
    add_folder(&fx, "Camera", local(CAMERA), Some(&work));
    add_folder(&fx, "Photos", local(PHOTOS), Some(&work));
    import_pair(&fx, Some(&work));
    refresh(&mut fx);
    let stored = fx.store.load().expect("load");
    let count = |group: &str, kind: FavoriteRecordKind| {
        stored
            .entries()
            .iter()
            .filter(|record| record.group_id.as_deref() == Some(group) && record.kind() == kind)
            .count() as u64
    };

    let window = search(&mut fx, "");
    let summary: Vec<_> = window
        .groups
        .iter()
        .map(|group| (group.id.as_str(), group.eligible, group.pairs))
        .collect();
    assert_eq!(
        summary,
        vec![
            (
                work.as_str(),
                count(&work, FavoriteRecordKind::Folder),
                count(&work, FavoriteRecordKind::Pair)
            ),
            (empty.as_str(), 0, 0),
        ]
    );
    assert_eq!(window.groups[0].name, "Work");
    let opened = match execute(&mut fx.ws, "hotlist.open_group", json!({"group_id": work}))
        .expect("open group")
    {
        Some(QueryResult::GroupOpen(result)) => result,
        other => panic!("{other:?}"),
    };
    assert_eq!(opened.eligible, window.groups[0].eligible);
}

fn hotlist(fx: &mut Fixture) -> HotlistWindow {
    match handle_query(
        Some(&mut fx.ws),
        &build_registry().expect("registry"),
        &default_keymap().expect("keymap"),
        Query::Hotlist {
            offset: 0,
            len: 50,
            expected_revision: None,
            filter: None,
        },
    )
    .expect("hotlist")
    {
        QueryResult::Hotlist(window) => window,
        other => panic!("{other:?}"),
    }
}

/// The hotlist observation carries every record in saved order with its kind:
/// a folder with its one target and preset, a pair with both sides and
/// presets.
#[test]
fn hotlist_observation_carries_pairs_and_presets_in_saved_order() {
    let mut fx = fixture();
    let folder = mutate(
        &fx,
        FavoriteMutation::Add {
            record: FavoriteRecord {
                place: FavoritePlace::Folder(FavoritePlaceTarget {
                    target: local(PHOTOS),
                    view: Some(newest_first()),
                }),
                ..FavoriteRecord::folder("", "Photos", local(PHOTOS))
            },
        },
    );
    let pair = import_pair(&fx, None);
    let last = add_folder(&fx, "Camera", local(CAMERA), None);
    refresh(&mut fx);
    count_provider_calls(&fx);

    let window = hotlist(&mut fx);
    let ids: Vec<_> = window
        .entries
        .iter()
        .map(|entry| entry.id.clone())
        .collect();
    assert_eq!(ids, vec![folder.clone(), pair.clone(), last]);
    assert_eq!(window.total, 3);
    let folder_entry = &window.entries[0];
    assert_eq!(folder_entry.kind, FavoriteRecordKind::Folder);
    assert_eq!(folder_entry.view, Some(newest_first()));
    assert!(folder_entry.pair.is_none());
    let pair_entry = &window.entries[1];
    assert_eq!(pair_entry.kind, FavoriteRecordKind::Pair);
    assert!(pair_entry.view.is_none());
    let sides = pair_entry.pair.as_ref().expect("pair sides");
    assert_eq!(
        (sides.left.side, &sides.left.target, &sides.left.view),
        (PairSide::Left, &local(CAMERA), &None)
    );
    assert_eq!(
        (sides.right.side, &sides.right.target, &sides.right.view),
        (PairSide::Right, &local(PHOTOS), &Some(newest_first()))
    );
    // The single-record window addresses the same position.
    let one = fx.ws.favorite_window(&pair).expect("pair window");
    assert_eq!(one.entries[0].id, pair);
    assert_eq!(provider_calls(&fx), 0);
}

/// One pane's observable state: tab IDs with paths, marks, history and route
/// generation, plus the active tab.
type PaneState = (Vec<(TabId, VPath, usize, usize, u64)>, usize);

fn workspace_state(ws: &Workspace) -> (PaneState, PaneState, PaneSide) {
    let pane = |side: PaneSide| {
        (
            ws.column(side)
                .tabs()
                .iter()
                .map(|tab| {
                    let file = tab.file().expect("file tab");
                    (
                        tab.id(),
                        file.path().clone(),
                        file.selection().len(),
                        tab.history().back().len(),
                        tab.route_generation(),
                    )
                })
                .collect(),
            ws.column(side).active_index(),
        )
    };
    (
        pane(PaneSide::Left),
        pane(PaneSide::Right),
        ws.active_side(),
    )
}

fn disconnected(fx: &mut Fixture) -> String {
    let connections = ConnectionStore::at(fx.dir.path().join("connections.toml"));
    let id = connections
        .create(SavedConnection {
            id: String::new(),
            nickname: "Library".into(),
            kind: ConnectionKind::Sftp,
            host: "127.0.0.1".into(),
            port: 9,
            username: "nobody".into(),
            remote_root: Some("/srv".into()),
            share: None,
            auto_reconnect: false,
            auth: Default::default(),
        })
        .expect("save")
        .id;
    fx.ws.set_connection_store(connections);
    id
}

/// Spec "Picking the right side of a pair": with the server disconnected, a
/// destination form receives the right side's durable typed destination
/// without its preset, through both pick-only entry points, and nothing
/// connects, lists or changes.
#[test]
fn picking_the_right_side_of_a_disconnected_pair_changes_nothing() {
    let mut fx = fixture();
    let connection = disconnected(&mut fx);
    let remote = FavoriteTarget::SavedConnection {
        connection_id: connection,
        relative_path: "photos/2026".into(),
    };
    let pair = add_pair(
        &fx,
        pair_record(
            "Upload",
            FavoritePlaceTarget {
                target: local(CAMERA),
                view: Some(newest_first()),
            },
            FavoritePlaceTarget {
                target: remote.clone(),
                view: Some(newest_first()),
            },
            None,
            None,
        ),
    );
    refresh(&mut fx);
    let recent = fx
        .ws
        .folder_search(FolderSearchArgs {
            source: FolderSearchSource::Recent,
            ..Default::default()
        })
        .expect("recent")
        .rows;
    let before = workspace_state(&fx.ws);
    let attempts = fx.ws.connection_attempts().generation();
    count_provider_calls(&fx);

    let resolved = execute(
        &mut fx.ws,
        "folders.resolve",
        json!({"favorite_id": pair, "side": "right"}),
    )
    .expect("pick right");
    let Some(QueryResult::FolderDestination(destination)) = resolved else {
        panic!("{resolved:?}");
    };
    assert_eq!(destination.target, remote);
    let picked = execute(
        &mut fx.ws,
        "hotlist.go",
        json!({"id": pair, "side": "right"}),
    )
    .expect("hotlist.go pick-only");
    let Some(QueryResult::FolderDestination(picked)) = picked else {
        panic!("{picked:?}");
    };
    assert_eq!(
        (picked.target, picked.path),
        (destination.target, destination.path)
    );
    let left = execute(
        &mut fx.ws,
        "hotlist.go",
        json!({"id": pair, "side": "left"}),
    )
    .expect("pick left");
    let Some(QueryResult::FolderDestination(left)) = left else {
        panic!("{left:?}");
    };
    assert_eq!(left.target, local(CAMERA), "the preset is not part of it");

    assert_eq!(workspace_state(&fx.ws), before);
    assert_eq!(fx.ws.connection_attempts().generation(), attempts);
    assert_eq!(fx.ws.connection_attempts().pending_count(), 0);
    assert_eq!(provider_calls(&fx), 0);
    assert_eq!(
        fx.ws
            .folder_search(FolderSearchArgs {
                source: FolderSearchSource::Recent,
                ..Default::default()
            })
            .expect("recent")
            .rows,
        recent,
        "no recent folder recorded"
    );
}

/// Spec "Unnamed side is refused": both pick-only entry points answer the
/// typed side-required error with both sides' display forms; a group never
/// resolves to a destination; nothing changes.
#[test]
fn a_pair_without_a_side_and_a_group_never_resolve_to_a_destination() {
    let mut fx = fixture();
    let group = add_group(&fx, "Work");
    let pair = import_pair(&fx, Some(&group));
    refresh(&mut fx);
    let before = workspace_state(&fx.ws);
    count_provider_calls(&fx);
    let expected = ApiErrorKind::PairSideRequired(Box::new(PairSideDisplays {
        left: favorite_target_display(&local(CAMERA)),
        right: favorite_target_display(&local(PHOTOS)),
    }));

    let resolve = execute(&mut fx.ws, "folders.resolve", json!({"favorite_id": pair}))
        .expect_err("folders.resolve needs a side");
    let destination = handle_query(
        Some(&mut fx.ws),
        &build_registry().expect("registry"),
        &default_keymap().expect("keymap"),
        Query::ResolveTransferDestination {
            query: serde_json::from_value(
                json!({"generation": 1, "context": null, "input": {"kind": "favorite", "id": pair}}),
            )
            .expect("args"),
        },
    )
    .expect_err("a destination form needs a side");
    for error in [resolve, destination] {
        assert_eq!(error.kind, expected, "{error:?}");
        assert_eq!(error.target.as_deref(), Some(pair.as_str()));
    }
    let error = execute(&mut fx.ws, "folders.resolve", json!({"favorite_id": group}))
        .expect_err("a group is not a destination");
    assert_eq!(error.kind, ApiErrorKind::FavoriteNotFound, "{error:?}");
    let error = execute(
        &mut fx.ws,
        "folders.resolve",
        json!({"favorite_id": group, "side": "left"}),
    )
    .expect_err("nor is one side of it");
    assert_eq!(error.kind, ApiErrorKind::FavoriteNotFound, "{error:?}");
    assert_eq!(workspace_state(&fx.ws), before);
    assert_eq!(provider_calls(&fx), 0);
}

fn search_source(fx: &mut Fixture, source: FolderSearchSource) -> FolderSearchWindow {
    fx.ws
        .folder_search(FolderSearchArgs {
            source,
            ..Default::default()
        })
        .expect("search")
}

/// A folder favorite's row carries its arrival preset from the favorites
/// cache; recent and open-tab rows carry none; no provider is touched.
#[test]
fn a_favorite_row_carries_its_preset_and_other_rows_do_not_with_no_provider_call() {
    let mut fx = fixture();
    let preset = newest_first();
    let preset_id = mutate(
        &fx,
        FavoriteMutation::Add {
            record: FavoriteRecord {
                place: FavoritePlace::Folder(FavoritePlaceTarget {
                    target: local(CAMERA),
                    view: Some(preset.clone()),
                }),
                ..FavoriteRecord::folder("", "With preset", local(CAMERA))
            },
        },
    );
    let plain_id = add_folder(&fx, "Plain", local(PHOTOS), None);
    // A visited folder that is not a favorite is a recent row.
    fx.ws
        .navigate(PaneSide::Left, path("/right"))
        .expect("navigate");
    let session = fx
        .ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file")
        .session();
    let until = Instant::now() + Duration::from_secs(10);
    while !session.is_complete() && Instant::now() < until {
        std::thread::yield_now();
    }
    refresh(&mut fx);
    count_provider_calls(&fx);

    let favorites = search_source(&mut fx, FolderSearchSource::Favorites);
    let by_id = |id: &str| {
        favorites
            .rows
            .iter()
            .find(|row| row.favorite_id.as_deref() == Some(id))
            .expect("favorite row")
    };
    assert_eq!(by_id(&preset_id).view, Some(preset));
    assert_eq!(by_id(&plain_id).view, None, "no preset means no view");

    let recent = search_source(&mut fx, FolderSearchSource::Recent);
    assert!(recent.total >= 1);
    assert!(recent.rows.iter().all(|row| row.favorite_id.is_none()));
    assert!(recent.rows.iter().all(|row| row.view.is_none()));
    let tabs = search_source(&mut fx, FolderSearchSource::OpenTabs);
    assert!(tabs.total >= 1);
    assert!(tabs.rows.iter().all(|row| row.view.is_none()));
    assert_eq!(provider_calls(&fx), 0, "search touches no provider");
}
