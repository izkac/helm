//! Saved SFTP and SMB connections are a folder-query source (go-to-search
//! task 2.2): matched from the cache only, never connecting.
#![allow(clippy::expect_used)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    ConnectionKind, FavoriteRecord, FavoriteTarget, FolderConnectionObservation, FolderSearchArgs,
    FolderSearchMode, FolderSearchRow, FolderSearchSource, PaneSide,
};
use quickthorn_core::{ConnectionStore, FavoriteStore, SavedConnection, Workspace};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};

struct Fixture {
    _dir: tempfile::TempDir,
    ws: Workspace,
    vfs: Arc<FakeVfs>,
    nas: String,
}

fn saved(nickname: &str, kind: quickthorn_core::ConnectionKind, host: &str) -> SavedConnection {
    SavedConnection {
        id: String::new(),
        nickname: nickname.into(),
        kind,
        host: host.into(),
        port: if kind == quickthorn_core::ConnectionKind::Smb {
            0
        } else {
            22
        },
        username: if kind == quickthorn_core::ConnectionKind::Smb {
            String::new()
        } else {
            "me".into()
        },
        remote_root: None,
        share: (kind == quickthorn_core::ConnectionKind::Smb).then(|| "Team".into()),
        auto_reconnect: false,
        auth: Default::default(),
    }
}

fn root(id: &str) -> FavoriteTarget {
    FavoriteTarget::SavedConnection {
        connection_id: id.into(),
        relative_path: String::new(),
    }
}

/// `favorites` see the saved connection ids through `nas`.
fn fixture(favorites: impl FnOnce(&str) -> Vec<FavoriteRecord>) -> Fixture {
    let dir = tempfile::tempdir().expect("directory");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/start")
            .dir("/nas-photos")
            .build()
            .with_kind(quickthorn_vfs::ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let mut ws = Workspace::new(
        mounts,
        VPath::parse("/start").expect("left"),
        VPath::parse("/start").expect("right"),
    )
    .expect("workspace");
    // Both panes, or the other one's listing counts as a provider call later.
    let until = Instant::now() + Duration::from_secs(5);
    for side in [PaneSide::Left, PaneSide::Right] {
        let session = ws.column(side).active().file().expect("file").session();
        while !session.is_complete() && Instant::now() < until {
            std::thread::yield_now();
        }
    }
    ws.set_connection_store(ConnectionStore::at(dir.path().join("connections.toml")));
    ws.save_connection(saved(
        "nas-backup",
        quickthorn_core::ConnectionKind::Sftp,
        "files.example",
    ))
    .expect("save sftp");
    ws.save_connection(saved(
        "office-files",
        quickthorn_core::ConnectionKind::Smb,
        "office.example",
    ))
    .expect("save smb");
    let nas = ws
        .list_saved_connections()
        .expect("connections")
        .into_iter()
        .find(|saved| saved.nickname == "nas-backup")
        .expect("saved")
        .id;

    #[derive(serde::Serialize)]
    struct Document {
        version: u32,
        revision: u64,
        favorite: Vec<FavoriteRecord>,
        group: Vec<quickthorn_api::FavoriteGroup>,
    }
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    std::fs::write(
        store.path(),
        toml::to_string(&Document {
            version: 2,
            revision: 1,
            favorite: favorites(&nas),
            group: Vec::new(),
        })
        .expect("document"),
    )
    .expect("seed");
    ws.attach_hotlist_store(store).expect("attach");
    Fixture {
        _dir: dir,
        ws,
        vfs,
        nas,
    }
}

fn calls(vfs: &FakeVfs) -> u64 {
    [
        quickthorn_testkit::OpKind::List,
        quickthorn_testkit::OpKind::Metadata,
    ]
    .into_iter()
    .map(|op| vfs.call_count(op))
    .sum()
}

fn search(ws: &Workspace, text: &str, source: FolderSearchSource) -> Vec<FolderSearchRow> {
    ws.folder_search(FolderSearchArgs {
        text: text.into(),
        source,
        ..Default::default()
    })
    .expect("search")
    .rows
}

fn connection_rows(rows: &[FolderSearchRow]) -> Vec<&FolderSearchRow> {
    rows.iter().filter(|row| row.connection.is_some()).collect()
}

#[test]
fn a_server_is_found_by_nickname_without_connecting() {
    let fx = fixture(|_| Vec::new());
    let before = calls(&fx.vfs);
    let rows = search(&fx.ws, "nas", FolderSearchSource::All);
    let found = connection_rows(&rows);
    assert_eq!(found.len(), 1, "{rows:?}");
    assert_eq!(found[0].name, "nas-backup");
    assert_eq!(found[0].target, root(&fx.nas));
    assert_eq!(
        found[0].connection,
        Some(FolderConnectionObservation {
            kind: ConnectionKind::Sftp,
            connected: false,
        })
    );
    assert_eq!(fx.ws.connection_attempts().retained_count(), 0);
    assert_eq!(calls(&fx.vfs), before, "no provider call");
}

#[test]
fn a_server_is_found_by_host_and_share() {
    let fx = fixture(|_| Vec::new());
    let by_host = search(&fx.ws, "files.example", FolderSearchSource::All);
    assert_eq!(connection_rows(&by_host)[0].name, "nas-backup");
    // The share is a direct match; other servers may still match loosely.
    let by_share = search(&fx.ws, "team", FolderSearchSource::All);
    let share = connection_rows(&by_share);
    assert_eq!(share[0].name, "office-files");
    assert_eq!(
        share[0].connection,
        Some(FolderConnectionObservation {
            kind: ConnectionKind::Smb,
            connected: false,
        })
    );
}

#[test]
fn a_favorite_with_the_same_target_shows_once() {
    let fx = fixture(|nas| {
        vec![FavoriteRecord::folder(
            "fav-nas",
            "Backups",
            FavoriteTarget::SavedConnection {
                connection_id: nas.into(),
                relative_path: String::new(),
            },
        )]
    });
    let rows = search(&fx.ws, "nas", FolderSearchSource::All);
    let same: Vec<_> = rows
        .iter()
        .filter(|row| row.target == root(&fx.nas))
        .collect();
    assert_eq!(same.len(), 1, "{rows:?}");
    assert_eq!(same[0].favorite_id.as_deref(), Some("fav-nas"));
    assert!(same[0].connection.is_some());
}

#[test]
fn a_server_ranks_after_folders_in_the_same_class() {
    let fx = fixture(|_| {
        vec![FavoriteRecord::folder(
            "fav-photos",
            "nas-photos",
            quickthorn_core::favorite_local_target(&VPath::parse("/nas-photos").expect("path")),
        )]
    });
    let rows = search(&fx.ws, "nas", FolderSearchSource::All);
    let names: Vec<_> = rows.iter().map(|row| row.name.as_str()).collect();
    assert_eq!(names, ["nas-photos", "nas-backup"]);
}

#[test]
fn empty_filtered_and_destination_queries_omit_servers() {
    let fx = fixture(|_| Vec::new());
    assert!(connection_rows(&search(&fx.ws, "", FolderSearchSource::All)).is_empty());
    for source in [
        FolderSearchSource::Favorites,
        FolderSearchSource::Recent,
        FolderSearchSource::OpenTabs,
        FolderSearchSource::Suggested,
        FolderSearchSource::Project,
    ] {
        assert!(
            connection_rows(&search(&fx.ws, "nas", source)).is_empty(),
            "{source:?}"
        );
    }
    let destination = fx
        .ws
        .folder_search(FolderSearchArgs {
            text: "nas".into(),
            source: FolderSearchSource::Favorites,
            mode: FolderSearchMode::Destination,
            len: 20,
            ..Default::default()
        })
        .expect("destination");
    assert!(connection_rows(&destination.rows).is_empty());
}
