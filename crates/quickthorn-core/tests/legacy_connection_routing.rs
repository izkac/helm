//! Task 3.6: the two last legacy connection entry points —
//! `locations.connect` (parameterized SFTP) and `locations.open_smb_assist`
//! (pane and no-pane) — run through the one coordinator lifecycle
//! (`crates/quickthorn-core/src/workspace/connection_attempts.rs`), not a second
//! mount worker. The legacy surface stays a projection of the attempt result:
//! typed host-key errors, the inline no-pane miss, and the retained
//! `Query::OpenOutcomes` rows all keep their meaning.
#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use quickthorn_core::{
    build_registry, ConnectionAttemptKind, ConnectionAttemptOpen, ConnectionKind, ConnectionStore,
    CoreError, LocationKind, PaneSide, SavedConnection, Workspace,
};
use quickthorn_platform::credentials::{
    sftp_account, CredentialStore, FakeCredentialStore, SFTP_SERVICE,
};
use quickthorn_platform::drives::{
    DriveAccess, DriveCache, DriveEntry, DriveProbe, DriveSnapshot, SmbIdentity, VolumeKind,
};
use quickthorn_platform::opener::{FakeOpener, OpenerError, SystemOpener};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_PASS, FIXTURE_USER};
use quickthorn_vfs::{MountTable, VPath};
use serde_json::json;

const ESCAPE: Duration = Duration::from_secs(10);
const HOST: &str = "atheneum.local";
const SHARE: &str = "Public";

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn fake_mounts() -> MountTable {
    let vfs = FakeVfs::builder().dir("/").build();
    let mut mounts = MountTable::new();
    mounts.mount(VPath::from_segments(Vec::new()), Arc::new(vfs));
    mounts
}

/// A drive snapshot the test owns, so an OS mount helper can make a share
/// appear (or keep failing to).
struct Drives(Arc<Mutex<Vec<DriveEntry>>>);

impl DriveProbe for Drives {
    fn probe(&self) -> DriveSnapshot {
        DriveSnapshot {
            entries: self.0.lock().expect("drives").clone(),
            errors: Vec::new(),
        }
    }
}

fn network_entry(root: &Path) -> DriveEntry {
    DriveEntry {
        root: root.to_path_buf(),
        label: format!("{SHARE} on {HOST}"),
        kind: VolumeKind::Network,
        media: quickthorn_platform::drives::MediaKind::Unknown,
        access: DriveAccess::Reachable,
        total_bytes: None,
        available_bytes: None,
        smb_identity: Some(SmbIdentity::new(HOST, SHARE).expect("fixture identity")),
    }
}

/// A local workspace with a drive probe the test controls.
fn assist_workspace(drives: Arc<Mutex<Vec<DriveEntry>>>, root: &Path) -> Workspace {
    let local = VPath::from_os_path(root).expect("root path");
    Workspace::new_with_drives(
        MountTable::platform_local(),
        local.clone(),
        local,
        DriveCache::new(Box::new(Drives(drives))),
    )
    .expect("workspace")
}

/// The OS mount helper, recording its argv and optionally making the share
/// appear in the drive snapshot when it runs.
struct RecordingOpener {
    drives: Arc<Mutex<Vec<DriveEntry>>>,
    mount: Option<DriveEntry>,
    invokes: Mutex<Vec<Vec<String>>>,
}

impl SystemOpener for RecordingOpener {
    fn open(&self, _: &Path) -> Result<(), OpenerError> {
        panic!("unexpected path open")
    }

    fn open_url(&self, _: &str) -> Result<(), OpenerError> {
        panic!("unexpected URL open")
    }

    fn invoke_wait(&self, argv: &[String], _: Duration) -> Result<(), OpenerError> {
        self.invokes.lock().expect("invokes").push(argv.to_vec());
        if let Some(mount) = &self.mount {
            self.drives.lock().expect("drives").push(mount.clone());
        }
        Ok(())
    }
}

/// 3.6a: `locations.connect` is a coordinator attempt, and it keeps
/// `known_hosts_path` and `store_password` semantics.
#[test]
fn locations_connect_runs_as_one_coordinator_attempt() {
    let server = FixtureServer::start(&[("wired.txt", FixtureNode::File(b"x"))]);
    let mut ws = Workspace::new(fake_mounts(), vp("/"), vp("/")).expect("workspace");
    let store = Arc::new(FakeCredentialStore::new());
    ws.set_credential_store(Arc::clone(&store) as Arc<dyn CredentialStore>);
    let registry = build_registry().expect("registry");

    let dir = tempfile::tempdir().expect("tmpdir");
    let known = dir.path().join("known_hosts");
    // A pinned key means this succeeds only if `known_hosts_path` really
    // reached the provider: neither `insecure` nor `accept-new` is set.
    server.write_known_hosts(&known);
    let host = server.addr().ip().to_string();
    let port = server.addr().port();
    let account = sftp_account(FIXTURE_USER, &host, port);

    registry
        .dispatch(
            &mut ws,
            "locations.connect",
            json!({
                "host": host,
                "port": port,
                "username": FIXTURE_USER,
                "password": FIXTURE_PASS,
                "remote_root": "/",
                "known_hosts_path": known,
                "store_password": true,
                "pane": "right",
            }),
        )
        .expect("locations.connect through the coordinator");

    let remote = ws
        .list_locations(false)
        .into_iter()
        .find(|location| location.kind == LocationKind::Remote)
        .expect("connected remote location");
    assert_eq!(
        ws.column(PaneSide::Right)
            .active()
            .file()
            .expect("file route")
            .path(),
        &VPath::from_os_path(&remote.root).expect("remote root path"),
        "the captured pane opens the location the attempt connected"
    );
    assert_eq!(
        store.get(SFTP_SERVICE, &account).expect("stored password"),
        FIXTURE_PASS,
        "store_password consent still writes the credential after a successful attempt"
    );

    let terminal = ws
        .connection_attempts()
        .terminal()
        .into_iter()
        .find(|attempt| {
            attempt.endpoint.kind == ConnectionAttemptKind::Sftp
                && attempt.endpoint.host == host
                && attempt.endpoint.port == port
        })
        .expect("locations.connect must be recorded as a coordinator attempt");
    assert!(
        terminal.connection.is_ok(),
        "the coordinator attempt connected: {:?}",
        terminal.connection
    );
    assert_eq!(terminal.open, ConnectionAttemptOpen::Navigated);
}

/// 3.6a: the unknown-vs-changed host-key distinction survives the move
/// through the coordinator.
#[test]
fn locations_connect_keeps_host_key_errors_typed() {
    let registry = build_registry().expect("registry");

    // Unknown host key: an empty known_hosts with neither accept-new nor
    // insecure must refuse as untrusted, not as a generic VFS failure.
    let unknown_server = FixtureServer::start(&[("a.txt", FixtureNode::File(b"a"))]);
    let empty = tempfile::NamedTempFile::new().expect("empty known_hosts");
    let mut unknown_ws = Workspace::new(fake_mounts(), vp("/"), vp("/")).expect("workspace");
    let error = registry
        .dispatch(
            &mut unknown_ws,
            "locations.connect",
            json!({
                "host": unknown_server.addr().ip().to_string(),
                "port": unknown_server.addr().port(),
                "username": FIXTURE_USER,
                "password": FIXTURE_PASS,
                "known_hosts_path": empty.path(),
            }),
        )
        .expect_err("an unknown host key must refuse");
    let api: quickthorn_api::ApiError = error.into();
    assert!(
        matches!(
            api.kind,
            quickthorn_api::ApiErrorKind::HostKeyUntrusted { .. }
        ),
        "unknown host key must stay a TOFU prompt, got {:?}",
        api.kind
    );

    // Changed host key: server A's key recorded under server B's address is a
    // hard mismatch even though accept-new is set.
    let server_a = FixtureServer::start(&[("a.txt", FixtureNode::File(b"a"))]);
    let server_b = FixtureServer::start(&[("b.txt", FixtureNode::File(b"b"))]);
    let dir = tempfile::tempdir().expect("tmpdir");
    let known = dir.path().join("known_hosts");
    let host = server_b.addr().ip().to_string();
    let port = server_b.addr().port();
    let foreign = server_a
        .host_public_key()
        .to_openssh()
        .expect("encode foreign key");
    std::fs::write(&known, format!("[{host}]:{port} {foreign}\n")).expect("write known_hosts");

    let mut changed_ws = Workspace::new(fake_mounts(), vp("/"), vp("/")).expect("workspace");
    let error = registry
        .dispatch(
            &mut changed_ws,
            "locations.connect",
            json!({
                "host": host,
                "port": port,
                "username": FIXTURE_USER,
                "password": FIXTURE_PASS,
                "known_hosts_path": known,
                "accept_new_host_key": true,
            }),
        )
        .expect_err("a changed host key must refuse");
    let api: quickthorn_api::ApiError = error.into();
    assert!(
        matches!(
            api.kind,
            quickthorn_api::ApiErrorKind::HostKeyMismatch { .. }
        ),
        "a changed host key must stay a hard refusal, got {:?}",
        api.kind
    );
}

/// 3.6b: the assist pane form runs its OS wait as one coordinator attempt and
/// navigates the captured tab; the no-pane form still returns its typed miss
/// inline.
#[test]
fn smb_assist_is_one_coordinator_attempt_for_pane_and_no_pane() {
    let dir = tempfile::tempdir().expect("tmpdir");
    let home = dir.path().join("home");
    let share_root = dir.path().join("public-mount");
    for path in [&home, &share_root] {
        std::fs::create_dir(path).expect("mkdir");
    }
    let drives = Arc::new(Mutex::new(Vec::new()));
    let mut ws = assist_workspace(Arc::clone(&drives), &home);
    let opener = Arc::new(RecordingOpener {
        drives: Arc::clone(&drives),
        mount: Some(network_entry(&share_root)),
        invokes: Mutex::new(Vec::new()),
    });
    ws.set_system_opener(Arc::clone(&opener) as Arc<dyn SystemOpener>);
    let registry = build_registry().expect("registry");

    registry
        .dispatch(
            &mut ws,
            "locations.open_smb_assist",
            json!({"host": HOST, "share": SHARE, "pane": "left"}),
        )
        .expect("the assist request is accepted");

    let outcomes = ws.settle_pending_opens(ESCAPE);
    assert_eq!(outcomes.len(), 1, "one finished open is reported");
    assert!(
        outcomes[0].result.is_ok(),
        "the mount landed and opened: {:?}",
        outcomes[0].result
    );
    assert!(outcomes[0].navigated, "the captured tab navigates");
    assert_eq!(
        ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file route")
            .path(),
        &VPath::from_os_path(&share_root).expect("share path")
    );
    assert_eq!(
        opener.invokes.lock().expect("invokes").len(),
        1,
        "the OS wait ran exactly once"
    );

    let terminal = ws
        .connection_attempts()
        .terminal()
        .into_iter()
        .find(|attempt| {
            attempt.endpoint.kind == ConnectionAttemptKind::Smb && attempt.endpoint.host == HOST
        })
        .expect("the assist must be a coordinator attempt, not a second worker");
    assert!(terminal.connection.is_ok(), "{:?}", terminal.connection);
    assert_eq!(terminal.open, ConnectionAttemptOpen::Navigated);

    // No pane: the caller asked only whether the endpoint mounts, so the same
    // coordinator result comes back as the typed miss, synchronously.
    let miss_dir = tempfile::tempdir().expect("tmpdir");
    let miss_home = miss_dir.path().join("home");
    std::fs::create_dir(&miss_home).expect("mkdir");
    let miss_drives = Arc::new(Mutex::new(Vec::new()));
    let mut miss_ws = assist_workspace(Arc::clone(&miss_drives), &miss_home);
    let fake = Arc::new(FakeOpener::new());
    miss_ws.set_system_opener(Arc::clone(&fake) as Arc<dyn SystemOpener>);
    let error = registry
        .dispatch(
            &mut miss_ws,
            "locations.open_smb_assist",
            json!({"host": HOST, "share": SHARE}),
        )
        .expect_err("a share that never appears must be a typed miss");
    assert!(matches!(
        &error,
        CoreError::InvalidArguments { id, message }
            if id == "locations.open_smb_assist"
                && message.to_ascii_lowercase().contains("did not appear")
    ));
    assert_eq!(
        fake.mounted_invokes().len(),
        1,
        "the no-pane form still runs the OS wait exactly once"
    );
    assert!(
        miss_ws
            .connection_attempts()
            .terminal()
            .iter()
            .any(|attempt| {
                attempt.endpoint.kind == ConnectionAttemptKind::Smb && attempt.endpoint.host == HOST
            }),
        "the no-pane miss is a coordinator attempt too"
    );
}

/// 3.6b: an already-listed Location skips the OS wait, and even that inline
/// answer is a coordinator terminal record rather than a second lifecycle.
#[test]
fn smb_assist_skips_the_os_wait_for_a_listed_mount_through_the_coordinator() {
    let dir = tempfile::tempdir().expect("tmpdir");
    let home = dir.path().join("home");
    let share_root = dir.path().join("listed-mount");
    for path in [&home, &share_root] {
        std::fs::create_dir(path).expect("mkdir");
    }
    let drives = Arc::new(Mutex::new(vec![network_entry(&share_root)]));
    let mut ws = assist_workspace(Arc::clone(&drives), &home);
    let fake = Arc::new(FakeOpener::new());
    ws.set_system_opener(Arc::clone(&fake) as Arc<dyn SystemOpener>);
    let registry = build_registry().expect("registry");

    registry
        .dispatch(
            &mut ws,
            "locations.open_smb_assist",
            json!({"host": HOST, "share": SHARE, "pane": "left"}),
        )
        .expect("an already-listed mount opens without an OS wait");

    assert!(
        fake.mounted_invokes().is_empty() && fake.opened_urls().is_empty(),
        "a listed mount must not start the OS round trip"
    );
    assert_eq!(
        ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file route")
            .path(),
        &VPath::from_os_path(&share_root).expect("share path")
    );
    let terminal = ws
        .connection_attempts()
        .terminal()
        .into_iter()
        .find(|attempt| {
            attempt.endpoint.kind == ConnectionAttemptKind::Smb && attempt.endpoint.host == HOST
        })
        .expect("the skip-if-listed answer is a coordinator terminal record");
    assert!(terminal.connection.is_ok(), "{:?}", terminal.connection);
    assert_eq!(terminal.open, ConnectionAttemptOpen::Navigated);

    let outcomes = ws.settle_pending_opens(ESCAPE);
    assert_eq!(outcomes.len(), 1, "the inline open is reported once");
    assert!(outcomes[0].navigated);
}

/// Wait for one pane's listing to finish enumerating.
fn wait_listing(ws: &Workspace, side: PaneSide) {
    let deadline = Instant::now() + ESCAPE;
    let session = ws
        .column(side)
        .active()
        .file()
        .expect("file route")
        .session();
    while !session.is_complete() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(session.is_complete(), "fixture listing never completed");
}

/// Seed one saved SFTP record under `nickname`.
fn saved_sftp(store: &ConnectionStore, nickname: &str, host: &str, port: u16, username: &str) {
    store
        .save(SavedConnection {
            id: String::new(),
            nickname: nickname.to_owned(),
            kind: ConnectionKind::Sftp,
            host: host.to_owned(),
            port,
            username: username.to_owned(),
            remote_root: Some("/".to_owned()),
            share: None,
            auto_reconnect: false,
            auth: Default::default(),
        })
        .expect("seed connections.toml");
}

/// 3.6c: a saved SFTP connect by nickname is the same coordinator attempt every
/// other connect uses — never a second inline lifecycle — and the registered
/// remote Location still carries the saved record's nickname as its label.
#[test]
fn saved_sftp_connections_connect_routes_through_the_coordinator() {
    let server = FixtureServer::start(&[("saved-marker.txt", FixtureNode::File(b"s"))]);
    let host = server.addr().ip().to_string();
    let port = server.addr().port();
    let nickname = "lab-fixture";

    let dir = tempfile::tempdir().expect("tmpdir");
    let store = ConnectionStore::at(dir.path().join("connections.toml"));
    saved_sftp(&store, nickname, &host, port, FIXTURE_USER);

    let mut ws = Workspace::new(fake_mounts(), vp("/"), vp("/")).expect("workspace");
    let creds = Arc::new(FakeCredentialStore::new());
    let account = sftp_account(FIXTURE_USER, &host, port);
    creds
        .set(SFTP_SERVICE, &account, FIXTURE_PASS)
        .expect("seed keychain");
    ws.set_credential_store(Arc::clone(&creds) as Arc<dyn CredentialStore>);
    ws.set_connection_store(store);
    let registry = build_registry().expect("registry");

    registry
        .dispatch(
            &mut ws,
            "connections.connect",
            json!({
                "nickname": nickname,
                "pane": "right",
                "insecure_accept_any_host_key": true,
            }),
        )
        .expect("connections.connect by nickname");

    let remote = ws
        .list_locations(false)
        .into_iter()
        .find(|location| location.kind == LocationKind::Remote)
        .expect("connected remote location");
    assert_eq!(
        remote.label, nickname,
        "the saved record's nickname must still label the mount"
    );

    let terminal = ws
        .connection_attempts()
        .terminal()
        .into_iter()
        .find(|attempt| {
            attempt.endpoint.kind == ConnectionAttemptKind::Sftp
                && attempt.endpoint.host == host
                && attempt.endpoint.port == port
                && attempt.connection.as_deref() == Ok(remote.id.as_str())
        })
        .expect("the saved-SFTP connect must be one coordinator attempt");
    assert_eq!(
        terminal.open,
        ConnectionAttemptOpen::Navigated,
        "the captured pane opens the connected location"
    );
    assert_eq!(
        ws.column(PaneSide::Right)
            .active()
            .file()
            .expect("file route")
            .path(),
        &VPath::from_os_path(&remote.root).expect("remote root path")
    );
    assert_eq!(
        ws.column(PaneSide::Left)
            .active()
            .file()
            .expect("file route")
            .path(),
        &vp("/"),
        "the pane that was not named stays put"
    );

    // The empty-password record authenticated with the keychain credential, so
    // the fixture marker is really listable.
    wait_listing(&ws, PaneSide::Right);
    let names: Vec<String> = ws
        .column(PaneSide::Right)
        .active()
        .file()
        .expect("file route")
        .query_window(0, 16)
        .rows
        .into_iter()
        .map(|row| row.name)
        .collect();
    assert!(
        names.iter().any(|name| name == "saved-marker.txt"),
        "the keychain-resolved connect must list the fixture marker, got {names:?}"
    );

    // A missing credential is still the typed refusal, and it comes from the
    // same coordinator route rather than a second code path. The host must be
    // one that answers: an unreachable host fails as itself first (NW10).
    let miss_dir = tempfile::tempdir().expect("tmpdir");
    let miss_store = ConnectionStore::at(miss_dir.path().join("connections.toml"));
    saved_sftp(&miss_store, "no-secret", &host, port, "nobody");
    let mut miss_ws = Workspace::new(fake_mounts(), vp("/"), vp("/")).expect("workspace");
    miss_ws.set_credential_store(Arc::new(FakeCredentialStore::new()));
    miss_ws.set_connection_store(miss_store);
    let error = registry
        .dispatch(
            &mut miss_ws,
            "connections.connect",
            json!({"nickname": "no-secret", "insecure_accept_any_host_key": true}),
        )
        .expect_err("a missing credential must refuse");
    assert!(
        matches!(
            &error,
            CoreError::CredentialMissing(account)
                if account == &sftp_account("nobody", &host, port)
        ),
        "a missing credential stays typed, got {error:?}"
    );
    assert!(
        miss_ws
            .connection_attempts()
            .terminal()
            .iter()
            .any(|attempt| {
                attempt.endpoint.kind == ConnectionAttemptKind::Sftp
                    && attempt.endpoint.host == host
            }),
        "the typed refusal is a coordinator attempt too"
    );
}
