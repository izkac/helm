//! workspace-network-browser tasks 3.1 / 3.2: the bounded catalogue projection.
//!
//! Every expected count is derived from the fixture built in the test, never
//! from a constant typed into a brief.
#![allow(clippy::expect_used, clippy::panic)]

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use quickthorn_api::{
    CatalogueProtocol, CatalogueQuery, CatalogueResult, NetworkRouteView, ObservationState,
    CATALOGUE_DEFAULT_LEN, CATALOGUE_MAX_LEN,
};
use quickthorn_core::{
    ConnectionKind, ConnectionStore, SavedConnection, Workspace, MAX_DISCOVERED_LOCATIONS,
};
use quickthorn_platform::discovery::{
    DiscoveredService, DiscoveryProbe, DiscoverySnapshot, FakeDiscovery, SERVICE_TYPE_NFS,
    SERVICE_TYPE_SFTP_SSH, SERVICE_TYPE_SMB, SERVICE_TYPE_WEBDAV,
};
use quickthorn_platform::drives::{
    DriveAccess, DriveCache, DriveEntry, DriveProbe, DriveSnapshot, SmbIdentity, VolumeKind,
};
use quickthorn_platform::smb_network::{
    SmbBrowseResult, SmbCapabilities, SmbMountTarget, SmbNetwork, SmbNetworkError, SmbRequest,
};
use quickthorn_testkit::{FakeVfs, TestClock};
use quickthorn_vfs::{MountTable, VPath};

/// Drive probe over a fixed snapshot; counts probes so a query can prove it
/// performed no capacity I/O.
struct FixedDrives {
    snapshot: DriveSnapshot,
    probes: Arc<AtomicUsize>,
}

impl DriveProbe for FixedDrives {
    fn probe(&self) -> DriveSnapshot {
        self.probes.fetch_add(1, Ordering::SeqCst);
        self.snapshot.clone()
    }
}

/// SMB seam that panics on any network call. Capability checks are documented
/// as performing no OS I/O, so they stay allowed.
struct NoIoSmb {
    browses: Arc<AtomicUsize>,
}

impl SmbNetwork for NoIoSmb {
    fn capabilities(&self) -> SmbCapabilities {
        SmbCapabilities {
            browse: true,
            disconnect: true,
            reason: None,
        }
    }
    fn browse(
        &self,
        _host: &str,
        _request: &SmbRequest,
    ) -> Result<SmbBrowseResult, SmbNetworkError> {
        self.browses.fetch_add(1, Ordering::SeqCst);
        panic!("catalogue queries must not browse the network");
    }
    fn disconnect(
        &self,
        _target: &SmbMountTarget,
        _request: &SmbRequest,
    ) -> Result<(), SmbNetworkError> {
        panic!("catalogue queries must not disconnect mounts");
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

fn service(instance: &str, service_type: &str, host: &str, port: u16) -> DiscoveredService {
    DiscoveredService {
        instance_name: instance.to_owned(),
        service_type: service_type.to_owned(),
        host: host.to_owned(),
        port,
        txt: HashMap::new(),
    }
}

struct Fixture {
    ws: Workspace,
    probes: Arc<AtomicUsize>,
    browses: Arc<AtomicUsize>,
    _dir: tempfile::TempDir,
}

fn fixture(mounts_fixture: Vec<DriveEntry>, saved: Vec<SavedConnection>) -> Fixture {
    fixture_with_clock(
        mounts_fixture,
        saved,
        &TestClock::new(std::time::Duration::ZERO),
    )
}

fn fixture_with_clock(
    mounts_fixture: Vec<DriveEntry>,
    saved: Vec<SavedConnection>,
    clock: &TestClock,
) -> Fixture {
    let mut table = MountTable::new();
    table.mount(VPath::root(), Arc::new(FakeVfs::builder().dir("/").build()));
    let probes = Arc::new(AtomicUsize::new(0));
    let drives = DriveCache::new(Box::new(FixedDrives {
        snapshot: DriveSnapshot {
            entries: mounts_fixture,
            errors: Vec::new(),
        },
        probes: Arc::clone(&probes),
    }));
    let mut ws = Workspace::new_with_clock_and_drives(
        table,
        VPath::root(),
        VPath::root(),
        Arc::new(clock.clone()),
        drives,
    )
    .expect("workspace");
    // Hydrate the drive cache once, up front: the query itself must never probe.
    let _ = ws.list_locations(true);
    let dir = tempfile::tempdir().expect("tempdir");
    let store = ConnectionStore::at(dir.path().join("connections.toml"));
    for connection in saved {
        store.save(connection).expect("save connection");
    }
    ws.set_connection_store(store);
    let browses = Arc::new(AtomicUsize::new(0));
    ws.set_smb_network(Arc::new(NoIoSmb {
        browses: Arc::clone(&browses),
    }));
    Fixture {
        ws,
        probes,
        browses,
        _dir: dir,
    }
}

fn window(
    ws: &Workspace,
    view: NetworkRouteView,
    query: CatalogueQuery,
) -> quickthorn_api::CatalogueWindow {
    match ws.network_catalogue(view, &query).expect("catalogue") {
        CatalogueResult::Window(window) => window,
        CatalogueResult::ReAnchor { generation } => {
            panic!("unexpected re-anchor at generation {generation}")
        }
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

// ---------------------------------------------------------------- task 3.1

#[test]
fn saved_mounted_and_advertised_share_collapses_to_one_endpoint_row() {
    // Three independent facts about ONE canonical endpoint, spelled differently.
    let endpoints = [("nas.example", "Media")];
    let mut fx = fixture(
        vec![mount(
            "/mnt/nas/media",
            "Media on nas",
            "NAS.Example.",
            "Media",
        )],
        vec![smb_saved("Media", "nas.example.", "media")],
    );
    fx.ws
        .set_discovery_probe(Arc::new(FakeDiscovery::with_services(vec![service(
            "Atheneum NAS",
            SERVICE_TYPE_SMB,
            "nas.example",
            445,
        )])));
    fx.ws.discover_services(5);

    let expected_rows = endpoints
        .iter()
        .filter_map(|(host, share)| SmbIdentity::new(host, share))
        .map(|id| (id.host, id.share.to_ascii_lowercase()))
        .collect::<BTreeSet<_>>()
        .len();

    let probes_before = fx.probes.load(Ordering::SeqCst);
    let window = window(&fx.ws, NetworkRouteView::SavedConnected, page(0, None));
    assert_eq!(window.rows.len(), expected_rows, "{:#?}", window.rows);
    let row = &window.rows[0];
    assert_eq!(row.protocol, CatalogueProtocol::Smb);
    assert_eq!(row.host, "nas.example");
    assert_eq!(row.share.as_deref(), Some("Media"));
    assert_eq!(row.saved_nicknames, vec!["Media".to_owned()]);
    assert_eq!(row.mounts.len(), 1);
    assert_eq!(row.mounts[0].root, "/mnt/nas/media");
    assert_eq!(row.observation, ObservationState::FoundNearby);
    assert!(row.capabilities.browsable_server, "server stays browsable");
    assert!(
        row.address.contains("nas.example"),
        "canonical address: {}",
        row.address
    );
    assert_eq!(
        fx.probes.load(Ordering::SeqCst),
        probes_before,
        "the query performs no capacity I/O"
    );
    assert_eq!(fx.browses.load(Ordering::SeqCst), 0);
}

#[test]
fn canonical_identity_collapses_case_and_trailing_dot_but_never_guesses_aliases() {
    // Friendly labels are identical on purpose: only canonical identity merges.
    let saved = vec![
        smb_saved("Atheneum", "atheneum", "pub"),
        smb_saved("Atheneum (spelled loudly)", "ATHENEUM.", "PUB"),
        smb_saved("Atheneum (dotted)", "atheneum.local", "pub"),
        smb_saved("Atheneum (by address)", "192.0.2.10", "pub"),
    ];
    let expected_rows = saved
        .iter()
        .filter_map(|c| SmbIdentity::new(&c.host, c.share.as_deref().unwrap_or_default()))
        .map(|id| (id.host, id.share.to_ascii_lowercase()))
        .collect::<BTreeSet<_>>()
        .len();
    let mut fx = fixture(Vec::new(), saved);
    // Discovery advertises ONE friendly name across two of the hosts. A
    // matching label must still never merge them.
    fx.ws
        .set_discovery_probe(Arc::new(FakeDiscovery::with_services(vec![
            service("Atheneum", SERVICE_TYPE_SMB, "atheneum", 445),
            service("Atheneum", SERVICE_TYPE_SMB, "atheneum.local", 445),
        ])));
    fx.ws.discover_services(5);

    let window = window(&fx.ws, NetworkRouteView::SavedConnected, page(0, None));
    assert_eq!(window.rows.len(), expected_rows, "{:#?}", window.rows);
    let hosts: BTreeSet<_> = window.rows.iter().map(|r| r.host.clone()).collect();
    assert_eq!(
        hosts,
        ["192.0.2.10", "atheneum", "atheneum.local"]
            .into_iter()
            .map(str::to_owned)
            .collect::<BTreeSet<_>>()
    );
    let ids: BTreeSet<_> = window.rows.iter().map(|r| r.id.clone()).collect();
    assert_eq!(ids.len(), expected_rows, "row ids are per-identity");
    let merged = window
        .rows
        .iter()
        .find(|r| r.host == "atheneum")
        .expect("merged host");
    assert_eq!(
        merged.saved_nicknames.len(),
        2,
        "both aliases stay inspectable"
    );
}

#[test]
fn one_share_row_lists_every_mount_instance_with_an_order_independent_id() {
    let first = mount("/mnt/session/media", "session", "nas.example", "media");
    let second = mount("/run/system/media", "system", "nas.example", "media");
    let forward = fixture(vec![first.clone(), second.clone()], Vec::new());
    let reversed = fixture(vec![second, first], Vec::new());

    let a = window(&forward.ws, NetworkRouteView::SavedConnected, page(0, None));
    let b = window(
        &reversed.ws,
        NetworkRouteView::SavedConnected,
        page(0, None),
    );
    assert_eq!(a.rows.len(), 1);
    assert_eq!(b.rows.len(), 1);
    assert_eq!(
        a.rows[0].id, b.rows[0].id,
        "id must not depend on mount order"
    );
    let roots = |w: &quickthorn_api::CatalogueWindow| {
        w.rows[0]
            .mounts
            .iter()
            .map(|m| m.root.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(roots(&a).len(), 2, "every mount instance is listed");
    assert_eq!(roots(&a), roots(&b), "mount order is deterministic");
    for instance in &a.rows[0].mounts {
        assert!(!instance.location_id.is_empty());
        assert!(!instance.label.is_empty(), "mount details are meaningful");
    }
    assert!(a.rows[0].capabilities.disconnect_supported);
}

#[test]
fn nearby_rows_report_observation_state_and_unsupported_capability_reasons() {
    let round_one = DiscoverySnapshot {
        services: vec![
            service("Atheneum", SERVICE_TYPE_SMB, "atheneum.local", 445),
            service("Shell", SERVICE_TYPE_SFTP_SSH, "shell.local", 22),
            service("Vault", SERVICE_TYPE_NFS, "vault.local", 2049),
            service("Docs", SERVICE_TYPE_WEBDAV, "docs.local", 80),
        ],
        errors: Vec::new(),
    };
    let expected_nearby = round_one.services.len();
    let mut fx = fixture(Vec::new(), Vec::new());
    fx.ws
        .set_discovery_probe(Arc::new(FakeDiscovery::scripted(vec![
            round_one,
            DiscoverySnapshot::default(),
        ])));

    fx.ws.discover_services(5);
    let first = window(&fx.ws, NetworkRouteView::Nearby, page(0, None));
    assert_eq!(first.rows.len(), expected_nearby, "{:#?}", first.rows);
    assert!(first
        .rows
        .iter()
        .all(|r| r.observation == ObservationState::FoundNearby));
    for row in first.rows.iter().filter(|r| {
        matches!(
            r.protocol,
            CatalogueProtocol::OsMount | CatalogueProtocol::External
        )
    }) {
        assert!(!row.capabilities.connect_supported, "no Connect claim");
        assert!(!row.capabilities.browsable_server);
        assert!(
            row.capabilities
                .reason
                .as_deref()
                .is_some_and(|r| !r.trim().is_empty()),
            "capability reason for {}",
            row.id
        );
        assert!(row.address.contains(&row.host), "copyable address");
    }
    assert!(first
        .rows
        .iter()
        .any(|r| r.protocol == CatalogueProtocol::Sftp && r.capabilities.connect_supported));

    // Second round sees nothing: rows are retained as Previously seen, never Online.
    fx.ws.discover_services(5);
    let second = window(&fx.ws, NetworkRouteView::Nearby, page(0, None));
    assert_eq!(second.rows.len(), expected_nearby);
    assert!(
        second
            .rows
            .iter()
            .all(|r| r.observation == ObservationState::PreviouslySeen),
        "{:#?}",
        second.rows
    );
    let before: Vec<_> = first.rows.iter().map(|r| r.id.clone()).collect();
    let after: Vec<_> = second.rows.iter().map(|r| r.id.clone()).collect();
    assert_eq!(before, after, "row ids stay stable across rounds");
}

#[test]
fn saved_endpoint_survives_a_vanished_advertisement_without_an_online_claim() {
    let mut fx = fixture(
        vec![mount("/mnt/nas/media", "Media", "nas.example", "media")],
        vec![smb_saved("Media", "nas.example", "media")],
    );
    fx.ws
        .set_discovery_probe(Arc::new(FakeDiscovery::scripted(vec![
            DiscoverySnapshot {
                services: vec![service("NAS", SERVICE_TYPE_SMB, "nas.example", 445)],
                errors: Vec::new(),
            },
            DiscoverySnapshot::default(),
        ])));

    fx.ws.discover_services(5);
    let seen = window(&fx.ws, NetworkRouteView::SavedConnected, page(0, None));
    assert_eq!(seen.rows[0].observation, ObservationState::FoundNearby);

    fx.ws.discover_services(5);
    let gone = window(&fx.ws, NetworkRouteView::SavedConnected, page(0, None));
    assert_eq!(gone.rows.len(), seen.rows.len(), "known endpoint remains");
    assert_eq!(gone.rows[0].id, seen.rows[0].id);
    assert_eq!(gone.rows[0].observation, ObservationState::PreviouslySeen);
    assert_eq!(gone.rows[0].mounts.len(), 1, "mount fact is independent");
    assert!(gone.rows[0].capabilities.browsable_server);
}

// ---------------------------------------------------------------- task 3.2

/// Discovery probe that panics if a query ever browses.
struct NoIoDiscovery;

impl DiscoveryProbe for NoIoDiscovery {
    fn browse(&self, _timeout: std::time::Duration) -> DiscoverySnapshot {
        panic!("catalogue queries must not probe discovery");
    }
}

fn saved_run(count: usize) -> Vec<SavedConnection> {
    (0..count)
        .map(|i| {
            smb_saved(
                &format!("saved-{i:04}"),
                &format!("host{i:04}.example"),
                "pub",
            )
        })
        .collect()
}

fn err(fx: &Fixture, query: CatalogueQuery) -> quickthorn_core::CoreError {
    fx.ws
        .network_catalogue(NetworkRouteView::SavedConnected, &query)
        .expect_err("bound error")
}

#[test]
fn oversize_len_is_refused_before_the_source_is_materialised() {
    // The saved-connection store is deliberately unreadable: any attempt to
    // materialise the source would surface as a parse error instead.
    let dir = tempfile::tempdir().expect("tempdir");
    let broken = dir.path().join("connections.toml");
    std::fs::write(&broken, "this is not = = toml").expect("write");
    let mut fx = fixture(Vec::new(), Vec::new());
    fx.ws.set_connection_store(ConnectionStore::at(&broken));

    let over = CATALOGUE_MAX_LEN + 1;
    match err(&fx, page(0, Some(over))) {
        quickthorn_core::CoreError::WindowLenExceeded { requested, max } => {
            assert_eq!(requested, over);
            assert_eq!(max, CATALOGUE_MAX_LEN);
        }
        other => panic!("expected a typed bound error, got {other:?}"),
    }
    // The source really is unreadable, so the refusal above could not have read it.
    fx.ws
        .network_catalogue(
            NetworkRouteView::SavedConnected,
            &page(0, Some(CATALOGUE_MAX_LEN)),
        )
        .expect_err("the source is unreadable");
}

#[test]
fn default_window_count_only_and_maximum_use_the_named_bounds() {
    let extra = 7usize;
    let total = CATALOGUE_DEFAULT_LEN as usize + extra;
    let fx = fixture(Vec::new(), saved_run(total));

    let counts = window(&fx.ws, NetworkRouteView::SavedConnected, page(0, Some(0)));
    assert!(counts.rows.is_empty(), "length zero returns counts only");
    assert_eq!(counts.retained_total as usize, total);
    assert_eq!(counts.matched_total as usize, total);

    let default = window(&fx.ws, NetworkRouteView::SavedConnected, page(0, None));
    assert_eq!(default.rows.len(), CATALOGUE_DEFAULT_LEN as usize);
    assert_eq!(default.retained_total as usize, total);

    let tail = window(
        &fx.ws,
        NetworkRouteView::SavedConnected,
        page(CATALOGUE_DEFAULT_LEN, None),
    );
    assert_eq!(tail.rows.len(), extra, "the rest pages cleanly");
    let first_ids: Vec<_> = default.rows.iter().map(|r| r.id.clone()).collect();
    assert!(
        tail.rows.iter().all(|r| !first_ids.contains(&r.id)),
        "pages do not overlap"
    );

    let capped = window(
        &fx.ws,
        NetworkRouteView::SavedConnected,
        page(0, Some(CATALOGUE_MAX_LEN)),
    );
    assert_eq!(capped.rows.len(), total.min(CATALOGUE_MAX_LEN as usize));
}

#[test]
fn filtering_runs_before_paging_within_retained_data() {
    // Matches sit AFTER the first default window on purpose: paging first and
    // filtering second would return nothing at all.
    let mut saved = saved_run(CATALOGUE_DEFAULT_LEN as usize + 5);
    let matches = 3usize;
    for i in 0..matches {
        saved.push(smb_saved(
            &format!("zebra-{i}"),
            &format!("zzz-needle-{i}.example"),
            "pub",
        ));
    }
    let retained = saved.len();
    let fx = fixture(Vec::new(), saved);

    let filtered = window(
        &fx.ws,
        NetworkRouteView::SavedConnected,
        CatalogueQuery {
            offset: 0,
            len: None,
            filter: "NEEDLE".to_owned(),
            generation: None,
        },
    );
    assert_eq!(filtered.retained_total as usize, retained);
    assert_eq!(filtered.matched_total as usize, matches);
    assert_eq!(
        filtered.rows.len(),
        matches,
        "filter applied before the window"
    );
    assert!(filtered.rows.iter().all(|r| r.host.contains("needle")));

    let nothing = window(
        &fx.ws,
        NetworkRouteView::SavedConnected,
        CatalogueQuery {
            offset: 0,
            len: None,
            filter: "no-such-endpoint".to_owned(),
            generation: None,
        },
    );
    assert_eq!(nothing.matched_total, 0);
    assert!(nothing.rows.is_empty());
    assert!(
        nothing.retained_total > 0,
        "no filter matches is not an empty catalogue"
    );
}

#[test]
fn a_stale_generation_re_anchors_instead_of_mixing_pages() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("connections.toml");
    let store = ConnectionStore::at(&path);
    for connection in saved_run(CATALOGUE_DEFAULT_LEN as usize + 4) {
        store.save(connection).expect("save");
    }
    let mut fx = fixture(Vec::new(), Vec::new());
    fx.ws.set_connection_store(ConnectionStore::at(&path));

    let first = window(&fx.ws, NetworkRouteView::SavedConnected, page(0, None));
    let anchored = first.generation;
    assert_ne!(anchored, 0);
    // Same snapshot: the anchored generation still pages.
    let same = window(
        &fx.ws,
        NetworkRouteView::SavedConnected,
        CatalogueQuery {
            offset: CATALOGUE_DEFAULT_LEN,
            len: None,
            filter: String::new(),
            generation: Some(anchored),
        },
    );
    assert_eq!(same.generation, anchored);

    // Membership changes underneath the caller.
    ConnectionStore::at(&path)
        .save(smb_saved("aaa-new", "aaa-new.example", "pub"))
        .expect("save");

    let result = fx
        .ws
        .network_catalogue(
            NetworkRouteView::SavedConnected,
            &CatalogueQuery {
                offset: CATALOGUE_DEFAULT_LEN,
                len: None,
                filter: String::new(),
                generation: Some(anchored),
            },
        )
        .expect("catalogue");
    let fresh = match result {
        CatalogueResult::ReAnchor { generation } => generation,
        CatalogueResult::Window(w) => panic!("stale page served at generation {}", w.generation),
    };
    assert_ne!(fresh, anchored, "generation changes with membership");
    let reanchored = window(
        &fx.ws,
        NetworkRouteView::SavedConnected,
        CatalogueQuery {
            offset: CATALOGUE_DEFAULT_LEN,
            len: None,
            filter: String::new(),
            generation: Some(fresh),
        },
    );
    assert_eq!(reanchored.generation, fresh);
    assert_eq!(reanchored.retained_total, first.retained_total + 1);
}

#[test]
fn capped_source_caches_are_disclosed_as_truncated() {
    let over = MAX_DISCOVERED_LOCATIONS + 5;
    let mut fx = fixture(Vec::new(), Vec::new());
    fx.ws
        .set_discovery_probe(Arc::new(FakeDiscovery::with_services(
            (0..over)
                .map(|i| {
                    service(
                        &format!("n{i:04}"),
                        SERVICE_TYPE_SMB,
                        &format!("h{i:04}.example"),
                        445,
                    )
                })
                .collect(),
        )));
    fx.ws.discover_services(5);
    let capped = window(&fx.ws, NetworkRouteView::Nearby, page(0, Some(0)));
    assert_eq!(capped.retained_total as usize, MAX_DISCOVERED_LOCATIONS);
    assert!(capped.truncated, "incomplete source data is disclosed");

    let under = MAX_DISCOVERED_LOCATIONS - 1;
    let mut small = fixture(Vec::new(), Vec::new());
    small
        .ws
        .set_discovery_probe(Arc::new(FakeDiscovery::with_services(
            (0..under)
                .map(|i| {
                    service(
                        &format!("n{i:04}"),
                        SERVICE_TYPE_SMB,
                        &format!("h{i:04}.example"),
                        445,
                    )
                })
                .collect(),
        )));
    small.ws.discover_services(5);
    let whole = window(&small.ws, NetworkRouteView::Nearby, page(0, Some(0)));
    assert_eq!(whole.retained_total as usize, under);
    assert!(!whole.truncated, "a complete source is not truncated");
}

#[test]
fn a_truncated_share_browse_is_disclosed_on_saved_and_connected() {
    let mut fx = fixture(
        vec![mount("/mnt/nas/media", "Media", "nas.example", "media")],
        Vec::new(),
    );
    let smb = Arc::new(quickthorn_platform::smb_network::FakeSmbNetwork::new());
    smb.push_browse(Ok(SmbBrowseResult {
        shares: vec![SmbIdentity::new("nas.example", "media").expect("identity")],
        truncated: true,
    }));
    fx.ws
        .set_smb_network(Arc::clone(&smb) as Arc<dyn SmbNetwork>);
    let before = window(&fx.ws, NetworkRouteView::SavedConnected, page(0, Some(0)));
    assert!(!before.truncated);

    fx.ws
        .browse_network_shares(quickthorn_core::LocationsBrowseSharesArgs {
            host: "nas.example".into(),
            request_id: 1,
            timeout_ms: None,
            max_results: Some(1),
        })
        .expect("browse");
    // The browse runs off the workspace lock; settle it before reading.
    assert_eq!(
        fx.ws
            .settle_share_browses(std::time::Duration::from_secs(10)),
        1
    );
    let after = window(&fx.ws, NetworkRouteView::SavedConnected, page(0, Some(0)));
    assert!(after.truncated, "a truncated browse is disclosed");
}

#[test]
fn catalogue_queries_perform_no_network_or_capacity_io() {
    let mut fx = fixture(
        vec![mount("/mnt/nas/media", "Media", "nas.example", "media")],
        saved_run(3),
    );
    fx.ws
        .set_discovery_probe(Arc::new(FakeDiscovery::with_services(vec![service(
            "NAS",
            SERVICE_TYPE_SMB,
            "nas.example",
            445,
        )])));
    fx.ws.discover_services(5);
    // From here on every probe is a hard failure.
    fx.ws.set_discovery_probe(Arc::new(NoIoDiscovery));
    let probes_before = fx.probes.load(Ordering::SeqCst);

    for view in [NetworkRouteView::SavedConnected, NetworkRouteView::Nearby] {
        for query in [
            page(0, None),
            page(0, Some(0)),
            page(1, Some(1)),
            CatalogueQuery {
                offset: 0,
                len: Some(CATALOGUE_MAX_LEN),
                filter: "nas".to_owned(),
                generation: None,
            },
        ] {
            window(&fx.ws, view, query);
        }
        fx.ws
            .network_catalogue(view, &page(0, Some(CATALOGUE_MAX_LEN + 1)))
            .expect_err("oversize");
    }
    assert_eq!(
        fx.probes.load(Ordering::SeqCst),
        probes_before,
        "no capacity I/O during queries"
    );
    assert_eq!(
        fx.browses.load(Ordering::SeqCst),
        0,
        "no SMB browse during queries"
    );
}

// --------------------------------------------- review item 3 (task 3.1)

#[test]
fn an_observed_row_carries_the_clock_reading_of_its_last_observation() {
    let step = std::time::Duration::from_millis(7_000);
    let step_ms = u64::try_from(step.as_millis()).expect("step fits");
    let clock = TestClock::new(std::time::Duration::ZERO);
    let mut fx = fixture_with_clock(
        vec![mount("/mnt/nas/media", "Media", "nas.example", "media")],
        // A second endpoint nothing ever advertises.
        vec![smb_saved("Offline", "quiet.example", "vault")],
        &clock,
    );
    fx.ws
        .set_discovery_probe(Arc::new(FakeDiscovery::with_services(vec![service(
            "NAS",
            SERVICE_TYPE_SMB,
            "nas.example",
            445,
        )])));

    fx.ws.discover_services(5);
    clock.advance(step);
    fx.ws.discover_services(5);

    let saved = window(&fx.ws, NetworkRouteView::SavedConnected, page(0, None));
    let observed = saved
        .rows
        .iter()
        .find(|row| row.host == "nas.example")
        .expect("observed row");
    assert_eq!(observed.observation, ObservationState::FoundNearby);
    assert_eq!(
        observed.observed_at_ms,
        Some(step_ms),
        "the reading is the clock value at the last observation"
    );
    let unobserved = saved
        .rows
        .iter()
        .find(|row| row.host == "quiet.example")
        .expect("saved-only row");
    assert_eq!(unobserved.observation, ObservationState::NotObserved);
    assert_eq!(
        unobserved.observed_at_ms, None,
        "a row with no observation claims no reading"
    );

    let nearby = window(&fx.ws, NetworkRouteView::Nearby, page(0, None));
    assert_eq!(nearby.rows.len(), 1);
    assert_eq!(nearby.rows[0].observed_at_ms, Some(step_ms));
}

// --------------------------------------------- review item 7 (task 3.2)

#[test]
fn a_retained_set_exactly_at_the_cap_drops_nothing_and_is_not_truncated() {
    let exact = MAX_DISCOVERED_LOCATIONS;
    let mut fx = fixture(Vec::new(), Vec::new());
    fx.ws
        .set_discovery_probe(Arc::new(FakeDiscovery::with_services(
            (0..exact)
                .map(|i| {
                    service(
                        &format!("n{i:04}"),
                        SERVICE_TYPE_SMB,
                        &format!("h{i:04}.example"),
                        445,
                    )
                })
                .collect(),
        )));
    fx.ws.discover_services(5);

    let window = window(&fx.ws, NetworkRouteView::Nearby, page(0, Some(0)));
    assert_eq!(
        window.retained_total as usize, exact,
        "every row is retained"
    );
    assert!(
        !window.truncated,
        "a full-but-complete source drops nothing and must not claim truncation"
    );
}
