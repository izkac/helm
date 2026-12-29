//! LAN service discovery behind a portable trait.
//!
//! `quickthorn-platform` is the only crate allowed multicast / `#[cfg(target_os)]`
//! branching for LAN discovery. Callers go through [`DiscoveryProbe`] and never
//! open sockets themselves. Each browse is one-shot and bounded; core may repeat
//! it in a workspace-owned worker while `quickthorn-cli discover` calls it once.
//!
//! # Backends
//!
//! | Type | Role |
//! | ---- | ---- |
//! | [`LanDiscoveryProbe`] | Production — concurrent DNS-SD + WS-Discovery composite |
//! | [`MdnsDiscoveryProbe`] | DNS-SD child — eight service types via [`mdns_sd`] |
//! | [`WsDiscoveryProbe`] | WS-Discovery child — Publication Services computers |
//! | [`FakeDiscovery`] | Tests / CI — fixture-backed; never opens network sockets |
//!
//! Inject the production composite or a fake behind `dyn DiscoveryProbe`. Prefer
//! `quickthorn_platform::discovery::…` imports — same module-path style as
//! [`crate::drives`] / [`crate::trash`].

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;
use thiserror::Error;

mod ws_discovery;

#[cfg(test)]
use ws_discovery::{
    build_ws_discovery_probe, parse_ws_discovery_response, WS_DISCOVERY_MAX_DATAGRAM,
    WS_DISCOVERY_MAX_MATCHES,
};
pub use ws_discovery::{WsDiscoveryProbe, SERVICE_TYPE_WSD_COMPUTER};

/// DNS-SD type for SMB/CIFS share advertisements (mdns-sd requires `.local.`).
pub const SERVICE_TYPE_SMB: &str = "_smb._tcp.local.";

/// DNS-SD type for SFTP/SSH advertisements (mdns-sd requires `.local.`).
pub const SERVICE_TYPE_SFTP_SSH: &str = "_sftp-ssh._tcp.local.";

/// DNS-SD type for AFP advertisements (mdns-sd requires `.local.`).
pub const SERVICE_TYPE_AFP: &str = "_afpovertcp._tcp.local.";

/// DNS-SD type for NFS advertisements (mdns-sd requires `.local.`).
pub const SERVICE_TYPE_NFS: &str = "_nfs._tcp.local.";

/// DNS-SD type for WebDAV advertisements (mdns-sd requires `.local.`).
pub const SERVICE_TYPE_WEBDAV: &str = "_webdav._tcp.local.";

/// DNS-SD type for secure WebDAV advertisements (mdns-sd requires `.local.`).
pub const SERVICE_TYPE_WEBDAVS: &str = "_webdavs._tcp.local.";

/// DNS-SD type for FTP advertisements (mdns-sd requires `.local.`).
pub const SERVICE_TYPE_FTP: &str = "_ftp._tcp.local.";

/// DNS-SD type carrying device labels and model metadata.
pub const SERVICE_TYPE_DEVICE_INFO: &str = "_device-info._tcp.local.";

const MDNS_SERVICE_TYPES: [&str; 8] = [
    SERVICE_TYPE_SMB,
    SERVICE_TYPE_SFTP_SSH,
    SERVICE_TYPE_AFP,
    SERVICE_TYPE_NFS,
    SERVICE_TYPE_WEBDAV,
    SERVICE_TYPE_WEBDAVS,
    SERVICE_TYPE_FTP,
    SERVICE_TYPE_DEVICE_INFO,
];

/// Failures from a discovery browse (per service type, protocol, or setup).
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum DiscoveryError {
    /// Browsing one service type or protocol failed; other work may still succeed.
    #[error("discovery browse failed for `{service_type}`: {reason}")]
    BrowseFailed {
        /// Service/protocol identifier that failed (e.g. [`SERVICE_TYPE_SMB`]).
        service_type: String,
        /// Human-readable reason (must not include secrets).
        reason: String,
    },
}

/// Result alias for discovery fallible helpers (e.g. JSON fixture load).
pub type Result<T> = std::result::Result<T, DiscoveryError>;

/// One resolved LAN service instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredService {
    /// Human-facing DNS-SD instance name or synthetic WS-Discovery label.
    pub instance_name: String,
    /// DNS-SD type or synthetic protocol identifier (e.g. [`SERVICE_TYPE_SMB`]).
    pub service_type: String,
    /// Hostname or address usable for connect / mount hints.
    pub host: String,
    /// Service port.
    pub port: u16,
    /// Optional non-secret discovery metadata (never treat as credentials).
    pub txt: HashMap<String, String>,
}

/// Result of one bounded browse.
///
/// A per-type browse failure is reported in `errors` and never discards
/// services that resolved successfully.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiscoverySnapshot {
    /// Services that resolved successfully.
    pub services: Vec<DiscoveredService>,
    /// Typed failures for service types (or daemon setup) that could not browse.
    pub errors: Vec<DiscoveryError>,
}

/// Injectable seam for one bounded LAN discovery snapshot.
///
/// Production: [`LanDiscoveryProbe`]. Tests / CI: [`FakeDiscovery`].
pub trait DiscoveryProbe: Send + Sync {
    /// One-shot browse for supported services and protocols, bounded by `timeout`.
    ///
    /// Must not hang indefinitely when the network is silent. Partial failures
    /// appear in [`DiscoverySnapshot::errors`] without dropping successes.
    fn browse(&self, timeout: Duration) -> DiscoverySnapshot;
}

/// Concurrently merges two bounded discovery backends behind one probe.
#[derive(Clone)]
pub struct CompositeDiscoveryProbe {
    first: Arc<dyn DiscoveryProbe>,
    second: Arc<dyn DiscoveryProbe>,
}

impl CompositeDiscoveryProbe {
    /// Construct a composite from two independently bounded child probes.
    #[must_use]
    pub fn new(first: Arc<dyn DiscoveryProbe>, second: Arc<dyn DiscoveryProbe>) -> Self {
        Self { first, second }
    }
}

impl DiscoveryProbe for CompositeDiscoveryProbe {
    fn browse(&self, timeout: Duration) -> DiscoverySnapshot {
        std::thread::scope(|scope| {
            let first = Arc::clone(&self.first);
            let second = Arc::clone(&self.second);
            let first_worker = scope.spawn(move || first.browse(timeout));
            let second_worker = scope.spawn(move || second.browse(timeout));

            let first = joined_snapshot(first_worker.join(), "first");
            let second = joined_snapshot(second_worker.join(), "second");
            merge_snapshots(first, second)
        })
    }
}

/// Production LAN probe combining DNS-SD and WS-Discovery.
#[derive(Clone)]
pub struct LanDiscoveryProbe {
    composite: CompositeDiscoveryProbe,
}

impl Default for LanDiscoveryProbe {
    fn default() -> Self {
        Self::new()
    }
}

impl LanDiscoveryProbe {
    /// Construct the production mDNS + WS-Discovery probe.
    #[must_use]
    pub fn new() -> Self {
        Self {
            composite: CompositeDiscoveryProbe::new(
                Arc::new(MdnsDiscoveryProbe::new()),
                Arc::new(WsDiscoveryProbe::new()),
            ),
        }
    }
}

/// Set to `off` to make [`LanDiscoveryProbe`] report nothing without touching
/// the network. For test harnesses: a real browse listens on every interface,
/// which multicasts on the developer's LAN and, on Windows, raises a firewall
/// prompt per freshly built test binary.
pub const LAN_DISCOVERY_ENV: &str = "QUICKTHORN_LAN_DISCOVERY";

impl DiscoveryProbe for LanDiscoveryProbe {
    fn browse(&self, timeout: Duration) -> DiscoverySnapshot {
        if std::env::var_os(LAN_DISCOVERY_ENV).is_some_and(|value| value == "off") {
            return DiscoverySnapshot::default();
        }
        self.composite.browse(timeout)
    }
}

fn joined_snapshot(
    joined: std::thread::Result<DiscoverySnapshot>,
    child: &str,
) -> DiscoverySnapshot {
    joined.unwrap_or_else(|_| DiscoverySnapshot {
        services: Vec::new(),
        errors: vec![DiscoveryError::BrowseFailed {
            service_type: "composite".to_string(),
            reason: format!("{child} discovery backend stopped unexpectedly"),
        }],
    })
}

fn merge_snapshots(
    mut first: DiscoverySnapshot,
    mut second: DiscoverySnapshot,
) -> DiscoverySnapshot {
    first.services.append(&mut second.services);
    first.errors.append(&mut second.errors);

    first.services.sort_by_cached_key(service_sort_key);
    first.services.dedup_by(|left, right| {
        service_identity_endpoint_key(left) == service_identity_endpoint_key(right)
    });
    first
        .errors
        .sort_by(|left, right| discovery_error_parts(left).cmp(&discovery_error_parts(right)));
    first.errors.dedup();
    first
}

fn service_sort_key(
    service: &DiscoveredService,
) -> (String, String, String, u16, String, Vec<(String, String)>) {
    let mut txt = service
        .txt
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect::<Vec<_>>();
    txt.sort();
    (
        service.service_type.clone(),
        service.instance_name.clone(),
        normalized_service_host(&service.host),
        service.port,
        service.host.clone(),
        txt,
    )
}

fn service_identity_endpoint_key(service: &DiscoveredService) -> (&str, &str, String, u16) {
    (
        service.service_type.as_str(),
        service.instance_name.as_str(),
        normalized_service_host(&service.host),
        service.port,
    )
}

fn normalized_service_host(host: &str) -> String {
    host.trim_end_matches('.').to_ascii_lowercase()
}

fn discovery_error_parts(error: &DiscoveryError) -> (&str, &str) {
    match error {
        DiscoveryError::BrowseFailed {
            service_type,
            reason,
        } => (service_type, reason),
    }
}

/// In-memory / JSON-loadable discovery probe for tests (no network I/O).
#[derive(Debug, Clone)]
pub struct FakeDiscovery {
    services: Vec<DiscoveredService>,
    errors: Vec<DiscoveryError>,
    script: Option<Arc<DiscoveryScript>>,
    browse_count: Arc<AtomicUsize>,
}

#[derive(Debug)]
struct DiscoveryScript {
    snapshots: Vec<DiscoverySnapshot>,
    next: Mutex<usize>,
}

impl Default for FakeDiscovery {
    fn default() -> Self {
        Self {
            services: Vec::new(),
            errors: Vec::new(),
            script: None,
            browse_count: Arc::new(AtomicUsize::new(0)),
        }
    }
}

impl FakeDiscovery {
    /// Empty probe — browse returns no services and no errors.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Probe that returns exactly `services` on every browse.
    #[must_use]
    pub fn with_services(services: Vec<DiscoveredService>) -> Self {
        Self {
            services,
            errors: Vec::new(),
            ..Self::default()
        }
    }

    /// Probe that returns both successful services and typed browse errors
    /// (for partial-failure tests).
    #[must_use]
    pub fn with_services_and_errors(
        services: Vec<DiscoveredService>,
        errors: Vec<DiscoveryError>,
    ) -> Self {
        Self {
            services,
            errors,
            ..Self::default()
        }
    }

    /// Probe that returns each full snapshot once, then repeats the last.
    ///
    /// An empty script returns an empty snapshot. Clones share both script
    /// position and browse count.
    #[must_use]
    pub fn scripted(snapshots: Vec<DiscoverySnapshot>) -> Self {
        Self {
            script: Some(Arc::new(DiscoveryScript {
                snapshots,
                next: Mutex::new(0),
            })),
            ..Self::default()
        }
    }

    /// Number of completed calls to [`DiscoveryProbe::browse`].
    #[must_use]
    pub fn browse_count(&self) -> usize {
        self.browse_count.load(Ordering::Acquire)
    }

    /// Load a fixture from JSON.
    ///
    /// Expected shape:
    /// ```json
    /// {
    ///   "services": [{ "instance_name", "service_type", "host", "port", "txt"? }],
    ///   "errors": [{ "service_type", "reason" }]
    /// }
    /// ```
    ///
    /// # Errors
    /// [`DiscoveryError::BrowseFailed`] with `service_type` `"fixture"` when JSON
    /// is malformed.
    pub fn from_json(json: &str) -> Result<Self> {
        let fixture: FixtureFile =
            serde_json::from_str(json).map_err(|err| DiscoveryError::BrowseFailed {
                service_type: "fixture".to_string(),
                reason: err.to_string(),
            })?;
        Ok(Self::from_fixture(fixture))
    }

    /// Load a fixture JSON file from `path`.
    ///
    /// # Errors
    /// [`DiscoveryError::BrowseFailed`] when the path cannot be read or JSON is
    /// malformed.
    pub fn from_json_path(path: &Path) -> Result<Self> {
        let json = std::fs::read_to_string(path).map_err(|err| DiscoveryError::BrowseFailed {
            service_type: "fixture".to_string(),
            reason: err.to_string(),
        })?;
        Self::from_json(&json)
    }

    fn from_fixture(fixture: FixtureFile) -> Self {
        let services = fixture
            .services
            .into_iter()
            .map(|s| DiscoveredService {
                instance_name: s.instance_name,
                service_type: s.service_type,
                host: s.host,
                port: s.port,
                txt: s.txt.unwrap_or_default(),
            })
            .collect();
        let errors = fixture
            .errors
            .unwrap_or_default()
            .into_iter()
            .map(|e| DiscoveryError::BrowseFailed {
                service_type: e.service_type,
                reason: e.reason,
            })
            .collect();
        Self {
            services,
            errors,
            ..Self::default()
        }
    }
}

impl DiscoveryProbe for FakeDiscovery {
    fn browse(&self, _timeout: Duration) -> DiscoverySnapshot {
        let snapshot = if let Some(script) = &self.script {
            let mut next = match script.next.lock() {
                Ok(next) => next,
                Err(poisoned) => poisoned.into_inner(),
            };
            let Some(last_index) = script.snapshots.len().checked_sub(1) else {
                self.browse_count.fetch_add(1, Ordering::Release);
                return DiscoverySnapshot::default();
            };
            let index = (*next).min(last_index);
            *next = next.saturating_add(1).min(last_index);
            script.snapshots[index].clone()
        } else {
            DiscoverySnapshot {
                services: self.services.clone(),
                errors: self.errors.clone(),
            }
        };
        self.browse_count.fetch_add(1, Ordering::Release);
        snapshot
    }
}

#[derive(Debug, Deserialize)]
struct FixtureFile {
    services: Vec<FixtureService>,
    #[serde(default)]
    errors: Option<Vec<FixtureError>>,
}

#[derive(Debug, Deserialize)]
struct FixtureService {
    instance_name: String,
    service_type: String,
    host: String,
    port: u16,
    #[serde(default)]
    txt: Option<HashMap<String, String>>,
}

#[derive(Debug, Deserialize)]
struct FixtureError {
    service_type: String,
    reason: String,
}

/// Native mDNS/DNS-SD one-shot browse via [`mdns_sd`].
///
/// Browses all supported DNS-SD service types with an explicit timeout. Daemon
/// or per-type failures degrade into
/// [`DiscoverySnapshot::errors`] without panicking.
#[derive(Debug, Default, Clone, Copy)]
pub struct MdnsDiscoveryProbe;

impl MdnsDiscoveryProbe {
    /// Construct the production probe.
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

impl DiscoveryProbe for MdnsDiscoveryProbe {
    fn browse(&self, timeout: Duration) -> DiscoverySnapshot {
        browse_mdns(timeout)
    }
}

fn browse_mdns(timeout: Duration) -> DiscoverySnapshot {
    browse_mdns_with_factory(timeout, &NativeMdnsBrowseFactory)
}

trait MdnsBrowseFactory {
    fn create(
        &self,
        deadline: std::time::Instant,
    ) -> std::result::Result<Box<dyn MdnsBrowseDriver>, String>;
}

trait MdnsBrowseDriver {
    fn start_browse(
        &mut self,
        service_type: &'static str,
        deadline: std::time::Instant,
    ) -> std::result::Result<(), String>;
    fn collect(&mut self, deadline: std::time::Instant, snapshot: &mut DiscoverySnapshot);
    fn shutdown(&mut self);
}

fn browse_mdns_with_factory(
    timeout: Duration,
    factory: &dyn MdnsBrowseFactory,
) -> DiscoverySnapshot {
    if timeout.is_zero() {
        return DiscoverySnapshot::default();
    }
    let started = std::time::Instant::now();
    let Some(deadline) = started.checked_add(timeout) else {
        return DiscoverySnapshot {
            services: Vec::new(),
            errors: vec![DiscoveryError::BrowseFailed {
                service_type: "mdns".to_string(),
                reason: "browse timeout exceeds the platform clock range".to_string(),
            }],
        };
    };
    let mut driver = match factory.create(deadline) {
        Ok(driver) => driver,
        Err(reason) => {
            return DiscoverySnapshot {
                services: Vec::new(),
                errors: vec![DiscoveryError::BrowseFailed {
                    service_type: "mdns".to_string(),
                    reason,
                }],
            };
        }
    };

    let mut snapshot = DiscoverySnapshot::default();
    for service_type in MDNS_SERVICE_TYPES {
        if std::time::Instant::now() >= deadline {
            break;
        }
        if let Err(reason) = driver.start_browse(service_type, deadline) {
            snapshot.errors.push(DiscoveryError::BrowseFailed {
                service_type: service_type.to_string(),
                reason,
            });
        }
    }
    driver.collect(deadline, &mut snapshot);
    driver.shutdown();
    snapshot
}

struct NativeMdnsBrowseFactory;

impl MdnsBrowseFactory for NativeMdnsBrowseFactory {
    fn create(
        &self,
        _deadline: std::time::Instant,
    ) -> std::result::Result<Box<dyn MdnsBrowseDriver>, String> {
        mdns_sd::ServiceDaemon::new()
            .map(|daemon| {
                Box::new(NativeMdnsBrowseDriver {
                    daemon,
                    channels: Vec::new(),
                }) as Box<dyn MdnsBrowseDriver>
            })
            .map_err(|error| error.to_string())
    }
}

struct NativeMdnsBrowseDriver {
    daemon: mdns_sd::ServiceDaemon,
    channels: Vec<(&'static str, mdns_sd::Receiver<mdns_sd::ServiceEvent>)>,
}

impl MdnsBrowseDriver for NativeMdnsBrowseDriver {
    fn start_browse(
        &mut self,
        service_type: &'static str,
        _deadline: std::time::Instant,
    ) -> std::result::Result<(), String> {
        self.daemon
            .browse(service_type)
            .map(|receiver| self.channels.push((service_type, receiver)))
            .map_err(|error| error.to_string())
    }

    fn collect(&mut self, deadline: std::time::Instant, snapshot: &mut DiscoverySnapshot) {
        while !self.channels.is_empty() {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            let n = match u32::try_from(self.channels.len()) {
                Ok(n) if n > 0 => n,
                _ => 1,
            };
            let slice = (remaining / n).min(Duration::from_millis(50));
            if slice.is_zero() {
                break;
            }

            for (_service_type, receiver) in &self.channels {
                if let Ok(mdns_sd::ServiceEvent::ServiceResolved(resolved)) =
                    receiver.recv_timeout(slice)
                {
                    if let Some(service) = discovered_from_resolved(&resolved) {
                        snapshot.services.push(service);
                    }
                }
            }
        }
    }

    fn shutdown(&mut self) {
        for (service_type, _) in &self.channels {
            let _ = self.daemon.stop_browse(service_type);
        }
        let _ = self.daemon.shutdown();
    }
}

fn discovered_from_resolved(resolved: &mdns_sd::ResolvedService) -> Option<DiscoveredService> {
    if !resolved.is_valid() {
        return None;
    }
    let instance_name = instance_name_from_fullname(&resolved.fullname, &resolved.ty_domain);
    let host = if resolved.host.is_empty() {
        resolved
            .addresses
            .iter()
            .next()
            .map(|addr| addr.to_string())
            .unwrap_or_default()
    } else {
        resolved.host.clone()
    };
    if host.is_empty() {
        return None;
    }
    Some(DiscoveredService {
        instance_name,
        service_type: resolved.ty_domain.clone(),
        host,
        port: resolved.port,
        txt: resolved.txt_properties.clone().into_property_map_str(),
    })
}

fn instance_name_from_fullname(fullname: &str, ty_domain: &str) -> String {
    if let Some(prefix) = fullname.strip_suffix(ty_domain) {
        return prefix.trim_end_matches('.').to_string();
    }
    fullname.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::sync::Mutex;
    use std::time::Duration;

    /// Fixture values are computed from the fixture itself — never from a brief.
    fn smb_fixture() -> DiscoveredService {
        DiscoveredService {
            instance_name: "office-nas".to_string(),
            service_type: SERVICE_TYPE_SMB.to_string(),
            host: "nas.lan.local.".to_string(),
            port: 445,
            txt: HashMap::from([("path".to_string(), "share".to_string())]),
        }
    }

    fn sftp_fixture() -> DiscoveredService {
        DiscoveredService {
            instance_name: "dev-box".to_string(),
            service_type: SERVICE_TYPE_SFTP_SSH.to_string(),
            host: "dev.lan.local.".to_string(),
            port: 22,
            txt: HashMap::new(),
        }
    }

    #[test]
    fn fake_discovery_returns_fixture_smb_and_sftp_without_network() {
        let smb = smb_fixture();
        let sftp = sftp_fixture();
        let expected_smb_host = smb.host.clone();
        let expected_smb_port = smb.port;
        let expected_sftp_host = sftp.host.clone();
        let expected_sftp_port = sftp.port;

        let probe = FakeDiscovery::with_services(vec![smb, sftp]);
        let snapshot = probe.browse(Duration::from_millis(1));

        assert!(
            snapshot.errors.is_empty(),
            "fixture browse must not invent errors, got {:?}",
            snapshot.errors
        );
        assert_eq!(snapshot.services.len(), 2);

        let found_smb = snapshot
            .services
            .iter()
            .find(|s| s.service_type == SERVICE_TYPE_SMB)
            .expect("SMB fixture service");
        assert_eq!(found_smb.host, expected_smb_host);
        assert_eq!(found_smb.port, expected_smb_port);
        assert_eq!(found_smb.instance_name, "office-nas");
        assert_eq!(found_smb.txt.get("path").map(String::as_str), Some("share"));

        let found_sftp = snapshot
            .services
            .iter()
            .find(|s| s.service_type == SERVICE_TYPE_SFTP_SSH)
            .expect("SFTP fixture service");
        assert_eq!(found_sftp.host, expected_sftp_host);
        assert_eq!(found_sftp.port, expected_sftp_port);
        assert_eq!(found_sftp.instance_name, "dev-box");
    }

    #[test]
    fn fake_discovery_partial_browse_failure_keeps_successes() {
        let smb = smb_fixture();
        let expected_host = smb.host.clone();
        let expected_port = smb.port;
        // Discriminating fixture: success and failure use *different* service
        // types so we can prove successes were kept, not that an empty list
        // coincidentally matched.
        let fail_type = SERVICE_TYPE_SFTP_SSH;
        let probe = FakeDiscovery::with_services_and_errors(
            vec![smb],
            vec![DiscoveryError::BrowseFailed {
                service_type: fail_type.to_string(),
                reason: "simulated browse failure".to_string(),
            }],
        );

        let snapshot = probe.browse(Duration::from_millis(1));

        assert_eq!(snapshot.services.len(), 1);
        assert_eq!(snapshot.services[0].host, expected_host);
        assert_eq!(snapshot.services[0].port, expected_port);
        assert_eq!(snapshot.services[0].service_type, SERVICE_TYPE_SMB);

        assert_eq!(snapshot.errors.len(), 1);
        match &snapshot.errors[0] {
            DiscoveryError::BrowseFailed {
                service_type,
                reason,
            } => {
                assert_eq!(service_type, fail_type);
                assert!(
                    reason.contains("simulated"),
                    "reason should carry fixture text, got: {reason}"
                );
            }
        }
    }

    #[test]
    fn fake_discovery_loads_services_from_json() {
        let smb = smb_fixture();
        let sftp = sftp_fixture();
        let json = format!(
            r#"{{
                "services": [
                    {{
                        "instance_name": "{inst_smb}",
                        "service_type": "{ty_smb}",
                        "host": "{host_smb}",
                        "port": {port_smb},
                        "txt": {{"path": "share"}}
                    }},
                    {{
                        "instance_name": "{inst_sftp}",
                        "service_type": "{ty_sftp}",
                        "host": "{host_sftp}",
                        "port": {port_sftp}
                    }}
                ]
            }}"#,
            inst_smb = smb.instance_name,
            ty_smb = smb.service_type,
            host_smb = smb.host,
            port_smb = smb.port,
            inst_sftp = sftp.instance_name,
            ty_sftp = sftp.service_type,
            host_sftp = sftp.host,
            port_sftp = sftp.port,
        );

        let probe = FakeDiscovery::from_json(&json).expect("valid fixture JSON");
        let snapshot = probe.browse(Duration::from_millis(1));

        assert_eq!(snapshot.services.len(), 2);
        let by_type: HashMap<&str, &DiscoveredService> = snapshot
            .services
            .iter()
            .map(|s| (s.service_type.as_str(), s))
            .collect();
        assert_eq!(by_type[SERVICE_TYPE_SMB].host, smb.host);
        assert_eq!(by_type[SERVICE_TYPE_SMB].port, smb.port);
        assert_eq!(by_type[SERVICE_TYPE_SFTP_SSH].host, sftp.host);
        assert_eq!(by_type[SERVICE_TYPE_SFTP_SSH].port, sftp.port);
    }

    #[test]
    fn scripted_fake_advances_then_repeats_the_last_snapshot() {
        let first = DiscoverySnapshot {
            services: Vec::new(),
            errors: vec![DiscoveryError::BrowseFailed {
                service_type: SERVICE_TYPE_SMB.to_string(),
                reason: "first browse failed".to_string(),
            }],
        };
        let second = DiscoverySnapshot {
            services: vec![sftp_fixture()],
            errors: Vec::new(),
        };
        let probe = FakeDiscovery::scripted(vec![first.clone(), second.clone()]);

        assert_eq!(probe.browse(Duration::ZERO), first);
        assert_eq!(probe.browse(Duration::ZERO), second);
        assert_eq!(probe.browse(Duration::ZERO), second);
        assert_eq!(probe.browse_count(), 3);
    }

    #[test]
    fn scripted_fake_clones_share_position_and_empty_scripts_stay_empty() {
        let first = DiscoverySnapshot {
            services: vec![smb_fixture()],
            errors: Vec::new(),
        };
        let second = DiscoverySnapshot {
            services: vec![sftp_fixture()],
            errors: vec![DiscoveryError::BrowseFailed {
                service_type: SERVICE_TYPE_SMB.to_string(),
                reason: "second browse failed".to_string(),
            }],
        };
        let probe = FakeDiscovery::scripted(vec![first.clone(), second.clone()]);
        let clone = probe.clone();

        assert_eq!(probe.browse(Duration::ZERO), first);
        assert_eq!(clone.browse(Duration::ZERO), second);
        assert_eq!(probe.browse_count(), 2);
        assert_eq!(clone.browse_count(), 2);

        let empty = FakeDiscovery::scripted(Vec::new());
        assert_eq!(empty.browse(Duration::ZERO), DiscoverySnapshot::default());
        assert_eq!(empty.browse_count(), 1);
    }

    #[test]
    fn scripted_fake_counts_a_browse_only_after_its_snapshot_is_ready() {
        use std::sync::atomic::AtomicBool;

        let probe = FakeDiscovery::scripted(vec![DiscoverySnapshot {
            services: vec![sftp_fixture()],
            errors: Vec::new(),
        }]);
        let script = Arc::clone(probe.script.as_ref().expect("scripted fake state"));
        let gate = script.next.lock().expect("script position lock");
        let entered = Arc::new(AtomicBool::new(false));
        let worker_entered = Arc::clone(&entered);
        let worker_probe = probe.clone();
        let worker = std::thread::spawn(move || {
            worker_entered.store(true, Ordering::Release);
            worker_probe.browse(Duration::ZERO)
        });

        while !entered.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        for _ in 0..100 {
            std::thread::yield_now();
        }
        assert_eq!(
            probe.browse_count(),
            0,
            "a browse blocked before producing its snapshot is not complete"
        );

        drop(gate);
        let snapshot = worker.join().expect("browse thread must finish");
        assert_eq!(snapshot.services.len(), 1);
        assert_eq!(probe.browse_count(), 1);
    }

    #[test]
    fn discovery_error_display_names_service_type_and_reason() {
        let err = DiscoveryError::BrowseFailed {
            service_type: SERVICE_TYPE_SMB.to_string(),
            reason: "permission denied".to_string(),
        };
        let msg = err.to_string();
        assert!(
            msg.contains(SERVICE_TYPE_SMB),
            "message should name the service type, got: {msg}"
        );
        assert!(
            msg.contains("permission denied"),
            "message should carry the reason, got: {msg}"
        );
    }

    #[test]
    fn service_type_constants_end_with_tcp_local() {
        assert!(
            SERVICE_TYPE_SMB.ends_with("._tcp.local."),
            "mdns-sd requires ._tcp.local. suffix, got {SERVICE_TYPE_SMB}"
        );
        assert!(
            SERVICE_TYPE_SFTP_SSH.ends_with("._tcp.local."),
            "mdns-sd requires ._tcp.local. suffix, got {SERVICE_TYPE_SFTP_SSH}"
        );
        assert!(SERVICE_TYPE_SMB.contains("_smb"));
        assert!(SERVICE_TYPE_SFTP_SSH.contains("_sftp-ssh"));
    }

    #[test]
    fn mdns_supports_all_eight_service_types() {
        assert_eq!(
            MDNS_SERVICE_TYPES,
            [
                SERVICE_TYPE_SMB,
                SERVICE_TYPE_SFTP_SSH,
                SERVICE_TYPE_AFP,
                SERVICE_TYPE_NFS,
                SERVICE_TYPE_WEBDAV,
                SERVICE_TYPE_WEBDAVS,
                SERVICE_TYPE_FTP,
                SERVICE_TYPE_DEVICE_INFO,
            ]
        );

        let services = MDNS_SERVICE_TYPES
            .iter()
            .enumerate()
            .map(|(index, service_type)| DiscoveredService {
                instance_name: format!("fixture-{index}"),
                service_type: (*service_type).to_string(),
                host: format!("fixture-{index}.local."),
                port: u16::try_from(1_000 + index).expect("fixture port fits u16"),
                txt: HashMap::new(),
            })
            .collect::<Vec<_>>();
        let probe = FakeDiscovery::with_services_and_errors(
            services.clone(),
            vec![DiscoveryError::BrowseFailed {
                service_type: SERVICE_TYPE_WEBDAVS.to_string(),
                reason: "fixture browse failure".to_string(),
            }],
        );

        let snapshot = probe.browse(Duration::ZERO);
        assert_eq!(snapshot.services, services);
        assert_eq!(snapshot.errors.len(), 1);
    }

    #[derive(Default)]
    struct MdnsSeamState {
        factory_deadline: Option<std::time::Instant>,
        browse_deadlines: Vec<(&'static str, std::time::Instant)>,
        collect_deadline: Option<std::time::Instant>,
    }

    struct RecordingMdnsFactory {
        state: Arc<Mutex<MdnsSeamState>>,
    }

    impl MdnsBrowseFactory for RecordingMdnsFactory {
        fn create(
            &self,
            deadline: std::time::Instant,
        ) -> std::result::Result<Box<dyn MdnsBrowseDriver>, String> {
            self.state
                .lock()
                .expect("mDNS seam state lock")
                .factory_deadline = Some(deadline);
            Ok(Box::new(RecordingMdnsDriver {
                state: Arc::clone(&self.state),
            }))
        }
    }

    struct RecordingMdnsDriver {
        state: Arc<Mutex<MdnsSeamState>>,
    }

    impl MdnsBrowseDriver for RecordingMdnsDriver {
        fn start_browse(
            &mut self,
            service_type: &'static str,
            deadline: std::time::Instant,
        ) -> std::result::Result<(), String> {
            self.state
                .lock()
                .expect("mDNS seam state lock")
                .browse_deadlines
                .push((service_type, deadline));
            Ok(())
        }

        fn collect(&mut self, deadline: std::time::Instant, _snapshot: &mut DiscoverySnapshot) {
            self.state
                .lock()
                .expect("mDNS seam state lock")
                .collect_deadline = Some(deadline);
        }

        fn shutdown(&mut self) {}
    }

    #[test]
    fn mdns_production_seam_zero_timeout_skips_daemon_setup() {
        let state = Arc::new(Mutex::new(MdnsSeamState::default()));
        let factory = RecordingMdnsFactory {
            state: Arc::clone(&state),
        };

        let snapshot = browse_mdns_with_factory(Duration::ZERO, &factory);

        assert_eq!(snapshot, DiscoverySnapshot::default());
        let state = state.lock().expect("mDNS seam state lock");
        assert!(state.factory_deadline.is_none());
        assert!(state.browse_deadlines.is_empty());
        assert!(state.collect_deadline.is_none());
    }

    #[test]
    fn mdns_production_seam_shares_deadline_from_before_setup() {
        let state = Arc::new(Mutex::new(MdnsSeamState::default()));
        let factory = RecordingMdnsFactory {
            state: Arc::clone(&state),
        };

        let snapshot = browse_mdns_with_factory(Duration::from_secs(1), &factory);

        assert_eq!(snapshot, DiscoverySnapshot::default());
        let state = state.lock().expect("mDNS seam state lock");
        let deadline = state.factory_deadline.expect("factory receives deadline");
        assert_eq!(state.browse_deadlines.len(), MDNS_SERVICE_TYPES.len());
        assert_eq!(
            state
                .browse_deadlines
                .iter()
                .map(|(service_type, _)| *service_type)
                .collect::<Vec<_>>(),
            MDNS_SERVICE_TYPES
        );
        assert!(state
            .browse_deadlines
            .iter()
            .all(|(_, observed)| *observed == deadline));
        assert_eq!(state.collect_deadline, Some(deadline));
    }

    #[test]
    fn instance_name_strips_service_type_suffix() {
        let name = instance_name_from_fullname("office-nas._smb._tcp.local.", SERVICE_TYPE_SMB);
        assert_eq!(name, "office-nas");
    }

    /// `QUICKTHORN_LAN_DISCOVERY=off` reports an empty snapshot without browsing.
    #[test]
    fn lan_probe_switched_off_reports_nothing() {
        std::env::set_var(LAN_DISCOVERY_ENV, "off");
        let snapshot = LanDiscoveryProbe::new().browse(Duration::from_secs(5));
        assert_eq!(snapshot, DiscoverySnapshot::default());
    }

    /// Spec: short timeout + silent LAN returns without panic (empty or partial).
    #[test]
    fn mdns_discovery_probe_short_timeout_does_not_panic() {
        let probe = MdnsDiscoveryProbe::new();
        let snapshot = probe.browse(Duration::from_millis(50));
        // Silent / blocked multicast is fine — we only require a non-panicking
        // return. Services may be empty; errors may list daemon/browse issues.
        let _ = snapshot;
    }

    #[test]
    fn ws_probe_xml_and_parser_accept_only_related_publication_computers() {
        let message_id = "urn:uuid:11111111-2222-4333-8444-555555555555";
        let probe = build_ws_discovery_probe(message_id);
        assert!(probe.contains(message_id));
        assert!(probe.contains("http://schemas.xmlsoap.org/ws/2005/04/discovery"));
        assert!(probe.contains("http://schemas.microsoft.com/windows/pub/2005/07"));
        assert!(probe.contains("pub:Computer"));

        let response = format!(
            r#"<?xml version="1.0"?>
            <s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope"
                xmlns:a="http://schemas.xmlsoap.org/ws/2004/08/addressing"
                xmlns:d="http://schemas.xmlsoap.org/ws/2005/04/discovery"
                xmlns:pub="http://schemas.microsoft.com/windows/pub/2005/07"
                xmlns:wrong="urn:not-publication-services">
              <s:Header><a:RelatesTo>{message_id}</a:RelatesTo></s:Header>
              <s:Body><d:ProbeMatches>
                <d:ProbeMatch>
                  <d:Types>pub:Computer</d:Types>
                  <d:XAddrs>https://office-pc.local:5357/wsd/</d:XAddrs>
                </d:ProbeMatch>
                <d:ProbeMatch>
                  <d:Types>wrong:Computer</d:Types>
                  <d:XAddrs>http://wrong.local/</d:XAddrs>
                </d:ProbeMatch>
                <d:ProbeMatch>
                  <d:Types>pub:Computer</d:Types>
                  <d:XAddrs>file:///etc/passwd</d:XAddrs>
                </d:ProbeMatch>
              </d:ProbeMatches></s:Body>
            </s:Envelope>"#
        );
        let source = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 44)), 3702);

        let services = parse_ws_discovery_response(response.as_bytes(), message_id, source);
        assert_eq!(services.len(), 2);
        assert_eq!(services[0].host, "office-pc.local");
        assert_eq!(services[1].host, "192.0.2.44");
        assert!(services.iter().all(|service| {
            service.service_type == SERVICE_TYPE_WSD_COMPUTER
                && service.port == 445
                && service.txt.get("provenance").map(String::as_str) == Some("ws-discovery")
        }));

        assert!(parse_ws_discovery_response(
            response.as_bytes(),
            "urn:uuid:different-request",
            source
        )
        .is_empty());
        assert!(parse_ws_discovery_response(
            &vec![b'x'; WS_DISCOVERY_MAX_DATAGRAM + 1],
            message_id,
            source
        )
        .is_empty());
    }

    #[test]
    fn ws_parser_caps_related_computer_matches() {
        let message_id = "urn:uuid:aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
        let matches = (0..(WS_DISCOVERY_MAX_MATCHES + 10))
            .map(|index| {
                format!(
                    "<d:ProbeMatch><d:Types>pub:Computer</d:Types><d:XAddrs>http://pc-{index}.local/wsd</d:XAddrs></d:ProbeMatch>"
                )
            })
            .collect::<String>();
        let response = format!(
            r#"<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope"
                xmlns:a="http://schemas.xmlsoap.org/ws/2004/08/addressing"
                xmlns:d="http://docs.oasis-open.org/ws-dd/ns/discovery/2009/01"
                xmlns:pub="http://schemas.microsoft.com/windows/pub/2005/07">
              <s:Header><a:RelatesTo>{message_id}</a:RelatesTo></s:Header>
              <s:Body><d:ProbeMatches>{matches}</d:ProbeMatches></s:Body>
            </s:Envelope>"#
        );
        let source = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 3702);

        let services = parse_ws_discovery_response(response.as_bytes(), message_id, source);
        assert_eq!(services.len(), WS_DISCOVERY_MAX_MATCHES);
    }

    #[test]
    fn composite_merges_sorts_and_exactly_deduplicates_partial_snapshots() {
        let duplicate = smb_fixture();
        let left_only = sftp_fixture();
        let right_only = DiscoveredService {
            instance_name: "archive".to_string(),
            service_type: SERVICE_TYPE_NFS.to_string(),
            host: "archive.local.".to_string(),
            port: 2049,
            txt: HashMap::new(),
        };
        let repeated_error = DiscoveryError::BrowseFailed {
            service_type: SERVICE_TYPE_WEBDAV.to_string(),
            reason: "browse unavailable".to_string(),
        };
        let probe = CompositeDiscoveryProbe::new(
            Arc::new(FakeDiscovery::with_services_and_errors(
                vec![left_only.clone(), duplicate.clone()],
                vec![repeated_error.clone()],
            )),
            Arc::new(FakeDiscovery::with_services_and_errors(
                vec![duplicate.clone(), right_only.clone()],
                vec![
                    repeated_error.clone(),
                    DiscoveryError::BrowseFailed {
                        service_type: "ws-discovery".to_string(),
                        reason: "receive unavailable".to_string(),
                    },
                ],
            )),
        );

        let snapshot = probe.browse(Duration::from_millis(25));

        assert_eq!(snapshot.services, vec![right_only, left_only, duplicate]);
        assert_eq!(snapshot.errors.len(), 2);
        assert_eq!(
            snapshot.errors[0],
            DiscoveryError::BrowseFailed {
                service_type: SERVICE_TYPE_WEBDAV.to_string(),
                reason: "browse unavailable".to_string(),
            }
        );
        assert_eq!(
            snapshot.errors[1],
            DiscoveryError::BrowseFailed {
                service_type: "ws-discovery".to_string(),
                reason: "receive unavailable".to_string(),
            }
        );
    }

    #[test]
    fn composite_deduplicates_identity_and_endpoint_when_txt_metadata_differs() {
        let first = DiscoveredService {
            instance_name: "office-nas".to_string(),
            service_type: SERVICE_TYPE_SMB.to_string(),
            host: "NAS.Local.".to_string(),
            port: 445,
            txt: HashMap::from([("model".to_string(), "DS920+".to_string())]),
        };
        let second = DiscoveredService {
            host: "nas.local".to_string(),
            txt: HashMap::from([("vendor".to_string(), "Synology".to_string())]),
            ..first.clone()
        };
        let probe = CompositeDiscoveryProbe::new(
            Arc::new(FakeDiscovery::with_services(vec![first])),
            Arc::new(FakeDiscovery::with_services(vec![second])),
        );

        let snapshot = probe.browse(Duration::from_millis(25));

        assert_eq!(snapshot.services.len(), 1);
        assert_eq!(snapshot.services[0].instance_name, "office-nas");
        assert_eq!(snapshot.services[0].port, 445);
    }

    struct RecordingProbe {
        calls: Arc<Mutex<Vec<(std::thread::ThreadId, Duration)>>>,
    }

    impl DiscoveryProbe for RecordingProbe {
        fn browse(&self, timeout: Duration) -> DiscoverySnapshot {
            self.calls
                .lock()
                .expect("recording lock")
                .push((std::thread::current().id(), timeout));
            DiscoverySnapshot::default()
        }
    }

    #[test]
    fn composite_runs_both_children_on_workers_with_the_same_timeout() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let probe = CompositeDiscoveryProbe::new(
            Arc::new(RecordingProbe {
                calls: Arc::clone(&calls),
            }),
            Arc::new(RecordingProbe {
                calls: Arc::clone(&calls),
            }),
        );
        let timeout = Duration::from_millis(41);

        let snapshot = probe.browse(timeout);

        assert_eq!(snapshot, DiscoverySnapshot::default());
        let calls = calls.lock().expect("recording lock");
        assert_eq!(calls.len(), 2);
        assert!(calls.iter().all(|(_, observed)| *observed == timeout));
        let worker_threads = calls
            .iter()
            .map(|(thread, _)| *thread)
            .collect::<HashSet<_>>();
        assert_eq!(worker_threads.len(), 2);
        assert!(!worker_threads.contains(&std::thread::current().id()));
    }

    #[test]
    fn lan_discovery_probe_is_the_production_composite_constructor() {
        let _probe: Box<dyn DiscoveryProbe> = Box::new(LanDiscoveryProbe::new());
    }
}
