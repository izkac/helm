//! Typed evidence is compact; causes are classified only after favorite
//! provenance, generation, target and cancellation gates. No error text parsing.
use crate::{ConnectionAttemptFailure, CoreError};
use quickthorn_api::FavoriteFailureCause as Cause;
use quickthorn_vfs::VfsError;
#[cfg(test)]
std::thread_local! { static CLASSIFICATIONS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) }; }
#[cfg(test)]
pub(crate) fn classifications_for_test() -> u64 {
    CLASSIFICATIONS.with(std::cell::Cell::get)
}

/// Retains only typed source discriminants, never a path, message or CoreError.
/// Unclassified errors and cancellation remain distinct from successful listing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FavoriteFailureEvidence {
    NotFound,
    NotADirectory,
    AccessDenied,
    NoMount,
    Unsupported,
    AuthenticationFailed,
    HostKeyRejected,
    Io,
    ConnectionMissing,
    Deadline,
    Unclassified,
    Cancelled,
}
impl FavoriteFailureEvidence {
    pub(crate) fn from_vfs(error: &VfsError) -> Self {
        match error {
            VfsError::NotFound { .. } => Self::NotFound,
            VfsError::NotADirectory { .. } => Self::NotADirectory,
            VfsError::PrivilegeRequired { .. } | VfsError::AccessDenied { .. } => {
                Self::AccessDenied
            }
            VfsError::StaleLink { .. } => Self::Unclassified,
            VfsError::NoMount { .. } => Self::NoMount,
            VfsError::Unsupported { .. } | VfsError::LinkRefused { .. } => Self::Unsupported,
            VfsError::AuthenticationFailed { .. } => Self::AuthenticationFailed,
            VfsError::HostKeyUntrusted { .. } | VfsError::HostKeyMismatch { .. } => {
                Self::HostKeyRejected
            }
            VfsError::Tls { .. }
            | VfsError::Io { .. }
            | VfsError::Other { .. }
            | VfsError::IsADirectory { .. }
            | VfsError::NotRegularFile { .. }
            | VfsError::CrossDevice { .. } => Self::Io,
            VfsError::AlreadyExists { .. }
            | VfsError::DirectoryNotEmpty { .. }
            | VfsError::InvalidInput { .. }
            | VfsError::PathTraversal { .. }
            | VfsError::FastCopyFallback { .. }
            | VfsError::SourceChanged { .. }
            | VfsError::VerifyMismatch { .. }
            | VfsError::ArchivePasswordRequired { .. }
            | VfsError::ArchivePasswordRejected { .. }
            | VfsError::ArchiveEncryptionUnsupported { .. }
            | VfsError::ArchiveIndexLimit { .. }
            | VfsError::ArchiveNeedsLocalFile { .. }
            | VfsError::VerifyUnreadable { .. }
            | VfsError::Unavailable { .. } => Self::Unclassified,
        }
    }
    pub(crate) fn from_core(error: &CoreError) -> Self {
        match error {
            CoreError::Vfs(error) => Self::from_vfs(error),
            CoreError::ConnectionsIdNotFound(_) | CoreError::ConnectionsNotFound(_) => {
                Self::ConnectionMissing
            }
            CoreError::DynamicTarget { error }
                if matches!(
                    error.as_ref(),
                    quickthorn_api::DynamicTargetError::MissingFolder { .. }
                ) =>
            {
                Self::NotFound
            }
            _ => Self::Unclassified,
        }
    }
    pub(crate) fn from_connection(error: &ConnectionAttemptFailure) -> Self {
        match error {
            ConnectionAttemptFailure::ProviderTyped(error) => Self::from_vfs(error),
            ConnectionAttemptFailure::Provider(_) | ConnectionAttemptFailure::OsMount(_) => {
                Self::Io
            }
            ConnectionAttemptFailure::OsMountMissing { .. } => Self::NoMount,
            ConnectionAttemptFailure::Deadline => Self::Deadline,
            ConnectionAttemptFailure::Cancelled => Self::Cancelled,
            ConnectionAttemptFailure::CredentialsRequired { .. }
            | ConnectionAttemptFailure::NotConnected
            | ConnectionAttemptFailure::AmbiguousMount { .. } => Self::Unclassified,
        }
    }
}
pub(crate) fn favorite_failure_evidence_cause(evidence: FavoriteFailureEvidence) -> Option<Cause> {
    #[cfg(test)]
    CLASSIFICATIONS.with(|count| count.set(count.get() + 1));
    match evidence {
        FavoriteFailureEvidence::NotFound => Some(Cause::NotFound),
        FavoriteFailureEvidence::NotADirectory => Some(Cause::NotAFolder),
        FavoriteFailureEvidence::AccessDenied => Some(Cause::AccessDenied),
        FavoriteFailureEvidence::NoMount => Some(Cause::VolumeUnavailable),
        FavoriteFailureEvidence::Unsupported => Some(Cause::UnsupportedTarget),
        FavoriteFailureEvidence::AuthenticationFailed => Some(Cause::AuthenticationFailed),
        FavoriteFailureEvidence::HostKeyRejected => Some(Cause::HostKeyRejected),
        FavoriteFailureEvidence::Io => Some(Cause::IoError),
        FavoriteFailureEvidence::ConnectionMissing => Some(Cause::ConnectionMissing),
        FavoriteFailureEvidence::Deadline => Some(Cause::Unreachable),
        FavoriteFailureEvidence::Unclassified | FavoriteFailureEvidence::Cancelled => None,
    }
}
/// Classify terminal VFS evidence after the favorite activation's gates.
pub fn favorite_vfs_failure_cause(error: &VfsError) -> Option<Cause> {
    favorite_failure_evidence_cause(FavoriteFailureEvidence::from_vfs(error))
}
/// Classify terminal connection evidence, excluding prompts and cancellation.
pub fn favorite_connection_failure_cause(error: &ConnectionAttemptFailure) -> Option<Cause> {
    favorite_failure_evidence_cause(FavoriteFailureEvidence::from_connection(error))
}
/// Classify preflight evidence before API flattening.
pub fn favorite_core_failure_cause(error: &CoreError) -> Option<Cause> {
    favorite_failure_evidence_cause(FavoriteFailureEvidence::from_core(error))
}
