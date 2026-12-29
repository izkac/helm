//! Location model: browsable roots mapped from platform drive snapshots and
//! connected remotes (SFTP).
//!
//! Platform probes return [`quickthorn_platform::drives::DriveEntry`] values; this
//! module owns the product-facing [`Location`] identity (stable id, label,
//! kind, absolute root) used by `locations.list` / `locations.open`. Connected
//! remotes use an opaque mount-table root (not an OS filesystem path) served
//! by a remote [`quickthorn_vfs::VfsProvider`].

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use quickthorn_platform::discovery::{
    DiscoveredService, SERVICE_TYPE_AFP, SERVICE_TYPE_FTP, SERVICE_TYPE_NFS, SERVICE_TYPE_SFTP_SSH,
    SERVICE_TYPE_SMB, SERVICE_TYPE_WEBDAV, SERVICE_TYPE_WEBDAVS, SERVICE_TYPE_WSD_COMPUTER,
};
use quickthorn_platform::drives::{DriveEntry, DriveSnapshot, VolumeKind};
use quickthorn_vfs::VPath;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Coarse classification of a browsable location root.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LocationKind {
    /// OS system volume (`/` on Unix, `%SystemDrive%` on Windows).
    System,
    /// Ordinary local mount or drive.
    Local,
    /// Network filesystem mount (NFS/CIFS/SMB, mapped/UNC, …).
    Network,
    /// In-app remote connection (SFTP, …) mounted on the workspace MountTable.
    Remote,
    /// Active Managed Folders root or its Quarantine folder.
    Managed,
    /// Git worktree of the active repository.
    GitWorktree,
}

/// A browsable root suitable for VFS navigation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    /// Stable id derived from the normalized absolute root (OS) or connection
    /// identity (remote).
    pub id: String,
    /// Human-facing label (from the platform drive entry or connection).
    pub label: String,
    /// Coarse kind mapped from [`VolumeKind`] or [`LocationKind::Remote`].
    pub kind: LocationKind,
    /// Root path for the MountTable: absolute OS path for local providers, or
    /// an opaque absolute virtual path for connected remotes.
    pub root: PathBuf,
    /// Raw total capacity reported by the platform, when available.
    pub total_bytes: Option<u64>,
    /// Raw caller-available capacity reported by the platform, when available.
    pub available_bytes: Option<u64>,
    /// Authoritative OS-mounted SMB endpoint, independent of label/root identity.
    pub smb_identity: Option<quickthorn_platform::drives::SmbIdentity>,
}

pub(crate) fn transfer_id(
    protocol: quickthorn_api::TransferProtocol,
    username: &str,
    host: &str,
    port: u16,
    root: &str,
) -> String {
    let key = crate::ConnectionKind::Transfer(protocol).account(username, host, port, root);
    format!(
        "loc:{}:{}",
        protocol.scheme(),
        blake3::hash(key.as_bytes()).to_hex()
    )
}
impl Location {
    pub(crate) fn transfer(
        protocol: quickthorn_api::TransferProtocol,
        username: &str,
        host: &str,
        port: u16,
        root: &str,
        label: Option<String>,
    ) -> Self {
        let id = transfer_id(protocol, username, host, port, root);
        let path = format!(
            "/remote/{}/{}",
            protocol.scheme(),
            id.rsplit(':').next().unwrap_or_default()
        );
        let label = label.unwrap_or_else(|| format!("{username}@{host}"));
        let label = if protocol.fields(None).unencrypted == Some(true) {
            format!("Unencrypted \u{b7} {label}")
        } else {
            label
        };
        Self {
            id,
            label,
            kind: LocationKind::Remote,
            root: path.into(),
            smb_identity: None,
            total_bytes: None,
            available_bytes: None,
        }
    }

    /// Map one platform drive entry into a [`Location`].
    pub fn from_drive_entry(entry: &DriveEntry) -> Self {
        Self {
            id: location_id(&entry.root),
            label: entry.label.clone(),
            kind: location_kind(entry.kind),
            root: entry.root.clone(),
            total_bytes: entry.total_bytes,
            available_bytes: entry.available_bytes,
            smb_identity: entry.smb_identity.clone(),
        }
    }

    /// Build a remote SFTP Location from connection identity.
    ///
    /// Id and mount root are deterministic for the same
    /// `user@host:port` + normalized remote start path.
    pub fn sftp(username: &str, host: &str, port: u16, remote_root: &str) -> Self {
        let label = if port == 22 {
            format!("{username}@{host}")
        } else {
            format!("{username}@{host}:{port}")
        };
        Self::sftp_with_label(username, host, port, remote_root, label)
    }

    /// Build the same deterministic SFTP Location with a caller-owned saved
    /// connection label.
    pub(crate) fn sftp_with_label(
        username: &str,
        host: &str,
        port: u16,
        remote_root: &str,
        label: String,
    ) -> Self {
        let remote_root = normalize_remote_root(remote_root);
        Self {
            id: sftp_location_id(username, host, port, &remote_root),
            label,
            kind: LocationKind::Remote,
            root: sftp_mount_root(username, host, port, &remote_root),
            smb_identity: None,
            total_bytes: None,
            available_bytes: None,
        }
    }

    /// Build a direct in-app SMB Location backed by a device-less OS UNC share
    /// (e.g. `\\atheneum.local\MULTIMEDIA` on Windows), mounted in the workspace
    /// `MountTable` so Quickthorn browses it natively without needing a drive letter
    /// or launching Explorer.
    pub fn smb_unc(host: &str, share: &str) -> Option<Self> {
        let identity = quickthorn_platform::drives::SmbIdentity::new(host, share)?;
        let label = format!(r"\\{}\{}", identity.host, identity.share);
        Some(Self {
            id: smb_unc_location_id(&identity.host, &identity.share),
            label,
            kind: LocationKind::Remote,
            root: smb_mount_root(&identity.host, &identity.share),
            total_bytes: None,
            available_bytes: None,
            smb_identity: Some(identity),
        })
    }
}

/// Map every successfully enumerated drive in `snapshot` to a [`Location`].
///
/// Enumeration errors are ignored here — successfully enumerated entries
/// still become locations (partial failure must not drop them).
pub fn locations_from_snapshot(snapshot: &DriveSnapshot) -> Vec<Location> {
    snapshot
        .entries
        .iter()
        .map(Location::from_drive_entry)
        .collect()
}

fn location_kind(kind: VolumeKind) -> LocationKind {
    match kind {
        VolumeKind::System => LocationKind::System,
        VolumeKind::Local => LocationKind::Local,
        VolumeKind::Network => LocationKind::Network,
    }
}

/// Deterministic id from a normalized absolute root.
///
/// Prefer the VFS-space display form (`VPath::from_os_path`) so the same
/// mount yields the same id across refreshes; fall back to a lossy OS
/// display when the path cannot map into `VPath` yet (e.g. some UNC shapes).
pub fn location_id(root: &Path) -> String {
    match VPath::from_os_path(root) {
        Ok(vp) => format!("loc:{}", vp.display()),
        Err(_) => format!("loc:{}", root.to_string_lossy()),
    }
}

/// A listed Location is a mount of `saved`. Reads `locations` only.
pub(crate) fn saved_connection_connected(
    saved: &crate::SavedConnection,
    locations: &[Location],
) -> bool {
    match saved.kind {
        crate::ConnectionKind::Transfer(p) => {
            let id = transfer_id(
                p,
                &saved.username,
                &saved.host,
                saved.port,
                saved.remote_root.as_deref().unwrap_or("/"),
            );
            locations
                .iter()
                .any(|l| l.kind == LocationKind::Remote && l.id == id)
        }
        crate::ConnectionKind::Sftp => {
            let id = sftp_location_id(
                &saved.username,
                &saved.host,
                saved.port,
                saved.remote_root.as_deref().unwrap_or("/"),
            );
            locations
                .iter()
                .any(|location| location.kind == LocationKind::Remote && location.id == id)
        }
        // An OS mount is Network; a share Quickthorn mounted itself with no drive
        // letter is a Remote `smb_unc` location.
        crate::ConnectionKind::Smb => saved.share.as_deref().is_some_and(|share| {
            locations.iter().any(|location| {
                matches!(location.kind, LocationKind::Network | LocationKind::Remote)
                    && location
                        .smb_identity
                        .as_ref()
                        .is_some_and(|identity| identity.matches_endpoint(&saved.host, share))
            })
        }),
    }
}

/// Deterministic Location id for an SFTP connection identity.
pub fn sftp_location_id(username: &str, host: &str, port: u16, remote_root: &str) -> String {
    let remote_root = normalize_remote_root(remote_root);
    format!("loc:sftp:{username}@{host}:{port}{remote_root}")
}

/// Deterministic Location id for an in-app UNC SMB share mount.
pub fn smb_unc_location_id(host: &str, share: &str) -> String {
    format!("loc:smb:{host}/{share}")
}

/// Opaque MountTable root for an in-app UNC SMB share (`/remote/smb/<host>/<share>`).
pub fn smb_mount_root(host: &str, share: &str) -> PathBuf {
    PathBuf::from(format!("/remote/smb/{host}/{share}"))
}

/// Opaque MountTable root for an SFTP Location (`/remote/sftp/...`).
///
/// Always `/`-separated: it is a logical path, and `PathBuf::push` would
/// splice in `\` on Windows.
pub fn sftp_mount_root(username: &str, host: &str, port: u16, remote_root: &str) -> PathBuf {
    let remote_root = normalize_remote_root(remote_root);
    let mut path = format!("/remote/sftp/{host}/{port}/{username}");
    for seg in remote_root.split('/').filter(|seg| !seg.is_empty()) {
        path.push('/');
        path.push_str(seg);
    }
    PathBuf::from(path)
}

fn normalize_remote_root(root: &str) -> String {
    if root.is_empty() {
        return "/".to_owned();
    }
    let trimmed = root.trim_end_matches('/');
    if trimmed.is_empty() {
        "/".to_owned()
    } else if trimmed.starts_with('/') {
        trimmed.to_owned()
    } else {
        format!("/{trimmed}")
    }
}

/// Coarse action kind of a discovered LAN service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum DiscoveredKind {
    /// `_smb._tcp` — OS-mount hint; optional network Location correlation.
    Smb,
    /// `_sftp-ssh._tcp` — connect-target metadata for `locations.connect`.
    Sftp,
    /// Advisory service that must be mounted through the operating system.
    #[serde(rename = "os_mount")]
    OsMount,
    /// Advisory service that requires an external client.
    External,
}

/// One discovered service mapped into a product-facing connect/mount candidate.
///
/// Candidates are **not** Locations — discover never auto-registers them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DiscoveredLocationCandidate {
    /// Human-facing DNS-SD instance name or synthetic discovery label.
    pub instance_name: String,
    /// DNS-SD type or synthetic protocol identifier (e.g. `_smb._tcp.local.`).
    pub service_type: String,
    /// Hostname or address usable for connect / mount hints.
    pub host: String,
    /// Service port.
    pub port: u16,
    /// Product-facing action classification.
    pub kind: DiscoveredKind,
    /// When SMB correlates with an existing [`LocationKind::Network`] Location,
    /// that Location's id; otherwise `None`.
    pub location_id: Option<String>,
    /// Human-facing next-step hint (connect vs OS-mount).
    pub hint: String,
}

/// Map all supported platform services and consume device-info as same-host
/// label metadata. CLI and workspace callers use this one normalization path.
pub fn candidates_from_services(
    services: &[DiscoveredService],
    network_locations: &[Location],
) -> Vec<DiscoveredLocationCandidate> {
    let labels = device_info_labels(services);
    services
        .iter()
        .filter_map(|service| {
            let mut candidate = candidate_from_service(service, network_locations)?;
            let host = normalized_discovery_host(&service.host);
            if machine_like_label(&candidate.instance_name, &host) {
                if let Some(label) = labels.get(&host) {
                    candidate.instance_name.clone_from(label);
                }
            }
            Some(candidate)
        })
        .collect()
}

/// Map a platform [`DiscoveredService`] into a candidate, correlating SMB
/// against authoritative mounted SMB server identities.
///
/// Returns `None` for unrecognized service types.
pub fn candidate_from_service(
    service: &DiscoveredService,
    network_locations: &[Location],
) -> Option<DiscoveredLocationCandidate> {
    if service_type_matches(&service.service_type, SERVICE_TYPE_SFTP_SSH) {
        return Some(DiscoveredLocationCandidate {
            instance_name: service.instance_name.clone(),
            service_type: service.service_type.clone(),
            host: service.host.clone(),
            port: service.port,
            kind: DiscoveredKind::Sftp,
            location_id: None,
            hint: "SFTP connect target for locations.connect (host/port; no credentials)"
                .to_owned(),
        });
    }
    if service_type_matches(&service.service_type, SERVICE_TYPE_SMB) {
        let location_id = correlate_smb_network_location(service, network_locations);
        let hint = if location_id.is_some() {
            "SMB share matches an OS-mounted network Location (mount via OS; not auto-registered)"
                .to_owned()
        } else {
            "SMB share: mount via OS; not registered as a Location until mounted".to_owned()
        };
        return Some(DiscoveredLocationCandidate {
            instance_name: service.instance_name.clone(),
            service_type: service.service_type.clone(),
            host: service.host.clone(),
            port: service.port,
            kind: DiscoveredKind::Smb,
            location_id,
            hint,
        });
    }
    if [
        SERVICE_TYPE_AFP,
        SERVICE_TYPE_NFS,
        SERVICE_TYPE_WSD_COMPUTER,
    ]
    .iter()
    .any(|expected| service_type_matches(&service.service_type, expected))
    {
        return Some(DiscoveredLocationCandidate {
            instance_name: service.instance_name.clone(),
            service_type: service.service_type.clone(),
            host: service.host.clone(),
            port: service.port,
            kind: DiscoveredKind::OsMount,
            location_id: None,
            hint: "Mount with OS; Quickthorn does not mount or register this service".to_owned(),
        });
    }
    if [SERVICE_TYPE_WEBDAV, SERVICE_TYPE_WEBDAVS, SERVICE_TYPE_FTP]
        .iter()
        .any(|expected| service_type_matches(&service.service_type, expected))
    {
        return Some(DiscoveredLocationCandidate {
            instance_name: service.instance_name.clone(),
            service_type: service.service_type.clone(),
            host: service.host.clone(),
            port: service.port,
            kind: DiscoveredKind::External,
            location_id: None,
            hint: "Use external client; Quickthorn does not open this service".to_owned(),
        });
    }
    None
}

fn service_type_matches(actual: &str, canonical: &str) -> bool {
    actual == canonical
        || actual
            .trim_end_matches('.')
            .ends_with(canonical.trim_end_matches(".local."))
}

fn device_info_labels(services: &[DiscoveredService]) -> HashMap<String, String> {
    let mut labels = HashMap::new();
    for service in services {
        if !service_type_matches(
            &service.service_type,
            quickthorn_platform::discovery::SERVICE_TYPE_DEVICE_INFO,
        ) {
            continue;
        }
        let Some(label) =
            txt_label(&service.txt, "model").or_else(|| txt_label(&service.txt, "vendor"))
        else {
            continue;
        };
        let host = normalized_discovery_host(&service.host);
        if host.is_empty() {
            continue;
        }
        labels
            .entry(host)
            .and_modify(|current: &mut String| {
                if label.as_str() < current.as_str() {
                    current.clone_from(&label);
                }
            })
            .or_insert(label);
    }
    labels
}

fn txt_label(txt: &HashMap<String, String>, wanted_key: &str) -> Option<String> {
    txt.iter()
        .filter(|(key, _)| key.eq_ignore_ascii_case(wanted_key))
        .map(|(_, value)| value.trim())
        .filter(|value| !value.is_empty())
        .min()
        .map(str::to_owned)
}

fn normalized_discovery_host(host: &str) -> String {
    host.trim_end_matches('.').to_ascii_lowercase()
}

fn machine_like_label(label: &str, normalized_host: &str) -> bool {
    let label = label.trim().trim_end_matches('.');
    if label != label.to_ascii_lowercase() {
        return false;
    }
    let short_host = normalized_host.split('.').next().unwrap_or(normalized_host);
    !label.is_empty() && (label == normalized_host || label == short_host)
}

/// Explicit SMB requests require an exact authoritative server/share endpoint.
/// Missing share or unknown mount identity cannot satisfy an explicit request.
pub(crate) fn matching_smb_network_location<'a>(
    host: &str,
    share: Option<&str>,
    locations: &'a [Location],
) -> Option<&'a Location> {
    matching_smb_network_locations(host, share, locations)
        .into_iter()
        .next()
}

/// **Every** listed mount of one exact endpoint, in listing order.
///
/// One share can be mounted more than once (a desktop-session mount and a
/// system mount, say). Callers that address an endpoint by host/share must
/// see all of them so they can ask which one, instead of silently opening
/// whichever the platform happened to report first.
pub(crate) fn matching_smb_network_locations<'a>(
    host: &str,
    share: Option<&str>,
    locations: &'a [Location],
) -> Vec<&'a Location> {
    let Some(share) = share else {
        return Vec::new();
    };
    locations
        .iter()
        .filter(|location| {
            location.kind == LocationKind::Network
                && location
                    .smb_identity
                    .as_ref()
                    .is_some_and(|identity| identity.matches_endpoint(host, share))
        })
        .collect()
}

/// Discovery is server-level correlation, never evidence for a requested share.
fn correlate_smb_network_location(
    service: &DiscoveredService,
    network_locations: &[Location],
) -> Option<String> {
    network_locations
        .iter()
        .find(|location| {
            location.kind == LocationKind::Network
                && location
                    .smb_identity
                    .as_ref()
                    .is_some_and(|identity| identity.matches_host(&service.host))
        })
        .map(|location| location.id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use quickthorn_platform::drives::{DriveAccess, DriveSnapshot};
    use quickthorn_platform::PlatformError;
    use std::path::PathBuf;

    fn entry(root: &str, label: &str, kind: VolumeKind) -> DriveEntry {
        DriveEntry {
            root: PathBuf::from(root),
            label: label.to_owned(),
            kind,
            media: quickthorn_platform::drives::MediaKind::Unknown,
            access: DriveAccess::Unknown,
            total_bytes: None,
            available_bytes: None,
            smb_identity: quickthorn_platform::drives::SmbIdentity::from_gvfs_root(
                std::path::Path::new(root),
            ),
        }
    }

    #[test]
    fn exact_smb_identity_does_not_reuse_a_sibling_share() {
        let storage = Location::from_drive_entry(&entry(
            "/run/user/1000/gvfs/smb-share:server=atheneum.local.,share=storage",
            "storage on atheneum.local",
            VolumeKind::Network,
        ));
        assert!(
            matching_smb_network_location("atheneum.local.", Some("public"), &[storage],).is_none(),
            "an explicit public request must not reuse Storage"
        );
    }

    #[test]
    fn exact_smb_identity_rejects_labels_substrings_and_missing_evidence() {
        use quickthorn_platform::drives::SmbIdentity;
        let mut winner = Location::from_drive_entry(&entry(
            "/mnt/right",
            "unrelated label",
            VolumeKind::Network,
        ));
        winner.smb_identity = SmbIdentity::new("NAS.local.", "Team Files Čaj");
        let requested_host = "nas.local";
        let requested_share = "Team Files Čaj";
        let hit = matching_smb_network_location(
            requested_host,
            Some(requested_share),
            std::slice::from_ref(&winner),
        );
        assert_eq!(hit.map(|location| &location.id), Some(&winner.id));
        assert!(matching_smb_network_location(
            "NAS.LOCAL.",
            Some("team files Čaj"),
            std::slice::from_ref(&winner)
        )
        .is_some());
        for (host, share) in [
            ("othernas.local", requested_share),
            ("nas.local.evil", requested_share),
            ("nas", requested_share),
            ("192.0.2.1", requested_share),
            (requested_host, "Team"),
            (requested_host, "Team Files Čaj extra"),
            (requested_host, "Public"),
            (requested_host, "Team Files Čaj."),
        ] {
            let mut loser = winner.clone();
            loser.id = format!("loser:{host}/{share}");
            loser.label = format!("{requested_host}/{requested_share}");
            loser.smb_identity = SmbIdentity::new(host, share);
            assert!(
                matching_smb_network_location(requested_host, Some(requested_share), &[loser])
                    .is_none(),
                "false endpoint {host}/{share}"
            );
        }
        winner.smb_identity = None;
        winner.label = format!("{requested_host}/{requested_share}");
        assert!(
            matching_smb_network_location(requested_host, Some(requested_share), &[winner])
                .is_none()
        );
    }

    #[test]
    fn exact_smb_identity_discovery_uses_server_evidence_only() {
        use quickthorn_platform::drives::SmbIdentity;
        let mut mount = Location::from_drive_entry(&entry(
            "/mnt/share",
            "spoofed display host",
            VolumeKind::Network,
        ));
        mount.smb_identity = SmbIdentity::new("nas.local.", "Public");
        let service = DiscoveredService {
            instance_name: "Friendly server".to_owned(),
            host: "NAS.local".to_owned(),
            service_type: SERVICE_TYPE_SMB.to_owned(),
            port: 445,
            txt: HashMap::new(),
        };
        assert_eq!(
            correlate_smb_network_location(&service, std::slice::from_ref(&mount)),
            Some(mount.id.clone())
        );
        for host in ["nas", "nas.local.evil", "spoofed display host"] {
            let service = DiscoveredService {
                host: host.to_owned(),
                instance_name: "nas.local".to_owned(),
                ..service.clone()
            };
            assert_eq!(
                correlate_smb_network_location(&service, std::slice::from_ref(&mount)),
                None
            );
        }
    }

    #[test]
    fn capacity_maps_from_drives_and_is_absent_for_sftp() {
        let total_bytes = 8 * 1024 * 1024;
        let available_bytes = total_bytes / 4;
        let drive = DriveEntry {
            root: PathBuf::from("/mnt/data"),
            label: "data".to_owned(),
            kind: VolumeKind::Local,
            media: quickthorn_platform::drives::MediaKind::Unknown,
            access: DriveAccess::Reachable,
            total_bytes: Some(total_bytes),
            available_bytes: Some(available_bytes),
            smb_identity: None,
        };

        let local = Location::from_drive_entry(&drive);
        assert_eq!(local.total_bytes, drive.total_bytes);
        assert_eq!(local.available_bytes, drive.available_bytes);

        let remote = Location::sftp("quickthorn", "127.0.0.1", 2222, "/");
        assert_eq!(remote.total_bytes, None);
        assert_eq!(remote.available_bytes, None);
    }

    #[test]
    fn id_is_stable_across_refresh_for_the_same_root() {
        let first = DriveSnapshot {
            entries: vec![
                entry("/", "/", VolumeKind::System),
                entry("/mnt/nas", "nas", VolumeKind::Network),
            ],
            errors: Vec::new(),
        };
        let second = DriveSnapshot {
            entries: vec![
                entry("/", "/", VolumeKind::System),
                entry("/mnt/nas", "nas", VolumeKind::Network),
            ],
            errors: vec![PlatformError::DriveUnavailable {
                root: "/mnt/broken".into(),
                reason: "offline".into(),
            }],
        };

        let a = locations_from_snapshot(&first);
        let b = locations_from_snapshot(&second);
        let nas_a = a.iter().find(|l| l.root == Path::new("/mnt/nas")).unwrap();
        let nas_b = b.iter().find(|l| l.root == Path::new("/mnt/nas")).unwrap();
        assert_eq!(nas_a.id, nas_b.id);
        assert!(!nas_a.id.is_empty());
    }

    #[test]
    fn drive_entry_label_does_not_change_root_or_location_identity() {
        let root =
            PathBuf::from("/run/user/1000/gvfs/smb-share:server=atheneum.local.,share=storage");
        let raw = DriveEntry {
            root: root.clone(),
            label: "smb-share:server=atheneum.local.,share=storage".to_owned(),
            kind: VolumeKind::Network,
            media: quickthorn_platform::drives::MediaKind::Unknown,
            access: DriveAccess::Unknown,
            total_bytes: None,
            available_bytes: None,
            smb_identity: None,
        };
        let human = DriveEntry {
            label: "storage on atheneum.local".to_owned(),
            ..raw.clone()
        };

        let raw_location = Location::from_drive_entry(&raw);
        let human_location = Location::from_drive_entry(&human);
        let expected_id = location_id(&root);
        assert_eq!(
            [
                (raw_location.root, raw_location.id),
                (human_location.root, human_location.id),
            ],
            [(root.clone(), expected_id.clone()), (root, expected_id),]
        );
    }

    #[test]
    fn kind_reflects_volume_classification() {
        let snapshot = DriveSnapshot {
            entries: vec![
                entry("/", "/", VolumeKind::System),
                entry("/mnt/data", "data", VolumeKind::Local),
                entry("/mnt/nas", "nas", VolumeKind::Network),
            ],
            errors: Vec::new(),
        };
        let locs = locations_from_snapshot(&snapshot);
        assert_eq!(locs[0].kind, LocationKind::System);
        assert_eq!(locs[1].kind, LocationKind::Local);
        assert_eq!(locs[2].kind, LocationKind::Network);
        assert_eq!(locs[2].label, "nas");
    }

    #[test]
    fn partial_enumeration_errors_do_not_drop_successful_entries() {
        let snapshot = DriveSnapshot {
            entries: vec![entry("/", "/", VolumeKind::System)],
            errors: vec![PlatformError::DriveUnavailable {
                root: "Z:\\".into(),
                reason: "not ready".into(),
            }],
        };
        let locs = locations_from_snapshot(&snapshot);
        assert_eq!(locs.len(), 1);
        assert_eq!(locs[0].root, PathBuf::from("/"));
    }

    #[test]
    fn connected_sftp_is_remote_kind_with_stable_id() {
        let a = Location::sftp("quickthorn", "127.0.0.1", 2222, "/");
        let b = Location::sftp("quickthorn", "127.0.0.1", 2222, "");
        assert_eq!(a.kind, LocationKind::Remote);
        assert_eq!(a.id, b.id);
        assert_eq!(a.id, "loc:sftp:quickthorn@127.0.0.1:2222/");
        assert_eq!(a.label, "quickthorn@127.0.0.1:2222");
        assert_eq!(
            a.root,
            PathBuf::from("/remote/sftp/127.0.0.1/2222/quickthorn")
        );
        let nested = Location::sftp("quickthorn", "127.0.0.1", 2222, "/home/quickthorn");
        assert_ne!(nested.id, a.id);
        assert!(nested.root.ends_with("home/quickthorn"));
    }

    /// Cinnamon GVfs mounts the share as `smb-share:server=…,share=…`, not a cifs row.
    #[test]
    fn matching_smb_network_location_accepts_linux_gvfs_smb_share_root() {
        let loc = Location::from_drive_entry(&entry(
            "/run/user/1000/gvfs/smb-share:server=atheneum.local.,share=storage",
            "smb-share:server=atheneum.local.,share=storage",
            VolumeKind::Network,
        ));
        let hit = matching_smb_network_location(
            "atheneum.local.",
            Some("storage"),
            std::slice::from_ref(&loc),
        )
        .expect("GVfs smb-share path must match host and share");
        assert_eq!(hit.id, loc.id);
    }

    /// The GVfs FUSE parent is Local and has neither host nor share.
    #[test]
    fn matching_smb_network_location_ignores_local_gvfs_fuse_parent() {
        let loc =
            Location::from_drive_entry(&entry("/run/user/1000/gvfs", "gvfs", VolumeKind::Local));
        assert!(
            matching_smb_network_location(
                "atheneum.local.",
                Some("storage"),
                std::slice::from_ref(&loc),
            )
            .is_none(),
            "Local GVfs FUSE root must not match an SMB Open"
        );
    }
}
