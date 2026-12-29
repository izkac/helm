//! workspace-network-connections task 4.1 — the attempt/record API surface as
//! a caller actually reaches it.
//!
//! Everything here goes through `quickthorn_core::dispatch`'
//! [`handle_query`]/`Command::Execute` — the same entry point `quickthorn-cli`, the
//! desktop shell and the TUI use — so these tests prove wiring, not just that
//! a type exists:
//!
//! - the attempt query answers real registry state (typed stages, the settled
//!   half, the subject-less absence case);
//! - the bounded window is refused *before* anything is allocated;
//! - the three capacity/stale refusals are typed `ApiErrorKind`s;
//! - a stale generation answers with a re-anchoring snapshot, not an error;
//! - the two optional-on-record `connections.update` fields really clear;
//! - a save's store-assigned id is observable;
//! - every attempt-originated display string is sanitized;
//! - the registry publishes an invalidation event naming its generation.

#![allow(clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::{
    ApiErrorKind, Command, ConnectionAttemptAction, ConnectionAttemptStage,
    ConnectionAttemptsResult, ConnectionKind as ApiConnectionKind, KeychainOutcome,
    LocationAvailability, Query, QueryResult, SaveOutcome,
};
use quickthorn_core::{build_registry, ConnectionStore, PaneSide, Workspace};
use quickthorn_core::{handle_command, handle_query};
use quickthorn_platform::drives::{
    DriveAccess, DriveCache, DriveEntry, DriveProbe, DriveSnapshot, VolumeKind,
};
use quickthorn_platform::opener::{FakeOpener, OpenerError, SystemOpener};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, VPath};
use serde_json::json;

fn vp(s: &str) -> VPath {
    VPath::parse(s).expect("valid test path")
}

fn mounts(vfs: FakeVfs) -> MountTable {
    let mut table = MountTable::new();
    table.mount(VPath::from_segments(Vec::new()), Arc::new(vfs));
    table
}

fn wait_complete(ws: &Workspace, side: PaneSide) {
    let session = ws
        .column(side)
        .active()
        .file()
        .expect("file fixture")
        .session();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !session.is_complete() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(session.is_complete(), "fixture listing never completed");
}

fn entry(root: &str, label: &str, kind: VolumeKind) -> DriveEntry {
    DriveEntry {
        root: PathBuf::from(root),
        label: label.to_owned(),
        kind,
        media: quickthorn_platform::drives::MediaKind::Unknown,
        access: DriveAccess::Unknown,
        total_bytes: None,
        available_bytes: None,
        smb_identity: quickthorn_platform::drives::SmbIdentity::from_gvfs_root(Path::new(root))
            .or_else(|| {
                root.strip_prefix("/mnt/").and_then(|source| {
                    quickthorn_platform::drives::SmbIdentity::from_unc(&format!("//{source}"))
                })
            }),
    }
}

struct FixedProbe {
    snapshot: DriveSnapshot,
    calls: AtomicUsize,
}

impl DriveProbe for FixedProbe {
    fn probe(&self) -> DriveSnapshot {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.snapshot.clone()
    }
}

fn system_probe() -> FixedProbe {
    FixedProbe {
        snapshot: DriveSnapshot {
            entries: vec![entry("/", "/", VolumeKind::System)],
            errors: Vec::new(),
        },
        calls: AtomicUsize::new(0),
    }
}

fn workspace_with_drives(vfs: FakeVfs, left: &str, right: &str, drives: DriveCache) -> Workspace {
    let ws =
        Workspace::new_with_drives(mounts(vfs), vp(left), vp(right), drives).expect("workspace");
    wait_complete(&ws, PaneSide::Left);
    wait_complete(&ws, PaneSide::Right);
    ws
}

fn plain_workspace() -> Workspace {
    let vfs = FakeVfs::builder().dir("/").dir("/home").build();
    workspace_with_drives(
        vfs,
        "/home",
        "/home",
        DriveCache::new(Box::new(system_probe())),
    )
}

/// A [`SystemOpener`] whose SMB mount blocks until [`PendingOpener::release_all`]
/// is called, so an attempt stays genuinely in flight while a test reads it.
///
/// `FakeOpener` settles immediately, which is what the terminal-outcome tests
/// want; this one exists for the pending/overflow tests, where a completed
/// worker would be the wrong fixture.
#[derive(Default)]
struct PendingOpener {
    /// `None` = nothing is being held. `Some(generation)` = the next wait
    /// blocks until the generation changes.
    release: std::sync::Mutex<u64>,
    gate: std::sync::Condvar,
    invokes: AtomicUsize,
}

impl PendingOpener {
    fn new() -> Self {
        Self::default()
    }

    fn invokes(&self) -> usize {
        self.invokes.load(Ordering::SeqCst)
    }

    /// Unblock every waiting invoke.
    fn release_all(&self) {
        let mut released = self.release.lock().expect("release lock");
        *released = released.wrapping_add(1);
        self.gate.notify_all();
    }
}

impl SystemOpener for PendingOpener {
    fn open(&self, _path: &Path) -> Result<(), OpenerError> {
        Ok(())
    }

    fn open_url(&self, _url: &str) -> Result<(), OpenerError> {
        Ok(())
    }

    fn invoke_wait(&self, _argv: &[String], _budget: Duration) -> Result<(), OpenerError> {
        self.invokes.fetch_add(1, Ordering::SeqCst);
        let armed = *self.release.lock().expect("release lock");
        let guard = self.release.lock().expect("release lock");
        // Covers the bounded-wait contract: a real attempt's budget expires
        // eventually, but the test always releases first.
        let _guard = self
            .gate
            .wait_timeout_while(guard, Duration::from_secs(30), |current| *current == armed)
            .expect("release lock");
        Err(OpenerError::Refused {
            path: "/mnt/fixture".to_owned(),
            reason: "the fixture released the mount wait".to_owned(),
        })
    }

    fn mount_smb_url(&self, url: &str, budget: Duration) -> Result<(), OpenerError> {
        self.invoke_wait(&[url.to_owned()], budget)
    }
}

/// Like [`blocking_smb_workspace`], but its drive cache lists
/// `MAX_CONNECTION_ATTEMPT_PENDING` distinct hosts so each attempt is its own
/// endpoint (and therefore its own pending group).
fn many_endpoint_smb_workspace(host: &str, share: &str) -> (Workspace, Arc<PendingOpener>) {
    let probe = FixedProbe {
        snapshot: DriveSnapshot {
            entries: std::iter::once(entry("/", "/", VolumeKind::System))
                .chain(
                    (0..quickthorn_api::MAX_CONNECTION_ATTEMPT_PENDING).map(|index| {
                        let root = format!("/mnt/{host}-{index}/{share}");
                        entry(&root, &format!("{host}-{index}"), VolumeKind::Network)
                    }),
                )
                .collect(),
            errors: Vec::new(),
        },
        calls: AtomicUsize::new(0),
    };
    let mut builder = FakeVfs::builder().dir("/").dir("/home").dir("/mnt");
    for index in 0..quickthorn_api::MAX_CONNECTION_ATTEMPT_PENDING {
        builder = builder.dir(&format!("/mnt/{host}-{index}"));
        builder = builder.dir(&format!("/mnt/{host}-{index}/{share}"));
    }
    let mut ws = workspace_with_drives(
        builder.build(),
        "/home",
        "/home",
        DriveCache::new(Box::new(probe)),
    );
    let opener = Arc::new(PendingOpener::new());
    ws.set_system_opener(Arc::clone(&opener) as Arc<dyn SystemOpener>);
    (ws, opener)
}

/// A workspace whose SMB mount *blocks* in the opener, so attempts stay
/// pending for as long as a test needs.
fn blocking_smb_workspace(host: &str, share: &str) -> (Workspace, Arc<PendingOpener>) {
    let matching_root = format!("/mnt/{host}/{share}");
    let probe = FixedProbe {
        snapshot: DriveSnapshot {
            entries: vec![
                entry("/", "/", VolumeKind::System),
                entry(&matching_root, host, VolumeKind::Network),
            ],
            errors: Vec::new(),
        },
        calls: AtomicUsize::new(0),
    };
    let vfs = FakeVfs::builder()
        .dir("/")
        .dir("/home")
        .dir("/mnt")
        .dir(&format!("/mnt/{host}"))
        .dir(&matching_root)
        .build();
    let mut ws = workspace_with_drives(vfs, "/home", "/home", DriveCache::new(Box::new(probe)));
    let _ = ws.list_locations(true);
    let opener = Arc::new(PendingOpener::new());
    // The first invoke blocks; the release channel is armed before any begin.
    ws.set_system_opener(Arc::clone(&opener) as Arc<dyn SystemOpener>);
    (ws, opener)
}

fn wait_for_pending_invokes(opener: &PendingOpener, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while opener.invokes() < count && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(
        opener.invokes() >= count,
        "fixture: the OS helper was never invoked"
    );
}

fn query(ws: &mut Workspace, q: Query) -> Result<QueryResult, quickthorn_api::ApiError> {
    let registry = build_registry().expect("registry");
    let keymap = quickthorn_core::default_keymap().expect("keymap");
    handle_query(Some(ws), &registry, &keymap, q)
}

fn command(
    ws: &mut Workspace,
    id: &str,
    args: serde_json::Value,
) -> Result<(), quickthorn_api::ApiError> {
    let registry = build_registry().expect("registry");
    handle_command(
        ws,
        &registry,
        Command::Execute {
            binding_chord: None,
            id: id.to_owned(),
            args,
        },
    )
    .map(|_| ())
}

fn attempt_page(
    ws: &mut Workspace,
    window: quickthorn_api::ConnectionAttemptWindow,
) -> ConnectionAttemptsResult {
    match query(ws, Query::ConnectionAttempts { query: window }).expect("attempt window query") {
        QueryResult::ConnectionAttempts(result) => result,
        other => panic!("expected QueryResult::ConnectionAttempts, got {other:?}"),
    }
}

fn one_attempt(
    ws: &mut Workspace,
    attempt: u64,
    generation: Option<u64>,
) -> Option<quickthorn_api::ConnectionAttemptSnapshot> {
    match query(
        ws,
        Query::ConnectionAttempt {
            attempt,
            generation,
        },
    )
    .expect("attempt query")
    {
        QueryResult::ConnectionAttempt(snapshot) => snapshot,
        other => panic!("expected QueryResult::ConnectionAttempt, got {other:?}"),
    }
}

/// Drain every pending attempt-registry invalidation, ignoring other events.
fn attempt_events(events: &quickthorn_core::EventSubscription) -> Vec<u64> {
    events
        .drain()
        .into_iter()
        .filter_map(|tagged| match quickthorn_core::to_api_event(tagged) {
            Some(quickthorn_api::Event::ConnectionAttemptsChanged { generation }) => {
                Some(generation)
            }
            _ => None,
        })
        .collect()
}

// --------------------------------------------------------------- attempts ---

/// A pending attempt is observable with its typed stage, its non-secret
/// endpoint, and its subscriber count — and it settles into a terminal record
/// whose failure is typed rather than a message to parse.
#[test]
fn pending_and_settled_attempts_are_observable_through_the_wire_query() {
    let host = "nas.local";
    let share = "Public";
    let (mut ws, opener) = blocking_smb_workspace(host, share);

    command(
        &mut ws,
        "connections.attempt.begin",
        json!({ "attempt": 4, "kind": "smb", "host": host, "share": share }),
    )
    .expect("begin must be wired");
    wait_for_pending_invokes(&opener, 1);

    let pending = one_attempt(&mut ws, 4, None).expect("the pending attempt must be readable");
    assert_eq!(
        pending.attempt, 4,
        "the answer names the attempt asked about"
    );
    assert_eq!(
        pending.endpoint.host, host,
        "the endpoint context must survive to the wire"
    );
    assert_eq!(pending.endpoint.share.as_deref(), Some(share));
    assert_eq!(
        pending.action,
        ConnectionAttemptAction::ConnectAndOpen,
        "the attempt reports what it was asked to do"
    );
    assert!(
        pending.terminal.is_none(),
        "a pending attempt has no terminal half yet: {pending:?}"
    );
    let pending_half = pending.pending.expect("the pending half must be present");
    assert!(
        pending_half.subscribers >= 1,
        "a pending attempt reports its subscribers, got {pending_half:?}"
    );
    assert!(
        matches!(
            pending.stage,
            ConnectionAttemptStage::AwaitingOs
                | ConnectionAttemptStage::Validating
                | ConnectionAttemptStage::Authenticating
                | ConnectionAttemptStage::Opening
                | ConnectionAttemptStage::LocatingMount
        ),
        "an in-flight SMB attempt reports a live typed stage, got {:?}",
        pending.stage
    );

    // Releasing the opener lets the attempt settle. This fixture's drive
    // cache lists the requested mount, so the connect half succeeds and the
    // terminal record is what carries that fact.
    opener.release_all();
    let _ = ws.settle_pending_attempts(Duration::from_secs(5));
    let settled = one_attempt(&mut ws, 4, None).expect("the settled attempt must stay readable");
    assert_eq!(
        settled.stage,
        ConnectionAttemptStage::Finished,
        "a settled attempt is in the terminal stage"
    );
    assert!(
        settled.pending.is_none(),
        "a settled attempt has no pending half: {settled:?}"
    );
    let connection = settled
        .terminal
        .as_ref()
        .expect("the terminal half must be present")
        .connection
        .clone();
    match connection {
        quickthorn_api::ConnectionOutcome::Connected { location } => {
            assert!(
                !location.is_empty(),
                "a connected attempt names the location a caller can open"
            );
            assert!(
                ws.list_locations(false)
                    .iter()
                    .any(|registered| registered.id == location),
                "the connect half must name a location the workspace really registered"
            );
        }
        quickthorn_api::ConnectionOutcome::Failed {
            failure, reason, ..
        } => {
            assert!(
                !reason.is_empty(),
                "a typed failure ({failure:?}) still explains itself in sanitized text"
            );
        }
    }
    // The four halves stay separate: an attempt with no captured pane reports
    // "nothing to open" rather than claiming it navigated.
    let terminal = settled
        .terminal
        .expect("the terminal half must still be present");
    assert_eq!(
        terminal.open,
        quickthorn_api::ConnectionAttemptOpen::NotRequested,
        "no pane was named, so the open half must say so"
    );
    assert!(
        terminal.save.is_none(),
        "no save was requested, so the save half must be absent, got {:?}",
        terminal.save
    );

    // An id nobody ever admitted is absence on the single-attempt read, not an
    // error — a settled-and-evicted attempt is a normal polling outcome.
    assert!(
        one_attempt(&mut ws, 9_999, None).is_none(),
        "an unknown attempt id answers with absence"
    );
}

/// Two begins with the same endpoint and pane capture share one transport, so
/// the observer count rises without a second OS call — proven through the
/// query rather than through core internals.
#[test]
fn subscribing_to_a_pending_attempt_is_observable_and_bounded_by_its_cap() {
    let host = "nas.local";
    let share = "Public";
    let (mut ws, opener) = blocking_smb_workspace(host, share);
    command(
        &mut ws,
        "connections.attempt.begin",
        json!({ "attempt": 1, "kind": "smb", "host": host, "share": share }),
    )
    .expect("begin must be wired");
    wait_for_pending_invokes(&opener, 1);

    let before = one_attempt(&mut ws, 1, None)
        .and_then(|snapshot| snapshot.pending)
        .expect("pending half")
        .subscribers;
    let answer = match query(&mut ws, Query::ConnectionAttemptSubscribe { attempt: 1 })
        .expect("subscribe must be wired")
    {
        QueryResult::ConnectionAttemptSubscribers { subscribers } => subscribers,
        other => panic!("expected ConnectionAttemptSubscribers, got {other:?}"),
    };
    assert_eq!(
        answer,
        before + 1,
        "the subscribe answer must count the new subscriber, not repeat the old count"
    );
    assert_eq!(
        one_attempt(&mut ws, 1, None)
            .and_then(|snapshot| snapshot.pending)
            .expect("pending half")
            .subscribers,
        answer,
        "the query and the subscribe answer must agree on the same registry state"
    );

    // The cap is real: the 33rd subscriber is refused with its own typed kind
    // rather than silently sharing the transport with unbounded fan-out.
    loop {
        match query(&mut ws, Query::ConnectionAttemptSubscribe { attempt: 1 }) {
            Ok(QueryResult::ConnectionAttemptSubscribers { subscribers }) => {
                assert!(
                    subscribers <= quickthorn_api::MAX_CONNECTION_ATTEMPT_SUBSCRIBERS as u64,
                    "a subscriber under the cap must be admitted, got {subscribers}"
                );
            }
            Ok(other) => panic!("expected ConnectionAttemptSubscribers, got {other:?}"),
            Err(err) => {
                assert_eq!(
                    err.kind,
                    ApiErrorKind::ConnectionAttemptSubscriberLimit {
                        attempt: 1,
                        limit: quickthorn_api::MAX_CONNECTION_ATTEMPT_SUBSCRIBERS,
                    },
                    "the subscriber overflow must be its own typed kind: {err:?}"
                );
                break;
            }
        }
    }
    opener.release_all();
    let _ = ws.settle_pending_attempts(Duration::from_secs(5));
}

/// The spec's `Oversized terminal window` scenario: 129 requested attempts
/// earn a typed bound error, and nothing is allocated for the request.
#[test]
fn an_oversize_attempt_window_is_refused_with_the_typed_bound() {
    let mut ws = plain_workspace();
    let err = query(
        &mut ws,
        Query::ConnectionAttempts {
            query: quickthorn_api::ConnectionAttemptWindow {
                offset: 0,
                len: Some(quickthorn_api::CONNECTION_ATTEMPT_MAX_WINDOW + 1),
                generation: None,
            },
        },
    )
    .expect_err("a window over the cap must be refused");
    assert_eq!(
        err.kind,
        ApiErrorKind::WindowLenExceeded {
            requested: quickthorn_api::CONNECTION_ATTEMPT_MAX_WINDOW + 1,
            max: quickthorn_api::CONNECTION_ATTEMPT_MAX_WINDOW,
        },
        "the refusal must be the typed bound, not text: {err:?}"
    );
    assert!(
        ws.connection_attempts().retained_count() == 0,
        "a refused window must not have materialised any attempt records"
    );

    // Exactly the cap is accepted, so the bound is the boundary it claims.
    let accepted = attempt_page(
        &mut ws,
        quickthorn_api::ConnectionAttemptWindow {
            offset: 0,
            len: Some(quickthorn_api::CONNECTION_ATTEMPT_MAX_WINDOW),
            generation: None,
        },
    );
    match accepted {
        ConnectionAttemptsResult::Window(window) => {
            assert_eq!(window.len, quickthorn_api::CONNECTION_ATTEMPT_MAX_WINDOW);
            assert!(
                window.terminal.len() <= quickthorn_api::CONNECTION_ATTEMPT_MAX_WINDOW as usize,
                "the answer never exceeds the requested window"
            );
        }
        other => panic!("expected the accepted window, got {other:?}"),
    }
}

/// Admission is bounded and refuses with a typed condition a frontend can wait
/// out — never an eviction of in-flight work, never a string.
#[test]
fn admission_overflow_is_a_typed_busy_refusal() {
    let (mut ws, opener) = many_endpoint_smb_workspace("nas.local", "Public");

    for attempt in 1..=quickthorn_api::MAX_CONNECTION_ATTEMPT_PENDING as u64 {
        // A distinct host per attempt: two begins that share an endpoint and
        // auth context coalesce onto ONE pending group by design, so a
        // same-endpoint loop could never fill the admission cap.
        let host = format!("nas-{attempt}.local");
        command(
            &mut ws,
            "connections.attempt.begin",
            json!({ "attempt": attempt, "kind": "smb", "host": host, "share": "Public" }),
        )
        .expect("every admission under the cap must succeed");
    }
    assert_eq!(
        ws.connection_attempts().pending_count(),
        quickthorn_api::MAX_CONNECTION_ATTEMPT_PENDING as usize,
        "fixture: the registry must really be full"
    );

    let err = command(
        &mut ws,
        "connections.attempt.begin",
        json!({
            "attempt": quickthorn_api::MAX_CONNECTION_ATTEMPT_PENDING as u64 + 1,
            "kind": "smb",
            "host": "nas-33.local",
            "share": "Public",
        }),
    )
    .expect_err("the 33rd admission must be refused");
    assert_eq!(
        err.kind,
        ApiErrorKind::Busy {
            limit: quickthorn_api::MAX_CONNECTION_ATTEMPT_PENDING,
        },
        "admission overflow must be the typed Busy condition: {err:?}"
    );
    assert_eq!(
        ws.connection_attempts().pending_count(),
        quickthorn_api::MAX_CONNECTION_ATTEMPT_PENDING as usize,
        "a refused admission must not evict pending work"
    );
    opener.release_all();
    let _ = ws.settle_pending_attempts(Duration::from_secs(5));
}

/// A second, incompatible mutation of one endpoint is refused with its own
/// typed kind: the registry is not full, this endpoint is serialized, so
/// reporting the admission cap would name a limit that was never reached.
#[test]
fn an_incompatible_second_mutation_of_one_endpoint_is_its_own_typed_busy() {
    let host = "nas.local";
    let share = "Public";
    let (mut ws, opener) = blocking_smb_workspace(host, share);
    command(
        &mut ws,
        "connections.attempt.begin",
        json!({ "attempt": 1, "kind": "smb", "host": host, "share": share }),
    )
    .expect("the first begin must be admitted");
    wait_for_pending_invokes(&opener, 1);

    let err = command(
        &mut ws,
        "connections.attempt.begin",
        json!({
            "attempt": 2,
            "kind": "smb",
            "host": host,
            "share": share,
            "action": "save_only",
            "save": {
                "nickname": "other",
                "kind": "smb",
                "host": host,
                "share": share,
            },
        }),
    )
    .expect_err("an incompatible second mutation of a held endpoint must be refused");
    assert!(
        matches!(
            &err.kind,
            ApiErrorKind::ConnectionAttemptEndpointBusy { endpoint } if endpoint.contains(host)
        ),
        "the endpoint-serialized refusal must be its own kind, not the admission cap: {err:?}"
    );
    assert_eq!(
        ws.connection_attempts().pending_count(),
        1,
        "the refused mutation must not be admitted alongside the held one"
    );
    opener.release_all();
    let _ = ws.settle_pending_attempts(Duration::from_secs(5));
}

/// An idle workspace has an empty, successful attempt window — reading is
/// never an error, and the answer carries the generation a caller pages
/// against.
#[test]
fn an_empty_registry_answers_with_an_empty_window_and_its_generation() {
    let mut ws = plain_workspace();
    let result = attempt_page(&mut ws, quickthorn_api::ConnectionAttemptWindow::default());
    match result {
        ConnectionAttemptsResult::Window(window) => {
            assert!(window.pending.is_empty(), "no attempt was admitted");
            assert!(window.terminal.is_empty(), "no attempt settled");
            assert_eq!(window.pending_total, 0);
            assert_eq!(window.terminal_total, 0);
            assert_eq!(window.offset, 0);
            assert_eq!(
                window.len,
                quickthorn_api::CONNECTION_ATTEMPT_DEFAULT_WINDOW,
                "an omitted len must take the default window"
            );
            assert_eq!(
                window.generation,
                ws.connection_attempts().generation(),
                "the answer's generation must be the registry's own"
            );
        }
        other => panic!("expected an empty window, got {other:?}"),
    }
}

/// A stale generation answers with a re-anchoring snapshot (data), while the
/// current generation is answered with the window — mirroring
/// `CatalogueResult::ReAnchor`.
#[test]
fn a_stale_generation_re_anchors_instead_of_erroring() {
    let host = "nas.local";
    let share = "Public";
    let (mut ws, opener) = blocking_smb_workspace(host, share);
    command(
        &mut ws,
        "connections.attempt.begin",
        json!({ "attempt": 1, "kind": "smb", "host": host, "share": share }),
    )
    .expect("begin must be wired");
    wait_for_pending_invokes(&opener, 1);
    let current = ws.connection_attempts().generation();
    assert!(
        current > 0,
        "fixture: admitting an attempt must move the registry generation"
    );

    // A generation the registry has moved past is not an error.
    let stale = attempt_page(
        &mut ws,
        quickthorn_api::ConnectionAttemptWindow {
            offset: 0,
            len: None,
            generation: Some(current - 1),
        },
    );
    match stale {
        ConnectionAttemptsResult::ReAnchor { generation } => assert_eq!(
            generation, current,
            "the re-anchor must name the generation to page against"
        ),
        other => panic!("a stale generation must re-anchor, got {other:?}"),
    }

    // The current generation answers with the real window.
    let fresh = attempt_page(
        &mut ws,
        quickthorn_api::ConnectionAttemptWindow {
            offset: 0,
            len: None,
            generation: Some(current),
        },
    );
    match fresh {
        ConnectionAttemptsResult::Window(window) => {
            assert_eq!(window.generation, current);
            assert_eq!(window.pending_total, 1, "the pending attempt is reported");
        }
        other => panic!("the current generation must answer with a window, got {other:?}"),
    }
    opener.release_all();
    let _ = ws.settle_pending_attempts(Duration::from_secs(5));
}

/// The single-attempt read carries the registry generation too, so a caller
/// that polled one id can notice it fell behind without a second query.
#[test]
fn the_single_attempt_answer_carries_the_registry_generation() {
    let host = "nas.local";
    let share = "Public";
    let (mut ws, opener) = blocking_smb_workspace(host, share);
    command(
        &mut ws,
        "connections.attempt.begin",
        json!({ "attempt": 1, "kind": "smb", "host": host, "share": share }),
    )
    .expect("begin must be wired");
    wait_for_pending_invokes(&opener, 1);

    let snapshot = one_attempt(&mut ws, 1, Some(0)).expect("attempt 1");
    assert_eq!(
        snapshot.registry_generation,
        ws.connection_attempts().generation(),
        "a stale single-attempt read still reports the current generation to re-anchor on"
    );
    assert_eq!(
        snapshot.attempt, 1,
        "the answer names the attempt asked about"
    );
    opener.release_all();
    let _ = ws.settle_pending_attempts(Duration::from_secs(5));
}

/// An attempt id that names no live attempt is a typed refusal on the
/// *command* surface (where the caller asked for an action), distinct from the
/// query's subject-less absence.
#[test]
fn a_cancel_of_an_unknown_attempt_is_a_typed_refusal() {
    let mut ws = plain_workspace();
    let err = command(
        &mut ws,
        "connections.attempt.cancel",
        json!({ "attempt": 55 }),
    )
    .expect_err("cancelling an unknown attempt must be refused");
    assert_eq!(
        err.kind,
        ApiErrorKind::ConnectionAttemptNotFound { attempt: 55 },
        "an unknown attempt id must be its own typed kind: {err:?}"
    );
    assert!(
        err.reason.contains("55"),
        "the refusal must name the id it could not find, got {:?}",
        err.reason
    );
}

// ------------------------------------------------------------------ events ---

/// The registry publishes an invalidation carrying its generation, and the
/// generation in the event is the one a query afterwards reports — so a
/// consumer that missed it recovers the same fact by reading.
#[test]
fn admitting_an_attempt_publishes_a_generation_naming_invalidation() {
    let host = "nas.local";
    let share = "Public";
    let (mut ws, opener) = blocking_smb_workspace(host, share);
    let events = ws.subscribe();

    command(
        &mut ws,
        "connections.attempt.begin",
        json!({ "attempt": 1, "kind": "smb", "host": host, "share": share }),
    )
    .expect("begin must be wired");
    wait_for_pending_invokes(&opener, 1);

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut seen = None;
    while Instant::now() < deadline {
        for tagged in events.drain() {
            if let quickthorn_api::Event::ConnectionAttemptsChanged { generation } =
                quickthorn_core::to_api_event(tagged).expect("attempt event maps to the wire")
            {
                seen = Some(generation);
            }
        }
        if seen.is_some() {
            break;
        }
        std::thread::yield_now();
    }
    let generation = seen.expect("an admitted attempt must publish an invalidation event");
    assert_eq!(
        generation,
        ws.connection_attempts().generation(),
        "the event's generation must be the registry's current one"
    );
    opener.release_all();
    let _ = ws.settle_pending_attempts(Duration::from_secs(5));
}

/// A read publishes only when it actually applied a completion.
///
/// The event is invalidation-only and its documented recovery *is* a read, so
/// publishing unconditionally on every read made the loop read → event → read
/// spin forever even with nothing changed. `NetworkShares`/`LocationsChanged`
/// publish from the mutation that applied, never from the read; the attempt
/// queries must behave the same way.
#[test]
fn an_attempt_read_publishes_only_when_it_applies_a_completion() {
    let host = "nas.local";
    let share = "Public";
    let (mut ws, opener) = blocking_smb_workspace(host, share);
    let events = ws.subscribe();
    command(
        &mut ws,
        "connections.attempt.begin",
        json!({ "attempt": 1, "kind": "smb", "host": host, "share": share }),
    )
    .expect("begin must be wired");
    wait_for_pending_invokes(&opener, 1);
    // The begin's own invalidation is not what this test measures; wait for
    // it to cross the bus's fan-out thread so it cannot land later and look
    // like a republish.
    let begun = Instant::now() + Duration::from_secs(5);
    while attempt_events(&events).is_empty() {
        assert!(Instant::now() < begun, "fixture: begin never published");
        std::thread::sleep(Duration::from_millis(5));
    }

    // A read of an unchanged registry applies nothing and publishes nothing.
    let _ = attempt_page(&mut ws, quickthorn_api::ConnectionAttemptWindow::default());
    assert!(
        attempt_events(&events).is_empty(),
        "a window read that applied no completion must not republish the invalidation"
    );
    let _ = one_attempt(&mut ws, 1, None);
    assert!(
        attempt_events(&events).is_empty(),
        "a single-attempt read that applied no completion must not republish either"
    );

    // The read that applies the settled completion publishes exactly once.
    opener.release_all();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut published = 0;
    loop {
        published += attempt_events(&events).len();
        let settled = one_attempt(&mut ws, 1, None)
            .is_some_and(|snapshot| snapshot.stage == ConnectionAttemptStage::Finished);
        if settled {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "fixture: the released attempt never settled"
        );
        std::thread::yield_now();
    }
    // Events reach subscribers through the bus's fan-out thread, so the one
    // this read published may still be in flight: wait for it, then give a
    // duplicate the same chance to show up before counting.
    while published == 0 && Instant::now() < deadline + Duration::from_secs(5) {
        published += attempt_events(&events).len();
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(100));
    published += attempt_events(&events).len();
    assert_eq!(
        published, 1,
        "the read that applied the completion must publish exactly one invalidation"
    );

    // Further unchanged reads stay silent, so a re-read-on-event consumer
    // cannot spin.
    let _ = attempt_page(&mut ws, quickthorn_api::ConnectionAttemptWindow::default());
    assert!(
        attempt_events(&events).is_empty(),
        "a settled-and-read registry must not keep republishing"
    );
}

// ------------------------------------------------------- record identity ---

/// `connections.create`'s store-assigned id is observable, and
/// `connections.update` can clear the two optional-on-record fields — both
/// group-2 carry-overs this task must close.
#[test]
fn created_record_ids_are_observable_and_optional_fields_really_clear() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store_path = dir.path().join("connections.toml");
    let mut ws = plain_workspace();
    ws.set_connection_store(ConnectionStore::at(&store_path));

    command(
        &mut ws,
        "connections.create",
        json!({
            "nickname": "nas",
            "kind": "sftp",
            "host": "nas.local",
            "port": 22,
            "username": "alice",
            "remote_root": "/media",
            "auto_reconnect": true,
        }),
    )
    .expect("connections.create must be wired");

    let infos = match query(&mut ws, Query::Connections).expect("connections query") {
        QueryResult::Connections(infos) => infos,
        other => panic!("expected QueryResult::Connections, got {other:?}"),
    };
    let created = infos
        .iter()
        .find(|info| info.nickname == "nas")
        .expect("the created record must be listed");
    assert!(
        !created.id.is_empty(),
        "a listed record must expose its stable store-assigned id: {created:?}"
    );
    assert_eq!(
        created.kind,
        ApiConnectionKind::Sftp,
        "fixture sanity: the created record is the SFTP one"
    );
    let created_id = created.id.clone();

    // The read that makes the created id addressable without a second full
    // listing.
    let record = match query(
        &mut ws,
        Query::ConnectionRecord {
            id: created_id.clone(),
        },
    )
    .expect("record query")
    {
        QueryResult::ConnectionRecord(record) => record,
        other => panic!("expected QueryResult::ConnectionRecord, got {other:?}"),
    }
    .expect("the created id must resolve");
    assert_eq!(record.id, created_id, "the answer names the same record");
    assert_eq!(
        record.remote_root.as_deref(),
        Some("/media"),
        "the record carries the stored start folder before the clear"
    );

    // Omit the field: it keeps its value.
    command(
        &mut ws,
        "connections.update",
        json!({ "id": created_id, "nickname": "nas-renamed" }),
    )
    .expect("an update that omits remote_root must succeed");
    let kept = stored_record(&store_path, &created_id);
    assert_eq!(
        kept.remote_root.as_deref(),
        Some("/media"),
        "an omitted optional field must keep its stored value"
    );
    assert_eq!(
        kept.nickname, "nas-renamed",
        "the update must still apply the fields it did send"
    );

    // Send null: it clears.
    command(
        &mut ws,
        "connections.update",
        json!({ "id": created_id, "remote_root": null }),
    )
    .expect("an update that clears remote_root must succeed");
    let cleared = stored_record(&store_path, &created_id);
    assert_eq!(
        cleared.remote_root, None,
        "an explicit null must clear the stored start folder"
    );

    // A bare value sets it again, and the whole cycle survives a re-read.
    command(
        &mut ws,
        "connections.update",
        json!({ "id": created_id, "remote_root": "/srv" }),
    )
    .expect("an update that sets remote_root must succeed");
    assert_eq!(
        stored_record(&store_path, &created_id)
            .remote_root
            .as_deref(),
        Some("/srv"),
        "a value must replace the stored one"
    );

    // An unknown record id is absence on the query, success-with-refusal on
    // the mutation — the two shapes never collapse.
    let missing = match query(
        &mut ws,
        Query::ConnectionRecord {
            id: "c-nonexistent".to_owned(),
        },
    )
    .expect("an unknown id is not a query failure")
    {
        QueryResult::ConnectionRecord(record) => record,
        other => panic!("expected QueryResult::ConnectionRecord, got {other:?}"),
    };
    assert!(
        missing.is_none(),
        "an unknown record id answers with absence"
    );
    let err = command(
        &mut ws,
        "connections.forget",
        json!({ "id": "c-nonexistent" }),
    )
    .expect_err("forgetting an unknown record must refuse");
    assert_eq!(
        err.kind,
        ApiErrorKind::ConnectionsNotFound,
        "the refusal must stay the store's own typed not-found: {err:?}"
    );
}

/// The record a store path holds, read back from disk so a handler that only
/// touched an in-memory copy cannot pass.
fn stored_record(path: &Path, id: &str) -> quickthorn_core::SavedConnection {
    ConnectionStore::at(path)
        .list()
        .expect("re-read the persisted store")
        .into_iter()
        .find(|record| record.id == id)
        .unwrap_or_else(|| panic!("record `{id}` missing from the persisted store"))
}

/// A `connections.attempt.begin` that saves a shortcut reports the persisted
/// record's stable id in its terminal save half — "connected but not saved"
/// and "connected and saved as id X" are both observable.
#[test]
fn a_saved_shortcut_reports_the_persisted_record_id() {
    let host = "nas.local";
    let share = "Public";
    let dir = tempfile::tempdir().expect("tempdir");
    let store_path = dir.path().join("connections.toml");

    // A workspace whose SMB mount SUCCEEDS, so the connection half is usable
    // and the save half is the only thing under test.
    let matching_root = format!("/mnt/{host}/{share}");
    let probe = FixedProbe {
        snapshot: DriveSnapshot {
            entries: vec![
                entry("/", "/", VolumeKind::System),
                entry(&matching_root, host, VolumeKind::Network),
            ],
            errors: Vec::new(),
        },
        calls: AtomicUsize::new(0),
    };
    let vfs = FakeVfs::builder()
        .dir("/")
        .dir("/home")
        .dir("/mnt")
        .dir(&format!("/mnt/{host}"))
        .dir(&matching_root)
        .build();
    let mut ws = workspace_with_drives(vfs, "/home", "/home", DriveCache::new(Box::new(probe)));
    let _ = ws.list_locations(true);
    // The mount succeeds immediately here: only the save half is under test.
    ws.set_system_opener(Arc::new(FakeOpener::new()) as Arc<dyn SystemOpener>);
    ws.set_connection_store(ConnectionStore::at(&store_path));

    command(
        &mut ws,
        "connections.attempt.begin",
        json!({
            "attempt": 2,
            "kind": "smb",
            "host": host,
            "share": share,
            "save": {
                "nickname": "media",
                "kind": "smb",
                "host": host,
                "share": share,
            },
        }),
    )
    .expect("begin with a save intent must be wired");
    let _ = ws.settle_pending_attempts(Duration::from_secs(5));

    let snapshot = one_attempt(&mut ws, 2, None).expect("the attempt must be readable");
    let terminal = snapshot.terminal.expect("the attempt must have settled");
    assert!(
        matches!(
            terminal.connection,
            quickthorn_api::ConnectionOutcome::Connected { .. }
        ),
        "fixture: the mount must have connected, got {:?}",
        terminal.connection
    );
    let stored = stored_record(&store_path, &stored_record_nickname(&store_path, "media"));
    match terminal.save {
        Some(SaveOutcome::Saved { id }) => {
            assert_eq!(
                id.as_deref(),
                Some(stored.id.as_str()),
                "the save half must report the record the store actually persisted"
            );
        }
        other => panic!("expected a successful save half, got {other:?}"),
    }

    // The location half is the one to open, so open/save cannot be confused.
    assert!(
        matches!(
            terminal.open,
            quickthorn_api::ConnectionAttemptOpen::NotRequested
                | quickthorn_api::ConnectionAttemptOpen::Navigated
                | quickthorn_api::ConnectionAttemptOpen::IntentStale
        ),
        "the open half reports its own state, got {:?}",
        terminal.open
    );
    assert!(
        matches!(terminal.keychain, None | Some(KeychainOutcome::Stored)),
        "no keychain write was consented to, got {:?}",
        terminal.keychain
    );
}

fn stored_record_nickname(path: &Path, nickname: &str) -> String {
    ConnectionStore::at(path)
        .get(nickname)
        .expect("the saved record must be readable by nickname")
        .id
}

/// Every display string an attempt snapshot carries is sanitized: a value that
/// arrives as URL user-info never round-trips back out as usable credentials.
#[test]
fn attempt_display_text_is_sanitized_on_the_way_out() {
    // `credentials_required` failures carry the account string, which is the
    // one provider-supplied value that could smuggle user-info through.
    let secret = "sup3r-secret-xyzzy";
    let mut ws = plain_workspace();
    // The username is caller-supplied text and the one endpoint field that can
    // legitimately carry a URL-shaped value, so it is the vector this guards.
    let _ = command(
        &mut ws,
        "connections.attempt.begin",
        json!({
            "attempt": 3,
            "kind": "sftp",
            "host": "nas.local",
            "username": format!("sftp://alice:{secret}@nas.local"),
            "password": secret,
        }),
    );
    let _ = ws.settle_pending_attempts(Duration::from_secs(5));

    let snapshot = one_attempt(&mut ws, 3, None).expect("the attempt must be readable");
    let encoded = serde_json::to_string(&snapshot).expect("snapshot serializes");
    assert!(
        !encoded.contains(secret),
        "a secret must never appear in an attempt snapshot, got: {encoded}"
    );
    assert!(
        !snapshot.endpoint.username.contains(secret),
        "the display username must have its user-info redacted, got {:?}",
        snapshot.endpoint.username
    );
}

/// A window result the query can never produce is still bounded: the
/// no-workspace refusal is typed like every other query's.
#[test]
fn attempt_queries_require_a_live_workspace() {
    let registry = build_registry().expect("registry");
    let keymap = quickthorn_core::default_keymap().expect("keymap");
    let err = handle_query(
        None,
        &registry,
        &keymap,
        Query::ConnectionAttempts {
            query: quickthorn_api::ConnectionAttemptWindow::default(),
        },
    )
    .expect_err("no workspace must refuse the attempt query");
    assert_eq!(err.kind, ApiErrorKind::NoWorkspace, "{err:?}");

    let err = handle_query(
        None,
        &registry,
        &keymap,
        Query::ConnectionRecord { id: "c1".into() },
    )
    .expect_err("no workspace must refuse the record query");
    assert_eq!(err.kind, ApiErrorKind::NoWorkspace, "{err:?}");
}

/// The connection-listing query still answers the legacy nickname-shaped rows,
/// now with ids — the "Legacy client" scenario's read half.
#[test]
fn listing_records_still_answers_the_legacy_shape_with_ids() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store_path = dir.path().join("connections.toml");
    let mut ws = plain_workspace();
    ws.set_connection_store(ConnectionStore::at(&store_path));
    quickthorn_core::ConnectionStore::at(&store_path)
        .save(quickthorn_core::SavedConnection {
            id: String::new(),
            nickname: "nas-media".to_owned(),
            kind: quickthorn_core::ConnectionKind::Sftp,
            host: "nas.local".to_owned(),
            port: 22,
            username: "user".to_owned(),
            remote_root: Some("/media".to_owned()),
            share: None,
            auto_reconnect: true,
            auth: Default::default(),
        })
        .expect("seed a legacy save");

    let infos = match query(&mut ws, Query::Connections).expect("connections query") {
        QueryResult::Connections(infos) => infos,
        other => panic!("expected QueryResult::Connections, got {other:?}"),
    };
    assert_eq!(infos.len(), 1);
    assert_eq!(infos[0].nickname, "nas-media");
    assert_eq!(infos[0].port, 22);
    assert_eq!(infos[0].availability, LocationAvailability::Unknown);
    assert!(
        !infos[0].id.is_empty(),
        "a nickname-saved record still carries its stable id: {:?}",
        infos[0]
    );
}
