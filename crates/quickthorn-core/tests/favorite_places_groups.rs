//! favorite-places task 3.2: Open group as tabs through the shared dispatch
//! (`hotlist.open_group` answers `QueryResult::GroupOpen`).
//!
//! Groups and records are written through a real `FavoriteStore` file and the
//! workspace cache is refreshed from it. Assertions read tab strips, the active
//! tab, focus, listings, connection attempts and the Undo-open receipt.
#![allow(clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    ApiErrorKind, Command, FavoriteGroup, FavoriteMutation, FavoritePlace, FavoritePlaceTarget,
    FavoriteRecord, FavoriteTarget, FolderWorkStatus, GroupOpenResult, PaneSide, PlaceOpenOutcome,
    PlaceSkipReason, QueryResult, TabId, PLACE_GROUP_TAB_LIMIT,
};
use quickthorn_core::{
    build_registry, favorite_local_target, handle_command, ConnectionKind, ConnectionStore,
    FavoriteStore, SavedConnection, Workspace,
};
use quickthorn_platform::credentials::{
    sftp_account, CredentialStore, FakeCredentialStore, SFTP_SERVICE,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_PASS, FIXTURE_USER};
use quickthorn_vfs::{MountTable, ProviderKind, VPath};
use serde_json::{json, Value};

const WAIT: Duration = Duration::from_secs(30);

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

/// `/left` and `/right` plus one directory per name, each with a file named
/// after its directory so listings are distinguishable.
fn fixture(dirs: &[String]) -> Fixture {
    let mut builder = FakeVfs::builder()
        .dir("/left")
        .file("/left/l.txt", 1)
        .dir("/right")
        .file("/right/r.txt", 1);
    for dir in dirs {
        builder = builder
            .dir(dir)
            .file(&format!("{dir}/{}.txt", dir.trim_start_matches('/')), 1);
    }
    let vfs = Arc::new(builder.build().with_kind(ProviderKind::Local));
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), vfs);
    let dir = tempfile::tempdir().expect("tempdir");
    let store = FavoriteStore::at(dir.path().join("hotlist.toml"));
    let mut ws = Workspace::new(mounts, path("/left"), path("/right")).expect("workspace");
    ws.attach_hotlist_store(store.clone()).expect("store");
    Fixture { ws, store, dir }
}

fn mutate(fx: &Fixture, mutation: FavoriteMutation) -> quickthorn_api::FavoriteMutationResult {
    let current = fx.store.load().expect("load");
    fx.store
        .mutate(Some(&current.revision()), mutation)
        .expect("stored")
        .1
}

fn add_group(fx: &Fixture, name: &str) -> String {
    mutate(
        fx,
        FavoriteMutation::SaveGroup {
            group: FavoriteGroup {
                id: String::new(),
                name: name.into(),
            },
        },
    );
    fx.store
        .load()
        .expect("load")
        .groups()
        .iter()
        .find(|group| group.name == name)
        .expect("group")
        .id
        .clone()
}

fn add_folder(fx: &Fixture, group: Option<&str>, name: &str, target: FavoriteTarget) -> String {
    mutate(
        fx,
        FavoriteMutation::Add {
            record: FavoriteRecord {
                group_id: group.map(Into::into),
                ..FavoriteRecord::folder("", name, target)
            },
        },
    )
    .record_id
    .expect("id")
}

fn add_pair(fx: &Fixture, group: &str, name: &str) -> String {
    let side = |target| FavoritePlaceTarget { target, view: None };
    mutate(
        fx,
        FavoriteMutation::Add {
            record: FavoriteRecord {
                id: String::new(),
                name: name.into(),
                place: FavoritePlace::Pair {
                    left: side(local("/left")),
                    right: side(local("/right")),
                },
                group_id: Some(group.into()),
                alias: None,
                quick_key: None,
            },
        },
    )
    .record_id
    .expect("id")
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

fn refresh(fx: &mut Fixture) {
    execute(&mut fx.ws, "hotlist.refresh", Value::Null).expect("refresh");
}

fn open_group(
    ws: &mut Workspace,
    args: Value,
) -> Result<GroupOpenResult, quickthorn_api::ApiError> {
    match execute(ws, "hotlist.open_group", args)? {
        Some(QueryResult::GroupOpen(result)) => Ok(result),
        other => panic!("expected a group result, got {other:?}"),
    }
}

fn tabs(ws: &Workspace, side: PaneSide) -> Vec<(TabId, VPath)> {
    ws.column(side)
        .tabs()
        .iter()
        .map(|tab| (tab.id(), tab.file().expect("file").path().clone()))
        .collect()
}

fn active(ws: &Workspace, side: PaneSide) -> TabId {
    ws.column(side).active().id()
}

fn opened(outcome: &PlaceOpenOutcome) -> TabId {
    match outcome {
        PlaceOpenOutcome::Opened { tab } => *tab,
        other => panic!("expected opened, got {other:?}"),
    }
}

fn dirs(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

#[test]
fn group_opens_folders_in_saved_order_skips_pairs_and_activates_the_first() {
    // Saved order is deliberately not alphabetical.
    let members = dirs(&["/zeta", "/alpha", "/mid"]);
    let mut fx = fixture(&[members.clone(), dirs(&["/outside"])].concat());
    let group = add_group(&fx, "Work");
    let mut ids = Vec::new();
    for (n, dir) in members.iter().enumerate() {
        ids.push(add_folder(
            &fx,
            Some(&group),
            &format!("member {n}"),
            local(dir),
        ));
        if n == 0 {
            // A pair between the folders: skipped, never opened as a tab.
            add_pair(&fx, &group, "both panes");
        }
    }
    add_folder(&fx, None, "not in group", local("/outside"));
    refresh(&mut fx);
    let left_before = tabs(&fx.ws, PaneSide::Left);
    let right_before = (
        tabs(&fx.ws, PaneSide::Right),
        active(&fx.ws, PaneSide::Right),
    );
    let pair_ids: Vec<String> = fx
        .ws
        .hotlist()
        .entries()
        .iter()
        .filter(|record| record.kind() == quickthorn_api::FavoriteRecordKind::Pair)
        .map(|record| record.id.clone())
        .collect();

    let result = open_group(&mut fx.ws, json!({"group_id": group})).expect("opens");
    assert_eq!(result.group_id, group);
    assert_eq!(result.pane, PaneSide::Left);
    assert_eq!(result.eligible, members.len() as u64);
    assert_eq!(result.not_attempted, 0);
    assert_eq!(result.skipped_pair_ids, pair_ids);
    assert_eq!(result.skipped_pairs, pair_ids.len() as u64);
    assert!(result.undo_available);
    assert_eq!(
        result
            .entries
            .iter()
            .map(|e| e.id.clone())
            .collect::<Vec<_>>(),
        ids
    );
    let created: Vec<TabId> = result.entries.iter().map(|e| opened(&e.outcome)).collect();

    let now = tabs(&fx.ws, PaneSide::Left);
    assert_eq!(
        &now[..left_before.len()],
        &left_before[..],
        "prior tabs kept"
    );
    assert_eq!(
        now[left_before.len()..].to_vec(),
        created
            .iter()
            .zip(&members)
            .map(|(tab, dir)| (*tab, path(dir)))
            .collect::<Vec<_>>(),
        "appended in saved order"
    );
    assert_eq!(
        active(&fx.ws, PaneSide::Left),
        created[0],
        "first entry active"
    );
    assert_eq!(fx.ws.active_side(), PaneSide::Left);
    assert_eq!(
        (
            tabs(&fx.ws, PaneSide::Right),
            active(&fx.ws, PaneSide::Right)
        ),
        right_before,
        "the other pane is unchanged"
    );

    let receipt = fx.ws.place_open_receipt().expect("receipt");
    assert_eq!(receipt.invoking, PaneSide::Left);
    assert_eq!(
        receipt.previous_active,
        vec![
            (PaneSide::Left, left_before[0].0),
            (PaneSide::Right, right_before.1),
        ]
    );
    assert_eq!(
        receipt
            .created
            .iter()
            .map(|(pane, tab, _)| (*pane, *tab))
            .collect::<Vec<_>>(),
        created
            .iter()
            .map(|tab| (PaneSide::Left, *tab))
            .collect::<Vec<_>>()
    );
}

#[test]
fn group_reuses_a_tab_already_at_an_entry_in_the_invoking_pane() {
    let members = dirs(&["/one", "/two", "/three"]);
    let mut fx = fixture(&members);
    let group = add_group(&fx, "Work");
    let ids: Vec<String> = members
        .iter()
        .map(|dir| add_folder(&fx, Some(&group), dir, local(dir)))
        .collect();
    refresh(&mut fx);
    // The right pane, which invokes, already shows the second entry in a tab;
    // the left pane showing the third entry does not count.
    fx.ws.new_tab(PaneSide::Right).expect("tab");
    fx.ws
        .navigate(PaneSide::Right, path(&members[1]))
        .expect("navigate");
    let existing = active(&fx.ws, PaneSide::Right);
    fx.ws.set_active_tab(PaneSide::Right, 0).expect("first tab");
    fx.ws
        .navigate(PaneSide::Left, path(&members[2]))
        .expect("navigate left");
    fx.ws.set_active_side(PaneSide::Right);
    let before = tabs(&fx.ws, PaneSide::Right);
    let left_before = tabs(&fx.ws, PaneSide::Left);

    let result = open_group(&mut fx.ws, json!({"group_id": group})).expect("opens");
    assert_eq!(result.pane, PaneSide::Right);
    assert_eq!(result.entries[1].id, ids[1]);
    assert_eq!(
        result.entries[1].outcome,
        PlaceOpenOutcome::Reused { tab: existing }
    );
    let first = opened(&result.entries[0].outcome);
    let third = opened(&result.entries[2].outcome);
    let now = tabs(&fx.ws, PaneSide::Right);
    assert_eq!(
        now.len(),
        before.len() + 2,
        "only the other two create tabs"
    );
    assert_eq!(
        now[before.len()..].to_vec(),
        vec![(first, path(&members[0])), (third, path(&members[2]))]
    );
    assert_eq!(active(&fx.ws, PaneSide::Right), first);
    assert_eq!(tabs(&fx.ws, PaneSide::Left), left_before);

    // Opening again reuses every entry and adds nothing.
    let again = open_group(&mut fx.ws, json!({"group_id": group})).expect("again");
    assert!(again
        .entries
        .iter()
        .all(|entry| matches!(entry.outcome, PlaceOpenOutcome::Reused { .. })));
    assert_eq!(tabs(&fx.ws, PaneSide::Right), now);
    assert!(fx
        .ws
        .place_open_receipt()
        .expect("receipt")
        .created
        .is_empty());
}

#[test]
fn oversized_group_is_refused_then_truncated_to_the_limit_with_a_remainder() {
    let limit = PLACE_GROUP_TAB_LIMIT as usize;
    let members: Vec<String> = (0..limit + 4).map(|n| format!("/m{n:02}")).collect();
    let mut fx = fixture(&members);
    let group = add_group(&fx, "Big");
    let ids: Vec<String> = members
        .iter()
        .map(|dir| add_folder(&fx, Some(&group), dir, local(dir)))
        .collect();
    refresh(&mut fx);
    let before = tabs(&fx.ws, PaneSide::Left);

    let error = open_group(
        &mut fx.ws,
        json!({"group_id": group, "accept_truncation": false}),
    )
    .expect_err("over the limit");
    assert_eq!(
        error.kind,
        ApiErrorKind::GroupExceedsTabLimit {
            eligible: members.len() as u64,
            limit: PLACE_GROUP_TAB_LIMIT,
        },
        "{error:?}"
    );
    assert_eq!(error.target.as_deref(), Some(group.as_str()));
    assert_eq!(tabs(&fx.ws, PaneSide::Left), before, "nothing changed");
    assert!(fx.ws.place_open_receipt().is_none());

    let result = open_group(
        &mut fx.ws,
        json!({"group_id": group, "accept_truncation": true}),
    )
    .expect("truncated");
    assert_eq!(result.eligible, members.len() as u64);
    assert_eq!(result.entries.len(), limit);
    assert_eq!(result.not_attempted, (members.len() - limit) as u64);
    assert_eq!(
        result
            .entries
            .iter()
            .map(|e| e.id.clone())
            .collect::<Vec<_>>(),
        ids[..limit].to_vec()
    );
    let now = tabs(&fx.ws, PaneSide::Left);
    assert_eq!(
        now[before.len()..]
            .iter()
            .map(|(_, path)| path.clone())
            .collect::<Vec<_>>(),
        members[..limit]
            .iter()
            .map(|dir| path(dir))
            .collect::<Vec<_>>()
    );
}

#[test]
fn failing_and_unrepairable_entries_are_skipped_without_empty_tabs() {
    let mut fx = fixture(&dirs(&["/a", "/c"]));
    let connections = ConnectionStore::at(fx.dir.path().join("connections.toml"));
    let forgotten = connections
        .create(SavedConnection {
            id: String::new(),
            nickname: "Gone".into(),
            kind: ConnectionKind::Sftp,
            host: "127.0.0.1".into(),
            port: 1,
            username: "nobody".into(),
            remote_root: None,
            share: None,
            auto_reconnect: false,
            auth: Default::default(),
        })
        .expect("save")
        .id;
    fx.ws.set_connection_store(connections.clone());
    let group = add_group(&fx, "Mixed");
    let a = add_folder(&fx, Some(&group), "a", local("/a"));
    let missing = add_folder(&fx, Some(&group), "missing", local("/b-gone"));
    let repair = add_folder(
        &fx,
        Some(&group),
        "forgotten",
        FavoriteTarget::SavedConnection {
            connection_id: forgotten.clone(),
            relative_path: "deep".into(),
        },
    );
    let c = add_folder(&fx, Some(&group), "c", local("/c"));
    connections.forget(&forgotten).expect("forget");
    fx.ws.set_connection_store(connections);
    refresh(&mut fx);
    let before = tabs(&fx.ws, PaneSide::Left);
    let attempts = fx.ws.connection_attempts().generation();

    let result = open_group(&mut fx.ws, json!({"group_id": group})).expect("others open");
    let ids: Vec<&str> = result.entries.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(
        ids,
        [a.as_str(), missing.as_str(), repair.as_str(), c.as_str()]
    );
    let first = opened(&result.entries[0].outcome);
    assert!(
        matches!(
            &result.entries[1].outcome,
            PlaceOpenOutcome::Failed { tab: None, .. }
        ),
        "{:?}",
        result.entries[1]
    );
    assert!(
        matches!(
            &result.entries[2].outcome,
            PlaceOpenOutcome::Skipped {
                reason: PlaceSkipReason::NeedsRepair { .. }
            }
        ),
        "{:?}",
        result.entries[2]
    );
    let last = opened(&result.entries[3].outcome);
    assert_eq!(
        tabs(&fx.ws, PaneSide::Left)[before.len()..].to_vec(),
        vec![(first, path("/a")), (last, path("/c"))],
        "no tab for the failing entries"
    );
    assert_eq!(active(&fx.ws, PaneSide::Left), first);
    assert_eq!(fx.ws.connection_attempts().generation(), attempts);
}

#[test]
fn empty_and_pair_only_groups_and_groups_where_nothing_opens_change_nothing() {
    let mut fx = fixture(&[]);
    let empty = add_group(&fx, "Empty");
    let pairs = add_group(&fx, "Pairs");
    add_pair(&fx, &pairs, "pair");
    let broken = add_group(&fx, "Broken");
    add_folder(&fx, Some(&broken), "gone", local("/gone"));
    refresh(&mut fx);
    let state = |ws: &Workspace| {
        (
            tabs(ws, PaneSide::Left),
            tabs(ws, PaneSide::Right),
            active(ws, PaneSide::Left),
            ws.active_side(),
        )
    };
    let before = state(&fx.ws);

    for group in [&empty, &pairs] {
        let error = open_group(&mut fx.ws, json!({"group_id": group})).expect_err("empty");
        assert_eq!(error.kind, ApiErrorKind::GroupEmpty, "{error:?}");
        assert_eq!(error.target.as_deref(), Some(group.as_str()));
    }
    // Every entry missing: a typed error carrying each entry's cause.
    let error = open_group(&mut fx.ws, json!({"group_id": broken})).expect_err("nothing opens");
    let ApiErrorKind::GroupNothingOpened(detail) = &error.kind else {
        panic!("expected GroupNothingOpened, got {error:?}");
    };
    assert_eq!(error.target.as_deref(), Some(broken.as_str()));
    assert_eq!(detail.eligible, 1);
    assert_eq!(detail.not_attempted, 0);
    assert_eq!(detail.skipped_pairs, 0);
    assert_eq!(detail.entries.len(), 1);
    assert!(
        matches!(
            &detail.entries[0].outcome,
            PlaceOpenOutcome::Failed { tab: None, .. }
        ),
        "{detail:?}"
    );
    assert!(fx.ws.place_open_receipt().is_none());
    let error = open_group(&mut fx.ws, json!({"group_id": "no-such-group"})).expect_err("unknown");
    assert_eq!(error.kind, ApiErrorKind::FavoriteNotFound, "{error:?}");
    assert_eq!(state(&fx.ws), before);
}

/// A fixture SFTP server with `count` start folders `/base/d<n>`, each holding
/// `inner/marker-<n>`, and a credential and trust options for it.
fn sftp(fx: &mut Fixture, server: &FixtureServer) {
    let credentials = Arc::new(FakeCredentialStore::new());
    credentials
        .set(
            SFTP_SERVICE,
            &sftp_account(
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
}

fn saved(server: &FixtureServer, nickname: &str, root: &str) -> SavedConnection {
    SavedConnection {
        id: String::new(),
        nickname: nickname.into(),
        kind: ConnectionKind::Sftp,
        host: server.addr().ip().to_string(),
        port: server.addr().port(),
        username: FIXTURE_USER.into(),
        remote_root: Some(root.into()),
        share: None,
        auto_reconnect: false,
        auth: Default::default(),
    }
}

/// Poll every pending entry until none is pending; returns the final receipts.
fn settle(ws: &mut Workspace, result: &GroupOpenResult) -> Vec<quickthorn_api::FolderOpenResult> {
    let intents: Vec<String> = result
        .entries
        .iter()
        .map(|entry| match &entry.outcome {
            PlaceOpenOutcome::PendingConnection { intent, .. } => intent.clone(),
            other => panic!("expected pending, got {other:?}"),
        })
        .collect();
    let deadline = Instant::now() + WAIT;
    loop {
        let receipts: Vec<_> = intents
            .iter()
            .map(|intent| ws.folder_open_result(intent).expect("receipt"))
            .collect();
        if receipts
            .iter()
            .all(|receipt| receipt.status != FolderWorkStatus::Pending)
        {
            return receipts;
        }
        assert!(Instant::now() < deadline, "never settled: {receipts:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn listing(ws: &Workspace, tab: TabId) -> Vec<String> {
    let tab = ws
        .column(PaneSide::Left)
        .tabs()
        .iter()
        .find(|candidate| candidate.id() == tab)
        .expect("tab in the invoking pane");
    let session = tab.file().expect("file").session();
    let deadline = Instant::now() + WAIT;
    while !session.is_complete() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    tab.file()
        .expect("file")
        .query_window(0, 10)
        .rows
        .into_iter()
        .map(|row| row.name)
        .collect()
}

/// Distinct coordinator transports: coalesced subscribers share their
/// leader's generation, so this counts leaders, not begin calls.
fn transports(attempts: &[quickthorn_core::TerminalConnectionAttempt]) -> usize {
    attempts
        .iter()
        .map(|attempt| attempt.generation)
        .collect::<std::collections::BTreeSet<_>>()
        .len()
}

#[test]
fn remote_entries_of_one_saved_connection_start_one_attempt_and_reach_their_folders() {
    let server = FixtureServer::start(&[(
        "base",
        FixtureNode::Dir(&[
            (
                "one",
                FixtureNode::Dir(&[("marker-one", FixtureNode::File(b"1"))]),
            ),
            (
                "two",
                FixtureNode::Dir(&[("marker-two", FixtureNode::File(b"2"))]),
            ),
            (
                "three",
                FixtureNode::Dir(&[("marker-three", FixtureNode::File(b"3"))]),
            ),
        ]),
    )]);
    let mut fx = fixture(&[]);
    sftp(&mut fx, &server);
    let connections = ConnectionStore::at(fx.dir.path().join("connections.toml"));
    let connection = connections
        .create(saved(&server, "Vault", "/base"))
        .expect("save")
        .id;
    fx.ws.set_connection_store(connections);
    let group = add_group(&fx, "Remote");
    let folders = ["one", "two", "three"];
    for folder in folders {
        add_folder(
            &fx,
            Some(&group),
            folder,
            FavoriteTarget::SavedConnection {
                connection_id: connection.clone(),
                relative_path: folder.into(),
            },
        );
    }
    refresh(&mut fx);
    let before = tabs(&fx.ws, PaneSide::Left);

    let result = open_group(&mut fx.ws, json!({"group_id": group})).expect("accepted");
    let receipts = settle(&mut fx.ws, &result);
    let opened_tabs: Vec<TabId> = receipts
        .iter()
        .map(|receipt| {
            assert_eq!(receipt.status, FolderWorkStatus::Opened, "{receipt:?}");
            receipt.tab.expect("tab")
        })
        .collect();
    for (tab, folder) in opened_tabs.iter().zip(folders) {
        assert_eq!(
            listing(&fx.ws, *tab),
            ["..".to_owned(), format!("marker-{folder}")]
        );
    }
    assert_eq!(
        tabs(&fx.ws, PaneSide::Left).len(),
        before.len() + folders.len()
    );
    assert_eq!(
        active(&fx.ws, PaneSide::Left),
        opened_tabs[0],
        "the first entry is active; later arrivals stay in the background"
    );
    assert_eq!(fx.ws.active_side(), PaneSide::Left);
    // One saved connection, one coordinator attempt (and so one transport
    // generation) for the whole activation; later entries wait for it rather
    // than joining as extra attempts.
    let attempts = fx.ws.connection_attempts().terminal();
    assert_eq!(attempts.len(), 1, "{attempts:?}");
    assert_eq!(transports(&attempts), 1);
    assert_eq!(fx.ws.connection_attempts().pending_count(), 0);
    assert_eq!(
        fx.ws.place_open_receipt().expect("receipt").pending.len(),
        folders.len()
    );
}

#[test]
fn remote_starts_beyond_the_folder_permit_limit_are_queued_not_refused() {
    // Ten distinct saved connections (distinct start folders), more than the
    // eight folder-work permits.
    let names: Vec<String> = (0..10).map(|n| format!("d{n}")).collect();
    let nodes: Vec<(&'static str, FixtureNode)> = names
        .iter()
        .map(|name| {
            let marker: &'static str = Box::leak(format!("marker-{name}").into_boxed_str());
            let entries: &'static [(&'static str, FixtureNode)] =
                Box::leak(vec![(marker, FixtureNode::File(b"x"))].into_boxed_slice());
            let inner: &'static [(&'static str, FixtureNode)] =
                Box::leak(vec![("inner", FixtureNode::Dir(entries))].into_boxed_slice());
            let name: &'static str = Box::leak(name.clone().into_boxed_str());
            (name, FixtureNode::Dir(inner))
        })
        .collect();
    let nodes: &'static [(&'static str, FixtureNode)] = Box::leak(nodes.into_boxed_slice());
    let server = FixtureServer::start(&[("base", FixtureNode::Dir(nodes))]);
    let mut fx = fixture(&[]);
    sftp(&mut fx, &server);
    let connections = ConnectionStore::at(fx.dir.path().join("connections.toml"));
    let group = add_group(&fx, "Many");
    for name in &names {
        let id = connections
            .create(saved(&server, name, &format!("/base/{name}")))
            .expect("save")
            .id;
        add_folder(
            &fx,
            Some(&group),
            name,
            FavoriteTarget::SavedConnection {
                connection_id: id,
                relative_path: "inner".into(),
            },
        );
    }
    fx.ws.set_connection_store(connections);
    refresh(&mut fx);

    let result = open_group(&mut fx.ws, json!({"group_id": group})).expect("accepted");
    assert_eq!(result.entries.len(), names.len());
    let started = result
        .entries
        .iter()
        .filter(|entry| {
            matches!(
                entry.outcome,
                PlaceOpenOutcome::PendingConnection {
                    connection_attempt: Some(_),
                    ..
                }
            )
        })
        .count();
    assert!(started < names.len(), "some starts wait for a permit");
    let receipts = settle(&mut fx.ws, &result);
    for (receipt, name) in receipts.iter().zip(&names) {
        assert_eq!(receipt.status, FolderWorkStatus::Opened, "{receipt:?}");
        assert_eq!(
            listing(&fx.ws, receipt.tab.expect("tab")),
            ["..".to_owned(), format!("marker-{name}")]
        );
    }
    assert_eq!(fx.ws.column(PaneSide::Left).tabs().len(), 1 + names.len());
    let attempts = fx.ws.connection_attempts().terminal();
    assert_eq!(
        attempts.len(),
        names.len(),
        "one attempt per saved connection"
    );
    assert_eq!(transports(&attempts), names.len());
}

/// A saved SFTP connection at `port`, with `/base` as its start folder.
fn saved_at(port: u16, nickname: &str) -> SavedConnection {
    SavedConnection {
        id: String::new(),
        nickname: nickname.into(),
        kind: ConnectionKind::Sftp,
        host: "127.0.0.1".into(),
        port,
        username: FIXTURE_USER.into(),
        remote_root: Some("/base".into()),
        share: None,
        auto_reconnect: false,
        auth: Default::default(),
    }
}

fn route_of(ws: &Workspace, tab: TabId) -> quickthorn_api::PaneRoute {
    ws.column(PaneSide::Left)
        .tabs()
        .iter()
        .find(|candidate| candidate.id() == tab)
        .map(|candidate| candidate.route())
        .expect("tab in the invoking pane")
}

#[test]
fn mixed_local_and_remote_entries_keep_saved_tab_order_regardless_of_arrival() {
    let server = FixtureServer::start(&[(
        "base",
        FixtureNode::Dir(&[
            (
                "r1",
                FixtureNode::Dir(&[("marker-r1", FixtureNode::File(b"1"))]),
            ),
            (
                "r2",
                FixtureNode::Dir(&[("marker-r2", FixtureNode::File(b"2"))]),
            ),
        ]),
    )]);
    let mut fx = fixture(&dirs(&["/a", "/b"]));
    sftp(&mut fx, &server);
    let connections = ConnectionStore::at(fx.dir.path().join("connections.toml"));
    let connection = connections
        .create(saved(&server, "Vault", "/base"))
        .expect("save")
        .id;
    fx.ws.set_connection_store(connections);
    let group = add_group(&fx, "Mixed");
    let remote = |relative: &str| FavoriteTarget::SavedConnection {
        connection_id: connection.clone(),
        relative_path: relative.into(),
    };
    // Saved order interleaves remote and local entries; the remote ones are
    // the slow ones, so arrival order differs from saved order.
    let ids = [
        add_folder(&fx, Some(&group), "r1", remote("r1")),
        add_folder(&fx, Some(&group), "a", local("/a")),
        add_folder(&fx, Some(&group), "r2", remote("r2")),
        add_folder(&fx, Some(&group), "b", local("/b")),
    ];
    refresh(&mut fx);
    let before = tabs(&fx.ws, PaneSide::Left).len();

    let result = open_group(&mut fx.ws, json!({"group_id": group})).expect("opens");
    assert_eq!(
        result
            .entries
            .iter()
            .map(|e| e.id.clone())
            .collect::<Vec<_>>(),
        ids
    );
    let tab_of = |outcome: &PlaceOpenOutcome| match outcome {
        PlaceOpenOutcome::Opened { tab } => *tab,
        PlaceOpenOutcome::PendingConnection { tab: Some(tab), .. } => *tab,
        other => panic!("expected a tab, got {other:?}"),
    };
    let order: Vec<TabId> = result.entries.iter().map(|e| tab_of(&e.outcome)).collect();
    let strip = |ws: &Workspace| -> Vec<TabId> {
        ws.column(PaneSide::Left).tabs()[before..]
            .iter()
            .map(|tab| tab.id())
            .collect()
    };
    assert_eq!(strip(&fx.ws), order, "tabs appended in saved order at once");
    assert_eq!(
        active(&fx.ws, PaneSide::Left),
        order[0],
        "the first entry is shown"
    );

    let intents: Vec<String> = result
        .entries
        .iter()
        .filter_map(|entry| match &entry.outcome {
            PlaceOpenOutcome::PendingConnection { intent, .. } => Some(intent.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(intents.len(), 2);
    let deadline = Instant::now() + WAIT;
    for intent in &intents {
        loop {
            let receipt = fx.ws.folder_open_result(intent).expect("receipt");
            if receipt.status != FolderWorkStatus::Pending {
                assert_eq!(receipt.status, FolderWorkStatus::Opened, "{receipt:?}");
                break;
            }
            assert!(Instant::now() < deadline, "never settled");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    assert_eq!(
        strip(&fx.ws),
        order,
        "arrival installs in place, never reorders"
    );
    assert_eq!(active(&fx.ws, PaneSide::Left), order[0]);
    assert_eq!(listing(&fx.ws, order[0]), ["..", "marker-r1"]);
    assert_eq!(listing(&fx.ws, order[1]), ["..", "a.txt"]);
    assert_eq!(listing(&fx.ws, order[2]), ["..", "marker-r2"]);
    assert_eq!(listing(&fx.ws, order[3]), ["..", "b.txt"]);
    assert_eq!(fx.ws.connection_attempts().terminal().len(), 1);
}

#[test]
fn remote_entries_of_one_disconnected_connection_make_one_attempt_and_keep_recovery_tabs() {
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.local_addr().expect("addr").port()
    };
    let mut fx = fixture(&[]);
    let connections = ConnectionStore::at(fx.dir.path().join("connections.toml"));
    let saved = connections.create(saved_at(port, "Down")).expect("save");
    fx.ws.set_connection_store(connections);
    let group = add_group(&fx, "Remote");
    let folders = ["one", "two", "three"];
    for folder in folders {
        add_folder(
            &fx,
            Some(&group),
            folder,
            FavoriteTarget::SavedConnection {
                connection_id: saved.id.clone(),
                relative_path: folder.into(),
            },
        );
    }
    refresh(&mut fx);
    let before = tabs(&fx.ws, PaneSide::Left).len();
    let root = VPath::from_os_path(
        &quickthorn_core::Location::sftp(&saved.username, &saved.host, saved.port, "/base").root,
    )
    .expect("mount root");

    let result = open_group(&mut fx.ws, json!({"group_id": group})).expect("accepted");
    let receipts = settle(&mut fx.ws, &result);
    let strip: Vec<TabId> = fx.ws.column(PaneSide::Left).tabs()[before..]
        .iter()
        .map(|tab| tab.id())
        .collect();
    assert_eq!(
        strip.len(),
        folders.len(),
        "one tab per entry, in saved order"
    );
    for ((receipt, tab), folder) in receipts.iter().zip(&strip).zip(folders) {
        assert_eq!(receipt.status, FolderWorkStatus::Failed, "{receipt:?}");
        assert_eq!(receipt.tab, Some(*tab), "the failure names the entry's tab");
        let mut deep = root.clone();
        deep.push(quickthorn_vfs::VfsName::from(folder));
        let route = route_of(&fx.ws, *tab);
        assert!(
            matches!(&route, quickthorn_api::PaneRoute::Unavailable { path, remote: Some(_), .. }
                if path.as_str() == deep.display()),
            "{route:?}"
        );
    }
    let attempts = fx.ws.connection_attempts().terminal();
    assert_eq!(attempts.len(), 1, "{attempts:?}");
    assert_eq!(transports(&attempts), 1);
}
