//! Loose (subsequence) folder matches always appear, below direct matches
//! (go-to-search task 2.1).
#![allow(clippy::expect_used)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    FavoriteRecord, FolderSearchArgs, FolderSearchMode, FolderSearchSource, PaneSide,
};
use quickthorn_core::{favorite_local_target, FavoriteStore, Workspace};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};

fn favorite(id: &str, name: &str, path: &str) -> FavoriteRecord {
    FavoriteRecord::folder(
        id,
        name,
        favorite_local_target(&VPath::parse(path).expect("path")),
    )
}

fn fixture(favorites: Vec<FavoriteRecord>) -> (tempfile::TempDir, Workspace) {
    #[derive(serde::Serialize)]
    struct Document {
        version: u32,
        revision: u64,
        favorite: Vec<FavoriteRecord>,
        group: Vec<quickthorn_api::FavoriteGroup>,
    }
    let dir = tempfile::tempdir().expect("directory");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    std::fs::write(
        store.path(),
        toml::to_string(&Document {
            version: 2,
            revision: 1,
            favorite: favorites,
            group: Vec::new(),
        })
        .expect("document"),
    )
    .expect("seed");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/start")
            .dir("/Projects/halma")
            .dir("/docs/schalmei")
            .dir("/reports")
            .build()
            .with_kind(quickthorn_vfs::ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs);
    let mut ws = Workspace::new(
        mounts,
        VPath::parse("/start").expect("left"),
        VPath::parse("/start").expect("right"),
    )
    .expect("workspace");
    settle(&ws);
    ws.attach_hotlist_store(store).expect("attach");
    (dir, ws)
}

fn settle(ws: &Workspace) {
    let session = ws
        .column(PaneSide::Left)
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

fn visit(ws: &mut Workspace, path: &str) {
    ws.navigate(PaneSide::Left, VPath::parse(path).expect("path"))
        .expect("visit");
    settle(ws);
}

fn paths(ws: &Workspace, text: &str) -> Vec<String> {
    ws.folder_search(FolderSearchArgs {
        text: text.into(),
        ..Default::default()
    })
    .expect("search")
    .rows
    .iter()
    .map(|row| row.path.as_str().to_owned())
    .collect()
}

#[test]
fn loose_matches_appear_below_direct_matches() {
    let (_dir, mut ws) = fixture(vec![favorite("r", "hlm-reports", "/reports")]);
    visit(&mut ws, "/Projects/halma");
    visit(&mut ws, "/start");
    assert_eq!(paths(&ws, "hlm"), ["/reports", "/Projects/halma"]);
}

#[test]
fn word_start_loose_matches_rank_first_among_loose_matches() {
    let (_dir, mut ws) = fixture(Vec::new());
    visit(&mut ws, "/Projects/halma");
    visit(&mut ws, "/docs/schalmei");
    visit(&mut ws, "/start");
    assert_eq!(paths(&ws, "hlm"), ["/Projects/halma", "/docs/schalmei"]);
}

#[test]
fn destination_mode_stays_direct() {
    let (_dir, ws) = fixture(vec![favorite("h", "halma", "/Projects/halma")]);
    let query = |mode| FolderSearchArgs {
        text: "prjhlm".into(),
        source: FolderSearchSource::Favorites,
        mode,
        len: 20,
        ..Default::default()
    };
    let browse = ws
        .folder_search(query(FolderSearchMode::Browse))
        .expect("browse");
    assert_eq!(browse.rows.len(), 1, "browse finds the loose match");
    let destination = ws
        .folder_search(query(FolderSearchMode::Destination))
        .expect("destination");
    assert!(destination.rows.is_empty(), "destination stays direct-only");
}
