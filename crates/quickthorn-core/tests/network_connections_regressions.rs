//! workspace-network-connections task 1.2: intentionally RED until the
//! stable-ID record store and the shared attempt coordinator land.
//!
//! Four regressions pin the contracts the later tasks must satisfy:
//! stable record identity across rename, no navigation theft by a cancelled
//! late mount, keychain storage only with explicit consent after success, and
//! a usable mount surviving a failed shortcut save.
//!
//! Everything here is expressed through the public workspace surface and
//! command **names** so this file keeps compiling while the implementation is
//! missing — the failures are behavioural (unknown command / missing id), not
//! compile errors that would break unrelated targets.
#![allow(clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_core::{build_registry, ConnectionStore, LocationKind, PaneSide, Workspace};
use quickthorn_platform::credentials::{
    sftp_account, CredentialStore, FakeCredentialStore, SFTP_SERVICE,
};
use quickthorn_platform::drives::{
    DriveAccess, DriveCache, DriveEntry, DriveProbe, DriveSnapshot, VolumeKind,
};
use quickthorn_platform::opener::{FakeOpener, SystemOpener};
use quickthorn_platform::smb_mount::plan_smb_mount;
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_PASS, FIXTURE_USER};
use quickthorn_vfs::{MountTable, VPath};
use serde_json::json;

const LEGACY_STORE: &str = r#"
[[connection]]
nickname = "nas-media"
kind = "sftp"
host = "nas.local"
port = 22
username = "user"
remote_root = "/media"
auto_reconnect = true
"#;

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

/// Every mount-argv invoke a [`FakeOpener`] recorded, successful or failed.
fn opener_invokes(fake: &FakeOpener) -> usize {
    fake.mounted_invokes().len() + fake.failed_invokes().len()
}

/// Bounded wait for the fake opener to have been invoked `count` times.
fn wait_for_invokes(fake: &FakeOpener, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while opener_invokes(fake) < count && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(
        opener_invokes(fake) >= count,
        "fixture: the OS helper was never invoked"
    );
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

/// A matching Network root that only appears from the second probe onward —
/// the "mount landed after the wait" shape.
struct AppearOnRefreshProbe {
    matching: DriveEntry,
    base: DriveSnapshot,
    calls: AtomicUsize,
}

impl DriveProbe for AppearOnRefreshProbe {
    fn probe(&self) -> DriveSnapshot {
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        let mut snapshot = self.base.clone();
        if n >= 1 {
            snapshot.entries.push(self.matching.clone());
        }
        snapshot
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

/// Every `id = "..."` value in a connections store, in file order.
fn record_ids(raw: &str) -> Vec<String> {
    raw.lines()
        .filter_map(|line| line.trim().strip_prefix("id = "))
        .map(|value| value.trim().trim_matches('"').to_owned())
        .collect()
}

/// Discriminating pair: only `matching` names the host the attempt targets.
fn smb_roots(host: &str, share: &str) -> (String, String) {
    let matching = format!("/mnt/{host}/{share}");
    let other = "/mnt/fileserver.lan/docs".to_owned();
    assert!(
        !other
            .to_ascii_lowercase()
            .contains(&host.to_ascii_lowercase()),
        "the losing root must not contain host `{host}`"
    );
    (matching, other)
}

fn smb_workspace(
    host: &str,
    share: &str,
) -> (tempfile::TempDir, Workspace, Arc<FakeOpener>, String) {
    let (matching_root, other_root) = smb_roots(host, share);
    let probe = AppearOnRefreshProbe {
        matching: entry(&matching_root, host, VolumeKind::Network),
        base: DriveSnapshot {
            entries: vec![
                entry("/", "/", VolumeKind::System),
                entry(&other_root, "fileserver.lan", VolumeKind::Network),
            ],
            errors: Vec::new(),
        },
        calls: AtomicUsize::new(0),
    };
    let vfs = FakeVfs::builder()
        .dir("/")
        .dir("/home")
        .dir("/mnt")
        .dir("/mnt/fileserver.lan")
        .dir(&other_root)
        .dir(&format!("/mnt/{host}"))
        .dir(&matching_root)
        .build();
    let mut ws = workspace_with_drives(vfs, "/home", "/home", DriveCache::new(Box::new(probe)));
    // One listing pass happens before any attempt: the catalogue a user sees
    // when they ask to connect. The mount this fixture installs is the change
    // the attempt's own refresh must then observe.
    let _ = ws.list_locations(true);
    let fake = Arc::new(FakeOpener::new());
    // The plan's mount target: the smb:// URL, or the UNC path on Windows.
    fake.fail_url_with(
        plan_smb_mount(host, share)
            .expect("fixture plan")
            .invoke
            .last()
            .expect("mount target"),
        "system sign-in is still open",
    );
    ws.set_system_opener(Arc::clone(&fake) as Arc<dyn SystemOpener>);
    let dir = tempfile::tempdir().expect("tempdir");
    (dir, ws, fake, matching_root)
}

/// Task 2.x: migration persists an opaque id and rename rewrites only the
/// label — id, endpoint fields and the startup choice survive.
#[test]
fn migration_and_rename_keep_a_stable_record_id() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("connections.toml");
    std::fs::write(&path, LEGACY_STORE).expect("seed legacy store");

    let store = ConnectionStore::at(&path);
    let _ = store
        .list()
        .expect("reading a legacy store must migrate, not fail");
    let migrated = std::fs::read_to_string(&path).expect("store readable");
    let ids = record_ids(&migrated);
    assert_eq!(
        ids.len(),
        1,
        "migration must persist exactly one opaque id; store was:\n{migrated}"
    );

    let vfs = FakeVfs::builder().dir("/").build();
    let mut ws = workspace_with_drives(vfs, "/", "/", DriveCache::new(Box::new(system_probe())));
    ws.set_connection_store(ConnectionStore::at(&path));
    let registry = build_registry().expect("registry");

    registry
        .dispatch(
            &mut ws,
            "connections.rename",
            json!({ "id": ids[0], "name": "renamed" }),
        )
        .expect("connections.rename must be wired to the stable record id");

    let renamed = std::fs::read_to_string(&path).expect("store readable");
    assert_eq!(
        record_ids(&renamed),
        ids,
        "rename must retain the stable id; store was:\n{renamed}"
    );
    assert!(
        renamed.contains("nickname = \"renamed\""),
        "rename must change the label; store was:\n{renamed}"
    );
    assert!(
        renamed.contains("host = \"nas.local\""),
        "rename must not rewrite the endpoint; store was:\n{renamed}"
    );
    assert!(
        renamed.contains("remote_root = \"/media\""),
        "rename must not rewrite the start folder; store was:\n{renamed}"
    );
    assert!(
        renamed.contains("auto_reconnect = true"),
        "rename must not rewrite the startup choice; store was:\n{renamed}"
    );
}

/// Task 3.4: cancelling a target intent abandons its navigation, but the mount
/// that lands later still becomes known to the catalogue.
#[test]
fn cancelled_attempt_does_not_steal_a_moved_tab() {
    let host = "nas.local";
    let share = "Public";
    let (_dir, mut ws, _fake, matching_root) = smb_workspace(host, share);
    let registry = build_registry().expect("registry");

    registry
        .dispatch(
            &mut ws,
            "connections.attempt.begin",
            json!({ "attempt": 1, "kind": "smb", "host": host, "share": share, "pane": "left" }),
        )
        .expect("connections.attempt.begin must be wired");

    // The user moves the captured tab while the OS wait is pending.
    registry
        .dispatch(&mut ws, "nav.parent", serde_json::Value::Null)
        .expect("navigate away from the captured route");
    let moved = ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file fixture")
        .path()
        .clone();
    assert_eq!(moved, vp("/"), "fixture: the left tab moved to /");

    registry
        .dispatch(
            &mut ws,
            "connections.attempt.cancel",
            json!({ "attempt": 1 }),
        )
        .expect("connections.attempt.cancel must address a pending attempt");
    let _ = ws.settle_pending_opens(Duration::from_secs(5));

    assert_eq!(
        ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .path(),
        &moved,
        "a cancelled late mount must not navigate the moved tab"
    );
    assert!(
        ws.list_locations(false)
            .iter()
            .any(|location| location.root == Path::new(&matching_root)),
        "the late mount must still be listed as catalogue truth"
    );
}

/// Task 3.4: an attempt captured on a tab that closes while the work is
/// pending still lands in the catalogue, but no sibling tab is substituted.
#[test]
fn closed_tab_attempt_lists_the_mount_without_substituting_a_sibling() {
    let host = "nas.local";
    let share = "Public";
    let (_dir, mut ws, _fake, matching_root) = smb_workspace(host, share);
    let registry = build_registry().expect("registry");

    registry
        .dispatch(&mut ws, "tab.new", serde_json::Value::Null)
        .expect("a second left tab is the captured target");
    let doomed = ws.column(PaneSide::Left).active().id();

    registry
        .dispatch(
            &mut ws,
            "connections.attempt.begin",
            json!({ "attempt": 1, "kind": "smb", "host": host, "share": share, "pane": "left" }),
        )
        .expect("connections.attempt.begin must be wired");
    registry
        .dispatch(&mut ws, "tab.close", json!({ "tab": doomed.get() }))
        .expect("the captured tab closes while the OS wait is pending");

    let sibling = ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file fixture")
        .path()
        .clone();
    assert_eq!(
        sibling,
        vp("/home"),
        "fixture: closing the captured tab falls back to the original route"
    );

    let _ = ws.settle_pending_opens(Duration::from_secs(5));

    assert!(
        ws.list_locations(false)
            .iter()
            .any(|location| location.root == Path::new(&matching_root)),
        "a connection whose captured tab closed still enters the catalogue"
    );
    assert_eq!(
        ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .path(),
        &sibling,
        "no sibling tab is chosen as a substitute for the closed target"
    );
}

/// Task 3.3/3.4: two panes opening one endpoint share a single OS wait, and
/// cancelling one pane's prompt leaves the other subscriber's navigation
/// valid.
#[test]
fn two_pane_attempt_survives_one_cancelled_subscriber() {
    let host = "nas.local";
    let share = "Public";
    let (_dir, mut ws, fake, matching_root) = smb_workspace(host, share);
    let registry = build_registry().expect("registry");

    registry
        .dispatch(
            &mut ws,
            "connections.attempt.begin",
            json!({ "attempt": 1, "kind": "smb", "host": host, "share": share, "pane": "left" }),
        )
        .expect("left begin must be wired");
    wait_for_invokes(&fake, 1);
    registry
        .dispatch(
            &mut ws,
            "connections.attempt.begin",
            json!({ "attempt": 2, "kind": "smb", "host": host, "share": share, "pane": "right" }),
        )
        .expect("a compatible right begin must join the shared transport");
    assert_eq!(
        opener_invokes(&fake),
        1,
        "compatible opens must share one OS wait"
    );

    registry
        .dispatch(
            &mut ws,
            "connections.attempt.cancel",
            json!({ "attempt": 1 }),
        )
        .expect("cancel must address the left subscriber alone");
    let _ = ws.settle_pending_opens(Duration::from_secs(5));

    assert!(
        ws.list_locations(false)
            .iter()
            .any(|location| location.root == Path::new(&matching_root)),
        "the surviving subscriber's mount is listed"
    );
    assert_eq!(
        ws.column(PaneSide::Right)
            .active()
            .file()
            .expect("file fixture")
            .path(),
        &vp(&matching_root),
        "only the surviving subscriber's pane opens the connected location"
    );
    assert_eq!(
        ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .path(),
        &vp("/home"),
        "the cancelled subscriber's pane is never navigated by the shared work"
    );
}

/// Task 3.5: an explicit attempt connects with a session-only password while
/// writing nothing to the keychain.
#[test]
fn declining_keychain_storage_still_connects() {
    let server = FixtureServer::start(&[("consent-marker.txt", FixtureNode::File(b"ok"))]);
    let host = server.addr().ip().to_string();
    let port = server.addr().port();
    let vfs = FakeVfs::builder().dir("/").dir("/home").build();
    let mut ws = workspace_with_drives(
        vfs,
        "/home",
        "/home",
        DriveCache::new(Box::new(system_probe())),
    );
    let creds = Arc::new(FakeCredentialStore::new());
    ws.set_credential_store(Arc::clone(&creds) as Arc<dyn CredentialStore>);
    let registry = build_registry().expect("registry");

    registry
        .dispatch(
            &mut ws,
            "connections.attempt.begin",
            json!({
                "attempt": 1,
                "kind": "sftp",
                "host": host,
                "port": port,
                "username": FIXTURE_USER,
                "password": FIXTURE_PASS,
                "remote_root": "/",
                "pane": "left",
                "store_secret": false,
                "insecure_accept_any_host_key": true,
            }),
        )
        .expect("a parameterized attempt must connect without keychain consent");
    // `connections.attempt.begin` returns at admission (C3 fix); the host
    // settles the attempt before reading its keychain and catalogue halves.
    // The test's meaning is unchanged: session-only password, no keychain
    // write, and a usable connection.
    let _ = ws.settle_pending_attempts(std::time::Duration::from_secs(10));

    let account = sftp_account(FIXTURE_USER, &host, port);
    assert!(
        !creds.has(SFTP_SERVICE, &account).expect("has"),
        "declining Remember password must write nothing to the keychain"
    );
    assert!(
        ws.list_locations(false)
            .iter()
            .any(|location| location.kind == LocationKind::Remote),
        "the session-only connection must still be usable"
    );
}

/// Task 3.5: connection and shortcut-persistence outcomes are separate; a
/// denied save leaves the mount usable and installs no partial store.
#[test]
fn save_failure_after_connect_keeps_the_mount_usable() {
    let host = "nas.local";
    let share = "Public";
    let (dir, mut ws, _fake, matching_root) = smb_workspace(host, share);
    // A store path whose parent is a regular file: saving must fail.
    let blocked = dir.path().join("blocked");
    std::fs::write(&blocked, b"not a directory").expect("seed blocking file");
    let store_path = blocked.join("connections.toml");
    ws.set_connection_store(ConnectionStore::at(&store_path));
    let registry = build_registry().expect("registry");

    registry
        .dispatch(
            &mut ws,
            "connections.attempt.begin",
            json!({
                "attempt": 1,
                "kind": "smb",
                "host": host,
                "share": share,
                "pane": "left",
                "save": { "nickname": "media", "kind": "smb", "host": host, "share": share },
            }),
        )
        .expect("connection must succeed even when the shortcut cannot be saved");
    let _ = ws.settle_pending_opens(Duration::from_secs(5));

    assert!(
        ws.list_locations(false)
            .iter()
            .any(|location| location.root == Path::new(&matching_root)),
        "the usable mount must survive a failed shortcut save"
    );
    assert!(
        !store_path.exists(),
        "a failed save must not install a partial connections store"
    );
}
