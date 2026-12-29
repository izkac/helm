#![allow(clippy::expect_used, clippy::panic)]

use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{ApiErrorKind, Command, Query, QueryResult};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, CoreError, HotlistError,
    HotlistStore, PaneSide, SessionStore, Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use serde_json::json;
use tempfile::{tempdir, TempDir};

fn vp(raw: &str) -> VPath {
    VPath::parse(raw).expect("valid test path")
}

fn mounts() -> MountTable {
    let vfs = FakeVfs::builder()
        .dir("/a")
        .dir("/a/b")
        .dir("/a/new")
        .build()
        .with_kind(quickthorn_vfs::ProviderKind::Local);
    let mut table = MountTable::new();
    table.mount(VPath::from_segments(Vec::new()), Arc::new(vfs));
    table
}

fn workspace(left: &str, right: &str) -> Workspace {
    let workspace = Workspace::new(mounts(), vp(left), vp(right)).expect("workspace opens");
    for side in [PaneSide::Left, PaneSide::Right] {
        let session = workspace
            .column(side)
            .active()
            .file()
            .expect("file fixture")
            .session();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !session.is_complete() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(session.is_complete(), "listing did not settle");
    }
    workspace
}

fn execute(
    workspace: &mut Workspace,
    id: &str,
    args: serde_json::Value,
) -> Result<(), quickthorn_api::ApiError> {
    let registry = build_registry().expect("registry builds");
    handle_command(
        workspace,
        &registry,
        Command::Execute {
            binding_chord: None,
            id: id.to_owned(),
            args,
        },
    )
    .and_then(|result| {
        if let Some(quickthorn_api::QueryResult::FolderOpen(result)) = result {
            workspace
                .wait_folder_open(&result.intent, Duration::from_secs(5))
                .map_err(quickthorn_api::ApiError::from)?;
        }
        Ok(())
    })
}

fn query_hotlist(workspace: &mut Workspace) -> Vec<(String, String)> {
    let registry = build_registry().expect("registry builds");
    let keymap = default_keymap().expect("default keymap builds");
    match handle_query(Some(workspace), &registry, &keymap, Query::hotlist())
        .expect("hotlist query succeeds")
    {
        QueryResult::Hotlist(entries) => entries
            .entries
            .into_iter()
            .map(|entry| (entry.name, entry.path.as_str().to_owned()))
            .collect(),
        other => panic!("expected hotlist result, got {other:?}"),
    }
}

fn store_fixture() -> (TempDir, HotlistStore) {
    let dir = tempdir().expect("temp dir");
    let store = HotlistStore::at(dir.path().join("hotlist.toml"));
    (dir, store)
}

#[test]
fn hotlist_persistence_contract_seeded_attach_reaches_query_in_stored_order() {
    let (_dir, store) = store_fixture();
    store.upsert("first", vp("/a")).expect("seed first entry");
    store
        .upsert("second", vp("/a/b"))
        .expect("seed second entry");
    let mut workspace = workspace("/a", "/a");

    workspace
        .attach_hotlist_store(store)
        .expect("attach seeded store");

    assert_eq!(
        query_hotlist(&mut workspace),
        vec![
            ("first".to_owned(), "/a".to_owned()),
            ("second".to_owned(), "/a/b".to_owned()),
        ]
    );
}

#[test]
fn hotlist_persistence_contract_add_survives_reconstruction_and_go() {
    let (_dir, store) = store_fixture();
    let mut first = workspace("/a/b", "/a");
    first
        .attach_hotlist_store(store.clone())
        .expect("attach first workspace");
    execute(&mut first, "hotlist.add", serde_json::Value::Null).expect("durable add");
    drop(first);

    let mut second = workspace("/a", "/a");
    second
        .attach_hotlist_store(store)
        .expect("attach reconstructed workspace");
    assert_eq!(
        query_hotlist(&mut second),
        vec![("b".to_owned(), "/a/b".to_owned())]
    );

    execute(&mut second, "hotlist.go", json!({"name": "b"})).expect("go to stored entry");
    assert_eq!(
        second
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .path(),
        &vp("/a/b")
    );
}

#[test]
fn hotlist_persistence_contract_failed_write_leaves_live_and_disk_unchanged() {
    let (_dir, store) = store_fixture();
    store.upsert("kept", vp("/a")).expect("seed durable entry");
    let before = fs::read_to_string(store.path()).expect("read seeded store");
    let mut workspace = workspace("/a/new", "/a");
    workspace
        .attach_hotlist_store(store.clone())
        .expect("attach store");
    let lock = store.path().with_file_name("hotlist.toml.lock");
    fs::remove_file(&lock).expect("remove fixture's unheld lock inode");
    fs::create_dir(lock).expect("block store transaction with an invalid lock path");

    let error = execute(&mut workspace, "hotlist.add", serde_json::Value::Null)
        .expect_err("failed persistence must refuse add");

    assert_eq!(error.kind, ApiErrorKind::HotlistIo);
    assert!(error.action.is_some(), "I/O failure must be actionable");
    assert_eq!(
        query_hotlist(&mut workspace),
        vec![("kept".to_owned(), "/a".to_owned())]
    );
    assert_eq!(
        fs::read_to_string(store.path()).expect("read store after failure"),
        before
    );
}

#[test]
fn hotlist_persistence_contract_failed_attach_preserves_prior_live_store() {
    let (_good_dir, good_store) = store_fixture();
    good_store
        .upsert("kept", vp("/a"))
        .expect("seed good store");
    let bad_dir = tempdir().expect("bad temp dir");
    let bad_store = HotlistStore::at(bad_dir.path().join("hotlist.toml"));
    fs::write(bad_store.path(), "version = [").expect("write malformed store");
    let mut workspace = workspace("/a/new", "/a");
    workspace
        .attach_hotlist_store(good_store.clone())
        .expect("attach good store");

    let error = workspace
        .attach_hotlist_store(bad_store)
        .expect_err("malformed replacement store must fail transactionally");

    assert!(matches!(error, CoreError::HotlistSyntax { .. }));
    assert_eq!(
        query_hotlist(&mut workspace),
        vec![("kept".to_owned(), "/a".to_owned())]
    );
    execute(&mut workspace, "hotlist.add", serde_json::Value::Null)
        .expect("prior attached store remains usable");
    assert_eq!(
        good_store
            .load()
            .expect("reload prior store")
            .entries()
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>(),
        vec!["kept", "new"]
    );
}

#[test]
fn hotlist_persistence_contract_no_store_refuses_fresh_and_restored_workspaces() {
    let mut fresh = workspace("/a/b", "/a");
    let error = execute(&mut fresh, "hotlist.add", serde_json::Value::Null)
        .expect_err("fresh workspace without a store must refuse mutation");
    assert_eq!(error.kind, ApiErrorKind::HotlistIo);
    assert!(query_hotlist(&mut fresh).is_empty());

    let session_dir = tempdir().expect("session temp dir");
    let mut restored = Workspace::open_from_session(
        mounts(),
        SessionStore::at(session_dir.path().join("session.toml")),
        vp("/a"),
    )
    .expect("restored workspace opens");
    let error = execute(&mut restored, "hotlist.add", serde_json::Value::Null)
        .expect_err("restored workspace without a store must refuse mutation");
    assert_eq!(error.kind, ApiErrorKind::HotlistIo);
    assert!(query_hotlist(&mut restored).is_empty());
}

#[test]
fn hotlist_persistence_contract_store_errors_map_to_distinct_actionable_wire_kinds() {
    let cases = [
        (
            HotlistError::Syntax {
                path: "/tmp/hotlist.toml".to_owned(),
                reason: "bad TOML".to_owned(),
            },
            ApiErrorKind::HotlistSyntax,
        ),
        (
            HotlistError::UnsupportedVersion {
                found: 9,
                supported: 1,
            },
            ApiErrorKind::HotlistUnsupportedVersion,
        ),
        (
            HotlistError::Io {
                path: "/tmp/hotlist.toml".to_owned(),
                reason: "permission denied".to_owned(),
            },
            ApiErrorKind::HotlistIo,
        ),
    ];

    for (source, expected_kind) in cases {
        let core = CoreError::from(source);
        let wire: quickthorn_api::ApiError = core.into();
        assert_eq!(wire.kind, expected_kind);
        assert!(wire.target.is_some(), "hotlist error must name its target");
        assert!(wire.action.is_some(), "hotlist error must offer recovery");
    }
}
