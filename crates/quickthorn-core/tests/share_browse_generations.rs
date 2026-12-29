//! workspace-network-browser task 3.4: explicit share browse runs outside the
//! workspace lock and reconciles by server generation (canonical host +
//! request id).
//!
//! Every gate here is a channel handshake. The `Duration`s are deadlock
//! escapes, never timing assertions: a correct run never waits for one.
#![allow(clippy::expect_used, clippy::panic)]

use quickthorn_core::{build_registry, Workspace};
use quickthorn_platform::drives::SmbIdentity;
use quickthorn_platform::smb_network::{
    SmbBrowseResult, SmbCapabilities, SmbMountTarget, SmbNetwork, SmbNetworkError, SmbRequest,
};
use quickthorn_vfs::{MountTable, VPath};
use serde_json::json;
use std::collections::VecDeque;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

/// Deadlock escape for every blocking wait in this file.
const ESCAPE: Duration = Duration::from_secs(10);

fn workspace() -> Workspace {
    let mut mounts = MountTable::new();
    mounts.mount(
        VPath::root(),
        Arc::new(quickthorn_testkit::FakeVfs::builder().dir("/").build()),
    );
    Workspace::new(mounts, VPath::root(), VPath::root()).expect("workspace")
}

struct Slot {
    index: usize,
    entered: mpsc::Sender<()>,
    release: Mutex<mpsc::Receiver<()>>,
    result: Result<SmbBrowseResult, SmbNetworkError>,
}

/// One scripted browse: the test learns when it started and decides when it
/// finishes, so completions can be delivered out of request order.
struct Gate {
    entered: mpsc::Receiver<()>,
    release: mpsc::Sender<()>,
}

impl Gate {
    fn started(&self) {
        self.entered
            .recv_timeout(ESCAPE)
            .expect("the injected browse service was reached");
    }

    fn finish(&self) {
        self.release.send(()).expect("the browse worker is waiting");
    }
}

/// Browse calls take scripted slots in call order. Each records whether its
/// request had been cancelled by the time it finished, which is how a
/// superseding request proves it cancelled the one it replaced.
#[derive(Default)]
struct SteppedBrowse {
    slots: Mutex<VecDeque<Arc<Slot>>>,
    cancelled: Mutex<Vec<(usize, bool)>>,
}

impl SteppedBrowse {
    fn script(&self, result: Result<SmbBrowseResult, SmbNetworkError>) -> Gate {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let mut slots = self.slots.lock().expect("slots");
        let index = slots.len();
        slots.push_back(Arc::new(Slot {
            index,
            entered: entered_tx,
            release: Mutex::new(release_rx),
            result,
        }));
        Gate {
            entered: entered_rx,
            release: release_tx,
        }
    }

    /// Was the n-th scripted request cancelled when it finished?
    fn was_cancelled(&self, index: usize) -> Option<bool> {
        self.cancelled
            .lock()
            .expect("cancelled")
            .iter()
            .find(|(slot, _)| *slot == index)
            .map(|(_, cancelled)| *cancelled)
    }
}

impl SmbNetwork for SteppedBrowse {
    fn capabilities(&self) -> SmbCapabilities {
        SmbCapabilities {
            browse: true,
            disconnect: false,
            reason: None,
        }
    }

    fn browse(
        &self,
        _host: &str,
        request: &SmbRequest,
    ) -> Result<SmbBrowseResult, SmbNetworkError> {
        let slot = self
            .slots
            .lock()
            .expect("slots")
            .pop_front()
            .expect("a scripted browse slot");
        let _ = slot.entered.send(());
        slot.release
            .lock()
            .expect("release")
            .recv_timeout(ESCAPE)
            .expect("the test released this browse");
        self.cancelled
            .lock()
            .expect("cancelled")
            .push((slot.index, request.is_cancelled()));
        slot.result.clone()
    }

    fn disconnect(&self, _: &SmbMountTarget, _: &SmbRequest) -> Result<(), SmbNetworkError> {
        Err(SmbNetworkError::Failed)
    }
}

/// Wait for the invalidation a finished browse publishes, so the following
/// drain is deterministic: the worker sends its completion before the event.
fn await_invalidation(events: &quickthorn_core::EventSubscription) {
    let deadline = Instant::now() + ESCAPE;
    while Instant::now() < deadline {
        match events.recv() {
            Some(quickthorn_core::TaggedEvent::LocationsChanged { .. }) => return,
            Some(_) => {}
            None => panic!("the workspace event stream ended"),
        }
    }
    panic!("no invalidation was published for the finished browse");
}

fn share_names(shares: &[SmbIdentity]) -> Vec<String> {
    shares.iter().map(|id| id.share.clone()).collect()
}

fn listed_shares(ws: &Workspace, host: &str) -> Vec<String> {
    ws.network_shares()
        .expect("network shares query")
        .servers
        .into_iter()
        .find(|server| server.host == host)
        .expect("server row")
        .shares
        .into_iter()
        .map(|share| share.share)
        .collect()
}

fn browse_state(ws: &Workspace, host: &str) -> quickthorn_api::ShareBrowseState {
    ws.network_shares()
        .expect("network shares query")
        .servers
        .into_iter()
        .find(|server| server.host == host)
        .expect("server row")
        .browse
        .expect("browse state")
}

#[test]
fn a_superseded_browse_completion_cannot_replace_the_newer_server_view() {
    let host = "nas.example";
    let superseded = vec![SmbIdentity::new(host, "Retired").expect("identity")];
    let newest = vec![
        SmbIdentity::new(host, "Current").expect("identity"),
        SmbIdentity::new(host, "Latest").expect("identity"),
    ];
    let service = Arc::new(SteppedBrowse::default());
    let first = service.script(Ok(SmbBrowseResult {
        shares: superseded.clone(),
        truncated: true,
    }));
    let second = service.script(Ok(SmbBrowseResult {
        shares: newest.clone(),
        truncated: false,
    }));

    let mut ws = workspace();
    ws.set_smb_network(Arc::clone(&service) as Arc<dyn SmbNetwork>);
    let events = ws.subscribe();
    let registry = build_registry().expect("registry");

    registry
        .dispatch(
            &mut ws,
            "locations.browse_shares",
            json!({"host": host, "request_id": 1}),
        )
        .expect("the first request is accepted");
    first.started();
    registry
        .dispatch(
            &mut ws,
            "locations.browse_shares",
            json!({"host": host, "request_id": 2}),
        )
        .expect("a newer request supersedes the pending one");
    second.started();

    // The newer server generation finishes first.
    second.finish();
    await_invalidation(&events);
    assert_eq!(
        ws.take_share_browse_completions(),
        1,
        "the newest completion is applied under the lock"
    );
    let after_newest = ws.network_shares().expect("network shares query");
    assert_eq!(
        listed_shares(&ws, host),
        share_names(&newest),
        "the newest server generation owns the view"
    );
    let state = browse_state(&ws, host);
    assert_eq!(state.request_id, 2);
    assert!(!state.pending, "a settled browse is no longer in flight");
    assert!(state.error.is_none());

    // The superseded request finishes afterwards and must change nothing.
    first.finish();
    await_invalidation(&events);
    assert_eq!(
        ws.take_share_browse_completions(),
        0,
        "a completion older than the newest request for this host is discarded"
    );
    assert_eq!(
        ws.network_shares().expect("network shares query"),
        after_newest,
        "a stale response may not replace a newer server view"
    );

    assert_eq!(
        service.was_cancelled(0),
        Some(true),
        "the superseding request cancels the one it replaced"
    );
    assert_eq!(
        service.was_cancelled(1),
        Some(false),
        "the newest request is never cancelled"
    );
}

#[test]
fn a_pending_browse_is_marked_in_flight_and_keeps_known_shares_when_it_fails() {
    let host = "nas.example";
    let known = vec![
        SmbIdentity::new(host, "Books").expect("identity"),
        SmbIdentity::new(host, "Media").expect("identity"),
    ];
    let service = Arc::new(SteppedBrowse::default());
    let first = service.script(Ok(SmbBrowseResult {
        shares: known.clone(),
        truncated: true,
    }));
    let refusal = SmbNetworkError::AuthenticationRequired;
    let second = service.script(Err(refusal.clone()));

    let mut ws = workspace();
    ws.set_smb_network(Arc::clone(&service) as Arc<dyn SmbNetwork>);
    let events = ws.subscribe();
    let registry = build_registry().expect("registry");

    registry
        .dispatch(
            &mut ws,
            "locations.browse_shares",
            json!({"host": host, "request_id": 7}),
        )
        .expect("the first request is accepted");
    first.started();
    first.finish();
    await_invalidation(&events);
    assert_eq!(ws.take_share_browse_completions(), 1);
    assert_eq!(listed_shares(&ws, host), share_names(&known));
    assert!(browse_state(&ws, host).truncated);

    // A second request is in flight: the host reads as busy, and every share
    // already known stays listed while the worker is still blocked.
    registry
        .dispatch(
            &mut ws,
            "locations.browse_shares",
            json!({"host": host, "request_id": 8}),
        )
        .expect("the retry is accepted");
    second.started();
    let in_flight = browse_state(&ws, host);
    assert!(
        in_flight.pending,
        "the host reads as browsing while pending"
    );
    assert_eq!(in_flight.request_id, 8);
    assert!(
        in_flight.error.is_none(),
        "a pending browse carries no failure yet"
    );
    assert!(in_flight.truncated, "known truncation survives the retry");
    assert_eq!(
        listed_shares(&ws, host),
        share_names(&known),
        "known shares remain listed while a browse is pending"
    );

    second.finish();
    await_invalidation(&events);
    assert_eq!(ws.take_share_browse_completions(), 1);
    let failed = browse_state(&ws, host);
    assert!(!failed.pending);
    assert_eq!(failed.request_id, 8);
    assert_eq!(
        failed.error,
        Some(refusal.to_string()),
        "the actionable OS reason is reported"
    );
    assert!(failed.truncated, "old truncation is kept with the error");
    assert_eq!(
        listed_shares(&ws, host),
        share_names(&known),
        "known shares survive a cancelled sign-in"
    );
}

#[test]
fn settling_waits_for_an_outstanding_browse_worker() {
    let host = "nas.example";
    let found = vec![SmbIdentity::new(host, "Archive").expect("identity")];
    let service = Arc::new(SteppedBrowse::default());
    let only = service.script(Ok(SmbBrowseResult {
        shares: found.clone(),
        truncated: false,
    }));

    let mut ws = workspace();
    ws.set_smb_network(Arc::clone(&service) as Arc<dyn SmbNetwork>);
    let registry = build_registry().expect("registry");
    registry
        .dispatch(
            &mut ws,
            "locations.browse_shares",
            json!({"host": host, "request_id": 1}),
        )
        .expect("request accepted");
    only.started();
    // Nothing to drain yet: the worker has not been released.
    assert_eq!(ws.take_share_browse_completions(), 0);
    only.finish();
    assert_eq!(
        ws.settle_share_browses(ESCAPE),
        1,
        "a bounded settle applies the outstanding completion"
    );
    assert_eq!(listed_shares(&ws, host), share_names(&found));
    assert_eq!(
        ws.settle_share_browses(Duration::from_millis(0)),
        0,
        "settling with nothing outstanding returns immediately"
    );
}

/// Dropping the workspace must not leave an OS operation running on its
/// behalf: every pending browse request is cancelled, so the platform service
/// abandons its bounded wait instead of finishing for a workspace that is gone.
#[test]
fn dropping_the_workspace_cancels_every_pending_browse_request() {
    let host = "nas.example";
    let service = Arc::new(SteppedBrowse::default());
    let only = service.script(Ok(SmbBrowseResult {
        shares: vec![SmbIdentity::new(host, "Archive").expect("identity")],
        truncated: false,
    }));

    let mut ws = workspace();
    ws.set_smb_network(Arc::clone(&service) as Arc<dyn SmbNetwork>);
    let registry = build_registry().expect("registry");
    registry
        .dispatch(
            &mut ws,
            "locations.browse_shares",
            json!({"host": host, "request_id": 1}),
        )
        .expect("request accepted");
    only.started();
    assert_eq!(
        service.was_cancelled(0),
        None,
        "the request is still live while the workspace is"
    );

    drop(ws);
    // Releasing after the drop: the worker observes the cancellation the
    // dropped workspace left behind.
    only.finish();
    let deadline = Instant::now() + ESCAPE;
    while service.was_cancelled(0).is_none() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert_eq!(
        service.was_cancelled(0),
        Some(true),
        "a dropped workspace cancels the bounded OS operation it started"
    );
}
