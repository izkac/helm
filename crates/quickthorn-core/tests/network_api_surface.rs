//! workspace-network-browser task 4.1: the catalogue/discovery surface as the
//! shared API sees it — every fact is asked for through `handle_query` /
//! `handle_command`, never by calling a `Workspace` method directly.
//!
//! Expected values are derived from the fixture built here, never transcribed.
#![allow(clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    ApiErrorKind, CatalogueQuery, CatalogueResult, Command, NetworkRouteView, PaneSide, Query,
    QueryResult, TabId, CATALOGUE_DEFAULT_LEN, CATALOGUE_MAX_LEN,
};
use quickthorn_core::{
    build_registry, default_keymap, ConnectionKind, ConnectionStore, Keymap, Registry,
    SavedConnection, Workspace,
};
use quickthorn_platform::discovery::{DiscoveredService, FakeDiscovery, SERVICE_TYPE_SMB};
use quickthorn_platform::drives::{
    DriveAccess, DriveCache, DriveEntry, DriveProbe, DriveSnapshot, SmbIdentity, VolumeKind,
};
use quickthorn_testkit::{FakeVfs, TestClock};
use quickthorn_vfs::{MountTable, VPath};
use serde_json::json;

/// Two subscribers, so "one view stops" can be told from "discovery stopped".
const ALICE: u64 = 11;
const BOB: u64 = 12;

struct FixedDrives(DriveSnapshot);
impl DriveProbe for FixedDrives {
    fn probe(&self) -> DriveSnapshot {
        self.0.clone()
    }
}

fn mount(root: &str, label: &str, host: &str, share: &str) -> DriveEntry {
    DriveEntry {
        root: PathBuf::from(root),
        label: label.to_owned(),
        kind: VolumeKind::Network,
        media: quickthorn_platform::drives::MediaKind::Unknown,
        access: DriveAccess::Reachable,
        total_bytes: None,
        available_bytes: None,
        smb_identity: Some(SmbIdentity::new(host, share).expect("fixture identity")),
    }
}

fn smb_saved(nickname: &str, host: &str, share: &str) -> SavedConnection {
    SavedConnection {
        id: String::new(),
        nickname: nickname.to_owned(),
        kind: ConnectionKind::Smb,
        host: host.to_owned(),
        port: 0,
        username: String::new(),
        remote_root: None,
        share: Some(share.to_owned()),
        auto_reconnect: false,
        auth: Default::default(),
    }
}

fn service(instance: &str, host: &str) -> DiscoveredService {
    DiscoveredService {
        instance_name: instance.to_owned(),
        service_type: SERVICE_TYPE_SMB.to_owned(),
        host: host.to_owned(),
        port: 445,
        txt: HashMap::new(),
    }
}

struct Fx {
    ws: Workspace,
    registry: Registry<Workspace>,
    keymap: Keymap,
    _dir: tempfile::TempDir,
}

impl Fx {
    fn ask(&mut self, query: Query) -> Result<QueryResult, quickthorn_api::ApiError> {
        quickthorn_core::handle_query(Some(&mut self.ws), &self.registry, &self.keymap, query)
    }

    fn exec(
        &mut self,
        id: &str,
        args: serde_json::Value,
    ) -> Result<Option<QueryResult>, quickthorn_api::ApiError> {
        quickthorn_core::handle_command(
            &mut self.ws,
            &self.registry,
            Command::Execute {
                binding_chord: None,
                id: id.into(),
                args,
            },
        )
    }

    fn catalogue(&mut self, view: NetworkRouteView, query: CatalogueQuery) -> CatalogueResult {
        match self.ask(Query::NetworkCatalogue { view, query }) {
            Ok(QueryResult::NetworkCatalogue(result)) => result,
            other => panic!("expected a catalogue result, got {other:?}"),
        }
    }

    fn discovery(&mut self, subscriber: Option<u64>) -> quickthorn_api::DiscoveryStatusSnapshot {
        match self.ask(Query::DiscoveryStatus { subscriber }) {
            Ok(QueryResult::DiscoveryStatus(snapshot)) => snapshot,
            other => panic!("expected a discovery status, got {other:?}"),
        }
    }

    /// Poll the authoritative snapshot until `subscriber`'s round is collected.
    fn wait_completion(&mut self, subscriber: u64) -> quickthorn_api::DiscoveryCompletion {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(completion) = self.discovery(Some(subscriber)).completion {
                return completion;
            }
            assert!(
                Instant::now() < deadline,
                "no discovery completion reached subscriber {subscriber}"
            );
            std::thread::yield_now();
        }
    }
}

fn fixture(mounts: Vec<DriveEntry>, saved: Vec<SavedConnection>) -> Fx {
    let mut table = MountTable::new();
    table.mount(VPath::root(), Arc::new(FakeVfs::builder().dir("/").build()));
    let drives = DriveCache::new(Box::new(FixedDrives(DriveSnapshot {
        entries: mounts,
        errors: Vec::new(),
    })));
    let clock = TestClock::new(Duration::ZERO);
    let mut ws = Workspace::new_with_clock_and_drives(
        table,
        VPath::root(),
        VPath::root(),
        Arc::new(clock),
        drives,
    )
    .expect("workspace");
    let _ = ws.list_locations(true);
    let dir = tempfile::tempdir().expect("tempdir");
    let store = ConnectionStore::at(dir.path().join("connections.toml"));
    for connection in saved {
        store.save(connection).expect("save connection");
    }
    ws.set_connection_store(store);
    Fx {
        ws,
        registry: build_registry().expect("registry"),
        keymap: default_keymap().expect("keymap"),
        _dir: dir,
    }
}

fn page(offset: u32, len: Option<u32>) -> CatalogueQuery {
    CatalogueQuery {
        offset,
        len,
        filter: String::new(),
        generation: None,
    }
}

// ------------------------------------------------------------ catalogue

/// The window a frontend receives over the wire carries the same endpoint
/// identity the fixture describes — host, share and both independent facts.
#[test]
fn catalogue_window_crosses_the_api_with_the_fixture_s_endpoint_facts() {
    let endpoints = [("nas.example", "Media"), ("nas.example", "Backups")];
    let mut fx = fixture(
        endpoints
            .iter()
            .map(|(host, share)| {
                mount(
                    &format!("/mnt/{share}"),
                    &format!("{share} on nas"),
                    host,
                    share,
                )
            })
            .collect(),
        vec![smb_saved("Media", "nas.example", "Media")],
    );

    let CatalogueResult::Window(window) =
        fx.catalogue(NetworkRouteView::SavedConnected, page(0, None))
    else {
        panic!("a first read has nothing to re-anchor against");
    };
    assert_eq!(window.view, NetworkRouteView::SavedConnected);
    assert_eq!(window.rows.len(), endpoints.len(), "{:#?}", window.rows);
    assert_eq!(window.retained_total as usize, endpoints.len());
    assert_eq!(window.matched_total as usize, endpoints.len());
    assert!(!window.truncated, "a two-row fixture loses nothing");
    let mut seen: Vec<(String, String)> = window
        .rows
        .iter()
        .map(|row| {
            (
                row.host.clone(),
                row.share.clone().expect("share-level row"),
            )
        })
        .collect();
    seen.sort();
    let mut expected: Vec<(String, String)> = endpoints
        .iter()
        .map(|(host, share)| ((*host).to_owned(), (*share).to_owned()))
        .collect();
    expected.sort();
    assert_eq!(seen, expected);
    let media = window
        .rows
        .iter()
        .find(|row| row.share.as_deref() == Some("Media"))
        .expect("the saved endpoint");
    assert_eq!(media.saved_nicknames, vec!["Media".to_owned()]);
    assert_eq!(media.mounts.len(), 1, "one mount instance in the fixture");

    // Count-only: the same totals, no rows.
    let CatalogueResult::Window(counts) =
        fx.catalogue(NetworkRouteView::SavedConnected, page(0, Some(0)))
    else {
        panic!("count-only read")
    };
    assert!(counts.rows.is_empty(), "len 0 is a count-only read");
    assert_eq!(counts.matched_total, window.matched_total);
    assert_eq!(counts.generation, window.generation);
}

/// A window over the shared maximum is a typed bound error on the wire, not a
/// silently clamped page.
#[test]
fn oversize_catalogue_window_is_refused_with_a_typed_bound_error() {
    let mut fx = fixture(
        vec![mount("/mnt/Media", "Media", "nas.example", "Media")],
        vec![],
    );
    let error = fx
        .ask(Query::NetworkCatalogue {
            view: NetworkRouteView::SavedConnected,
            query: page(0, Some(CATALOGUE_MAX_LEN + 1)),
        })
        .expect_err("over the cap");
    assert!(
        matches!(
            error.kind,
            ApiErrorKind::WindowLenExceeded { requested, max }
                if requested == CATALOGUE_MAX_LEN + 1 && max == CATALOGUE_MAX_LEN
        ),
        "{error:?}"
    );

    // Control: the cap itself is accepted, and so is the default.
    assert!(matches!(
        fx.catalogue(
            NetworkRouteView::SavedConnected,
            page(0, Some(CATALOGUE_MAX_LEN))
        ),
        CatalogueResult::Window(_)
    ));
    let CatalogueResult::Window(default_window) =
        fx.catalogue(NetworkRouteView::SavedConnected, page(0, None))
    else {
        panic!("default window")
    };
    assert!(default_window.rows.len() <= CATALOGUE_DEFAULT_LEN as usize);
}

/// A generation the caller no longer shares is answered with the re-anchor
/// value as data — flattening it into an error would leave the caller no way
/// to page again.
#[test]
fn stale_catalogue_generation_re_anchors_as_data() {
    let mut fx = fixture(
        vec![mount("/mnt/Media", "Media", "nas.example", "Media")],
        vec![],
    );
    let CatalogueResult::Window(window) =
        fx.catalogue(NetworkRouteView::SavedConnected, page(0, None))
    else {
        panic!("first window")
    };
    let stale = CatalogueQuery {
        generation: Some(window.generation.wrapping_add(1)),
        ..page(0, None)
    };
    match fx.catalogue(NetworkRouteView::SavedConnected, stale) {
        CatalogueResult::ReAnchor { generation } => assert_eq!(generation, window.generation),
        other => panic!("expected a re-anchor, got {other:?}"),
    }
    // The caller's own generation still pages.
    let fresh = CatalogueQuery {
        generation: Some(window.generation),
        ..page(0, None)
    };
    assert!(matches!(
        fx.catalogue(NetworkRouteView::SavedConnected, fresh),
        CatalogueResult::Window(_)
    ));
}

// ------------------------------------------------------------ discovery

/// The refresh command reaches the shared worker, the status query is the
/// authoritative snapshot, and each subscriber's finished round is handed over
/// exactly once through that same query.
#[test]
fn discovery_status_query_reports_the_round_and_drains_one_completion() {
    let advertised = ["atheneum.local"];
    let mut fx = fixture(vec![], vec![]);
    fx.ws
        .set_discovery_probe(Arc::new(FakeDiscovery::with_services(
            advertised
                .iter()
                .map(|host| service("Atheneum", host))
                .collect(),
        )));

    let idle = fx.discovery(None);
    assert_eq!(idle.round, 0, "discovery has not run yet");
    assert!(idle.observations.is_empty());

    fx.exec(
        "locations.refresh_discovery",
        json!({ "subscriber": ALICE }),
    )
    .expect("refresh reaches the shared worker");
    let completion = fx.wait_completion(ALICE);

    let snapshot = fx.discovery(None);
    assert_eq!(snapshot.round, completion.round);
    assert_eq!(snapshot.status, completion.status);
    assert!(!snapshot.truncated, "one advertised host loses nothing");
    let hosts: Vec<String> = snapshot
        .observations
        .iter()
        .map(|row| row.candidate.host.clone())
        .collect();
    for host in advertised {
        assert!(
            hosts.iter().any(|seen| seen.contains(host)),
            "{host} must appear in the authoritative snapshot, got {hosts:?}"
        );
    }
    assert!(
        snapshot
            .observations
            .iter()
            .all(|row| row.last_seen_round == snapshot.round),
        "the round that observed each row is reported"
    );

    // Drained exactly once; the snapshot itself keeps answering.
    assert!(
        fx.discovery(Some(ALICE)).completion.is_none(),
        "a completion is delivered once"
    );
    assert_eq!(fx.discovery(None).round, completion.round);
}

/// Stop is view-scoped: the stopping subscriber collects nothing, and the other
/// one still receives the round it was waiting for.
#[test]
fn stopping_one_view_leaves_the_other_subscriber_its_completion() {
    let mut fx = fixture(vec![], vec![]);
    fx.ws
        .set_discovery_probe(Arc::new(FakeDiscovery::with_services(vec![service(
            "Atheneum",
            "atheneum.local",
        )])));

    fx.exec(
        "locations.refresh_discovery",
        json!({ "subscriber": ALICE }),
    )
    .expect("alice asks");
    fx.exec("locations.refresh_discovery", json!({ "subscriber": BOB }))
        .expect("bob joins the same round");
    fx.exec("locations.stop_discovery", json!({ "subscriber": ALICE }))
        .expect("alice stops searching");

    let completion = fx.wait_completion(BOB);
    assert!(
        !matches!(completion.status, quickthorn_api::DiscoveryStatus::Idle),
        "bob's round finished, got {:?}",
        completion.status
    );
    assert!(
        fx.discovery(Some(ALICE)).completion.is_none(),
        "a stopped view cannot collect the round it abandoned"
    );
    assert!(
        !fx.discovery(None).observations.is_empty(),
        "stopping one view never discards the shared observations"
    );
}

// ------------------------------------------------------ file-only queries

struct Routes {
    fx: Fx,
    catalogue_tab: TabId,
    file_tab: TabId,
}

fn routes() -> Routes {
    let mut table = MountTable::new();
    table.mount(
        VPath::root(),
        Arc::new(
            FakeVfs::builder()
                .dir("/")
                .file_with_content("/marker.txt", b"marker".to_vec())
                .build(),
        ),
    );
    let mut ws = Workspace::new(table, VPath::root(), VPath::root()).expect("workspace");
    let file_tab = ws.column(PaneSide::Left).active().id();
    let registry = build_registry().expect("registry");
    registry
        .dispatch(&mut ws, "locations.browse_network", json!({"pane":"right"}))
        .expect("catalogue route");
    let catalogue_tab = ws.column(PaneSide::Right).active().id();
    Routes {
        fx: Fx {
            ws,
            registry,
            keymap: default_keymap().expect("keymap"),
            _dir: tempfile::tempdir().expect("tempdir"),
        },
        catalogue_tab,
        file_tab,
    }
}

/// Every file-only query addressed at a catalogue tab answers the typed
/// not-file-route refusal; the control run asks the identical question of the
/// file tab so the refusal cannot be blamed on the query shape.
#[test]
fn file_only_queries_refuse_a_catalogue_tab_with_a_typed_route_error() {
    let mut routes = routes();
    let file_only = |tab: TabId| {
        vec![
            Query::ListWindow {
                tab,
                offset: 0,
                len: 8,
            },
            Query::PaneChrome { tab },
            Query::SelectionSummary { tab },
            Query::ExportFiles {
                source_id: 0,
                pane: PaneSide::Right,
                tab,
                generation: 0,
                fallback_index: None,
                require_native: false,
            },
            Query::PropertiesRoute {
                source: quickthorn_api::FileSource {
                    source_id: 0,
                    pane: PaneSide::Right,
                    tab,
                    generation: 0,
                    fallback_index: None,
                },
                probe_support: false,
            },
        ]
    };

    for query in file_only(routes.catalogue_tab) {
        let label = format!("{query:?}");
        let error = routes
            .fx
            .ask(query)
            .expect_err(&format!("{label} must refuse a catalogue route"));
        assert_eq!(
            error.kind,
            ApiErrorKind::NotFileRoute,
            "{label} answered {error:?}"
        );
    }

    // Control: the same queries against a file tab never answer NotFileRoute.
    for query in file_only(routes.file_tab) {
        let label = format!("{query:?}");
        if let Err(error) = routes.fx.ask(query) {
            assert_ne!(
                error.kind,
                ApiErrorKind::NotFileRoute,
                "{label} on a file route must be judged on its own terms, got {error:?}"
            );
        }
    }
}
