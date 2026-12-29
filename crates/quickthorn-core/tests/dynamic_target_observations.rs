//! favorite-dynamic-targets 5.1: every cached producer publishes the saved template.
#![allow(clippy::expect_used)]
use quickthorn_api::{FolderQuickMenuSection, FolderSearchArgs, FolderSearchSource, PaneSide};
use quickthorn_core::{FavoriteStore, LocalDateError, Workspace};
use quickthorn_testkit::{
    FakeEnvLookup, FakeKnownFolders, FakeLocalCalendar, FakeVfs, FaultRule, OpKind,
};
use quickthorn_vfs::{MountTable, ProviderKind, VPath};
use serde_json::{json, Value};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

#[test]
fn task_5_1_cached_rows_preserve_each_template_and_pair_side_without_resolution() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/source")
            .dir("/other")
            .build()
            .with_kind(ProviderKind::Local),
    );
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs.clone());
    let mut workspace = Workspace::new(
        mounts,
        VPath::parse("/source").expect("fixture"),
        VPath::parse("/other").expect("fixture"),
    )
    .expect("fixture");
    for pane in [PaneSide::Left, PaneSide::Right] {
        let session = workspace
            .column(pane)
            .active()
            .file()
            .expect("fixture")
            .session();
        let until = Instant::now() + Duration::from_secs(5);
        while !session.is_complete() && Instant::now() < until {
            std::thread::yield_now();
        }
        assert!(session.is_complete());
    }
    let env = Arc::new(FakeEnvLookup::default());
    let folders = Arc::new(FakeKnownFolders::default());
    let calendar = Arc::new(FakeLocalCalendar::new(Err(LocalDateError::Unavailable)));
    workspace.set_env_lookup(env.clone());
    workspace.set_known_folders(folders.clone());
    workspace.set_local_calendar(calendar.clone());
    let dir = tempfile::tempdir().expect("fixture");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    let records = json!([
        {"id":"date","name":"Date","target":{"kind":"template","template":"{home}/{yyyy}"}},
        {"id":"repo","name":"Repo","target":{"kind":"template","template":"{repo}/{newest:build-*}"}},
        {"id":"same-place","name":"Same place","target":{"kind":"template","template":"{env:HOME}/{yyyy}"}},
        {"id":"pair","name":"Pair","kind":"pair",
            "left":{"kind":"template","template":"{repo}/src"},
            "right":{"kind":"remote_template","connection_id":"server-a","template":"builds/{yyyy-mm-dd}"}},
        {"id":"literal","name":"Literal","target":{"kind":"local","segments":[{"kind":"text","value":"{GUID}%$@"}]}}
    ]);
    std::fs::write(
        store.path(),
        toml::to_string(&json!({"version":4,"revision":1,"favorite":records})).expect("fixture"),
    )
    .expect("fixture");
    workspace
        .attach_hotlist_store(store.clone())
        .expect("fixture");
    std::fs::write(store.path(), "broken TOML [").expect("fixture");
    for op in [OpKind::List, OpKind::Metadata, OpKind::Read] {
        vfs.schedule(FaultRule::delay(op, Duration::ZERO));
    }
    let calls = vfs.fault_reports();
    let before = workspace.session_snapshot();
    let hotlist = workspace.hotlist_window(0, 50, None).expect("fixture");
    let search = workspace
        .folder_search(FolderSearchArgs {
            source: FolderSearchSource::Favorites,
            ..Default::default()
        })
        .expect("fixture");
    let filtered = workspace
        .folder_search(FolderSearchArgs {
            text: "builds".into(),
            source: FolderSearchSource::Favorites,
            ..Default::default()
        })
        .expect("fixture");
    let page = workspace.hotlist_window(1, 2, None).expect("fixture");
    let menu = workspace
        .folder_quick_menu(
            workspace.capture_folder_context(Some(PaneSide::Left)),
            &quickthorn_core::Keymap::default(),
        )
        .expect("fixture");
    let hotlist = serde_json::to_value(hotlist).expect("fixture");
    let search = serde_json::to_value(search).expect("fixture");
    let find = |rows: &Value, id: &str| {
        rows.as_array()
            .expect("fixture")
            .iter()
            .find(|row| row["id"] == id)
            .expect("fixture")
            .clone()
    };
    for (id, template, class) in [
        ("date", "{home}/{yyyy}", "no_io"),
        ("repo", "{repo}/{newest:build-*}", "file_system"),
        ("same-place", "{env:HOME}/{yyyy}", "no_io"),
    ] {
        let expected = json!({"template":template,"class":class});
        for row in [find(&hotlist["entries"], id), find(&search["rows"], id)] {
            assert_eq!(row["dynamic"], expected);
            assert_eq!(row["path"], template);
            assert_eq!(
                row["target"],
                json!({"kind":"template","template":template})
            );
        }
        let menu_row = menu
            .sections
            .iter()
            .flat_map(|section| match section {
                FolderQuickMenuSection::Ungrouped { rows }
                | FolderQuickMenuSection::Group { rows, .. }
                | FolderQuickMenuSection::Project { rows, .. }
                | FolderQuickMenuSection::Recent { rows }
                | FolderQuickMenuSection::Suggested { rows } => rows.iter(),
            })
            .find(|row| row.id == id)
            .expect("fixture");
        assert_eq!(
            serde_json::to_value(menu_row).expect("fixture")["dynamic"],
            expected
        );
    }
    let pair = find(&hotlist["entries"], "pair");
    let pair_search = find(&search["pairs"], "pair");
    let left = json!({"template":"{repo}/src","class":"file_system"});
    let right = json!({"template":"builds/{yyyy-mm-dd}","class":"no_io"});
    assert_eq!(
        pair["dynamic"], left,
        "compatibility target is the left side"
    );
    assert_eq!(pair["pair"]["left"]["dynamic"], left);
    assert_eq!(pair["pair"]["right"]["dynamic"], right);
    assert_eq!(pair_search["left"]["dynamic"], left);
    assert_eq!(pair_search["right"]["dynamic"], right);
    assert!(find(&hotlist["entries"], "literal")
        .get("dynamic")
        .is_none());
    assert_eq!(filtered.pairs_total, 1);
    assert_eq!(page.entries.len(), 2);
    assert_eq!(workspace.session_snapshot(), before);
    assert_eq!(workspace.dynamic_resolution_work_started(), 0);
    assert!(env.calls().is_empty());
    assert!(folders.calls().is_empty());
    assert_eq!(calendar.calls(), 0);
    assert_eq!(vfs.fault_reports(), calls);
}
