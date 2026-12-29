//! Task 2.1 (workspace-network-recovery): the core Unavailable remote route
//! state — a known remote destination that cannot currently be listed keeps
//! its endpoint identity, relative path, cause and basename intent instead of
//! falling back to a local root, and every legacy file-only command/query
//! refuses it with a typed unavailable error.
//!
//! Every scenario is driven through the real wire entry points
//! (`handle_command`/`handle_query`) or the real restore path
//! (`Workspace::open_from_session`), never through test-only constructors:
//! `Command::NavigateRoute` with a `PaneRoute::Unavailable` is the production
//! seam a frontend's history picker already uses.
//!
//! The restore half covers only the TYPED route shape this task persists
//! itself. Turning a legacy path-only saved remote route into Unavailable is
//! task 2.2/2.3 (`remote_recovery_held.rs`'s
//! `unavailable_restored_remote_tab_refuses_stale_file_actions` stays ignored
//! until then).

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;

use quickthorn_api::{
    ApiError, ApiErrorKind, Command, PaneRoute, PaneSide, Query, QueryResult, RemoteRouteIdentity,
    UnavailableCause,
};
use quickthorn_core::{
    build_registry, default_keymap, handle_command, handle_query, PaneSession, Session,
    SessionStore, TabSession, Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath, VfsProvider};

const REMOTE_PATH: &str = "/remote/sftp/host.test/22/alice/team";

fn remote_identity() -> RemoteRouteIdentity {
    RemoteRouteIdentity::Sftp {
        host: "host.test".to_owned(),
        port: 22,
        username: "alice".to_owned(),
        root: "/".to_owned(),
        relative_path: "team".to_owned(),
    }
}

fn unavailable_route() -> PaneRoute {
    PaneRoute::Unavailable {
        path: REMOTE_PATH.to_owned().into(),
        // `Option` because task 2.2/2.3 also represents "known remote,
        // unresolved endpoint" (a legacy SFTP path with no recoverable
        // identity) through this same variant with `remote: None` — this
        // task's own scenarios always carry a resolved, typed identity.
        remote: Some(remote_identity()),
        cause: UnavailableCause::UnreachableHost,
        has_cached_context: false,
    }
}

/// A workspace over a fixture that plants a LOCAL decoy at the very VPath the
/// unavailable remote route names, with a file whose basename matches the
/// saved cursor/selection intent — the collision the stale-action refusal
/// exists for (F70: basenames must never resolve against a local listing).
fn fixture_vfs() -> FakeVfs {
    FakeVfs::builder()
        .dir("/")
        .dir("/local")
        .file("/local/notes.txt", 5)
        .dir("/dest")
        .dir(REMOTE_PATH)
        .file(&format!("{REMOTE_PATH}/decoy.txt"), 4)
        .build()
}

fn workspace() -> Workspace {
    let provider = Arc::new(fixture_vfs()) as Arc<dyn VfsProvider + Send + Sync>;
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), provider);
    Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace must open")
}

fn navigate_left_to_unavailable(ws: &mut Workspace) {
    handle_command(
        ws,
        &build_registry().expect("registry"),
        Command::NavigateRoute {
            pane: PaneSide::Left,
            route: unavailable_route(),
        },
    )
    .expect("navigating to an unavailable route must succeed without any provider I/O");
}

fn left_active_tab(ws: &mut Workspace) -> quickthorn_api::TabSnapshot {
    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");
    let snapshot = match handle_query(Some(ws), &registry, &keymap, Query::Workspace)
        .expect("workspace query")
    {
        QueryResult::Workspace(snapshot) => snapshot,
        other => panic!("expected QueryResult::Workspace, got {other:?}"),
    };
    snapshot
        .left
        .tabs
        .into_iter()
        .find(|tab| tab.tab == snapshot.left.active_tab)
        .expect("active tab present in snapshot")
}

fn execute(ws: &mut Workspace, id: &str, args: serde_json::Value) -> Result<(), ApiError> {
    handle_command(
        ws,
        &build_registry().expect("registry"),
        Command::Execute {
            binding_chord: None,
            id: id.to_owned(),
            args,
        },
    )
    .map(|_| ())
}

/// The typed refusal every stale file action must produce — and must not be
/// confused with: not `NothingChosen` (the stale selection is not empty), not
/// `NotFileRoute` (this is not a catalogue).
fn assert_typed_unavailable(result: Result<(), ApiError>, command: &str) {
    let err = match result {
        Err(err) => err,
        Ok(()) => panic!("{command} against an unavailable remote route must be refused"),
    };
    assert_eq!(
        err.kind,
        ApiErrorKind::UnavailableRoute {
            cause: UnavailableCause::UnreachableHost
        },
        "{command} must fail with the typed unavailable-route refusal carrying the cause, \
         got {err:?}"
    );
    assert!(
        err.reason.contains("unavailable"),
        "the refusal must name the condition in product language, got: {}",
        err.reason
    );
}

#[test]
fn navigate_route_to_an_unavailable_remote_retains_destination_intent() {
    let mut ws = workspace();
    navigate_left_to_unavailable(&mut ws);

    let tab = left_active_tab(&mut ws);
    assert_eq!(
        tab.route,
        unavailable_route(),
        "the tab must keep the unavailable remote route verbatim"
    );
    assert_eq!(
        tab.path, None,
        "an unavailable route has no live listing path on the snapshot"
    );
    assert_eq!(
        tab.total, None,
        "an unavailable route reports no live row count"
    );

    // The wire route carries `has_cached_context: false` because the client
    // asserted none; core reports what it actually holds — nothing.
    let quickthorn_api::PaneRoute::Unavailable {
        has_cached_context, ..
    } = &tab.route
    else {
        panic!("route must be the unavailable variant");
    };
    assert!(
        !has_cached_context,
        "no cached listing may be invented on a fresh unavailable route"
    );

    // The previous route is on the back stack: the transition is ordinary
    // navigation bookkeeping, not a silent substitution.
    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");
    let history = match handle_query(Some(&mut ws), &registry, &keymap, Query::TabHistory)
        .expect("tab history query")
    {
        QueryResult::TabHistory(history) => history,
        other => panic!("expected QueryResult::TabHistory, got {other:?}"),
    };
    assert_eq!(
        history.back,
        vec![PaneRoute::file("/")],
        "the tab's prior route must be recorded in history"
    );

    // The session snapshot keeps the destination intent (remote-recovery
    // delta: "Persisted state SHALL contain destination and basename intent").
    let snapshot = ws.session_snapshot();
    assert_eq!(
        snapshot.left.tabs[0].route.file_path(),
        Some(REMOTE_PATH),
        "the persisted route must keep the remote destination"
    );
}

#[test]
fn unavailable_tab_refuses_stale_file_actions_with_a_typed_error() {
    let mut ws = workspace();
    navigate_left_to_unavailable(&mut ws);

    for (id, args) in [
        ("file.copy", serde_json::Value::Null),
        ("file.move", serde_json::Value::Null),
        (
            "file.delete_permanent",
            serde_json::json!({"confirmed": true}),
        ),
        ("file.trash", serde_json::json!({"confirmed": true})),
        ("file.rename", serde_json::json!({"name": "renamed.txt"})),
        ("file.mkdir", serde_json::json!({"name": "made"})),
        ("file.create", serde_json::json!({"name": "made.txt"})),
        ("view.open", serde_json::Value::Null),
        ("file.edit", serde_json::Value::Null),
        ("file.open_system", serde_json::Value::Null),
        ("file.activate", serde_json::json!({})),
        ("file.copy_path", serde_json::json!({})),
    ] {
        assert_typed_unavailable(execute(&mut ws, id, args), id);
    }

    // The local decoy at the same VPath must be untouched proof-positive: a
    // refusal that had resolved the stale intent against the local listing
    // would name `decoy.txt` as a chosen target.
    assert!(
        execute(&mut ws, "file.copy", serde_json::Value::Null)
            .expect_err("refused")
            .target
            .as_deref()
            .is_some_and(|target| target == REMOTE_PATH),
        "the refusal must name the unavailable destination, never a resolved local file"
    );
}

#[test]
fn an_unavailable_other_pane_refuses_destination_resolution() {
    let mut ws = workspace();
    // Right pane goes unavailable; the LEFT pane stays a live local tab.
    handle_command(
        &mut ws,
        &build_registry().expect("registry"),
        Command::NavigateRoute {
            pane: PaneSide::Right,
            route: unavailable_route(),
        },
    )
    .expect("navigate right to unavailable");
    let listing = ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("left file tab")
        .session();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !listing.is_complete() && std::time::Instant::now() < deadline {
        std::thread::yield_now();
    }
    // Put a real cursor on the local file so the refusal can only come from
    // the destination side — a `NothingChosen` here would mean the fixture
    // stopped discriminating.
    execute(&mut ws, "cursor.to", serde_json::json!({"index": 0}))
        .expect("cursor lands on the local file");

    let err = execute(&mut ws, "file.copy", serde_json::Value::Null)
        .expect_err("copy into an unavailable destination must be refused");
    assert_eq!(
        err.kind,
        ApiErrorKind::UnavailableRoute {
            cause: UnavailableCause::UnreachableHost
        },
        "destination-side resolution must refuse with the typed unavailable error, got {err:?}"
    );
}

#[test]
fn listing_queries_on_an_unavailable_tab_refuse_or_report_absence() {
    let mut ws = workspace();
    navigate_left_to_unavailable(&mut ws);
    let tab_id = left_active_tab(&mut ws).tab;

    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");
    let mut query = |q: Query| handle_query(Some(&mut ws), &registry, &keymap, q);

    let err = query(Query::ListWindow {
        tab: tab_id,
        offset: 0,
        len: 16,
    })
    .expect_err("ListWindow must refuse an unavailable tab");
    assert_eq!(
        err.kind,
        ApiErrorKind::UnavailableRoute {
            cause: UnavailableCause::UnreachableHost
        },
        "ListWindow must not fabricate a window for an unavailable route, got {err:?}"
    );

    let err = query(Query::PaneChrome { tab: tab_id })
        .expect_err("PaneChrome must refuse an unavailable tab");
    assert!(
        matches!(err.kind, ApiErrorKind::UnavailableRoute { .. }),
        "got {err:?}"
    );

    let err = query(Query::SelectionSummary { tab: tab_id })
        .expect_err("SelectionSummary must refuse an unavailable tab");
    assert!(
        matches!(err.kind, ApiErrorKind::UnavailableRoute { .. }),
        "got {err:?}"
    );

    // CursorPath's contract collapses "no resolvable cursor" to None — the
    // one query where absence, not an error, is the honest answer.
    let result = query(Query::CursorPath).expect("CursorPath answers");
    assert_eq!(
        result,
        QueryResult::CursorPath(None),
        "an unavailable tab has no cursor path to report"
    );
}

#[test]
fn history_navigation_back_to_an_unavailable_route_keeps_the_intent() {
    let mut ws = workspace();
    navigate_left_to_unavailable(&mut ws);

    // Navigate away to a real local directory, then back through history.
    handle_command(
        &mut ws,
        &build_registry().expect("registry"),
        Command::Navigate {
            path: "/local".to_owned().into(),
        },
    )
    .expect("navigate away to a local directory");
    assert_eq!(
        left_active_tab(&mut ws).route.file_path(),
        Some("/local"),
        "fixture: the tab must actually be on the local directory now"
    );

    execute(&mut ws, "nav.history_back", serde_json::Value::Null)
        .expect("history back to the unavailable route must succeed");

    assert_eq!(
        left_active_tab(&mut ws).route,
        unavailable_route(),
        "returning through history must restore the unavailable destination intent, \
         not a local listing"
    );
}

#[test]
fn session_flush_and_restore_round_trip_an_unavailable_tab_without_inventing_rows() {
    let directory = tempfile::tempdir().expect("session store tempdir");
    let store = SessionStore::at(directory.path().join("session.toml"));

    {
        let mut ws = workspace();
        ws.set_session_store(SessionStore::at(directory.path().join("session.toml")));
        navigate_left_to_unavailable(&mut ws);
        ws.flush_session().expect("flush must write the session");
    }

    let mut restored = Workspace::open_from_session(
        {
            let provider = Arc::new(fixture_vfs()) as Arc<dyn VfsProvider + Send + Sync>;
            let mut mounts = MountTable::new();
            mounts.mount(VPath::root(), provider);
            mounts
        },
        store,
        VPath::root(),
    )
    .expect("restore must open");

    let tab = left_active_tab(&mut restored);
    assert_eq!(
        tab.route,
        unavailable_route(),
        "the restored tab must be the unavailable remote route, not the local decoy at the same VPath"
    );
    let quickthorn_api::PaneRoute::Unavailable {
        has_cached_context, ..
    } = &tab.route
    else {
        panic!("route must be the unavailable variant");
    };
    assert!(
        !has_cached_context,
        "a cold restart has no cached listing; none may be manufactured"
    );

    let registry = build_registry().expect("registry");
    let keymap = default_keymap().expect("keymap");
    let err = handle_query(
        Some(&mut restored),
        &registry,
        &keymap,
        Query::ListWindow {
            tab: tab.tab,
            offset: 0,
            len: 16,
        },
    )
    .expect_err("a restored unavailable tab has no listing to serve");
    assert!(
        matches!(err.kind, ApiErrorKind::UnavailableRoute { .. }),
        "restart with no cached listing must refuse instead of inventing cached files, got {err:?}"
    );
}

#[test]
fn restore_retains_basename_intent_without_resolving_it_against_a_local_listing() {
    let directory = tempfile::tempdir().expect("session store tempdir");
    let store = SessionStore::at(directory.path().join("session.toml"));
    store
        .save(&Session {
            active_side: PaneSide::Left,
            quick_view_enabled: false,
            left: PaneSession {
                active_tab: 0,
                tabs: vec![TabSession {
                    route: unavailable_route(),
                    cursor_name: Some("decoy.txt".to_owned()),
                    selected_names: vec!["decoy.txt".to_owned()],
                    ..TabSession::default()
                }],
            },
            right: PaneSession {
                active_tab: 0,
                tabs: vec![TabSession {
                    route: PaneRoute::file("/dest".to_owned()),
                    ..TabSession::default()
                }],
            },
        })
        .expect("save session fixture");

    let provider = Arc::new(fixture_vfs()) as Arc<dyn VfsProvider + Send + Sync>;
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), provider);
    let mut ws =
        Workspace::open_from_session(mounts, store, VPath::root()).expect("restore must open");

    // Destination and basename intent survive; the local decoy directory at
    // the same VPath is never presented as the tab's listing.
    assert_eq!(
        left_active_tab(&mut ws).route,
        unavailable_route(),
        "the restored tab must keep its remote identity"
    );
    let snapshot = ws.session_snapshot();
    let restored_tab = &snapshot.left.tabs[0];
    assert_eq!(
        restored_tab.cursor_name.as_deref(),
        Some("decoy.txt"),
        "the cursor basename intent must be retained"
    );
    assert_eq!(
        restored_tab.selected_names,
        vec!["decoy.txt".to_owned()],
        "the selection basename intent must be retained"
    );

    assert_typed_unavailable(
        execute(&mut ws, "file.copy", serde_json::Value::Null),
        "file.copy",
    );
}
