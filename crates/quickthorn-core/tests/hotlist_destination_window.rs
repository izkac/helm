//! 11.2: one real bounded page observation replaces per-row bridge resolution.
#![allow(clippy::expect_used)]
use quickthorn_api::{FavoriteGroup, FavoriteRecord};
use quickthorn_core::{favorite_local_target, FavoriteStore, Workspace};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{MountTable, VPath};
use std::sync::Arc;

#[test]
fn hotlist_page_carries_only_current_page_destinations_without_io_or_mutation() {
    #[derive(serde::Serialize)]
    struct Document {
        version: u32,
        revision: u64,
        favorite: Vec<FavoriteRecord>,
        group: Vec<FavoriteGroup>,
    }
    let records: Vec<_> = (0..1000)
        .map(|n| FavoriteRecord {
            id: format!("f{n}"),
            name: format!("Folder {n}"),
            place: quickthorn_api::FavoritePlace::Folder(
                favorite_local_target(&VPath::parse(&format!("/folder-{n}")).expect("path")).into(),
            ),
            group_id: Some("work".into()),
            alias: None,
            quick_key: None,
        })
        .collect();
    let groups = vec![FavoriteGroup {
        id: "work".into(),
        name: "Work".into(),
    }];
    let dir = tempfile::tempdir().expect("directory");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    std::fs::write(
        store.path(),
        toml::to_string(&Document {
            version: 2,
            revision: 1,
            favorite: records.clone(),
            group: groups.clone(),
        })
        .expect("document"),
    )
    .expect("seed");
    let vfs = Arc::new(
        FakeVfs::builder()
            .build()
            .with_kind(quickthorn_vfs::ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let mut ws = Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace");
    ws.attach_hotlist_store(store.clone()).expect("attach");
    // Finish the initial listing before counting work attributable to observations.
    for side in [
        quickthorn_api::PaneSide::Left,
        quickthorn_api::PaneSide::Right,
    ] {
        let session = ws.column(side).active().file().expect("file").session();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !session.is_complete() && std::time::Instant::now() < until {
            std::thread::yield_now();
        }
        assert!(session.is_complete());
    }
    for op in [OpKind::List, OpKind::Metadata, OpKind::Read] {
        vfs.schedule(FaultRule::delay(op, std::time::Duration::ZERO));
    }
    std::fs::write(store.path(), "broken TOML [").expect("prove cache only");
    let before = ws.session_snapshot();
    let registry = quickthorn_core::build_registry().expect("registry");
    let keymap = quickthorn_core::default_keymap().expect("keymap");
    let query = serde_json::from_value(serde_json::json!({"Hotlist":{"offset":50,"len":50}}))
        .expect("query");
    let page = quickthorn_core::handle_query(Some(&mut ws), &registry, &keymap, query)
        .expect("real dispatch");
    let page = serde_json::to_value(page).expect("wire")["Hotlist"].clone();
    let expected = &records[50..100];
    let rows = page["entries"].as_array().expect("rows");
    assert_eq!(rows.len(), expected.len());
    assert_eq!(page["total"], records.len());
    assert_eq!(
        page["groups"],
        serde_json::to_value(groups).expect("groups")
    );
    for (row, record) in rows.iter().zip(expected) {
        assert_eq!(row["id"], record.id);
        assert_eq!(
            row["destination"]["target"],
            serde_json::to_value(record.folder_target().expect("folder")).expect("target")
        );
        assert_eq!(row["destination"]["availability"]["kind"], "available");
        assert_eq!(
            row["destination"]["editable_text"],
            format!(
                "/folder-{}{sep}",
                record.id.trim_start_matches('f'),
                sep = std::path::MAIN_SEPARATOR
            )
        );
    }
    assert_eq!(ws.session_snapshot(), before);
    assert!(vfs
        .fault_reports()
        .iter()
        .all(|report| report.calls_seen == 0));
    assert_eq!(ws.connection_attempts().retained_count(), 0);
    assert_eq!(
        std::fs::read(store.path()).expect("unchanged"),
        b"broken TOML ["
    );
    assert_eq!(
        ws.hotlist_window(0, 0, None)
            .expect("empty window")
            .entries
            .len(),
        0
    );
    assert!(ws.hotlist_window(0, 201, None).is_err());
    assert!(ws.hotlist_window(0, 50, Some("stale-store")).is_err());
}
