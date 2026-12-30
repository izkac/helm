//! Explicit OS SMB share operations. No credentials or background discovery.
use crate::{
    drives::SmbIdentity,
    smb_mount::{plan_smb_mount_for, SmbMountOs},
};
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

/// Hard ceilings apply even when a caller supplies a larger request.
pub const MAX_SHARES: usize = 256;
pub const MAX_BROWSE_ENTRIES: usize = 1024;
pub const MAX_OPERATION_BUDGET: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SmbNetworkError {
    #[error("Sign in using the OS file manager, then retry or enter a known share")]
    AuthenticationRequired,
    #[error("The OS denied permission to this share operation")]
    PermissionDenied,
    #[error("The share or OS network service is busy; close files and retry")]
    Busy,
    #[error("Share operation cancelled")]
    Cancelled,
    #[error("Share operation timed out; retry or enter a known share")]
    TimedOut,
    #[error("{reason}; you can still enter a known share")]
    Unsupported { reason: String },
    #[error("The OS returned an invalid or ambiguous share identity")]
    InvalidData,
    #[error("The selected OS mount no longer matches this share; refresh and retry")]
    MountChanged,
    #[error("The OS share operation failed; check the server in your OS file manager and retry")]
    Failed,
}

/// Clones share cancellation; the deadline starts when the operation starts.
#[derive(Debug, Clone)]
pub struct SmbRequest {
    pub budget: Duration,
    pub max_results: usize,
    cancelled: Arc<AtomicBool>,
}
impl Default for SmbRequest {
    fn default() -> Self {
        Self::new(Duration::from_secs(15), MAX_SHARES)
    }
}
impl SmbRequest {
    pub fn new(budget: Duration, max_results: usize) -> Self {
        Self {
            budget: budget.min(MAX_OPERATION_BUDGET),
            max_results: max_results.clamp(1, MAX_SHARES),
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
    pub(crate) fn check(&self, start: Instant) -> Result<(), SmbNetworkError> {
        if self.is_cancelled() {
            Err(SmbNetworkError::Cancelled)
        } else if start.elapsed() >= self.budget.min(MAX_OPERATION_BUDGET) {
            Err(SmbNetworkError::TimedOut)
        } else {
            Ok(())
        }
    }
    pub(crate) fn limit(&self) -> usize {
        self.max_results.clamp(1, MAX_SHARES)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmbBrowseResult {
    pub shares: Vec<SmbIdentity>,
    pub truncated: bool,
}

/// Both the exact OS root and authoritative endpoint must match before unmount.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmbMountTarget {
    pub root: PathBuf,
    pub identity: SmbIdentity,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmbCapabilities {
    pub browse: bool,
    pub disconnect: bool,
    pub reason: Option<String>,
}

pub trait SmbNetwork: Send + Sync {
    fn capabilities(&self) -> SmbCapabilities;
    /// Cheap eligibility check; performs no OS I/O. Execution rechecks the mount.
    fn disconnect_capability(&self, _target: &SmbMountTarget) -> SmbCapability {
        if self.capabilities().disconnect {
            SmbCapability::supported()
        } else {
            SmbCapability::unsupported("OS SMB disconnect is unavailable")
        }
    }
    fn browse(&self, host: &str, request: &SmbRequest) -> Result<SmbBrowseResult, SmbNetworkError>;
    fn disconnect(
        &self,
        target: &SmbMountTarget,
        request: &SmbRequest,
    ) -> Result<(), SmbNetworkError>;
}

pub(crate) fn validated_identity(host: &str, share: &str) -> Result<SmbIdentity, SmbNetworkError> {
    plan_smb_mount_for(SmbMountOs::Linux, host, share).map_err(|_| SmbNetworkError::InvalidData)?;
    SmbIdentity::new(host, share).ok_or(SmbNetworkError::InvalidData)
}

pub(crate) fn validate_result(
    host: &str,
    request: &SmbRequest,
    mut result: SmbBrowseResult,
) -> Result<SmbBrowseResult, SmbNetworkError> {
    validated_identity(host, "validation")?;
    if result.shares.len() > MAX_BROWSE_ENTRIES {
        return Err(SmbNetworkError::InvalidData);
    }
    for share in &result.shares {
        validated_identity(&share.host, &share.share)?;
        if !share.matches_host(host) {
            return Err(SmbNetworkError::InvalidData);
        }
    }
    let mut unique = Vec::<SmbIdentity>::new();
    for share in result.shares {
        if !unique
            .iter()
            .any(|other| other.matches_endpoint(&share.host, &share.share))
        {
            unique.push(share);
        }
    }
    result.truncated |= unique.len() > request.limit();
    unique.truncate(request.limit());
    result.shares = unique;
    Ok(result)
}

type DisconnectHandler = dyn Fn(&SmbMountTarget) -> Result<(), SmbNetworkError> + Send + Sync;
/// Scripted seam for headless product fixtures. Unscripted requests fail closed.
#[derive(Default)]
pub struct FakeSmbNetwork {
    browse_results: Mutex<VecDeque<Result<SmbBrowseResult, SmbNetworkError>>>,
    disconnect_results: Mutex<VecDeque<Result<(), SmbNetworkError>>>,
    disconnected: Mutex<Vec<SmbMountTarget>>,
    disconnect_handler: Mutex<Option<Arc<DisconnectHandler>>>,
}
impl FakeSmbNetwork {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn push_browse(&self, result: Result<SmbBrowseResult, SmbNetworkError>) {
        self.browse_results
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push_back(result);
    }
    pub fn push_disconnect(&self, result: Result<(), SmbNetworkError>) {
        self.disconnect_results
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push_back(result);
    }
    pub fn set_disconnect_handler(
        &self,
        handler: impl Fn(&SmbMountTarget) -> Result<(), SmbNetworkError> + Send + Sync + 'static,
    ) {
        *self
            .disconnect_handler
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(Arc::new(handler));
    }
    pub fn disconnects(&self) -> Vec<SmbMountTarget> {
        self.disconnected
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }
}
impl SmbNetwork for FakeSmbNetwork {
    fn capabilities(&self) -> SmbCapabilities {
        SmbCapabilities {
            browse: true,
            disconnect: true,
            reason: None,
        }
    }
    fn browse(&self, host: &str, request: &SmbRequest) -> Result<SmbBrowseResult, SmbNetworkError> {
        let start = Instant::now();
        request.check(start)?;
        validated_identity(host, "validation")?;
        let result = self
            .browse_results
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pop_front()
            .unwrap_or(Err(SmbNetworkError::Failed))?;
        request.check(start)?;
        validate_result(host, request, result)
    }
    fn disconnect(
        &self,
        target: &SmbMountTarget,
        request: &SmbRequest,
    ) -> Result<(), SmbNetworkError> {
        let start = Instant::now();
        request.check(start)?;
        validated_identity(&target.identity.host, &target.identity.share)?;
        self.disconnected
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(target.clone());
        if let Some(result) = self
            .disconnect_results
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pop_front()
        {
            result?;
        } else if self
            .disconnect_handler
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_none()
        {
            return Err(SmbNetworkError::Failed);
        }
        let handler = self
            .disconnect_handler
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        if let Some(handler) = handler {
            handler(target)?;
        }
        request.check(start)
    }
}

#[cfg(test)]
mod tests;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::GioSmbNetwork;
#[cfg(any(target_os = "macos", test))]
mod macos;
#[cfg(any(target_os = "windows", test))]
mod windows;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmbCapability {
    pub supported: bool,
    pub reason: Option<String>,
}
impl SmbCapability {
    pub fn supported() -> Self {
        Self {
            supported: true,
            reason: None,
        }
    }
    pub fn unsupported(reason: &str) -> Self {
        Self {
            supported: false,
            reason: Some(reason.into()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmbSignInOutcome {
    /// The OS established an authenticated SMB session directly (Windows).
    Authenticated,
    /// The OS opened its own sign-in handler asynchronously (macOS / Linux).
    HandedOff,
    /// The user dismissed the OS sign-in prompt.
    Cancelled,
}

/// Canonical Windows UNC share target (`\\<host>\<share>`) validated through
/// the SMB mount planner.
pub fn smb_share_unc(host: &str, share: &str) -> Result<String, SmbNetworkError> {
    let plan = plan_smb_mount_for(SmbMountOs::Windows, host, share)
        .map_err(|_| SmbNetworkError::InvalidData)?;
    plan.invoke
        .get(1)
        .cloned()
        .ok_or(SmbNetworkError::InvalidData)
}

/// Ensure a Windows UNC share (`\\<host>\<share>`) is connected and readable
/// without launching Windows Explorer. Reuses any existing authenticated SMB
/// session first (no second credential prompt) and invokes native Windows
/// authentication only when needed and `interactive` is true.
#[cfg(target_os = "windows")]
pub fn connect_share(
    unc: &str,
    interactive: bool,
    owner_hwnd: isize,
) -> Result<(), SmbNetworkError> {
    windows::connect_share(unc, interactive, owner_hwnd)
}

/// Canonical Windows UNC IPC$ target (`\\<host>\IPC$`) for interactive SMB
/// server authentication. Rejects unsafe hosts, credentials, and subpaths.
pub fn smb_server_unc_ipc(host: &str) -> Result<String, SmbNetworkError> {
    let plan = plan_smb_mount_for(SmbMountOs::Windows, host, "IPC$")
        .map_err(|_| SmbNetworkError::InvalidData)?;
    plan.invoke
        .get(1)
        .cloned()
        .ok_or(SmbNetworkError::InvalidData)
}

/// Canonical credential-free SMB server URL (`smb://<host>/`) for OS handoff.
pub fn smb_server_url(host: &str) -> Result<String, SmbNetworkError> {
    let plan = plan_smb_mount_for(SmbMountOs::Linux, host, "validation")
        .map_err(|_| SmbNetworkError::InvalidData)?;
    let prefix = plan
        .url
        .strip_suffix("validation")
        .ok_or(SmbNetworkError::InvalidData)?;
    Ok(prefix.to_owned())
}

/// Prompt the operating system to sign in to an SMB server so subsequent share
/// browsing and mounts can use the OS-managed session and Credential Manager.
/// Quickthorn never sees or stores SMB credentials.
pub fn sign_in_server(host: &str, owner_hwnd: isize) -> Result<SmbSignInOutcome, SmbNetworkError> {
    validated_identity(host, "validation")?;
    #[cfg(target_os = "windows")]
    {
        windows::sign_in(host, owner_hwnd)
    }
    #[cfg(target_os = "macos")]
    {
        let _ = owner_hwnd;
        let url = smb_server_url(host)?;
        std::process::Command::new("open")
            .arg(url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|_| SmbNetworkError::Failed)?;
        Ok(SmbSignInOutcome::HandedOff)
    }
    #[cfg(target_os = "linux")]
    {
        let _ = owner_hwnd;
        let url = smb_server_url(host)?;
        crate::host_env::host_command("xdg-open")
            .arg(url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|_| SmbNetworkError::Failed)?;
        Ok(SmbSignInOutcome::HandedOff)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = owner_hwnd;
        Err(SmbNetworkError::Unsupported {
            reason: "OS SMB sign-in is unavailable".into(),
        })
    }
}

/// Production OS service; construction does not enumerate or authenticate.
#[derive(Default)]
pub struct OsSmbNetwork {
    #[cfg(target_os = "linux")]
    linux: GioSmbNetwork,
}
impl OsSmbNetwork {
    pub fn new() -> Self {
        Self::default()
    }
}
impl SmbNetwork for OsSmbNetwork {
    fn capabilities(&self) -> SmbCapabilities {
        #[cfg(target_os = "linux")]
        {
            self.linux.capabilities()
        }
        #[cfg(target_os = "macos")]
        {
            macos::capabilities()
        }
        #[cfg(target_os = "windows")]
        {
            SmbCapabilities {
                browse: true,
                disconnect: true,
                reason: None,
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            SmbCapabilities {
                browse: false,
                disconnect: false,
                reason: Some("OS SMB controls are unavailable".into()),
            }
        }
    }
    fn disconnect_capability(&self, target: &SmbMountTarget) -> SmbCapability {
        if validated_identity(&target.identity.host, &target.identity.share).is_err() {
            return SmbCapability::unsupported("The mount has no safe SMB endpoint");
        }
        #[cfg(target_os = "linux")]
        {
            self.linux.disconnect_capability(target)
        }
        #[cfg(target_os = "windows")]
        {
            windows::disconnect_capability(target)
        }
        #[cfg(target_os = "macos")]
        {
            if target.root.parent() == Some(std::path::Path::new("/Volumes")) {
                SmbCapability::supported()
            } else {
                SmbCapability::unsupported("Unmount this system-managed mount using macOS")
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            SmbCapability::unsupported("OS SMB disconnect is unavailable")
        }
    }
    fn browse(&self, host: &str, request: &SmbRequest) -> Result<SmbBrowseResult, SmbNetworkError> {
        validated_identity(host, "validation")?;
        #[cfg(target_os = "linux")]
        {
            self.linux.browse(host, request)
        }
        #[cfg(target_os = "macos")]
        {
            macos::browse(host, request)
        }
        #[cfg(target_os = "windows")]
        {
            windows::browse(host, request)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            let _ = request;
            Err(SmbNetworkError::Unsupported {
                reason: "OS SMB browsing is unavailable".into(),
            })
        }
    }
    fn disconnect(
        &self,
        target: &SmbMountTarget,
        request: &SmbRequest,
    ) -> Result<(), SmbNetworkError> {
        let capability = self.disconnect_capability(target);
        if !capability.supported {
            return Err(SmbNetworkError::Unsupported {
                reason: capability.reason.unwrap_or_default(),
            });
        }
        #[cfg(target_os = "linux")]
        {
            self.linux.disconnect(target, request)
        }
        #[cfg(target_os = "macos")]
        {
            macos::disconnect(target, request)
        }
        #[cfg(target_os = "windows")]
        {
            windows::disconnect(target, request)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            let _ = request;
            Err(SmbNetworkError::Unsupported {
                reason: "OS SMB disconnect is unavailable".into(),
            })
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", test))]
fn identity_from_uri(host: &str, uri: &str) -> Result<SmbIdentity, SmbNetworkError> {
    let (authority, encoded) = uri
        .strip_prefix("smb://")
        .and_then(|s| s.split_once('/'))
        .ok_or(SmbNetworkError::InvalidData)?;
    let encoded = encoded.strip_suffix('/').unwrap_or(encoded);
    if authority.contains('@') || encoded.contains(['/', '?', '#']) {
        return Err(SmbNetworkError::InvalidData);
    }
    let mut bytes = Vec::new();
    let mut input = encoded.bytes();
    while let Some(byte) = input.next() {
        bytes.push(if byte == b'%' {
            let hi = input
                .next()
                .and_then(|b| char::from(b).to_digit(16))
                .ok_or(SmbNetworkError::InvalidData)?;
            let lo = input
                .next()
                .and_then(|b| char::from(b).to_digit(16))
                .ok_or(SmbNetworkError::InvalidData)?;
            (hi * 16 + lo) as u8
        } else {
            byte
        });
    }
    let share = String::from_utf8(bytes).map_err(|_| SmbNetworkError::InvalidData)?;
    let identity = if let Some(ip) = authority
        .strip_prefix('[')
        .and_then(|a| a.strip_suffix(']'))
    {
        let returned = ip
            .parse::<std::net::Ipv6Addr>()
            .map_err(|_| SmbNetworkError::InvalidData)?;
        let requested = host
            .parse::<std::net::Ipv6Addr>()
            .map_err(|_| SmbNetworkError::InvalidData)?;
        if returned != requested {
            return Err(SmbNetworkError::InvalidData);
        }
        // Endpoint hosts are raw IP addresses; brackets belong only to URIs.
        validated_identity(host, &share)?
    } else {
        validated_identity(authority, &share)?
    };
    if !identity.matches_host(host) {
        return Err(SmbNetworkError::InvalidData);
    }
    Ok(identity)
}

/// One gate shared by all Windows service instances. A timed-out native call
/// retains its permit until it returns; retries cannot grow detached workers.
#[cfg(any(target_os = "windows", test))]
fn bounded_blocking<T: Send + 'static>(
    gate: Arc<AtomicBool>,
    request: &SmbRequest,
    work: impl FnOnce() -> Result<T, SmbNetworkError> + Send + 'static,
) -> Result<T, SmbNetworkError> {
    let start = Instant::now();
    request.check(start)?;
    if gate
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(SmbNetworkError::Busy);
    }
    struct Permit(Arc<AtomicBool>);
    impl Drop for Permit {
        fn drop(&mut self) {
            self.0.store(false, Ordering::Release);
        }
    }
    let permit = Permit(gate);
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let worker_request = request.clone();
    std::thread::Builder::new()
        .name("quickthorn-smb-native".into())
        .spawn(move || {
            let _permit = permit;
            let result = worker_request.check(start).and_then(|()| work());
            let _ = tx.send(result);
        })
        .map_err(|_| SmbNetworkError::Failed)?;
    loop {
        request.check(start)?;
        match rx.recv_timeout(Duration::from_millis(10)) {
            Ok(result) => {
                request.check(start)?;
                return result;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => return Err(SmbNetworkError::Failed),
        }
    }
}
