//! Persistent-hotlist startup wiring through the real in-process TUI shell.

#![allow(clippy::expect_used, clippy::panic)]

use quickthorn_api::{Query, QueryResult};
use quickthorn_vfs::VPath;

use crate::support;

#[test]
fn seeded_hotlist_is_attached_to_the_workspace_query() {
    let root = tempfile::tempdir().expect("root tempdir");
    let favorite = root.path().join("favorite");
    std::fs::create_dir(&favorite).expect("favorite directory");
    let favorite_vpath = VPath::from_os_path(&favorite).expect("favorite VPath");
    let stores = tempfile::tempdir().expect("stores tempdir");
    let hotlist = stores.path().join("hotlist.toml");
    quickthorn_core::HotlistStore::at(&hotlist)
        .upsert("favorite", favorite_vpath.clone())
        .expect("seed hotlist");

    let state = support::open_isolated_with_hotlist(root.path(), &hotlist);
    let result = state.with_workspace(|workspace, registry, keymap| {
        quickthorn_core::handle_query(Some(workspace), registry, keymap, Query::hotlist())
            .expect("hotlist query")
    });

    let QueryResult::Hotlist(entries) = result else {
        panic!("expected hotlist query result");
    };
    let entries = entries.entries;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "favorite");
    assert_eq!(entries[0].path.as_str(), favorite_vpath.display());
    assert!(state.hotlist_error().is_none());
}

#[test]
fn malformed_hotlist_keeps_browsing_and_retains_typed_diagnostic() {
    let root = tempfile::tempdir().expect("root tempdir");
    std::fs::write(root.path().join("visible.txt"), b"visible").expect("fixture entry");
    let stores = tempfile::tempdir().expect("stores tempdir");
    let hotlist = stores.path().join("hotlist.toml");
    std::fs::write(&hotlist, "version = [").expect("write malformed hotlist");

    let state = support::open_isolated_with_hotlist(root.path(), &hotlist);

    state.with_workspace(|workspace, registry, keymap| {
        assert!(
            workspace.hotlist_store().is_some(),
            "the configured store remains addressable for recovery"
        );
        let QueryResult::Hotlist(window) =
            quickthorn_core::handle_query(Some(workspace), registry, keymap, Query::hotlist())
                .expect("diagnostic remains queryable")
        else {
            panic!("expected hotlist window");
        };
        assert!(!window.mutations_available);
        assert!(window.diagnostic.is_some());
        assert!(registry
            .dispatch(workspace, "hotlist.add", serde_json::Value::Null)
            .is_err());
        assert_eq!(
            std::fs::read_to_string(&hotlist).expect("original bytes"),
            "version = ["
        );
        let QueryResult::Workspace(snapshot) =
            quickthorn_core::handle_query(Some(workspace), registry, keymap, Query::Workspace)
                .expect("workspace query still works")
        else {
            panic!("expected workspace snapshot");
        };
        let left = snapshot
            .left
            .tabs
            .iter()
            .find(|tab| tab.tab == snapshot.left.active_tab)
            .expect("active left tab");
        assert!(
            matches!(left.route, quickthorn_api::PaneRoute::File { .. }),
            "the active left tab is still a file route"
        );
        assert_eq!(
            left.total,
            Some(1),
            "the fixture directory remains browsable"
        );
    });

    let error = state
        .hotlist_error()
        .expect("malformed store retains typed startup diagnostic");
    assert!(matches!(
        error,
        quickthorn_core::CoreError::HotlistSyntax { .. }
    ));
    let rendered = error.to_string();
    assert!(rendered.contains("hotlist file"));
    assert!(rendered.contains(&hotlist.display().to_string()));
}
