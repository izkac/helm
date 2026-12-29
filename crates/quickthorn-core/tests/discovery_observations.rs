//! workspace-network-browser task 3.3: shared bounded discovery status,
//! observation timestamps, coalesced refresh and view-scoped stop.
//!
//! No wall-clock sleeps and no timing assertions: time is a stepped
//! [`quickthorn_testkit::TestClock`], and concurrency is driven by an explicit gate.
#![allow(clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use quickthorn_api::{CatalogueQuery, CatalogueResult, NetworkRouteView};
use quickthorn_core::{
    ConnectionKind, ConnectionStore, ContinuousDiscoveryOptions, DiscoveryCompletion,
    DiscoveryRoundStatus, SavedConnection, SubscriberId, Workspace,
};
use quickthorn_platform::discovery::{
    DiscoveredService, DiscoveryError, DiscoveryProbe, DiscoverySnapshot, FakeDiscovery,
    SERVICE_TYPE_SFTP_SSH, SERVICE_TYPE_SMB,
};
use quickthorn_testkit::{FakeVfs, TestClock};
use quickthorn_vfs::{MountTable, VPath};

const ALICE: SubscriberId = SubscriberId(1);
const BOB: SubscriberId = SubscriberId(2);
const STEP: Duration = Duration::from_millis(5_000);

/// Blocks inside `browse` until the test opens the gate, so a second request
/// is guaranteed to arrive while the first round is still pending.
struct GatedDiscovery {
    entered: Sender<()>,
    gate: Mutex<Receiver<()>>,
    snapshot: DiscoverySnapshot,
    calls: Arc<AtomicUsize>,
}

impl DiscoveryProbe for GatedDiscovery {
    fn browse(&self, _timeout: Duration) -> DiscoverySnapshot {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let _ = self.entered.send(());
        let gate = self.gate.lock().unwrap_or_else(|p| p.into_inner());
        let _ = gate.recv();
        self.snapshot.clone()
    }
}

struct Gate {
    entered: Receiver<()>,
    release: Sender<()>,
    calls: Arc<AtomicUsize>,
}

fn gated(snapshot: DiscoverySnapshot) -> (Arc<GatedDiscovery>, Gate) {
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let calls = Arc::new(AtomicUsize::new(0));
    let probe = Arc::new(GatedDiscovery {
        entered: entered_tx,
        gate: Mutex::new(release_rx),
        snapshot,
        calls: Arc::clone(&calls),
    });
    (
        probe,
        Gate {
            entered: entered_rx,
            release: release_tx,
            calls,
        },
    )
}

fn workspace() -> Workspace {
    workspace_with_clock(&TestClock::new(Duration::ZERO))
}

fn workspace_with_clock(clock: &TestClock) -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::root(), Arc::new(FakeVfs::builder().dir("/").build()));
    Workspace::new_with_clock(
        mounts,
        VPath::root(),
        VPath::root(),
        Arc::new(clock.clone()),
    )
    .expect("workspace")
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

fn browse_failed(service_type: &str) -> DiscoveryError {
    DiscoveryError::BrowseFailed {
        service_type: service_type.to_owned(),
        reason: "helper is not installed".to_owned(),
    }
}

/// Bounded wait for one subscriber's completion. Not a timing assertion: the
/// deadline only stops a hung test from running forever.
fn wait_completion(ws: &mut Workspace, subscriber: SubscriberId) -> DiscoveryCompletion {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(completion) = ws.take_discovery_completion(subscriber) {
            return completion;
        }
        assert!(
            Instant::now() < deadline,
            "no discovery completion reached {subscriber:?}"
        );
        std::thread::yield_now();
    }
}

/// Bounded wait for one host to reach the shared retained observations.
fn wait_for_retained_host(ws: &Workspace, host: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ws
        .discovery_observations()
        .retained
        .iter()
        .any(|seen| seen.candidate.host.contains(host))
    {
        assert!(Instant::now() < deadline, "{host} never reached the cache");
        std::thread::yield_now();
    }
}

#[test]
fn a_successful_empty_round_completes_without_claiming_the_network_is_offline() {
    let mut ws = workspace();
    ws.set_discovery_probe(Arc::new(FakeDiscovery::new()));
    ws.request_discovery_refresh(ALICE).expect("refresh");
    let completion = wait_completion(&mut ws, ALICE);

    match completion.status {
        DiscoveryRoundStatus::Complete { empty, .. } => assert!(empty, "empty success"),
        other => panic!("expected a complete empty round, got {other:?}"),
    }
    let observations = ws.discovery_observations();
    assert!(observations.retained.is_empty());
    assert_eq!(observations.status, completion.status);
}

#[test]
fn no_filter_matches_is_distinct_from_a_complete_empty_round() {
    let mut ws = workspace();
    let dir = tempfile::tempdir().expect("tempdir");
    let store = ConnectionStore::at(dir.path().join("connections.toml"));
    store
        .save(SavedConnection {
            id: String::new(),
            nickname: "Media".to_owned(),
            kind: ConnectionKind::Smb,
            host: "nas.example".to_owned(),
            port: 0,
            username: String::new(),
            remote_root: None,
            share: Some("media".to_owned()),
            auto_reconnect: false,
            auth: Default::default(),
        })
        .expect("save");
    ws.set_connection_store(store);
    ws.set_discovery_probe(Arc::new(FakeDiscovery::new()));
    ws.request_discovery_refresh(ALICE).expect("refresh");
    wait_completion(&mut ws, ALICE);

    let CatalogueResult::Window(window) = ws
        .network_catalogue(
            NetworkRouteView::SavedConnected,
            &CatalogueQuery {
                offset: 0,
                len: None,
                filter: "no-such-endpoint".to_owned(),
                generation: None,
            },
        )
        .expect("catalogue")
    else {
        panic!("unexpected re-anchor");
    };
    assert_eq!(window.matched_total, 0, "the filter matches nothing");
    assert!(
        window.retained_total > 0,
        "but the catalogue itself is not empty"
    );
    assert!(
        matches!(
            ws.discovery_observations().status,
            DiscoveryRoundStatus::Complete { empty: true, .. }
        ),
        "discovery's empty round is a separate fact"
    );
}

#[test]
fn a_partial_round_keeps_earlier_rows_and_names_the_failing_service_type() {
    let mut ws = workspace();
    let first = vec![
        service("Atheneum", SERVICE_TYPE_SMB, "atheneum.local", 445),
        service("Shell", SERVICE_TYPE_SFTP_SSH, "shell.local", 22),
    ];
    let expected_retained = first.len();
    ws.set_discovery_probe(Arc::new(FakeDiscovery::scripted(vec![
        DiscoverySnapshot {
            services: first,
            errors: Vec::new(),
        },
        DiscoverySnapshot {
            services: vec![service("Shell", SERVICE_TYPE_SFTP_SSH, "shell.local", 22)],
            errors: vec![browse_failed(SERVICE_TYPE_SMB)],
        },
    ])));

    ws.request_discovery_refresh(ALICE).expect("first round");
    wait_completion(&mut ws, ALICE);
    assert_eq!(
        ws.discovery_observations().retained.len(),
        expected_retained
    );

    ws.request_discovery_refresh(ALICE).expect("second round");
    let completion = wait_completion(&mut ws, ALICE);
    match &completion.status {
        DiscoveryRoundStatus::Partial { errors, .. } => {
            assert_eq!(errors, &vec![browse_failed(SERVICE_TYPE_SMB)]);
        }
        other => panic!("expected a partial round, got {other:?}"),
    }
    let observations = ws.discovery_observations();
    assert_eq!(
        observations.retained.len(),
        expected_retained,
        "successful rows survive the partial failure"
    );
    let smb = observations
        .retained
        .iter()
        .find(|seen| seen.candidate.host.contains("atheneum"))
        .expect("retained SMB row");
    assert!(
        smb.last_seen_round < observations.round,
        "the failed type's row is previously seen, not re-observed"
    );
}

#[test]
fn an_unavailable_helper_is_distinct_from_a_complete_empty_round() {
    let mut ws = workspace();
    let errors = vec![
        browse_failed(SERVICE_TYPE_SMB),
        browse_failed(SERVICE_TYPE_SFTP_SSH),
    ];
    ws.set_discovery_probe(Arc::new(FakeDiscovery::with_services_and_errors(
        Vec::new(),
        errors.clone(),
    )));
    ws.request_discovery_refresh(ALICE).expect("refresh");
    let completion = wait_completion(&mut ws, ALICE);

    match &completion.status {
        DiscoveryRoundStatus::Unavailable { reason, .. } => {
            assert!(!reason.trim().is_empty(), "an actionable reason");
        }
        other => panic!("expected an unavailable helper, got {other:?}"),
    }
    assert!(ws.discovery_observations().retained.is_empty());
}

#[test]
fn two_refresh_requests_share_one_bounded_round() {
    let mut ws = workspace();
    let (probe, gate) = gated(DiscoverySnapshot {
        services: vec![service("Atheneum", SERVICE_TYPE_SMB, "atheneum.local", 445)],
        errors: Vec::new(),
    });
    ws.set_discovery_probe(probe);

    ws.request_discovery_refresh(ALICE).expect("first request");
    gate.entered
        .recv_timeout(Duration::from_secs(10))
        .expect("round started");
    assert!(matches!(
        ws.discovery_observations().status,
        DiscoveryRoundStatus::Looking { .. }
    ));

    // Arrives while the round is pending: it must join, not start a second probe.
    ws.request_discovery_refresh(BOB).expect("joining request");
    let _ = gate.release.send(());

    let alice = wait_completion(&mut ws, ALICE);
    let bob = wait_completion(&mut ws, BOB);
    assert_eq!(alice.round, bob.round, "both saw the same round");
    assert_eq!(gate.calls.load(Ordering::SeqCst), 1, "one probe call only");
    assert_eq!(ws.discovery_observations().retained.len(), 1);
}

#[test]
fn one_subscriber_stops_without_cancelling_the_round_for_the_other() {
    let mut ws = workspace();
    let (probe, gate) = gated(DiscoverySnapshot {
        services: vec![service("Atheneum", SERVICE_TYPE_SMB, "atheneum.local", 445)],
        errors: Vec::new(),
    });
    ws.set_discovery_probe(probe);

    ws.request_discovery_refresh(ALICE).expect("alice");
    gate.entered
        .recv_timeout(Duration::from_secs(10))
        .expect("round started");
    ws.request_discovery_refresh(BOB).expect("bob joins");
    ws.stop_discovery_interest(BOB);
    let _ = gate.release.send(());

    let alice = wait_completion(&mut ws, ALICE);
    assert!(matches!(
        alice.status,
        DiscoveryRoundStatus::Complete { empty: false, .. }
    ));
    assert_eq!(
        ws.take_discovery_completion(BOB),
        None,
        "the stopped view must not act on a completion it abandoned"
    );
    assert_eq!(
        ws.discovery_observations().retained.len(),
        1,
        "the round still landed for everyone else"
    );
    assert_eq!(gate.calls.load(Ordering::SeqCst), 1);
}

#[test]
fn observation_timestamps_follow_the_workspace_clock() {
    let clock = TestClock::new(Duration::ZERO);
    let mut ws = workspace_with_clock(&clock);
    ws.set_discovery_probe(Arc::new(FakeDiscovery::scripted(vec![
        DiscoverySnapshot {
            services: vec![service("Atheneum", SERVICE_TYPE_SMB, "atheneum.local", 445)],
            errors: Vec::new(),
        },
        DiscoverySnapshot {
            services: vec![
                service("Atheneum", SERVICE_TYPE_SMB, "atheneum.local", 445),
                service("Shell", SERVICE_TYPE_SFTP_SSH, "shell.local", 22),
            ],
            errors: Vec::new(),
        },
    ])));

    ws.request_discovery_refresh(ALICE).expect("first round");
    wait_completion(&mut ws, ALICE);
    let first = ws.discovery_observations();
    let atheneum_first = first
        .retained
        .iter()
        .find(|seen| seen.candidate.host.contains("atheneum"))
        .expect("atheneum")
        .clone();

    let step = u64::try_from(STEP.as_millis()).expect("step fits");
    clock.advance(STEP);
    ws.request_discovery_refresh(ALICE).expect("second round");
    wait_completion(&mut ws, ALICE);
    let second = ws.discovery_observations();

    let atheneum = second
        .retained
        .iter()
        .find(|seen| seen.candidate.host.contains("atheneum"))
        .expect("atheneum");
    assert_eq!(atheneum.first_seen_ms, atheneum_first.first_seen_ms);
    assert_eq!(
        atheneum.last_seen_ms,
        atheneum_first.last_seen_ms + step,
        "a re-observation advances only last seen"
    );
    let shell = second
        .retained
        .iter()
        .find(|seen| seen.candidate.host.contains("shell"))
        .expect("shell");
    assert_eq!(shell.first_seen_ms, shell.last_seen_ms);
    assert_eq!(shell.first_seen_ms, atheneum_first.first_seen_ms + step);
    match second.status {
        DiscoveryRoundStatus::Complete { at_ms, empty } => {
            assert!(!empty);
            assert_eq!(at_ms, atheneum_first.first_seen_ms + step);
        }
        other => panic!("expected a complete round, got {other:?}"),
    }
}

// --------------------------------------------- review items 2 and 4 (task 3.3)

#[test]
fn a_continuous_round_cannot_complete_or_reset_an_explicit_refresh() {
    let clock = TestClock::new(Duration::ZERO);
    let mut ws = workspace_with_clock(&clock);
    // The shared worker and the explicit refresh get separate gated probes, so
    // the two rounds are individually releasable and individually countable.
    let (background, background_gate) = gated(DiscoverySnapshot {
        services: vec![service(
            "Background",
            SERVICE_TYPE_SFTP_SSH,
            "background.local",
            22,
        )],
        errors: Vec::new(),
    });
    ws.set_discovery_probe(background);
    ws.start_continuous_discovery(ContinuousDiscoveryOptions {
        browse_timeout: Duration::from_millis(1),
        refresh_interval: Duration::from_secs(3_600),
        event_debounce: Duration::from_millis(1),
    })
    .expect("continuous worker");
    background_gate
        .entered
        .recv_timeout(Duration::from_secs(10))
        .expect("the worker started its round");

    let (explicit, explicit_gate) = gated(DiscoverySnapshot {
        services: vec![service("Atheneum", SERVICE_TYPE_SMB, "atheneum.local", 445)],
        errors: Vec::new(),
    });
    ws.set_discovery_probe(explicit);
    ws.request_discovery_refresh(ALICE).expect("alice");
    explicit_gate
        .entered
        .recv_timeout(Duration::from_secs(10))
        .expect("the explicit round started");
    assert!(matches!(
        ws.discovery_observations().status,
        DiscoveryRoundStatus::Looking { .. }
    ));

    // The background round lands while the explicit one is still in flight.
    let _ = background_gate.release.send(());
    wait_for_retained_host(&ws, "background.local");

    assert!(
        matches!(
            ws.discovery_observations().status,
            DiscoveryRoundStatus::Looking { .. }
        ),
        "a background round must not reset the explicit round's Looking status"
    );
    assert_eq!(
        ws.take_discovery_completion(ALICE),
        None,
        "a background round is not a completion Alice asked for"
    );

    // Still pending, so a second request joins instead of probing again.
    ws.request_discovery_refresh(BOB).expect("bob joins");
    let _ = explicit_gate.release.send(());
    let alice = wait_completion(&mut ws, ALICE);
    let bob = wait_completion(&mut ws, BOB);
    assert_eq!(alice.round, bob.round, "both saw the same explicit round");
    assert_eq!(
        explicit_gate.calls.load(Ordering::SeqCst),
        1,
        "one explicit probe call for two requests"
    );
    let retained = ws.discovery_observations().retained;
    assert_eq!(
        retained.len(),
        2,
        "both rounds' observations are retained: {retained:#?}"
    );
}

#[test]
fn a_round_where_every_browse_failed_is_unavailable_even_with_retained_rows() {
    let mut ws = workspace();
    ws.set_discovery_probe(Arc::new(FakeDiscovery::scripted(vec![
        DiscoverySnapshot {
            services: vec![service("Atheneum", SERVICE_TYPE_SMB, "atheneum.local", 445)],
            errors: Vec::new(),
        },
        DiscoverySnapshot {
            services: Vec::new(),
            errors: vec![
                browse_failed(SERVICE_TYPE_SMB),
                browse_failed(SERVICE_TYPE_SFTP_SSH),
            ],
        },
    ])));

    ws.request_discovery_refresh(ALICE).expect("good round");
    wait_completion(&mut ws, ALICE);
    let retained_before = ws.discovery_observations().retained.len();
    assert_eq!(retained_before, 1);

    ws.request_discovery_refresh(ALICE).expect("failing round");
    let completion = wait_completion(&mut ws, ALICE);
    match &completion.status {
        DiscoveryRoundStatus::Unavailable { reason, .. } => {
            assert!(!reason.trim().is_empty(), "an actionable reason");
        }
        other => panic!("every browse failed, so this is not {other:?}"),
    }
    let observations = ws.discovery_observations();
    assert_eq!(
        observations.retained.len(),
        retained_before,
        "known rows stay retained as previously seen"
    );
    assert!(observations.retained[0].last_seen_round < observations.round);
}
