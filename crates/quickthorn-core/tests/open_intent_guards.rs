//! workspace-network-browser task 3.5: an asynchronous open captures the pane,
//! tab and route generation it was asked from, and a late mount may update
//! known locations without replacing a route the user has since chosen.
//!
//! Every wait here is a channel handshake; the `Duration`s are deadlock
//! escapes, never timing assertions.
#![allow(clippy::expect_used, clippy::panic)]

use quickthorn_core::{build_registry, CoreError, PaneSide, TabId, Workspace};
use quickthorn_platform::drives::{
    DriveAccess, DriveCache, DriveEntry, DriveProbe, DriveSnapshot, SmbIdentity, VolumeKind,
};
use quickthorn_platform::opener::{OpenerError, SystemOpener};
use quickthorn_platform::smb_network::{FakeSmbNetwork, SmbNetworkError};
use quickthorn_vfs::{MountTable, VPath};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

const ESCAPE: Duration = Duration::from_secs(10);
const HOST: &str = "atheneum.local";
const SHARE: &str = "Public";

struct Drives(Arc<Mutex<Vec<DriveEntry>>>);
impl DriveProbe for Drives {
    fn probe(&self) -> DriveSnapshot {
        DriveSnapshot {
            entries: self.0.lock().expect("drives").clone(),
            errors: vec![],
        }
    }
}

fn network_entry(root: &Path, label: &str, share: &str) -> DriveEntry {
    DriveEntry {
        root: root.to_path_buf(),
        label: label.to_owned(),
        kind: VolumeKind::Network,
        media: quickthorn_platform::drives::MediaKind::Unknown,
        access: DriveAccess::Reachable,
        total_bytes: None,
        available_bytes: None,
        smb_identity: SmbIdentity::new(HOST, share),
    }
}

fn local_entry(root: &Path, label: &str) -> DriveEntry {
    DriveEntry {
        root: root.to_path_buf(),
        label: label.to_owned(),
        kind: VolumeKind::System,
        media: quickthorn_platform::drives::MediaKind::Unknown,
        access: DriveAccess::Reachable,
        total_bytes: None,
        available_bytes: None,
        smb_identity: None,
    }
}

/// The OS mount helper, held open by the test. The share only appears in the
/// drive snapshot once the test releases it, which is what makes "late" late.
struct HeldOpener {
    entered: mpsc::Sender<()>,
    release: Mutex<mpsc::Receiver<()>>,
    drives: Arc<Mutex<Vec<DriveEntry>>>,
    mount: DriveEntry,
    /// When set, the OS helper refuses instead of mounting — the shape of a
    /// cancelled gvfs authentication dialog.
    refusal: Option<String>,
}

impl SystemOpener for HeldOpener {
    fn open(&self, _: &Path) -> Result<(), OpenerError> {
        panic!("unexpected local open")
    }
    fn open_url(&self, _: &str) -> Result<(), OpenerError> {
        panic!("unexpected URL open")
    }
    fn invoke_wait(&self, _argv: &[String], _: Duration) -> Result<(), OpenerError> {
        let _ = self.entered.send(());
        self.release
            .lock()
            .expect("release")
            .recv_timeout(ESCAPE)
            .expect("the test released the OS mount");
        if let Some(refusal) = &self.refusal {
            return Err(OpenerError::Refused {
                path: "smb".to_owned(),
                reason: refusal.clone(),
            });
        }
        self.drives.lock().expect("drives").push(self.mount.clone());
        Ok(())
    }
}

struct Held {
    entered: mpsc::Receiver<()>,
    release: mpsc::Sender<()>,
}

impl Held {
    fn started(&self) {
        self.entered
            .recv_timeout(ESCAPE)
            .expect("the OS mount helper was invoked");
    }
    fn finish(&self) {
        self.release.send(()).expect("the mount worker is waiting");
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    ws: Workspace,
    registry: quickthorn_core::Registry<Workspace>,
    drives: Arc<Mutex<Vec<DriveEntry>>>,
    root: PathBuf,
    elsewhere: PathBuf,
    share_root: PathBuf,
}

impl Fixture {
    /// A local root, a second local directory to navigate to, and an SMB share
    /// directory that only mounts when the held opener is released.
    fn open() -> (Self, Held) {
        Self::open_with(None)
    }

    /// A fixture whose OS mount helper refuses, leaving nothing mounted.
    fn refusing(reason: &str) -> (Self, Held) {
        Self::open_with(Some(reason.to_owned()))
    }

    fn open_with(refusal: Option<String>) -> (Self, Held) {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("home");
        let elsewhere = dir.path().join("elsewhere");
        let share_root = dir.path().join("public-mount");
        for (path, marker) in [
            (&root, "home-marker"),
            (&elsewhere, "elsewhere-marker"),
            (&share_root, "public-marker"),
        ] {
            std::fs::create_dir(path).expect("mkdir");
            std::fs::write(path.join(marker), marker).expect("marker");
        }
        let drives = Arc::new(Mutex::new(vec![
            local_entry(&root, "Home"),
            local_entry(&elsewhere, "Elsewhere"),
        ]));
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let local = VPath::from_os_path(&root).expect("root path");
        let mut ws = Workspace::new_with_drives(
            MountTable::platform_local(),
            local.clone(),
            local,
            DriveCache::new(Box::new(Drives(Arc::clone(&drives)))),
        )
        .expect("workspace");
        ws.set_system_opener(Arc::new(HeldOpener {
            entered: entered_tx,
            release: Mutex::new(release_rx),
            drives: Arc::clone(&drives),
            mount: network_entry(&share_root, "Public on Atheneum", SHARE),
            refusal,
        }));
        ws.list_locations(true);
        let fixture = Self {
            _dir: dir,
            ws,
            registry: build_registry().expect("registry"),
            drives,
            root,
            elsewhere,
            share_root,
        };
        (
            fixture,
            Held {
                entered: entered_rx,
                release: release_tx,
            },
        )
    }

    fn exec(&mut self, id: &str, args: serde_json::Value) -> quickthorn_core::Result<()> {
        self.registry.dispatch(&mut self.ws, id, args)
    }

    fn location_id(&self, root: &Path) -> String {
        self.ws
            .list_locations(false)
            .into_iter()
            .find(|location| location.root == root)
            .unwrap_or_else(|| panic!("no location for {}", root.display()))
            .id
    }

    fn tab_path(&self, pane: PaneSide, tab: TabId) -> VPath {
        self.ws
            .column(pane)
            .tabs()
            .iter()
            .find(|candidate| candidate.id() == tab)
            .expect("tab is still open")
            .file()
            .expect("file route")
            .path()
            .clone()
    }

    fn active_tab(&self, pane: PaneSide) -> TabId {
        self.ws.column(pane).active().id()
    }

    fn at(&self, path: &Path) -> VPath {
        VPath::from_os_path(path).expect("os path")
    }

    /// Read finished opens the way a frontend does: through production query
    /// dispatch, which drains the off-lock completions first.
    fn open_outcomes(&mut self) -> Vec<quickthorn_api::OpenAttempt> {
        let keymap = quickthorn_core::default_keymap().expect("keymap");
        match quickthorn_core::handle_query(
            Some(&mut self.ws),
            &self.registry,
            &keymap,
            quickthorn_api::Query::OpenOutcomes,
        )
        .expect("open outcomes query")
        {
            quickthorn_api::QueryResult::OpenOutcomes(attempts) => attempts,
            other => panic!("expected open outcomes, got {other:?}"),
        }
    }

    fn share_is_known(&mut self) -> bool {
        self.ws
            .list_locations(false)
            .into_iter()
            .any(|location| location.root == self.share_root)
    }
}

/// Wait for the invalidation a finished open publishes.
fn await_locations_invalidation(events: &quickthorn_core::EventSubscription) {
    let deadline = std::time::Instant::now() + ESCAPE;
    while std::time::Instant::now() < deadline {
        match events.recv() {
            Some(quickthorn_core::TaggedEvent::LocationsChanged { .. }) => return,
            Some(_) => {}
            None => panic!("the workspace event stream ended"),
        }
    }
    panic!("no invalidation was published for the finished open");
}

#[test]
fn a_late_mount_updates_known_locations_without_replacing_the_new_route() {
    let (mut fixture, held) = Fixture::open();
    let invoking = fixture.active_tab(PaneSide::Left);

    fixture
        .exec(
            "locations.open_smb_assist",
            json!({"host": HOST, "share": SHARE, "pane": "left"}),
        )
        .expect("the assist request is accepted");
    held.started();
    assert_eq!(
        fixture.tab_path(PaneSide::Left, invoking),
        fixture.at(&fixture.root),
        "the dispatch returns before the OS mount finishes"
    );

    // The user goes somewhere else while the mount is still running.
    let elsewhere = fixture.elsewhere.clone();
    let elsewhere_id = fixture.location_id(&elsewhere);
    fixture
        .exec(
            "locations.open",
            json!({"id": elsewhere_id, "pane": "left"}),
        )
        .expect("the user navigates away");
    let new_route = fixture.tab_path(PaneSide::Left, invoking);
    assert_eq!(new_route, fixture.at(&fixture.elsewhere));

    held.finish();
    let outcomes = fixture.ws.settle_pending_opens(ESCAPE);
    assert_eq!(outcomes.len(), 1);
    let outcome = &outcomes[0];
    assert!(
        outcome.result.is_ok(),
        "the late mount still succeeded: {:?}",
        outcome.result
    );
    assert!(
        !outcome.navigated,
        "a stale route generation refuses navigation"
    );
    assert!(
        fixture.share_is_known(),
        "the mount is recorded as a known location"
    );
    assert_eq!(
        fixture.tab_path(PaneSide::Left, invoking),
        new_route,
        "a late mount does not replace the route the user chose"
    );
}

#[test]
fn a_late_mount_lands_on_the_invoking_tab_even_when_it_is_no_longer_active() {
    let (mut fixture, held) = Fixture::open();
    let invoking = fixture.active_tab(PaneSide::Left);

    fixture
        .exec(
            "locations.open_smb_assist",
            json!({"host": HOST, "share": SHARE, "pane": "left"}),
        )
        .expect("the assist request is accepted");
    held.started();

    // A second tab becomes active in the same pane while the mount runs.
    fixture.exec("tab.new", json!(null)).expect("second tab");
    let bystander = fixture.active_tab(PaneSide::Left);
    assert_ne!(bystander, invoking);
    let bystander_before = fixture.tab_path(PaneSide::Left, bystander);

    held.finish();
    let outcomes = fixture.ws.settle_pending_opens(ESCAPE);
    assert!(outcomes[0].navigated, "the invoking tab still matches");
    assert_eq!(
        fixture.tab_path(PaneSide::Left, invoking),
        fixture.at(&fixture.share_root),
        "the tab that asked is the one that opens the share"
    );
    assert_eq!(
        fixture.tab_path(PaneSide::Left, bystander),
        bystander_before,
        "the now-active tab is not the candidate and is left alone"
    );
    assert_eq!(
        fixture.active_tab(PaneSide::Left),
        bystander,
        "a late mount does not steal the active tab"
    );
}

#[test]
fn a_closed_invoking_tab_leaves_every_surviving_tab_untouched() {
    let (mut fixture, held) = Fixture::open();
    let invoking = fixture.active_tab(PaneSide::Left);
    fixture.exec("tab.new", json!(null)).expect("second tab");
    fixture
        .exec("tab.activate", json!({"tab": invoking}))
        .expect("invoke from the first tab");
    assert_eq!(fixture.active_tab(PaneSide::Left), invoking);

    fixture
        .exec(
            "locations.open_smb_assist",
            json!({"host": HOST, "share": SHARE, "pane": "left"}),
        )
        .expect("the assist request is accepted");
    held.started();
    fixture
        .exec("tab.close", json!(null))
        .expect("the user closes the invoking tab");
    let survivor = fixture.active_tab(PaneSide::Left);
    assert_ne!(survivor, invoking);
    let survivor_before = fixture.tab_path(PaneSide::Left, survivor);

    held.finish();
    let outcomes = fixture.ws.settle_pending_opens(ESCAPE);
    assert!(
        outcomes[0].result.is_ok(),
        "a closed tab is not a mount failure: {:?}",
        outcomes[0].result
    );
    assert!(!outcomes[0].navigated, "there is no tab left to navigate");
    assert!(fixture.share_is_known(), "the mount is still recorded");
    assert_eq!(
        fixture.tab_path(PaneSide::Left, survivor),
        survivor_before,
        "no surviving tab inherits the closed tab's pending open"
    );
}

#[test]
fn opening_by_host_and_share_refuses_to_guess_between_two_mounts() {
    let (mut fixture, _held) = Fixture::open();
    // Two mount instances of one share: a desktop-session mount and a system
    // mount, with different roots and labels.
    let session_mount = fixture._dir.path().join("session-mount");
    let system_mount = fixture._dir.path().join("system-mount");
    for (path, marker) in [
        (&session_mount, "session-marker"),
        (&system_mount, "system-marker"),
    ] {
        std::fs::create_dir(path).expect("mkdir");
        std::fs::write(path.join(marker), marker).expect("marker");
    }
    {
        let mut drives = fixture.drives.lock().expect("drives");
        drives.push(network_entry(
            &session_mount,
            "Public (desktop session)",
            SHARE,
        ));
        drives.push(network_entry(&system_mount, "Public (system)", SHARE));
    }
    fixture.ws.list_locations(true);
    let session_id = fixture.location_id(&session_mount);
    let system_id = fixture.location_id(&system_mount);
    let invoking = fixture.active_tab(PaneSide::Left);
    let before = fixture.tab_path(PaneSide::Left, invoking);

    let error = fixture
        .exec(
            "locations.open_smb_assist",
            json!({"host": HOST, "share": SHARE, "pane": "left"}),
        )
        .expect_err("an ambiguous endpoint must not be guessed");
    let CoreError::AmbiguousMount { candidates, .. } = &error else {
        panic!("expected a mount choice, got {error}");
    };
    let ids: Vec<&str> = candidates
        .iter()
        .map(|mount| mount.location_id.as_str())
        .collect();
    assert!(
        ids.contains(&session_id.as_str()) && ids.contains(&system_id.as_str()),
        "both mount instances are offered: {ids:?}"
    );
    for candidate in candidates {
        assert!(
            !candidate.root.is_empty() && candidate.label != candidate.location_id,
            "a choice needs mount details, not an id-only label: {candidate:?}"
        );
    }
    assert_eq!(
        fixture.tab_path(PaneSide::Left, invoking),
        before,
        "a refused open changes no route"
    );

    // An explicit id opens exactly that instance.
    fixture
        .exec("locations.open", json!({"id": system_id, "pane": "left"}))
        .expect("an explicit mount id opens");
    assert_eq!(
        fixture.tab_path(PaneSide::Left, invoking),
        fixture.at(&system_mount)
    );

    // Disconnecting the chosen instance leaves its sibling mounted.
    let service = Arc::new(FakeSmbNetwork::new());
    let drives = Arc::clone(&fixture.drives);
    service.set_disconnect_handler(move |target| {
        let mut entries = drives.lock().expect("drives");
        let before = entries.len();
        entries.retain(|entry| entry.root != target.root);
        if entries.len() == before {
            return Err(SmbNetworkError::MountChanged);
        }
        Ok(())
    });
    fixture.ws.set_smb_network(service);
    fixture
        .exec("locations.disconnect", json!({"id": system_id}))
        .expect("the chosen mount disconnects");
    let roots: Vec<PathBuf> = fixture
        .ws
        .list_locations(true)
        .into_iter()
        .map(|location| location.root)
        .collect();
    assert!(
        !roots.contains(&system_mount),
        "the chosen mount is gone: {roots:?}"
    );
    assert!(
        roots.contains(&session_mount),
        "the sibling mount is untouched: {roots:?}"
    );
    assert_eq!(
        std::fs::read_to_string(session_mount.join("session-marker")).expect("sibling contents"),
        "session-marker"
    );
}

/// A late mount that the OS refuses must reach every host through production
/// query dispatch, not only through the `Vec` the CLI happens to read.
#[test]
fn a_refused_late_mount_is_reported_once_through_production_query_dispatch() {
    let reason = "Password dialog dismissed by the user";
    let (mut fixture, held) = Fixture::refusing(reason);
    let invoking = fixture.active_tab(PaneSide::Left);
    let before = fixture.tab_path(PaneSide::Left, invoking);
    let events = fixture.ws.subscribe();

    fixture
        .exec(
            "locations.open_smb_assist",
            json!({"host": HOST, "share": SHARE, "pane": "left"}),
        )
        .expect("the assist request is accepted");
    held.started();
    held.finish();
    // The worker queues its completion before publishing, so the drain inside
    // the query below is guaranteed to see it.
    await_locations_invalidation(&events);

    let attempts = fixture.open_outcomes();
    assert_eq!(attempts.len(), 1, "one finished open is reported");
    let attempt = &attempts[0];
    assert_eq!(attempt.host, HOST);
    assert_eq!(attempt.share, SHARE);
    assert_eq!(attempt.pane, Some(PaneSide::Left));
    assert_eq!(attempt.tab, Some(invoking));
    assert!(!attempt.navigated);
    assert!(attempt.location_id.is_none(), "nothing was mounted");
    let surfaced = attempt
        .error
        .as_deref()
        .expect("a refusal is not a success");
    assert!(
        surfaced.contains(reason),
        "the typed OS reason survives the move off the lock, got {surfaced}"
    );
    assert_eq!(
        fixture.tab_path(PaneSide::Left, invoking),
        before,
        "a refused open changes no route"
    );
    assert!(
        fixture.open_outcomes().is_empty(),
        "a reported outcome is reported exactly once"
    );
}
