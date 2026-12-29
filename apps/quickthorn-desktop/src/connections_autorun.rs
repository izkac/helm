//! Connections product-loop autorun harness (`QUICKTHORN_UI_AUTORUN=connections`).
//!
//! Starts an embedded SFTP fixture, isolates connections.toml + known_hosts,
//! injects fake credentials via env (consumed by [`crate::state::ShellState`]),
//! and exposes fixture facts to the frontend for the full loop.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer, FIXTURE_PASS, FIXTURE_USER};

use crate::acceptance::CONNECTIONS_UI_OK;

const MARKER: &str = "remote-marker.txt";
const NICKNAME: &str = "autorun-fixture";

struct ConnectionsFixture {
    _server: FixtureServer,
    storage: FixtureStorage,
    host: String,
    port: u16,
    user: String,
    password: String,
    marker: String,
    nickname: String,
    known_hosts: PathBuf,
    mismatch_known_hosts: PathBuf,
    connections_file: PathBuf,
}

static FIXTURE: Mutex<Option<ConnectionsFixture>> = Mutex::new(None);

struct FixtureStorage {
    workdir: FixtureCleanup,
    workdir_path: PathBuf,
    connections_file: PathBuf,
}

#[derive(Clone)]
struct FixtureCleanup {
    workdir: Arc<Mutex<Option<tempfile::TempDir>>>,
}

impl FixtureCleanup {
    fn close(&self) -> Result<(), String> {
        let workdir = self
            .workdir
            .lock()
            .map_err(|_| "connections autorun helper lock poisoned".to_owned())?
            .take();
        match workdir {
            Some(workdir) => workdir
                .close()
                .map_err(|error| format!("close connections autorun helper: {error}")),
            None => Ok(()),
        }
    }
}

pub(crate) struct ConnectionsCleanupGuard {
    cleanup: FixtureCleanup,
}

impl Drop for ConnectionsCleanupGuard {
    fn drop(&mut self) {
        let _ = self.cleanup.close();
    }
}

impl FixtureStorage {
    fn create(connections_override: Option<PathBuf>) -> Result<Self, String> {
        match connections_override {
            Some(connections_file) => {
                let parent = connections_file
                    .parent()
                    .filter(|path| !path.as_os_str().is_empty())
                    .unwrap_or_else(|| Path::new("."));
                std::fs::create_dir_all(parent).map_err(|error| {
                    format!(
                        "create caller connections directory {}: {error}",
                        parent.display()
                    )
                })?;
                let workdir = tempfile::Builder::new()
                    .prefix(".quickthorn-connections-autorun-")
                    .tempdir_in(parent)
                    .map_err(|error| format!("create connections autorun helper: {error}"))?;
                let workdir_path = workdir.path().to_path_buf();
                Ok(Self {
                    workdir: FixtureCleanup {
                        workdir: Arc::new(Mutex::new(Some(workdir))),
                    },
                    workdir_path,
                    connections_file,
                })
            }
            None => {
                let workdir = tempfile::Builder::new()
                    .prefix("quickthorn-connections-autorun-")
                    .tempdir()
                    .map_err(|error| format!("create connections autorun helper: {error}"))?;
                let connections_file = workdir.path().join("connections.toml");
                let workdir_path = workdir.path().to_path_buf();
                Ok(Self {
                    workdir: FixtureCleanup {
                        workdir: Arc::new(Mutex::new(Some(workdir))),
                    },
                    workdir_path,
                    connections_file,
                })
            }
        }
    }

    fn workdir_path(&self) -> &Path {
        &self.workdir_path
    }

    fn connections_file(&self) -> &Path {
        &self.connections_file
    }

    fn close(&self) -> Result<(), String> {
        self.workdir.close()
    }

    fn startup_guard(&self) -> ConnectionsCleanupGuard {
        ConnectionsCleanupGuard {
            cleanup: self.workdir.clone(),
        }
    }
}

/// Prepare env + fixture **before** [`crate::ShellState::open`].
///
/// Honors an explicit `QUICKTHORN_CONNECTIONS_FILE`. Without one, creates a
/// standalone temp store. Both paths use a harness-owned helper directory for
/// known_hosts and a fake keychain.
pub(crate) fn prepare_before_shell_open() -> Result<ConnectionsCleanupGuard, String> {
    let connections_override = std::env::var(crate::connections_file::CONNECTIONS_FILE_ENV)
        .ok()
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let caller_supplied_connections = connections_override.is_some();
    let storage = FixtureStorage::create(connections_override)?;
    let known_hosts = storage.workdir_path().join("known_hosts");
    let mismatch_known_hosts = storage.workdir_path().join("known_hosts.mismatch");

    let server = FixtureServer::start(&[(MARKER, FixtureNode::File(b"e2e-ok"))]);
    let foreign = FixtureServer::start(&[("x.txt", FixtureNode::File(b"x"))]);

    // Empty known_hosts → first connect yields HostKeyUntrusted (TOFU).
    std::fs::write(&known_hosts, "").map_err(|e| format!("write known_hosts: {e}"))?;

    // Foreign key under this server's host:port → HostKeyMismatch on connect.
    let host = server.addr().ip().to_string();
    let port = server.addr().port();
    let foreign_key = foreign
        .host_public_key()
        .to_openssh()
        .map_err(|e| format!("encode foreign key: {e}"))?;
    std::fs::write(
        &mismatch_known_hosts,
        format!("[{host}]:{port} {foreign_key}\n"),
    )
    .map_err(|e| format!("write mismatch known_hosts: {e}"))?;
    drop(foreign);

    if !caller_supplied_connections {
        std::env::set_var(
            crate::connections_file::CONNECTIONS_FILE_ENV,
            storage.connections_file(),
        );
    }
    std::env::set_var("QUICKTHORN_FAKE_CREDENTIALS", "1");

    let cleanup_guard = storage.startup_guard();
    let connections_file = storage.connections_file().to_path_buf();
    let fixture = ConnectionsFixture {
        _server: server,
        storage,
        host,
        port,
        user: FIXTURE_USER.to_owned(),
        password: FIXTURE_PASS.to_owned(),
        marker: MARKER.to_owned(),
        nickname: NICKNAME.to_owned(),
        known_hosts,
        mismatch_known_hosts,
        connections_file,
    };

    let mut slot = FIXTURE
        .lock()
        .map_err(|_| "connections fixture lock poisoned".to_owned())?;
    *slot = Some(fixture);
    Ok(cleanup_guard)
}

fn with_fixture<T>(f: impl FnOnce(&ConnectionsFixture) -> T) -> Result<T, String> {
    let slot = FIXTURE
        .lock()
        .map_err(|_| "connections fixture lock poisoned".to_owned())?;
    let fixture = slot
        .as_ref()
        .ok_or_else(|| "connections autorun fixture was not prepared".to_owned())?;
    Ok(f(fixture))
}

pub(crate) fn cleanup_fixture_workdir() -> Result<(), String> {
    with_fixture(|fixture| fixture.storage.close())?
}

/// Fixture facts the frontend needs to drive save/connect/TOFU/mismatch.
#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ConnectionsAutorunFixtureInfo {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub marker: String,
    pub nickname: String,
    pub known_hosts_path: String,
    pub mismatch_known_hosts_path: String,
    pub connections_file: String,
}

/// What the frontend observed while driving the connections product loop.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ConnectionsAutorunResult {
    pub ok: bool,
    pub saved: bool,
    pub connected: bool,
    pub credential_present: bool,
    pub remote_listing_ok: bool,
    pub pane_kind: Option<String>,
    pub pane_label: Option<String>,
    pub expected_pane_label: String,
    pub disconnected: bool,
    pub deleted: bool,
    pub mismatch_refused: bool,
    pub tofu_accepted: bool,
}

#[tauri::command]
pub(crate) fn connections_autorun_requested() -> bool {
    crate::acceptance::autorun_mode() == crate::acceptance::AutorunMode::Connections
}

#[tauri::command]
pub(crate) fn connections_autorun_fixture() -> Result<ConnectionsAutorunFixtureInfo, String> {
    with_fixture(|f| ConnectionsAutorunFixtureInfo {
        host: f.host.clone(),
        port: f.port,
        user: f.user.clone(),
        password: f.password.clone(),
        marker: f.marker.clone(),
        nickname: f.nickname.clone(),
        known_hosts_path: f.known_hosts.display().to_string(),
        mismatch_known_hosts_path: f.mismatch_known_hosts.display().to_string(),
        connections_file: f.connections_file.display().to_string(),
    })
}

/// Receive what the frontend observed and exit with CONNECTIONS_UI_OK or failure.
#[tauri::command]
pub(crate) fn report_connections_result(result: ConnectionsAutorunResult) {
    let pane_identity_ok = result.pane_kind.as_deref() == Some("Sftp")
        && result.expected_pane_label == NICKNAME
        && result.pane_label.as_deref() == Some(result.expected_pane_label.as_str());
    let cleanup = cleanup_fixture_workdir();
    let proven = result.ok && pane_identity_ok && cleanup.is_ok();
    if let Err(reason) = &cleanup {
        eprintln!("quickthorn-desktop connections autorun cleanup failed: {reason}");
    }
    if proven {
        println!(
            "{CONNECTIONS_UI_OK} saved={} connected={} credential={} listing={} \
             pane_kind={} pane_label={} disconnected={} deleted={} tofu={} mismatch_refused={}",
            result.saved,
            result.connected,
            result.credential_present,
            result.remote_listing_ok,
            result.pane_kind.as_deref().unwrap_or("missing"),
            result.pane_label.as_deref().unwrap_or("missing"),
            result.disconnected,
            result.deleted,
            result.tofu_accepted,
            result.mismatch_refused
        );
    } else {
        eprintln!(
            "quickthorn-desktop connections autorun: loop not proven \
             (saved={}, connected={}, credential={}, listing={}, pane_kind={}, pane_label={}, \
             disconnected={}, deleted={}, tofu={}, mismatch_refused={})",
            result.saved,
            result.connected,
            result.credential_present,
            result.remote_listing_ok,
            result.pane_kind.as_deref().unwrap_or("missing"),
            result.pane_label.as_deref().unwrap_or("missing"),
            result.disconnected,
            result.deleted,
            result.tofu_accepted,
            result.mismatch_refused
        );
    }
    use std::io::Write;
    let _ = std::io::stdout().flush();
    std::process::exit(i32::from(!proven));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caller_storage_uses_a_unique_helper_and_preserves_prefix_collision() {
        let root = tempfile::tempdir().expect("temp root");
        let requested = root.path().join("store").join("caller.toml");
        let parent = requested.parent().expect("caller store parent");
        std::fs::create_dir_all(parent).expect("caller store parent");
        std::fs::write(&requested, "caller-owned").expect("caller connections file");
        let sibling = parent.join("keep-me");
        std::fs::write(&sibling, "sibling").expect("caller sibling");
        let collision = parent.join(".quickthorn-connections-autorun-collision");
        std::fs::create_dir(&collision).expect("pre-existing prefix collision");
        let collision_marker = collision.join("caller-data");
        std::fs::write(&collision_marker, "preserve").expect("collision marker");

        let storage = FixtureStorage::create(Some(requested.clone())).expect("fixture storage");
        let helper = storage.workdir_path().to_path_buf();

        assert_eq!(storage.connections_file(), requested);
        assert_eq!(helper.parent(), Some(parent));
        assert_ne!(helper, collision);
        assert!(helper.exists());

        storage.close().expect("close exact fixture helper");
        assert!(!helper.exists());
        assert_eq!(
            std::fs::read_to_string(&requested).expect("caller file survives"),
            "caller-owned"
        );
        assert_eq!(
            std::fs::read_to_string(&sibling).expect("sibling survives"),
            "sibling"
        );
        assert_eq!(
            std::fs::read_to_string(collision_marker).expect("collision survives"),
            "preserve"
        );
    }

    #[test]
    fn startup_guard_closes_helper_without_deleting_caller_files() {
        let root = tempfile::tempdir().expect("temp root");
        let parent = root.path().join("store");
        std::fs::create_dir(&parent).expect("caller store parent");
        let requested = parent.join("connections.toml");
        std::fs::write(&requested, "caller-owned").expect("caller connections file");
        let sibling = parent.join("keep-me");
        std::fs::write(&sibling, "sibling").expect("caller sibling");
        let storage = FixtureStorage::create(Some(requested.clone())).expect("fixture storage");
        let helper = storage.workdir_path().to_path_buf();
        let startup_guard = storage.startup_guard();

        drop(startup_guard);

        assert!(!helper.exists());
        assert_eq!(
            std::fs::read_to_string(requested).expect("caller file survives"),
            "caller-owned"
        );
        assert_eq!(
            std::fs::read_to_string(sibling).expect("sibling survives"),
            "sibling"
        );
    }

    #[test]
    fn standalone_fixture_keeps_store_inside_owned_temp_directory() {
        let storage = FixtureStorage::create(None).expect("fixture storage");
        let helper = storage.workdir_path().to_path_buf();

        assert_eq!(storage.connections_file(), helper.join("connections.toml"));
        storage.close().expect("close exact fixture helper");
        assert!(!helper.exists());
    }

    #[test]
    fn connections_result_deserializes_exact_camel_case_fields() {
        let result: ConnectionsAutorunResult = serde_json::from_value(serde_json::json!({
            "ok": true,
            "saved": false,
            "connected": true,
            "credentialPresent": false,
            "remoteListingOk": true,
            "paneKind": "Sftp",
            "paneLabel": "autorun-fixture",
            "expectedPaneLabel": "autorun-fixture",
            "disconnected": false,
            "deleted": true,
            "mismatchRefused": false,
            "tofuAccepted": true
        }))
        .expect("the frontend result payload should deserialize");

        assert!(result.ok);
        assert!(!result.saved);
        assert!(result.connected);
        assert!(!result.credential_present);
        assert!(result.remote_listing_ok);
        assert_eq!(result.pane_kind.as_deref(), Some("Sftp"));
        assert_eq!(result.pane_label.as_deref(), Some("autorun-fixture"));
        assert_eq!(result.expected_pane_label, "autorun-fixture");
        assert!(!result.disconnected);
        assert!(result.deleted);
        assert!(!result.mismatch_refused);
        assert!(result.tofu_accepted);
    }
}
