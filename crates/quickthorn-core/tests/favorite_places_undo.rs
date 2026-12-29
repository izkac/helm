//! favorite-places task 3.5: Undo open (`hotlist.undo_open` answers
//! `QueryResult::UndoOpen`) through the shared dispatch.
//!
//! Places are stored through a real `FavoriteStore` file. Assertions read tab
//! strips, active tabs, marks, history, focus, pending folder intents and
//! their connection attempts, and the global file-operation Undo status.
#![allow(clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    ApiErrorKind, Command, ConflictPolicy, FavoriteGroup, FavoriteMutation, FavoritePlace,
    FavoritePlaceTarget, FavoriteRecord, FavoriteTarget, FolderWorkStatus, GroupOpenResult,
    JobState, PairOpenResult, PaneSide, PlaceOpenOutcome, Query, QueryResult, TabId,
    UndoOpenResult, UndoOpenTab, UndoOpenTabOutcome, PLACE_GROUP_TAB_LIMIT,
};
use quickthorn_core::{
    build_registry, default_keymap, favorite_local_target, handle_command, handle_query,
    ConnectionKind, ConnectionStore, FavoriteStore, SavedConnection, Workspace,
};
use quickthorn_ops::{Engine, JobRequest, JobSpec, ProviderIdentity};
use quickthorn_platform::credentials::{
    sftp_account, CredentialStore, FakeCredentialStore, SFTP_SERVICE,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, ProviderKind, VPath, VfsProvider};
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
    vfs: Arc<FakeVfs>,
    dir: tempfile::TempDir,
}

/// `/left` and `/right` hold two files each (the first marked); every other
/// directory holds one file and a `sub` folder.
fn fixture(dirs: &[&str]) -> Fixture {
    let mut builder = FakeVfs::builder()
        .file_with_content("/source.txt", b"source".to_vec())
        .dir("/out");
    for dir in ["/left", "/right"] {
        builder = builder
            .dir(dir)
            .file(&format!("{dir}/keep-1.txt"), 1)
            .file(&format!("{dir}/keep-2.txt"), 2);
    }
    for dir in dirs {
        builder = builder
            .dir(dir)
            .dir(&format!("{dir}/sub"))
            .file(&format!("{dir}/here.txt"), 3);
    }
    let vfs = Arc::new(builder.build().with_kind(ProviderKind::Local));
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>,
    );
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
    Fixture {
        ws,
        store,
        vfs,
        dir,
    }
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

fn mutate(fx: &Fixture, mutation: FavoriteMutation) -> quickthorn_api::FavoriteMutationResult {
    let current = fx.store.load().expect("load");
    fx.store
        .mutate(Some(&current.revision()), mutation)
        .expect("stored")
        .1
}

fn refresh(fx: &mut Fixture) {
    execute(&mut fx.ws, "hotlist.refresh", Value::Null).expect("refresh");
}

fn add_pair(fx: &mut Fixture, name: &str, left: FavoriteTarget, right: FavoriteTarget) -> String {
    let id = mutate(
        fx,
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
    .record_id
    .expect("record id");
    refresh(fx);
    id
}

/// A group holding one folder favorite per target, in order.
fn add_group(fx: &mut Fixture, name: &str, targets: Vec<FavoriteTarget>) -> String {
    mutate(
        fx,
        FavoriteMutation::SaveGroup {
            group: FavoriteGroup {
                id: String::new(),
                name: name.into(),
            },
        },
    );
    let group = fx
        .store
        .load()
        .expect("load")
        .groups()
        .iter()
        .find(|group| group.name == name)
        .expect("group")
        .id
        .clone();
    for (n, target) in targets.into_iter().enumerate() {
        mutate(
            fx,
            FavoriteMutation::Add {
                record: FavoriteRecord {
                    group_id: Some(group.clone()),
                    ..FavoriteRecord::folder("", format!("{name} {n}"), target)
                },
            },
        );
    }
    refresh(fx);
    group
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

fn go(ws: &mut Workspace, args: Value) -> PairOpenResult {
    match execute(ws, "hotlist.go", args).expect("pair opens") {
        Some(QueryResult::PairOpen(result)) => result,
        other => panic!("expected a pair result, got {other:?}"),
    }
}

fn open_group(ws: &mut Workspace, args: Value) -> GroupOpenResult {
    match execute(ws, "hotlist.open_group", args).expect("group opens") {
        Some(QueryResult::GroupOpen(result)) => result,
        other => panic!("expected a group result, got {other:?}"),
    }
}

fn undo_open(ws: &mut Workspace) -> Result<UndoOpenResult, quickthorn_api::ApiError> {
    match execute(ws, "hotlist.undo_open", Value::Null)? {
        Some(QueryResult::UndoOpen(result)) => Ok(result),
        other => panic!("expected an Undo-open result, got {other:?}"),
    }
}

fn assert_nothing_to_undo(ws: &mut Workspace) {
    let error = undo_open(ws).expect_err("nothing to undo");
    assert_eq!(error.kind, ApiErrorKind::NothingToUndoOpen, "{error:?}");
}

/// One tab as the user sees it: ID, path, marks, history depth, route
/// generation.
type TabState = (TabId, VPath, usize, usize, u64);

#[derive(Debug, PartialEq, Eq)]
struct PaneState {
    tabs: Vec<TabState>,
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

fn tab_ids(ws: &Workspace, side: PaneSide) -> Vec<TabId> {
    ws.column(side).tabs().iter().map(|tab| tab.id()).collect()
}

fn active(ws: &Workspace, side: PaneSide) -> TabId {
    ws.column(side).active().id()
}

fn opened_tab(outcome: &PlaceOpenOutcome) -> TabId {
    match outcome {
        PlaceOpenOutcome::Opened { tab } => *tab,
        other => panic!("expected opened, got {other:?}"),
    }
}

fn record(pane: PaneSide, tab: TabId, outcome: UndoOpenTabOutcome) -> UndoOpenTab {
    UndoOpenTab { pane, tab, outcome }
}

/// Spec "Undo removes a pair's new tabs": both new tabs close and each pane's
/// previously active tab is active again with its folder and marks; focus
/// returns to the invoking pane; a second Undo open has nothing to undo.
#[test]
fn undo_open_closes_a_pairs_unchanged_new_tabs_and_restores_prior_tabs_losslessly() {
    let mut fx = fixture(&["/pair-left", "/pair-right"]);
    let id = add_pair(&mut fx, "Both", local("/pair-left"), local("/pair-right"));
    assert_nothing_to_undo(&mut fx.ws);
    fx.ws.set_active_side(PaneSide::Right);
    let before = workspace_state(&fx.ws);
    let prior = [
        active(&fx.ws, PaneSide::Left),
        active(&fx.ws, PaneSide::Right),
    ];

    let opened = go(&mut fx.ws, json!({"id": id}));
    let left_tab = opened_tab(&opened.left.outcome);
    let right_tab = opened_tab(&opened.right.outcome);
    // The user moves focus away; Undo open returns it to the invoking pane.
    fx.ws.set_active_side(PaneSide::Left);

    let undone = undo_open(&mut fx.ws).expect("undo open");
    assert_eq!(
        undone.tabs,
        vec![
            record(PaneSide::Left, left_tab, UndoOpenTabOutcome::Closed),
            record(PaneSide::Right, right_tab, UndoOpenTabOutcome::Closed),
        ]
    );
    assert_eq!(undone.reactivated, prior.to_vec());
    assert_eq!(undone.focus, PaneSide::Right);
    assert_eq!(
        workspace_state(&fx.ws),
        before,
        "tabs, folders, marks, history, active tabs and focus are as before"
    );
    assert!(fx.ws.place_open_receipt().is_none());
    assert_nothing_to_undo(&mut fx.ws);
}

/// Spec "Changed tab is kept": a new tab the user navigated stays and is
/// reported changed; the unchanged one closes. A tab the user closed is gone.
#[test]
fn undo_open_keeps_a_changed_tab_and_reports_a_gone_one() {
    let mut fx = fixture(&["/pair-left", "/pair-right", "/g1", "/g2", "/g3"]);
    let id = add_pair(&mut fx, "Both", local("/pair-left"), local("/pair-right"));
    let opened = go(&mut fx.ws, json!({"id": id}));
    let left_tab = opened_tab(&opened.left.outcome);
    let right_tab = opened_tab(&opened.right.outcome);
    let prior_right = tab_ids(&fx.ws, PaneSide::Right)[0];
    fx.ws.activate_tab_by_id(left_tab).expect("activate");
    fx.ws
        .navigate(PaneSide::Left, path("/pair-left/sub"))
        .expect("navigate into a subfolder");
    let changed = pane_state(&fx.ws, PaneSide::Left);

    let undone = undo_open(&mut fx.ws).expect("undo open");
    assert_eq!(
        undone.tabs,
        vec![
            record(PaneSide::Left, left_tab, UndoOpenTabOutcome::Changed),
            record(PaneSide::Right, right_tab, UndoOpenTabOutcome::Closed),
        ]
    );
    assert!(tab_ids(&fx.ws, PaneSide::Left).contains(&left_tab));
    let kept = changed
        .tabs
        .iter()
        .find(|tab| tab.0 == left_tab)
        .expect("kept tab");
    assert!(
        pane_state(&fx.ws, PaneSide::Left).tabs.contains(kept),
        "the changed tab keeps its folder, history and generation"
    );
    assert_eq!(tab_ids(&fx.ws, PaneSide::Right), vec![prior_right]);

    // A group's tab the user closed is reported gone; the others close.
    let group = add_group(
        &mut fx,
        "Work",
        vec![local("/g1"), local("/g2"), local("/g3")],
    );
    let result = open_group(&mut fx.ws, json!({"group_id": group}));
    let created: Vec<TabId> = result
        .entries
        .iter()
        .map(|entry| opened_tab(&entry.outcome))
        .collect();
    fx.ws.close_tab_by_id(created[1]).expect("user closes one");
    let undone = undo_open(&mut fx.ws).expect("undo open");
    assert_eq!(
        undone.tabs,
        vec![
            record(PaneSide::Left, created[0], UndoOpenTabOutcome::Closed),
            record(PaneSide::Left, created[1], UndoOpenTabOutcome::Gone),
            record(PaneSide::Left, created[2], UndoOpenTabOutcome::Closed),
        ]
    );
    for tab in &created {
        assert!(!tab_ids(&fx.ws, PaneSide::Left).contains(tab));
    }
    assert!(tab_ids(&fx.ws, PaneSide::Left).contains(&left_tab));
}

/// Current-tabs mode navigated both active tabs in place; Undo open returns
/// each through its own history (not only the active pane's).
#[test]
fn undo_open_returns_navigated_tabs_through_their_own_history() {
    let mut fx = fixture(&["/pair-left", "/pair-right"]);
    let id = add_pair(&mut fx, "Both", local("/pair-left"), local("/pair-right"));
    let tabs = [
        active(&fx.ws, PaneSide::Left),
        active(&fx.ws, PaneSide::Right),
    ];
    let back = |ws: &Workspace, side: PaneSide| ws.column(side).active().history().back().len();
    let backs = [back(&fx.ws, PaneSide::Left), back(&fx.ws, PaneSide::Right)];

    go(&mut fx.ws, json!({"id": id, "pair_mode": "current_tabs"}));
    fx.ws.set_active_side(PaneSide::Right);
    let undone = undo_open(&mut fx.ws).expect("undo open");
    assert_eq!(
        undone.tabs,
        vec![
            record(PaneSide::Left, tabs[0], UndoOpenTabOutcome::Returned),
            record(PaneSide::Right, tabs[1], UndoOpenTabOutcome::Returned),
        ]
    );
    assert_eq!(undone.focus, PaneSide::Left);
    assert_eq!(fx.ws.active_side(), PaneSide::Left);
    for (n, (side, folder)) in [(PaneSide::Left, "/left"), (PaneSide::Right, "/right")]
        .into_iter()
        .enumerate()
    {
        let tab = fx.ws.column(side).active();
        assert_eq!(tab.id(), tabs[n]);
        assert_eq!(tab.file().expect("file").path(), &path(folder));
        assert_eq!(tab.history().back().len(), backs[n]);
        assert_eq!(fx.ws.column(side).tabs().len(), 1, "no tab was created");
    }
}

/// An unchanged created tab that is its pane's last tab stays; navigation
/// never empties a pane.
#[test]
fn undo_open_keeps_the_last_tab_of_a_pane() {
    let mut fx = fixture(&["/g1"]);
    let group = add_group(&mut fx, "One", vec![local("/g1")]);
    let prior = active(&fx.ws, PaneSide::Left);
    let result = open_group(&mut fx.ws, json!({"group_id": group}));
    let created = opened_tab(&result.entries[0].outcome);
    fx.ws
        .close_tab_by_id(prior)
        .expect("user closes the prior tab");

    let undone = undo_open(&mut fx.ws).expect("undo open");
    assert_eq!(
        undone.tabs,
        vec![record(
            PaneSide::Left,
            created,
            UndoOpenTabOutcome::KeptLastTab
        )]
    );
    assert_eq!(tab_ids(&fx.ws, PaneSide::Left), vec![created]);
    assert_eq!(
        undone.reactivated,
        vec![active(&fx.ws, PaneSide::Right)],
        "the left pane's prior tab is gone, so only the right one is reactivated"
    );
}

/// The receipt is the latest activation's only, and is bounded: a truncated
/// group of 20 closes its 16 tabs, the earlier pair is not touched.
#[test]
fn a_later_activation_replaces_the_receipt_and_undo_covers_only_it() {
    let names: Vec<String> = (0..20).map(|n| format!("/g{n:02}")).collect();
    let mut dirs: Vec<&str> = names.iter().map(String::as_str).collect();
    dirs.extend(["/pair-left", "/pair-right"]);
    let mut fx = fixture(&dirs);
    let prior_left = active(&fx.ws, PaneSide::Left);
    let pair = add_pair(&mut fx, "Both", local("/pair-left"), local("/pair-right"));
    let opened = go(&mut fx.ws, json!({"id": pair}));
    let pair_tabs = [
        opened_tab(&opened.left.outcome),
        opened_tab(&opened.right.outcome),
    ];
    let after_pair_right = tab_ids(&fx.ws, PaneSide::Right);
    let group = add_group(&mut fx, "Many", names.iter().map(|n| local(n)).collect());
    let result = open_group(
        &mut fx.ws,
        json!({"group_id": group, "accept_truncation": true}),
    );
    let limit = usize::try_from(PLACE_GROUP_TAB_LIMIT).expect("limit");
    assert_eq!(result.entries.len(), limit);

    let undone = undo_open(&mut fx.ws).expect("undo open");
    assert_eq!(undone.tabs.len(), limit);
    assert!(undone
        .tabs
        .iter()
        .all(|tab| tab.outcome == UndoOpenTabOutcome::Closed && tab.pane == PaneSide::Left));
    assert_eq!(
        tab_ids(&fx.ws, PaneSide::Left),
        vec![prior_left, pair_tabs[0]],
        "the pair's left tab stays"
    );
    assert_eq!(
        active(&fx.ws, PaneSide::Left),
        pair_tabs[0],
        "the tab active before the group is active again"
    );
    assert_eq!(tab_ids(&fx.ws, PaneSide::Right), after_pair_right);
    assert_nothing_to_undo(&mut fx.ws);
}

/// A listener that accepts TCP but never speaks SSH, so an attempt to it
/// stays pending until it is cancelled.
fn silent_connection(fx: &mut Fixture) -> (String, std::net::TcpListener) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let credentials = Arc::new(FakeCredentialStore::new());
    credentials
        .set(
            SFTP_SERVICE,
            &sftp_account("nobody", "127.0.0.1", port),
            "secret",
        )
        .expect("credential");
    fx.ws.set_credential_store(credentials);
    let connections = ConnectionStore::at(fx.dir.path().join("connections.toml"));
    let id = connections
        .create(SavedConnection {
            id: String::new(),
            nickname: "Silent".into(),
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
    (id, listener)
}

/// Undo open cancels the pending folder intent and connection attempt owned
/// by a tab it closes, and that attempt ends.
#[test]
fn undo_open_cancels_the_pending_attempt_of_a_tab_it_closes() {
    let mut fx = fixture(&["/pair-left"]);
    let (connection, _listener) = silent_connection(&mut fx);
    let id = add_pair(
        &mut fx,
        "Mixed",
        local("/pair-left"),
        FavoriteTarget::SavedConnection {
            connection_id: connection,
            relative_path: "deep".into(),
        },
    );
    let right_before = tab_ids(&fx.ws, PaneSide::Right);
    let opened = go(&mut fx.ws, json!({"id": id}));
    let PlaceOpenOutcome::PendingConnection {
        intent,
        tab: Some(right_tab),
        connection_attempt: Some(attempt),
    } = opened.right.outcome.clone()
    else {
        panic!("the remote side is pending: {:?}", opened.right);
    };
    assert!(fx
        .ws
        .connection_attempts()
        .pending_attempt(attempt)
        .is_some());

    let undone = undo_open(&mut fx.ws).expect("undo open");
    assert!(undone.tabs.contains(&record(
        PaneSide::Right,
        right_tab,
        UndoOpenTabOutcome::Closed
    )));
    assert_eq!(tab_ids(&fx.ws, PaneSide::Right), right_before);
    assert_eq!(
        fx.ws.folder_open_result(&intent).expect("receipt").status,
        FolderWorkStatus::Cancelled
    );
    assert!(fx
        .ws
        .connection_attempts()
        .pending_attempt(attempt)
        .is_none());
    let terminal = fx
        .ws
        .connection_attempts()
        .terminal_attempt(attempt)
        .expect("the attempt ended");
    assert!(terminal.connection.is_err(), "{terminal:?}");
    assert_eq!(fx.ws.connection_attempts().pending_count(), 0);
}

fn query_file_undo(ws: &mut Workspace) -> quickthorn_api::UndoInfo {
    match handle_query(
        Some(ws),
        &build_registry().expect("registry"),
        &default_keymap().expect("keymap"),
        Query::Undo,
    )
    .expect("undo query")
    {
        QueryResult::Undo(info) => info,
        other => panic!("Query::Undo returned {other:?}"),
    }
}

/// Spec "File undo is unaffected": a finished file operation's Undo stays
/// available and unchanged across Open group as tabs and Undo open.
#[test]
fn undo_open_leaves_global_file_undo_unchanged() {
    let mut fx = fixture(&["/g1", "/g2"]);
    let queue = tempfile::tempdir().expect("queue");
    let engine = Arc::new(
        Engine::open_with_provider_identity(
            Arc::clone(&fx.vfs) as Arc<dyn VfsProvider + Send + Sync>,
            ProviderIdentity::new("fake:undo-open"),
            quickthorn_ops::Journal::open(queue.path().join("queue.jsonl")).expect("journal"),
            fx.ws.job_event_sink(),
        )
        .expect("engine"),
    );
    fx.ws.attach_engine(Arc::clone(&engine));
    let job = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![path("/source.txt")],
                destination: path("/out"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("copy");
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    let file_undo = query_file_undo(&mut fx.ws);
    assert_eq!(file_undo.state, quickthorn_api::UndoState::Ready);
    assert_eq!(file_undo.source_job_id, Some(job));

    let group = add_group(&mut fx, "Work", vec![local("/g1"), local("/g2")]);
    let before = tab_ids(&fx.ws, PaneSide::Left);
    open_group(&mut fx.ws, json!({"group_id": group}));
    let undone = undo_open(&mut fx.ws).expect("undo open");
    assert_eq!(undone.tabs.len(), 2);
    assert_eq!(tab_ids(&fx.ws, PaneSide::Left), before);
    assert_eq!(query_file_undo(&mut fx.ws), file_undo);
    assert!(fx.vfs.metadata(&path("/out/source.txt")).is_ok());
}
