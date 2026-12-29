//! Task 2.2 (workspace-network-recovery): an Unavailable remote route
//! persists through the EXISTING v2 session schema — no new on-disk
//! version, no guessed endpoint mapping, never rows/EntryIds/secrets.
//!
//! Task 2.1 already taught `validate_route`/`capture_tab`/restore about
//! `PaneRoute::Unavailable` in general (its own suite round-trips the
//! resolved-identity shape end to end). This file's new coverage is the
//! shape task 2.1 never exercised: `remote: None` — "known remote,
//! unresolved endpoint" (design.md decision, workspace-session spec "A
//! legacy SFTP path whose endpoint cannot be recovered") — plus a guard
//! that a malformed remote identity is rejected rather than silently
//! dropped, through the SAME shared validation File already uses.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;

use quickthorn_api::{
    ApiErrorKind, Command, PaneRoute, PaneSide, RemoteRouteIdentity, UnavailableCause,
};
use quickthorn_core::{
    build_registry, handle_command, PaneSession, Session, SessionStore, TabSession, Workspace,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath, VfsProvider};

const REMOTE_PATH: &str = "/remote/sftp/unknown.test/22/bob/crew";

fn unresolved_route() -> PaneRoute {
    PaneRoute::Unavailable {
        path: REMOTE_PATH.to_owned().into(),
        // The defining shape under test: no typed identity at all — core
        // knows this destination is remote (the reserved namespace) but
        // does not know, and must never invent, which endpoint it is.
        remote: None,
        cause: UnavailableCause::UnresolvedEndpoint,
        has_cached_context: false,
    }
}

fn session_with(route: PaneRoute, cursor_name: Option<&str>, selected: &[&str]) -> Session {
    Session {
        active_side: PaneSide::Left,
        quick_view_enabled: false,
        left: PaneSession {
            active_tab: 0,
            tabs: vec![TabSession {
                route,
                cursor_name: cursor_name.map(str::to_owned),
                selected_names: selected.iter().map(|s| s.to_string()).collect(),
                ..TabSession::default()
            }],
        },
        right: PaneSession {
            active_tab: 0,
            tabs: vec![TabSession::default()],
        },
    }
}

#[test]
fn unresolved_endpoint_route_round_trips_through_the_v2_schema_without_guessing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = SessionStore::at(dir.path().join("session.toml"));
    let session = session_with(unresolved_route(), Some("plan.txt"), &["plan.txt"]);

    let encoded = store
        .encode_v2(&session)
        .expect("unresolved route must validate");
    assert!(
        encoded.contains("version = 2"),
        "no new on-disk version is required for an in-memory Unavailable state"
    );
    // Persisted content is destination + basename intent only: no `remote`
    // table at all for the unresolved case (nothing to serialize), and
    // definitely nothing that looks like a row, an EntryId or a credential.
    assert!(
        !encoded.contains("[left.tabs.route.remote]") && !encoded.contains("protocol"),
        "an unresolved route must not serialize a fabricated remote identity, got:\n{encoded}"
    );
    for forbidden in ["entry_id", "EntryId", "password", "secret", "credential"] {
        assert!(
            !encoded.to_lowercase().contains(&forbidden.to_lowercase()),
            "persisted session must never carry `{forbidden}`, got:\n{encoded}"
        );
    }

    store.save(&session).expect("save the unresolved route");
    let reloaded = store.load().expect("reload the unresolved route");
    assert_eq!(
        reloaded, session,
        "the unresolved route, its cursor and its selection must round-trip verbatim"
    );
    let quickthorn_api::PaneRoute::Unavailable { remote, cause, .. } = &reloaded.left.tabs[0].route
    else {
        panic!("route must still be the unavailable variant");
    };
    assert_eq!(
        *remote, None,
        "reloading must never synthesize a RemoteRouteIdentity core was never given"
    );
    assert_eq!(*cause, UnavailableCause::UnresolvedEndpoint);
}

#[test]
fn unavailable_route_with_a_malformed_remote_identity_is_rejected_not_silently_dropped() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = SessionStore::at(dir.path().join("session.toml"));
    let malformed = PaneRoute::Unavailable {
        path: REMOTE_PATH.to_owned().into(),
        remote: Some(RemoteRouteIdentity::Sftp {
            host: "host.test".to_owned(),
            port: 22,
            username: "alice".to_owned(),
            root: "/".to_owned(),
            // Path traversal in the relative path: the exact shape
            // `validate_route`'s `relative_valid` refuses for a File route
            // — the Unavailable arm shares that same check.
            relative_path: "../escape".to_owned(),
        }),
        cause: UnavailableCause::UnreachableHost,
        has_cached_context: false,
    };
    let session = session_with(malformed, None, &[]);
    let err = store
        .encode_v2(&session)
        .expect_err("a malformed remote identity must be refused, not silently accepted");
    assert!(
        matches!(err, quickthorn_core::SessionError::Syntax { .. }),
        "got {err:?}"
    );
}

fn fixture_vfs() -> FakeVfs {
    FakeVfs::builder()
        .dir("/")
        .dir("/dest")
        .dir(REMOTE_PATH)
        .file(&format!("{REMOTE_PATH}/decoy.txt"), 4)
        .build()
}

#[test]
fn restoring_an_unresolved_unavailable_tab_keeps_the_unresolved_cause_and_refuses_file_actions() {
    let session_dir = tempfile::tempdir().expect("session tempdir");
    let store = SessionStore::at(session_dir.path().join("session.toml"));
    store
        .save(&session_with(
            unresolved_route(),
            Some("decoy.txt"),
            &["decoy.txt"],
        ))
        .expect("save fixture session");

    let provider = Arc::new(fixture_vfs()) as Arc<dyn VfsProvider + Send + Sync>;
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), provider);
    let mut ws =
        Workspace::open_from_session(mounts, store, VPath::root()).expect("restore must open");

    let registry = build_registry().expect("registry");
    let err = handle_command(
        &mut ws,
        &registry,
        Command::Execute {
            binding_chord: None,
            id: "file.copy".to_owned(),
            args: serde_json::Value::Null,
        },
    )
    .expect_err("file.copy against an unresolved-endpoint route must be refused");
    assert_eq!(
        err.kind,
        ApiErrorKind::UnavailableRoute {
            cause: UnavailableCause::UnresolvedEndpoint
        },
        "the refusal must carry the UNRESOLVED cause specifically, not a guessed one, got {err:?}"
    );

    let snapshot = ws.session_snapshot();
    let restored_route = &snapshot.left.tabs[0].route;
    assert_eq!(
        restored_route.file_path(),
        Some(REMOTE_PATH),
        "destination intent survives even with no resolvable endpoint"
    );
    let quickthorn_api::PaneRoute::Unavailable { remote, .. } = restored_route else {
        panic!("restored route must still be Unavailable");
    };
    assert_eq!(
        *remote, None,
        "restore must not guess an endpoint the saved route never had"
    );
}
