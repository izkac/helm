//! Full-collection cached ranking and typed folder identities.
#![allow(clippy::expect_used)]
use quickthorn_api::{
    FavoriteGroup, FavoriteRecord, FolderSearchArgs, FolderSearchSource, PaneSide,
};
use quickthorn_core::{favorite_local_target, FavoriteStore, Workspace};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{MountTable, VPath, VfsProvider};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn record(n: usize, name: &str, path: &str) -> FavoriteRecord {
    FavoriteRecord {
        id: format!("f{n}"),
        name: name.into(),
        place: quickthorn_api::FavoritePlace::Folder(
            favorite_local_target(&VPath::parse(path).expect("path")).into(),
        ),
        group_id: None,
        alias: None,
        quick_key: None,
    }
}

fn fixture(
    records: Vec<FavoriteRecord>,
    groups: Vec<FavoriteGroup>,
) -> (tempfile::TempDir, Workspace, Arc<FakeVfs>, FavoriteStore) {
    #[derive(serde::Serialize)]
    struct Document {
        version: u32,
        revision: u64,
        favorite: Vec<FavoriteRecord>,
        group: Vec<FavoriteGroup>,
    }
    let dir = tempfile::tempdir().expect("directory");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    std::fs::write(
        store.path(),
        toml::to_string(&Document {
            version: 2,
            revision: 1,
            favorite: records,
            group: groups,
        })
        .expect("document"),
    )
    .expect("seed");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/active")
            .dir("/other")
            .build()
            .with_kind(quickthorn_vfs::ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let mut workspace = Workspace::new(
        mounts,
        VPath::parse("/active").expect("path"),
        VPath::parse("/other").expect("path"),
    )
    .expect("workspace");
    for side in [PaneSide::Left, PaneSide::Right] {
        let session = workspace
            .column(side)
            .active()
            .file()
            .expect("file")
            .session();
        let until = Instant::now() + Duration::from_secs(5);
        while !session.is_complete() && Instant::now() < until {
            std::thread::yield_now();
        }
        assert!(session.is_complete());
    }
    workspace
        .attach_hotlist_store(store.clone())
        .expect("attach");
    for op in [OpKind::List, OpKind::Metadata, OpKind::Read] {
        vfs.schedule(FaultRule::delay(op, Duration::ZERO));
    }
    (dir, workspace, vfs, store)
}

#[test]
fn search_finds_the_thousandth_record_without_provider_or_store_reads() {
    let records = (0..1000)
        .map(|n| record(n, "src", &format!("/client-{n}/src")))
        .collect();
    let (_dir, workspace, vfs, store) = fixture(records, vec![]);
    std::fs::write(store.path(), "broken TOML [").expect("ordinary search must not reopen this");
    let page = workspace
        .folder_search(FolderSearchArgs {
            text: "client-999 src".into(),
            ..Default::default()
        })
        .expect("cached search");
    assert_eq!(page.total, 1);
    assert_eq!(page.rows[0].favorite_id.as_deref(), Some("f999"));
    assert_eq!(page.rows[0].path.as_str(), "/client-999/src");
    assert!(
        vfs.fault_reports()
            .iter()
            .all(|report| report.calls_seen == 0),
        "search does not touch providers"
    );
}

#[test]
fn fuzzy_ranks_after_direct_matches_and_exact_alias_beats_prefix() {
    let mut exact = record(0, "Different", "/exact");
    exact.alias = Some("Src".into());
    let prefix = record(1, "src-extra", "/prefix");
    let fuzzy = record(2, "source", "/fuzzy");
    let (_dir, workspace, _, _) = fixture(vec![fuzzy, prefix, exact], vec![]);
    let page = workspace
        .folder_search(FolderSearchArgs {
            text: "src".into(),
            ..Default::default()
        })
        .expect("search");
    assert_eq!(
        page.rows
            .iter()
            .map(|row| row.id.as_str())
            .collect::<Vec<_>>(),
        ["f0", "f1", "f2"]
    );
    let page = workspace
        .folder_search(FolderSearchArgs {
            text: "sue".into(),
            ..Default::default()
        })
        .expect("fuzzy fallback");
    assert_eq!(page.rows[0].id, "f2");
}

#[test]
fn words_match_group_alias_and_unicode_without_folding_target_identity() {
    let mut upper = record(0, "Ünicode src", "/Case/src");
    upper.group_id = Some("g1".into());
    upper.alias = Some("API".into());
    let lower = record(1, "ünicode src", "/case/src");
    let (_dir, workspace, _, _) = fixture(
        vec![upper, lower],
        vec![FavoriteGroup {
            id: "g1".into(),
            name: "Clients".into(),
        }],
    );
    let all = workspace
        .folder_search(FolderSearchArgs {
            text: "ÜNICODE SRC".into(),
            ..Default::default()
        })
        .expect("Unicode");
    assert_eq!(all.total, 2);
    assert_ne!(all.rows[0].target, all.rows[1].target);
    let grouped = workspace
        .folder_search(FolderSearchArgs {
            text: "clients api src".into(),
            ..Default::default()
        })
        .expect("cross-field words");
    assert_eq!(grouped.total, 1);
    assert_eq!(grouped.rows[0].id, "f0");
}

#[test]
fn pages_preserve_saved_order_validate_query_limits_and_refuse_stale_tokens() {
    let mut records = (0..240)
        .map(|n| record(n, &format!("Folder {n}"), &format!("/folder-{n}")))
        .collect::<Vec<_>>();
    records[239].quick_key = Some(9);
    let (_dir, workspace, _, _) = fixture(records, vec![]);
    let first = workspace
        .folder_search(FolderSearchArgs::default())
        .expect("first page");
    assert_eq!(first.rows.len(), 50);
    assert_eq!(first.rows[0].id, "f0");
    assert!(first.more);
    assert_eq!(
        first.quick_keys[0].id, "f239",
        "quick keys are not result ordinals"
    );
    let next = workspace
        .folder_search(FolderSearchArgs {
            offset: 50,
            expected_revision: Some(first.revision.clone()),
            ..Default::default()
        })
        .expect("next");
    assert_eq!(next.rows[0].id, "f50");
    assert_eq!(next.revision, first.revision);
    assert!(workspace
        .folder_search(FolderSearchArgs {
            len: 201,
            ..Default::default()
        })
        .is_err());
    assert!(workspace
        .folder_search(FolderSearchArgs {
            text: "é".repeat(513),
            ..Default::default()
        })
        .is_err());
    assert!(workspace
        .folder_search(FolderSearchArgs {
            text: "changed".into(),
            expected_revision: Some(first.revision),
            ..Default::default()
        })
        .is_err());
}

#[test]
fn combined_rows_deduplicate_typed_targets_but_open_tabs_keep_exact_tab_ids() {
    let (_dir, mut workspace, _, _) = fixture(
        vec![
            record(0, "Saved active", "/active"),
            record(1, "Legacy alias", "/active"),
        ],
        vec![],
    );
    workspace
        .new_tab(PaneSide::Left)
        .expect("duplicate path in independent tab");
    let page = workspace
        .folder_search(FolderSearchArgs {
            text: "active".into(),
            ..Default::default()
        })
        .expect("combined");
    assert_eq!(page.total, 1);
    assert_eq!(page.rows[0].existing_tabs.len(), 2);
    assert!(page.rows[0].switch_tab.is_none());
    let tabs = workspace
        .folder_search(FolderSearchArgs {
            source: FolderSearchSource::OpenTabs,
            text: "active".into(),
            ..Default::default()
        })
        .expect("tabs");
    assert_eq!(tabs.total, 2);
    assert_ne!(tabs.rows[0].id, tabs.rows[1].id);
    assert!(tabs.rows.iter().all(|row| row.switch_tab.is_some()));
    let empty = workspace
        .folder_search(FolderSearchArgs {
            source: FolderSearchSource::Favorites,
            ..Default::default()
        })
        .expect("favorites");
    assert_eq!(
        empty.total, 1,
        "combined targets dedup even with legacy aliases"
    );
}

#[test]
fn remote_copy_path_roundtrip_open_tabs_retains_the_usable_saved_address() {
    use quickthorn_api::{FavoriteTarget, FolderResolveArgs};
    use quickthorn_core::{ConnectionKind, ConnectionStore, SavedConnection};
    use quickthorn_platform::drives::{
        DriveAccess, DriveCache, DriveEntry, DriveProbe, DriveSnapshot, SmbIdentity, VolumeKind,
    };
    struct Probe;
    impl DriveProbe for Probe {
        fn probe(&self) -> DriveSnapshot {
            DriveSnapshot {
                entries: vec![DriveEntry {
                    root: "/mnt/team".into(),
                    label: "Team".into(),
                    kind: VolumeKind::Network,
                    media: quickthorn_platform::drives::MediaKind::Unknown,
                    access: DriveAccess::Reachable,
                    total_bytes: None,
                    available_bytes: None,
                    smb_identity: SmbIdentity::new("nas.example", "Team"),
                }],
                errors: vec![],
            }
        }
    }
    let drives = DriveCache::new(Box::new(Probe));
    drives.read();
    let vfs = Arc::new(FakeVfs::builder().dir("/").dir("/mnt/team/deep").build());
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let mut workspace = Workspace::new_with_drives(
        mounts,
        VPath::parse("/mnt/team/deep").expect("remote folder"),
        VPath::root(),
        drives,
    )
    .expect("workspace");
    let directory = tempfile::tempdir().expect("store");
    let store = ConnectionStore::at(directory.path().join("connections.toml"));
    let connection = store
        .create(SavedConnection {
            id: String::new(),
            nickname: "Team".into(),
            kind: ConnectionKind::Smb,
            host: "nas.example".into(),
            port: 22,
            username: String::new(),
            remote_root: None,
            share: Some("Team".into()),
            auto_reconnect: false,
            auth: Default::default(),
        })
        .expect("saved connection");
    workspace.set_connection_store(store);
    // The first tab's listing goes on in the background once another is active.
    settle(&workspace, PaneSide::Left);
    workspace
        .new_tab(PaneSide::Left)
        .expect("duplicate remote tab");
    settle(&workspace, PaneSide::Left);
    settle(&workspace, PaneSide::Right);
    for op in [OpKind::List, OpKind::Metadata, OpKind::Read] {
        vfs.schedule(FaultRule::delay(op, Duration::ZERO));
    }
    let before = workspace.session_snapshot();
    let calls = vfs.fault_reports();
    let args = |target, path| FolderResolveArgs {
        project: None,
        dynamic_resolution: None,
        target,
        path,
        favorite_id: None,
        context: None,
        source: FolderSearchSource::OpenTabs,
        side: None,
    };
    let target = FavoriteTarget::SavedConnection {
        connection_id: connection.id,
        relative_path: "deep".into(),
    };
    let picked = workspace
        .resolve_folder_destination(args(Some(target.clone()), None))
        .expect("pick");
    let page = workspace
        .folder_search(FolderSearchArgs {
            source: FolderSearchSource::OpenTabs,
            text: "nas.example".into(),
            ..Default::default()
        })
        .expect("open tabs");
    assert_eq!(page.total, 2);
    assert_ne!(page.rows[0].id, page.rows[1].id);
    for row in page.rows {
        assert!(row.switch_tab.is_some());
        assert_eq!(row.path, picked.path, "OpenTabs must retain the source URI");
        let reopened = workspace
            .resolve_folder_destination(args(None, Some(row.path.as_str().into())))
            .expect("copied tab address");
        assert_eq!(reopened.target, target);
    }
    assert_eq!(workspace.session_snapshot(), before);
    assert_eq!(vfs.fault_reports(), calls);
    assert_eq!(workspace.connection_attempts().retained_count(), 0);
    assert_eq!(workspace.connection_attempts().pending_count(), 0);
}

fn settle(workspace: &Workspace, side: PaneSide) {
    let session = workspace
        .column(side)
        .active()
        .file()
        .expect("file")
        .session();
    let until = Instant::now() + Duration::from_secs(5);
    while !session.is_complete() && Instant::now() < until {
        std::thread::yield_now();
    }
    assert!(session.is_complete());
}

#[test]
fn recent_folders_count_successful_empty_generations_once_and_clear_preserves_history() {
    let (_dir, mut workspace, _, _) = fixture(vec![record(0, "Saved active", "/active")], vec![]);
    let recent = || FolderSearchArgs {
        source: FolderSearchSource::Recent,
        ..Default::default()
    };
    assert_eq!(
        workspace
            .folder_search(recent())
            .expect("new session")
            .total,
        0
    );
    workspace
        .navigate(PaneSide::Left, VPath::parse("/other").expect("path"))
        .expect("empty folder navigation");
    settle(&workspace, PaneSide::Left);
    let first = workspace.folder_search(recent()).expect("successful visit");
    assert_eq!(first.total, 1);
    assert_eq!(first.rows[0].path.as_str(), "/other");
    let second = workspace.folder_search(recent()).expect("poll again");
    assert_eq!(first.revision, second.revision);
    workspace.set_active_side(PaneSide::Right);
    assert_eq!(
        workspace
            .folder_search(recent())
            .expect("passive switch")
            .total,
        1
    );
    let history = workspace.column(PaneSide::Left).active().history().clone();
    workspace.clear_recent_folders();
    assert_eq!(workspace.folder_search(recent()).expect("clear").total, 0);
    assert_eq!(
        workspace.column(PaneSide::Left).active().history(),
        &history
    );
    assert_eq!(workspace.hotlist().entries().len(), 1);
}

#[test]
fn disabled_recent_folders_clear_stop_and_never_persist_into_favorites() {
    let (dir, mut workspace, _, store) = fixture(vec![], vec![]);
    let settings = quickthorn_core::SettingsStore::at(dir.path().join("settings.toml"));
    workspace.set_settings_store(settings.clone());
    workspace
        .navigate(PaneSide::Left, VPath::parse("/other").expect("path"))
        .expect("visit");
    settle(&workspace, PaneSide::Left);
    assert_eq!(
        workspace
            .folder_search(FolderSearchArgs {
                source: FolderSearchSource::Recent,
                ..Default::default()
            })
            .expect("recent")
            .total,
        1
    );
    let before = std::fs::read(store.path()).expect("favorite bytes");
    let command: quickthorn_api::Command = serde_json::from_value(
        serde_json::json!({"UpdateSettings":{"record_recent_folders":false}}),
    )
    .expect("command");
    quickthorn_core::handle_command(
        &mut workspace,
        &quickthorn_core::build_registry().expect("registry"),
        command,
    )
    .expect("disable");
    workspace
        .navigate(PaneSide::Left, VPath::parse("/active").expect("path"))
        .expect("another success");
    settle(&workspace, PaneSide::Left);
    assert_eq!(
        workspace
            .folder_search(FolderSearchArgs {
                source: FolderSearchSource::Recent,
                ..Default::default()
            })
            .expect("disabled")
            .total,
        0
    );
    assert!(
        !settings
            .load()
            .expect("setting")
            .navigation
            .record_recent_folders
    );
    assert_eq!(
        std::fs::read(store.path()).expect("no recording to favorites"),
        before
    );
}

#[test]
fn failed_cancelled_pending_and_passive_routes_do_not_become_recent() {
    let (_dir, mut workspace, vfs, _) = fixture(vec![], vec![]);
    let recent = || FolderSearchArgs {
        source: FolderSearchSource::Recent,
        ..Default::default()
    };
    assert!(workspace
        .navigate(PaneSide::Left, VPath::parse("/missing").expect("path"))
        .is_err());
    let (rule, gate) = FaultRule::hang(OpKind::List);
    vfs.schedule(rule.on_path(&VPath::parse("/other").expect("path")));
    workspace
        .navigate(PaneSide::Left, VPath::parse("/other").expect("path"))
        .expect("accepted pending listing");
    assert!(gate.wait_until_entered(Duration::from_secs(5)));
    assert_eq!(workspace.folder_search(recent()).expect("pending").total, 0);
    quickthorn_core::handle_command(
        &mut workspace,
        &quickthorn_core::build_registry().expect("registry"),
        quickthorn_api::Command::CancelListing,
    )
    .expect("cancel");
    gate.release();
    settle(&workspace, PaneSide::Left);
    assert_eq!(
        workspace.folder_search(recent()).expect("cancelled").total,
        0
    );
    vfs.schedule(
        FaultRule::fail(
            OpKind::List,
            quickthorn_vfs::VfsError::Other {
                message: "fixture listing refused".into(),
            },
        )
        .on_path(&VPath::parse("/active").expect("path")),
    );
    workspace
        .navigate(PaneSide::Left, VPath::parse("/active").expect("path"))
        .expect("asynchronous listing failure");
    settle(&workspace, PaneSide::Left);
    assert_eq!(workspace.folder_search(recent()).expect("failed").total, 0);
    workspace
        .new_tab(PaneSide::Right)
        .expect("passive duplicate");
    settle(&workspace, PaneSide::Right);
    assert_eq!(
        workspace
            .folder_search(recent())
            .expect("passive duplicate")
            .total,
        0
    );
}

#[test]
fn recent_folders_are_bounded_unique_and_ordered_by_successful_visit() {
    let (_dir, mut workspace, vfs, _) = fixture(vec![], vec![]);
    for n in 0..205 {
        let path = VPath::parse(&format!("/visited-{n}")).expect("path");
        vfs.mkdir(&path).expect("empty fixture folder");
        workspace.navigate(PaneSide::Left, path).expect("visit");
        settle(&workspace, PaneSide::Left);
    }
    let page = workspace
        .folder_search(FolderSearchArgs {
            source: FolderSearchSource::Recent,
            len: 200,
            ..Default::default()
        })
        .expect("bounded recent");
    assert_eq!(page.total, 200);
    assert_eq!(page.rows.len(), 200);
    assert_eq!(page.rows[0].path.as_str(), "/visited-204");
    assert_eq!(page.rows[199].path.as_str(), "/visited-5");
    workspace
        .navigate(PaneSide::Left, VPath::parse("/visited-100").expect("path"))
        .expect("revisit");
    settle(&workspace, PaneSide::Left);
    let page = workspace
        .folder_search(FolderSearchArgs {
            source: FolderSearchSource::Recent,
            len: 200,
            ..Default::default()
        })
        .expect("dedup");
    assert_eq!(page.total, 200);
    assert_eq!(page.rows[0].path.as_str(), "/visited-100");
    assert_eq!(
        page.rows
            .iter()
            .filter(|row| row.path.as_str() == "/visited-100")
            .count(),
        1
    );
    let empty = workspace
        .folder_search(FolderSearchArgs::default())
        .expect("empty All");
    assert_eq!(
        empty.total, 5,
        "empty All offers at most five deduplicated recents"
    );
    let before = vfs.fault_reports();
    workspace
        .folder_search(FolderSearchArgs {
            text: "visited 100".into(),
            ..Default::default()
        })
        .expect("cached search");
    assert_eq!(
        vfs.fault_reports(),
        before,
        "warm queries perform no provider work"
    );
}
