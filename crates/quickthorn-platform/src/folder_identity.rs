//! Explicit, native-path folder identity work. No constructor performs I/O.
//!
//! [`FolderIdentityPort`] is consumed by favorite saves, successful favorite
//! arrivals and missing-favorite relocation/confirmation workers. Those callers
//! must authorize work off the workspace lock; browsing must never call this
//! port. A transient [`IdentityError`] preserves any previously stored identity.
//!
//! Raw keys are platform-local sidecar data, never frontend API observations.
//! Windows keys are 8/16 bytes; macOS keys are 16/8; Linux keys are 8/8.
//! macOS and Linux require the birth-time guard. Paths remain native [`Path`]s
//! and [`PathBuf`]s throughout, including paths that cannot be represented in UTF-8.
//!
//! This module supplies the portable contract and deterministic Fake. Native
//! adapters implement [`OsFolderIdentity`] separately; this type has no fallback
//! implementation that could claim native identity work succeeded.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

mod control;
mod fake;
#[cfg(all(target_os = "linux", target_env = "gnu"))]
mod linux;
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub use linux::capture_open_directory;
#[cfg(all(target_os = "linux", not(target_env = "gnu")))]
mod linux_unsupported;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::capture_open_directory;
#[cfg(any(target_os = "macos", test))]
mod macos_policy;
#[cfg(windows)]
mod windows;
pub use control::{IdentityCancelToken, IdentityGate};
pub use fake::{FakeFolderIdentity, FakeIdentityPlacement, FakeIdentityStep};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdentityPlatform {
    Windows,
    #[serde(rename = "macos")]
    MacOs,
    Linux,
}

impl IdentityPlatform {
    fn key_lengths(self) -> (usize, usize) {
        match self {
            Self::Windows => (8, 16),
            Self::MacOs => (16, 8),
            Self::Linux => (8, 8),
        }
    }
}

/// Creation time prevents accepting a reused inode or file ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IdentityBirthTime {
    seconds: i64,
    nanos: u32,
}

impl IdentityBirthTime {
    pub fn new(seconds: i64, nanos: u32) -> Result<Self, IdentityDataError> {
        if nanos >= 1_000_000_000 {
            return Err(IdentityDataError::ReuseGuard);
        }
        Ok(Self { seconds, nanos })
    }

    pub fn seconds(self) -> i64 {
        self.seconds
    }

    pub fn nanos(self) -> u32 {
        self.nanos
    }
}

/// Validated, bounded opaque keys. Getters never convert through display paths.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FolderIdentity {
    platform: IdentityPlatform,
    volume: Vec<u8>,
    object: Vec<u8>,
    birth_time: Option<IdentityBirthTime>,
}

impl FolderIdentity {
    pub fn new(
        platform: IdentityPlatform,
        volume: &[u8],
        object: &[u8],
        birth_time: Option<IdentityBirthTime>,
    ) -> Result<Self, IdentityDataError> {
        let (volume_len, object_len) = platform.key_lengths();
        if volume.len() != volume_len
            || (platform == IdentityPlatform::Linux && volume.iter().all(|byte| *byte == 0))
        {
            return Err(IdentityDataError::VolumeKey);
        }
        if object.len() != object_len {
            return Err(IdentityDataError::ObjectKey);
        }
        if (platform == IdentityPlatform::Windows) == birth_time.is_some() {
            return Err(IdentityDataError::ReuseGuard);
        }
        Ok(Self {
            platform,
            volume: volume.to_vec(),
            object: object.to_vec(),
            birth_time,
        })
    }

    pub fn platform(&self) -> IdentityPlatform {
        self.platform
    }

    pub fn volume(&self) -> &[u8] {
        &self.volume
    }

    pub fn object(&self) -> &[u8] {
        &self.object
    }

    /// Return the volume and object keys in their serialized spelling.
    pub fn hex_keys(&self) -> (String, String) {
        (encode_hex(&self.volume), encode_hex(&self.object))
    }

    pub fn birth_time(&self) -> Option<IdentityBirthTime> {
        self.birth_time
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum IdentityDataError {
    #[error("invalid folder identity volume key")]
    VolumeKey,
    #[error("invalid folder identity object key")]
    ObjectKey,
    #[error("invalid folder identity birth-time guard")]
    ReuseGuard,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct IdentityWire {
    platform: IdentityPlatform,
    volume: String,
    object: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    guard_seconds: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    guard_nanos: Option<u32>,
}

impl Serialize for FolderIdentity {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let (volume, object) = self.hex_keys();
        IdentityWire {
            platform: self.platform,
            volume,
            object,
            guard_seconds: self.birth_time.map(IdentityBirthTime::seconds),
            guard_nanos: self.birth_time.map(IdentityBirthTime::nanos),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for FolderIdentity {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = IdentityWire::deserialize(deserializer)?;
        let (volume_len, object_len) = wire.platform.key_lengths();
        let volume = decode_hex(&wire.volume, volume_len)
            .ok_or_else(|| serde::de::Error::custom(IdentityDataError::VolumeKey))?;
        let object = decode_hex(&wire.object, object_len)
            .ok_or_else(|| serde::de::Error::custom(IdentityDataError::ObjectKey))?;
        let birth_time = match (wire.guard_seconds, wire.guard_nanos) {
            (None, None) => None,
            (Some(seconds), Some(nanos)) => {
                Some(IdentityBirthTime::new(seconds, nanos).map_err(serde::de::Error::custom)?)
            }
            _ => return Err(serde::de::Error::custom(IdentityDataError::ReuseGuard)),
        };
        Self::new(wire.platform, &volume, &object, birth_time).map_err(serde::de::Error::custom)
    }
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8] = b"0123456789abcdef";
    bytes
        .iter()
        .flat_map(|byte| {
            [
                HEX[(byte >> 4) as usize] as char,
                HEX[(byte & 15) as usize] as char,
            ]
        })
        .collect()
}

fn decode_hex(hex: &str, length: usize) -> Option<Vec<u8>> {
    if hex.len() != length * 2 {
        return None;
    }
    fn digit(byte: u8) -> Option<u8> {
        match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            _ => None,
        }
    }
    hex.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| Some(digit(pair[0])? * 16 + digit(pair[1])?))
        .collect()
}

/// Durable support decisions; transient I/O/access failures use [`IdentityError`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdentityUnsupported {
    FileSystem,
    NetworkVolume,
    NoVolumeKey,
    NoReuseGuard,
    NotAFolder,
    AccessDenied,
    NonLocalRoute,
    ForeignPlatform,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdentityCapture {
    Captured(FolderIdentity),
    Unsupported(IdentityUnsupported),
}

/// Errors are not durable evidence that identity is unsupported or invalid.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum IdentityError {
    #[error("folder identity I/O failed ({0:?})")]
    Io(std::io::ErrorKind),
    #[error("folder identity capture was cancelled")]
    Cancelled,
    #[error("folder identity Fake has no matching fixture or script")]
    Unscripted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdentityResolution {
    /// Freshly reopened by native path and matched against the complete identity.
    Found {
        path: PathBuf,
    },
    NotFound {
        limited_coverage: bool,
    },
    InTrash,
    Ambiguous,
    VolumeMismatch,
    VolumeUnavailable,
    Unsupported(IdentityUnsupported),
    VerificationFailed,
    TimedOut,
    Cancelled,
}

/// Physical lookup bounds; callers can shorten but never extend the deadline.
/// Linux adapters also apply all three traversal limits without following links
/// or crossing mounts. Windows/macOS adapters use identity lookup, not traversal.
#[derive(Debug, Clone)]
pub struct IdentityBudget {
    deadline: Instant,
    timeout: Duration,
}

impl IdentityBudget {
    pub fn for_platform(platform: IdentityPlatform) -> Self {
        Self::with_timeout(platform, Duration::from_secs(2))
    }

    pub fn with_timeout(platform: IdentityPlatform, timeout: Duration) -> Self {
        let maximum = match platform {
            IdentityPlatform::Linux => Duration::from_millis(500),
            IdentityPlatform::Windows | IdentityPlatform::MacOs => Duration::from_secs(2),
        };
        let timeout = timeout.min(maximum);
        Self {
            deadline: Instant::now() + timeout,
            timeout,
        }
    }

    pub fn deadline(&self) -> Instant {
        self.deadline
    }

    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    pub fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    pub fn is_expired(&self) -> bool {
        Instant::now() >= self.deadline
    }

    pub fn max_missing_ancestors(&self) -> usize {
        3
    }

    pub fn max_depth(&self) -> usize {
        3
    }

    pub fn max_entries(&self) -> usize {
        10_000
    }
}

/// Explicit work only. A resolve starts at the recorded spelling, checks its
/// volume and platform, never searches another root, excludes trash/staging,
/// rejects ambiguity, and freshly verifies any candidate by its native path.
/// The workspace worker owns busy/late-result fencing even if an OS call blocks.
pub trait FolderIdentityPort: Send + Sync {
    fn capture(
        &self,
        path: &Path,
        cancel: &IdentityCancelToken,
    ) -> Result<IdentityCapture, IdentityError>;

    fn resolve(
        &self,
        recorded_path: &Path,
        identity: &FolderIdentity,
        budget: &IdentityBudget,
        cancel: &IdentityCancelToken,
    ) -> Result<IdentityResolution, IdentityError>;
}

/// Lazy native adapter type. Construction performs no OS calls.
#[derive(Debug, Clone, Copy, Default)]
pub struct OsFolderIdentity;
