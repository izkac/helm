//! favorite-places task 3.1: two-phase pair activation through the shared
//! dispatch (`hotlist.go` on a pair record answers `QueryResult::PairOpen`).
//!
//! Every test drives `handle_command` with the frozen wire arguments and reads
//! pairs back from a real `FavoriteStore` file, then asserts domain state: tab
//! strips, active tabs, marks, history, focus, connection attempts and the
//! in-memory Undo-open receipt task 3.5 consumes.
#![allow(clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    ApiErrorKind, Command, FavoriteMutation, FavoritePlace, FavoritePlaceTarget, FavoriteRecord,
    FavoriteTarget, FolderWorkStatus, PairOpenResult, PairSide, PaneSide, PlaceOpenOutcome,
    QueryResult, TabId,
};
use quickthorn_core::{
    build_registry, favorite_local_target, handle_command, ConnectionKind, ConnectionStore,
    FavoriteStore, SavedConnection, Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_PASS, FIXTURE_USER};
use quickthorn_vfs::{MountTable, ProviderKind, VPath};
use serde_json::{json, Value};

const WAIT: Duration = Duration::from_secs(15);

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("path")
}

fn local(value: &str) -> FavoriteTarget {
    favorite_local_target(&path(value))
}

struct Fixture {
    ws: Workspace,
    store: FavoriteStore,
    dir: tempfile::TempDir,
}

/// `/left` and `/right` hold two files each; every other directory one file.
fn fixture(dirs: &[&str]) -> Fixture {
    let mut builder = FakeVfs::builder();
    for dir in ["/left", "/right"] {
        builder = builder
            .dir(dir)
            .file(&format!("{dir}/keep-1.txt"), 1)
            .file(&format!("{dir}/keep-2.txt"), 2);
    }
    for dir in dirs {
        builder = builder.dir(dir).file(&format!("{dir}/here.txt"), 3);
    }
    let vfs = Arc::new(builder.build().with_kind(ProviderKind::Local));
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs);
    let dir = tempfile::tempdir().expect("tempdir");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    let mut ws = Workspace::new(mounts, path("/left"), path("/right")).expect("workspace");
    ws.attach_hotlist_store(store.clone()).expect("store");
    for side in [PaneSide::Left, PaneSide::Right] {
        wait_listing(&ws, side);
        ws.set_active_side(side);
        ws.cursor_first().expect("cursor");
        ws.toggle_selection().expect("mark");
    }
    ws.set_active_side(PaneSide::Left);
    Fixture { ws, store, dir }
}

fn wait_listing(ws: &Workspace, side: PaneSide) {
    let session = ws.column(side).active().file().expect("file tab").session();
    let deadline = Instant::now() + WAIT;
    while !session.is_complete() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(session.is_complete(), "listing never completed");
}

fn place(target: FavoriteTarget) -> FavoritePlaceTarget {
    FavoritePlaceTarget { target, view: None }
}

/// Persist a pair through the real store, then refresh the workspace cache.
fn add_pair(fx: &mut Fixture, name: &str, left: FavoriteTarget, right: FavoriteTarget) -> String {
    let current = fx.store.load().expect("load");
    let (_, result) = fx
        .store
        .mutate(
            Some(&current.revision()),
            FavoriteMutation::Add {
                record: FavoriteRecord {
                    id: String::new(),
                    name: name.into(),
                    place: FavoritePlace::Pair {
                        left: place(left),
                        right: place(right),
                    },
                    group_id: None,
                    alias: None,
                    quick_key: None,
                },
            },
        )
        .expect("pair stored");
    execute(&mut fx.ws, "hotlist.refresh", Value::Null).expect("refresh");
    result.record_id.expect("record id")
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

fn go(ws: &mut Workspace, args: Value) -> Result<PairOpenResult, quickthorn_api::ApiError> {
    match execute(ws, "hotlist.go", args)? {
        Some(QueryResult::PairOpen(result)) => Ok(result),
        other => panic!("expected a pair result, got {other:?}"),
    }
}

/// One pane's observable state: tab IDs with paths, mark counts and history
/// lengths, plus which tab is active.
#[derive(Debug, PartialEq, Eq)]
struct PaneState {
    tabs: Vec<(TabId, VPath, usize, usize, u64)>,
    active: usize,
}

fn pane_state(ws: &Workspace, side: PaneSide) -> PaneState {
    PaneState {
        tabs: ws
            .column(side)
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
        active: ws.column(side).active_index(),
    }
}

fn workspace_state(ws: &Workspace) -> (PaneState, PaneState, PaneSide) {
    (
        pane_state(ws, PaneSide::Left),
        pane_state(ws, PaneSide::Right),
        ws.active_side(),
    )
}

fn tab_path(ws: &Workspace, tab: TabId) -> (PaneSide, VPath) {
    for side in [PaneSide::Left, PaneSide::Right] {
        if let Some(found) = ws.column(side).tabs().iter().find(|t| t.id() == tab) {
            return (side, found.file().expect("file").path().clone());
        }
    }
    panic!("tab {tab:?} is not open");
}

fn opened_tab(outcome: &PlaceOpenOutcome) -> TabId {
    match outcome {
        PlaceOpenOutcome::Opened { tab } => *tab,
        other => panic!("expected opened, got {other:?}"),
    }
}

#[test]
fn pair_new_tabs_open_each_side_in_its_pane_keep_prior_work_and_reuse_on_repeat() {
    let mut fx = fixture(&["/pair-left", "/pair-right"]);
    let id = add_pair(&mut fx, "Both", local("/pair-left"), local("/pair-right"));
    let before = workspace_state(&fx.ws);
    // Invoke from the right pane: sides still go to their own panes.
    fx.ws.set_active_side(PaneSide::Right);

    let first = go(&mut fx.ws, json!({"id": id})).expect("a pair opens");
    assert_eq!(first.id, id);
    assert_eq!(first.mode, quickthorn_api::PairOpenMode::NewTabs);
    assert!(!first.swapped);
    assert_eq!(first.left.pane, PaneSide::Left);
    assert_eq!(first.right.pane, PaneSide::Right);
    let left_tab = opened_tab(&first.left.outcome);
    let right_tab = opened_tab(&first.right.outcome);
    assert_eq!(
        tab_path(&fx.ws, left_tab),
        (PaneSide::Left, path("/pair-left"))
    );
    assert_eq!(
        tab_path(&fx.ws, right_tab),
        (PaneSide::Right, path("/pair-right"))
    );
    assert!(first.undo_available);

    for (side, old) in [(PaneSide::Left, &before.0), (PaneSide::Right, &before.1)] {
        let now = pane_state(&fx.ws, side);
        assert_eq!(now.tabs.len(), old.tabs.len() + 1, "{side:?} gains one tab");
        assert_eq!(
            &now.tabs[..old.tabs.len()],
            &old.tabs[..],
            "{side:?} prior tabs untouched"
        );
        assert_eq!(now.active, old.tabs.len(), "{side:?} shows the new tab");
        assert_eq!(
            now.tabs[old.tabs.len()].3,
            0,
            "a created tab has no history"
        );
    }
    assert_eq!(
        fx.ws.active_side(),
        PaneSide::Right,
        "the invoking pane keeps focus"
    );

    // The receipt task 3.5 consumes: invoking pane, previous active tabs,
    // created tabs with their route generation at install.
    let receipt = fx.ws.place_open_receipt().expect("receipt");
    assert_eq!(receipt.invoking, PaneSide::Right);
    assert_eq!(
        receipt.previous_active,
        vec![
            (PaneSide::Left, before.0.tabs[before.0.active].0),
            (PaneSide::Right, before.1.tabs[before.1.active].0),
        ]
    );
    let generation = |tab: TabId| {
        [PaneSide::Left, PaneSide::Right]
            .into_iter()
            .flat_map(|side| fx.ws.column(side).tabs())
            .find(|t| t.id() == tab)
            .expect("tab")
            .route_generation()
    };
    assert_eq!(
        receipt.created,
        vec![
            (PaneSide::Left, left_tab, generation(left_tab)),
            (PaneSide::Right, right_tab, generation(right_tab)),
        ]
    );
    assert!(receipt.navigated.is_empty());
    assert!(receipt.pending.is_empty());

    // Make the first-opened tabs inactive, then repeat: both sides are reused.
    fx.ws.set_active_tab(PaneSide::Left, 0).expect("left back");
    fx.ws
        .set_active_tab(PaneSide::Right, 0)
        .expect("right back");
    let after_first = workspace_state(&fx.ws);
    let second = go(&mut fx.ws, json!({"id": id, "pair_mode": "new_tabs"})).expect("repeat");
    assert_eq!(
        second.left.outcome,
        PlaceOpenOutcome::Reused { tab: left_tab }
    );
    assert_eq!(
        second.right.outcome,
        PlaceOpenOutcome::Reused { tab: right_tab }
    );
    let now = workspace_state(&fx.ws);
    for (now, old) in [(&now.0, &after_first.0), (&now.1, &after_first.1)] {
        assert_eq!(now.tabs, old.tabs, "no tab added, navigated or unmarked");
    }
    assert_eq!(fx.ws.column(PaneSide::Left).active().id(), left_tab);
    assert_eq!(fx.ws.column(PaneSide::Right).active().id(), right_tab);
    let receipt = fx.ws.place_open_receipt().expect("replaced receipt");
    assert!(receipt.created.is_empty(), "reuse creates nothing to close");
    assert_eq!(
        receipt.previous_active,
        vec![
            (PaneSide::Left, after_first.0.tabs[0].0),
            (PaneSide::Right, after_first.1.tabs[0].0),
        ]
    );
}

#[test]
fn pair_swap_exchanges_panes_for_one_activation_and_keeps_the_stored_record() {
    let mut fx = fixture(&["/pair-left", "/pair-right"]);
    let id = add_pair(&mut fx, "Both", local("/pair-left"), local("/pair-right"));
    let stored = FavoriteStore::at(fx.store.path())
        .load()
        .expect("fresh handle")
        .get_id(&id)
        .expect("record")
        .clone();
    fx.ws.set_active_side(PaneSide::Right);

    let result = go(&mut fx.ws, json!({"id": id, "swap": true})).expect("swapped");
    assert!(result.swapped);
    // The record's right target opens in the left pane, its left in the right.
    assert_eq!(result.left.pane, PaneSide::Right);
    assert_eq!(result.right.pane, PaneSide::Left);
    assert_eq!(
        tab_path(&fx.ws, opened_tab(&result.right.outcome)),
        (PaneSide::Left, path("/pair-right"))
    );
    assert_eq!(
        tab_path(&fx.ws, opened_tab(&result.left.outcome)),
        (PaneSide::Right, path("/pair-left"))
    );
    assert_eq!(fx.ws.active_side(), PaneSide::Right);
    let reread = FavoriteStore::at(fx.store.path())
        .load()
        .expect("fresh handle");
    assert_eq!(reread.get_id(&id), Some(&stored), "swap is not an edit");
    assert_eq!(fx.ws.hotlist().get_id(&id), Some(&stored));
}

#[test]
fn pair_current_tabs_navigate_both_captured_tabs_with_history_and_create_none() {
    let mut fx = fixture(&["/pair-left", "/pair-right"]);
    let id = add_pair(&mut fx, "Both", local("/pair-left"), local("/pair-right"));
    let before = workspace_state(&fx.ws);

    let result = go(&mut fx.ws, json!({"id": id, "pair_mode": "current_tabs"})).expect("current");
    assert_eq!(result.mode, quickthorn_api::PairOpenMode::CurrentTabs);
    let now = workspace_state(&fx.ws);
    for (side, now, old, outcome) in [
        (PaneSide::Left, &now.0, &before.0, &result.left.outcome),
        (PaneSide::Right, &now.1, &before.1, &result.right.outcome),
    ] {
        assert_eq!(now.tabs.len(), old.tabs.len(), "{side:?}: no tab created");
        let (tab, path_now, marks, history, generation) = &now.tabs[now.active];
        assert_eq!(*tab, old.tabs[old.active].0, "{side:?}: the captured tab");
        assert_eq!(opened_tab(outcome), *tab);
        let expected = match side {
            PaneSide::Left => path("/pair-left"),
            PaneSide::Right => path("/pair-right"),
        };
        assert_eq!(path_now, &expected);
        assert_eq!(*marks, 0, "navigation clears the old folder's marks");
        assert_eq!(*history, old.tabs[old.active].3 + 1, "one history entry");
        assert!(*generation > old.tabs[old.active].4);
    }
    let receipt = fx.ws.place_open_receipt().expect("receipt");
    assert!(receipt.created.is_empty());
    assert_eq!(
        receipt.navigated,
        vec![
            (
                PaneSide::Left,
                now.0.tabs[now.0.active].0,
                now.0.tabs[now.0.active].4
            ),
            (
                PaneSide::Right,
                now.1.tabs[now.1.active].0,
                now.1.tabs[now.1.active].4
            ),
        ]
    );

    // Back returns the left tab to its previous folder: the entry is real.
    fx.ws.set_active_side(PaneSide::Left);
    fx.ws.history_back().expect("back");
    assert_eq!(
        fx.ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file")
            .path(),
        &before.0.tabs[before.0.active].1
    );
}

/// A saved SFTP connection whose port refuses connections, so any attempt
/// fails quickly and is countable.
fn refused_connection(fx: &mut Fixture) -> String {
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.local_addr().expect("addr").port()
    };
    let connections = ConnectionStore::at(fx.dir.path().join("connections.toml"));
    let id = connections
        .create(SavedConnection {
            id: String::new(),
            nickname: "Refused".into(),
            kind: ConnectionKind::Sftp,
            host: "127.0.0.1".into(),
            port,
            username: "nobody".into(),
            remote_root: Some("/base".into()),
            share: None,
            auto_reconnect: false,
            auth: Default::default(),
        })
        .expect("save")
        .id;
    fx.ws.set_connection_store(connections);
    id
}

fn remote(connection_id: &str, relative_path: &str) -> FavoriteTarget {
    FavoriteTarget::SavedConnection {
        connection_id: connection_id.into(),
        relative_path: relative_path.into(),
    }
}

fn assert_side_invalid(error: &quickthorn_api::ApiError, id: &str, sides: &[PairSide]) {
    assert_eq!(
        error.kind,
        ApiErrorKind::PairSideInvalid {
            dynamic_errors: Vec::new().into(),
            sides: sides.to_vec()
        },
        "{error:?}"
    );
    assert_eq!(error.target.as_deref(), Some(id));
}

#[test]
fn pair_missing_local_side_changes_nothing_and_starts_no_connection_attempt() {
    let mut fx = fixture(&["/pair-right"]);
    let connection = refused_connection(&mut fx);
    let id = add_pair(
        &mut fx,
        "Missing left",
        local("/gone"),
        remote(&connection, "deep"),
    );
    let before = workspace_state(&fx.ws);
    let attempts = fx.ws.connection_attempts().generation();

    let error = go(&mut fx.ws, json!({"id": id})).expect_err("left is missing");
    assert_side_invalid(&error, &id, &[PairSide::Left]);
    assert!(error.reason.contains("left"), "{}", error.reason);
    assert_eq!(
        workspace_state(&fx.ws),
        before,
        "no pane, tab, mark or focus change"
    );
    assert_eq!(fx.ws.connection_attempts().generation(), attempts);
    assert_eq!(fx.ws.connection_attempts().pending_count(), 0);
    assert_eq!(fx.ws.connection_attempts().retained_count(), 0);
    assert!(fx.ws.place_open_receipt().is_none());

    // Both sides failing are both named; the valid-looking local side's opened
    // session is dropped with the refusal.
    let both = add_pair(&mut fx, "Both missing", local("/gone"), local("/also-gone"));
    let error =
        go(&mut fx.ws, json!({"id": both, "pair_mode": "current_tabs"})).expect_err("both missing");
    assert_side_invalid(&error, &both, &[PairSide::Left, PairSide::Right]);
    assert_eq!(workspace_state(&fx.ws), before);

    let half = add_pair(
        &mut fx,
        "Right missing",
        local("/pair-right"),
        local("/gone"),
    );
    let error = go(&mut fx.ws, json!({"id": half})).expect_err("right missing");
    assert_side_invalid(&error, &half, &[PairSide::Right]);
    assert_eq!(
        workspace_state(&fx.ws),
        before,
        "the valid left side opened nothing"
    );
}

#[test]
fn pair_forgotten_connection_is_a_synchronous_failure_of_that_side() {
    let mut fx = fixture(&["/pair-left"]);
    let connection = refused_connection(&mut fx);
    let id = add_pair(
        &mut fx,
        "Forgotten",
        local("/pair-left"),
        remote(&connection, "deep"),
    );
    ConnectionStore::at(fx.dir.path().join("connections.toml"))
        .forget(&connection)
        .expect("forget");
    fx.ws
        .set_connection_store(ConnectionStore::at(fx.dir.path().join("connections.toml")));
    let before = workspace_state(&fx.ws);
    let attempts = fx.ws.connection_attempts().generation();
    let error = go(&mut fx.ws, json!({"id": id})).expect_err("forgotten connection");
    assert_side_invalid(&error, &id, &[PairSide::Right]);
    assert_eq!(workspace_state(&fx.ws), before);
    assert_eq!(fx.ws.connection_attempts().generation(), attempts);
    assert_eq!(fx.ws.connection_attempts().pending_count(), 0);
}

#[test]
fn pair_stale_capture_and_folder_arguments_are_refused_without_change() {
    let mut fx = fixture(&["/pair-left", "/pair-right"]);
    let id = add_pair(&mut fx, "Both", local("/pair-left"), local("/pair-right"));
    let context = fx.ws.capture_folder_context(Some(PaneSide::Left));
    fx.ws
        .navigate(PaneSide::Left, path("/pair-left"))
        .expect("navigate");
    let before = workspace_state(&fx.ws);
    let error = go(&mut fx.ws, json!({"id": id, "context": context})).expect_err("stale");
    assert_eq!(error.kind, ApiErrorKind::FolderTargetStale, "{error:?}");
    assert_eq!(workspace_state(&fx.ws), before);

    let error = go(&mut fx.ws, json!({"id": id, "mode": "new_tab"})).expect_err("folder mode");
    assert!(
        matches!(&error.kind, ApiErrorKind::FavoriteValidation { field } if field == "mode"),
        "{error:?}"
    );
    assert_eq!(workspace_state(&fx.ws), before);
}

/// The route a tab shows, by tab ID, from either pane.
fn route_of(ws: &Workspace, tab: TabId) -> (PaneSide, quickthorn_api::PaneRoute) {
    for side in [PaneSide::Left, PaneSide::Right] {
        if let Some(found) = ws.column(side).tabs().iter().find(|t| t.id() == tab) {
            return (side, found.route());
        }
    }
    panic!("tab {tab:?} is not open");
}

/// favorite-places spec, "Remote side fails after acceptance": the remote
/// side's tab exists from acceptance in the shared recovery state at the saved
/// deep folder, keeps it when the connection fails, and the shared reconnect
/// reaches that folder in the same tab without touching the local side.
#[test]
fn pair_remote_side_failing_after_acceptance_keeps_its_recovery_tab_and_retry_reaches_it() {
    let mut fx = fixture(&["/pair-left"]);
    let connection = refused_connection(&mut fx);
    let saved = ConnectionStore::at(fx.dir.path().join("connections.toml"))
        .get_by_id(&connection)
        .expect("saved");
    let id = add_pair(
        &mut fx,
        "Mixed",
        local("/pair-left"),
        remote(&connection, "deep"),
    );
    let right_before: Vec<TabId> = fx
        .ws
        .column(PaneSide::Right)
        .tabs()
        .iter()
        .map(|tab| tab.id())
        .collect();
    let location = quickthorn_core::Location::sftp(
        &saved.username,
        &saved.host,
        saved.port,
        saved.remote_root.as_deref().unwrap_or("/"),
    );
    let mut deep = VPath::from_os_path(&location.root).expect("mount root");
    deep.push(quickthorn_vfs::VfsName::from("deep"));
    let identity = quickthorn_api::RemoteRouteIdentity::Sftp {
        host: saved.host.clone(),
        port: saved.port,
        username: saved.username.clone(),
        root: saved.remote_root.clone().unwrap_or_else(|| "/".into()),
        relative_path: "deep".into(),
    };

    let result = go(&mut fx.ws, json!({"id": id})).expect("accepted");
    let left_tab = opened_tab(&result.left.outcome);
    let left_before = pane_state(&fx.ws, PaneSide::Left);
    let PlaceOpenOutcome::PendingConnection {
        intent,
        tab: Some(right_tab),
        connection_attempt: Some(attempt),
    } = result.right.outcome.clone()
    else {
        panic!(
            "the remote side is pending with its tab: {:?}",
            result.right
        );
    };
    // The tab exists from acceptance, appended and shown in its pane, in the
    // shared recovery route at the saved deep folder.
    let strip: Vec<TabId> = fx
        .ws
        .column(PaneSide::Right)
        .tabs()
        .iter()
        .map(|tab| tab.id())
        .collect();
    assert_eq!(strip, [right_before.clone(), vec![right_tab]].concat());
    assert_eq!(fx.ws.column(PaneSide::Right).active().id(), right_tab);
    let (_, route) = route_of(&fx.ws, right_tab);
    assert!(
        matches!(&route, quickthorn_api::PaneRoute::Unavailable { path, remote: Some(remote), .. }
            if path.as_str() == deep.display() && *remote == identity),
        "{route:?}"
    );
    let receipt = fx.ws.place_open_receipt().expect("receipt");
    assert_eq!(receipt.pending, vec![intent.clone()]);
    assert!(receipt
        .created
        .iter()
        .any(|(pane, tab, _)| *pane == PaneSide::Right && *tab == right_tab));

    let deadline = Instant::now() + WAIT;
    let failed = loop {
        let receipt = fx.ws.folder_open_result(&intent).expect("receipt");
        if receipt.status != FolderWorkStatus::Pending {
            break receipt;
        }
        assert!(Instant::now() < deadline, "the attempt never finished");
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(failed.status, FolderWorkStatus::Failed, "{failed:?}");
    assert_eq!(failed.connection_attempt, Some(attempt));
    assert_eq!(
        failed.tab,
        Some(right_tab),
        "the failure names the side's tab"
    );
    let (side, route) = route_of(&fx.ws, right_tab);
    assert_eq!(side, PaneSide::Right);
    assert!(
        matches!(&route, quickthorn_api::PaneRoute::Unavailable { path, remote: Some(remote), .. }
            if path.as_str() == deep.display() && *remote == identity),
        "the tab keeps the deep folder in recovery: {route:?}"
    );
    assert_eq!(
        pane_state(&fx.ws, PaneSide::Left),
        left_before,
        "left untouched"
    );

    // Retry through the shared reconnect: the same endpoint comes back and the
    // same tab reaches the deep folder; the left side is not reopened.
    let provider = Arc::new(
        FakeVfs::builder()
            .dir("/deep")
            .file("/deep/remote-marker", 1)
            .build()
            .with_kind(ProviderKind::Sftp),
    );
    let location_id = location.id.clone();
    fx.ws
        .register_remote(location, provider)
        .expect("endpoint back");
    fx.ws.set_active_side(PaneSide::Right);
    let intent = fx.ws.capture_open_intent(PaneSide::Right);
    assert!(fx
        .ws
        .navigate_captured_open(intent, &location_id)
        .expect("retry"));
    let (side, route) = route_of(&fx.ws, right_tab);
    assert_eq!(side, PaneSide::Right);
    assert_eq!(
        route.file_path(),
        Some(deep.display().as_str()),
        "{route:?}"
    );
    wait_listing(&fx.ws, PaneSide::Right);
    let rows: Vec<String> = fx
        .ws
        .column(PaneSide::Right)
        .active()
        .file()
        .expect("file")
        .query_window(0, 10)
        .rows
        .into_iter()
        .map(|row| row.name)
        .collect();
    assert_eq!(rows, ["..", "remote-marker"]);
    assert_eq!(
        pane_state(&fx.ws, PaneSide::Left),
        left_before,
        "left not reopened"
    );
    assert_eq!(
        tab_path(&fx.ws, left_tab),
        (PaneSide::Left, path("/pair-left"))
    );
}

#[test]
fn pair_remote_side_reaches_its_deep_folder_through_the_shared_coordinator() {
    let server = FixtureServer::start(&[(
        "base",
        FixtureNode::Dir(&[(
            "deep",
            FixtureNode::Dir(&[("remote-marker", FixtureNode::File(b"deep"))]),
        )]),
    )]);
    let mut fx = fixture(&["/pair-left"]);
    let connections = ConnectionStore::at(fx.dir.path().join("connections.toml"));
    let connection = connections
        .create(SavedConnection {
            id: String::new(),
            nickname: "Vault".into(),
            kind: ConnectionKind::Sftp,
            host: server.addr().ip().to_string(),
            port: server.addr().port(),
            username: FIXTURE_USER.into(),
            remote_root: Some("/base".into()),
            share: None,
            auto_reconnect: false,
            auth: Default::default(),
        })
        .expect("save")
        .id;
    fx.ws.set_connection_store(connections);
    let credentials = Arc::new(quickthorn_platform::credentials::FakeCredentialStore::new());
    quickthorn_platform::credentials::CredentialStore::set(
        credentials.as_ref(),
        quickthorn_platform::credentials::SFTP_SERVICE,
        &quickthorn_platform::credentials::sftp_account(
            FIXTURE_USER,
            &server.addr().ip().to_string(),
            server.addr().port(),
        ),
        FIXTURE_PASS,
    )
    .expect("credential");
    fx.ws.set_credential_store(credentials);
    fx.ws
        .set_folder_connection_options(quickthorn_core::AutoReconnectOptions {
            insecure_accept_any_host_key: true,
            ..Default::default()
        });
    let id = add_pair(
        &mut fx,
        "Mixed",
        local("/pair-left"),
        remote(&connection, "deep"),
    );
    fx.ws.set_active_side(PaneSide::Right);

    let result = go(&mut fx.ws, json!({"id": id})).expect("accepted");
    let left_tab = opened_tab(&result.left.outcome);
    let PlaceOpenOutcome::PendingConnection {
        intent,
        tab: Some(placeholder),
        ..
    } = result.right.outcome.clone()
    else {
        panic!(
            "remote side must be pending with its tab: {:?}",
            result.right
        );
    };
    let tabs_at_acceptance = fx.ws.column(PaneSide::Right).tabs().len();
    let opened = fx
        .ws
        .wait_folder_open(&intent, WAIT)
        .expect("remote side opens");
    let right_tab = opened.tab.expect("tab");
    assert_eq!(
        right_tab, placeholder,
        "the session installs in the accepted tab"
    );
    assert_eq!(
        fx.ws.column(PaneSide::Right).tabs().len(),
        tabs_at_acceptance,
        "no tab is added on arrival"
    );
    let (side, _) = tab_path(&fx.ws, right_tab);
    assert_eq!(side, PaneSide::Right);
    assert_eq!(fx.ws.column(PaneSide::Right).active().id(), right_tab);
    wait_listing(&fx.ws, PaneSide::Right);
    let rows: Vec<String> = fx
        .ws
        .column(PaneSide::Right)
        .active()
        .file()
        .expect("file")
        .query_window(0, 10)
        .rows
        .into_iter()
        .map(|row| row.name)
        .collect();
    assert_eq!(rows, ["..", "remote-marker"]);
    assert_eq!(fx.ws.column(PaneSide::Left).active().id(), left_tab);
    assert_eq!(
        fx.ws.active_side(),
        PaneSide::Right,
        "the invoking pane keeps focus"
    );
}
