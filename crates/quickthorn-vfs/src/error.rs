//! Typed VFS errors — fallible paths never panic.

use thiserror::Error;

use crate::{ArchiveEncryptionMethod, ArchivePasswordScope, VPath};

/// Errors from [`crate::VfsProvider`] operations.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum VfsError {
    #[error("Creating a symbolic link at {path} requires Developer Mode or the Create symbolic links privilege. Try a hard link for files or a junction for folders.")]
    PrivilegeRequired { path: String },
    #[error("Cannot undo {path}: the link changed or is the last name for the file.")]
    StaleLink { path: String },
    #[error("The copy does not match the original, so Quickthorn did not keep it: {path}")]
    VerifyMismatch { path: String },

    #[error("Quickthorn could not read the copy back to check it: {path}: {message}")]
    VerifyUnreadable { path: String, message: String },

    /// A conditional replacement found that the original file changed or went away.
    #[error("The original changed or was removed in the meantime: {path}")]
    SourceChanged { path: String },

    /// Reading encrypted headers or members requires a password.
    #[error("Password required for {archive} ({method}, {scope})")]
    ArchivePasswordRequired {
        archive: VPath,
        scope: ArchivePasswordScope,
        method: ArchiveEncryptionMethod,
    },

    /// The supplied password failed verification.
    #[error("Password rejected for {archive}")]
    ArchivePasswordRejected {
        archive: VPath,
        method: ArchiveEncryptionMethod,
    },

    /// Quickthorn cannot use this archive encryption method.
    #[error("Unsupported archive encryption: {method}")]
    ArchiveEncryptionUnsupported { method: &'static str },

    /// An archive exceeded its bounded member count or allocation budget.
    #[error("archive index exceeds its {limit} limit ({max})")]
    ArchiveIndexLimit { limit: &'static str, max: usize },

    /// A remote or nested image is too large to buffer for random access.
    #[error("ISO image is {size} bytes (non-local limit: {cap} bytes). Copy the image to a local folder first.")]
    ArchiveNeedsLocalFile { size: u64, cap: u64 },

    /// The provider does not support this operation.
    ///
    /// Callers MUST treat this as a typed capability miss — never a panic.
    #[error("This location does not support this operation ({op})")]
    Unsupported {
        /// Operation name (`"read"`, `"watch"`, …).
        op: &'static str,
    },

    /// The path does not exist in this provider.
    #[error("File or folder not found: {path}")]
    NotFound {
        /// Display form of the missing path.
        path: String,
    },

    /// The OS or protocol explicitly denied access to this path.
    #[error("Access denied: {path}")]
    AccessDenied {
        /// Display form of the path whose access was denied.
        path: String,
    },

    #[error("TLS connection failed for {host}:{port}")]
    Tls { host: String, port: u16 },

    /// The server explicitly rejected supplied authentication credentials.
    /// Transport/protocol failures during authentication remain generic errors.
    #[error("Remote authentication rejected for {host}:{port}")]
    AuthenticationFailed {
        /// Server name, without credentials.
        host: String,
        /// Server port.
        port: u16,
    },

    /// The path already exists and the operation refuses to disturb it.
    ///
    /// Returned by [`crate::VfsProvider::mkdir`] onto any existing path, and
    /// by [`crate::VfsProvider::rename`] whose destination exists and whose
    /// [`crate::RenameOptions::overwrite`] is not set (or is set but the
    /// destination is a directory — those are never implicitly replaced).
    ///
    /// Mirrors [`std::io::ErrorKind::AlreadyExists`] so a real-filesystem
    /// provider maps the OS error mechanically instead of by message text.
    #[error("This name already exists: {path}")]
    AlreadyExists {
        /// Display form of the existing path.
        path: String,
    },

    /// A non-recursive [`crate::VfsProvider::delete`] targeted a directory
    /// that still has entries. Nothing was removed.
    ///
    /// Distinct from [`Self::Other`] because callers genuinely branch on it:
    /// the operation engine's answer is "retry recursively, or ask the user",
    /// which it cannot decide by matching error text. Mirrors
    /// [`std::io::ErrorKind::DirectoryNotEmpty`].
    #[error("The folder is not empty: {path}")]
    DirectoryNotEmpty {
        /// Display form of the populated directory.
        path: String,
    },

    /// A path component that had to be a directory is not one — e.g.
    /// `mkdir /notes.txt/sub`, or listing a file.
    ///
    /// Mirrors [`std::io::ErrorKind::NotADirectory`] (`ENOTDIR`).
    #[error("This is not a folder: {path}")]
    NotADirectory {
        /// Display form of the offending path.
        path: String,
    },

    /// A path that had to be a file is a directory — e.g. reading or writing
    /// a directory.
    ///
    /// Mirrors [`std::io::ErrorKind::IsADirectory`] (`EISDIR`). Kept separate
    /// from [`Self::NotADirectory`] for the same reason `std` keeps them
    /// separate: "you named a file where a directory belongs" and "you named
    /// a directory where a file belongs" call for opposite remedies.
    #[error("This is a folder, not a file: {path}")]
    IsADirectory {
        /// Display form of the offending path.
        path: String,
    },

    /// A strict read refuses a symbolic link or link-type reparse point.
    #[error("Quickthorn does not follow this link: {path}")]
    LinkRefused {
        /// Logical display path of the refused node.
        path: String,
    },

    /// An archive member path cannot be contained in the extraction root.
    #[error("archive path traversal refused: {path}")]
    PathTraversal { path: String },

    /// A strict read refuses a FIFO, socket, device or other non-regular node.
    #[error("This is not an ordinary file: {path}")]
    NotRegularFile {
        /// Logical display path of the refused node.
        path: String,
    },

    /// A rename or fast-copy cannot cross the boundary between the two paths.
    ///
    /// Distinct from [`Self::Io`] because it is **not** a hard failure for the
    /// operation that produced it:
    ///
    /// - For [`crate::VfsProvider::rename`]: the operation engine answers by
    ///   falling back to copy-then-delete rather than reporting anything.
    /// - For [`crate::VfsProvider::fast_copy`]: the engine answers with a
    ///   silent single fallback to the generic streaming path for that item
    ///   (see [`Self::is_fast_copy_fallback`]).
    ///
    /// Folded into `Io` it would be indistinguishable from a permission
    /// denial, and the engine would either retry every refused rename/copy as
    /// a fallback or none of them.
    ///
    /// Mirrors [`std::io::ErrorKind::CrossesDevices`] (`EXDEV`). A provider
    /// with no notion of devices never produces it.
    #[error("These are on different drives: {from} -> {to}")]
    CrossDevice {
        /// Display form of the source.
        from: String,
        /// Display form of the destination.
        to: String,
    },

    /// The fast-copy path cannot complete this attempt; fall back to streaming.
    ///
    /// Not an item failure. Covers runtime "please fall back" cases that are
    /// neither a capability miss ([`Self::Unsupported`]) nor EXDEV
    /// ([`Self::CrossDevice`]) — e.g. the platform mechanism refused for a
    /// reason the provider chooses not to surface as a hard error. See
    /// [`Self::is_fast_copy_fallback`].
    #[error("fast copy fell back: {message}")]
    FastCopyFallback {
        /// Human-readable reason suitable for debug / path-taken notes.
        message: String,
    },

    /// The arguments cannot be honoured whatever the medium contains — e.g.
    /// renaming a directory into its own descendant, or deleting the
    /// provider root.
    ///
    /// Mirrors [`std::io::ErrorKind::InvalidInput`] (`EINVAL`, which is
    /// exactly what `rename(2)` returns for the descendant case). Unlike
    /// [`Self::Other`] this is a *specified* outcome of a documented
    /// contract, so a caller may match on it.
    #[error("Not possible: {message}")]
    InvalidInput {
        /// Human-readable description naming the paths involved.
        message: String,
    },

    /// SSH host key is unknown (not present in `known_hosts`).
    ///
    /// Raised by [`crate::SftpProvider::connect`] when
    /// `insecure_accept_any_host_key` is false, `accept_new_host_key` is
    /// false, and the server key is not present in the OpenSSH-format
    /// known_hosts file. Use `accept_new_host_key` to record it (TOFU).
    #[error("SSH host key not trusted for {host}:{port} ({algorithm} fingerprint {fingerprint})")]
    HostKeyUntrusted {
        /// Hostname or IP that presented the key.
        host: String,
        /// TCP port of the SSH connection.
        port: u16,
        /// SSH public-key algorithm of the presented key (`ssh-ed25519`, …), as
        /// OpenSSH names it in the known_hosts key-type column.
        algorithm: String,
        /// SHA256 fingerprint of the presented key (for prompts / CLI).
        fingerprint: String,
    },

    /// SSH host key changed relative to the recorded `known_hosts` entry.
    ///
    /// Raised when the server presents a different key for the same host:port.
    /// `accept_new_host_key` MUST NOT overwrite a changed key.
    #[error("SSH host key mismatch for {host}:{port} ({algorithm} fingerprint {fingerprint})")]
    HostKeyMismatch {
        /// Hostname or IP that presented the key.
        host: String,
        /// TCP port of the SSH connection.
        port: u16,
        /// SSH public-key algorithm of the presented (new) key.
        algorithm: String,
        /// SHA256 fingerprint of the presented (new) key.
        fingerprint: String,
    },

    /// An entry exists in the tree or index, but its object payload is absent
    /// locally (for example in a partial Git clone) and Quickthorn refuses to fetch it.
    #[error("Not available on this computer: {path} ({reason})")]
    Unavailable {
        /// Display form of the unavailable path.
        path: String,
        /// Human-readable reason the object cannot be read locally.
        reason: String,
    },

    /// Other provider-level failure with actionable context.
    #[error("{message}")]
    Other {
        /// Human-readable failure description.
        message: String,
    },

    /// Underlying I/O failure that doesn't map to a more specific variant
    /// (e.g. an unclassified device failure). [`std::io::Error`] isn't
    /// `PartialEq`/`Eq`/`Clone`, so the message is captured as a string.
    #[error("{message}")]
    Io {
        /// Human-readable I/O failure description (includes the failing
        /// path when known).
        message: String,
    },

    /// [`crate::MountTable::resolve`] found no mount covering the path.
    #[error("Quickthorn cannot open this location: {path}")]
    NoMount {
        /// Display form of the unresolvable path.
        path: String,
    },
}

impl VfsError {
    /// True when a [`crate::VfsProvider::fast_copy`] error means "use the
    /// generic streaming path for this item", not "the item failed".
    ///
    /// Silent-fallback set:
    /// - [`Self::Unsupported`] with `op == "fast_copy"`
    /// - [`Self::CrossDevice`] (EXDEV)
    /// - [`Self::FastCopyFallback`] (other runtime fallback)
    ///
    /// Every other variant remains a hard item failure.
    pub fn is_fast_copy_fallback(&self) -> bool {
        match self {
            Self::Unsupported { op } => *op == "fast_copy",
            Self::CrossDevice { .. } | Self::FastCopyFallback { .. } => true,
            _ => false,
        }
    }

    /// The typed signal for a no-replace publication the medium cannot
    /// perform: [`Self::Unsupported`] with `op == "no_replace_publish"`.
    ///
    /// A write or fast copy that requested
    /// [`no_replace`](crate::WriteOptions::no_replace) on such a medium
    /// publishes nothing, removes its staged artefact, and returns this. The
    /// caller must not answer by looking at the destination and publishing
    /// with the replacing default: whatever arrives in between would be lost.
    pub fn no_replace_unsupported() -> Self {
        Self::Unsupported {
            op: NO_REPLACE_PUBLISH_OP,
        }
    }

    /// True for [`Self::no_replace_unsupported`], and for nothing else.
    pub fn is_no_replace_unsupported(&self) -> bool {
        matches!(self, Self::Unsupported { op } if *op == NO_REPLACE_PUBLISH_OP)
    }
}

/// The [`VfsError::Unsupported`] operation name of
/// [`VfsError::no_replace_unsupported`].
const NO_REPLACE_PUBLISH_OP: &str = "no_replace_publish";

/// Result alias for VFS fallible paths.
pub type Result<T> = std::result::Result<T, VfsError>;
