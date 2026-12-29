//! Deterministic offline fixtures for `QUICKTHORN_UI_AUTORUN=networking`.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use quickthorn_platform::discovery::{
    CompositeDiscoveryProbe, DiscoveredService, DiscoveryError, DiscoveryProbe, DiscoverySnapshot,
    FakeDiscovery, SERVICE_TYPE_DEVICE_INFO, SERVICE_TYPE_NFS, SERVICE_TYPE_SFTP_SSH,
    SERVICE_TYPE_SMB, SERVICE_TYPE_WEBDAV, SERVICE_TYPE_WSD_COMPUTER,
};
use quickthorn_platform::drives::{
    DriveAccess, DriveCache, DriveEntry, DriveProbe, DriveSnapshot, VolumeKind,
};
use quickthorn_platform::opener::{FakeOpener, OpenerError, SystemOpener};
use quickthorn_platform::smb_network::{FakeSmbNetwork, SmbBrowseResult, SmbNetworkError};
use quickthorn_platform::PlatformError;

const REACHABLE_LABEL: &str = "storage on atheneum.local";
const REACHABLE_MOUNT_NAME: &str = "smb-share:server=atheneum.local.,share=storage";
const REACHABLE_CHILD: &str = "projects";
const UNAVAILABLE_LABEL: &str = "Offline-NAS";
const SMB_HOST: &str = "atheneum.local.";
const ASSISTED_SMB_HOST: &str = "assist-nas.local";
const ASSISTED_SMB_SHARE: &str = "Team Files";
const ASSISTED_SMB_URL: &str = "smb://assist-nas.local/Team%20Files";
const SFTP_INSTANCE: &str = "Build-SFTP";
const SFTP_HOST: &str = "sftp-fixture.local.";
const MANUAL_SFTP_ADDRESS: &str = "sftp://manual-user@manual-sftp.local:2202/incoming";
const MANUAL_SFTP_NICKNAME: &str = "Manual SFTP";
const MANUAL_SFTP_HOST: &str = "manual-sftp.local";
const MANUAL_SFTP_PORT: u16 = 2202;
const MANUAL_SFTP_USERNAME: &str = "manual-user";
const MANUAL_SFTP_REMOTE_ROOT: &str = "/incoming";
const EXTRA_HOST: &str = "archive-nas.local.";
const DEVICE_LABEL: &str = "Acme Archive Appliance";
const WSD_INSTANCE: &str = "Windows-Publication-Services";
const WSD_HOST: &str = "192.0.2.44";
const PARTIAL_ERROR_SERVICE: &str = "ws-discovery";
const NETWORKING_BROADER_DISCOVERY_OK: &str = "NETWORKING_BROADER_DISCOVERY_OK";
const NETWORKING_ASSISTED_MOUNT_OK: &str = "NETWORKING_ASSISTED_MOUNT_OK";
const NETWORKING_ADD_LOCATION_OK: &str = "NETWORKING_ADD_LOCATION_OK";
const SCENARIO_ENV: &str = "QUICKTHORN_NETWORKING_SCENARIO";
const SYSTEM_STORAGE_MOUNT_NAME: &str = "smb-share:server=atheneum.local,share=storage";
const SYSTEM_STORAGE_LABEL: &str = "storage (system mount)";
const NFS_INSTANCE: &str = "Archive-NFS";
const NFS_HOST: &str = "nfs-nas.local.";
const SHARE_ERROR_SHARES: [&str; 2] = ["Public", "Archive"];

/// Which deterministic acceptance state the native browser spec asked for.
///
/// [`Scenario::Default`] is the pre-existing continuous-discovery fixture and
/// must stay byte-for-byte what it was: the earlier networking specs drive it.
/// Every other arm is only reachable under the autorun gate, because
/// [`prepare_before_shell_open`] is the only caller and startup only calls it
/// for `QUICKTHORN_UI_AUTORUN=networking`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scenario {
    /// Saved + mounted SMB share, SFTP endpoint, WebDAV/WS-Discovery extras and
    /// one WS-Discovery failure — a partial round with rows retained (N02/N03/N05).
    Default,
    /// A round that completes having observed nothing, with no failures (N04).
    EmptyRound,
    /// An NFS and a WebDAV candidate and no failures — services Quickthorn cannot
    /// reach, on a complete round (N17).
    UnsupportedServices,
    /// The same share mounted twice at different roots (N19).
    TwoMounts,
    /// One successful enumeration, then failures, with shares already known (N22).
    ShareError,
}

/// Names the spec passes in `QUICKTHORN_NETWORKING_SCENARIO`. An unknown or absent
/// value is the default fixture, never a half-configured one.
pub(crate) fn scenario_from_name(name: &str) -> Scenario {
    match name.trim() {
        "empty" => Scenario::EmptyRound,
        "unsupported" => Scenario::UnsupportedServices,
        "two-mounts" => Scenario::TwoMounts,
        "share-error" => Scenario::ShareError,
        _ => Scenario::Default,
    }
}

fn scenario_from_env() -> Scenario {
    std::env::var(SCENARIO_ENV)
        .map(|value| scenario_from_name(&value))
        .unwrap_or(Scenario::Default)
}

/// The name the spec reads back, so a run can prove which fixture it drove
/// instead of assuming the environment reached the process.
pub(crate) fn scenario_name(scenario: Scenario) -> &'static str {
    match scenario {
        Scenario::Default => "default",
        Scenario::EmptyRound => "empty",
        Scenario::UnsupportedServices => "unsupported",
        Scenario::TwoMounts => "two-mounts",
        Scenario::ShareError => "share-error",
    }
}

#[derive(Clone)]
struct FixedDriveProbe(Arc<Mutex<DriveSnapshot>>);

impl DriveProbe for FixedDriveProbe {
    fn probe(&self) -> DriveSnapshot {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

pub(crate) struct NetworkingInjection {
    pub drives: DriveCache,
    pub discovery: Arc<dyn DiscoveryProbe>,
    pub opener: Arc<dyn SystemOpener>,
    pub smb_network: Arc<FakeSmbNetwork>,
    // Read only by the Unix-only fixture tests below.
    #[cfg(all(test, unix))]
    pub release: Arc<AtomicBool>,
}

/// Simulate a mount only for the owned sibling fixture; never call the OS.
struct FixtureMountOpener {
    recorder: Arc<FakeOpener>,
    drives: Arc<Mutex<DriveSnapshot>>,
    public: DriveEntry,
}
impl SystemOpener for FixtureMountOpener {
    fn open(&self, path: &Path) -> Result<(), OpenerError> {
        self.recorder.open(path)
    }
    fn open_url(&self, url: &str) -> Result<(), OpenerError> {
        self.recorder.open_url(url)
    }
    fn invoke_wait(&self, argv: &[String], budget: Duration) -> Result<(), OpenerError> {
        self.recorder.invoke_wait(argv, budget)?;
        let expected = quickthorn_platform::smb_mount::plan_smb_mount("atheneum.local", "Public")
            .map_err(|error| OpenerError::NotConfigured {
            hint: error.to_string(),
        })?;
        if argv == expected.invoke {
            let mut snapshot = self.drives.lock().unwrap_or_else(|p| p.into_inner());
            if !snapshot
                .entries
                .iter()
                .any(|entry| entry.root == self.public.root)
            {
                snapshot.entries.push(self.public.clone());
            }
        }
        Ok(())
    }
}

#[derive(Clone)]
struct ReleaseGatedDiscovery {
    released: Arc<AtomicBool>,
    after_release: FakeDiscovery,
}

impl DiscoveryProbe for ReleaseGatedDiscovery {
    fn browse(&self, timeout: Duration) -> DiscoverySnapshot {
        if !self.released.load(Ordering::Acquire) {
            return DiscoverySnapshot::default();
        }
        self.after_release.browse(timeout)
    }
}

#[derive(Clone)]
struct FixtureFacts {
    reachable_label: String,
    reachable_root: String,
    reachable_location_id: String,
    unavailable_label: String,
    smb_host: String,
    assisted_smb_host: String,
    assisted_smb_share: String,
    sftp_host: String,
    sftp_instance: String,
    extra_service_type: String,
    extra_host: String,
    device_label: String,
    device_info_service_type: String,
    wsd_service_type: String,
    wsd_host: String,
    partial_error_service: String,
    expected_discovery_count: usize,
    drive_error_kind: String,
    scenario: Scenario,
    system_storage_root: String,
    system_storage_label: String,
    nfs_host: String,
    release: Arc<AtomicBool>,
    opener: Arc<FakeOpener>,
}

static FIXTURE: Mutex<Option<FixtureFacts>> = Mutex::new(None);

/// Build drive and discovery fixtures before the workspace opens, for the
/// scenario named in the environment.
pub(crate) fn prepare_before_shell_open(root: &Path) -> Result<NetworkingInjection, String> {
    prepare_scenario(root, scenario_from_env())
}

/// Build the fixtures for one explicit scenario.
///
/// Separate from the environment read so the tests below can drive each
/// scenario without a process-global variable two parallel tests would share.
pub(crate) fn prepare_scenario(
    root: &Path,
    scenario: Scenario,
) -> Result<NetworkingInjection, String> {
    let reachable_root = root.join(REACHABLE_MOUNT_NAME);
    let unavailable_root = root.join("offline-nas");
    let reachable_child = reachable_root.join(REACHABLE_CHILD);
    std::fs::create_dir_all(&reachable_child)
        .map_err(|error| format!("create networking reachable fixture: {error}"))?;
    std::fs::write(
        reachable_child.join("network-marker.txt"),
        b"network fixture\n",
    )
    .map_err(|error| format!("write networking reachable fixture: {error}"))?;

    let mut entries = vec![
        DriveEntry {
            root: root.to_path_buf(),
            label: "Launch-root".to_owned(),
            kind: VolumeKind::System,
            media: quickthorn_platform::drives::MediaKind::Unknown,
            access: DriveAccess::Reachable,
            total_bytes: None,
            available_bytes: None,
            smb_identity: None,
        },
        DriveEntry {
            root: reachable_root.clone(),
            label: REACHABLE_LABEL.to_owned(),
            kind: VolumeKind::Network,
            media: quickthorn_platform::drives::MediaKind::Unknown,
            access: DriveAccess::Reachable,
            total_bytes: None,
            available_bytes: None,
            smb_identity: quickthorn_platform::drives::SmbIdentity::from_gvfs_root(&reachable_root),
        },
        DriveEntry {
            root: unavailable_root.clone(),
            label: UNAVAILABLE_LABEL.to_owned(),
            kind: VolumeKind::Network,
            media: quickthorn_platform::drives::MediaKind::Unknown,
            access: DriveAccess::Unavailable,
            total_bytes: None,
            available_bytes: None,
            smb_identity: None,
        },
    ];
    // N19: the same share mounted twice. Two different roots, one canonical
    // identity, so the catalogue merges them into one row with two mounts and
    // opening has to ask which. Each root carries its own marker file, so a
    // test can tell which mount was actually opened.
    let system_storage_root = root.join("gvfs-system").join(SYSTEM_STORAGE_MOUNT_NAME);
    if scenario == Scenario::TwoMounts {
        std::fs::create_dir_all(&system_storage_root)
            .map_err(|error| format!("create second storage mount fixture: {error}"))?;
        std::fs::write(
            system_storage_root.join("system-storage-marker.txt"),
            b"system storage mount only\n",
        )
        .map_err(|error| format!("write second storage mount fixture: {error}"))?;
        entries.push(DriveEntry {
            root: system_storage_root.clone(),
            label: SYSTEM_STORAGE_LABEL.to_owned(),
            kind: VolumeKind::Network,
            media: quickthorn_platform::drives::MediaKind::Unknown,
            access: DriveAccess::Reachable,
            total_bytes: None,
            available_bytes: None,
            smb_identity: quickthorn_platform::drives::SmbIdentity::from_gvfs_root(
                &system_storage_root,
            ),
        });
    }
    let errors = vec![PlatformError::DriveUnavailable {
        root: unavailable_root.display().to_string(),
        reason: "deterministic acceptance fixture: network share unavailable".to_owned(),
    }];
    let snapshot = DriveSnapshot { entries, errors };
    let unavailable_display = unavailable_root.display().to_string();
    let drive_error_kind = match snapshot.errors.as_slice() {
        [PlatformError::DriveUnavailable { root, .. }] if root == &unavailable_display => {
            "DriveUnavailable"
        }
        _ => "missing",
    };

    let mdns_services = vec![
        DiscoveredService {
            instance_name: "Atheneum-NAS".to_owned(),
            service_type: SERVICE_TYPE_SMB.to_owned(),
            host: SMB_HOST.to_owned(),
            port: 445,
            txt: HashMap::new(),
        },
        DiscoveredService {
            instance_name: "Assisted-NAS".to_owned(),
            service_type: SERVICE_TYPE_SMB.to_owned(),
            host: ASSISTED_SMB_HOST.to_owned(),
            port: 445,
            txt: HashMap::new(),
        },
        DiscoveredService {
            instance_name: SFTP_INSTANCE.to_owned(),
            service_type: SERVICE_TYPE_SFTP_SSH.to_owned(),
            host: SFTP_HOST.to_owned(),
            port: 22,
            txt: HashMap::new(),
        },
        DiscoveredService {
            instance_name: "archive-nas".to_owned(),
            service_type: SERVICE_TYPE_WEBDAV.to_owned(),
            host: EXTRA_HOST.to_owned(),
            port: 80,
            txt: HashMap::new(),
        },
        DiscoveredService {
            instance_name: "archive-nas".to_owned(),
            service_type: SERVICE_TYPE_DEVICE_INFO.to_owned(),
            host: EXTRA_HOST.to_owned(),
            port: 0,
            txt: HashMap::from([("model".to_owned(), DEVICE_LABEL.to_owned())]),
        },
    ];
    let mdns_published = DiscoverySnapshot {
        services: mdns_services,
        errors: Vec::new(),
    };
    let wsd_published = DiscoverySnapshot {
        services: vec![DiscoveredService {
            instance_name: WSD_INSTANCE.to_owned(),
            service_type: SERVICE_TYPE_WSD_COMPUTER.to_owned(),
            host: WSD_HOST.to_owned(),
            port: 445,
            txt: HashMap::from([("source".to_owned(), "ws-discovery".to_owned())]),
        }],
        errors: vec![DiscoveryError::BrowseFailed {
            service_type: PARTIAL_ERROR_SERVICE.to_owned(),
            reason: "deterministic WS-Discovery partial failure".to_owned(),
        }],
    };
    // Services Quickthorn can name but cannot reach (N17). NFS classifies as
    // `OsMount` and WebDAV as `External`; both arrive with the platform's own
    // capability hint, which is what the row explains.
    let unsupported_published = DiscoverySnapshot {
        services: vec![
            DiscoveredService {
                instance_name: NFS_INSTANCE.to_owned(),
                service_type: SERVICE_TYPE_NFS.to_owned(),
                host: NFS_HOST.to_owned(),
                port: 2049,
                txt: HashMap::new(),
            },
            DiscoveredService {
                instance_name: "archive-nas".to_owned(),
                service_type: SERVICE_TYPE_WEBDAV.to_owned(),
                host: EXTRA_HOST.to_owned(),
                port: 80,
                txt: HashMap::new(),
            },
        ],
        errors: Vec::new(),
    };
    // A round that observed nothing and failed at nothing is a success, so the
    // second probe must publish no error either — otherwise the round is
    // Partial and N04 would be indistinguishable from N05.
    let (mdns_published, wsd_published, expected_discovery_count) = match scenario {
        Scenario::Default | Scenario::TwoMounts | Scenario::ShareError => {
            (mdns_published, wsd_published, 5)
        }
        Scenario::EmptyRound => (
            DiscoverySnapshot::default(),
            DiscoverySnapshot::default(),
            0,
        ),
        Scenario::UnsupportedServices => (unsupported_published, DiscoverySnapshot::default(), 2),
    };
    let release = Arc::new(AtomicBool::new(false));
    let mdns = ReleaseGatedDiscovery {
        released: Arc::clone(&release),
        after_release: FakeDiscovery::scripted(vec![DiscoverySnapshot::default(), mdns_published]),
    };
    let wsd = ReleaseGatedDiscovery {
        released: Arc::clone(&release),
        after_release: FakeDiscovery::scripted(vec![DiscoverySnapshot::default(), wsd_published]),
    };
    let discovery = CompositeDiscoveryProbe::new(Arc::new(mdns), Arc::new(wsd));
    let opener = Arc::new(FakeOpener::new());
    let public_root = root.join("smb-share:server=atheneum.local,share=Public");
    std::fs::create_dir_all(&public_root).map_err(|e| e.to_string())?;
    std::fs::write(reachable_root.join("storage-marker.txt"), b"storage only\n")
        .map_err(|e| e.to_string())?;
    std::fs::write(public_root.join("public-marker.txt"), b"public only\n")
        .map_err(|e| e.to_string())?;
    let snapshot = Arc::new(Mutex::new(snapshot));
    let smb_network = Arc::new(FakeSmbNetwork::new());
    if scenario == Scenario::ShareError {
        // N22: one enumeration that succeeds, so shares become known, and
        // nothing after it. `FakeSmbNetwork` answers an exhausted script with
        // `SmbNetworkError::Failed`, which is the real failure path — the
        // fixture never fabricates an empty success.
        let mut shares = Vec::new();
        for share in SHARE_ERROR_SHARES {
            shares.push(
                quickthorn_platform::drives::SmbIdentity::new("atheneum.local", share)
                    .ok_or("invalid fixture identity")?,
            );
        }
        smb_network.push_browse(Ok(SmbBrowseResult {
            shares,
            truncated: false,
        }));
    } else {
        for _ in 0..32 {
            smb_network.push_browse(Ok(SmbBrowseResult {
                shares: vec![quickthorn_platform::drives::SmbIdentity::new(
                    "atheneum.local",
                    "Public",
                )
                .ok_or("invalid fixture identity")?],
                truncated: false,
            }));
        }
    }
    let changed = snapshot.clone();
    smb_network.set_disconnect_handler(move |target| {
        let mut snapshot = changed.lock().map_err(|_| SmbNetworkError::Failed)?;
        if !snapshot.entries.iter().any(|entry| {
            entry.root == target.root && entry.smb_identity.as_ref() == Some(&target.identity)
        }) {
            return Err(SmbNetworkError::Failed);
        }
        snapshot.entries.retain(|entry| entry.root != target.root);
        Ok(())
    });
    let mount_opener = Arc::new(FixtureMountOpener {
        recorder: opener.clone(),
        drives: snapshot.clone(),
        public: DriveEntry {
            root: public_root.clone(),
            label: "Public on atheneum.local".into(),
            kind: VolumeKind::Network,
            media: quickthorn_platform::drives::MediaKind::Unknown,
            access: DriveAccess::Reachable,
            total_bytes: None,
            available_bytes: None,
            smb_identity: quickthorn_platform::drives::SmbIdentity::from_gvfs_root(&public_root),
        },
    });

    let facts = FixtureFacts {
        reachable_label: REACHABLE_LABEL.to_owned(),
        reachable_root: reachable_root.display().to_string(),
        reachable_location_id: quickthorn_core::location_id(&reachable_root),
        unavailable_label: UNAVAILABLE_LABEL.to_owned(),
        smb_host: SMB_HOST.to_owned(),
        assisted_smb_host: ASSISTED_SMB_HOST.to_owned(),
        assisted_smb_share: ASSISTED_SMB_SHARE.to_owned(),
        sftp_host: SFTP_HOST.to_owned(),
        sftp_instance: SFTP_INSTANCE.to_owned(),
        extra_service_type: SERVICE_TYPE_WEBDAV.to_owned(),
        extra_host: EXTRA_HOST.to_owned(),
        device_label: DEVICE_LABEL.to_owned(),
        device_info_service_type: SERVICE_TYPE_DEVICE_INFO.to_owned(),
        wsd_service_type: SERVICE_TYPE_WSD_COMPUTER.to_owned(),
        wsd_host: WSD_HOST.to_owned(),
        partial_error_service: PARTIAL_ERROR_SERVICE.to_owned(),
        expected_discovery_count,
        drive_error_kind: drive_error_kind.to_owned(),
        scenario,
        system_storage_root: system_storage_root.display().to_string(),
        system_storage_label: SYSTEM_STORAGE_LABEL.to_owned(),
        nfs_host: NFS_HOST.to_owned(),
        release: Arc::clone(&release),
        opener: Arc::clone(&opener),
    };
    let mut slot = FIXTURE
        .lock()
        .map_err(|_| "networking fixture lock poisoned".to_owned())?;
    *slot = Some(facts);

    Ok(NetworkingInjection {
        drives: DriveCache::new(Box::new(FixedDriveProbe(snapshot))),
        discovery: Arc::new(discovery),
        opener: mount_opener,
        smb_network,
        #[cfg(all(test, unix))]
        release,
    })
}

fn with_fixture<T>(f: impl FnOnce(&FixtureFacts) -> T) -> Result<T, String> {
    let slot = FIXTURE
        .lock()
        .map_err(|_| "networking fixture lock poisoned".to_owned())?;
    let fixture = slot
        .as_ref()
        .ok_or_else(|| "networking autorun fixture was not prepared".to_owned())?;
    Ok(f(fixture))
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NetworkingAutorunFixtureInfo {
    reachable_label: String,
    reachable_root: String,
    reachable_location_id: String,
    unavailable_label: String,
    smb_host: String,
    assisted_smb_host: String,
    assisted_smb_share: String,
    sftp_host: String,
    sftp_nickname: String,
    manual_sftp_address: String,
    manual_sftp_nickname: String,
    manual_sftp_host: String,
    manual_sftp_port: u16,
    manual_sftp_username: String,
    manual_sftp_remote_root: String,
    manual_sftp_auto_reconnect: bool,
    extra_service_type: String,
    extra_host: String,
    device_label: String,
    device_info_service_type: String,
    wsd_service_type: String,
    wsd_host: String,
    partial_error_service: String,
    expected_discovery_count: usize,
    /// Which scenario this process actually prepared.
    scenario: String,
    system_storage_root: String,
    system_storage_label: String,
    nfs_host: String,
    share_error_shares: Vec<String>,
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NetworkingAutorunResult {
    ok: bool,
    late_arrival: bool,
    event_query: bool,
    menu_live: bool,
    mdns_extra: bool,
    ws_computer: bool,
    device_label: bool,
    device_info_absent: bool,
    advisory_inert: bool,
    partial_error: bool,
    sftp_prefill: bool,
    manual_dialog: bool,
    manual_address_filled: bool,
    manual_saved: bool,
    manual_pane_unchanged: bool,
    manual_credentials_present: bool,
    manual_connection_count_before: usize,
    manual_connection_count_after: usize,
    saved_nickname: Option<String>,
    saved_host: Option<String>,
    saved_port: Option<u16>,
    saved_username: Option<String>,
    saved_remote_root: Option<String>,
    saved_auto_reconnect: Option<bool>,
    saved_credential_present: Option<bool>,
    saved_connected: Option<bool>,
    assisted_dialog: bool,
    assisted_plan: bool,
    assisted_copied: bool,
    assisted_opened: bool,
    assisted_credentials_present: bool,
    assisted_state_unchanged: bool,
    discovery_count: usize,
    smb_host: Option<String>,
    smb_location_id: Option<String>,
    assisted_smb_host: Option<String>,
    assisted_smb_location_id: Option<String>,
    assisted_plan_url: Option<String>,
    assisted_plan_command: Option<String>,
    assisted_copied_command: Option<String>,
    sftp_host: Option<String>,
    partial_error_service: Option<String>,
    reachable_availability: Option<String>,
    unavailable_availability: Option<String>,
    prefill_nickname: Option<String>,
    prefill_host: Option<String>,
    prefill_port: Option<u16>,
    prefill_username: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
struct NetworkingVerdict {
    passed: bool,
    mdns_extra: bool,
    ws_computer: bool,
    device_label: bool,
    advisory_inert: bool,
    smb_correlated: bool,
    sftp_present: bool,
    partial_error: bool,
    sftp_prefill: bool,
    assisted_discovered: bool,
    assisted_dialog: bool,
    assisted_plan: bool,
    assisted_copied: bool,
    assisted_opened: bool,
    assisted_credentials_absent: bool,
    assisted_state_unchanged: bool,
    assisted_url: String,
    manual_route: bool,
    manual_frontend_saved: bool,
    manual_domain_saved: bool,
    secrets_absent: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct DomainVerdict {
    mdns_extra: bool,
    ws_computer: bool,
    device_label: bool,
    device_info_absent: bool,
    smb_correlated: bool,
    assisted_discovered: bool,
    sftp_present: bool,
    partial_error: bool,
    discovery_count: usize,
}

fn domain_verdict(
    discovered: &quickthorn_api::DiscoveredLocations,
    fixture: &FixtureFacts,
) -> DomainVerdict {
    let extra = discovered.candidates.iter().find(|candidate| {
        candidate.service_type == fixture.extra_service_type
            && candidate.host == fixture.extra_host
            && candidate.kind == quickthorn_api::DiscoveredKind::External
    });
    let wsd = discovered.candidates.iter().find(|candidate| {
        candidate.service_type == fixture.wsd_service_type
            && candidate.host == fixture.wsd_host
            && candidate.kind == quickthorn_api::DiscoveredKind::OsMount
    });
    DomainVerdict {
        mdns_extra: extra.is_some(),
        ws_computer: wsd.is_some(),
        device_label: extra
            .is_some_and(|candidate| candidate.instance_name == fixture.device_label),
        device_info_absent: discovered
            .candidates
            .iter()
            .all(|candidate| candidate.service_type != fixture.device_info_service_type),
        smb_correlated: discovered.candidates.iter().any(|candidate| {
            candidate.kind == quickthorn_api::DiscoveredKind::Smb
                && candidate.host == fixture.smb_host
                && candidate.location_id.as_deref() == Some(fixture.reachable_location_id.as_str())
        }),
        assisted_discovered: discovered.candidates.iter().any(|candidate| {
            candidate.kind == quickthorn_api::DiscoveredKind::Smb
                && candidate.host == fixture.assisted_smb_host
                && candidate.location_id.is_none()
        }),
        sftp_present: discovered.candidates.iter().any(|candidate| {
            candidate.kind == quickthorn_api::DiscoveredKind::Sftp
                && candidate.host == fixture.sftp_host
        }),
        partial_error: discovered
            .errors
            .iter()
            .any(|error| error.service_type == fixture.partial_error_service),
        discovery_count: discovered.candidates.len(),
    }
}

fn fresh_assistance(
    state: &crate::ShellState,
    fixture: &FixtureFacts,
) -> Result<quickthorn_api::SmbMountAssistance, String> {
    let request = quickthorn_api::SmbMountAssistanceRequest {
        host: fixture.assisted_smb_host.clone(),
        share: fixture.assisted_smb_share.clone(),
    };
    match crate::bridge::ask(state, quickthorn_api::Query::SmbMountAssistance(request))
        .map_err(|error| format!("fresh SMB assistance query failed: {error:?}"))?
    {
        quickthorn_api::QueryResult::SmbMountAssistance(plan) => Ok(plan),
        other => Err(format!("fresh SMB assistance query returned {other:?}")),
    }
}

fn fresh_domain_verdict(
    state: &crate::ShellState,
    fixture: &FixtureFacts,
) -> Result<DomainVerdict, String> {
    match crate::bridge::ask(state, quickthorn_api::Query::DiscoveredLocations)
        .map_err(|error| format!("fresh discovered-locations query failed: {error:?}"))?
    {
        quickthorn_api::QueryResult::DiscoveredLocations(discovered) => {
            Ok(domain_verdict(&discovered, fixture))
        }
        other => Err(format!(
            "fresh discovered-locations query returned {other:?}"
        )),
    }
}

fn fresh_connections(
    state: &crate::ShellState,
) -> Result<Vec<quickthorn_api::ConnectionInfo>, String> {
    match crate::bridge::ask(state, quickthorn_api::Query::Connections)
        .map_err(|error| format!("fresh connections query failed: {error:?}"))?
    {
        quickthorn_api::QueryResult::Connections(connections) => Ok(connections),
        other => Err(format!("fresh connections query returned {other:?}")),
    }
}

fn manual_connection_saved(connections: &[quickthorn_api::ConnectionInfo]) -> bool {
    matches!(connections, [connection]
        if connection.nickname == MANUAL_SFTP_NICKNAME
            && connection.kind == quickthorn_api::ConnectionKind::Sftp
            && connection.host == MANUAL_SFTP_HOST
            && connection.port == MANUAL_SFTP_PORT
            && connection.username == MANUAL_SFTP_USERNAME
            && connection.remote_root.as_deref() == Some(MANUAL_SFTP_REMOTE_ROOT)
            && connection.auto_reconnect
            && !connection.connected
            && !connection.credential_present)
}

fn judge(
    result: &NetworkingAutorunResult,
    fixture: &FixtureFacts,
    domain: &DomainVerdict,
    plan: &quickthorn_api::SmbMountAssistance,
    connections: &[quickthorn_api::ConnectionInfo],
) -> NetworkingVerdict {
    let smb_correlated = domain.smb_correlated
        && result.smb_host.as_deref() == Some(fixture.smb_host.as_str())
        && result.smb_location_id.as_deref() == Some(fixture.reachable_location_id.as_str());
    let sftp_present =
        domain.sftp_present && result.sftp_host.as_deref() == Some(fixture.sftp_host.as_str());
    let partial_error = domain.partial_error
        && result.partial_error
        && result.partial_error_service.as_deref() == Some(fixture.partial_error_service.as_str());
    let mdns_extra = domain.mdns_extra && result.mdns_extra;
    let ws_computer = domain.ws_computer && result.ws_computer;
    let device_label = domain.device_label
        && domain.device_info_absent
        && result.device_label
        && result.device_info_absent;
    let advisory_inert = result.advisory_inert;
    let sftp_prefill = result.sftp_prefill
        && result.prefill_nickname.as_deref() == Some(fixture.sftp_instance.as_str())
        && result.prefill_host.as_deref() == Some(fixture.sftp_host.as_str())
        && result.prefill_port == Some(22)
        && result.prefill_username.as_deref() == Some("");
    let assisted_discovered = domain.assisted_discovered
        && result.assisted_smb_host.as_deref() == Some(fixture.assisted_smb_host.as_str())
        && result.assisted_smb_location_id.is_none();
    let assisted_credentials_absent = !result.assisted_credentials_present;
    let assisted_plan = result.assisted_plan
        && plan.url == ASSISTED_SMB_URL
        && result.assisted_plan_url.as_deref() == Some(plan.url.as_str())
        && result.assisted_plan_command.as_deref() == Some(plan.command.as_str());
    let assisted_copied = result.assisted_copied
        && result.assisted_copied_command.as_deref() == Some(plan.command.as_str());
    let assisted_opened = result.assisted_opened
        && fixture.opener.mounted_urls() == vec![plan.url.clone()]
        && fixture.opener.opened_urls().is_empty();
    let manual_route = result.manual_dialog
        && result.manual_address_filled
        && result.manual_saved
        && result.manual_pane_unchanged
        && result.manual_connection_count_before == 0
        && result.manual_connection_count_after == 1;
    let manual_frontend_saved = result.saved_nickname.as_deref() == Some(MANUAL_SFTP_NICKNAME)
        && result.saved_host.as_deref() == Some(MANUAL_SFTP_HOST)
        && result.saved_port == Some(MANUAL_SFTP_PORT)
        && result.saved_username.as_deref() == Some(MANUAL_SFTP_USERNAME)
        && result.saved_remote_root.as_deref() == Some(MANUAL_SFTP_REMOTE_ROOT)
        && result.saved_auto_reconnect == Some(true)
        && result.saved_credential_present == Some(false)
        && result.saved_connected == Some(false);
    let manual_domain_saved = manual_connection_saved(connections);
    let secrets_absent = !result.manual_credentials_present
        && assisted_credentials_absent
        && result.saved_credential_present == Some(false);
    let passed = result.ok
        && result.late_arrival
        && result.event_query
        && result.menu_live
        && result.discovery_count == fixture.expected_discovery_count
        && domain.discovery_count == fixture.expected_discovery_count
        && mdns_extra
        && ws_computer
        && device_label
        && advisory_inert
        && smb_correlated
        && sftp_present
        && partial_error
        && result.reachable_availability.as_deref() == Some("Available")
        && result.unavailable_availability.as_deref() == Some("Unavailable")
        && fixture.drive_error_kind == "DriveUnavailable"
        && sftp_prefill
        && assisted_discovered
        && result.assisted_dialog
        && assisted_plan
        && assisted_copied
        && assisted_opened
        && assisted_credentials_absent
        && result.assisted_state_unchanged
        && manual_route
        && manual_frontend_saved
        && manual_domain_saved
        && secrets_absent;
    NetworkingVerdict {
        passed,
        mdns_extra,
        ws_computer,
        device_label,
        advisory_inert,
        smb_correlated,
        sftp_present,
        partial_error,
        sftp_prefill,
        assisted_discovered,
        assisted_dialog: result.assisted_dialog,
        assisted_plan,
        assisted_copied,
        assisted_opened,
        assisted_credentials_absent,
        assisted_state_unchanged: result.assisted_state_unchanged,
        assisted_url: plan.url.clone(),
        manual_route,
        manual_frontend_saved,
        manual_domain_saved,
        secrets_absent,
    }
}

#[tauri::command]
pub(crate) fn networking_autorun_requested() -> bool {
    crate::acceptance::autorun_mode() == crate::acceptance::AutorunMode::Networking
}

#[tauri::command]
pub(crate) fn networking_autorun_should_drive() -> bool {
    std::env::var_os("QUICKTHORN_NETWORKING_PLAYWRIGHT").as_deref()
        != Some(std::ffi::OsStr::new("1"))
}

#[tauri::command]
pub(crate) fn networking_autorun_fixture() -> Result<NetworkingAutorunFixtureInfo, String> {
    with_fixture(|fixture| NetworkingAutorunFixtureInfo {
        reachable_label: fixture.reachable_label.clone(),
        reachable_root: fixture.reachable_root.clone(),
        reachable_location_id: fixture.reachable_location_id.clone(),
        unavailable_label: fixture.unavailable_label.clone(),
        smb_host: fixture.smb_host.clone(),
        assisted_smb_host: fixture.assisted_smb_host.clone(),
        assisted_smb_share: fixture.assisted_smb_share.clone(),
        sftp_host: fixture.sftp_host.clone(),
        sftp_nickname: fixture.sftp_instance.clone(),
        manual_sftp_address: MANUAL_SFTP_ADDRESS.to_owned(),
        manual_sftp_nickname: MANUAL_SFTP_NICKNAME.to_owned(),
        manual_sftp_host: MANUAL_SFTP_HOST.to_owned(),
        manual_sftp_port: MANUAL_SFTP_PORT,
        manual_sftp_username: MANUAL_SFTP_USERNAME.to_owned(),
        manual_sftp_remote_root: MANUAL_SFTP_REMOTE_ROOT.to_owned(),
        manual_sftp_auto_reconnect: true,
        extra_service_type: fixture.extra_service_type.clone(),
        extra_host: fixture.extra_host.clone(),
        device_label: fixture.device_label.clone(),
        device_info_service_type: fixture.device_info_service_type.clone(),
        wsd_service_type: fixture.wsd_service_type.clone(),
        wsd_host: fixture.wsd_host.clone(),
        partial_error_service: fixture.partial_error_service.clone(),
        expected_discovery_count: fixture.expected_discovery_count,
        scenario: scenario_name(fixture.scenario).to_owned(),
        system_storage_root: fixture.system_storage_root.clone(),
        system_storage_label: fixture.system_storage_label.clone(),
        nfs_host: fixture.nfs_host.clone(),
        share_error_shares: SHARE_ERROR_SHARES
            .iter()
            .map(|share| (*share).to_owned())
            .collect(),
    })
}

/// Acceptance-only gate: production networking never exposes a release command.
#[tauri::command]
pub(crate) fn release_networking_discovery() -> Result<(), String> {
    with_fixture(|fixture| fixture.release.store(true, Ordering::Release))
}

#[tauri::command]
pub(crate) fn report_networking_result(
    state: tauri::State<'_, crate::ShellState>,
    result: NetworkingAutorunResult,
) {
    let evaluated = with_fixture(|fixture| {
        let domain = fresh_domain_verdict(&state, fixture)?;
        let plan = fresh_assistance(&state, fixture)?;
        let connections = fresh_connections(&state)?;
        Ok::<_, String>((
            judge(&result, fixture, &domain, &plan, &connections),
            fixture.clone(),
        ))
    })
    .and_then(std::convert::identity);
    let passed = evaluated.as_ref().is_ok_and(|(verdict, _)| verdict.passed);
    match evaluated {
        Ok((verdict, fixture)) if verdict.passed => {
            println!(
                "{NETWORKING_BROADER_DISCOVERY_OK} mdns_extra={} ws_computer={} \
             device_label={} advisory_inert={} partial_error={} sftp_prefill={} \
             late_arrival={} event_query={} menu_live={} discovery_count={} smb_correlated={} \
             sftp_present={} reachable={} unavailable={} drive_error={}",
                verdict.mdns_extra,
                verdict.ws_computer,
                verdict.device_label,
                verdict.advisory_inert,
                verdict.partial_error,
                verdict.sftp_prefill,
                result.late_arrival,
                result.event_query,
                result.menu_live,
                result.discovery_count,
                verdict.smb_correlated,
                verdict.sftp_present,
                result
                    .reachable_availability
                    .as_deref()
                    .unwrap_or("missing"),
                result
                    .unavailable_availability
                    .as_deref()
                    .unwrap_or("missing"),
                fixture.drive_error_kind,
            );
            println!(
                "{NETWORKING_ASSISTED_MOUNT_OK} dialog={} plan={} copied={} opened={} \
                 credentials={} state_unchanged={} discovered={} url={}",
                verdict.assisted_dialog,
                verdict.assisted_plan,
                verdict.assisted_copied,
                verdict.assisted_opened,
                !verdict.assisted_credentials_absent,
                verdict.assisted_state_unchanged,
                verdict.assisted_discovered,
                verdict.assisted_url,
            );
            println!(
                "{NETWORKING_ADD_LOCATION_OK} manual={} sftp_saved={} smb_plan={} \
                 smb_opened={} secrets={} pane_unchanged={} connection_count={}",
                verdict.manual_route,
                verdict.manual_frontend_saved && verdict.manual_domain_saved,
                verdict.assisted_plan,
                verdict.assisted_opened,
                !verdict.secrets_absent,
                result.manual_pane_unchanged,
                result.manual_connection_count_after,
            );
        }
        Ok((verdict, _)) => eprintln!(
            "quickthorn-desktop networking autorun: loop not proven \
             (mdns_extra={}, ws_computer={}, device_label={}, advisory_inert={}, \
             late_arrival={}, event_query={}, menu_live={}, sftp_prefill={}, count={}, \
             smb_correlated={}, sftp_present={}, partial_error={}, reachable={}, unavailable={})",
            verdict.mdns_extra,
            verdict.ws_computer,
            verdict.device_label,
            verdict.advisory_inert,
            result.late_arrival,
            result.event_query,
            result.menu_live,
            verdict.sftp_prefill,
            result.discovery_count,
            verdict.smb_correlated,
            verdict.sftp_present,
            verdict.partial_error,
            result
                .reachable_availability
                .as_deref()
                .unwrap_or("missing"),
            result
                .unavailable_availability
                .as_deref()
                .unwrap_or("missing"),
        ),
        Err(reason) => eprintln!("quickthorn-desktop networking autorun: {reason}"),
    }
    use std::io::Write;
    let _ = std::io::stdout().flush();
    std::process::exit(i32::from(!passed));
}

#[cfg(test)]
mod tests {
    use super::*;
    use quickthorn_platform::opener::SystemOpener;

    // The fixture mirrors gvfs (`smb-share:server=…` needs `:` in a file
    // name) and an `smb://` mount argv; neither exists on Windows.
    #[cfg(unix)]
    #[test]
    fn fixture_keeps_reachable_and_unavailable_network_siblings() {
        let root = tempfile::tempdir().expect("temp root");
        let injection = prepare_before_shell_open(root.path()).expect("fixture");
        let snapshot = injection.drives.read();
        let network: Vec<_> = snapshot
            .entries
            .iter()
            .filter(|entry| entry.kind == VolumeKind::Network)
            .collect();
        assert_eq!(network.len(), 2);
        assert!(network
            .iter()
            .any(|entry| entry.access == DriveAccess::Reachable));
        assert!(network
            .iter()
            .any(|entry| entry.access == DriveAccess::Unavailable));
        assert!(matches!(
            snapshot.errors.as_slice(),
            [PlatformError::DriveUnavailable { .. }]
        ));
    }

    // The fixture mirrors gvfs (`smb-share:server=…` needs `:` in a file
    // name) and an `smb://` mount argv; neither exists on Windows.
    #[cfg(unix)]
    #[test]
    fn share_controls_fixture_mounts_public_and_disconnects_only_storage() {
        use quickthorn_platform::smb_network::{SmbMountTarget, SmbNetwork, SmbRequest};
        let root = tempfile::tempdir().expect("temp root");
        let injection = prepare_before_shell_open(root.path()).expect("fixture");
        let plan = quickthorn_platform::smb_mount::plan_smb_mount("atheneum.local", "Public")
            .expect("fixture plan");
        injection
            .opener
            .invoke_wait(&plan.invoke, Duration::from_secs(1))
            .expect("mount");
        let snapshot = injection.drives.refresh();
        let storage = snapshot
            .entries
            .iter()
            .find(|entry| entry.label == REACHABLE_LABEL)
            .expect("storage");
        injection
            .smb_network
            .disconnect(
                &SmbMountTarget {
                    root: storage.root.clone(),
                    identity: storage.smb_identity.clone().expect("identity"),
                },
                &SmbRequest::default(),
            )
            .expect("disconnect");
        let after = injection.drives.refresh();
        assert!(!after.entries.iter().any(|entry| entry.root == storage.root));
        let public = after
            .entries
            .iter()
            .find(|entry| {
                entry
                    .smb_identity
                    .as_ref()
                    .is_some_and(|id| id.share == "Public")
            })
            .expect("public retained");
        assert_eq!(
            std::fs::read_to_string(public.root.join("public-marker.txt")).expect("public marker"),
            "public only\n"
        );
        assert_eq!(
            std::fs::read_to_string(storage.root.join("storage-marker.txt"))
                .expect("storage data untouched"),
            "storage only\n"
        );
    }

    fn passing_result(fixture: &FixtureFacts) -> NetworkingAutorunResult {
        NetworkingAutorunResult {
            ok: true,
            late_arrival: true,
            event_query: true,
            menu_live: true,
            mdns_extra: true,
            ws_computer: true,
            device_label: true,
            device_info_absent: true,
            advisory_inert: true,
            partial_error: true,
            sftp_prefill: true,
            manual_dialog: true,
            manual_address_filled: true,
            manual_saved: true,
            manual_pane_unchanged: true,
            manual_credentials_present: false,
            manual_connection_count_before: 0,
            manual_connection_count_after: 1,
            saved_nickname: Some(MANUAL_SFTP_NICKNAME.to_owned()),
            saved_host: Some(MANUAL_SFTP_HOST.to_owned()),
            saved_port: Some(MANUAL_SFTP_PORT),
            saved_username: Some(MANUAL_SFTP_USERNAME.to_owned()),
            saved_remote_root: Some(MANUAL_SFTP_REMOTE_ROOT.to_owned()),
            saved_auto_reconnect: Some(true),
            saved_credential_present: Some(false),
            saved_connected: Some(false),
            assisted_dialog: true,
            assisted_plan: true,
            assisted_copied: true,
            assisted_opened: true,
            assisted_credentials_present: false,
            assisted_state_unchanged: true,
            discovery_count: 5,
            smb_host: Some(SMB_HOST.to_owned()),
            smb_location_id: Some(fixture.reachable_location_id.clone()),
            assisted_smb_host: Some(ASSISTED_SMB_HOST.to_owned()),
            assisted_smb_location_id: None,
            assisted_plan_url: Some(ASSISTED_SMB_URL.to_owned()),
            assisted_plan_command: Some(passing_plan().command.clone()),
            assisted_copied_command: Some(passing_plan().command),
            sftp_host: Some(SFTP_HOST.to_owned()),
            partial_error_service: Some(PARTIAL_ERROR_SERVICE.to_owned()),
            reachable_availability: Some("Available".to_owned()),
            unavailable_availability: Some("Unavailable".to_owned()),
            prefill_nickname: Some(SFTP_INSTANCE.to_owned()),
            prefill_host: Some(SFTP_HOST.to_owned()),
            prefill_port: Some(22),
            prefill_username: Some(String::new()),
        }
    }

    fn fixture_facts() -> FixtureFacts {
        let opener = Arc::new(FakeOpener::new());
        let plan =
            quickthorn_platform::smb_mount::plan_smb_mount(ASSISTED_SMB_HOST, ASSISTED_SMB_SHARE)
                .expect("valid fixture plan");
        opener
            .invoke_wait(&plan.invoke, std::time::Duration::from_secs(1))
            .expect("record assisted mount argv");
        FixtureFacts {
            reachable_label: REACHABLE_LABEL.to_owned(),
            reachable_root: format!("/root/{REACHABLE_MOUNT_NAME}"),
            reachable_location_id: format!("loc:/root/{REACHABLE_MOUNT_NAME}"),
            unavailable_label: UNAVAILABLE_LABEL.to_owned(),
            smb_host: SMB_HOST.to_owned(),
            assisted_smb_host: ASSISTED_SMB_HOST.to_owned(),
            assisted_smb_share: ASSISTED_SMB_SHARE.to_owned(),
            sftp_host: SFTP_HOST.to_owned(),
            sftp_instance: SFTP_INSTANCE.to_owned(),
            extra_service_type: SERVICE_TYPE_WEBDAV.to_owned(),
            extra_host: EXTRA_HOST.to_owned(),
            device_label: DEVICE_LABEL.to_owned(),
            device_info_service_type: SERVICE_TYPE_DEVICE_INFO.to_owned(),
            wsd_service_type: SERVICE_TYPE_WSD_COMPUTER.to_owned(),
            wsd_host: WSD_HOST.to_owned(),
            partial_error_service: PARTIAL_ERROR_SERVICE.to_owned(),
            expected_discovery_count: 5,
            drive_error_kind: "DriveUnavailable".to_owned(),
            scenario: Scenario::Default,
            system_storage_root: format!("/root/gvfs-system/{SYSTEM_STORAGE_MOUNT_NAME}"),
            system_storage_label: SYSTEM_STORAGE_LABEL.to_owned(),
            nfs_host: NFS_HOST.to_owned(),
            release: Arc::new(AtomicBool::new(false)),
            opener,
        }
    }

    fn passing_plan() -> quickthorn_api::SmbMountAssistance {
        let plan =
            quickthorn_platform::smb_mount::plan_smb_mount(ASSISTED_SMB_HOST, ASSISTED_SMB_SHARE)
                .expect("valid fixture plan");
        quickthorn_api::SmbMountAssistance {
            os: plan.os,
            url: plan.url,
            command: plan.command,
        }
    }

    fn passing_manual_connection() -> quickthorn_api::ConnectionInfo {
        quickthorn_api::ConnectionInfo {
            transport: Default::default(),
            id: "c0a1b2c3d4e5f60a".to_owned(),
            nickname: MANUAL_SFTP_NICKNAME.to_owned(),
            kind: quickthorn_api::ConnectionKind::Sftp,
            host: MANUAL_SFTP_HOST.to_owned(),
            port: MANUAL_SFTP_PORT,
            username: MANUAL_SFTP_USERNAME.to_owned(),
            remote_root: Some(MANUAL_SFTP_REMOTE_ROOT.to_owned()),
            auto_reconnect: true,
            share: None,
            location_id: "loc:sftp:manual-user@manual-sftp.local:2202/incoming".to_owned(),
            connected: false,
            availability: quickthorn_api::LocationAvailability::Unknown,
            credential_present: false,
            auth: Default::default(),
            key_file: None,
        }
    }

    #[test]
    fn fresh_connection_verdict_requires_one_exact_secret_free_saved_record() {
        assert!(manual_connection_saved(&[passing_manual_connection()]));

        let mut wrong = passing_manual_connection();
        wrong.nickname = "wrong".to_owned();
        assert!(!manual_connection_saved(&[wrong]));

        let mut credential = passing_manual_connection();
        credential.credential_present = true;
        assert!(!manual_connection_saved(&[credential]));

        let mut connected = passing_manual_connection();
        connected.connected = true;
        assert!(!manual_connection_saved(&[connected]));

        assert!(!manual_connection_saved(&[]));
        assert!(!manual_connection_saved(&[
            passing_manual_connection(),
            passing_manual_connection(),
        ]));
    }

    fn judge_passing(
        result: &NetworkingAutorunResult,
        fixture: &FixtureFacts,
        domain: &DomainVerdict,
    ) -> NetworkingVerdict {
        let plan = passing_plan();
        judge(
            result,
            fixture,
            domain,
            &plan,
            &[passing_manual_connection()],
        )
    }

    // The fixture mirrors gvfs (`smb-share:server=…` needs `:` in a file
    // name) and an `smb://` mount argv; neither exists on Windows.
    #[cfg(unix)]
    #[test]
    fn judge_requires_each_continuous_path_boolean() {
        let fixture = fixture_facts();
        let domain = DomainVerdict {
            mdns_extra: true,
            ws_computer: true,
            device_label: true,
            device_info_absent: true,
            smb_correlated: true,
            assisted_discovered: true,
            sftp_present: true,
            partial_error: true,
            discovery_count: 5,
        };
        assert!(judge_passing(&passing_result(&fixture), &fixture, &domain).passed);
        for break_fact in [
            |result: &mut NetworkingAutorunResult| result.late_arrival = false,
            |result: &mut NetworkingAutorunResult| result.event_query = false,
            |result: &mut NetworkingAutorunResult| result.menu_live = false,
            |result: &mut NetworkingAutorunResult| result.sftp_prefill = false,
        ] {
            let mut result = passing_result(&fixture);
            break_fact(&mut result);
            assert!(!judge_passing(&result, &fixture, &domain).passed);
        }
    }

    #[test]
    fn judge_requires_each_broader_frontend_and_fresh_domain_fact() {
        let fixture = fixture_facts();
        let domain = DomainVerdict {
            mdns_extra: true,
            ws_computer: true,
            device_label: true,
            device_info_absent: true,
            smb_correlated: true,
            assisted_discovered: true,
            sftp_present: true,
            partial_error: true,
            discovery_count: 5,
        };
        for break_fact in [
            |result: &mut NetworkingAutorunResult| result.mdns_extra = false,
            |result: &mut NetworkingAutorunResult| result.ws_computer = false,
            |result: &mut NetworkingAutorunResult| result.device_label = false,
            |result: &mut NetworkingAutorunResult| result.device_info_absent = false,
            |result: &mut NetworkingAutorunResult| result.advisory_inert = false,
            |result: &mut NetworkingAutorunResult| result.partial_error = false,
        ] {
            let mut result = passing_result(&fixture);
            break_fact(&mut result);
            assert!(!judge_passing(&result, &fixture, &domain).passed);
        }

        let mut missing_domain = domain;
        missing_domain.ws_computer = false;
        assert!(!judge_passing(&passing_result(&fixture), &fixture, &missing_domain).passed);
    }

    // The fixture mirrors gvfs (`smb-share:server=…` needs `:` in a file
    // name) and an `smb://` mount argv; neither exists on Windows.
    #[cfg(unix)]
    #[test]
    fn fixture_stays_empty_until_release_then_publishes_on_a_later_browse() {
        let root = tempfile::tempdir().expect("temp root");
        let injection = prepare_before_shell_open(root.path()).expect("fixture");
        assert_eq!(
            injection.discovery.browse(Duration::ZERO),
            DiscoverySnapshot::default()
        );
        injection.release.store(true, Ordering::Release);
        assert_eq!(
            injection.discovery.browse(Duration::ZERO),
            DiscoverySnapshot::default()
        );
        let published = injection.discovery.browse(Duration::ZERO);
        let service_types = published
            .services
            .iter()
            .map(|service| service.service_type.as_str())
            .collect::<Vec<_>>();
        assert_eq!(published.services.len(), 6);
        for required in [
            SERVICE_TYPE_SMB,
            SERVICE_TYPE_SFTP_SSH,
            quickthorn_platform::discovery::SERVICE_TYPE_WEBDAV,
            quickthorn_platform::discovery::SERVICE_TYPE_DEVICE_INFO,
            quickthorn_platform::discovery::SERVICE_TYPE_WSD_COMPUTER,
        ] {
            assert!(
                service_types.contains(&required),
                "real composite fixture must publish {required}"
            );
        }
        assert_eq!(published.errors.len(), 1);
        assert!(matches!(
            published.errors.as_slice(),
            [DiscoveryError::BrowseFailed { service_type, .. }]
                if service_type == "ws-discovery"
        ));
    }

    /// Two browses after release: the script's first snapshot is empty, the
    /// second is the scenario's published one.
    #[cfg(unix)]
    fn published_after_release(injection: &NetworkingInjection) -> DiscoverySnapshot {
        injection.release.store(true, Ordering::Release);
        let _first = injection.discovery.browse(Duration::ZERO);
        injection.discovery.browse(Duration::ZERO)
    }

    #[test]
    fn scenario_names_map_to_states_and_unknown_values_stay_default() {
        for (name, expected) in [
            ("empty", Scenario::EmptyRound),
            ("unsupported", Scenario::UnsupportedServices),
            ("two-mounts", Scenario::TwoMounts),
            ("share-error", Scenario::ShareError),
            ("default", Scenario::Default),
            ("", Scenario::Default),
            ("nonsense", Scenario::Default),
        ] {
            assert_eq!(scenario_from_name(name), expected, "scenario {name}");
        }
        for scenario in [
            Scenario::Default,
            Scenario::EmptyRound,
            Scenario::UnsupportedServices,
            Scenario::TwoMounts,
            Scenario::ShareError,
        ] {
            assert_eq!(
                scenario_from_name(scenario_name(scenario)),
                scenario,
                "{scenario:?} must survive its own name"
            );
        }
    }

    // The fixture mirrors gvfs (`smb-share:server=…` needs `:` in a file
    // name) and an `smb://` mount argv; neither exists on Windows.
    #[cfg(unix)]
    #[test]
    fn empty_round_scenario_observes_nothing_and_fails_at_nothing() {
        let root = tempfile::tempdir().expect("temp root");
        let injection = prepare_scenario(root.path(), Scenario::EmptyRound).expect("fixture");
        let published = published_after_release(&injection);
        assert_eq!(published, DiscoverySnapshot::default());
        // A failure here would make the round Partial, which is N05 — the one
        // state N04 must stay distinguishable from.
        assert!(published.errors.is_empty());
    }

    // The fixture mirrors gvfs (`smb-share:server=…` needs `:` in a file
    // name) and an `smb://` mount argv; neither exists on Windows.
    #[cfg(unix)]
    #[test]
    fn unsupported_scenario_publishes_nfs_and_webdav_without_a_failure() {
        let root = tempfile::tempdir().expect("temp root");
        let injection =
            prepare_scenario(root.path(), Scenario::UnsupportedServices).expect("fixture");
        let published = published_after_release(&injection);
        let types: Vec<&str> = published
            .services
            .iter()
            .map(|service| service.service_type.as_str())
            .collect();
        assert_eq!(types, vec![SERVICE_TYPE_NFS, SERVICE_TYPE_WEBDAV]);
        assert!(published
            .services
            .iter()
            .any(|service| service.host == NFS_HOST));
        assert!(published.errors.is_empty());
        assert!(
            !types.contains(&SERVICE_TYPE_SMB) && !types.contains(&SERVICE_TYPE_SFTP_SSH),
            "N17 must not also offer a service Quickthorn can reach"
        );
    }

    // The fixture mirrors gvfs (`smb-share:server=…` needs `:` in a file
    // name) and an `smb://` mount argv; neither exists on Windows.
    #[cfg(unix)]
    #[test]
    fn two_mounts_scenario_mounts_one_share_twice_at_distinct_roots() {
        let root = tempfile::tempdir().expect("temp root");
        let injection = prepare_scenario(root.path(), Scenario::TwoMounts).expect("fixture");
        let snapshot = injection.drives.read();
        let storage: Vec<_> = snapshot
            .entries
            .iter()
            .filter(|entry| {
                entry
                    .smb_identity
                    .as_ref()
                    .is_some_and(|id| id.share == "storage")
            })
            .collect();
        assert_eq!(storage.len(), 2, "one share, two mount instances");
        assert_ne!(storage[0].root, storage[1].root);
        assert_ne!(storage[0].label, storage[1].label);
        // Same canonical host, so the catalogue merges them into one row.
        let hosts: Vec<String> = storage
            .iter()
            .filter_map(|entry| entry.smb_identity.as_ref().map(|id| id.host.clone()))
            .collect();
        assert_eq!(hosts[0], hosts[1]);
        // Each root is a real directory with its own marker, so a test can
        // tell which mount was opened rather than trusting the label.
        let markers: Vec<bool> = storage
            .iter()
            .map(|entry| entry.root.join("system-storage-marker.txt").exists())
            .collect();
        assert_eq!(markers.iter().filter(|found| **found).count(), 1);
        let default_snapshot = prepare_scenario(
            &tempfile::tempdir().expect("temp root").keep(),
            Scenario::Default,
        )
        .expect("fixture")
        .drives
        .read();
        assert_eq!(
            default_snapshot
                .entries
                .iter()
                .filter(|entry| entry
                    .smb_identity
                    .as_ref()
                    .is_some_and(|id| id.share == "storage"))
                .count(),
            1,
            "the default fixture must keep exactly one storage mount"
        );
    }

    // The fixture mirrors gvfs (`smb-share:server=…` needs `:` in a file
    // name) and an `smb://` mount argv; neither exists on Windows.
    #[cfg(unix)]
    #[test]
    fn share_error_scenario_succeeds_once_then_fails_with_shares_already_known() {
        use quickthorn_platform::smb_network::{SmbNetwork, SmbRequest};
        let root = tempfile::tempdir().expect("temp root");
        let injection = prepare_scenario(root.path(), Scenario::ShareError).expect("fixture");
        let first = injection
            .smb_network
            .browse("atheneum.local", &SmbRequest::default())
            .expect("first enumeration succeeds");
        let names: Vec<&str> = first
            .shares
            .iter()
            .map(|identity| identity.share.as_str())
            .collect();
        assert_eq!(names, SHARE_ERROR_SHARES.to_vec());
        assert!(!first.truncated);
        let second = injection
            .smb_network
            .browse("atheneum.local", &SmbRequest::default());
        // A failure, never an empty success: N22 exists because those two are
        // not the same answer.
        assert!(second.is_err(), "the second enumeration must fail");
    }

    #[test]
    fn broader_autorun_requires_real_composite_domain_and_rendered_facts() {
        let production = include_str!("networking_autorun.rs")
            .split("\n#[cfg(test)]\nmod tests")
            .next()
            .expect("production section");
        for required in [
            "late_arrival",
            "event_query",
            "menu_live",
            "sftp_prefill",
            "release_networking_discovery",
            "CompositeDiscoveryProbe::new",
            "FakeDiscovery::scripted",
            "bridge::ask",
            "Query::DiscoveredLocations",
            "mdns_extra",
            "ws_computer",
            "device_label",
            "advisory_inert",
            "NETWORKING_BROADER_DISCOVERY_OK",
        ] {
            assert!(
                production.contains(required),
                "continuous networking acceptance must require `{required}`"
            );
        }
    }
}
