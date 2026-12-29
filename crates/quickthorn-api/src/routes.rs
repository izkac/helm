//! Shared restorable pane routes. These carry intent, never live handles or credentials.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Which retained catalogue group the pane shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NetworkRouteView {
    /// Saved endpoints and current mounts.
    SavedConnected,
    /// Advisory discovery observations.
    Nearby,
}

/// Authoritative remote identity captured from a provider or OS mount.
/// Never construct this from a friendly label or a guessed legacy path.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "protocol", rename_all = "snake_case", deny_unknown_fields)]
pub enum RemoteRouteIdentity {
    Transfer {
        transport: crate::TransferProtocol,
        host: String,
        port: u16,
        username: String,
        root: String,
        relative_path: String,
    },
    /// Exact SMB endpoint and path within the share.
    Smb {
        host: String,
        share: String,
        relative_path: String,
    },
    /// Exact SFTP connection and path within its registered root.
    Sftp {
        host: String,
        port: u16,
        username: String,
        root: String,
        relative_path: String,
    },
}

/// Why a [`PaneRoute::Unavailable`] destination cannot currently be listed.
///
/// remote-recovery spec, "Recovery actions follow the actual cause and
/// provider": distinguishes deliberate disconnect, missing credentials,
/// rejected trust, unreachable host, missing folder and access denied —
/// each drives a different recovery action, never a blind retry-everything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UnavailableCause {
    /// The user explicitly disconnected the location this route belongs to.
    /// Stays unavailable until an explicit connect (task 2.5).
    DeliberateDisconnect,
    /// No credential is available to authenticate with the endpoint.
    MissingCredentials,
    /// The server's presented host key was rejected (not merely unknown).
    RejectedTrust,
    /// The endpoint could not be reached (connect/transport failure).
    UnreachableHost,
    /// The retained relative directory no longer exists on the endpoint.
    MissingFolder,
    /// The endpoint reached the server but refused access to the folder.
    AccessDenied,
    /// A saved remote path is known to be remote (reserved namespace or a
    /// prior typed identity) but no registered Location can resolve which
    /// endpoint it names — never guessed; requires an explicit location
    /// choice (workspace-session spec, "A legacy SFTP path whose endpoint
    /// cannot be recovered").
    UnresolvedEndpoint,
    /// A transport/provider failure that does not fit a more specific cause.
    TransportOther,
}

/// The destination and view intent of a pane tab or history entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PaneRoute {
    /// Filesystem listing, optionally tied to authoritative remote identity.
    File {
        path: crate::VPathRepr,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remote: Option<RemoteRouteIdentity>,
    },
    /// Network catalogue; cursor is a stable catalogue row key.
    Network {
        view: NetworkRouteView,
        #[serde(default)]
        filter: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cursor: Option<String>,
    },
    /// SMB server; host uses canonical endpoint spelling.
    Server {
        host: String,
        #[serde(default)]
        filter: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cursor: Option<String>,
    },
    /// A known remote destination that cannot currently be listed.
    ///
    /// remote-recovery spec, "Unavailable remote routes preserve destination
    /// intent": retains the destination path and — when it is known — the
    /// authoritative endpoint identity, instead of falling back to a local
    /// root. `remote` is `None` only for the "known remote, unresolved
    /// endpoint" case (a legacy saved path with no recoverable identity;
    /// task 2.2/2.3): core never guesses a server or share to fill it in.
    ///
    /// `has_cached_context` is a bounded flag, never the cached rows
    /// themselves — snapshots omit cached file contents (frontend-api
    /// delta). `true` means core still holds a bounded last-loaded window
    /// in memory (a live pane that lost its provider); `false` means a cold
    /// restart or a route that never had one — core never manufactures rows
    /// to make this `true`.
    Unavailable {
        /// Display locator only. For a remote side whose share is not yet
        /// mounted this is a core stand-in (for SMB, a `/remote/smb/...` path),
        /// never navigated and never a real mount path: recovery resolves the
        /// endpoint and relative path from the live mount (`remote` and the
        /// saved relative path), so retry ignores this value.
        path: crate::VPathRepr,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remote: Option<RemoteRouteIdentity>,
        cause: UnavailableCause,
        #[serde(default)]
        has_cached_context: bool,
    },
    /// Current user's OS trash inventory view; session-scoped (never persisted
    /// to `session.toml`). `cursor` is an opaque platform-minted `TrashItemKey`.
    Trash {
        #[serde(default)]
        filter: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cursor: Option<String>,
    },
    /// Read-only Git revision tree pinned to a resolved commit OID.
    ///
    /// Persisted in `session.toml` v2 with the fixed `commit_oid`, so session
    /// restore reopens the exact commit even if `requested_ref` moved later.
    GitRevision {
        /// Logical mount path in the workspace (e.g. `/git-revision/<slot>/sub`).
        path: crate::VPathRepr,
        /// Canonical OS path of the Git worktree root.
        repo_root: String,
        /// Full resolved commit object ID (40 or 64 lowercase hex chars).
        commit_oid: String,
        /// Short commit ID for display headers.
        short_oid: String,
        /// User-requested branch, tag, or commit label shown in the header.
        requested_ref: String,
        /// Forward-slash relative folder inside the commit tree (`""` for root).
        #[serde(default)]
        relative_path: String,
    },
}

impl PaneRoute {
    /// A file route without guessed remote identity.
    pub fn file(path: impl Into<crate::VPathRepr>) -> Self {
        Self::File {
            path: path.into(),
            remote: None,
        }
    }

    /// File, Git revision, or unavailable-remote destination path, absent for catalogue routes.
    pub fn file_path(&self) -> Option<&str> {
        match self {
            Self::File { path, .. }
            | Self::Unavailable { path, .. }
            | Self::GitRevision { path, .. } => Some(path.as_str()),
            _ => None,
        }
    }
}
