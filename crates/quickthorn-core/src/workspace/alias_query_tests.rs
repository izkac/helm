use super::*;
use crate::{FavoriteSnapshot, FavoriteStore};
use quickthorn_api::{FavoriteGroup, FavoritePlace, FavoriteRecord, FolderEntryObservation};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, ProviderKind, VPath};
use std::sync::Arc;

#[test]
fn alias_query_existing_tabs_are_exact_cached_inactive_observations() {
    let provider = Arc::new(
        FakeVfs::builder()
            .dir("/source")
            .dir("/target")
            .dir("/other")
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), provider.clone());
    let mut ws = Workspace::new(
        mounts,
        VPath::parse("/source").unwrap(),
        VPath::parse("/other").unwrap(),
    )
    .unwrap();
    ws.navigate(PaneSide::Right, VPath::parse("/target").unwrap())
        .unwrap();
    let existing = FolderExistingTab {
        pane: PaneSide::Right,
        tab: ws.column(PaneSide::Right).active().id(),
        route_generation: ws.column(PaneSide::Right).active().route_generation(),
    };
    ws.new_tab(PaneSide::Right).unwrap();
    ws.navigate(PaneSide::Right, VPath::parse("/other").unwrap())
        .unwrap();
    ws.new_tab(PaneSide::Right).unwrap();
    for side in [PaneSide::Left, PaneSide::Right] {
        for tab in ws.column(side).tabs() {
            while !tab.file().unwrap().session().is_complete() {
                std::thread::yield_now();
            }
        }
    }
    ws.navigate_route(
        PaneSide::Right,
        quickthorn_api::PaneRoute::Network {
            view: quickthorn_api::NetworkRouteView::SavedConnected,
            filter: String::new(),
            cursor: None,
        },
    )
    .unwrap();
    let mut record = FavoriteRecord::folder(
        "project",
        "Project",
        favorite_local_target(&VPath::parse("/target").unwrap()),
    );
    record.alias = Some("proj".into());
    let snapshot = FavoriteSnapshot {
        version: 3,
        favorite: vec![record],
        ..Default::default()
    };
    let temp = tempfile::tempdir().unwrap();
    let store = FavoriteStore::at(temp.path().join("favorites.toml"));
    std::fs::write(store.path(), toml::to_string(&snapshot).unwrap()).unwrap();
    ws.attach_hotlist_store(store).unwrap();
    for op in [
        quickthorn_testkit::OpKind::List,
        quickthorn_testkit::OpKind::Metadata,
        quickthorn_testkit::OpKind::Read,
    ] {
        provider.schedule(quickthorn_testkit::FaultRule::delay(
            op,
            std::time::Duration::ZERO,
        ));
    }
    SEARCH_CANDIDATE_WORK.with(|work| work.set(0));
    let builds = ws.favorite_state.index_builds;
    let before = ws.session_snapshot();
    let page = ws
        .folder_search(FolderSearchArgs {
            text: "@proj".into(),
            ..Default::default()
        })
        .unwrap();
    let Some(FolderEntryObservation::Alias { outcome, .. }) = page.entry else {
        panic!("alias observation")
    };
    let quickthorn_api::AliasPathOutcome::Resolved { resolution } = *outcome else {
        panic!("resolved alias")
    };
    assert_eq!(
        serde_json::to_value(&resolution).unwrap()["existing_tabs"],
        serde_json::json!([existing])
    );
    assert_eq!(SEARCH_CANDIDATE_WORK.with(|work| work.get()), 0);
    assert_eq!(ws.favorite_state.index_builds, builds);
    assert_eq!(ws.session_snapshot(), before);
    assert!(provider
        .fault_reports()
        .iter()
        .all(|report| report.calls_seen == 0));
}

#[test]
fn alias_query_materializes_no_ordinary_candidates_or_rebuilds() {
    let provider = Arc::new(
        FakeVfs::builder()
            .dir("/")
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), provider);
    let mut ws = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");
    let mut snapshot = FavoriteSnapshot {
        version: 3,
        ..Default::default()
    };
    snapshot.group.push(FavoriteGroup {
        id: "group".into(),
        name: "Group".into(),
    });
    snapshot.favorite = (0..1000)
        .map(|n| {
            let mut record = FavoriteRecord::folder(
                format!("f{n}"),
                format!("Favorite {n}"),
                favorite_local_target(&VPath::parse(&format!("/base{n}")).expect("path")),
            );
            record.alias = Some(format!("p{n:04}"));
            record.group_id = (n % 2 == 0).then(|| "group".into());
            record.quick_key = (n < 5).then_some((n + 1) as u8);
            record
        })
        .collect();
    let mut pair = FavoriteRecord::folder(
        "pair",
        "Pair",
        favorite_local_target(&VPath::parse("/left").expect("left")),
    );
    pair.alias = Some("pair".into());
    pair.group_id = Some("group".into());
    pair.place = FavoritePlace::Pair {
        left: favorite_local_target(&VPath::parse("/left").expect("left")).into(),
        right: favorite_local_target(&VPath::parse("/right").expect("right")).into(),
    };
    snapshot.favorite.push(pair);
    let temp = tempfile::tempdir().expect("temp");
    let store = FavoriteStore::at(temp.path().join("favorites.toml"));
    std::fs::write(store.path(), toml::to_string(&snapshot).expect("serialize")).expect("seed");
    ws.attach_hotlist_store(store).expect("attach");
    SEARCH_CANDIDATE_WORK.with(|work| work.set(0));
    let ordinary = ws
        .folder_search(FolderSearchArgs {
            text: "p".into(),
            ..Default::default()
        })
        .expect("ordinary");
    assert!(
        SEARCH_CANDIDATE_WORK.with(|work| work.get()) >= snapshot.favorite.len() - 1,
        "ordinary query must prove the work counter observes real candidate construction"
    );
    SEARCH_CANDIDATE_WORK.with(|work| work.set(0));
    let builds = ws.favorite_state.index_builds;
    let query = FolderSearchArgs {
        text: "@p".into(),
        generation: 7,
        ..Default::default()
    };
    let alias = ws.folder_search(query.clone()).expect("alias");
    assert_eq!(
        SEARCH_CANDIDATE_WORK.with(|work| work.get()),
        0,
        "alias query must use the published index before ordinary candidate construction"
    );
    assert_eq!(ws.favorite_state.index_builds, builds);
    assert_eq!(alias.groups, ordinary.groups);
    assert_eq!(alias.quick_keys, ordinary.quick_keys);
    assert!(alias.rows.is_empty() && alias.pairs.is_empty());
    let mut stale = query.clone();
    stale.expected_revision = Some("obsolete".into());
    assert!(matches!(
        ws.folder_search(stale),
        Err(crate::CoreError::Favorite(crate::FavoriteError::Conflict))
    ));
    let mut current = query;
    current.expected_revision = Some(alias.revision);
    assert!(ws.folder_search(current).is_ok());
    let page = ws
        .folder_search(FolderSearchArgs {
            text: "@pair".into(),
            ..Default::default()
        })
        .expect("pair");
    let Some(FolderEntryObservation::Alias {
        completions: Some(window),
        ..
    }) = page.entry
    else {
        panic!("alias pair observation")
    };
    assert!(window.rows[0].display.contains("/left") && window.rows[0].display.contains("/right"));
}
