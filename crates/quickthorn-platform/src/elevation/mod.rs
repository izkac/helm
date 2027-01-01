//! Closed protocol for one administrator-approved operation retry.
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
use std::path::PathBuf;

pub const MAX_ACTIONS: usize = 4096;
pub const MANIFEST_LIMIT: usize = 1024 * 1024;
pub const FRAME_LIMIT: usize = 4096;
pub const LIFETIME: u64 = 120;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fingerprint {
    pub volume: u64,
    pub id: [u64; 2],
    pub directory: bool,
    pub size: u64,
    /// Windows FILETIME ticks or Linux nanoseconds since the Unix epoch.
    pub modified: i64,
    pub links: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub path: PathBuf,
    pub identity: Fingerprint,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Destination {
    pub path: PathBuf,
    pub parent: Fingerprint,
    /// Present only for an explicitly reviewed overwrite.
    pub replace: Option<Fingerprint>,
}

#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attributes {
    /// Unix seconds on every platform.
    pub mtime: Option<i64>,
    /// Unix seconds on every platform.
    pub atime: Option<i64>,
    pub read_only: Option<bool>,
    pub hidden: Option<bool>,
    pub archive: Option<bool>,
    pub posix_mode: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Action {
    CreateDirectory {
        destination: Destination,
        /// Permission bits of the folder this one copies. Linux only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<u32>,
    },
    CopyFile {
        source: Source,
        destination: Destination,
    },
    Rename {
        source: Source,
        destination: Destination,
    },
    RemoveFile {
        source: Source,
    },
    RemoveEmptyDirectory {
        source: Source,
    },
    SetAttributes {
        source: Source,
        attributes: Attributes,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Unavailable {
    NotAccessDenied,
    NotLocal,
    UnsupportedOperation,
    PartialEffectPossible,
    LinkOnPath,
    MultipleHardLinks,
    PlatformUnsupported,
    HelperNotProtected,
    HelperMissing,
    AlreadyElevated,
    NoInteractiveSession,
    DisabledBySetting,
    EvidenceUnavailable,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Refusal {
    Malformed,
    DigestMismatch,
    Expired,
    Replay,
    WrongUser,
    WrongServer,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Consent {
    Approved,
    ConsentDeclined,
    ConsentUnavailable { reason: String },
    HelperRefused { reason: Refusal },
    LaunchFailed { reason: String },
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Outcome {
    Done,
    Changed { what: String },
    LinkOnPath,
    MultipleHardLinks,
    DestinationOccupied,
    StillDenied,
    Failed { reason: String },
    NotAttempted,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Event {
    Ready,
    Checkpoint,
    Approved,
    Refused(Refusal),
    Progress { index: u32, bytes: u64 },
    Item { index: u32, outcome: Outcome },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Control {
    Continue,
    Pause,
    Cancel,
}

/// The host journals each item before allowing the helper to continue.
/// Returning Cancel also fences a late approval.
pub trait Channel {
    fn control(&mut self) -> Control;
    fn event(&mut self, event: Event) -> io::Result<()>;
}

pub trait ElevationPort: Send + Sync {
    fn now(&self) -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |t| t.as_secs())
    }
    fn inspect(&self, path: &std::path::Path) -> Result<Option<Fingerprint>, Outcome> {
        #[cfg(any(windows, target_os = "linux"))]
        {
            executor::inspect(path)
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        {
            let _ = path;
            Err(Outcome::StillDenied)
        }
    }
    fn requester(&self) -> Result<String, Unavailable>;
    fn launch(&self, manifest: &Manifest, channel: &mut dyn Channel) -> Consent;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Review {
    pub origin: u64,
    pub user: String,
    pub actions: Vec<Action>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub version: u16,
    pub nonce: [u8; 16],
    pub created: u64,
    pub deadline: u64,
    pub job: u64,
    pub review: Review,
}

impl Review {
    /// Stable across CLI invocations. Includes all file identities and decisions.
    pub fn digest(&self) -> Result<String, Refusal> {
        let mut hash = blake3::Hasher::new_derive_key("Quickthorn elevated retry review v1");
        serde_json::to_writer(&mut hash, self).map_err(|_| Refusal::Malformed)?;
        Ok(hash.finalize().to_hex().to_string())
    }
    pub fn launch(&self, job: u64, created: u64) -> Result<Manifest, Refusal> {
        let manifest = Manifest {
            version: 1,
            nonce: rand::random(),
            created,
            deadline: created.checked_add(LIFETIME).ok_or(Refusal::Malformed)?,
            job,
            review: self.clone(),
        };
        manifest.bytes()?;
        Ok(manifest)
    }
}

impl Manifest {
    fn validate(&self) -> Result<(), Refusal> {
        if self.version != 1
            || self.nonce == [0; 16]
            || self.created.checked_add(LIFETIME) != Some(self.deadline)
            || self.review.user.is_empty()
            || self.review.user.len() > 256
            || !(1..=MAX_ACTIONS).contains(&self.review.actions.len())
            || !self.review.actions.iter().all(Action::valid)
        {
            return Err(Refusal::Malformed);
        }
        Ok(())
    }
    pub fn bytes(&self) -> Result<Vec<u8>, Refusal> {
        self.validate()?;
        let mut bytes = Vec::new();
        serde_json::to_writer(Limited(&mut bytes), self).map_err(|_| Refusal::Malformed)?;
        Ok(bytes)
    }
    pub fn decode(bytes: &[u8]) -> Result<Self, Refusal> {
        if bytes.len() > MANIFEST_LIMIT {
            return Err(Refusal::Malformed);
        }
        let manifest: Self = serde_json::from_slice(bytes).map_err(|_| Refusal::Malformed)?;
        manifest.validate()?;
        Ok(manifest)
    }
    pub fn digest(&self) -> Result<String, Refusal> {
        Ok(blake3::hash(&self.bytes()?).to_hex().to_string())
    }
}

struct Limited<'a>(&'a mut Vec<u8>);
impl Write for Limited<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MANIFEST_LIMIT - self.0.len() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.0.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Action {
    fn valid(&self) -> bool {
        let (src, dst) = match self {
            Self::CreateDirectory { destination, mode }
                if destination.replace.is_none() && mode.is_none_or(|m| m <= 0o777) =>
            {
                (None, Some(destination))
            }
            Self::CopyFile {
                source,
                destination,
            } if !source.identity.directory => (Some(source), Some(destination)),
            Self::Rename {
                source,
                destination,
            } if source.identity.volume == destination.parent.volume
                && (!source.identity.directory || destination.replace.is_none()) =>
            {
                (Some(source), Some(destination))
            }
            Self::RemoveFile { source } if !source.identity.directory => (Some(source), None),
            Self::RemoveEmptyDirectory { source } if source.identity.directory => {
                (Some(source), None)
            }
            Self::SetAttributes { source, attributes }
                if attributes != &Attributes::default()
                    && attributes.posix_mode.is_none_or(|m| m <= 0o777)
                    && (source.identity.directory || source.identity.links == 1) =>
            {
                (Some(source), None)
            }
            _ => return false,
        };
        src.is_none_or(|s| local_path(&s.path))
            && dst.is_none_or(|d| {
                local_path(&d.path)
                    && d.parent.directory
                    && d.replace
                        .as_ref()
                        .is_none_or(|r| !r.directory && r.links == 1 && r.volume == d.parent.volume)
            })
    }
}

/// Preserve the UTF-8 native projection used for a later review. The
/// provider may supply a Windows verbatim prefix for a local drive.
pub fn projected_path(projected: &std::path::Path) -> Option<String> {
    let text = projected.to_str()?;
    // LocalProvider projects ordinary drives with a verbatim prefix.
    // Keep the remaining bytes intact for strict local_path validation.
    // Never convert UNC or device namespaces to drive paths.
    #[cfg(windows)]
    if let Some(drive) = text.strip_prefix(r"\\?\") {
        if drive.as_bytes().get(1) == Some(&b':') {
            return Some(drive.to_owned());
        }
    }
    Some(text.to_owned())
}

fn classify(outcome: Outcome) -> Unavailable {
    match outcome {
        Outcome::LinkOnPath => Unavailable::LinkOnPath,
        Outcome::MultipleHardLinks => Unavailable::MultipleHardLinks,
        _ => Unavailable::EvidenceUnavailable,
    }
}

impl Source {
    pub fn review(port: &dyn ElevationPort, name: &str) -> Result<Self, Unavailable> {
        let path = std::path::Path::new(name);
        if !local_path(path) {
            return Err(Unavailable::NotLocal);
        }
        let identity = port
            .inspect(path)
            .map_err(classify)?
            .ok_or(Unavailable::EvidenceUnavailable)?;
        Ok(Self {
            path: path.to_owned(),
            identity,
        })
    }
}

impl Destination {
    pub fn review(
        port: &dyn ElevationPort,
        name: &str,
        overwrite: bool,
    ) -> Result<Self, Unavailable> {
        use Unavailable::*;
        let path = std::path::Path::new(name);
        if !local_path(path) {
            return Err(NotLocal);
        }
        let parent = port
            .inspect(path.parent().ok_or(NotLocal)?)
            .map_err(classify)?
            .filter(|m| m.directory)
            .ok_or(EvidenceUnavailable)?;
        let replace = port.inspect(path).map_err(classify)?;
        if let Some(m) = &replace {
            if !overwrite || m.directory {
                return Err(PartialEffectPossible);
            }
            if m.links != 1 {
                return Err(MultipleHardLinks);
            }
        }
        Ok(Self {
            path: path.to_owned(),
            parent,
            replace,
        })
    }
}

pub fn local_path(path: &std::path::Path) -> bool {
    let Some(s) = path.to_str() else { return false };
    if s.contains('\0') || !path.is_absolute() || path.file_name().is_none() {
        return false;
    }
    #[cfg(windows)]
    {
        let Some(rest) = s.get(3..) else { return false };
        if !s.as_bytes()[0].is_ascii_alphabetic() || &s.as_bytes()[1..3] != b":\\" {
            return false;
        }
        rest.split('\\').all(|c| {
            let stem = c
                .split('.')
                .next()
                .unwrap_or_default()
                .trim_end()
                .to_ascii_uppercase();
            !c.is_empty()
                && !c.ends_with(['.', ' '])
                && !c.contains(['/', ':', '?', '*', '"', '<', '>', '|'])
                && !c.chars().any(char::is_control)
                && !matches!(
                    stem.as_str(),
                    "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
                )
                && !["COM", "LPT"].iter().any(|prefix| {
                    stem.strip_prefix(prefix).is_some_and(|tail| {
                        tail.chars().count() == 1
                            && tail.starts_with([
                                '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', '¹', '²', '³',
                            ])
                    })
                })
        })
    }
    #[cfg(not(windows))]
    {
        s[1..]
            .split('/')
            .all(|part| !matches!(part, "" | "." | ".."))
    }
}

pub fn read_frame(reader: &mut impl Read, limit: usize) -> io::Result<Vec<u8>> {
    let mut prefix = [0; 4];
    reader.read_exact(&mut prefix)?;
    let len = u32::from_le_bytes(prefix) as usize;
    if !(1..=limit).contains(&len) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; len];
    reader.read_exact(&mut bytes)?;
    Ok(bytes)
}
pub fn write_frame(writer: &mut impl Write, bytes: &[u8], limit: usize) -> io::Result<()> {
    if !(1..=limit).contains(&bytes.len()) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let len = u32::try_from(bytes.len()).map_err(|_| io::ErrorKind::InvalidData)?;
    writer.write_all(&len.to_le_bytes())?;
    writer.write_all(bytes)?;
    writer.flush()
}

#[cfg(any(windows, target_os = "linux"))]
mod executor;
#[cfg(any(windows, target_os = "linux"))]
pub use executor::{execute, fingerprint};

#[cfg(any(windows, target_os = "linux"))]
mod session;
#[cfg(any(windows, target_os = "linux"))]
pub use session::{check_installation, helper_main, Admission, NativeElevation};

#[cfg(not(any(windows, target_os = "linux")))]
pub fn helper_main() -> std::process::ExitCode {
    std::process::ExitCode::FAILURE
}
#[cfg(not(any(windows, target_os = "linux")))]
#[derive(Default)]
pub struct NativeElevation {}
#[cfg(not(any(windows, target_os = "linux")))]
impl ElevationPort for NativeElevation {
    fn requester(&self) -> Result<String, Unavailable> {
        Err(Unavailable::PlatformUnsupported)
    }
    fn launch(&self, _: &Manifest, _: &mut dyn Channel) -> Consent {
        Consent::ConsentUnavailable {
            reason: "Use Finder to change protected files.".into(),
        }
    }
}
