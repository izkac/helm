//! One bounded, observable connection-attempt lifecycle
//! (`connections.attempt.begin` / `.cancel` / `.open`).
//!
//! # What core owns
//! The caller names the attempt (`attempt: u64`, the same idiom
//! `locations.browse_shares request_id` uses); core owns everything else: the
//! typed [`ConnectionAttemptStage`] a pending attempt is in, its monotonically
//! increasing generation, its deadline, the navigation intent captured at
//! begin, and a terminal [`TerminalConnectionAttempt`]. Stages are a Rust
//! enum, never text parsed out of a log line, so a frontend renders "verifying
//! host" or "waiting for OS" without interpreting a message or inventing a
//! percentage.
//!
//! # Off the workspace lock
//! Provider/OS work runs on a named worker that holds **no** workspace
//! reference — the arrangement [`super::network_shares`] and
//! [`super::open_system`] already use for share browses and mount waits. The
//! worker reports stage advances and its final result over one mpsc channel;
//! the workspace applies them under its own lock in
//! [`Workspace::take_attempt_completions`] (or waits for them in
//! [`Workspace::settle_pending_attempts`]). A local pane command therefore
//! stays usable while a remote is held: no dispatch path waits on the worker.
//! The command `connections.attempt.begin` returns as soon as the attempt is
//! admitted, for **every** kind, and the host observes the result through
//! [`Workspace::take_attempt_completions`] / [`Workspace::settle_pending_attempts`].
//! Only the **legacy synchronous routes** (`locations.connect`,
//! `locations.open_smb_assist`, `connections.connect` on a saved record,
//! auto-reconnect) await their own attempt's bounded completion, and they do
//! it outside the workspace lock, inside the attempt's own budget.
//!
//! # Bounds
//! At most [`MAX_PENDING_ATTEMPTS`] attempts are in flight at once and
//! [`MAX_RETAINED_ATTEMPTS`] terminal results are retained. Pending work is
//! **never** evicted: a 33rd admission is a typed [`ConnectionAttemptError::Busy`].
//! Terminal windows default to [`DEFAULT_ATTEMPT_WINDOW`] and are refused above
//! [`MAX_ATTEMPT_WINDOW`] before any allocation.
//!
//! # Waiting
//! [`Workspace::begin_connection_attempt`] (the `connections.attempt.begin`
//! command) returns once the attempt is admitted and its worker is running,
//! for every kind: no caller waits for provider or OS work merely to be
//! admitted. The legacy synchronous routes wait afterwards, within the
//! attempt's own bound ([`ConnectionAttemptKind::budget`] —
//! [`quickthorn_platform::opener::SMB_INTERACTIVE_MOUNT_WAIT`] for the interactive
//! SMB handoff, one bounded SFTP connect otherwise), never a shorter global
//! ceiling: a slow-but-successful sign-in must not be reported as "no
//! outcome" while the OS dialog is still open.

#[cfg(any(test, debug_assertions))]
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use quickthorn_platform::credentials::{
    sftp_account, sftp_key_account, CredentialStore, SFTP_SERVICE,
};
use quickthorn_platform::opener::{OpenerError, SystemOpener, SMB_INTERACTIVE_MOUNT_WAIT};
use quickthorn_platform::smb_mount::plan_smb_mount;
use quickthorn_vfs::{SftpConnectOptions, SftpProvider, VPath, VfsProvider};

use super::open_system::{smb_share_did_not_appear, OpenIntent};
use super::Workspace;
use crate::command::PaneSide;
use crate::connections::{ConnectionKind, SavedAuth, SavedConnection};
use crate::error::{CoreError, Result};
use crate::locations::Location;

/// Attempts admitted and still in flight at once, workspace-wide.
pub const MAX_PENDING_ATTEMPTS: usize = 32;
/// Subscribers one attempt may serve. The 33rd is a typed refusal.
pub const MAX_ATTEMPT_SUBSCRIBERS: usize = 32;
/// Terminal outcomes retained for reporting. Pending attempts are never
/// evicted to make room.
pub const MAX_RETAINED_ATTEMPTS: usize = 128;
/// Terminal results one query returns when the caller does not ask for a size.
pub const DEFAULT_ATTEMPT_WINDOW: usize = 64;
/// Largest terminal window one query may request.
pub const MAX_ATTEMPT_WINDOW: usize = 128;
/// Ceiling on any single *caller-chosen* [`Workspace::settle_pending_attempts`]
/// window. It is a convenience for a caller that does not want to name its own
/// bound; it is **not** a cap on an attempt. An attempt that declares a larger
/// budget (the five-minute interactive SMB handoff, one bounded SFTP connect)
/// is awaited for its own [`ConnectionAttemptKind::budget`].
pub const MAX_ATTEMPT_SETTLE: Duration = Duration::from_secs(30);
/// First id in the namespace core mints for its own legacy routes.
///
/// A caller-named wire id and a core-minted routed id must never alias: the
/// retained terminal record is keyed by attempt id, so a collision could
/// replace (or be mistaken for) another attempt. Wire ids live below this
/// base and are refused at or above it; routed ids start here and are never
/// handed out by [`Workspace::begin_connection_attempt`].
pub const ROUTED_ATTEMPT_BASE: u64 = 1 << 40;

/// Bounds and admission refusals for the attempt registry.
///
/// Local to this module on purpose: `quickthorn-api`'s wire kinds are group 4's
/// scope, and the command handlers map every variant onto a pre-existing
/// [`CoreError`] form, so nothing here widens the frozen wire surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionAttemptError {
    /// Every one of the [`MAX_PENDING_ATTEMPTS`] slots is taken by a pending
    /// attempt. Never resolved by evicting in-flight work.
    Busy {
        /// The cap that was reached.
        limit: usize,
    },
    /// One attempt already carries [`MAX_ATTEMPT_SUBSCRIBERS`] subscribers.
    SubscriberLimit {
        /// The attempt that is full.
        attempt: u64,
        /// The cap that was reached.
        limit: usize,
    },
    /// A different, incompatible mutation of an endpoint already in flight.
    /// Never resolved by running both mutations at once.
    EndpointBusy {
        /// The endpoint identity that is already being mutated.
        endpoint: String,
    },
    /// A query asked for more rows than [`MAX_ATTEMPT_WINDOW`].
    WindowTooLarge {
        /// What the caller asked for.
        requested: usize,
        /// The largest accepted request.
        max: usize,
    },
    /// An addressed attempt id is neither pending nor retained.
    NotFound {
        /// The unknown attempt id.
        attempt: u64,
    },
    /// The operating system refused the worker thread.
    WorkerSpawn(String),
}

impl std::fmt::Display for ConnectionAttemptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy { limit } => write!(
                f,
                "at most {limit} connection attempts can be pending at once; wait for one to finish"
            ),
            Self::SubscriberLimit { attempt, limit } => write!(
                f,
                "connection attempt {attempt} already serves {limit} subscribers"
            ),
            Self::WindowTooLarge { requested, max } => write!(
                f,
                "connection-attempt window {requested} exceeds the maximum of {max}"
            ),
            Self::EndpointBusy { endpoint } => write!(
                f,
                "endpoint {endpoint} already has a connection attempt in flight; wait for it to finish"
            ),
            Self::NotFound { attempt } => {
                write!(f, "no connection attempt is recorded under id {attempt}")
            }
            Self::WorkerSpawn(reason) => {
                write!(f, "could not start the connection worker: {reason}")
            }
        }
    }
}

/// How the attempt is classified on the wire (`"sftp"` / `"smb"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConnectionAttemptKind {
    Transfer(quickthorn_api::TransferProtocol),
    /// SSH/SFTP endpoint, authenticated by Quickthorn with an explicit or stored
    /// password.
    Sftp,
    /// SMB endpoint, authenticated by the operating system. Quickthorn never passes
    /// a password.
    Smb,
}

impl ConnectionAttemptKind {
    /// The wire / error-message spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Transfer(p) => p.kind().as_str(),
            Self::Sftp => "sftp",
            Self::Smb => "smb",
        }
    }

    /// The workspace-local [`ConnectionKind`] this attempt connects.
    #[must_use]
    pub fn connection_kind(self) -> ConnectionKind {
        match self {
            Self::Transfer(p) => ConnectionKind::Transfer(p),
            Self::Sftp => ConnectionKind::Sftp,
            Self::Smb => ConnectionKind::Smb,
        }
    }

    /// Bounded wait for this kind's outside-the-lock work: the existing
    /// five-minute interactive SMB bound, or one bounded SFTP connect.
    #[must_use]
    pub fn budget(self) -> Duration {
        match self {
            Self::Sftp | Self::Transfer(_) => Duration::from_secs(60),
            Self::Smb => SMB_INTERACTIVE_MOUNT_WAIT,
        }
    }

    fn from_wire(raw: &str) -> Result<Self> {
        match raw {
            "sftp" => Ok(Self::Sftp),
            "smb" => Ok(Self::Smb),
            other => Err(begin_argument_error(
                "connections.attempt.begin",
                format!("connection kind `{other}` is not supported; use `sftp` or `smb`"),
            )),
        }
    }
}

/// The typed stage a pending attempt is in.
///
/// Named in `design.md` decision 2. A frontend reads this value; it never
/// parses a message or invents a percentage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionAttemptStage {
    /// Arguments and endpoint shape are being checked.
    Validating,
    /// The server's identity is being checked before any credential is used.
    VerifyingHost,
    /// A credential must be supplied before the attempt can continue.
    CredentialsRequired,
    /// Credentials are being presented to the endpoint.
    Authenticating,
    /// A bounded OS mount is running and is being waited on outside the lock.
    AwaitingOs,
    /// The OS work finished and the matching mount is being located.
    LocatingMount,
    /// The connected location is being registered and navigated to.
    Opening,
    /// The attempt has a terminal outcome.
    Finished,
}

impl ConnectionAttemptStage {
    /// The wire spelling, for diagnostics and tests.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Validating => "validating",
            Self::VerifyingHost => "verifying_host",
            Self::CredentialsRequired => "credentials_required",
            Self::Authenticating => "authenticating",
            Self::AwaitingOs => "awaiting_os",
            Self::LocatingMount => "locating_mount",
            Self::Opening => "opening",
            Self::Finished => "finished",
        }
    }
}

/// Why an attempt cannot proceed, as data rather than a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionAttemptFailure {
    /// No explicit password (or key passphrase) and no keychain entry for it.
    CredentialsRequired {
        /// `user@host:port`, or `key:<path>` for a key passphrase (never a
        /// secret).
        account: String,
    },
    /// The provider refused the connection (auth, trust, transport, …).
    Provider(String),
    /// The provider refused the connection with its typed VFS error intact.
    /// Kept separate from [`Self::Provider`] so a legacy `locations.connect`
    /// caller keeps the distinction between an unknown and a changed SSH host
    /// key instead of seeing both flattened into one message.
    ProviderTyped(quickthorn_vfs::VfsError),
    /// The bounded OS mount itself failed and no matching location appeared.
    /// Carries the opener's own reason.
    OsMount(String),
    /// The OS work finished without a matching location to open. Its own
    /// outcome, so a caller can tell "the mount was refused" from "the mount
    /// finished and no exact Location is listed".
    OsMountMissing {
        /// The server the mount was planned for (never a secret).
        host: String,
        /// The share the mount was planned for.
        share: String,
        /// The command id the legacy caller's miss error names, if it had one.
        command: Option<String>,
    },
    /// The endpoint is mounted more than once, so there is no single answer.
    /// The caller chooses one of `candidates` explicitly.
    AmbiguousMount {
        /// Requested SMB server.
        host: String,
        /// Requested share name.
        share: String,
        /// Every listed mount instance, with the details a chooser needs.
        candidates: Vec<quickthorn_api::CatalogueMount>,
    },
    /// The connection half of a Save only request: it never tried to connect,
    /// so there is no connection outcome to report.
    NotConnected,
    /// The attempt did not finish inside its own bounded wait.
    Deadline,
    /// The subscriber cancelled before the work finished.
    Cancelled,
}

/// The target-folder half of a finished attempt: whether the folder the
/// caller asked to open really opens. A denied folder is a folder failure,
/// never an offline endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionAttemptFolder {
    /// The connected location the folder belongs to.
    pub location: String,
    /// The folder that was asked for.
    pub root: String,
    /// `Ok(())` when the folder opens, or the typed folder reason.
    pub access: std::result::Result<(), String>,
}

impl ConnectionAttemptFolder {
    /// Name the location the probe belongs to once the workspace registered
    /// it, so the terminal record carries the location id the caller can open.
    fn with_location(mut self, location: &str) -> Self {
        self.location = location.to_owned();
        self
    }
}

/// The one thing an attempt can be asked to do: connect, and open the
/// resulting location in the tab that asked, when that tab still matches — or
/// persist a shortcut without touching the network at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionAttemptAction {
    /// Connect the endpoint and, when a still-valid captured intent exists,
    /// open the resulting location in it.
    ConnectAndOpen,
    /// Persist one shortcut with **no** network work and no pane change: the
    /// editor's "Save only" confirmation
    /// (`design.md` decision 3). A different action, never a second worker.
    SaveOnly,
}

impl ConnectionAttemptAction {
    /// `"connect_and_open"` / `"save_only"`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ConnectAndOpen => "connect_and_open",
            Self::SaveOnly => "save_only",
        }
    }

    fn from_wire(raw: &str) -> Result<Self> {
        match raw {
            "connect_and_open" => Ok(Self::ConnectAndOpen),
            "save_only" => Ok(Self::SaveOnly),
            other => Err(begin_argument_error(
                "connections.attempt.begin",
                format!(
                    "connection attempt action `{other}` is not supported; use `connect_and_open` or `save_only`"
                ),
            )),
        }
    }
}

/// Per-attempt, non-secret connection context captured at begin.
///
/// Secret-storage consent is deliberately **not** here: it belongs to each
/// subscriber (see [`AttemptSubscriber`]), because sharing a transport never
/// shares consent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionEndpoint {
    /// Requested protocol.
    pub kind: ConnectionAttemptKind,
    /// Hostname or IP.
    pub host: String,
    /// TCP port (SFTP; `0` for SMB).
    pub port: u16,
    /// SFTP username (empty for SMB).
    pub username: String,
    /// SFTP start folder (empty for SMB).
    pub remote_root: String,
    /// SMB share name (empty for SFTP).
    pub share: String,
    /// Internal: a pane was named, so the caller asked for a target folder.
    /// The worker probes that folder during the connect; without it no
    /// provider metadata round trip happens at all.
    pub(super) folder_requested: bool,
    /// Internal: this endpoint may reuse an already-listed mount instead of
    /// starting the OS round trip. Legacy coordinator routes set it; the wire
    /// `begin` leaves it false.
    pub(super) reuse_listed: bool,
    /// Internal: the command id this endpoint's own plan/miss errors name, so
    /// a routed legacy caller keeps its existing typed error.
    pub(super) command_id: Option<String>,
    /// Internal: this endpoint's result is the legacy SMB assist surface, so
    /// each completion is projected into an [`super::OpenOutcome`] and a
    /// `Query::OpenOutcomes` row as well as the attempt record. Set only by
    /// `locations.open_smb_assist`; a wire `begin` leaves it false.
    pub(super) report_open: bool,
    /// Internal: a saved record's nickname, applied as the registered SFTP
    /// Location's label. Set only by the saved-connect route; a wire `begin`
    /// leaves it `None`, and the Location falls back to its `user@host` label.
    pub(super) label: Option<String>,
    /// Internal: the short silent handoff bound a non-interactive route (SMB
    /// auto-reconnect, which runs inside `Workspace::restore`) hands the OS
    /// opener, so the worker's `invoke_wait` and this attempt's own deadline
    /// share one bound. `None` keeps the kind's interactive budget. Threaded by
    /// `endpoint_from_args`; never on the wire.
    pub(super) handoff_budget: Option<Duration>,
}

/// One pending attempt as a caller observes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingConnectionAttempt {
    /// Caller-named attempt id.
    pub attempt: u64,
    /// Monotonic generation, for discarding stale completions.
    pub generation: u64,
    /// Non-secret endpoint context.
    pub endpoint: ConnectionEndpoint,
    /// What the attempt was asked to do.
    pub action: ConnectionAttemptAction,
    /// Typed stage, never parsed text.
    pub stage: ConnectionAttemptStage,
    /// How many subscribers this attempt currently serves.
    pub subscribers: usize,
}

/// One finished attempt as a caller observes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalConnectionAttempt {
    /// Caller-named attempt id.
    pub attempt: u64,
    /// Monotonic generation the attempt carried.
    pub generation: u64,
    /// Non-secret endpoint context.
    pub endpoint: ConnectionEndpoint,
    /// What the attempt was asked to do — carried into the terminal record so a
    /// settled Save-only attempt is not mislabelled as a connect on the wire.
    pub action: ConnectionAttemptAction,
    /// The terminal stage: [`ConnectionAttemptStage::Finished`] for a
    /// completion, or the stage an attempt had reached when it was cancelled
    /// or expired.
    pub stage: ConnectionAttemptStage,
    /// The connection half: the registered location, or why there is none.
    pub connection: std::result::Result<String, ConnectionAttemptFailure>,
    /// The open half: whether a still-valid captured tab was navigated.
    pub open: ConnectionAttemptOpen,
    /// The shortcut-persistence half, when a save was requested.
    pub save: Option<std::result::Result<String, String>>,
    /// The exact shortcut a retry-save would persist. Non-secret, so it can
    /// live in the retained record; a retry never has to reconstruct it.
    pub save_intent: Option<SavedConnection>,
    /// The target-folder half, when a captured pane asked for one.
    pub folder: Option<ConnectionAttemptFolder>,
    /// The keychain half, when consent was given.
    pub keychain: Option<std::result::Result<(), String>>,
}

/// The navigation half of a terminal attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionAttemptOpen {
    /// No pane was named, so there was nothing to navigate.
    NotRequested,
    /// The captured tab was navigated to the connected location.
    Navigated,
    /// The connection succeeded but the captured tab had moved, closed or
    /// been superseded — catalogue truth landed, navigation did not.
    IntentStale,
    /// The connection never produced a location to open.
    NotConnected,
}

/// The non-secret authentication context two begins must share before they
/// may reuse one worker: whether the caller supplied an explicit session
/// password, plus the host-key trust file and choices that decide how the connection
/// authenticates. The password itself is never part of a key.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AttemptAuthContext {
    method: quickthorn_api::SftpAuthMethod,
    key_file: Option<String>,
    explicit_password: bool,
    accept_new_host_key: bool,
    insecure_accept_any_host_key: bool,
    known_hosts_path: Option<std::path::PathBuf>,
}

impl AttemptAuthContext {
    fn from_args(args: &ConnectionAttemptBeginArgs) -> Self {
        Self {
            method: args.auth,
            key_file: args.key_file.clone(),
            explicit_password: args
                .password
                .as_deref()
                .is_some_and(|secret| !secret.is_empty()),
            accept_new_host_key: args.accept_new_host_key,
            insecure_accept_any_host_key: args.insecure_accept_any_host_key,
            known_hosts_path: args.known_hosts_path.clone(),
        }
    }

    /// The key-safe spelling: no secret ever reaches a coalescing key.
    fn tag(&self) -> String {
        // The method and key path are not secrets; a begin that signs in
        // differently must never share another begin's worker.
        format!(
            "p{}n{}i{}m{:?}k{}",
            u8::from(self.explicit_password),
            u8::from(self.accept_new_host_key),
            u8::from(self.insecure_accept_any_host_key),
            self.method,
            self.key_file.as_deref().unwrap_or_default()
        )
    }
}

/// One subscriber's own captured intent. Sharing a transport shares none of
/// these: each pane keeps its tab/route generation, its save choice and its
/// secret-storage consent.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AttemptSubscriber {
    intent: Option<OpenIntent>,
    /// The shortcut this subscriber asked to persist, in the typed form a
    /// retry writes back — no reconstruction, no editor state needed.
    save: Option<SavedConnection>,
    store_secret: bool,
}
/// What one begin did with the work: claim it, or join the copy already
/// running for the same exact context.
#[derive(Debug)]
enum Admission {
    /// This caller starts the work and its id leads the group. Boxed so the
    /// endpoint — strings plus the internal handoff bound — does not make this
    /// variant dwarf the joined case on every admission (`large_enum_variant`).
    Started(Box<AttemptWork>),
    /// A matching attempt was already in flight, so this caller is now one
    /// more of its subscribers — no second worker is spawned.
    Joined {
        /// The shared attempt's generation, which this begin reports.
        generation: u64,
    },
}

/// A connected endpoint, ready to register under the workspace lock.
struct ConnectedAttempt {
    /// The SFTP location to register.
    location: Location,
    /// The mounted provider.
    provider: Arc<dyn VfsProvider + Send + Sync>,
    /// The route identity to record alongside it.
    identity: quickthorn_api::RemoteRouteIdentity,
    /// The credential the worker authenticated with, carried so a
    /// subscriber's explicit consent can still be honored once the transport
    /// is shared — a subscriber that joins later may be the one that
    /// consented. Never rendered, logged or snapshotted; it is written to the
    /// credential store only on explicit consent.
    credential: Option<(String, String)>,
}

/// The one thing a worker reports: a stage advance, or a final result.
enum AttemptStatus {
    /// The worker moved to this stage.
    Stage(ConnectionAttemptStage),
    /// The worker finished.
    Done(AttemptDone),
}

enum AttemptDone {
    /// Only the folder half of an already-connected retained owner was probed.
    FolderListed(std::result::Result<(), String>),
    /// A location the workspace must register, then act on the captured
    /// intent.
    Connected {
        /// Boxed because it carries the whole provider while its siblings
        /// carry a unit or a short error.
        attempt: Box<ConnectedAttempt>,
        /// The target-folder result, probed by the worker during the connect
        /// when a pane/folder was requested. Provider I/O never runs while
        /// the workspace lock is held, and a connect with no pane probes
        /// nothing.
        folder: Option<ConnectionAttemptFolder>,
    },
    /// An SMB endpoint whose bounded OS wait ran. The workspace locates the
    /// matching mount itself, under its own lock.
    MountAttempted {
        /// The opener's bounded result, or why it could not be planned.
        opener: std::result::Result<(), OpenerError>,
        /// Direct device-less OS share root (e.g. Windows `\\host\share`)
        /// verified readable on the worker thread so core can mount a
        /// `LocalProvider` in-process without needing a drive letter.
        direct_root: Option<std::path::PathBuf>,
    },
    /// The attempt could not produce a location.
    Failed(ConnectionAttemptFailure),
    /// The caller cancelled; the late report only reconciles catalogue truth.
    Abandoned,
}

struct AttemptCompletion {
    attempt: u64,
    generation: u64,
    status: AttemptStatus,
}

/// Live and retained attempts, shared between the workspace and its workers.
#[derive(Default)]
struct AttemptState {
    /// Retained owners temporarily pending a folder probe. Their independent
    /// outcomes and authenticated credentials remain owned until completion.
    folder_retries: BTreeMap<u64, FolderRetry>,
    /// Pending groups keyed by their leader attempt id.
    pending: BTreeMap<u64, PendingConnectionAttempt>,
    /// Subscribers of each pending group: leader id → (subscriber id →
    /// that subscriber's own intent).
    subscribers: BTreeMap<u64, BTreeMap<u64, AttemptSubscriber>>,
    /// The pending group a subscriber id belongs to. A leader maps to itself.
    members: BTreeMap<u64, u64>,
    /// Pending group per coalescing key — the exact
    /// endpoint/account/auth context/action two begins must match to share.
    groups: BTreeMap<(String, Option<std::path::PathBuf>), u64>,
    /// Pending group per endpoint, so an incompatible mutation of an
    /// endpoint already in flight is refused rather than overlapped.
    endpoints: BTreeMap<String, u64>,
    /// Work still running, keyed by leader attempt id.
    in_flight: BTreeMap<u64, AttemptHandle>,
    /// When each pending group's own bounded wait runs out, keyed by leader
    /// attempt id. Deadlines are per attempt kind, never the caller's patience.
    deadlines: BTreeMap<u64, Instant>,
    /// Cancelled attempts whose worker has not reported yet. Their result is
    /// never applied, but the report itself still reconciles catalogue truth:
    /// an OS mount that landed after Stop waiting is listed, not hidden.
    abandoned: BTreeSet<u64>,
    terminal: Vec<TerminalConnectionAttempt>,
    /// How many oldest terminal outcomes retention has actually evicted. The
    /// window's `truncated` flag reads this rather than comparing the retained
    /// count against the cap, which was a false positive at exactly the cap
    /// (nothing dropped yet).
    terminal_evictions: u64,
    /// The credential a connected attempt authenticated with, held in memory
    /// so `connections.attempt.retry_keychain` can write the password the user
    /// actually typed after a failed first store. Never rendered, logged or
    /// snapshotted; dropped with the terminal record it belongs to.
    secrets: BTreeMap<u64, (String, String)>,
    next_generation: u64,
    /// Monotonic counter of *registry* changes (admission, stage-retention,
    /// terminal retention, retry mutation, cancellation, pruning) — what
    /// [`ConnectionAttempts::generation`] reports.
    ///
    /// Distinct from `next_generation`, which names one attempt's own identity
    /// and never moves again once that attempt is admitted. This one is the
    /// workspace-wide "the attempt set changed" marker a frontend echoes back
    /// to resynchronize, exactly as the catalogue's own generation works:
    /// a frontier the caller can be stale against.
    registry_generation: u64,
}

/// The cancellation signal one off-lock worker polls.
#[derive(Debug)]
struct AttemptHandle {
    generation: u64,
    abandoned: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    /// Set once the worker's `Done` message has been applied, which is the
    /// only moment it is safe to join and drop the handle.
    reported: bool,
}

/// What the workspace builds one off-lock worker from, after admission.
#[derive(Debug)]
struct AttemptWork {
    attempt: u64,
    generation: u64,
    endpoint: ConnectionEndpoint,
    handle: AttemptHandle,
}

/// A completion that passed the generation check and still had a pending
/// attempt to apply to.
struct AppliedCompletion {
    generation: u64,
    /// Present for a live result; `None` for a cancelled attempt, whose late
    /// report only reconciles catalogue truth.
    endpoint: Option<ConnectionEndpoint>,
    /// What the attempt was asked to do, carried from the pending record so the
    /// terminal outcome reports the real action.
    action: ConnectionAttemptAction,
    /// Every subscriber the shared result must be applied to, each with its
    /// own intent, save choice and consent.
    subscribers: Vec<(u64, AttemptSubscriber)>,
    done: AttemptDone,
    verdict: AppliedVerdict,
}

/// What an applied completion is allowed to do.
enum AppliedVerdict {
    FolderRetry(u64),
    /// Connect, register and (when the captured tab still matches) open.
    Live,
    /// The caller cancelled: never apply the result, but reconcile catalogue
    /// truth so a mount that landed anyway is still listed.
    Abandoned,
}

struct FolderRetry {
    terminal: TerminalConnectionAttempt,
    location: Location,
    identity: Option<quickthorn_api::RemoteRouteIdentity>,
    provider: Arc<dyn VfsProvider + Send + Sync>,
    target: VPath,
}

impl FolderRetry {
    fn pending(&self) -> PendingConnectionAttempt {
        PendingConnectionAttempt {
            attempt: self.terminal.attempt,
            generation: self.terminal.generation,
            endpoint: self.terminal.endpoint.clone(),
            action: self.terminal.action,
            stage: ConnectionAttemptStage::Opening,
            subscribers: 1,
        }
    }
}

/// The workspace's bounded attempt registry.
pub struct ConnectionAttempts {
    state: Mutex<AttemptState>,
    tx: Sender<AttemptCompletion>,
    rx: Receiver<AttemptCompletion>,
}

impl std::fmt::Debug for ConnectionAttempts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = lock_or_recover(&self.state);
        f.debug_struct("ConnectionAttempts")
            .field("pending", &state.pending.len())
            .field("terminal", &state.terminal.len())
            .finish_non_exhaustive()
    }
}

impl ConnectionAttempts {
    pub(super) fn new() -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        Self {
            state: Mutex::new(AttemptState::default()),
            tx,
            rx,
        }
    }

    /// Pending attempts, for tests and diagnostics.
    #[must_use]
    pub fn pending_count(&self) -> usize {
        let state = lock_or_recover(&self.state);
        state.pending.len() + state.folder_retries.len()
    }

    /// Retained terminal attempts, for tests and diagnostics.
    #[must_use]
    pub fn retained_count(&self) -> usize {
        lock_or_recover(&self.state).terminal.len()
    }

    /// How many oldest terminal outcomes retention has evicted.
    ///
    /// The window's `truncated` flag reads this: `terminal_total` reaching the
    /// cap is not truncation, a dropped outcome is.
    #[must_use]
    pub fn evicted_terminal_count(&self) -> u64 {
        lock_or_recover(&self.state).terminal_evictions
    }

    /// The workspace-wide attempt-registry generation.
    ///
    /// Moves on every change the attempt queries can observe — an admission, a
    /// retained terminal outcome, a retry that rewrites one half, a
    /// cancellation, or retention pruning. A frontend echoes the value it last
    /// read; a query answered with a different one is the signal to
    /// resynchronize (data, never an error).
    #[must_use]
    pub fn generation(&self) -> u64 {
        lock_or_recover(&self.state).registry_generation
    }

    /// Bump the registry generation. Called under the lock, at every mutation
    /// a query can observe, so a reader can never miss a change.
    fn bump_registry_generation(state: &mut AttemptState) {
        state.registry_generation = state.registry_generation.saturating_add(1);
    }

    /// Pending attempts, one view per shared group, oldest id first.
    ///
    /// A group is named by its oldest still-interested subscriber, so a
    /// detached subscriber id is never reported as pending.
    #[must_use]
    pub fn pending(&self) -> Vec<PendingConnectionAttempt> {
        let state = lock_or_recover(&self.state);
        let mut pending: Vec<_> = state
            .pending
            .keys()
            .filter_map(|leader| {
                let named = state
                    .subscribers
                    .get(leader)
                    .and_then(|subscribers| subscribers.keys().next().copied())
                    .unwrap_or(*leader);
                pending_view(&state, *leader, named)
            })
            .chain(state.folder_retries.values().map(FolderRetry::pending))
            .collect();
        pending.sort_unstable_by_key(|pending| pending.attempt);
        pending
    }

    /// Every retained terminal attempt, oldest first.
    ///
    /// The retained set is bounded by [`MAX_RETAINED_ATTEMPTS`], so this
    /// answer is bounded without a per-call window. A caller that needs to
    /// pin a window reads [`Self::retained_count`] and validates its request
    /// through [`Self::check_window`] first.
    pub fn terminal(&self) -> Vec<TerminalConnectionAttempt> {
        lock_or_recover(&self.state).terminal.clone()
    }

    /// Validate a requested terminal window before any read or allocation.
    ///
    /// # Errors
    /// [`ConnectionAttemptError::WindowTooLarge`] when `window` exceeds
    /// [`MAX_ATTEMPT_WINDOW`].
    pub fn check_window(&self, window: usize) -> std::result::Result<(), ConnectionAttemptError> {
        if window > MAX_ATTEMPT_WINDOW {
            return Err(ConnectionAttemptError::WindowTooLarge {
                requested: window,
                max: MAX_ATTEMPT_WINDOW,
            });
        }
        Ok(())
    }

    /// One pending attempt, if it is still in flight.
    ///
    /// Any subscriber id of a shared attempt addresses the same work; the
    /// answer names the id that was asked about.
    #[must_use]
    pub fn pending_attempt(&self, attempt: u64) -> Option<PendingConnectionAttempt> {
        let state = lock_or_recover(&self.state);
        if let Some(retry) = state.folder_retries.get(&attempt) {
            return Some(retry.pending());
        }
        let leader = *state.members.get(&attempt)?;
        pending_view(&state, leader, attempt)
    }

    /// One retained terminal attempt, if it is still retained.
    #[must_use]
    pub fn terminal_attempt(&self, attempt: u64) -> Option<TerminalConnectionAttempt> {
        lock_or_recover(&self.state)
            .terminal
            .iter()
            .find(|retained| retained.attempt == attempt)
            .cloned()
    }

    /// How many subscribers one pending attempt currently serves.
    ///
    /// `None` when the id names no pending attempt — a settled attempt has no
    /// subscribers left to report.
    #[must_use]
    pub fn subscribers(&self, attempt: u64) -> Option<usize> {
        let state = lock_or_recover(&self.state);
        let leader = *state.members.get(&attempt)?;
        if !state.pending.contains_key(&leader) {
            return None;
        }
        state.subscribers.get(&leader).map(BTreeMap::len)
    }

    /// One more anonymous subscriber on a pending attempt.
    ///
    /// For a host that holds interest in shared work without capturing a
    /// navigation intent. The anonymous subscriber carries no intent, save
    /// choice or consent, and its own id is internal.
    ///
    /// # Errors
    /// [`ConnectionAttemptError::NotFound`] when the attempt is not pending,
    /// [`ConnectionAttemptError::SubscriberLimit`] once it already serves
    /// [`MAX_ATTEMPT_SUBSCRIBERS`].
    pub fn subscribe(&self, attempt: u64) -> std::result::Result<usize, ConnectionAttemptError> {
        let mut state = lock_or_recover(&self.state);
        let leader = *state
            .members
            .get(&attempt)
            .ok_or(ConnectionAttemptError::NotFound { attempt })?;
        let mut anonymous = u64::MAX;
        while state.members.contains_key(&anonymous) {
            anonymous = anonymous.saturating_sub(1);
        }
        let subscribers = state
            .subscribers
            .get_mut(&leader)
            .ok_or(ConnectionAttemptError::NotFound { attempt })?;
        if subscribers.len() >= MAX_ATTEMPT_SUBSCRIBERS {
            return Err(ConnectionAttemptError::SubscriberLimit {
                attempt: leader,
                limit: MAX_ATTEMPT_SUBSCRIBERS,
            });
        }
        subscribers.insert(
            anonymous,
            AttemptSubscriber {
                intent: None,
                save: None,
                store_secret: false,
            },
        );
        let count = subscribers.len();
        state.members.insert(anonymous, leader);
        Ok(count)
    }

    /// Admit one attempt, or join the matching one already in flight.
    ///
    /// Runs under the workspace lock: validation, coalescing, admission and
    /// the generation bump happen here, and nothing slow does. The argument
    /// list is the whole admission context on purpose: one call per begin, so
    /// a wrapper struct would only add a hop between the args and the state.
    #[allow(clippy::too_many_arguments)]
    fn admit(
        &self,
        attempt: u64,
        endpoint: ConnectionEndpoint,
        action: ConnectionAttemptAction,
        auth: AttemptAuthContext,
        intent: Option<OpenIntent>,
        save: Option<SavedConnection>,
        store_secret: bool,
    ) -> std::result::Result<Admission, ConnectionAttemptError> {
        let mut state = lock_or_recover(&self.state);
        if state.members.contains_key(&attempt)
            || state.folder_retries.contains_key(&attempt)
            || state.in_flight.contains_key(&attempt)
        {
            return Err(ConnectionAttemptError::NotFound { attempt });
        }
        let endpoint_name = endpoint_key(&endpoint);
        let key = coalesce_key(&endpoint_name, auth, action);
        // A matching context shares the work already in flight. Sharing is
        // transport only: this caller still owns its intent, save choice and
        // secret-storage consent.
        let shared = state
            .groups
            .get(&key)
            .copied()
            .filter(|leader| state.pending.contains_key(leader));
        if let Some(leader) = shared {
            {
                let subscribers = state
                    .subscribers
                    .get_mut(&leader)
                    .ok_or(ConnectionAttemptError::NotFound { attempt })?;
                if subscribers.len() >= MAX_ATTEMPT_SUBSCRIBERS {
                    return Err(ConnectionAttemptError::SubscriberLimit {
                        attempt: leader,
                        limit: MAX_ATTEMPT_SUBSCRIBERS,
                    });
                }
                subscribers.insert(
                    attempt,
                    AttemptSubscriber {
                        intent,
                        save,
                        store_secret,
                    },
                );
            }
            state.members.insert(attempt, leader);
            Self::bump_registry_generation(&mut state);
            let generation = state
                .pending
                .get(&leader)
                .map_or(0, |pending| pending.generation);
            return Ok(Admission::Joined { generation });
        }
        // A different, incompatible mutation of an endpoint already in flight
        // is refused: the two never overlap.
        let mutating = state
            .endpoints
            .get(&endpoint_name)
            .copied()
            .filter(|leader| {
                state.pending.contains_key(leader) || state.folder_retries.contains_key(leader)
            });
        if mutating.is_some() {
            return Err(ConnectionAttemptError::EndpointBusy {
                endpoint: endpoint_name,
            });
        }
        if state.resource_count() >= MAX_PENDING_ATTEMPTS {
            return Err(ConnectionAttemptError::Busy {
                limit: MAX_PENDING_ATTEMPTS,
            });
        }
        state.next_generation = state.next_generation.saturating_add(1);
        let generation = state.next_generation;
        state.pending.insert(
            attempt,
            PendingConnectionAttempt {
                attempt,
                generation,
                endpoint: endpoint.clone(),
                action,
                stage: initial_stage(&endpoint),
                subscribers: 1,
            },
        );
        state.subscribers.insert(
            attempt,
            BTreeMap::from([(
                attempt,
                AttemptSubscriber {
                    intent,
                    save,
                    store_secret,
                },
            )]),
        );
        state.members.insert(attempt, attempt);
        state.groups.insert(key, attempt);
        state.endpoints.insert(endpoint_name, attempt);
        state.deadlines.insert(
            attempt,
            Instant::now() + endpoint.handoff_budget.unwrap_or(endpoint.kind.budget()),
        );
        Self::bump_registry_generation(&mut state);
        Ok(Admission::Started(Box::new(AttemptWork {
            attempt,
            generation,
            endpoint,
            handle: AttemptHandle {
                generation,
                abandoned: Arc::new(AtomicBool::new(false)),
                worker: None,
                reported: false,
            },
        })))
    }

    /// Attach the started worker to its in-flight record.
    fn adopt(&self, work: &AttemptWork, worker: JoinHandle<()>) {
        lock_or_recover(&self.state).in_flight.insert(
            work.attempt,
            AttemptHandle {
                generation: work.generation,
                abandoned: Arc::clone(&work.handle.abandoned),
                worker: Some(worker),
                reported: false,
            },
        );
    }

    fn admit_folder_retry(
        &self,
        retry: FolderRetry,
    ) -> std::result::Result<AttemptWork, ConnectionAttemptError> {
        let mut state = lock_or_recover(&self.state);
        let attempt = retry.terminal.attempt;
        let endpoint_name = endpoint_key(&retry.terminal.endpoint);
        if state.members.contains_key(&attempt)
            || state.folder_retries.contains_key(&attempt)
            || state.in_flight.contains_key(&attempt)
        {
            return Err(ConnectionAttemptError::EndpointBusy {
                endpoint: endpoint_name,
            });
        }
        if state.endpoints.contains_key(&endpoint_name) {
            return Err(ConnectionAttemptError::EndpointBusy {
                endpoint: endpoint_name,
            });
        }
        if state.resource_count() >= MAX_PENDING_ATTEMPTS {
            return Err(ConnectionAttemptError::Busy {
                limit: MAX_PENDING_ATTEMPTS,
            });
        }
        let work = AttemptWork {
            attempt,
            generation: retry.terminal.generation,
            endpoint: retry.terminal.endpoint.clone(),
            handle: AttemptHandle {
                generation: retry.terminal.generation,
                abandoned: Arc::new(AtomicBool::new(false)),
                worker: None,
                reported: false,
            },
        };
        state
            .terminal
            .retain(|terminal| terminal.attempt != attempt);
        state.deadlines.insert(
            attempt,
            Instant::now() + retry.terminal.endpoint.kind.budget(),
        );
        state.endpoints.insert(endpoint_name, attempt);
        state.folder_retries.insert(attempt, retry);
        Self::bump_registry_generation(&mut state);
        Ok(work)
    }

    fn rollback_folder_retry(&self, attempt: u64) {
        let mut state = lock_or_recover(&self.state);
        if let Some(retry) = state.folder_retries.remove(&attempt) {
            state.deadlines.remove(&attempt);
            state.endpoints.retain(|_, leader| *leader != attempt);
            state.retain(retry.terminal);
            Self::bump_registry_generation(&mut state);
        }
    }

    /// Take every completion that has arrived and still addresses a pending
    /// attempt, joining workers that have already reported.
    fn drain(&self) -> Vec<AppliedCompletion> {
        let mut applied = Vec::new();
        while let Ok(completion) = self.rx.try_recv() {
            if let Some(done) = self.apply(completion) {
                applied.push(done);
            }
        }
        self.reap();
        self.expire_due(Instant::now());
        applied
    }

    /// Wait until `now + budget` at the latest, applying each completion as it
    /// arrives, and stop early at the earliest deadline among the pending
    /// attempts.
    ///
    /// The wait is bounded by the caller's own budget and by the pending
    /// attempts' own deadlines — never by a shorter global ceiling. An attempt
    /// that declared the five-minute interactive SMB bound is awaited for that
    /// bound; truncating it would report "no outcome" for a sign-in that is
    /// still in progress.
    fn drain_for(&self, budget: Duration, now: Instant) -> Vec<AppliedCompletion> {
        let deadline = settle_deadline(budget, self.next_deadline(), now);
        let mut applied = self.drain();
        while self.in_flight_count() > 0 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            match self.rx.recv_timeout(remaining) {
                Ok(completion) => {
                    if let Some(done) = self.apply(completion) {
                        applied.push(done);
                    }
                    self.reap();
                }
                Err(_) => break,
            }
        }
        // Whatever is still outstanding is checked against each attempt's own
        // bound: waiting for the caller's patience to run out is not the same
        // as an attempt exceeding the platform deadline it was given.
        self.expire_due(Instant::now());
        applied
    }

    /// The earliest deadline among the pending attempts, if any is pending.
    fn next_deadline(&self) -> Option<Instant> {
        lock_or_recover(&self.state)
            .deadlines
            .values()
            .copied()
            .min()
    }

    /// Wait for one admitted attempt's completion, applying every completion
    /// that arrives while waiting.
    ///
    /// The window is the addressed attempt's own deadline — never a shorter
    /// global ceiling, and never another pending attempt's earlier deadline.
    /// Unrelated in-flight attempts do not extend the wait; they are applied by
    /// whichever drain observes them next. On timeout the attempt is retired
    /// with its typed [`ConnectionAttemptFailure::Deadline`].
    ///
    /// A subscriber id of a shared attempt addresses the shared work, so the
    /// wait follows that subscriber's group leader; the answer it waits for is
    /// still the addressed subscriber's own retained terminal outcome.
    fn wait_attempt(&self, attempt: u64) -> Vec<AppliedCompletion> {
        let mut applied = Vec::new();
        loop {
            let remaining = {
                let state = lock_or_recover(&self.state);
                let leader = state.members.get(&attempt).copied().unwrap_or(attempt);
                let settled = state
                    .terminal
                    .iter()
                    .any(|retained| retained.attempt == attempt);
                let deadline = state.deadlines.get(&leader).copied();
                // A worker was never adopted (spawn failure): `expire_due`
                // retires the attempt with its typed Deadline outcome.
                let waiting = state.in_flight.contains_key(&leader);
                match (settled, deadline, waiting) {
                    (false, Some(deadline), true) => {
                        Some(deadline.saturating_duration_since(Instant::now()))
                    }
                    _ => None,
                }
            };
            let Some(remaining) = remaining.filter(|remaining| !remaining.is_zero()) else {
                break;
            };
            match self.rx.recv_timeout(remaining) {
                Ok(completion) => {
                    if let Some(done) = self.apply(completion) {
                        applied.push(done);
                    }
                    self.reap();
                }
                Err(_) => break,
            }
        }
        self.expire_due(Instant::now());
        applied
    }

    fn in_flight_count(&self) -> usize {
        lock_or_recover(&self.state).in_flight.len()
    }

    /// Join every worker whose `Done` message has been applied.
    ///
    /// A worker whose attempt was cancelled still reports (its OS wait cannot
    /// be recalled), so it keeps its place in `in_flight` until that report
    /// lands — that is what keeps `drain_for` waiting on the right number of
    /// workers.
    fn reap(&self) {
        let mut finished = Vec::new();
        {
            let mut state = lock_or_recover(&self.state);
            let attempts: Vec<u64> = state
                .in_flight
                .iter()
                .filter(|(_, handle)| handle.reported)
                .map(|(attempt, _)| *attempt)
                .collect();
            for attempt in attempts {
                if let Some(handle) = state.in_flight.remove(&attempt) {
                    finished.push(handle);
                }
            }
        }
        for mut handle in finished {
            if let Some(worker) = handle.worker.take() {
                let _ = worker.join();
            }
        }
    }

    /// Apply one completion when it still addresses the pending attempt it
    /// names. A stale generation is discarded.
    ///
    /// A `Done` message marks its worker reported even when the result is
    /// discarded — the worker has finished either way, so it must not keep
    /// `drain_for` waiting.
    fn apply(&self, completion: AttemptCompletion) -> Option<AppliedCompletion> {
        let mut state = lock_or_recover(&self.state);
        match completion.status {
            AttemptStatus::Stage(stage) => {
                let pending = state.pending.get_mut(&completion.attempt)?;
                if pending.generation != completion.generation {
                    return None;
                }
                if pending.stage != stage {
                    pending.stage = stage;
                    Self::bump_registry_generation(&mut state);
                }
                None
            }
            AttemptStatus::Done(done) => {
                if let Some(handle) = state
                    .in_flight
                    .get_mut(&completion.attempt)
                    .filter(|handle| handle.generation == completion.generation)
                {
                    handle.reported = true;
                }
                if matches!(done, AttemptDone::FolderListed(_)) {
                    let retry = state.folder_retries.get(&completion.attempt)?;
                    if retry.terminal.generation != completion.generation {
                        return None;
                    }
                    let action = retry.terminal.action;
                    state.deadlines.remove(&completion.attempt);
                    // Keep the owner pinned until its reconciliation turn:
                    // an earlier connected result may prune held credentials.
                    return Some(AppliedCompletion {
                        generation: completion.generation,
                        endpoint: None,
                        action,
                        subscribers: Vec::new(),
                        done,
                        verdict: AppliedVerdict::FolderRetry(completion.attempt),
                    });
                }
                if state.abandoned.remove(&completion.attempt) {
                    // The abandoned arm never builds a terminal record (its
                    // `endpoint` is `None`), but the pending record's action is
                    // still the honest value to carry.
                    let action = state
                        .pending
                        .get(&completion.attempt)
                        .map_or(ConnectionAttemptAction::ConnectAndOpen, |pending| {
                            pending.action
                        });
                    return Some(AppliedCompletion {
                        generation: completion.generation,
                        endpoint: None,
                        action,
                        subscribers: Vec::new(),
                        done: AttemptDone::Abandoned,
                        verdict: AppliedVerdict::Abandoned,
                    });
                }
                let current = state.pending.get(&completion.attempt)?;
                if current.generation != completion.generation {
                    return None;
                }
                let pending = state.pending.remove(&completion.attempt)?;
                let subscribers = state
                    .subscribers
                    .remove(&completion.attempt)
                    .unwrap_or_default();
                for subscriber in subscribers.keys() {
                    state.members.remove(subscriber);
                }
                state.deadlines.remove(&completion.attempt);
                state
                    .groups
                    .retain(|_, leader| *leader != completion.attempt);
                state
                    .endpoints
                    .retain(|_, leader| *leader != completion.attempt);
                Some(AppliedCompletion {
                    generation: completion.generation,
                    endpoint: Some(pending.endpoint),
                    action: pending.action,
                    subscribers: subscribers.into_iter().collect(),
                    done,
                    verdict: AppliedVerdict::Live,
                })
            }
        }
    }

    /// Detach one subscriber for `cancel`.
    ///
    /// Returns the addressed subscriber's retained terminal record, or `None`
    /// when the id names no pending attempt. The shared work keeps running
    /// while other subscribers remain; the last one leaving stops it — an OS
    /// wait already inside the platform helper cannot be recalled, so only
    /// observation ends and the late report reconciles catalogue truth.
    fn abandon(&self, attempt: u64) -> Option<TerminalConnectionAttempt> {
        let mut state = lock_or_recover(&self.state);
        if state.folder_retries.contains_key(&attempt) {
            return finish_folder_retry(
                &mut state,
                attempt,
                "folder listing retry was cancelled".to_owned(),
            );
        }
        let leader = *state.members.get(&attempt)?;
        let pending = state.pending.get(&leader)?.clone();
        let remaining = {
            let subscribers = state.subscribers.get_mut(&leader)?;
            subscribers.remove(&attempt);
            subscribers.len()
        };
        state.members.remove(&attempt);
        let terminal = TerminalConnectionAttempt {
            attempt,
            generation: pending.generation,
            endpoint: pending.endpoint.clone(),
            action: pending.action,
            stage: pending.stage,
            connection: Err(ConnectionAttemptFailure::Cancelled),
            open: ConnectionAttemptOpen::IntentStale,
            save: None,
            save_intent: None,
            folder: None,
            keychain: None,
        };
        state.retain(terminal.clone());
        if remaining == 0 {
            retire_group(
                &mut state,
                leader,
                ConnectionAttemptFailure::Cancelled,
                ConnectionAttemptOpen::IntentStale,
            );
        }
        Some(terminal)
    }

    /// Expire every pending attempt whose own bounded wait has passed.
    ///
    /// Expiry is a typed terminal outcome, not a lost attempt: every
    /// remaining subscriber gets it, and the worker is marked abandoned so a
    /// late result only reconciles the catalogue and never navigates.
    fn expire_due(&self, now: Instant) {
        let mut state = lock_or_recover(&self.state);
        let due: Vec<u64> = state
            .pending
            .keys()
            .copied()
            .filter(|leader| {
                state
                    .deadlines
                    .get(leader)
                    .is_some_and(|deadline| *deadline <= now)
            })
            .collect();
        for leader in due {
            retire_group(
                &mut state,
                leader,
                ConnectionAttemptFailure::Deadline,
                ConnectionAttemptOpen::NotConnected,
            );
        }
        let due: Vec<u64> = state
            .folder_retries
            .keys()
            .copied()
            .filter(|attempt| {
                state
                    .deadlines
                    .get(attempt)
                    .is_some_and(|deadline| *deadline <= now)
            })
            .collect();
        for attempt in due {
            finish_folder_retry(
                &mut state,
                attempt,
                "folder listing retry exceeded its deadline".to_owned(),
            );
        }
    }

    /// Abandon every pending attempt and mark every worker abandoned.
    ///
    /// Called from `Drop`: a worker that has not reached the operating system
    /// yet must not start an interactive mount for a dead workspace. An OS
    /// wait already inside the platform helper cannot be recalled and runs
    /// its bounded course, unobserved.
    pub(super) fn abandon_all(&self) {
        let mut state = lock_or_recover(&self.state);
        state.pending.clear();
        state.folder_retries.clear();
        state.subscribers.clear();
        state.members.clear();
        state.groups.clear();
        state.endpoints.clear();
        state.deadlines.clear();
        state.secrets.clear();
        for handle in state.in_flight.values() {
            handle.abandoned.store(true, Ordering::Release);
        }
    }

    /// Retain a terminal outcome produced under the workspace lock.
    fn retain_terminal(&self, terminal: TerminalConnectionAttempt) {
        self.retain_terminals(std::iter::once(terminal));
    }

    /// Retain terminal outcomes produced under the workspace lock, then prune
    /// the held credentials to the attempts that are actually retained.
    ///
    /// One prune per batch is what keeps every subscriber of a coalesced
    /// attempt: retaining (and pruning) one subscriber at a time would drop a
    /// joiner's live credential before its own record was retained, and its
    /// retry after a failed first store would answer "no live credential".
    fn retain_terminals(&self, terminals: impl IntoIterator<Item = TerminalConnectionAttempt>) {
        let mut state = lock_or_recover(&self.state);
        for terminal in terminals {
            state.retain(terminal);
        }
        let retained: BTreeSet<u64> = state
            .terminal
            .iter()
            .map(|retained| retained.attempt)
            .chain(state.folder_retries.keys().copied())
            .collect();
        state
            .secrets
            .retain(|attempt, _| retained.contains(attempt));
        Self::bump_registry_generation(&mut state);
    }

    /// Hold the credential a connected attempt authenticated with, so an
    /// explicit-consent retry can write the password the caller supplied
    /// instead of reading it back out of a store that never accepted it.
    fn hold_secret(&self, attempt: u64, account: String, secret: String) {
        lock_or_recover(&self.state)
            .secrets
            .insert(attempt, (account, secret));
    }

    /// The in-memory credential held for a retained connected attempt.
    fn held_secret(&self, attempt: u64) -> Option<(String, String)> {
        lock_or_recover(&self.state).secrets.get(&attempt).cloned()
    }

    /// Take the next monotonic generation for an attempt that settles inline
    /// without an admission (a legacy route reusing a listed mount).
    fn reserve_generation(&self) -> u64 {
        let mut state = lock_or_recover(&self.state);
        state.next_generation = state.next_generation.saturating_add(1);
        Self::bump_registry_generation(&mut state);
        state.next_generation
    }

    /// Change one retained terminal outcome in place, for a retry that only
    /// replaces the half it retried.
    fn update_terminal(&self, attempt: u64, change: impl FnOnce(&mut TerminalConnectionAttempt)) {
        let mut state = lock_or_recover(&self.state);
        let mut changed = false;
        if let Some(terminal) = state
            .terminal
            .iter_mut()
            .find(|retained| retained.attempt == attempt)
        {
            change(terminal);
            changed = true;
        }
        if changed {
            Self::bump_registry_generation(&mut state);
        }
    }

    /// Release the admission slots of an attempt that settled without a
    /// worker (Save only). Never touches a worker handle, because there is
    /// none: Save only spawns no worker at all.
    fn retire_local(&self, attempt: u64) {
        let mut state = lock_or_recover(&self.state);
        if state.pending.remove(&attempt).is_none() {
            return;
        }
        let subscribers = state.subscribers.remove(&attempt).unwrap_or_default();
        for subscriber in subscribers.keys() {
            state.members.remove(subscriber);
        }
        state.members.remove(&attempt);
        state.deadlines.remove(&attempt);
        state.groups.retain(|_, leader| *leader != attempt);
        state.endpoints.retain(|_, leader| *leader != attempt);
    }
}

fn lock_or_recover<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The deadline one settle wait may run to: the caller's own budget window,
/// stopped short by the earliest pending attempt's own deadline. A global
/// ceiling shorter than an attempt's declared budget never applies — the
/// five-minute interactive SMB bound and the bounded SFTP connect are the
/// attempt's, not the caller's patience. No attempt is pending → the caller's
/// window is the only bound.
fn settle_deadline(budget: Duration, attempt: Option<Instant>, now: Instant) -> Instant {
    let by_budget = now + budget;
    match attempt {
        Some(deadline) => by_budget.min(deadline),
        None => by_budget,
    }
}

/// Retain one terminal outcome, keeping the **newest** [`MAX_RETAINED_ATTEMPTS`].
///
/// A retry addresses the attempt that just finished, so bounding the history
/// must evict the oldest record, never refuse the new one: dropping the newest
/// would make attempt 129+ invisible while `terminal_attempt` answered
/// `NotFound` for every retry against it. Every real eviction is counted, so
/// the window's `truncated` flag names a dropped outcome rather than the cap
/// merely being reached.
impl AttemptState {
    /// A pending worker appears in more than one map; charge it only once.
    fn resource_count(&self) -> usize {
        self.pending
            .keys()
            .chain(self.folder_retries.keys())
            .chain(self.in_flight.keys())
            .copied()
            .collect::<BTreeSet<_>>()
            .len()
    }
    fn retain(&mut self, outcome: TerminalConnectionAttempt) {
        self.terminal
            .retain(|retained| retained.attempt != outcome.attempt);
        while self.terminal.len() >= MAX_RETAINED_ATTEMPTS {
            self.terminal.remove(0);
            self.terminal_evictions = self.terminal_evictions.saturating_add(1);
        }
        self.terminal.push(outcome);
    }
}

/// Stop only the folder observation. A held provider reports later so its
/// handle remains charged and cannot be replaced before it has been reaped.
fn finish_folder_retry(
    state: &mut AttemptState,
    attempt: u64,
    reason: String,
) -> Option<TerminalConnectionAttempt> {
    let retry = state.folder_retries.remove(&attempt)?;
    let mut terminal = retry.terminal;
    if let Some(folder) = &mut terminal.folder {
        folder.access = Err(reason);
    }
    if let Some(handle) = state.in_flight.get(&attempt) {
        handle.abandoned.store(true, Ordering::Release);
    }
    state.deadlines.remove(&attempt);
    state.endpoints.retain(|_, leader| *leader != attempt);
    state.retain(terminal.clone());
    ConnectionAttempts::bump_registry_generation(state);
    Some(terminal)
}

/// Retire one pending group with the same typed outcome for every remaining
/// subscriber, marking its worker abandoned so a late report only reconciles
/// catalogue truth. The group's endpoint slot is released immediately: no
/// lock is held merely because an OS wait cannot be recalled.
fn retire_group(
    state: &mut AttemptState,
    leader: u64,
    failure: ConnectionAttemptFailure,
    open: ConnectionAttemptOpen,
) {
    let Some(pending) = state.pending.remove(&leader) else {
        return;
    };
    let subscribers = state.subscribers.remove(&leader).unwrap_or_default();
    let in_flight = state.in_flight.contains_key(&leader);
    if let Some(handle) = state.in_flight.get(&leader) {
        handle.abandoned.store(true, Ordering::Release);
    }
    if in_flight {
        state.abandoned.insert(leader);
    }
    state.deadlines.remove(&leader);
    state.groups.retain(|_, current| *current != leader);
    state.endpoints.retain(|_, current| *current != leader);
    for subscriber in subscribers.keys() {
        state.members.remove(subscriber);
        state.retain(TerminalConnectionAttempt {
            attempt: *subscriber,
            generation: pending.generation,
            endpoint: pending.endpoint.clone(),
            action: pending.action,
            stage: pending.stage,
            connection: Err(failure.clone()),
            open,
            save: None,
            save_intent: None,
            folder: None,
            keychain: None,
        });
    }
}

/// The stage an admitted attempt is in the moment it is admitted. The
/// worker's own stage reports refine this, and the terminal record replaces
/// it.
fn initial_stage(endpoint: &ConnectionEndpoint) -> ConnectionAttemptStage {
    match endpoint.kind {
        ConnectionAttemptKind::Sftp | ConnectionAttemptKind::Transfer(_) => {
            ConnectionAttemptStage::VerifyingHost
        }
        ConnectionAttemptKind::Smb => ConnectionAttemptStage::AwaitingOs,
    }
}

/// The public view of one pending group, recomputing the subscriber count so
/// a stored copy can never drift from the subscriber records. `attempt` is the
/// id the caller asked about, which may be any subscriber of the group.
fn pending_view(
    state: &AttemptState,
    leader: u64,
    attempt: u64,
) -> Option<PendingConnectionAttempt> {
    let pending = state.pending.get(&leader)?;
    let mut view = pending.clone();
    view.attempt = attempt;
    view.subscribers = state.subscribers.get(&leader).map_or(0, BTreeMap::len);
    Some(view)
}

/// The exact non-secret context two begins must share before they may reuse
/// one worker: the endpoint/account identity, the auth context and the action.
fn coalesce_key(
    endpoint_name: &str,
    auth: AttemptAuthContext,
    action: ConnectionAttemptAction,
) -> (String, Option<std::path::PathBuf>) {
    (
        format!("{endpoint_name}|{}|{}", action.as_str(), auth.tag()),
        auth.known_hosts_path,
    )
}

/// Canonical identity of the endpoint and account this attempt mutates.
/// Different accounts, start folders or shares are different endpoints; the
/// same endpoint under a different auth context is an incompatible mutation.
fn endpoint_key(endpoint: &ConnectionEndpoint) -> String {
    match endpoint.kind {
        ConnectionAttemptKind::Transfer(p) => crate::locations::transfer_id(
            p,
            &endpoint.username,
            &endpoint.host,
            endpoint.port,
            &endpoint.remote_root,
        ),
        ConnectionAttemptKind::Sftp => format!(
            "sftp://{}@{}:{}#{}",
            endpoint.username, endpoint.host, endpoint.port, endpoint.remote_root
        ),
        ConnectionAttemptKind::Smb => format!("smb://{}/{}", endpoint.host, endpoint.share),
    }
}

/// Map the registry's own refusal onto the typed core error a frontend
/// branches on.
///
/// The three variants that used to be flattened into
/// `InvalidArguments`'s message now carry their own type:
/// [`CoreError::ConnectionAttemptBusy`] for admission overflow,
/// [`CoreError::ConnectionAttemptWindowTooLarge`] for an oversize query, and
/// [`CoreError::ConnectionAttemptNotFound`] for an id that names no live
/// attempt. The rest keep the argument-shape classification, because for them
/// the caller really did send something the endpoint could not use.
pub(crate) fn attempt_core_error(error: ConnectionAttemptError) -> CoreError {
    match error {
        ConnectionAttemptError::Busy { limit } => CoreError::ConnectionAttemptBusy { limit },
        ConnectionAttemptError::WindowTooLarge { requested, max } => {
            CoreError::ConnectionAttemptWindowTooLarge { requested, max }
        }
        ConnectionAttemptError::NotFound { attempt } => {
            CoreError::ConnectionAttemptNotFound { attempt }
        }
        ConnectionAttemptError::WorkerSpawn(reason) => {
            CoreError::ConnectionAttemptWorkerSpawn { reason }
        }
        // A subscriber overflow and an incompatible second mutation of one
        // endpoint are both "this attempt is busy right now", which is the
        // typed condition a caller waits out — not a bad argument. The
        // endpoint case gets its own kind: the registry is not full, so
        // reporting the admission cap would name a limit that was never hit.
        ConnectionAttemptError::SubscriberLimit { attempt, limit } => {
            CoreError::ConnectionAttemptSubscriberLimit { attempt, limit }
        }
        ConnectionAttemptError::EndpointBusy { endpoint } => {
            CoreError::ConnectionAttemptEndpointBusy { endpoint }
        }
    }
}

/// A routed legacy route keeps the typed error its own command id named. An
/// ambiguity is the caller's to answer, so it passes through unchanged.
fn routed_plan_error(args: &ConnectionAttemptBeginArgs, err: CoreError) -> CoreError {
    match err {
        CoreError::AmbiguousMount { .. } => err,
        other => CoreError::InvalidArguments {
            id: args
                .command_id
                .clone()
                .unwrap_or_else(|| "connections.attempt.begin".to_owned()),
            message: other.to_string(),
        },
    }
}

/// The typed refusal an unparseable attempt request earns: the caller's
/// *argument shape* was wrong (missing host, a share on an SMB attempt, a
/// save-only begin with nothing to save), so this keeps the existing
/// `InvalidArguments` classification naming `connections.attempt.begin`.
///
/// Capacity, bounds and unknown-id refusals are **not** routed through here:
/// the caller's arguments were fine in those cases, and they carry their own
/// typed [`CoreError`] variants ([`CoreError::ConnectionAttemptBusy`],
/// [`CoreError::ConnectionAttemptWindowTooLarge`],
/// [`CoreError::ConnectionAttemptNotFound`]) so no frontend has to match a
/// message (frontend-api spec: "a typed bound error occurs without unbounded
/// result allocation").
fn begin_argument_error(command: &str, message: impl Into<String>) -> CoreError {
    CoreError::InvalidArguments {
        id: command.to_owned(),
        message: message.into(),
    }
}

#[cfg(any(test, debug_assertions))]
thread_local! {
    static FORCE_PRODUCTION_HOST_KEY_POLICY: Cell<bool> = const { Cell::new(false) };
}

/// ADR-0037: the insecure host-key bypass is fixture-only. Release builds
/// never honor it; debug/`cfg(test)` builds may (SFTP fixture + product loop).
fn host_key_mode_allows_insecure() -> bool {
    #[cfg(any(test, debug_assertions))]
    {
        if FORCE_PRODUCTION_HOST_KEY_POLICY.with(Cell::get) {
            return false;
        }
    }
    quickthorn_vfs::insecure_accept_any_host_key_permitted()
}

/// Reject `insecure_accept_any_host_key` on a production begin. Fixture
/// builds return the requested value unchanged.
fn apply_insecure_accept_any_host_key(requested: bool, command_id: &str) -> Result<bool> {
    if !requested {
        return Ok(false);
    }
    if host_key_mode_allows_insecure() {
        return Ok(true);
    }
    Err(begin_argument_error(
        command_id,
        "insecure_accept_any_host_key is fixture-only and is rejected in production",
    ))
}

/// Arm the production host-key policy for the current thread. Drop to restore.
#[cfg(test)]
struct ForceProductionHostKeyPolicy;

#[cfg(test)]
impl ForceProductionHostKeyPolicy {
    fn arm() -> Self {
        FORCE_PRODUCTION_HOST_KEY_POLICY.with(|cell| cell.set(true));
        Self
    }
}

#[cfg(test)]
impl Drop for ForceProductionHostKeyPolicy {
    fn drop(&mut self) {
        FORCE_PRODUCTION_HOST_KEY_POLICY.with(|cell| cell.set(false));
    }
}

/// The wire-local argument for `connections.attempt.begin`.
///
/// `attempt` is caller-named (the `locations.browse_shares request_id` idiom).
/// `password` is a secret-bearing command field only: it never appears in a
/// snapshot, a log line or an error — [`Debug`] renders it redacted, the same
/// convention [`crate::command::LocationsConnectArgs`] and
/// [`quickthorn_vfs::SftpConnectOptions`] use.
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
pub struct ConnectionAttemptBeginArgs {
    #[serde(flatten)]
    pub transport: quickthorn_api::RemoteFields,
    /// Caller-named attempt id.
    pub attempt: u64,
    /// `"connect_and_open"` (default) or `"save_only"`.
    #[serde(default)]
    pub action: Option<String>,
    /// `"sftp"` or `"smb"`.
    pub kind: String,
    /// Hostname or IP.
    pub host: String,
    /// TCP port (SFTP; defaults to 22).
    #[serde(default)]
    pub port: Option<u16>,
    /// SFTP username.
    #[serde(default)]
    pub username: Option<String>,
    /// Session password, or the key file's passphrase when `auth` is `key`.
    /// Secret; never echoed.
    #[serde(default)]
    pub password: Option<String>,
    /// SFTP sign-in method: `password` (default), `key` or `agent`.
    #[serde(default)]
    pub auth: quickthorn_api::SftpAuthMethod,
    /// Private key file path; required when `auth` is `key`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_file: Option<String>,
    /// SFTP start folder (defaults to `/`).
    #[serde(default)]
    pub remote_root: Option<String>,
    /// SMB share name.
    #[serde(default)]
    pub share: Option<String>,
    /// Pane whose tab should be opened once the endpoint connects.
    #[serde(default)]
    pub pane: Option<PaneSide>,
    /// Explicit consent to write the password to the keychain, only after a
    /// successful authentication.
    #[serde(default)]
    pub store_secret: bool,
    /// Learn an unknown host key (OpenSSH accept-new).
    #[serde(default)]
    pub accept_new_host_key: bool,
    /// Accept any server host key (fixture / e2e only; rejected in production).
    #[serde(default)]
    pub insecure_accept_any_host_key: bool,
    /// Shortcut to persist once the endpoint connected.
    #[serde(default)]
    pub save: Option<ConnectionAttemptSaveIntent>,
    /// Internal: a legacy route that must skip the OS round trip when the
    /// exact mount is already listed (`assisted-network-mount`: "If a network
    /// Location already correlates to that host/share … it MUST NOT start a
    /// mount"). Wire callers leave this false: a `begin` is a real attempt.
    #[serde(skip)]
    pub(super) reuse_listed: bool,
    /// Internal: the command id a legacy route's plan/miss errors name.
    #[serde(skip)]
    pub(super) command_id: Option<String>,
    /// Internal: OpenSSH-format known_hosts path for an SFTP route. The wire
    /// `connections.attempt.begin` cannot supply it; admission resolves the
    /// host-owned default. Legacy routes may supply an internal override.
    #[serde(skip)]
    pub(super) known_hosts_path: Option<std::path::PathBuf>,
    /// Internal: project this attempt's result into the legacy SMB assist
    /// surface (`OpenOutcome` / `Query::OpenOutcomes`).
    #[serde(skip)]
    pub(super) report_open: bool,
    /// Internal: a saved record's nickname label for the registered SFTP
    /// Location. The legacy saved-connect route threads it through here; the
    /// wire `connections.attempt.begin` leaves it `None`.
    #[serde(skip)]
    pub(super) label: Option<String>,
}

/// Secret-free rendering, so a diagnostic, a log line or a panic message can
/// never carry the session password.
impl std::fmt::Debug for ConnectionAttemptBeginArgs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectionAttemptBeginArgs")
            .field("attempt", &self.attempt)
            .field("action", &self.action)
            .field("kind", &self.kind)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .field("auth", &self.auth)
            .field("key_file", &self.key_file)
            .field("remote_root", &self.remote_root)
            .field("share", &self.share)
            .field("pane", &self.pane)
            .field("store_secret", &self.store_secret)
            .field("accept_new_host_key", &self.accept_new_host_key)
            .field(
                "insecure_accept_any_host_key",
                &self.insecure_accept_any_host_key,
            )
            .field("save", &self.save)
            .field("reuse_listed", &self.reuse_listed)
            .field("command_id", &self.command_id)
            .field("known_hosts_path", &self.known_hosts_path)
            .field("report_open", &self.report_open)
            .field("label", &self.label)
            .finish()
    }
}

/// The wire-local argument for `connections.attempt.cancel`.
#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
pub struct ConnectionAttemptCancelArgs {
    /// Attempt id to stop.
    pub attempt: u64,
}

/// The wire-local argument for `connections.attempt.open`.
#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
pub struct ConnectionAttemptOpenArgs {
    /// Attempt id whose connected location should be opened.
    pub attempt: u64,
}

/// The wire-local argument for `connections.attempt.retry_save`,
/// `connections.attempt.retry_open` and `connections.attempt.retry_listing`.
#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
pub struct ConnectionAttemptRetryArgs {
    /// Attempt whose failed half should be retried.
    pub attempt: u64,
}

/// The wire-local argument for `connections.attempt.retry_keychain`. The
/// consent is explicit on every retry; a retry never inherits it.
#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
pub struct ConnectionAttemptKeychainArgs {
    /// Attempt whose successful sign-in should be stored.
    pub attempt: u64,
    /// Explicit consent to write the credential.
    pub store_secret: bool,
}

/// The shortcut one subscriber asked to persist once the endpoint connected.
#[derive(
    Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
pub struct ConnectionAttemptSaveIntent {
    /// Nickname to claim.
    pub nickname: String,
    /// `"sftp"` or `"smb"`; defaults to the attempt's own kind.
    #[serde(default)]
    pub kind: Option<String>,
    /// Hostname or IP.
    pub host: String,
    /// TCP port.
    #[serde(default)]
    pub port: Option<u16>,
    /// SFTP username.
    #[serde(default)]
    pub username: Option<String>,
    /// SFTP start folder.
    #[serde(default)]
    pub remote_root: Option<String>,
    /// SMB share name.
    #[serde(default)]
    pub share: Option<String>,
    /// Startup choice for the persisted record.
    #[serde(default)]
    pub auto_reconnect: bool,
}

impl ConnectionAttemptSaveIntent {
    fn into_saved(self, kind: ConnectionKind, auth: SavedAuth) -> SavedConnection {
        SavedConnection {
            id: String::new(),
            nickname: self.nickname,
            kind,
            host: self.host,
            port: self.port.unwrap_or(0),
            username: self.username.unwrap_or_default(),
            remote_root: self.remote_root,
            share: self.share,
            auto_reconnect: self.auto_reconnect,
            auth,
        }
    }
}

/// Apply every completion that has arrived, under the workspace lock, and
/// report the ids that connected.
fn reconcile_resolved(ws: &mut Workspace, applied: Vec<AppliedCompletion>) -> usize {
    let mut count = 0;
    for completion in applied {
        if let AppliedVerdict::FolderRetry(attempt) = completion.verdict {
            let AttemptDone::FolderListed(access) = completion.done else {
                continue;
            };
            let retry = {
                let mut state = lock_or_recover(&ws.connection_attempts.state);
                if state
                    .folder_retries
                    .get(&attempt)
                    .is_none_or(|retry| retry.terminal.generation != completion.generation)
                {
                    continue;
                }
                let Some(retry) = state.folder_retries.remove(&attempt) else {
                    continue;
                };
                state.endpoints.retain(|_, leader| *leader != attempt);
                retry
            };
            let mount = VPath::from_os_path(&retry.location.root).ok();
            let same_mount = ws
                .list_locations(false)
                .iter()
                .any(|location| location == &retry.location)
                && ws.remote_route_identities.get(&retry.location.id) == retry.identity.as_ref()
                && mount
                    .and_then(|mount| ws.mounts.resolve(&mount).ok())
                    .is_some_and(|(provider, target)| {
                        Arc::ptr_eq(&provider, &retry.provider) && target == retry.target
                    });
            let mut terminal = retry.terminal;
            if let Some(folder) = &mut terminal.folder {
                folder.access = if same_mount {
                    access
                } else {
                    Err(
                        "the mounted folder changed during the listing retry; retry explicitly"
                            .to_owned(),
                    )
                };
            }
            ws.connection_attempts.retain_terminal(terminal);
            count += 1;
            continue;
        }
        if matches!(completion.verdict, AppliedVerdict::Abandoned) {
            // The attempt is cancelled: nothing is registered and nothing is
            // navigated, but the platform may have mounted the share anyway.
            // Re-reading the listing is what keeps the catalogue truthful —
            // design.md decision 3, "a late mount can enter the catalogue but
            // must not hijack a moved/closed tab".
            let _ = ws.drives.refresh();
            continue;
        }
        if apply_attempt_completion(ws, completion).is_some() {
            count += 1;
        }
    }
    count
}

/// The typed refusal an attempt outcome means for the command that asked.
pub(super) fn attempt_failure_core_error(failure: &ConnectionAttemptFailure) -> CoreError {
    match failure {
        ConnectionAttemptFailure::CredentialsRequired { account } => {
            CoreError::CredentialMissing(account.clone())
        }
        ConnectionAttemptFailure::Provider(message)
        | ConnectionAttemptFailure::OsMount(message) => CoreError::Vfs(quickthorn_vfs::VfsError::Other {
            message: message.clone(),
        }),
        ConnectionAttemptFailure::ProviderTyped(err) => CoreError::Vfs(err.clone()),
        ConnectionAttemptFailure::OsMountMissing { host, share, command } => {
            smb_share_did_not_appear(
                command.as_deref().unwrap_or("connections.attempt"),
                host,
                share,
            )
        }
        ConnectionAttemptFailure::AmbiguousMount {
            host,
            share,
            candidates,
        } => CoreError::AmbiguousMount {
            host: host.clone(),
            share: share.clone(),
            candidates: candidates.clone(),
        },
        ConnectionAttemptFailure::NotConnected => {
            begin_argument_error(
                "connections.attempt.open",
                "the connection attempt never tried to connect",
            )
        }
        ConnectionAttemptFailure::Cancelled => {
            begin_argument_error(
                "connections.attempt.open",
                "the connection attempt was cancelled before it finished",
            )
        }
        ConnectionAttemptFailure::Deadline => begin_argument_error(
            "connections.attempt.open",
            "the connection attempt did not finish within its deadline; it was stopped and its late result will not navigate",
        ),
    }
}

/// One finished attempt, applied under the workspace lock, then fanned out to
/// every subscriber that shared its transport.
fn apply_attempt_completion(ws: &mut Workspace, completion: AppliedCompletion) -> Option<String> {
    let endpoint = completion.endpoint.clone()?;
    // The action the attempt was admitted with, projected onto every terminal
    // record it settles — a Save-only attempt must never read as a connect.
    let action = completion.action;
    let mut credential = None;
    let mut folder_probe: Option<ConnectionAttemptFolder> = None;
    let connected: std::result::Result<String, ConnectionAttemptFailure> = match completion.done {
        AttemptDone::Connected { attempt, folder } => {
            let ConnectedAttempt {
                location,
                provider,
                identity,
                credential: secret,
            } = *attempt;
            credential = secret;
            folder_probe = folder;
            let id = location.id.clone();
            match ws.register_remote(location, provider) {
                Ok(()) => {
                    ws.remote_route_identities.insert(id.clone(), identity);
                    Ok(id)
                }
                Err(err) => Err(ConnectionAttemptFailure::Provider(err.to_string())),
            }
        }
        AttemptDone::MountAttempted {
            opener,
            direct_root,
        } => connect_attempt_smb(
            ws,
            &endpoint,
            opener.as_ref().err().map(ToString::to_string),
            direct_root,
        ),
        AttemptDone::Failed(failure) => Err(failure),
        AttemptDone::Abandoned | AttemptDone::FolderListed(_) => return None,
    };

    // Explicit consent belongs to a subscriber, not to the shared transport:
    // the credential is written at most once, after the endpoint really
    // connected, and the outcome is reported only to the subscribers that
    // asked for it. A denied save never invalidates the mount that connected.
    let consented = connected.is_ok()
        && completion
            .subscribers
            .iter()
            .any(|(_, subscriber)| subscriber.store_secret);
    if connected.is_ok() {
        // Hold the credential the session authenticated with, so a retry
        // stores the password the caller actually supplied instead of one
        // re-read from a store whose first write is exactly what failed. It is
        // written only on an explicit-consent retry, and dropped together with
        // the terminal record it belongs to.
        if let Some((account, secret)) = &credential {
            for (subscriber, _) in &completion.subscribers {
                ws.connection_attempts
                    .hold_secret(*subscriber, account.clone(), secret.clone());
            }
        }
    }
    let keychain = if consented {
        Some(match &credential {
            Some((account, secret)) => ws
                .credentials
                .set(endpoint.kind.connection_kind().service(), account, secret)
                .map_err(|err| err.to_string()),
            None => Err("the endpoint connected without a credential to store".to_owned()),
        })
    } else {
        None
    };
    let resolved = connected.as_ref().ok().cloned();
    // Task 3.1: reopen every Unavailable tab whose retained identity is
    // THIS EXACT endpoint, across both panes — including a silent
    // auto-reconnect completion with no captured `OpenIntent` at all (the
    // ordinary startup case). No provider I/O of its own: it only replays
    // the already-computed connect, exactly like `navigate_tab` does for a
    // captured-intent open a few lines below.
    if let Some(id) = resolved.as_deref() {
        super::open_system::reconnect_unavailable_tabs_for(ws, id);
    }
    // The folder half is the worker's own pre-computed result: the probe is
    // provider I/O and never runs here, under the workspace lock.
    let folder = match resolved.as_deref() {
        Some(id) => folder_probe.map(|probe| probe.with_location(id)),
        None => None,
    };
    let mut terminals = Vec::with_capacity(completion.subscribers.len());
    for (subscriber, record) in completion.subscribers {
        let save_intent = record.save;
        let save = save_intent.as_ref().map(|intent| {
            if connected.is_ok() {
                persist_attempt_shortcut(ws, intent.clone())
            } else {
                Err("the endpoint did not connect; no shortcut was saved".to_owned())
            }
        });
        let open = match resolved.as_deref() {
            Some(id) => open_attempt_location(ws, id, record.intent),
            None => ConnectionAttemptOpen::NotConnected,
        };
        if endpoint.report_open {
            ws.project_assist_outcome(&endpoint, record.intent, &connected, open);
        }
        terminals.push(TerminalConnectionAttempt {
            attempt: subscriber,
            generation: completion.generation,
            endpoint: endpoint.clone(),
            action,
            stage: ConnectionAttemptStage::Finished,
            connection: connected.clone(),
            open,
            save,
            save_intent,
            folder: record.intent.and(folder.clone()),
            keychain: if record.store_secret {
                keychain.clone()
            } else {
                None
            },
        });
    }
    // Every subscriber of a coalesced attempt is retained before the held
    // credentials are pruned: the shared transport is one, but each subscriber
    // owns its own live credential for its own consent retry.
    ws.connection_attempts.retain_terminals(terminals);
    resolved
}

/// The SFTP connect an attempt worker runs: the injectable seam that lets a
/// test drive a bounded connect without a live server — a counting provider, a
/// delayed success or a typed failure — while production always runs
/// [`SftpProvider::connect`].
#[derive(Clone)]
pub(crate) struct StubSftpConnector(
    Arc<
        dyn Fn(SftpConnectOptions) -> quickthorn_vfs::Result<Box<dyn VfsProvider + Send + Sync>>
            + Send
            + Sync,
    >,
    /// The host check run before a password is asked for. A wrapped test
    /// connect has no server to check, so only production verifies.
    fn(&SftpConnectOptions) -> quickthorn_vfs::Result<()>,
);

impl std::fmt::Debug for StubSftpConnector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StubSftpConnector")
    }
}

impl StubSftpConnector {
    /// The production connector.
    pub(crate) fn connect(
        options: SftpConnectOptions,
    ) -> quickthorn_vfs::Result<Box<dyn VfsProvider + Send + Sync>> {
        SftpProvider::connect(options)
            .map(|provider| Box::new(provider) as Box<dyn VfsProvider + Send + Sync>)
    }

    /// Wrap any connect function of the same shape.
    #[cfg(test)]
    pub(crate) fn new(
        connect: impl Fn(SftpConnectOptions) -> quickthorn_vfs::Result<Box<dyn VfsProvider + Send + Sync>>
            + Send
            + Sync
            + 'static,
    ) -> Self {
        Self(Arc::new(connect), |_| Ok(()))
    }

    /// The production connector: a real connect and a real host check.
    pub(crate) fn production() -> Self {
        Self(Arc::new(Self::connect), quickthorn_vfs::verify_sftp_host)
    }

    fn verify_host(&self, options: &SftpConnectOptions) -> quickthorn_vfs::Result<()> {
        (self.1)(options)
    }

    fn connect_with(
        &self,
        options: SftpConnectOptions,
    ) -> quickthorn_vfs::Result<Box<dyn VfsProvider + Send + Sync>> {
        (self.0)(options)
    }
}

/// Read the folder a captured pane asked for. A denied folder is a folder
/// failure with its own reason; it never reclassifies the connected endpoint.
///
/// Provider I/O: called only from the attempt worker, never from the
/// completion path that runs under the workspace lock.
fn probe_attempt_folder(
    provider: &Arc<dyn VfsProvider + Send + Sync>,
    location: &str,
    root: &str,
) -> ConnectionAttemptFolder {
    let target = VPath::parse(root).unwrap_or_else(|_| VPath::root());
    ConnectionAttemptFolder {
        location: location.to_owned(),
        root: root.to_owned(),
        access: provider
            .metadata(&target)
            .map(|_| ())
            .map_err(|err| err.to_string()),
    }
}

/// Open the location a connected attempt produced, honoring the captured
/// intent. A moved, closed or superseded tab is left alone.
fn open_attempt_location(
    ws: &mut Workspace,
    id: &str,
    intent: Option<OpenIntent>,
) -> ConnectionAttemptOpen {
    let Some(intent) = intent else {
        return ConnectionAttemptOpen::NotRequested;
    };
    match ws.navigate_captured_open(intent, id) {
        Ok(true) => ConnectionAttemptOpen::Navigated,
        Ok(false) | Err(_) => ConnectionAttemptOpen::IntentStale,
    }
}

/// Locate the mount an SMB attempt produced after its bounded OS wait.
fn connect_attempt_smb(
    ws: &mut Workspace,
    endpoint: &ConnectionEndpoint,
    opener_error: Option<String>,
    direct_root: Option<std::path::PathBuf>,
) -> std::result::Result<String, ConnectionAttemptFailure> {
    let host = endpoint.host.as_str();
    let share = endpoint.share.as_str();
    // The mount may have landed at any point during the bounded OS wait, so
    // the listing is re-probed here, directly before it is matched — not from
    // a snapshot taken when the attempt started.
    let resolved = ws.resolve_smb_listing_after_attempt(host, share);
    match resolved {
        Ok(Some(id)) => Ok(id),
        // Several instances are a question, not a guess: the typed ambiguity
        // with every candidate intact is what the caller answers.
        Ok(None) => {
            if opener_error.is_none() {
                if let Some(unc_root) = direct_root {
                    if let Some(location) = crate::Location::smb_unc(host, share) {
                        let id = location.id.clone();
                        let provider: Arc<dyn VfsProvider + Send + Sync> =
                            Arc::new(quickthorn_vfs::LocalProvider::new(unc_root));
                        if let Err(err) = ws.register_remote(location, provider) {
                            return Err(ConnectionAttemptFailure::Provider(err.to_string()));
                        }
                        return Ok(id);
                    }
                }
            }
            Err(match opener_error {
                Some(reason) => ConnectionAttemptFailure::OsMount(reason),
                None => ConnectionAttemptFailure::OsMountMissing {
                    host: host.to_owned(),
                    share: share.to_owned(),
                    command: endpoint.command_id.clone(),
                },
            })
        }
        Err(err) => match err {
            CoreError::AmbiguousMount {
                host,
                share,
                candidates,
            } => Err(ConnectionAttemptFailure::AmbiguousMount {
                host,
                share,
                candidates,
            }),
            other => Err(ConnectionAttemptFailure::Provider(other.to_string())),
        },
    }
}

/// Persist a shortcut a subscriber asked to save. A denied save is a separate
/// outcome: it never invalidates the connection or its mount.
fn persist_attempt_shortcut(
    ws: &Workspace,
    intent: SavedConnection,
) -> std::result::Result<String, String> {
    match ws.connection_store.as_ref() {
        Some(_) => ws
            .save_connection(intent)
            .map(|()| "saved".to_owned())
            .map_err(|err| err.to_string()),
        None => Err("no connection store configured".to_owned()),
    }
}

impl Workspace {
    /// Borrow the bounded attempt registry.
    #[must_use]
    pub fn connection_attempts(&self) -> &ConnectionAttempts {
        &self.connection_attempts
    }

    /// The stable record id a nickname currently addresses, read from the
    /// connections store.
    ///
    /// `None` when no store is attached or the nickname is absent — the
    /// attempt query reports the save half as successful with no id rather than
    /// inventing one, because the store, not this workspace, owns record
    /// identity.
    #[must_use]
    pub fn saved_shortcut_id(&self, nickname: &str) -> Option<String> {
        self.connection_store
            .as_ref()
            .and_then(|store| store.get(nickname).ok())
            .map(|record| record.id)
    }

    /// Publish the current attempt-registry generation as an invalidating
    /// event, when a listener exists.
    ///
    /// Invalidation-shaped: the payload is the generation, so a consumer that
    /// missed it recovers by re-reading `Query::ConnectionAttempts` /
    /// `Query::ConnectionAttempt`. Call it only when the registry really
    /// changed — a consumer implementing the documented recovery does a read,
    /// so publishing on an unchanged read would make read → event → read spin
    /// forever. A bare workspace (tests, or a headless caller that never
    /// subscribed) simply drops it — see [`Self::global_event_sender`].
    pub(crate) fn publish_attempts_changed(&self) {
        let generation = self.connection_attempts.generation();
        let _ = self
            .global_event_sender()
            .send(crate::workspace::TaggedEvent::ConnectionAttemptsChanged { generation });
    }

    /// Mint the id a legacy route's coordinator attempt runs under. The
    /// assist, saved-connect and auto-reconnect commands name no attempt, so
    /// core supplies one from the namespace reserved for routed attempts
    /// ([`ROUTED_ATTEMPT_BASE`]); a caller-named wire id can never reach it,
    /// so the two namespaces cannot alias in the retained records.
    pub(super) fn next_routed_attempt(&mut self) -> u64 {
        let attempt = self.next_routed_attempt;
        self.next_routed_attempt = self.next_routed_attempt.saturating_add(1);
        attempt
    }

    /// `connections.attempt.begin`: admit one attempt, start its worker, and
    /// return — for **every** kind. Provider/OS work runs outside the
    /// workspace lock, and this command never waits for it: the host observes
    /// the result through [`Self::take_attempt_completions`] /
    /// [`Self::settle_pending_attempts`] (and, from group 4, the attempt
    /// query). A caller that needs the answer inline uses one of the legacy
    /// synchronous routes below, which await within the attempt's own bound.
    ///
    /// A begin whose exact endpoint/account/auth context/action already has
    /// work in flight joins that work as one more subscriber instead of
    /// starting a second worker, and reports the shared generation.
    ///
    /// Returns the attempt's generation.
    ///
    /// # Errors
    /// [`CoreError::InvalidArguments`] for an unparseable endpoint, one of the
    /// typed admission bounds ([`ConnectionAttemptError`]), a caller-named id
    /// inside the routed namespace ([`ROUTED_ATTEMPT_BASE`]), or a refused
    /// worker thread.
    pub fn begin_connection_attempt(&mut self, args: ConnectionAttemptBeginArgs) -> Result<u64> {
        self.begin_prepared_attempt(args, false, true, false, false, None)
    }

    /// The shared coordinator entry point every legacy synchronous route uses
    /// (`locations.connect`, `locations.open_smb_assist`, `connections.connect`
    /// on a saved record, auto-reconnect): it admits through the same registry,
    /// awaits the same bounded completion, and reports the same typed outcome a
    /// `connections.attempt.begin` caller sees, so the product keeps **one**
    /// connection lifecycle rather than a second. (`connections.save` persists
    /// a shortcut without connecting, and no `Run` handler routes through the
    /// coordinator; neither is a route here.)
    ///
    /// `reuse_listed` preserves the assisted-mount rule that an endpoint whose
    /// exact mount is already listed is opened without starting the OS round
    /// trip. `await_sftp` keeps the route that has no completion pass of its
    /// own (`locations.connect`) synchronous for its bounded provider connect,
    /// inside the attempt's own SFTP budget.
    pub(super) fn begin_routed_attempt(
        &mut self,
        args: ConnectionAttemptBeginArgs,
        reuse_listed: bool,
        await_sftp: bool,
    ) -> Result<u64> {
        self.begin_prepared_attempt(args, reuse_listed, false, true, await_sftp, None)
    }

    /// The SMB auto-reconnect variant of [`Self::begin_routed_attempt`]: the
    /// same admission and typed outcome, but the attempt carries the short
    /// silent handoff bound. Auto-reconnect runs inside `Workspace::restore`, so
    /// its opener must not inherit stdio and wait on an interactive credential
    /// prompt; `handoff_budget` is used for both the attempt's deadline and the
    /// worker's `invoke_wait`.
    pub(super) fn begin_routed_attempt_with_handoff(
        &mut self,
        args: ConnectionAttemptBeginArgs,
        reuse_listed: bool,
        await_sftp: bool,
        handoff_budget: Duration,
    ) -> Result<u64> {
        self.begin_prepared_attempt(
            args,
            reuse_listed,
            false,
            true,
            await_sftp,
            Some(handoff_budget),
        )
    }

    /// Admit a routed attempt with NO inline wait at all — not even the one
    /// `begin_routed_attempt`/`begin_routed_attempt_with_handoff` fall into
    /// for a paneless SMB request (`await_completion` is hardcoded `true`
    /// there because their only existing callers, `connect_saved`/
    /// `connect_saved_smb` → `routed_connect_id`, always intend to wait
    /// right after anyway).
    ///
    /// workspace-network-recovery task 3.1: [`Workspace::begin_auto_reconnect`]
    /// reads every admitted attempt's terminal outcome back later, off this
    /// call entirely, through [`Workspace::poll_auto_reconnect`] — an inline
    /// wait here (even SMB's short silent handoff bound) would put local
    /// startup readiness right back on the remote attempt's clock, undoing
    /// the whole point of scheduling it.
    ///
    /// Returns the same [`Admission`] generation `begin_routed_attempt`
    /// does — callers that need the CALLER-NAMED attempt id use the
    /// `args.attempt` they minted before calling this, same as
    /// `routed_connect_id` already does for its own addressed wait.
    pub(super) fn begin_routed_attempt_unawaited(
        &mut self,
        args: ConnectionAttemptBeginArgs,
        reuse_listed: bool,
        handoff_budget: Option<Duration>,
    ) -> Result<u64> {
        self.begin_prepared_attempt(args, reuse_listed, false, false, false, handoff_budget)
    }

    /// Admit an attempt and start its worker, without waiting for provider or
    /// OS work. The routed entry point continues with [`Self::await_routed_attempt`]
    /// when its legacy caller asked for an inline answer; the wire
    /// `connections.attempt.begin` never does.
    fn begin_prepared_attempt(
        &mut self,
        mut args: ConnectionAttemptBeginArgs,
        reuse_listed: bool,
        wire_id: bool,
        await_completion: bool,
        await_sftp: bool,
        handoff_budget: Option<Duration>,
    ) -> Result<u64> {
        args.reuse_listed |= reuse_listed;
        let command_id = args
            .command_id
            .as_deref()
            .unwrap_or("connections.attempt.begin");
        args.insecure_accept_any_host_key =
            apply_insecure_accept_any_host_key(args.insecure_accept_any_host_key, command_id)?;
        if wire_id && args.attempt >= ROUTED_ATTEMPT_BASE {
            return Err(begin_argument_error(
                "connections.attempt.begin",
                format!(
                    "connection attempt id {} is reserved for core-minted routed attempts; use an id below {ROUTED_ATTEMPT_BASE}",
                    args.attempt
                ),
            ));
        }
        let kind = match ConnectionKind::with_fields(&args.kind, &args.transport)? {
            ConnectionKind::Transfer(p) => {
                if let Some(base) = args.transport.base_path.take() {
                    args.remote_root = Some(base);
                }
                crate::connections::validate_transfer(
                    args.host.trim(),
                    args.username.as_deref().unwrap_or_default(),
                    args.remote_root.as_deref().unwrap_or("/"),
                    args.auth != quickthorn_api::SftpAuthMethod::Password
                        || args.key_file.is_some()
                        || args.share.is_some()
                        || args.port == Some(0),
                )?;
                args.port = Some(args.port.unwrap_or_else(|| p.default_port()));
                ConnectionAttemptKind::Transfer(p)
            }
            _ => ConnectionAttemptKind::from_wire(&args.kind)?,
        };
        if kind == ConnectionAttemptKind::Sftp && args.known_hosts_path.is_none() {
            args.known_hosts_path = self.connection_known_hosts_path().map(ToOwned::to_owned);
        }
        let action = match &args.action {
            Some(raw) => ConnectionAttemptAction::from_wire(raw)?,
            None => ConnectionAttemptAction::ConnectAndOpen,
        };
        let endpoint = endpoint_from_args(kind, &args, handoff_budget)?;
        let auth = AttemptAuthContext::from_args(&args);
        // The shortcut signs in the way this attempt does.
        let saved_auth = SavedAuth::from_wire(args.auth, args.key_file.clone())?;
        let save_intent = args.save.clone().map(|save| {
            if let ConnectionAttemptKind::Transfer(_) = kind {
                let mut record = save.into_saved(kind.connection_kind(), saved_auth.clone());
                record.host = endpoint.host.clone();
                record.username = endpoint.username.clone();
                record.port = endpoint.port;
                record.remote_root = Some(endpoint.remote_root.clone());
                return record;
            }
            let saved_kind = save
                .kind
                .as_deref()
                .and_then(|raw| ConnectionKind::parse(raw).ok())
                .unwrap_or_else(|| kind.connection_kind());
            save.into_saved(saved_kind, saved_auth.clone())
        });
        // Save only is persistence with no connection: it is admitted and
        // settled here, spawns no worker and never touches a pane.
        if action == ConnectionAttemptAction::SaveOnly {
            let save_intent = save_intent.ok_or_else(|| {
                begin_argument_error(
                    "connections.attempt.begin",
                    "a Save only request needs a shortcut to persist",
                )
            })?;
            let reservation = self
                .connection_attempts
                .admit(
                    args.attempt,
                    endpoint.clone(),
                    action,
                    auth,
                    None,
                    Some(save_intent.clone()),
                    false,
                )
                .map_err(attempt_core_error)?;
            let generation = match reservation {
                Admission::Started(work) => work.generation,
                Admission::Joined { generation } => generation,
            };
            self.finish_attempt_locally(
                args.attempt,
                generation,
                endpoint,
                action,
                save_intent,
                ConnectionAttemptFailure::NotConnected,
            );
            return Ok(generation);
        }
        // A legacy route that must skip the OS round trip when the exact
        // mount is already listed (`assisted-network-mount`: "If a network
        // Location already correlates to that host/share … it MUST NOT start
        // a mount"). This is the coordinator's own capture/guard path, not a
        // second lifecycle: the retained record still carries the connection,
        // the captured open and the folder half, and nothing is spawned.
        if args.reuse_listed && action == ConnectionAttemptAction::ConnectAndOpen {
            if let Some(id) = self
                .resolve_listed_smb_location(&endpoint.host, &endpoint.share)
                .map_err(|err| routed_plan_error(&args, err))?
            {
                let generation = self.connection_attempts.reserve_generation();
                let intent = args.pane.map(|pane| self.capture_open_intent(pane));
                let open = open_attempt_location(self, &id, intent);
                if endpoint.report_open {
                    self.project_assist_outcome(&endpoint, intent, &Ok(id.clone()), open);
                }
                self.connection_attempts
                    .retain_terminal(TerminalConnectionAttempt {
                        attempt: args.attempt,
                        generation,
                        endpoint,
                        action,
                        stage: ConnectionAttemptStage::Finished,
                        connection: Ok(id),
                        open,
                        save: None,
                        save_intent: None,
                        folder: None,
                        keychain: None,
                    });
                return Ok(generation);
            }
        }
        let intent = args.pane.map(|pane| self.capture_open_intent(pane));
        let awaited_endpoint = endpoint.clone();
        let generation = match self
            .connection_attempts
            .admit(
                args.attempt,
                endpoint,
                action,
                auth,
                intent,
                save_intent,
                args.store_secret,
            )
            .map_err(attempt_core_error)?
        {
            // A compatible begin shares the transport already running: its
            // own intent, save choice and consent are recorded, and its
            // terminal outcome lands with the shared result. A routed caller
            // still awaits the shared attempt it joined, below.
            Admission::Joined { generation } => generation,
            Admission::Started(work) => {
                let opener = Arc::clone(&self.system_opener);
                let credentials = Arc::clone(&self.credentials);
                let tx = self.connection_attempts.tx.clone();
                let events = self.global_event_sender();
                let drive_state = self.discovered_locations.clone();
                let request = SftpConnectOptions {
                    host: args.host.trim().to_owned(),
                    port: args.port.unwrap_or(22),
                    username: args.username.clone().unwrap_or_default(),
                    auth: match args.auth {
                        quickthorn_api::SftpAuthMethod::Password => {
                            quickthorn_vfs::SftpAuth::Password(
                                args.password.clone().unwrap_or_default(),
                            )
                        }
                        quickthorn_api::SftpAuthMethod::Key => quickthorn_vfs::SftpAuth::KeyFile {
                            path: args.key_file.clone().unwrap_or_default().into(),
                            passphrase: args.password.clone().filter(|s| !s.is_empty()),
                        },
                        quickthorn_api::SftpAuthMethod::Agent => {
                            quickthorn_vfs::SftpAuth::Agent { socket: None }
                        }
                    },
                    remote_root: args.remote_root.clone().unwrap_or_else(|| "/".to_owned()),
                    insecure_accept_any_host_key: args.insecure_accept_any_host_key,
                    accept_new_host_key: args.accept_new_host_key,
                    known_hosts_path: args.known_hosts_path.clone(),
                };
                let sftp = Arc::clone(&self.sftp_connector);
                let attempt = work.attempt;
                let generation = work.generation;
                let worker_endpoint = work.endpoint.clone();
                let abandoned = Arc::clone(&work.handle.abandoned);
                let worker = thread::Builder::new()
                    .name("quickthorn-connection-attempt".to_owned())
                    .spawn(move || {
                        run_attempt(
                            &tx,
                            attempt,
                            generation,
                            worker_endpoint,
                            request,
                            opener,
                            credentials,
                            sftp,
                            abandoned,
                        );
                        // Queue the completion before publishing, so a consumer
                        // that reacts to the invalidation finds it already
                        // waiting.
                        drive_state.publish_invalidation(&events);
                    })
                    .map_err(|err| {
                        attempt_core_error(ConnectionAttemptError::WorkerSpawn(err.to_string()))
                    })?;
                self.connection_attempts.adopt(&work, worker);
                generation
            }
        };

        // The command returns here: admitted and running, nothing waited on.
        //
        // A routed legacy caller that asked for an inline answer awaits its
        // own attempt — outside the workspace lock, within that attempt's own
        // bounded wait. `locations.connect` is synchronous for its bounded
        // provider connect (`await_sftp`); an SMB attempt with a captured pane
        // returns at admission, because the OS may hold its dialog for the
        // whole interactive bound and the captured pane is navigated later by
        // the completion pass. Only an SMB route with no pane to navigate
        // waits without an explicit flag, because nothing else can report its
        // answer.
        let inline_wait = await_completion
            && match awaited_endpoint.kind {
                ConnectionAttemptKind::Sftp | ConnectionAttemptKind::Transfer(_) => await_sftp,
                ConnectionAttemptKind::Smb => args.pane.is_none(),
            };
        if inline_wait {
            self.await_routed_attempt(&awaited_endpoint, args.attempt)?;
        }
        Ok(generation)
    }

    /// Await one admitted routed attempt's bounded completion and report the
    /// typed outcome its legacy caller expects.
    ///
    /// Waits within the attempt's own [`ConnectionAttemptKind::budget`] — the
    /// five-minute interactive SMB bound, or one bounded SFTP connect — never a
    /// shorter global ceiling. A joined subscriber awaits the shared attempt it
    /// is part of.
    ///
    /// The failure mapping is the caller surface's own, never a flattened
    /// default: an assist route keeps its opener/miss error
    /// ([`super::open_system::assist_attempt_error`]), exactly as it would if
    /// the caller had read the retained record itself.
    ///
    /// # Errors
    /// The typed failure the attempt itself reported, or a typed refusal when
    /// the attempt finished without an outcome.
    fn await_routed_attempt(&mut self, endpoint: &ConnectionEndpoint, attempt: u64) -> Result<()> {
        let terminal = self.wait_routed_attempt(attempt).ok_or_else(|| {
            CoreError::Ops("the routed connection reported no outcome".to_owned())
        })?;
        match terminal.connection {
            Ok(_) => Ok(()),
            Err(failure) if endpoint.report_open => {
                Err(super::open_system::assist_attempt_error(&failure))
            }
            Err(failure) => Err(attempt_failure_core_error(&failure)),
        }
    }

    /// Await one addressed routed attempt within **its own** recorded bound and
    /// report its retained terminal record.
    ///
    /// This is the addressed wait a legacy route uses instead of the
    /// workspace-wide [`Self::settle_pending_attempts`]: an unrelated pending
    /// attempt — an older assist still holding its five-minute OS dialog — must
    /// never truncate the window of the attempt the caller actually asked
    /// about. Every completion that arrives while waiting is applied, so a
    /// success registers its location here rather than being merely observed.
    pub(super) fn wait_routed_attempt(
        &mut self,
        attempt: u64,
    ) -> Option<TerminalConnectionAttempt> {
        let applied = self.connection_attempts.wait_attempt(attempt);
        let _ = reconcile_resolved(self, applied);
        self.connection_attempts.terminal_attempt(attempt)
    }

    /// `connections.attempt.cancel`: stop waiting on one subscriber's pending
    /// attempt, addressed by id, and produce a typed terminal outcome.
    ///
    /// A shared attempt keeps running for its other subscribers; the last one
    /// leaving stops the shared work. An OS window already open cannot be
    /// recalled, so its late result is never applied and never navigates.
    ///
    /// # Errors
    /// [`CoreError::InvalidArguments`] naming the unknown id when it is
    /// neither pending nor retained.
    pub fn cancel_connection_attempt(&mut self, attempt: u64) -> Result<()> {
        if self.connection_attempts.abandon(attempt).is_some()
            || self.connection_attempts.terminal_attempt(attempt).is_some()
        {
            return Ok(());
        }
        Err(attempt_core_error(ConnectionAttemptError::NotFound {
            attempt,
        }))
    }

    /// `connections.attempt.open`: open the location a connected attempt
    /// produced, explicitly, with current identity.
    ///
    /// This is the path an attempt whose captured tab moved away still uses:
    /// the catalogue landed, navigation did not, and the user opens it now.
    ///
    /// # Errors
    /// [`CoreError::InvalidArguments`] when the id is unknown, still pending,
    /// or has no connected location.
    pub fn open_connection_attempt(&mut self, attempt: u64) -> Result<()> {
        let terminal = self
            .connection_attempts
            .terminal_attempt(attempt)
            .ok_or_else(|| {
                if self.connection_attempts.pending_attempt(attempt).is_some() {
                    begin_argument_error(
                        "connections.attempt.open",
                        format!(
                            "connection attempt {attempt} is still pending; nothing to open yet"
                        ),
                    )
                } else {
                    attempt_core_error(ConnectionAttemptError::NotFound { attempt })
                }
            })?;
        let id = terminal.connection.clone().map_err(|failure| {
            begin_argument_error(
                "connections.attempt.open",
                format!("connection attempt {attempt} has no location to open: {failure:?}"),
            )
        })?;
        let pane = self.active_side();
        self.open_location(&id, pane)
    }

    /// `connections.attempt.retry_save`: persist only the shortcut this
    /// attempt failed to save, using the intent it already carries.
    ///
    /// The connection, its mount and its pane are untouched: a retry of the
    /// failed step never silently repeats a successful connection.
    ///
    /// # Errors
    /// [`CoreError::InvalidArguments`] when the id is unknown or the attempt
    /// never asked to save.
    pub fn retry_connection_attempt_save(&mut self, attempt: u64) -> Result<()> {
        let terminal = self.require_terminal_attempt(attempt)?;
        let intent = terminal.save_intent.ok_or_else(|| {
            begin_argument_error(
                "connections.attempt.retry_save",
                format!(
                "connection attempt {attempt} has no shortcut to retry; nothing was asked to save"
            ),
            )
        })?;
        let saved = persist_attempt_shortcut(self, intent);
        self.connection_attempts
            .update_terminal(attempt, |terminal| terminal.save = Some(saved.clone()));
        saved.map(|_| ()).map_err(|reason| {
            CoreError::ConnectionsIo(format!("retrying the shortcut save failed: {reason}"))
        })
    }

    /// `connections.attempt.retry_keychain`: write the credential the live
    /// session already authenticated with, after explicit consent.
    ///
    /// Nothing reconnects and nothing is read back out of the credential
    /// store: the live credential is the one the worker authenticated with,
    /// held in memory on the connected attempt. That is what makes the retry
    /// work for the case it exists for — a first store that failed while the
    /// session used an explicit password — where the store holds nothing to
    /// read. A session with no credential at all is a typed refusal, not a
    /// silent success.
    ///
    /// # Errors
    /// [`CoreError::InvalidArguments`] when the id is unknown, when the
    /// attempt never connected, or when its endpoint has no credential to
    /// write; the credential store's own failure otherwise.
    pub fn retry_connection_attempt_keychain(
        &mut self,
        attempt: u64,
        store_secret: bool,
    ) -> Result<()> {
        if !store_secret {
            return Err(begin_argument_error(
                "connections.attempt.retry_keychain",
                "storing a password needs explicit consent; this retry carries none",
            ));
        }
        let terminal = self.require_terminal_attempt(attempt)?;
        terminal.connection.clone().map_err(|failure| {
            begin_argument_error(
                "connections.attempt.retry_keychain",
                format!(
                    "connection attempt {attempt} has no successful sign-in to store: {failure:?}"
                ),
            )
        })?;
        self.credential_account(&terminal.endpoint).ok_or_else(|| {
            begin_argument_error(
                "connections.attempt.retry_keychain",
                "SMB delegates credentials to the operating system",
            )
        })?;
        // The credential the session authenticated with, never one re-read
        // from a store whose first write is exactly what failed. Its account
        // travels with it: a key passphrase is filed under the key, not the
        // host.
        let (account, secret) = self
            .connection_attempts
            .held_secret(attempt)
            .ok_or_else(|| {
                begin_argument_error(
                    "connections.attempt.retry_keychain",
                    format!("connection attempt {attempt} holds no live credential to store"),
                )
            })?;
        let outcome = self
            .credentials
            .set(
                terminal.endpoint.kind.connection_kind().service(),
                &account,
                &secret,
            )
            .map_err(|err| err.to_string());
        self.connection_attempts
            .update_terminal(attempt, |terminal| {
                terminal.keychain = Some(outcome.clone())
            });
        outcome.map_err(|reason| {
            CoreError::ConnectionsIo(format!("retrying the keychain write failed: {reason}"))
        })
    }

    /// Admit an off-lock listing probe for a failed folder half. Success here
    /// means admission; queries report Pending Opening until the worker's
    /// folder result replaces that half, without repeating authentication.
    ///
    /// The server is not re-authenticated: a denied folder keeps its own typed
    /// reason and is never reclassified as an offline endpoint.
    ///
    /// # Errors
    /// [`CoreError::InvalidArguments`] when the id is unknown, has no
    /// connected location, or has no target folder.
    pub fn retry_connection_attempt_listing(&mut self, attempt: u64) -> Result<()> {
        let terminal = self.require_terminal_attempt(attempt)?;
        let id = terminal.connection.clone().map_err(|failure| {
            begin_argument_error(
                "connections.attempt.retry_listing",
                format!("connection attempt {attempt} has no location to list: {failure:?}"),
            )
        })?;
        let folder = terminal.folder.clone().ok_or_else(|| {
            begin_argument_error(
                "connections.attempt.retry_listing",
                format!("connection attempt {attempt} has no target folder to list"),
            )
        })?;
        if folder.location != id || folder.access.is_ok() {
            return Err(begin_argument_error(
                "connections.attempt.retry_listing",
                "only the failed folder of this successful connection can be retried",
            ));
        }
        let location = self
            .list_locations(false)
            .into_iter()
            .find(|candidate| candidate.id == id)
            .ok_or_else(|| CoreError::UnknownLocation(id.clone()))?;
        let target = VPath::from_os_path(&location.root).map_err(CoreError::Path)?;
        let (provider, target) = self.mounts.resolve(&target).map_err(CoreError::Vfs)?;
        let retry = FolderRetry {
            terminal,
            identity: self.remote_route_identities.get(&id).cloned(),
            location,
            provider: Arc::clone(&provider),
            target: target.clone(),
        };
        let work = self
            .connection_attempts
            .admit_folder_retry(retry)
            .map_err(attempt_core_error)?;
        let generation = work.generation;
        let abandoned = Arc::clone(&work.handle.abandoned);
        let tx = self.connection_attempts.tx.clone();
        let worker = thread::Builder::new()
            .name("quickthorn-connection-folder-retry".to_owned())
            .spawn(move || {
                let access = if abandoned.load(Ordering::Acquire) {
                    Err("folder listing retry was cancelled".to_owned())
                } else {
                    provider
                        .metadata(&target)
                        .map_err(|err| err.to_string())
                        .and_then(|_| {
                            if abandoned.load(Ordering::Acquire) {
                                return Err("folder listing retry was cancelled".to_owned());
                            }
                            provider
                                .list(&target, quickthorn_vfs::ListOptions::default())
                                .map(|_| ())
                                .map_err(|err| err.to_string())
                        })
                };
                let _ = tx.send(AttemptCompletion {
                    attempt,
                    generation,
                    status: AttemptStatus::Done(AttemptDone::FolderListed(access)),
                });
            })
            .map_err(|err| {
                self.connection_attempts.rollback_folder_retry(attempt);
                attempt_core_error(ConnectionAttemptError::WorkerSpawn(err.to_string()))
            })?;
        self.connection_attempts.adopt(&work, worker);
        Ok(())
    }

    /// `connections.attempt.retry_open`: open the location a finished attempt
    /// already connected, without a second mount.
    ///
    /// # Errors
    /// [`CoreError::InvalidArguments`] when the id is unknown or has no
    /// connected location; the same navigation errors as
    /// [`Self::open_connection_attempt`].
    pub fn retry_connection_attempt_open(&mut self, attempt: u64) -> Result<()> {
        let terminal = self.require_terminal_attempt(attempt)?;
        let id = terminal.connection.clone().map_err(|failure| {
            begin_argument_error(
                "connections.attempt.retry_open",
                format!("connection attempt {attempt} has no location to open: {failure:?}"),
            )
        })?;
        let pane = self.active_side();
        self.open_location(&id, pane)?;
        self.connection_attempts
            .update_terminal(attempt, |terminal| {
                terminal.open = ConnectionAttemptOpen::Navigated
            });
        Ok(())
    }

    /// The retained terminal record for `attempt`, or the typed not-found /
    /// still-pending refusal every retry reports.
    fn require_terminal_attempt(&self, attempt: u64) -> Result<TerminalConnectionAttempt> {
        self.connection_attempts
            .terminal_attempt(attempt)
            .ok_or_else(|| {
                if self.connection_attempts.pending_attempt(attempt).is_some() {
                    begin_argument_error(
                        "connections.attempt.retry",
                        format!(
                            "connection attempt {attempt} is still pending; retry once it settles"
                        ),
                    )
                } else {
                    attempt_core_error(ConnectionAttemptError::NotFound { attempt })
                }
            })
    }

    /// The credential account an endpoint authenticates as, if Quickthorn owns one.
    fn credential_account(&self, endpoint: &ConnectionEndpoint) -> Option<String> {
        match endpoint.kind {
            ConnectionAttemptKind::Transfer(_) => Some(endpoint.kind.connection_kind().account(
                &endpoint.username,
                &endpoint.host,
                endpoint.port,
                &endpoint.remote_root,
            )),
            ConnectionAttemptKind::Sftp => Some(sftp_account(
                &endpoint.username,
                &endpoint.host,
                endpoint.port,
            )),
            ConnectionAttemptKind::Smb => None,
        }
    }

    /// Settle an attempt that did its own work without a worker (Save only).
    fn finish_attempt_locally(
        &mut self,
        attempt: u64,
        generation: u64,
        endpoint: ConnectionEndpoint,
        action: ConnectionAttemptAction,
        save_intent: SavedConnection,
        connection: ConnectionAttemptFailure,
    ) {
        self.connection_attempts.retire_local(attempt);
        let save = persist_attempt_shortcut(self, save_intent.clone());
        self.connection_attempts
            .retain_terminal(TerminalConnectionAttempt {
                attempt,
                generation,
                endpoint,
                action,
                stage: ConnectionAttemptStage::Finished,
                connection: Err(connection),
                open: ConnectionAttemptOpen::NotConnected,
                save: Some(save),
                save_intent: Some(save_intent),
                folder: None,
                keychain: None,
            });
    }

    /// Apply every attempt completion that has arrived, without blocking.
    ///
    /// The under-the-lock half of the off-lock connect: the SFTP location is
    /// registered here, the SMB mount is located here, and only a
    /// still-matching captured tab is navigated here.
    pub fn take_attempt_completions(&mut self) -> usize {
        let before = self.connection_attempts.generation();
        let applied = self.connection_attempts.drain();
        let _ = reconcile_resolved(self, applied);
        usize::try_from(self.connection_attempts.generation().saturating_sub(before))
            .unwrap_or(usize::MAX)
    }

    /// Wait for outstanding attempt workers, applying each completion.
    ///
    /// For hosts that run scripts rather than an event loop (the CLI script
    /// runner) and for the open-intent drain. A routed legacy connect does
    /// **not** use this workspace-wide window: it awaits its own addressed
    /// attempt ([`Self::wait_routed_attempt`]), so an unrelated pending
    /// attempt's earlier deadline cannot truncate it. Returns as soon as
    /// nothing is outstanding, and never waits past `budget` **or** past the
    /// earliest pending attempt's own deadline — whichever is sooner.
    /// [`MAX_ATTEMPT_SETTLE`] is a convenience a caller may pass; it is not
    /// applied as a hidden cap on an attempt that declared a larger budget.
    pub fn settle_pending_attempts(&mut self, budget: Duration) -> usize {
        let applied = self.connection_attempts.drain_for(budget, Instant::now());
        reconcile_resolved(self, applied)
    }
}

fn endpoint_from_args(
    kind: ConnectionAttemptKind,
    args: &ConnectionAttemptBeginArgs,
    handoff_budget: Option<Duration>,
) -> Result<ConnectionEndpoint> {
    let host = args.host.trim();
    if host.is_empty() {
        return Err(begin_argument_error(
            "connections.attempt.begin",
            "connection attempt needs a host",
        ));
    }
    if host.contains('@') || host.contains("://") {
        return Err(begin_argument_error(
            "connections.attempt.begin",
            "connection attempt host must not carry credentials or a scheme",
        ));
    }
    if kind == ConnectionAttemptKind::Sftp
        && args.auth == quickthorn_api::SftpAuthMethod::Key
        && args.key_file.as_deref().is_none_or(|p| p.trim().is_empty())
    {
        return Err(begin_argument_error(
            "connections.attempt.begin",
            "key sign-in needs a key file",
        ));
    }
    let share = args.share.clone().unwrap_or_default();
    if kind == ConnectionAttemptKind::Smb && share.trim().is_empty() {
        return Err(begin_argument_error(
            "connections.attempt.begin",
            "an SMB connection attempt needs a share name",
        ));
    }
    Ok(ConnectionEndpoint {
        kind,
        host: host.to_owned(),
        port: if kind != ConnectionAttemptKind::Smb {
            args.port.unwrap_or(22)
        } else {
            0
        },
        username: args.username.clone().unwrap_or_default(),
        remote_root: if kind != ConnectionAttemptKind::Smb {
            args.remote_root.clone().unwrap_or_else(|| "/".to_owned())
        } else {
            String::new()
        },
        share,
        folder_requested: args.pane.is_some(),
        reuse_listed: args.reuse_listed,
        command_id: args.command_id.clone(),
        report_open: args.report_open,
        label: args.label.clone(),
        handoff_budget,
    })
}

fn connect_transfer(
    endpoint: ConnectionEndpoint,
    transport: quickthorn_api::TransferProtocol,
    auth: quickthorn_vfs::SftpAuth,
    credentials: &dyn CredentialStore,
    abandoned: &AtomicBool,
) -> AttemptDone {
    use quickthorn_api::TransferProtocol as T;
    use quickthorn_vfs::RemoteProtocol as R;
    let kind = endpoint.kind.connection_kind();
    let account = kind.account(
        &endpoint.username,
        &endpoint.host,
        endpoint.port,
        &endpoint.remote_root,
    );
    let password = match auth {
        quickthorn_vfs::SftpAuth::Password(value) if !value.is_empty() => value,
        _ => match credentials.get(kind.service(), &account) {
            Ok(value) => value,
            Err(quickthorn_platform::credentials::CredentialError::NotFound { .. }) => {
                return AttemptDone::Failed(ConnectionAttemptFailure::CredentialsRequired {
                    account,
                })
            }
            Err(err) => {
                return AttemptDone::Failed(ConnectionAttemptFailure::Provider(format!(
                    "credential store error: {err}"
                )))
            }
        },
    };
    if abandoned.load(Ordering::Acquire) {
        return AttemptDone::Failed(ConnectionAttemptFailure::Cancelled);
    }
    let options = quickthorn_vfs::RemoteOptions {
        host: endpoint.host.clone(),
        port: endpoint.port,
        username: endpoint.username.clone(),
        root: endpoint.remote_root.clone(),
        password: password.clone(),
        trusted_cert: None,
        protocol: match transport {
            T::Ftp => R::Ftp,
            T::Ftps => R::Ftps,
            T::ImplicitFtps => R::Implicit,
            T::WebDav {
                unencrypted: true, ..
            } => R::Http,
            T::WebDav { .. } => R::WebDav,
        },
        bearer: matches!(transport, T::WebDav { bearer: true, .. }),
    };
    let provider = match quickthorn_vfs::RemoteProvider::connect(options) {
        Ok(provider) => Arc::new(provider),
        Err(err) => return AttemptDone::Failed(ConnectionAttemptFailure::ProviderTyped(err)),
    };
    let location = Location::transfer(
        transport,
        &endpoint.username,
        &endpoint.host,
        endpoint.port,
        &endpoint.remote_root,
        endpoint.label,
    );
    let folder = endpoint.folder_requested.then(|| ConnectionAttemptFolder {
        location: location.id.clone(),
        root: "/".into(),
        access: Ok(()),
    });
    let identity = quickthorn_api::RemoteRouteIdentity::Transfer {
        transport,
        host: endpoint.host,
        port: endpoint.port,
        username: endpoint.username,
        root: endpoint.remote_root,
        relative_path: String::new(),
    };
    AttemptDone::Connected {
        attempt: Box::new(ConnectedAttempt {
            provider,
            identity,
            location,
            credential: Some((account, password)),
        }),
        folder,
    }
}

/// Run one attempt's provider/OS work. Holds no workspace reference.
#[allow(clippy::too_many_arguments)]
fn run_attempt(
    tx: &Sender<AttemptCompletion>,
    attempt: u64,
    generation: u64,
    endpoint: ConnectionEndpoint,
    request: SftpConnectOptions,
    opener: Arc<dyn SystemOpener>,
    credentials: Arc<dyn CredentialStore>,
    sftp: Arc<StubSftpConnector>,
    abandoned: Arc<AtomicBool>,
) {
    let stage = |stage: ConnectionAttemptStage| {
        let _ = tx.send(AttemptCompletion {
            attempt,
            generation,
            status: AttemptStatus::Stage(stage),
        });
    };
    let finish = |done: AttemptDone| {
        let _ = tx.send(AttemptCompletion {
            attempt,
            generation,
            status: AttemptStatus::Done(done),
        });
    };
    match endpoint.kind {
        ConnectionAttemptKind::Transfer(protocol) => {
            stage(ConnectionAttemptStage::Authenticating);
            finish(connect_transfer(
                endpoint,
                protocol,
                request.auth,
                credentials.as_ref(),
                &abandoned,
            ));
        }
        ConnectionAttemptKind::Sftp => {
            stage(ConnectionAttemptStage::VerifyingHost);
            stage(ConnectionAttemptStage::Authenticating);
            let username = request.username.clone();
            let host = request.host.clone();
            let port = request.port;
            let account = sftp_account(&username, &host, port);
            let mut options = request;
            // Which stored secret this sign-in would use, and whether one is
            // still missing. A password is filed under the endpoint, a key
            // passphrase under the key file; the agent needs neither.
            let secret_account = match &options.auth {
                quickthorn_vfs::SftpAuth::Password(_) => Some(account),
                quickthorn_vfs::SftpAuth::KeyFile { path, .. } => Some(sftp_key_account(path)),
                quickthorn_vfs::SftpAuth::Agent { .. } => None,
            };
            let missing = match &options.auth {
                quickthorn_vfs::SftpAuth::Password(password) => password.is_empty(),
                quickthorn_vfs::SftpAuth::KeyFile { passphrase, .. } => passphrase.is_none(),
                quickthorn_vfs::SftpAuth::Agent { .. } => false,
            };
            if let (true, Some(secret_account)) = (missing, &secret_account) {
                let stored = match credentials.get(SFTP_SERVICE, secret_account) {
                    Ok(secret) => Some(secret),
                    Err(quickthorn_platform::credentials::CredentialError::NotFound { .. }) => None,
                    Err(err) => {
                        finish(AttemptDone::Failed(ConnectionAttemptFailure::Provider(
                            format!("credential store error: {err}"),
                        )));
                        return;
                    }
                };
                // An unencrypted key signs in with no passphrase at all.
                let needed = match (&stored, &options.auth) {
                    (Some(_), _) => Ok(false),
                    (None, quickthorn_vfs::SftpAuth::KeyFile { path, .. }) => {
                        quickthorn_vfs::sftp_key_needs_passphrase(path)
                    }
                    (None, _) => Ok(true),
                };
                match needed {
                    Ok(false) => {}
                    Ok(true) => {
                        // Nothing to sign in with yet: make sure the host
                        // answers and its key is trusted before asking for a
                        // password or passphrase (review 2026-11-19, NW10).
                        if let Err(err) = sftp.verify_host(&options) {
                            finish(AttemptDone::Failed(
                                ConnectionAttemptFailure::ProviderTyped(err),
                            ));
                            return;
                        }
                        stage(ConnectionAttemptStage::CredentialsRequired);
                        finish(AttemptDone::Failed(
                            ConnectionAttemptFailure::CredentialsRequired {
                                account: secret_account.clone(),
                            },
                        ));
                        return;
                    }
                    Err(err) => {
                        finish(AttemptDone::Failed(
                            ConnectionAttemptFailure::ProviderTyped(err),
                        ));
                        return;
                    }
                }
                match (&mut options.auth, stored) {
                    (quickthorn_vfs::SftpAuth::Password(password), Some(secret)) => {
                        *password = secret
                    }
                    (quickthorn_vfs::SftpAuth::KeyFile { passphrase, .. }, stored) => {
                        *passphrase = stored;
                    }
                    _ => {}
                }
            }
            // The secret the session signs in with, held for a consented
            // keychain write. A passphrase-less key and the agent have none.
            let credential = match (&options.auth, secret_account) {
                (quickthorn_vfs::SftpAuth::Password(password), Some(account)) => {
                    Some((account, password.clone()))
                }
                (
                    quickthorn_vfs::SftpAuth::KeyFile {
                        passphrase: Some(passphrase),
                        ..
                    },
                    Some(account),
                ) => Some((account, passphrase.clone())),
                _ => None,
            };
            // A saved-connect route labels its mount with the record's
            // nickname; every other route keeps the deterministic user@host
            // label.
            let location = match endpoint.label.clone() {
                Some(label) => {
                    Location::sftp_with_label(&username, &host, port, &options.remote_root, label)
                }
                None => Location::sftp(&username, &host, port, &options.remote_root),
            };
            let identity = quickthorn_api::RemoteRouteIdentity::Sftp {
                host,
                port,
                username,
                root: options.remote_root.clone(),
                relative_path: String::new(),
            };
            let root = options.remote_root.clone();
            match sftp.connect_with(options) {
                Ok(provider) => {
                    let provider: Arc<dyn VfsProvider + Send + Sync> = Arc::from(provider);
                    // The target-folder probe is provider I/O, so it runs
                    // here, off the workspace lock, and only when a pane
                    // asked for a folder: a connect with no pane performs no
                    // metadata round trip at all. The result travels in the
                    // completion; the completion path only applies it.
                    let folder = endpoint
                        .folder_requested
                        .then(|| probe_attempt_folder(&provider, &location.id, &root));
                    finish(AttemptDone::Connected {
                        attempt: Box::new(ConnectedAttempt {
                            location,
                            provider,
                            identity,
                            credential,
                        }),
                        folder,
                    });
                }
                Err(err) => finish(AttemptDone::Failed(
                    ConnectionAttemptFailure::ProviderTyped(err),
                )),
            }
        }
        ConnectionAttemptKind::Smb => {
            if abandoned.load(Ordering::Acquire) {
                finish(AttemptDone::Failed(ConnectionAttemptFailure::Cancelled));
                return;
            }
            stage(ConnectionAttemptStage::AwaitingOs);
            let (opener_result, direct_root) = match plan_smb_mount(&endpoint.host, &endpoint.share)
            {
                Ok(plan) => {
                    let result = opener.invoke_wait(
                        &plan.invoke,
                        endpoint.handoff_budget.unwrap_or(endpoint.kind.budget()),
                    );
                    let direct_root = if result.is_ok() {
                        opener.direct_smb_mount_root(&plan.invoke)
                    } else {
                        None
                    };
                    (result, direct_root)
                }
                Err(err) => (
                    Err(OpenerError::UrlNotConfigured {
                        url: endpoint.share.clone(),
                        hint: err.to_string(),
                    }),
                    None,
                ),
            };
            stage(ConnectionAttemptStage::LocatingMount);
            // An OS window cannot be recalled. A cancelled attempt still
            // reports, so its worker is reaped, but it reports a cancellation
            // rather than a late mount the caller asked to stop waiting for.
            let done = if abandoned.load(Ordering::Acquire) {
                AttemptDone::Failed(ConnectionAttemptFailure::Cancelled)
            } else {
                AttemptDone::MountAttempted {
                    opener: opener_result,
                    direct_root,
                }
            };
            finish(done);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connections::ConnectionStore;
    use crate::locations::LocationKind;
    use quickthorn_platform::credentials::{sftp_key_account, FakeCredentialStore, SFTP_SERVICE};
    use quickthorn_platform::drives::{
        DriveAccess, DriveCache, DriveEntry, DriveProbe, DriveSnapshot, VolumeKind,
    };
    use quickthorn_platform::opener::FakeOpener;
    use quickthorn_testkit::FakeVfs;
    use quickthorn_vfs::sftp_fixture::{FIXTURE_PASS, FIXTURE_USER};
    use quickthorn_vfs::{MountTable, VPath};
    use std::path::{Path, PathBuf};
    use std::time::Instant;

    /// An opener whose `invoke_wait` really blocks until released, so a test
    /// can observe the workspace while a remote is genuinely held.
    #[derive(Default)]
    struct HeldOpener {
        state: Mutex<HeldState>,
        gate: std::sync::Condvar,
    }

    #[derive(Default)]
    struct HeldState {
        invokes: usize,
        holds: Vec<usize>,
        holding: usize,
        budgets: Vec<Duration>,
        /// How long a parked `invoke_wait` waits for its release before it
        /// escapes on its own. A deadlock escape, never a correctness bound.
        park_release: Option<Duration>,
    }

    impl HeldOpener {
        fn hold_invoke(&self, index: usize) {
            let mut state = lock_or_recover(&self.state);
            state.holds.push(index);
            self.gate.notify_all();
        }

        /// Bound how long a parked invoke waits for its release, so a fixture
        /// that deliberately never releases still escapes on its own.
        fn set_park_release(&self, budget: Duration) {
            lock_or_recover(&self.state).park_release = Some(budget);
        }

        fn invokes(&self) -> usize {
            lock_or_recover(&self.state).invokes
        }

        fn holding(&self) -> usize {
            lock_or_recover(&self.state).holding
        }

        /// Block until `count` invokes have parked. Bounded by wall clock only
        /// as a deadlock escape: a correct implementation parks immediately.
        fn wait_holding(&self, count: usize) {
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut state = lock_or_recover(&self.state);
            while state.holding < count {
                let remaining = deadline.saturating_duration_since(Instant::now());
                assert!(
                    !remaining.is_zero(),
                    "invoke_wait never parked: invokes={} holding={}",
                    state.invokes,
                    state.holding
                );
                let (next, timeout) = self
                    .gate
                    .wait_timeout(state, remaining)
                    .expect("held-opener lock");
                state = next;
                if timeout.timed_out() {
                    break;
                }
            }
        }

        /// Release every parked invoke.
        fn release_all(&self) {
            let mut state = lock_or_recover(&self.state);
            state.holds.clear();
            self.gate.notify_all();
        }

        /// Bounded wait until the opener has been invoked `count` times, so a
        /// test observes a worker instead of racing its thread start.
        fn wait_invokes(&self, count: usize) {
            let deadline = Instant::now() + Duration::from_secs(5);
            while self.invokes() < count && Instant::now() < deadline {
                std::thread::yield_now();
            }
            assert_eq!(
                self.invokes(),
                count,
                "the opener was never invoked {count} times"
            );
        }
    }

    impl SystemOpener for HeldOpener {
        fn open(&self, _path: &Path) -> std::result::Result<(), OpenerError> {
            Ok(())
        }

        fn open_url(&self, _url: &str) -> std::result::Result<(), OpenerError> {
            Ok(())
        }

        fn invoke_wait(
            &self,
            _argv: &[String],
            budget: Duration,
        ) -> std::result::Result<(), OpenerError> {
            let mut state = lock_or_recover(&self.state);
            state.invokes += 1;
            state.budgets.push(budget);
            let index = state.invokes - 1;
            let held = state.holds.contains(&index);
            if held {
                state.holding += 1;
                self.gate.notify_all();
            }
            let deadline = Instant::now() + state.park_release.unwrap_or(Duration::from_secs(10));
            while state.holds.contains(&index) {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                let (next, _) = self
                    .gate
                    .wait_timeout(state, remaining)
                    .expect("held-opener lock");
                state = next;
            }
            if held {
                state.holding = state.holding.saturating_sub(1);
                self.gate.notify_all();
            }
            Ok(())
        }
    }

    struct Probe {
        snapshot: DriveSnapshot,
    }

    impl DriveProbe for Probe {
        fn probe(&self) -> DriveSnapshot {
            self.snapshot.clone()
        }
    }

    fn drive_entry(root: &str, label: &str, kind: VolumeKind) -> DriveEntry {
        DriveEntry {
            root: PathBuf::from(root),
            label: label.to_owned(),
            kind,
            media: quickthorn_platform::drives::MediaKind::Unknown,
            access: DriveAccess::Unknown,
            total_bytes: None,
            available_bytes: None,
            smb_identity: quickthorn_platform::drives::SmbIdentity::from_gvfs_root(Path::new(root))
                .or_else(|| {
                    root.strip_prefix("/mnt/").and_then(|source| {
                        quickthorn_platform::drives::SmbIdentity::from_unc(&format!("//{source}"))
                    })
                }),
        }
    }

    /// A workspace whose cached listing already carries `roots` as Network
    /// mounts, with a fake keychain and a scriptable opener.
    fn attempt_workspace(
        roots: &[(&str, &str)],
    ) -> (Workspace, Arc<HeldOpener>, Arc<FakeCredentialStore>) {
        let snapshot = DriveSnapshot {
            entries: [("System", "/", "/")]
                .into_iter()
                .map(|(label, root, _)| drive_entry(root, label, VolumeKind::System))
                .chain(
                    roots
                        .iter()
                        .map(|(root, label)| drive_entry(root, label, VolumeKind::Network)),
                )
                .collect(),
            errors: Vec::new(),
        };
        let vfs = FakeVfs::builder().dir("/").dir("/home").dir("/mnt").build();
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), Arc::new(vfs));
        let mut ws = Workspace::new_with_drives(
            table,
            VPath::parse("/home").expect("left"),
            VPath::parse("/home").expect("right"),
            DriveCache::new(Box::new(Probe { snapshot })),
        )
        .expect("workspace");
        let opener = Arc::new(HeldOpener::default());
        ws.set_system_opener(Arc::clone(&opener) as Arc<dyn SystemOpener>);
        let credentials = Arc::new(FakeCredentialStore::new());
        ws.set_credential_store(Arc::clone(&credentials) as Arc<dyn CredentialStore>);
        (ws, opener, credentials)
    }

    /// A provider that counts `metadata` calls and forwards everything else,
    /// so a test can prove the folder probe runs on the worker and only when
    /// a pane asked for a folder.
    struct StubSftpProvider {
        inner: SftpProvider,
        metadata_calls: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl VfsProvider for StubSftpProvider {
        fn list(
            &self,
            path: &VPath,
            opts: quickthorn_vfs::ListOptions,
        ) -> quickthorn_vfs::Result<quickthorn_vfs::ListingStream> {
            self.inner.list(path, opts)
        }

        fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
            self.metadata_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.inner.metadata(path)
        }

        fn read(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::ReadHandle> {
            self.inner.read(path)
        }

        fn capabilities(&self) -> quickthorn_vfs::Capabilities {
            quickthorn_vfs::Capabilities {
                metadata_no_follow: false,
                read_bounded_no_follow: false,
                ..self.inner.capabilities()
            }
        }
    }

    /// A workspace whose attempt workers connect through a counting provider
    /// wrapper, so the folder probe is observable without a proxy.
    fn counting_provider_workspace(counters: &Arc<std::sync::atomic::AtomicUsize>) -> Workspace {
        let mut ws = empty_workspace();
        let credentials = Arc::new(FakeCredentialStore::new());
        ws.set_credential_store(Arc::clone(&credentials) as Arc<dyn CredentialStore>);
        let counters = Arc::clone(counters);
        ws.set_sftp_connector(Arc::new(StubSftpConnector::new(move |options| {
            SftpProvider::connect(options).map(|provider| {
                Box::new(StubSftpProvider {
                    inner: provider,
                    metadata_calls: Arc::clone(&counters),
                }) as Box<dyn VfsProvider + Send + Sync>
            })
        })));
        ws
    }

    /// A credential store whose `set` fails until the test lets it recover —
    /// the injected write failure `connections.attempt.retry_keychain` exists
    /// for. Every other operation delegates to a real fake store.
    #[derive(Default, Debug)]
    struct FailingCredentialStore {
        inner: FakeCredentialStore,
        failing: std::sync::atomic::AtomicBool,
        writes: Mutex<Vec<String>>,
    }

    impl FailingCredentialStore {
        fn new() -> Self {
            Self {
                inner: FakeCredentialStore::new(),
                failing: std::sync::atomic::AtomicBool::new(true),
                writes: Mutex::new(Vec::new()),
            }
        }

        fn recover(&self) {
            self.failing
                .store(false, std::sync::atomic::Ordering::SeqCst);
        }

        fn has(&self, service: &str, account: &str) -> bool {
            self.inner.has(service, account).unwrap_or(false)
        }

        /// Every secret a `set` was called with, in order. Never rendered.
        fn writes(&self) -> Vec<String> {
            lock_or_recover(&self.writes).clone()
        }
    }

    impl CredentialStore for FailingCredentialStore {
        fn get(
            &self,
            service: &str,
            account: &str,
        ) -> std::result::Result<String, quickthorn_platform::credentials::CredentialError>
        {
            self.inner.get(service, account)
        }

        fn set(
            &self,
            service: &str,
            account: &str,
            secret: &str,
        ) -> std::result::Result<(), quickthorn_platform::credentials::CredentialError> {
            lock_or_recover(&self.writes).push(secret.to_owned());
            if self.failing.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(quickthorn_platform::credentials::CredentialError::Backend {
                    service: service.to_owned(),
                    account: account.to_owned(),
                    reason: "injected keychain write failure".to_owned(),
                });
            }
            self.inner.set(service, account, secret)
        }

        fn delete(
            &self,
            service: &str,
            account: &str,
        ) -> std::result::Result<(), quickthorn_platform::credentials::CredentialError> {
            self.inner.delete(service, account)
        }

        fn has(
            &self,
            service: &str,
            account: &str,
        ) -> std::result::Result<bool, quickthorn_platform::credentials::CredentialError> {
            self.inner.has(service, account)
        }
    }

    fn workspace() -> Workspace {
        attempt_workspace(&[]).0
    }

    fn system_probe_snapshot() -> DriveSnapshot {
        DriveSnapshot {
            entries: vec![drive_entry("/", "/", VolumeKind::System)],
            errors: Vec::new(),
        }
    }

    /// A workspace with a system-only drive cache and no opener configured.
    fn empty_workspace() -> Workspace {
        let vfs = FakeVfs::builder().dir("/").dir("/home").build();
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), Arc::new(vfs));
        Workspace::new_with_drives(
            table,
            VPath::parse("/home").expect("left"),
            VPath::parse("/home").expect("right"),
            DriveCache::new(Box::new(Probe {
                snapshot: system_probe_snapshot(),
            })),
        )
        .expect("workspace")
    }

    fn smb_args(attempt: u64, host: &str, share: &str) -> ConnectionAttemptBeginArgs {
        ConnectionAttemptBeginArgs {
            transport: Default::default(),
            attempt,
            action: None,
            kind: "smb".to_owned(),
            host: host.to_owned(),
            port: None,
            username: None,
            password: None,
            auth: Default::default(),
            key_file: None,
            remote_root: None,
            share: Some(share.to_owned()),
            pane: None,
            store_secret: false,
            accept_new_host_key: false,
            insecure_accept_any_host_key: false,
            save: None,
            reuse_listed: false,
            command_id: None,
            known_hosts_path: None,
            report_open: false,
            label: None,
        }
    }

    fn sftp_args(
        attempt: u64,
        host: &str,
        port: u16,
        user: &str,
        password: &str,
    ) -> ConnectionAttemptBeginArgs {
        ConnectionAttemptBeginArgs {
            transport: Default::default(),
            attempt,
            action: None,
            kind: "sftp".to_owned(),
            host: host.to_owned(),
            port: Some(port),
            username: Some(user.to_owned()),
            password: Some(password.to_owned()),
            auth: Default::default(),
            key_file: None,
            remote_root: Some("/".to_owned()),
            share: None,
            pane: None,
            store_secret: false,
            accept_new_host_key: false,
            insecure_accept_any_host_key: true,
            save: None,
            reuse_listed: false,
            command_id: None,
            known_hosts_path: None,
            report_open: false,
            label: None,
        }
    }

    fn failed(name: &str, err: &CoreError) -> String {
        format!("{name} failed: {err}")
    }

    #[test]
    fn tui_6_4_registered_begin_preserves_owned_trust_path() {
        let server = quickthorn_vfs::sftp_fixture::FixtureServer::start(&[(
            "owned-trust.txt",
            quickthorn_vfs::sftp_fixture::FixtureNode::File(b"owned trust marker"),
        )]);
        let dir = tempfile::tempdir().expect("isolated trust directory");
        let known = dir.path().join("known_hosts");
        server.write_known_hosts(&known);
        let original = std::fs::read(&known).expect("pinned key bytes");
        let host = server.addr().ip().to_string();
        let port = server.addr().port();
        let observed = Arc::new(Mutex::new(Vec::new()));
        let mut ws = empty_workspace();
        ws.set_credential_store(Arc::new(FakeCredentialStore::new()));
        let paths = Arc::clone(&observed);
        let expected = known.clone();
        ws.set_sftp_connector(Arc::new(StubSftpConnector::new(move |options| {
            lock_or_recover(&paths).push(options.known_hosts_path.clone());
            // Refuse before the provider can consult ambient OpenSSH state.
            if options.known_hosts_path.as_ref() != Some(&expected) {
                return Err(quickthorn_vfs::VfsError::Unsupported {
                    op: "missing owned trust path",
                });
            }
            StubSftpConnector::connect(options)
        })));
        let registry = crate::build_registry().expect("registry");
        registry
            .dispatch(
                &mut ws,
                "locations.connect",
                serde_json::json!({
                    "host": host, "port": port, "username": FIXTURE_USER,
                    "password": FIXTURE_PASS, "known_hosts_path": known,
                    "remote_root": "/", "store_password": false,
                }),
            )
            .expect("legacy registered connect consumes the isolated pinned key");
        assert_eq!(*lock_or_recover(&observed), vec![Some(known.clone())]);
        assert_eq!(std::fs::read(&known).expect("trust bytes"), original);

        let mut args = sftp_args(64, &host, port, FIXTURE_USER, FIXTURE_PASS);
        args.insecure_accept_any_host_key = false;
        ws.set_folder_connection_options(crate::workspace::AutoReconnectOptions {
            known_hosts_path: Some(known.clone()),
            ..crate::workspace::AutoReconnectOptions::default()
        });
        registry
            .dispatch(
                &mut ws,
                "connections.attempt.begin",
                serde_json::to_value(args).expect("wire request"),
            )
            .expect("addressed admission");
        ws.settle_pending_attempts(Duration::from_secs(10));
        assert_eq!(std::fs::read(&known).expect("trust bytes"), original);
        assert_eq!(
            *lock_or_recover(&observed),
            vec![Some(known.clone()), Some(known)],
            "registered addressed Begin must preserve the owned trust path consumed by legacy connect"
        );
        assert!(ws
            .connection_attempts()
            .terminal_attempt(64)
            .expect("terminal")
            .connection
            .is_ok());
        let location = ws
            .list_locations(false)
            .into_iter()
            .find(|location| {
                location.id
                    == *ws
                        .connection_attempts()
                        .terminal_attempt(64)
                        .expect("terminal")
                        .connection
                        .as_ref()
                        .expect("connected")
            })
            .expect("registered location");
        let mut marker = VPath::from_os_path(&location.root).expect("remote root");
        marker.push("owned-trust.txt".into());
        assert_eq!(
            ws.vfs_provider()
                .read(&marker)
                .expect("real remote marker")
                .read_to_end()
                .expect("bytes"),
            b"owned trust marker"
        );
    }

    #[test]
    fn tui_6_4_trust_context_internal_override_precedes_default() {
        let server = quickthorn_vfs::sftp_fixture::FixtureServer::start(&[(
            "marker",
            quickthorn_vfs::sftp_fixture::FixtureNode::File(b"explicit override bytes"),
        )]);
        let dir = tempfile::tempdir().expect("isolated trust");
        let pinned = dir.path().join("pinned");
        let wrong = dir.path().join("wrong");
        server.write_known_hosts(&pinned);
        std::fs::write(&wrong, b"").expect("untrusted default");
        let bytes = std::fs::read(&pinned).expect("pinned bytes");
        let mut ws = empty_workspace();
        ws.set_credential_store(Arc::new(FakeCredentialStore::new()));
        ws.set_folder_connection_options(crate::workspace::AutoReconnectOptions {
            known_hosts_path: Some(wrong.clone()),
            ..Default::default()
        });
        let expected = pinned.clone();
        ws.set_sftp_connector(Arc::new(StubSftpConnector::new(move |options| {
            if options.known_hosts_path.as_ref() != Some(&expected) {
                return Err(quickthorn_vfs::VfsError::Unsupported {
                    op: "incorrect internal override",
                });
            }
            StubSftpConnector::connect(options)
        })));
        crate::build_registry()
            .expect("registry")
            .dispatch(
                &mut ws,
                "locations.connect",
                serde_json::json!({
                    "host": server.addr().ip().to_string(), "port": server.addr().port(),
                    "username": FIXTURE_USER, "password": FIXTURE_PASS, "known_hosts_path": pinned,
                }),
            )
            .expect("legacy override");
        let location = ws
            .list_locations(false)
            .into_iter()
            .find(|location| location.kind == LocationKind::Remote)
            .expect("mounted");
        let mut path = VPath::from_os_path(&location.root).expect("root");
        path.push("marker".into());
        assert_eq!(
            ws.vfs_provider()
                .read(&path)
                .expect("read")
                .read_to_end()
                .expect("bytes"),
            b"explicit override bytes"
        );
        assert_eq!(std::fs::read(&pinned).expect("trust bytes"), bytes);
        assert_eq!(std::fs::read(&wrong).expect("default bytes"), b"");
    }

    #[test]
    fn tui_6_4_trust_context_refusals_do_not_inherit_folder_flags() {
        let server = quickthorn_vfs::sftp_fixture::FixtureServer::start(&[]);
        let foreign = quickthorn_vfs::sftp_fixture::FixtureServer::start(&[]);
        for changed in [false, true] {
            let dir = tempfile::tempdir().expect("isolated trust");
            let known = dir.path().join("known_hosts");
            let host = server.addr().ip().to_string();
            let port = server.addr().port();
            let original = if changed {
                format!(
                    "[{host}]:{port} {}\n",
                    foreign.host_public_key().to_openssh().expect("foreign key")
                )
                .into_bytes()
            } else {
                Vec::new()
            };
            std::fs::write(&known, &original).expect("isolated trust bytes");
            let credentials = Arc::new(FakeCredentialStore::new());
            let mut ws = empty_workspace();
            ws.set_credential_store(Arc::clone(&credentials) as Arc<dyn CredentialStore>);
            let records = dir.path().join("connections.toml");
            ws.set_connection_store(ConnectionStore::at(&records));
            ws.set_folder_connection_options(crate::workspace::AutoReconnectOptions {
                known_hosts_path: Some(known.clone()),
                accept_new_host_key: true,
                insecure_accept_any_host_key: true,
            });
            let expected = known.clone();
            ws.set_sftp_connector(Arc::new(StubSftpConnector::new(move |options| {
                // Guard the consumer before any ambient trust-file I/O.
                if options.known_hosts_path.as_ref() != Some(&expected) {
                    return Err(quickthorn_vfs::VfsError::Unsupported {
                        op: "missing configured trust file",
                    });
                }
                assert!(
                    !options.insecure_accept_any_host_key,
                    "folder insecure flag must not be inherited"
                );
                assert_eq!(
                    options.accept_new_host_key, changed,
                    "only per-attempt explicit trust is inherited"
                );
                StubSftpConnector::connect(options)
            })));
            let before = ws
                .column(PaneSide::Left)
                .active()
                .file()
                .expect("local pane")
                .path()
                .clone();
            crate::build_registry().expect("registry").dispatch(&mut ws, "connections.attempt.begin", serde_json::json!({
                "attempt": 671, "kind": "sftp", "host": host, "port": port, "username": FIXTURE_USER,
                "password": FIXTURE_PASS, "pane": "left", "store_secret": true, "accept_new_host_key": changed,
                "known_hosts_path": dir.path().join("malicious-wire-path"),
                "save": {"nickname": "must-not-save", "host": host, "port": port, "username": FIXTURE_USER}
            })).expect("admit");
            ws.settle_pending_attempts(Duration::from_secs(10));
            let terminal = ws
                .connection_attempts()
                .terminal_attempt(671)
                .expect("terminal");
            let refused = if changed {
                matches!(
                    &terminal.connection,
                    Err(ConnectionAttemptFailure::ProviderTyped(
                        quickthorn_vfs::VfsError::HostKeyMismatch { .. }
                    ))
                )
            } else {
                matches!(
                    &terminal.connection,
                    Err(ConnectionAttemptFailure::ProviderTyped(
                        quickthorn_vfs::VfsError::HostKeyUntrusted { .. }
                    ))
                )
            };
            assert!(
                refused,
                "actual provider must preserve typed host-key refusal"
            );
            assert_eq!(std::fs::read(&known).expect("trust bytes"), original);
            assert!(ws
                .list_locations(false)
                .iter()
                .all(|location| location.kind != LocationKind::Remote));
            assert_eq!(
                ws.column(PaneSide::Left)
                    .active()
                    .file()
                    .expect("pane")
                    .path(),
                &before
            );
            assert!(!credentials
                .has(SFTP_SERVICE, &sftp_account(FIXTURE_USER, &host, port))
                .expect("credential state"));
            assert!(!records.exists());
        }
    }

    #[test]
    fn tui_6_4_trust_context_internal_paths_do_not_share() {
        let dir = tempfile::tempdir().expect("isolated context");
        let first = dir.path().join("first_known_hosts");
        let second = dir.path().join("second_known_hosts");
        let mut ws = empty_workspace();
        ws.set_credential_store(Arc::new(FakeCredentialStore::new()));
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let release_rx = Mutex::new(release_rx);
        ws.set_sftp_connector(Arc::new(StubSftpConnector::new(move |options| {
            entered_tx
                .send(options.known_hosts_path)
                .expect("observed path");
            lock_or_recover(&release_rx)
                .recv_timeout(Duration::from_secs(10))
                .expect("release worker");
            Err(quickthorn_vfs::VfsError::Unsupported {
                op: "held context fixture",
            })
        })));
        let request = |attempt, path| {
            let mut args = sftp_args(attempt, "isolated.invalid", 22, FIXTURE_USER, FIXTURE_PASS);
            args.insecure_accept_any_host_key = false;
            args.known_hosts_path = Some(path);
            args
        };
        ws.begin_connection_attempt(request(651, first.clone()))
            .expect("first");
        let observed = entered_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("worker entered");
        let same = ws.begin_connection_attempt(request(652, first.clone()));
        let subscribers = ws
            .connection_attempts()
            .pending_attempt(651)
            .expect("pending")
            .subscribers;
        let different = ws.begin_connection_attempt(request(653, second));
        release_tx.send(()).expect("release");
        ws.settle_pending_attempts(Duration::from_secs(10));
        assert_eq!(observed, Some(first));
        assert!(same.is_ok());
        assert_eq!(subscribers, 2);
        assert!(
            matches!(
                different,
                Err(CoreError::ConnectionAttemptEndpointBusy { .. })
            ),
            "different internal trust authorities must refuse sharing"
        );
        assert!(ws.connection_attempts().terminal_attempt(653).is_none());
    }

    #[test]
    fn tui_6_4_trust_context_unconfigured_wire_path_stays_skipped() {
        let mut ws = empty_workspace();
        ws.set_credential_store(Arc::new(FakeCredentialStore::new()));
        let observed = Arc::new(Mutex::new(Vec::new()));
        let paths = Arc::clone(&observed);
        ws.set_sftp_connector(Arc::new(StubSftpConnector::new(move |options| {
            lock_or_recover(&paths).push((
                options.known_hosts_path,
                options.accept_new_host_key,
                options.insecure_accept_any_host_key,
            ));
            // No provider/default-path I/O in this unconfigured discriminator.
            Err(quickthorn_vfs::VfsError::Unsupported {
                op: "unconfigured fixture",
            })
        })));
        crate::build_registry()
            .expect("registry")
            .dispatch(
                &mut ws,
                "connections.attempt.begin",
                serde_json::json!({"attempt": 661, "kind": "sftp", "host": "isolated.invalid",
                "username": FIXTURE_USER, "password": FIXTURE_PASS,
                "known_hosts_path": "malicious-wire-path"}),
            )
            .expect("begin");
        ws.settle_pending_attempts(Duration::from_secs(10));
        assert_eq!(*lock_or_recover(&observed), vec![(None, false, false)]);
    }

    #[test]
    fn tui_6_4_trust_context_sharing_uses_captured_effective_path() {
        let dir = tempfile::tempdir().expect("isolated context");
        let first = dir.path().join("first_known_hosts");
        let second = dir.path().join("second_known_hosts");
        let mut ws = empty_workspace();
        ws.set_credential_store(Arc::new(FakeCredentialStore::new()));
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let release_rx = Mutex::new(release_rx);
        ws.set_sftp_connector(Arc::new(StubSftpConnector::new(move |options| {
            entered_tx
                .send(options.known_hosts_path)
                .expect("observed path");
            lock_or_recover(&release_rx)
                .recv_timeout(Duration::from_secs(10))
                .expect("release worker");
            Err(quickthorn_vfs::VfsError::Unsupported {
                op: "held context fixture",
            })
        })));
        ws.set_folder_connection_options(crate::workspace::AutoReconnectOptions {
            known_hosts_path: Some(first.clone()),
            ..Default::default()
        });
        let registry = crate::build_registry().expect("registry");
        let wire = |attempt| {
            serde_json::json!({
                "attempt": attempt, "kind": "sftp", "host": "isolated.invalid",
                "username": FIXTURE_USER, "password": FIXTURE_PASS,
            })
        };
        registry
            .dispatch(&mut ws, "connections.attempt.begin", wire(641))
            .expect("first");
        let observed = entered_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("worker entered");
        let same = registry.dispatch(&mut ws, "connections.attempt.begin", wire(642));
        let subscribers = ws
            .connection_attempts()
            .pending_attempt(641)
            .expect("pending")
            .subscribers;
        ws.set_folder_connection_options(crate::workspace::AutoReconnectOptions {
            known_hosts_path: Some(second),
            ..Default::default()
        });
        let different = registry.dispatch(&mut ws, "connections.attempt.begin", wire(643));
        let pending = ws.connection_attempts().pending_count();
        release_tx.send(()).expect("release");
        ws.settle_pending_attempts(Duration::from_secs(10));
        assert!(same.is_ok(), "same effective trust context must share");
        assert_eq!(subscribers, 2);
        assert_eq!(pending, 1);
        assert!(
            different.is_err(),
            "different effective trust context must refuse sharing"
        );
        assert_eq!(
            observed,
            Some(first),
            "worker captures the first host-owned path"
        );
        assert!(ws.connection_attempts().terminal_attempt(643).is_none());
    }

    struct HeldRetryProvider {
        inner: SftpProvider,
        hold: Arc<std::sync::atomic::AtomicBool>,
        entered: std::sync::mpsc::Sender<()>,
        release: Mutex<std::sync::mpsc::Receiver<()>>,
    }

    struct FolderRetryScenario {
        ws: Workspace,
        server: quickthorn_vfs::sftp_fixture::FixtureServer,
        _trust: tempfile::TempDir,
        credentials: Arc<FailingCredentialStore>,
        hold: Arc<AtomicBool>,
        entered: Receiver<()>,
        release: Option<Sender<()>>,
        connects: Arc<std::sync::atomic::AtomicUsize>,
        original: TerminalConnectionAttempt,
    }

    impl FolderRetryScenario {
        fn new() -> Self {
            let server = quickthorn_vfs::sftp_fixture::FixtureServer::start(&[(
                "denied",
                quickthorn_vfs::sftp_fixture::FixtureNode::File(b"not a folder"),
            )]);
            let trust = tempfile::tempdir().expect("owned trust");
            let known = trust.path().join("known_hosts");
            server.write_known_hosts(&known);
            let hold = Arc::new(AtomicBool::new(false));
            let (entered_tx, entered) = std::sync::mpsc::channel();
            let (release, release_rx) = std::sync::mpsc::channel();
            let receiver = Arc::new(Mutex::new(Some(release_rx)));
            let connects = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let credentials = Arc::new(FailingCredentialStore::new());
            let mut ws = empty_workspace();
            ws.set_credential_store(Arc::clone(&credentials) as Arc<dyn CredentialStore>);
            ws.set_folder_connection_options(crate::workspace::AutoReconnectOptions {
                known_hosts_path: Some(known.clone()),
                ..Default::default()
            });
            let worker_hold = Arc::clone(&hold);
            let worker_connects = Arc::clone(&connects);
            ws.set_sftp_connector(Arc::new(StubSftpConnector::new(move |options| {
                if options.known_hosts_path.as_ref() != Some(&known) {
                    return Err(quickthorn_vfs::VfsError::Unsupported {
                        op: "retry fixture requires owned trust",
                    });
                }
                worker_connects.fetch_add(1, Ordering::SeqCst);
                SftpProvider::connect(options).map(|inner| {
                    Box::new(HeldRetryProvider {
                        inner,
                        hold: Arc::clone(&worker_hold),
                        entered: entered_tx.clone(),
                        release: Mutex::new(
                            lock_or_recover(&receiver).take().expect("one transport"),
                        ),
                    }) as Box<dyn VfsProvider + Send + Sync>
                })
            })));
            let host = server.addr().ip().to_string();
            crate::build_registry().expect("registry").dispatch(&mut ws, "connections.attempt.begin", serde_json::json!({ "attempt": 711, "kind": "sftp", "host": host, "port": server.addr().port(), "username": FIXTURE_USER, "password": FIXTURE_PASS, "remote_root": "/denied", "pane": "left", "store_secret": true, "save": { "nickname": "owned retry", "kind": "sftp", "host": host, "username": FIXTURE_USER, "port": server.addr().port(), "remote_root": "/denied" } })).expect("registered Begin");
            ws.settle_pending_attempts(Duration::from_secs(10));
            let original = ws
                .connection_attempts
                .terminal_attempt(711)
                .expect("terminal");
            assert!(original.connection.is_ok());
            assert!(original.folder.as_ref().expect("folder").access.is_err());
            assert!(original.keychain.as_ref().expect("keychain").is_err());
            assert!(original.save.as_ref().expect("save").is_err());
            Self {
                ws,
                server,
                _trust: trust,
                credentials,
                hold,
                entered,
                release: Some(release),
                connects,
                original,
            }
        }

        fn recover_folder(&self) {
            let folder = self.server.root_path().join("denied");
            std::fs::remove_file(&folder).expect("replace owned fixture file");
            std::fs::create_dir(&folder).expect("recovered fixture directory");
            std::fs::write(
                folder.join("recovered-marker"),
                b"owned retry recovery\0bytes\n",
            )
            .expect("marker");
        }

        fn begin_held(&mut self) {
            self.hold.store(true, Ordering::Release);
            crate::build_registry()
                .expect("registry")
                .dispatch(
                    &mut self.ws,
                    "connections.attempt.retry_listing",
                    serde_json::json!({"attempt": 711}),
                )
                .expect("retry admission");
            self.entered
                .recv_timeout(Duration::from_secs(10))
                .expect("actual retry provider entry");
        }

        fn release_and_settle(&mut self) {
            self.hold.store(false, Ordering::Release);
            if let Some(release) = self.release.take() {
                let _ = release.send(());
            }
            self.ws.settle_pending_attempts(Duration::from_secs(10));
            assert_eq!(
                self.ws.connection_attempts.in_flight_count(),
                0,
                "all retry workers reaped"
            );
        }

        fn assert_other_halves(&self) -> TerminalConnectionAttempt {
            let mut actual = self
                .ws
                .connection_attempts
                .terminal_attempt(711)
                .expect("original owner");
            let result = actual.clone();
            actual.folder = self.original.folder.clone();
            assert_eq!(
                actual, self.original,
                "only the addressed folder half may change"
            );
            assert_eq!(self.connects.load(Ordering::SeqCst), 1, "no reconnect");
            result
        }
    }

    impl Drop for FolderRetryScenario {
        fn drop(&mut self) {
            self.hold.store(false, Ordering::Release);
            if let Some(release) = self.release.take() {
                let _ = release.send(());
            }
            self.ws.settle_pending_attempts(Duration::from_secs(10));
        }
    }

    #[test]
    fn tui_6_4_folder_retry_retention_preserves_owner_halves_and_live_secret() {
        let mut fixture = FolderRetryScenario::new();
        fixture.recover_folder();
        fixture.begin_held();
        let registry = crate::build_registry().expect("registry");
        for attempt in 1200..1200 + MAX_RETAINED_ATTEMPTS as u64 + 1 {
            registry.dispatch(&mut fixture.ws, "connections.attempt.begin", serde_json::json!({ "attempt": attempt, "action": "save_only", "kind": "sftp", "host": "other.fixture", "save": { "nickname": "separate save", "host": "other.fixture", "kind": "sftp" } })).expect("separate local terminal");
        }
        let pending_owner = fixture.ws.connection_attempts.pending_attempt(711);
        let secret_survived = fixture.ws.connection_attempts.held_secret(711).is_some();
        let retention = fixture.ws.connection_attempts.retained_count();
        fixture.release_and_settle();
        let result = fixture.assert_other_halves();
        assert!(
            pending_owner.is_some(),
            "terminal retention cannot evict pending retry"
        );
        assert!(
            secret_survived,
            "another completion cannot prune the retry's authenticated credential"
        );
        assert_eq!(retention, MAX_RETAINED_ATTEMPTS);
        assert!(result.folder.as_ref().expect("folder").access.is_ok());
        let location = fixture
            .ws
            .list_locations(false)
            .into_iter()
            .find(|location| Some(&location.id) == result.connection.as_ref().ok())
            .expect("same mount");
        let mut target = VPath::from_os_path(&location.root).expect("mount");
        target.push("recovered-marker".into());
        assert_eq!(
            fixture
                .ws
                .vfs_provider()
                .read(&target)
                .expect("mounted marker")
                .read_to_end()
                .expect("bytes"),
            b"owned retry recovery\0bytes\n"
        );
        fixture.credentials.recover();
        registry
            .dispatch(
                &mut fixture.ws,
                "connections.attempt.retry_keychain",
                serde_json::json!({"attempt": 711, "store_secret": true}),
            )
            .expect("original live credential retry");
        assert!(
            fixture
                .credentials
                .get(
                    SFTP_SERVICE,
                    &sftp_account(
                        FIXTURE_USER,
                        &fixture.server.addr().ip().to_string(),
                        fixture.server.addr().port()
                    )
                )
                .is_ok_and(|secret| secret == FIXTURE_PASS),
            "only the authenticated credential is stored"
        );
    }

    fn assert_folder_retry_stops_only_folder(cancel: bool) {
        let mut fixture = FolderRetryScenario::new();
        fixture.recover_folder();
        fixture.begin_held();
        let registry = crate::build_registry().expect("registry");
        let expiry_observed = if cancel {
            registry
                .dispatch(
                    &mut fixture.ws,
                    "connections.attempt.cancel",
                    serde_json::json!({"attempt": 711}),
                )
                .expect("cancel only listing");
            true
        } else {
            lock_or_recover(&fixture.ws.connection_attempts.state)
                .deadlines
                .insert(711, Instant::now());
            fixture.ws.take_attempt_completions() > 0
        };
        let stopped = fixture.ws.connection_attempts.terminal_attempt(711);
        let refused = registry.dispatch(
            &mut fixture.ws,
            "connections.attempt.retry_listing",
            serde_json::json!({"attempt": 711}),
        );
        let charged = lock_or_recover(&fixture.ws.connection_attempts.state).resource_count();
        fixture.release_and_settle();
        assert!(
            matches!(
                refused,
                Err(CoreError::ConnectionAttemptEndpointBusy { .. })
            ),
            "the recorded owner is busy awaiting worker cleanup, not unknown"
        );
        assert!(expiry_observed, "expiry is an actual registry mutation");
        assert_eq!(
            charged, 1,
            "an abandoned worker remains charged exactly once"
        );
        assert_eq!(
            Some(fixture.assert_other_halves()),
            stopped,
            "late success cannot replace cancellation/deadline"
        );
        assert!(stopped
            .expect("stopped folder")
            .folder
            .expect("folder")
            .access
            .is_err());
    }

    #[test]
    fn tui_6_4_folder_retry_cancel_preserves_halves_and_reaps_late_work() {
        assert_folder_retry_stops_only_folder(true);
    }

    #[test]
    fn tui_6_4_folder_retry_deadline_preserves_halves_and_reaps_late_work() {
        assert_folder_retry_stops_only_folder(false);
    }

    #[test]
    fn tui_6_4_folder_retry_exact_mount_replacement_or_removal_cannot_publish_success() {
        let mut refused = Vec::new();
        for replace in [true, false] {
            let mut fixture = FolderRetryScenario::new();
            fixture.recover_folder();
            fixture.begin_held();
            let id = fixture
                .original
                .connection
                .as_ref()
                .expect("connection")
                .clone();
            let location = fixture
                .ws
                .list_locations(false)
                .into_iter()
                .find(|location| location.id == id)
                .expect("location");
            let identity = fixture.ws.remote_route_identities.get(&id).cloned();
            if replace {
                fixture
                    .ws
                    .register_remote(
                        location.clone(),
                        Arc::new(
                            FakeVfs::builder()
                                .dir("/")
                                .file_with_content("/replacement-marker", b"replacement bytes")
                                .build(),
                        ),
                    )
                    .expect("replacement mount");
                if let Some(identity) = identity {
                    fixture
                        .ws
                        .remote_route_identities
                        .insert(id.clone(), identity);
                }
            } else {
                crate::build_registry()
                    .expect("registry")
                    .dispatch(
                        &mut fixture.ws,
                        "locations.disconnect",
                        serde_json::json!({"id": id}),
                    )
                    .expect("remove addressed mount");
            }
            fixture.release_and_settle();
            let result = fixture.assert_other_halves();
            refused.push(result.folder.expect("folder").access.is_err());
            if replace {
                let mut target = VPath::from_os_path(&location.root).expect("root");
                target.push("replacement-marker".into());
                assert_eq!(
                    fixture
                        .ws
                        .vfs_provider()
                        .read(&target)
                        .expect("replacement read")
                        .read_to_end()
                        .expect("bytes"),
                    b"replacement bytes"
                );
            } else {
                assert!(!fixture
                    .ws
                    .list_locations(false)
                    .iter()
                    .any(|location| location.id == id));
            }
        }
        assert_eq!(refused, vec![true, true], "a successful captured provider probe cannot bless either a replacement or a missing mount");
    }

    #[test]
    fn tui_6_4_folder_retry_shares_unique_bounded_capacity_with_unreaped_workers() {
        struct ReleaseOpener(Arc<HeldOpener>);
        impl Drop for ReleaseOpener {
            fn drop(&mut self) {
                self.0.release_all();
            }
        }
        let mut fixture = FolderRetryScenario::new();
        fixture.recover_folder();
        fixture.begin_held();
        let opener = Arc::new(HeldOpener::default());
        for invoke in 0..MAX_PENDING_ATTEMPTS - 1 {
            opener.hold_invoke(invoke);
        }
        let _release_opener = ReleaseOpener(Arc::clone(&opener));
        fixture
            .ws
            .set_system_opener(Arc::clone(&opener) as Arc<dyn SystemOpener>);
        let registry = crate::build_registry().expect("registry");
        let mut admitted = Vec::new();
        let attempts = 1200..1200 + MAX_PENDING_ATTEMPTS as u64 - 1;
        for attempt in attempts.clone() {
            let result = registry.dispatch(&mut fixture.ws, "connections.attempt.begin", serde_json::json!({"attempt": attempt, "kind": "smb", "host": format!("capacity-{attempt}.fixture"), "share": "Public"}));
            admitted.push(result.is_ok());
        }
        opener.wait_holding(admitted.iter().filter(|accepted| **accepted).count());
        let full_count = lock_or_recover(&fixture.ws.connection_attempts.state).resource_count();
        let pending_order: Vec<u64> = fixture
            .ws
            .connection_attempts
            .pending()
            .into_iter()
            .map(|pending| pending.attempt)
            .collect();
        let overflow = registry.dispatch(&mut fixture.ws, "connections.attempt.begin", serde_json::json!({"attempt": 801, "kind": "smb", "host": "overflow.fixture", "share": "Public"}));
        for attempt in attempts.clone() {
            let _ = registry.dispatch(
                &mut fixture.ws,
                "connections.attempt.cancel",
                serde_json::json!({"attempt": attempt}),
            );
        }
        let abandoned_count =
            lock_or_recover(&fixture.ws.connection_attempts.state).resource_count();
        let abandoned_overflow = registry.dispatch(&mut fixture.ws, "connections.attempt.begin", serde_json::json!({"attempt": 802, "kind": "smb", "host": "abandoned-overflow.fixture", "share": "Public"}));
        opener.release_all();
        fixture.release_and_settle();
        assert!(
            admitted.iter().all(|accepted| *accepted),
            "each pending worker is charged once"
        );
        assert_eq!(full_count, MAX_PENDING_ATTEMPTS);
        assert_eq!(abandoned_count, MAX_PENDING_ATTEMPTS);
        let mut expected_order: Vec<u64> = std::iter::once(fixture.original.attempt)
            .chain(attempts)
            .collect();
        expected_order.sort_unstable();
        assert_eq!(
            pending_order, expected_order,
            "retry projection preserves the existing oldest-ID order"
        );
        assert!(
            overflow.is_err() && abandoned_overflow.is_err(),
            "pending and cancelled unreaped workers share the bounded resource budget"
        );
        assert!(fixture
            .assert_other_halves()
            .folder
            .expect("folder")
            .access
            .is_ok());
    }

    #[test]
    fn tui_6_4_folder_retry_drop_cancels_owned_worker_without_publication() {
        let mut fixture = FolderRetryScenario::new();
        fixture.recover_folder();
        fixture.begin_held();
        let handle = lock_or_recover(&fixture.ws.connection_attempts.state)
            .in_flight
            .get_mut(&711)
            .expect("owned worker")
            .worker
            .take()
            .expect("join handle");
        let abandoned = Arc::clone(
            &lock_or_recover(&fixture.ws.connection_attempts.state)
                .in_flight
                .get(&711)
                .expect("owned worker")
                .abandoned,
        );
        let original_provider = fixture
            .ws
            .connection_attempts
            .state
            .lock()
            .expect("state")
            .folder_retries
            .get(&711)
            .map(|retry| Arc::clone(&retry.provider))
            .expect("captured provider");
        let ws = std::mem::replace(&mut fixture.ws, empty_workspace());
        drop(ws);
        let cancelled = abandoned.load(Ordering::Acquire);
        fixture.hold.store(false, Ordering::Release);
        fixture
            .release
            .take()
            .expect("release")
            .send(())
            .expect("release owned worker");
        handle.join().expect("actual dropped worker exited");
        assert!(cancelled, "workspace drop cancels the captured retry");
        let target = VPath::parse("/recovered-marker").expect("marker");
        assert_eq!(
            original_provider
                .read(&target)
                .expect("captured mount survives only through its Arc")
                .read_to_end()
                .expect("bytes"),
            b"owned retry recovery\0bytes\n"
        );
        assert_eq!(fixture.ws.connection_attempts.pending_count(), 0);
        assert_eq!(
            fixture.ws.connection_attempts.retained_count(),
            0,
            "dropped completion cannot publish into a new workspace"
        );
    }

    #[test]
    fn tui_6_4_folder_retry_wrong_owner_generation_cannot_finish_or_reap_held_worker() {
        let mut fixture = FolderRetryScenario::new();
        fixture.recover_folder();
        fixture.begin_held();
        fixture
            .ws
            .connection_attempts
            .tx
            .send(AttemptCompletion {
                attempt: 711,
                generation: fixture.original.generation + 1,
                status: AttemptStatus::Done(AttemptDone::FolderListed(Ok(()))),
            })
            .expect("stale completion");
        let changes = fixture.ws.take_attempt_completions();
        let still_pending = fixture
            .ws
            .connection_attempts
            .pending_attempt(711)
            .is_some();
        let still_charged = fixture.ws.connection_attempts.in_flight_count();
        fixture.release_and_settle();
        assert_eq!(
            changes, 0,
            "stale completion is not an observed registry change"
        );
        assert!(
            still_pending,
            "wrong original owner generation must not publish"
        );
        assert_eq!(
            still_charged, 1,
            "wrong completion cannot reap a live worker"
        );
        assert!(fixture
            .assert_other_halves()
            .folder
            .expect("folder")
            .access
            .is_ok());
    }

    #[test]
    fn tui_6_4_folder_retry_same_drain_preserves_original_authenticated_credential() {
        fn wait_finished(ws: &Workspace, attempt: u64) -> bool {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let finished = lock_or_recover(&ws.connection_attempts.state)
                    .in_flight
                    .get(&attempt)
                    .and_then(|handle| handle.worker.as_ref())
                    .is_some_and(JoinHandle::is_finished);
                if finished || Instant::now() >= deadline {
                    return finished;
                }
                std::thread::yield_now();
            }
        }
        let mut fixture = FolderRetryScenario::new();
        fixture.recover_folder();
        fixture.begin_held();
        // A second real registered worker, using the existing FakeVfs seam,
        // queues Connected before the held pinned SFTP folder can report.
        fixture
            .ws
            .set_sftp_connector(Arc::new(StubSftpConnector::new(|_options| {
                Ok(Box::new(
                    FakeVfs::builder()
                        .dir("/")
                        .file_with_content("/other-marker", b"other batch owner")
                        .build(),
                ))
            })));
        let registry = crate::build_registry().expect("registry");
        registry.dispatch(&mut fixture.ws, "connections.attempt.begin", serde_json::json!({"attempt": 712, "kind": "sftp", "host": "other-batch.fixture", "username": "other-user", "password": "fixture-only second credential", "store_secret": false})).expect("separate registered admission");
        let connected_finished_first = wait_finished(&fixture.ws, 712);
        fixture.hold.store(false, Ordering::Release);
        fixture
            .release
            .take()
            .expect("release")
            .send(())
            .expect("release real SFTP folder");
        let folder_finished_second = wait_finished(&fixture.ws, 711);
        // Both actual workers have queued Done before this ONE drain. No
        // fabricated completion, message requeue or timing/sleep premise.
        fixture.ws.take_attempt_completions();
        fixture.release_and_settle();
        let original_after = fixture.assert_other_halves();
        let credential_survived = fixture.ws.connection_attempts.held_secret(711).is_some();
        let writes_before = fixture.credentials.writes().len();
        fixture.credentials.recover();
        let keychain_retry = registry.dispatch(
            &mut fixture.ws,
            "connections.attempt.retry_keychain",
            serde_json::json!({"attempt": 711, "store_secret": true}),
        );
        let account = sftp_account(
            FIXTURE_USER,
            &fixture.server.addr().ip().to_string(),
            fixture.server.addr().port(),
        );
        let actual_original_secret = fixture
            .credentials
            .get(SFTP_SERVICE, &account)
            .is_ok_and(|secret| secret == FIXTURE_PASS);
        assert!(
            connected_finished_first && folder_finished_second,
            "actual queued completion order must be observed before the single drain"
        );
        assert!(original_after.folder.expect("folder").access.is_ok());
        assert!(
            credential_survived,
            "same-drain Connected retention pruned the authenticated folder-retry owner"
        );
        assert!(
            keychain_retry.is_ok(),
            "fresh-consent retry must use the original authenticated credential"
        );
        assert!(
            actual_original_secret,
            "the original account must receive its original credential, never the second worker's"
        );
        assert_eq!(fixture.credentials.writes().len(), writes_before + 1);
        let second = fixture
            .ws
            .connection_attempts
            .terminal_attempt(712)
            .expect("second owner");
        let second_location = fixture
            .ws
            .list_locations(false)
            .into_iter()
            .find(|location| Some(&location.id) == second.connection.as_ref().ok())
            .expect("actual second mount");
        let mut marker = VPath::from_os_path(&second_location.root).expect("second root");
        marker.push("other-marker".into());
        assert_eq!(
            fixture
                .ws
                .vfs_provider()
                .read(&marker)
                .expect("second mounted contents")
                .read_to_end()
                .expect("bytes"),
            b"other batch owner"
        );
    }

    impl VfsProvider for HeldRetryProvider {
        fn list(
            &self,
            path: &VPath,
            opts: quickthorn_vfs::ListOptions,
        ) -> quickthorn_vfs::Result<quickthorn_vfs::ListingStream> {
            self.inner.list(path, opts)
        }

        fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
            if self.hold.load(std::sync::atomic::Ordering::SeqCst) {
                let _ = self.entered.send(());
                lock_or_recover(&self.release)
                    .recv_timeout(Duration::from_secs(10))
                    .expect("release held retry");
            }
            self.inner.metadata(path)
        }

        fn read(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::ReadHandle> {
            self.inner.read(path)
        }

        fn capabilities(&self) -> quickthorn_vfs::Capabilities {
            quickthorn_vfs::Capabilities {
                metadata_no_follow: false,
                read_bounded_no_follow: false,
                ..self.inner.capabilities()
            }
        }
    }

    #[test]
    fn tui_6_4_registered_retry_listing_releases_workspace_for_local_work() {
        let server = quickthorn_vfs::sftp_fixture::FixtureServer::start(&[(
            "denied",
            quickthorn_vfs::sftp_fixture::FixtureNode::File(b"not a folder"),
        )]);
        let dir = tempfile::tempdir().expect("isolated trust directory");
        let known = dir.path().join("known_hosts");
        server.write_known_hosts(&known);
        let hold = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let trust_bytes = std::fs::read(&known).expect("trust bytes");
        let connector_known = known.clone();
        let connects = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let worker_connects = Arc::clone(&connects);
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let receiver = Arc::new(Mutex::new(Some(release_rx)));
        let mut ws = empty_workspace();
        ws.set_credential_store(Arc::new(FakeCredentialStore::new()));
        ws.set_folder_connection_options(crate::workspace::AutoReconnectOptions {
            known_hosts_path: Some(known.clone()),
            ..Default::default()
        });
        let provider_hold = Arc::clone(&hold);
        ws.set_sftp_connector(Arc::new(StubSftpConnector::new(move |options| {
            // Refuse an incorrect captured path before any ambient trust I/O.
            if options.known_hosts_path.as_ref() != Some(&connector_known) {
                return Err(quickthorn_vfs::VfsError::Unsupported {
                    op: "retry fixture requires its owned trust path",
                });
            }
            worker_connects.fetch_add(1, Ordering::SeqCst);
            SftpProvider::connect(options).map(|inner| {
                Box::new(HeldRetryProvider {
                    inner,
                    hold: Arc::clone(&provider_hold),
                    entered: entered_tx.clone(),
                    release: Mutex::new(lock_or_recover(&receiver).take().expect("one transport")),
                }) as Box<dyn VfsProvider + Send + Sync>
            })
        })));
        let registry = crate::build_registry().expect("registry");
        registry.dispatch(&mut ws, "connections.attempt.begin", serde_json::json!({
            "attempt": 65, "kind": "sftp", "host": server.addr().ip().to_string(),
            "port": server.addr().port(), "username": FIXTURE_USER, "password": FIXTURE_PASS,
            "remote_root": "/denied", "pane": "left", "store_secret": false,
        })).expect("registered admission");
        ws.settle_pending_attempts(Duration::from_secs(10));
        let terminal = ws
            .connection_attempts()
            .terminal_attempt(65)
            .expect("terminal");
        assert!(terminal.connection.is_ok(), "fixture authenticated");
        assert!(
            terminal.folder.as_ref().expect("folder").access.is_err(),
            "fixture folder failed"
        );
        let connected = terminal.connection.clone();
        let locations_before = ws.list_locations(false);
        let keymap = crate::default_keymap().expect("keymap");
        let left_before = ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("remote route")
            .path()
            .clone();
        ws.set_active_side(PaneSide::Right);
        let local_before = ws
            .column(PaneSide::Right)
            .active()
            .file()
            .expect("local route")
            .path()
            .clone();
        assert_eq!(local_before, VPath::parse("/home").expect("local path"));
        let shared = Arc::new(Mutex::new(ws));
        let retry_ws = Arc::clone(&shared);
        let (returned_tx, returned_rx) = std::sync::mpsc::channel();
        hold.store(true, std::sync::atomic::Ordering::SeqCst);
        let retry = std::thread::spawn(move || {
            let outcome = crate::build_registry().expect("registry").dispatch(
                &mut lock_or_recover(&retry_ws),
                "connections.attempt.retry_listing",
                serde_json::json!({"attempt": 65}),
            );
            returned_tx.send(()).expect("report caller return");
            outcome
        });
        entered_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("actual registered retry entered provider");
        // Observe the caller returning before local dispatch, so worker entry
        // cannot race the admission borrow. Timeout is only a deadlock escape;
        // release/join below precede every assertion about this outcome.
        let caller_returned_while_held = returned_rx.recv_timeout(Duration::from_secs(5)).is_ok();
        let mut held_snapshot = None;
        let mut duplicate = None;
        let local_path_while_held = if caller_returned_while_held {
            match shared.try_lock() {
                Ok(mut ws) => {
                    held_snapshot = crate::handle_query(
                        Some(&mut ws),
                        &registry,
                        &keymap,
                        quickthorn_api::Query::ConnectionAttempt {
                            attempt: 65,
                            generation: None,
                        },
                    )
                    .ok();
                    duplicate = Some(registry.dispatch(
                        &mut ws,
                        "connections.attempt.retry_listing",
                        serde_json::json!({"attempt": 65}),
                    ));
                    registry
                        .dispatch(&mut ws, "nav.root", serde_json::Value::Null)
                        .ok()
                        .and_then(|_| {
                            ws.column(PaneSide::Right)
                                .active()
                                .file()
                                .ok()
                                .map(|file| file.path().clone())
                        })
                }
                Err(_) => None,
            }
        } else {
            None
        };
        let local_completed_while_held = local_path_while_held.as_ref() == Some(&VPath::root());
        hold.store(false, std::sync::atomic::Ordering::SeqCst);
        release_tx.send(()).expect("release provider");
        let retry_outcome = retry.join().expect("retry caller joined");
        let mut ws = lock_or_recover(&shared);
        ws.settle_pending_attempts(Duration::from_secs(10));
        if !local_completed_while_held {
            registry
                .dispatch(&mut ws, "nav.root", serde_json::Value::Null)
                .expect("same local command after release");
        }
        assert_eq!(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("local route")
                .path(),
            &VPath::parse("/").expect("root")
        );
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("remote route")
                .path(),
            &left_before
        );
        assert_eq!(
            ws.connection_attempts()
                .terminal_attempt(65)
                .expect("same attempt")
                .connection,
            connected
        );
        let retried = ws
            .connection_attempts()
            .terminal_attempt(65)
            .expect("terminal");
        assert_eq!(retried.generation, terminal.generation);
        assert_eq!(retried.open, terminal.open);
        assert_eq!(retried.save, terminal.save);
        assert_eq!(retried.keychain, terminal.keychain);
        assert_eq!(retried.folder.as_ref().expect("folder").root, "/denied");
        assert!(retried.folder.as_ref().expect("folder").access.is_err());
        assert_eq!(ws.list_locations(false), locations_before);
        assert_eq!(
            connects.load(Ordering::SeqCst),
            1,
            "retry must not reauthenticate or remount"
        );
        assert_eq!(std::fs::read(&known).expect("trust bytes"), trust_bytes);
        assert_eq!(
            std::fs::read(server.root_path().join("denied"))
                .expect("exact remote fixture file bytes"),
            b"not a folder"
        );
        assert!(
            retry_outcome.is_ok(),
            "command success means admission only"
        );
        assert!(duplicate.expect("held duplicate observation").is_err());
        let Some(quickthorn_api::QueryResult::ConnectionAttempt(Some(snapshot))) = held_snapshot
        else {
            panic!("missing held addressed query");
        };
        assert_eq!(snapshot.generation, terminal.generation);
        assert_eq!(
            snapshot.stage,
            quickthorn_api::ConnectionAttemptStage::Opening
        );
        assert!(snapshot.pending.is_some() && snapshot.terminal.is_none());
        assert!(
            caller_returned_while_held,
            "registered retry_listing did not return admission while provider work was held"
        );
        assert!(local_completed_while_held, "registered retry_listing held the workspace borrow and blocked ordinary local navigation");
    }

    /// ADR-0037: production `connections.attempt.begin` must refuse the
    /// fixture-only host-key bypass rather than forwarding it to SFTP.
    #[test]
    fn production_begin_rejects_insecure_accept_any_host_key() {
        let _guard = ForceProductionHostKeyPolicy::arm();
        let mut ws = workspace();
        let err = ws
            .begin_connection_attempt(sftp_args(1, "127.0.0.1", 22, "quickthorn", "x"))
            .expect_err("production begin must reject insecure_accept_any_host_key");
        match err {
            CoreError::InvalidArguments { id, message } => {
                assert_eq!(id, "connections.attempt.begin");
                assert!(
                    message.contains("fixture-only"),
                    "refusal must name the fixture-only contract, got {message}"
                );
            }
            other => panic!("expected InvalidArguments, got {other:?}"),
        }
    }

    // --- 3.1: bounded, observable attempt lifecycle -------------------------

    #[test]
    fn connection_attempt_settle_deadline_is_the_attempts_own_bound() {
        let now = Instant::now();
        // The caller's explicit window and the pending attempt's own deadline
        // are both honored; neither a 30 s convenience cap nor the absence of
        // a pending attempt may shorten an attempt that declared more.
        assert_eq!(
            settle_deadline(Duration::from_secs(1), None, now),
            now + Duration::from_secs(1),
            "an empty registry waits exactly the caller's window"
        );
        assert_eq!(
            settle_deadline(Duration::from_secs(300), None, now),
            now + Duration::from_secs(300),
            "the five-minute interactive SMB budget must not be truncated to {MAX_ATTEMPT_SETTLE:?}"
        );
        assert_eq!(
            settle_deadline(
                Duration::from_secs(300),
                Some(now + Duration::from_secs(299)),
                now
            ),
            now + Duration::from_secs(299),
            "a pending attempt stops the wait at its own deadline"
        );
        assert_eq!(
            settle_deadline(
                Duration::from_secs(2),
                Some(now + Duration::from_secs(299)),
                now
            ),
            now + Duration::from_secs(2),
            "the caller's shorter explicit window is still honored"
        );
    }

    /// A completion released *while* the settle is already waiting is awaited
    /// and applied: the wait is still running when the worker reports, so the
    /// result is observed rather than abandoned. (That the window follows the
    /// attempt's own recorded bound — not a 30 s convenience cap — is proven by
    /// `settle_deadline` and the recorded-deadline assertion; this fixture
    /// releases near-bound and proves the wait observes a mid-wait completion.)
    #[test]
    fn connection_attempt_settle_awaits_a_completion_released_while_it_waits() {
        let matching = "/mnt/beyond.example/Public";
        let (mut ws, opener, _creds) = attempt_workspace(&[(matching, "beyond.example")]);
        opener.hold_invoke(0);
        ws.begin_connection_attempt(smb_args(41, "beyond.example", "Public"))
            .expect("begin");
        // The worker is genuinely parked: the completion can only arrive once
        // the test releases the opener, inside the settle call below.
        opener.wait_holding(1);

        // The completion is released *while* the settle waits: the wait is
        // driven by the attempt's own bound, not by a 30 s convenience
        // ceiling, so this is exactly the shape the old truncation missed.
        let (released_tx, released_rx) = std::sync::mpsc::channel();
        let release = {
            let opener = Arc::clone(&opener);
            std::thread::spawn(move || {
                let _ = released_rx.recv_timeout(Duration::from_secs(5));
                opener.release_all();
            })
        };
        let settle = std::thread::spawn(move || {
            // Block inside the settle's own wait first, so the release below
            // genuinely arrives *while* the wait is running.
            let started = Instant::now();
            ws.settle_pending_attempts(ConnectionAttemptKind::Smb.budget());
            (ws, started.elapsed())
        });
        opener.wait_holding(1);
        // Let the settle thread enter its own wait before anything is released.
        std::thread::sleep(Duration::from_millis(50));
        let _ = released_tx.send(());
        release.join().expect("the release thread joins");
        let (ws, waited) = settle.join().expect("the settle thread joins");

        let _ = waited;
        let terminal = ws
            .connection_attempts()
            .terminal_attempt(41)
            .expect("the completion must be awaited to its own bound and applied");
        assert!(
            terminal.connection.is_ok(),
            "the late-but-successful OS wait must connect: {:?}",
            terminal.connection
        );
    }

    #[test]
    fn connection_attempt_records_context_and_advances_generation() {
        let server = quickthorn_vfs::sftp_fixture::FixtureServer::start(&[(
            "attempt-marker.txt",
            quickthorn_vfs::sftp_fixture::FixtureNode::File(b"ok"),
        )]);
        let host = server.addr().ip().to_string();
        let port = server.addr().port();
        let mut ws = empty_workspace();

        let first = ws
            .begin_connection_attempt(sftp_args(1, &host, port, FIXTURE_USER, FIXTURE_PASS))
            .expect("first parameterized attempt");
        // `connections.attempt.begin` returns at admission (C3): the host
        // observes the result through the completion pass.
        ws.settle_pending_attempts(Duration::from_secs(10));
        let first_record = ws
            .connection_attempts()
            .terminal_attempt(1)
            .expect("first attempt reaches a terminal outcome");
        assert_eq!(
            first_record.endpoint.host, host,
            "the attempt context captured at begin must be the connection that ran"
        );
        assert_eq!(first_record.endpoint.port, port);
        assert_eq!(first_record.endpoint.kind, ConnectionAttemptKind::Sftp);
        assert_eq!(
            first_record.stage,
            ConnectionAttemptStage::Finished,
            "a finished attempt reports the typed finished stage"
        );
        assert!(
            first_record.connection.is_ok(),
            "a real fixture connect must succeed, got {:?}",
            first_record.connection
        );

        let second = ws
            .begin_connection_attempt(sftp_args(
                2,
                &server.addr().ip().to_string(),
                port,
                FIXTURE_USER,
                FIXTURE_PASS,
            ))
            .expect("second attempt");
        assert!(
            second > first,
            "each admission must advance the generation (first={first}, second={second})"
        );
    }

    #[test]
    fn connection_attempt_stage_is_awaiting_os_while_the_mount_is_held() {
        let (mut ws, opener, _creds) = attempt_workspace(&[]);
        opener.hold_invoke(0);
        ws.begin_connection_attempt(smb_args(1, "stage.example", "Public"))
            .expect("begin");
        opener.wait_holding(1);

        let pending = ws
            .connection_attempts()
            .pending_attempt(1)
            .expect("the held OS wait is pending");
        assert_eq!(
            pending.stage,
            ConnectionAttemptStage::AwaitingOs,
            "the typed stage must name the OS wait, not be inferred from a rendering"
        );
        assert_eq!(pending.endpoint.share, "Public");
        assert_eq!(pending.subscribers, 1, "the asking pane is one subscriber");

        opener.release_all();
        ws.settle_pending_attempts(Duration::from_secs(5));
        let finished = ws
            .connection_attempts()
            .terminal_attempt(1)
            .expect("a released OS wait reaches a terminal outcome");
        assert_eq!(finished.stage, ConnectionAttemptStage::Finished);
    }

    #[test]
    fn connection_attempt_stage_stream_covers_the_os_wait() {
        let (mut ws, opener, _creds) = attempt_workspace(&[]);
        opener.hold_invoke(0);
        ws.begin_connection_attempt(smb_args(1, "stream.example", "Public"))
            .expect("begin");
        opener.wait_holding(1);
        let pending = ws
            .connection_attempts()
            .pending_attempt(1)
            .expect("pending");
        assert_eq!(pending.stage, ConnectionAttemptStage::AwaitingOs);
        opener.release_all();
        ws.settle_pending_attempts(Duration::from_secs(5));
        // The stage stream is typed, so an OS wait is observable in the
        // retained record's stage rather than parsed out of a message.
        let terminal = ws
            .connection_attempts()
            .terminal_attempt(1)
            .expect("terminal");
        assert_eq!(terminal.stage.as_str(), "finished");
    }

    #[test]
    fn connection_attempt_query_window_refuses_oversize_before_allocation() {
        let ws = workspace();
        let attempts = ws.connection_attempts();
        assert_eq!(attempts.check_window(DEFAULT_ATTEMPT_WINDOW), Ok(()));
        assert_eq!(attempts.check_window(MAX_ATTEMPT_WINDOW), Ok(()));
        let err = attempts
            .check_window(MAX_ATTEMPT_WINDOW + 1)
            .expect_err("an oversize window must be a typed error, not a truncated page");
        assert_eq!(
            err,
            ConnectionAttemptError::WindowTooLarge {
                requested: MAX_ATTEMPT_WINDOW + 1,
                max: MAX_ATTEMPT_WINDOW,
            }
        );
        assert!(
            err.to_string().contains(&MAX_ATTEMPT_WINDOW.to_string()),
            "the refusal must name the cap: {err}"
        );
        assert!(attempts.terminal().is_empty(), "no attempt has run yet");
    }

    #[test]
    fn connection_attempt_routed_connect_waits_its_own_budget() {
        // A routed attempt that really starts the OS wait declares its own
        // interactive bound in the registry; `wait_attempt` derives the wait
        // from that, never from a shorter caller-side ceiling.
        let (mut ws, opener, _creds) = attempt_workspace(&[]);
        opener.set_park_release(Duration::from_millis(600));
        opener.hold_invoke(0);
        let mut args = smb_args(1, "routed-budget.example", "Public");
        args.pane = Some(PaneSide::Left);
        ws.begin_connection_attempt(args)
            .expect("a wire begin is admitted");
        let pending = ws
            .connection_attempts()
            .pending_attempt(1)
            .expect("the attempt is pending while its OS wait is parked");
        assert_eq!(
            pending.endpoint.kind,
            ConnectionAttemptKind::Smb,
            "fixture: this is the SMB route whose interactive bound is at stake"
        );
        let deadline = ws
            .connection_attempts()
            .next_deadline()
            .expect("the pending attempt declares its own deadline");
        assert!(
            deadline.saturating_duration_since(Instant::now()) >= MAX_ATTEMPT_SETTLE,
            "the routed attempt's own bound must be recorded, not the {MAX_ATTEMPT_SETTLE:?} ceiling"
        );
        // The parked worker is released by its own escape, so the fixture does
        // not outlive the test.
        ws.settle_pending_attempts(Duration::from_secs(10));
        let terminal = ws
            .connection_attempts()
            .terminal_attempt(1)
            .expect("the released OS wait settles");
        assert!(
            terminal.connection.is_err(),
            "no mount appeared, so the typed miss is reported: {:?}",
            terminal.connection
        );
    }

    /// R2-C1: an addressed saved connect awaits **its own** attempt, so an
    /// unrelated pending attempt whose deadline is earlier cannot truncate the
    /// window and report the untyped `Ops("no outcome")` while the saved
    /// endpoint is still connecting.
    #[test]
    fn connection_attempt_saved_connect_waits_its_own_deadline_past_an_earlier_one() {
        let server = quickthorn_vfs::sftp_fixture::FixtureServer::start(&[(
            "r2c1.txt",
            quickthorn_vfs::sftp_fixture::FixtureNode::File(b"ok"),
        )]);
        let host = server.addr().ip().to_string();
        let port = server.addr().port();

        let (mut ws, opener, credentials) = attempt_workspace(&[]);
        let account = sftp_account(FIXTURE_USER, &host, port);
        credentials
            .set(SFTP_SERVICE, &account, FIXTURE_PASS)
            .expect("seed keychain");
        let dir = tempfile::tempdir().expect("tempdir");
        let store = ConnectionStore::at(dir.path().join("connections.toml"));
        store
            .save(SavedConnection {
                id: String::new(),
                nickname: "r2c1".to_owned(),
                kind: ConnectionKind::Sftp,
                host: host.clone(),
                port,
                username: FIXTURE_USER.to_owned(),
                remote_root: Some("/".to_owned()),
                share: None,
                auto_reconnect: false,
                auth: Default::default(),
            })
            .expect("seed the saved record");
        ws.set_connection_store(store);

        // Park the addressed provider connect so it is provably still running
        // while the unrelated attempt's deadline passes.
        let gate = Arc::new(Mutex::new(std::sync::mpsc::channel::<()>().1));
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
        *lock_or_recover(&gate) = gate_rx;
        ws.set_sftp_connector(Arc::new(StubSftpConnector::new(move |options| {
            let _ = entered_tx.send(());
            let _ = lock_or_recover(&gate).recv_timeout(Duration::from_secs(5));
            SftpProvider::connect(options)
                .map(|provider| Box::new(provider) as Box<dyn VfsProvider + Send + Sync>)
        })));

        // An unrelated attempt is pending and parked. Its recorded deadline is
        // the earliest of the two pending attempts — exactly what the
        // workspace-wide settle stopped at.
        opener.hold_invoke(0);
        ws.begin_connection_attempt(smb_args(1, "unrelated.example", "Other"))
            .expect("the unrelated begin is admitted");
        opener.wait_holding(1);
        {
            let mut state = lock_or_recover(&ws.connection_attempts.state);
            state
                .deadlines
                .insert(1, Instant::now() + Duration::from_millis(50));
        }

        let (result_tx, result_rx) = std::sync::mpsc::channel();
        let connect = std::thread::spawn(move || {
            let result = ws.connect_saved(
                "r2c1",
                &crate::workspace::AutoReconnectOptions {
                    insecure_accept_any_host_key: true,
                    ..crate::workspace::AutoReconnectOptions::default()
                },
            );
            let _ = result_tx.send((ws, result));
        });
        entered_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the addressed provider connect started");
        // The unrelated deadline passes first, while the addressed connect is
        // still parked: the workspace-wide settle returned here without an
        // outcome for an endpoint that was still connecting.
        std::thread::sleep(Duration::from_millis(150));
        let _ = gate_tx.send(());
        let (ws, result) = result_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the saved connect returns");
        connect.join().expect("the connect thread joins");
        opener.release_all();

        let id = result.expect(
            "the addressed wait must run to its own attempt's bound, not stop at the \
             unrelated attempt's earlier deadline with `no outcome`",
        );
        assert!(
            ws.list_locations(false)
                .iter()
                .any(|location| location.id == id),
            "the saved connect registers the location it connected"
        );
    }

    /// R2-C1: a routed saved connect that coalesces with an attempt already in
    /// flight awaits the shared work it joined — a subscriber id addresses its
    /// group — instead of reporting "no outcome" while the shared transport is
    /// still connecting.
    #[test]
    fn connection_attempt_saved_connect_awaits_the_shared_attempt_it_joined() {
        let (mut ws, opener, _creds) = attempt_workspace(&[]);
        let dir = tempfile::tempdir().expect("tempdir");
        let store = ConnectionStore::at(dir.path().join("connections.toml"));
        store
            .save(SavedConnection {
                id: String::new(),
                nickname: "joined".to_owned(),
                kind: ConnectionKind::Smb,
                host: "joined.example".to_owned(),
                port: 0,
                username: String::new(),
                remote_root: None,
                share: Some("Public".to_owned()),
                auto_reconnect: false,
                auth: Default::default(),
            })
            .expect("seed the saved record");
        ws.set_connection_store(store);

        // The shared OS wait is parked, so the saved connect below can only
        // answer by awaiting the work it joins.
        opener.hold_invoke(0);
        let mut leader = smb_args(1, "joined.example", "Public");
        leader.pane = Some(PaneSide::Left);
        ws.begin_connection_attempt(leader)
            .expect("the wire begin is admitted");
        opener.wait_holding(1);

        let (result_tx, result_rx) = std::sync::mpsc::channel();
        let connect = std::thread::spawn(move || {
            let result =
                ws.connect_saved("joined", &crate::workspace::AutoReconnectOptions::default());
            let _ = result_tx.send(result);
        });
        // The saved connect subscribes to the parked attempt: one OS wait, not
        // a second one it would otherwise have to wait out alone.
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(
            opener.invokes(),
            1,
            "the saved connect must join the pending attempt, not start a second OS wait"
        );

        opener.release_all();
        let result = result_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the saved connect returns");
        connect.join().expect("the connect thread joins");

        // No mount appeared, so the joined connect reports the shared typed
        // miss — never the untyped "no outcome" for work still in flight.
        let err = result.expect_err("the shared attempt missed its mount");
        assert!(
            matches!(&err, CoreError::InvalidArguments { id, .. } if id == "connections.connect"),
            "the joined saved connect reports its own typed miss, got {err:?}"
        );
    }

    #[test]
    fn connection_attempt_retention_is_bounded_and_refuses_an_oversize_window() {
        let ws = workspace();
        let attempts = ws.connection_attempts();
        assert_eq!(attempts.retained_count(), 0);
        for attempt in 1..=(MAX_RETAINED_ATTEMPTS as u64 + 1) {
            attempts.retain_terminal(TerminalConnectionAttempt {
                attempt,
                generation: attempt,
                endpoint: ConnectionEndpoint {
                    kind: ConnectionAttemptKind::Smb,
                    host: format!("host-{attempt}.example"),
                    port: 0,
                    username: String::new(),
                    remote_root: String::new(),
                    share: "Public".to_owned(),
                    folder_requested: false,
                    reuse_listed: false,
                    command_id: None,
                    report_open: false,
                    label: None,
                    handoff_budget: None,
                },
                stage: ConnectionAttemptStage::Finished,
                action: ConnectionAttemptAction::ConnectAndOpen,
                connection: Err(ConnectionAttemptFailure::Cancelled),
                open: ConnectionAttemptOpen::IntentStale,
                save: None,
                save_intent: None,
                folder: None,
                keychain: None,
            });
        }
        assert_eq!(
            attempts.retained_count(),
            MAX_RETAINED_ATTEMPTS,
            "terminal retention must stop at its cap; pending work is what is never evicted"
        );
        assert_eq!(
            attempts.terminal().len(),
            MAX_RETAINED_ATTEMPTS,
            "the retained answer is bounded by the cap, not by the caller's ask"
        );
        // The newest outcome must survive the cap: a retry addresses the
        // attempt that just finished, so the evicted record is the oldest.
        let newest = MAX_RETAINED_ATTEMPTS as u64 + 1;
        assert!(
            attempts.terminal_attempt(newest).is_some(),
            "the {newest}th terminal outcome must still be readable"
        );
        assert!(
            attempts.terminal_attempt(1).is_none(),
            "retention evicts the oldest outcome, never the newest"
        );
        let err = attempts
            .check_window(MAX_ATTEMPT_WINDOW + 1)
            .expect_err("a window over the cap is refused before allocation");
        assert_eq!(
            err,
            ConnectionAttemptError::WindowTooLarge {
                requested: MAX_ATTEMPT_WINDOW + 1,
                max: MAX_ATTEMPT_WINDOW,
            }
        );
    }

    #[test]
    fn connection_attempt_subscriber_cap_refuses_the_next_subscriber() {
        let (mut ws, opener, _creds) = attempt_workspace(&[]);
        opener.hold_invoke(0);
        ws.begin_connection_attempt(smb_args(1, "subs.example", "Public"))
            .expect("begin");
        opener.wait_holding(1);
        let attempts = ws.connection_attempts();
        assert_eq!(attempts.pending_attempt(1).expect("pending").subscribers, 1);
        for expected in 2..=MAX_ATTEMPT_SUBSCRIBERS {
            assert_eq!(
                attempts
                    .subscribe(1)
                    .expect("a subscriber under the cap joins"),
                expected
            );
        }
        let err = attempts
            .subscribe(1)
            .expect_err("the 33rd subscriber must be refused");
        assert_eq!(
            err,
            ConnectionAttemptError::SubscriberLimit {
                attempt: 1,
                limit: MAX_ATTEMPT_SUBSCRIBERS,
            }
        );
        opener.release_all();
        ws.settle_pending_attempts(Duration::from_secs(5));
    }

    #[test]
    fn connection_attempt_begin_rejects_an_unusable_endpoint() {
        let mut ws = empty_workspace();
        let mut args = smb_args(1, "endpoint.example", "Public");
        args.share = None;
        let err = ws
            .begin_connection_attempt(args)
            .expect_err("an SMB attempt without a share cannot connect");
        assert!(matches!(err, CoreError::InvalidArguments { .. }), "{err:?}");
        assert_eq!(
            ws.connection_attempts().pending_count(),
            0,
            "a refused endpoint must not be admitted"
        );

        let mut args = smb_args(2, "operator@endpoint.example", "Public");
        args.share = Some("Public".to_owned());
        let err = ws
            .begin_connection_attempt(args)
            .expect_err("a host carrying credentials must be refused before dispatch");
        assert!(matches!(err, CoreError::InvalidArguments { .. }), "{err:?}");
    }

    #[test]
    fn connection_attempt_cancel_and_open_address_the_id() {
        let (mut ws, opener, _creds) = attempt_workspace(&[]);
        opener.hold_invoke(0);
        ws.begin_connection_attempt(smb_args(7, "cancel.example", "Public"))
            .expect("begin");
        opener.wait_holding(1);
        assert_eq!(ws.connection_attempts().pending_count(), 1);

        ws.cancel_connection_attempt(7)
            .expect("cancel must address a pending attempt by its caller-named id");
        assert_eq!(
            ws.connection_attempts().pending_count(),
            0,
            "a cancelled attempt is no longer pending"
        );
        let terminated = ws
            .connection_attempts()
            .terminal_attempt(7)
            .expect("cancel produces a typed terminal outcome");
        assert_eq!(
            terminated.connection,
            Err(ConnectionAttemptFailure::Cancelled)
        );

        let err = ws
            .cancel_connection_attempt(4242)
            .expect_err("an unknown id is a typed not-found, not a silent success");
        assert!(err.to_string().contains("4242"), "{err}");
        let err = ws
            .open_connection_attempt(4242)
            .expect_err("opening an unknown attempt is a typed not-found");
        assert!(err.to_string().contains("4242"), "{err}");

        opener.release_all();
        ws.settle_pending_attempts(Duration::from_secs(5));
    }

    /// Guard for the stale-completion rule: a late result for an attempt the
    /// caller cancelled must not land a mount afterwards.
    #[test]
    fn connection_attempt_cancelled_worker_never_lands_a_mount() {
        let (mut ws, opener, _creds) = attempt_workspace(&[]);
        opener.hold_invoke(0);
        ws.begin_connection_attempt(smb_args(3, "late.example", "Public"))
            .expect("begin");
        opener.wait_holding(1);
        ws.cancel_connection_attempt(3).expect("cancel");
        opener.release_all();
        ws.settle_pending_attempts(Duration::from_secs(5));

        let terminated = ws
            .connection_attempts()
            .terminal_attempt(3)
            .expect("cancelled attempt is retained");
        assert_eq!(
            terminated.connection,
            Err(ConnectionAttemptFailure::Cancelled),
            "the late OS result must not replace the cancellation"
        );
        assert_eq!(
            ws.connection_attempts()
                .terminal_attempt(3)
                .expect("retained")
                .stage,
            ConnectionAttemptStage::AwaitingOs,
            "the terminal record keeps the stage the attempt was cancelled in"
        );
    }

    // --- 3.3: coalesce matching work, keep subscriber boundaries -----------

    /// Two panes asking for the same endpoint/account/action share one OS
    /// wait, and each still owns its captured tab.
    #[test]
    fn connection_attempt_compatible_begins_share_one_held_transport() {
        let matching = "/mnt/panes.example/Public";
        let (mut ws, opener, _creds) = attempt_workspace(&[(matching, "panes.example")]);
        opener.hold_invoke(0);

        let mut left = smb_args(1, "panes.example", "Public");
        left.pane = Some(PaneSide::Left);
        ws.begin_connection_attempt(left).expect("left begin");
        opener.wait_holding(1);

        let mut right = smb_args(2, "panes.example", "Public");
        right.pane = Some(PaneSide::Right);
        ws.begin_connection_attempt(right)
            .expect("a matching begin must join the attempt already in flight");

        assert_eq!(
            opener.invokes(),
            1,
            "compatible work must share the one OS wait, not start a second"
        );
        assert_eq!(
            ws.connection_attempts()
                .pending_attempt(1)
                .expect("the shared attempt stays pending")
                .subscribers,
            2,
            "both panes subscribe to the shared transport"
        );
        assert_eq!(
            ws.connection_attempts()
                .pending_attempt(2)
                .expect("the joining pane addresses the shared attempt by its own id")
                .endpoint
                .host,
            "panes.example"
        );
        assert_eq!(
            ws.connection_attempts().pending_count(),
            1,
            "coalescing must not create a second pending attempt"
        );

        opener.release_all();
        ws.settle_pending_attempts(Duration::from_secs(5));

        let left_record = ws
            .connection_attempts()
            .terminal_attempt(1)
            .expect("the asking pane has its own terminal outcome");
        let right_record = ws
            .connection_attempts()
            .terminal_attempt(2)
            .expect("the joining pane has its own terminal outcome");
        assert!(
            left_record.connection.is_ok(),
            "the shared connect must succeed: {:?}",
            left_record.connection
        );
        assert_eq!(
            right_record.connection, left_record.connection,
            "both subscribers report the one shared connection"
        );
        assert_eq!(
            left_record.open,
            ConnectionAttemptOpen::Navigated,
            "the captured left tab opens the connected location"
        );
        assert_eq!(
            right_record.open,
            ConnectionAttemptOpen::Navigated,
            "the captured right tab opens the same connection under its own intent"
        );
        let target = VPath::from_os_path(Path::new(matching)).expect("path");
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &target
        );
        assert_eq!(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &target
        );
    }

    /// Sharing a transport never shares a saving choice: only the subscriber
    /// that asked persists a record, and the other keeps its own outcome.
    #[test]
    fn connection_attempt_shared_transport_keeps_saving_choices_separate() {
        let matching = "/mnt/save-share.example/Public";
        let (mut ws, opener, _creds) = attempt_workspace(&[(matching, "save-share.example")]);
        let dir = tempfile::tempdir().expect("tempdir");
        ws.set_connection_store(ConnectionStore::at(dir.path().join("connections.toml")));
        opener.hold_invoke(0);

        let mut saving = smb_args(1, "save-share.example", "Public");
        saving.save = Some(ConnectionAttemptSaveIntent {
            nickname: "media".to_owned(),
            kind: Some("smb".to_owned()),
            host: "save-share.example".to_owned(),
            port: None,
            username: None,
            remote_root: None,
            share: Some("Public".to_owned()),
            auto_reconnect: false,
        });
        ws.begin_connection_attempt(saving).expect("first begin");
        opener.wait_holding(1);
        ws.begin_connection_attempt(smb_args(2, "save-share.example", "Public"))
            .expect("the second subscriber joins the shared transport");

        opener.release_all();
        ws.settle_pending_attempts(Duration::from_secs(5));

        let saving_record = ws
            .connection_attempts()
            .terminal_attempt(1)
            .expect("terminal");
        let other_record = ws
            .connection_attempts()
            .terminal_attempt(2)
            .expect("terminal");
        assert!(
            saving_record.connection.is_ok(),
            "the shared connect must succeed: {:?}",
            saving_record.connection
        );
        assert_eq!(
            saving_record.save,
            Some(Ok("saved".to_owned())),
            "the subscriber that asked persists its shortcut"
        );
        assert_eq!(
            other_record.save, None,
            "sharing a transport must not share a saving choice"
        );
        assert_eq!(
            ws.list_saved_connections()
                .expect("list")
                .iter()
                .filter(|record| record.nickname == "media")
                .count(),
            1,
            "exactly the one requested record is written"
        );
    }

    /// The coalescing key is the exact endpoint/account/auth context/action: a
    /// matching context joins, an incompatible mutation of a pending endpoint
    /// is refused instead of overlapping it, and a different account on the
    /// same host is its own endpoint.
    #[test]
    fn connection_attempt_coalesces_only_the_exact_context() {
        let attempts = ConnectionAttempts::new();
        let endpoint = |username: &str| ConnectionEndpoint {
            kind: ConnectionAttemptKind::Sftp,
            host: "coalesce.example".to_owned(),
            port: 22,
            username: username.to_owned(),
            remote_root: "/".to_owned(),
            share: String::new(),
            folder_requested: false,
            reuse_listed: false,
            command_id: None,
            report_open: false,
            label: None,
            handoff_budget: None,
        };
        let explicit = AttemptAuthContext::from_args(&sftp_args(
            0,
            "coalesce.example",
            22,
            "alice",
            "session-secret",
        ));
        let keychain =
            AttemptAuthContext::from_args(&sftp_args(0, "coalesce.example", 22, "alice", ""));
        assert_ne!(
            explicit, keychain,
            "fixture: an explicit password and a keychain lookup are different auth contexts"
        );

        let started = attempts
            .admit(
                1,
                endpoint("alice"),
                ConnectionAttemptAction::ConnectAndOpen,
                explicit.clone(),
                None,
                None,
                false,
            )
            .expect("first admission");
        assert!(
            matches!(started, Admission::Started(_)),
            "the first admission claims the work"
        );
        let joined = attempts
            .admit(
                2,
                endpoint("alice"),
                ConnectionAttemptAction::ConnectAndOpen,
                explicit.clone(),
                None,
                None,
                false,
            )
            .expect("a matching context joins");
        assert!(
            matches!(joined, Admission::Joined { .. }),
            "a matching context must coalesce, not start new work"
        );
        assert_eq!(
            attempts
                .pending_attempt(2)
                .expect("the joining subscriber addresses the shared attempt")
                .subscribers,
            2,
            "the matching begin shares the one worker instead of starting another"
        );
        assert_eq!(attempts.pending_count(), 1);

        let conflict = attempts
            .admit(
                3,
                endpoint("alice"),
                ConnectionAttemptAction::ConnectAndOpen,
                keychain,
                None,
                None,
                false,
            )
            .expect_err("an incompatible mutation of a pending endpoint must not overlap it");
        assert_eq!(
            conflict,
            ConnectionAttemptError::EndpointBusy {
                endpoint: "sftp://alice@coalesce.example:22#/".to_owned(),
            }
        );
        assert_eq!(
            attempts.pending_count(),
            1,
            "the refused mutation is not admitted as a second pending attempt"
        );

        let other_account = attempts
            .admit(
                4,
                endpoint("bob"),
                ConnectionAttemptAction::ConnectAndOpen,
                explicit,
                None,
                None,
                false,
            )
            .expect("a different account on the same host is its own endpoint");
        assert!(
            matches!(other_account, Admission::Started(_)),
            "different SFTP accounts never share authentication"
        );
        assert_eq!(attempts.pending_count(), 2);
    }

    // --- 3.4: addressed cancellation, cleanup and deadlines -----------------

    /// Cancellation is addressed to one subscriber: the shared work keeps
    /// running for the other pane, which is the only one that navigates.
    #[test]
    fn connection_attempt_cancel_detaches_only_the_addressed_subscriber() {
        let matching = "/mnt/detach.example/Public";
        let (mut ws, opener, _creds) = attempt_workspace(&[(matching, "detach.example")]);
        opener.hold_invoke(0);

        let mut left = smb_args(1, "detach.example", "Public");
        left.pane = Some(PaneSide::Left);
        ws.begin_connection_attempt(left).expect("left begin");
        opener.wait_holding(1);
        let mut right = smb_args(2, "detach.example", "Public");
        right.pane = Some(PaneSide::Right);
        ws.begin_connection_attempt(right).expect("right joins");
        let left_before = ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .path()
            .clone();

        ws.cancel_connection_attempt(1)
            .expect("cancel addresses the left subscriber");
        assert_eq!(
            ws.connection_attempts()
                .pending_attempt(2)
                .expect("the right subscriber is still interested")
                .subscribers,
            1,
            "only the addressed subscriber left the shared attempt"
        );
        assert_eq!(
            opener.holding(),
            1,
            "the surviving subscriber keeps the shared OS wait running"
        );
        let cancelled = ws
            .connection_attempts()
            .terminal_attempt(1)
            .expect("the cancelled subscriber gets a typed terminal outcome");
        assert_eq!(
            cancelled.connection,
            Err(ConnectionAttemptFailure::Cancelled)
        );

        opener.release_all();
        ws.settle_pending_attempts(Duration::from_secs(5));

        let surviving = ws
            .connection_attempts()
            .terminal_attempt(2)
            .expect("the surviving subscriber reaches its own outcome");
        assert!(
            surviving.connection.is_ok(),
            "the shared work still connects: {:?}",
            surviving.connection
        );
        assert_eq!(
            surviving.open,
            ConnectionAttemptOpen::Navigated,
            "only the surviving subscriber navigates"
        );
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &left_before,
            "a detached subscriber's pane is never navigated by the shared work"
        );
        assert_eq!(
            ws.column(PaneSide::Right)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &VPath::from_os_path(Path::new(matching)).expect("path")
        );
    }

    /// The last subscriber leaving ends the shared wait and frees the
    /// endpoint, so a later attempt for it is admitted rather than refused.
    #[test]
    fn connection_attempt_last_subscriber_cancel_releases_the_endpoint() {
        let matching = "/mnt/release.example/Public";
        let (mut ws, opener, _creds) = attempt_workspace(&[(matching, "release.example")]);
        opener.hold_invoke(0);

        ws.begin_connection_attempt(smb_args(1, "release.example", "Public"))
            .expect("begin");
        opener.wait_holding(1);
        ws.begin_connection_attempt(smb_args(2, "release.example", "Public"))
            .expect("a second subscriber joins the shared transport");
        assert_eq!(
            ws.connection_attempts()
                .pending_attempt(1)
                .expect("shared attempt")
                .subscribers,
            2
        );

        ws.cancel_connection_attempt(1).expect("detach the first");
        ws.cancel_connection_attempt(2)
            .expect("the last subscriber stops the shared wait");
        assert_eq!(
            ws.connection_attempts().pending_count(),
            0,
            "the last interested subscriber leaving ends the pending attempt"
        );
        for attempt in [1, 2] {
            assert_eq!(
                ws.connection_attempts()
                    .terminal_attempt(attempt)
                    .unwrap_or_else(|| panic!("attempt {attempt} must reach a terminal outcome"))
                    .connection,
                Err(ConnectionAttemptFailure::Cancelled)
            );
        }

        // No endpoint lock is held once the last subscriber leaves: the freed
        // endpoint accepts new work while the OS wait finishes unobserved.
        ws.begin_connection_attempt(smb_args(3, "release.example", "Public"))
            .expect("the released endpoint accepts a new attempt");
        opener.wait_invokes(2);
        assert_eq!(
            opener.invokes(),
            2,
            "the new attempt really starts its own work"
        );

        opener.release_all();
        ws.settle_pending_attempts(Duration::from_secs(5));
        let late = ws
            .connection_attempts()
            .terminal_attempt(1)
            .expect("still retained");
        assert_eq!(
            late.connection,
            Err(ConnectionAttemptFailure::Cancelled),
            "a late OS result must not replace the typed cancellation"
        );
        assert!(
            ws.list_locations(false)
                .iter()
                .any(|location| location.root == Path::new(matching)),
            "a mount that landed after Stop waiting is still catalogue truth"
        );
    }

    /// Past its own bound an attempt expires with a typed outcome instead of
    /// staying pending, and a late report only reconciles the catalogue.
    #[test]
    fn connection_attempt_expired_deadline_is_a_typed_terminal_outcome() {
        let matching = "/mnt/deadline.example/Public";
        let (mut ws, opener, _creds) = attempt_workspace(&[(matching, "deadline.example")]);
        opener.hold_invoke(0);
        let mut args = smb_args(1, "deadline.example", "Public");
        args.pane = Some(PaneSide::Left);
        ws.begin_connection_attempt(args).expect("begin");
        opener.wait_holding(1);
        let left_before = ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .path()
            .clone();

        let past = Instant::now() + ConnectionAttemptKind::Smb.budget() + Duration::from_secs(1);
        ws.connection_attempts().expire_due(past);

        assert_eq!(
            ws.connection_attempts().pending_count(),
            0,
            "an expired attempt is no longer pending"
        );
        let expired = ws
            .connection_attempts()
            .terminal_attempt(1)
            .expect("expiry retains a typed terminal outcome");
        assert_eq!(
            expired.connection,
            Err(ConnectionAttemptFailure::Deadline),
            "the bound's expiry is its own typed outcome, not a lost attempt"
        );
        assert_eq!(
            expired.stage,
            ConnectionAttemptStage::AwaitingOs,
            "the record keeps the stage the attempt expired in"
        );

        // The OS wait cannot be recalled: its late result must not replace the
        // expiry, and it must not navigate the captured pane.
        opener.release_all();
        ws.settle_pending_attempts(Duration::from_secs(5));
        assert_eq!(
            ws.connection_attempts()
                .terminal_attempt(1)
                .expect("still retained")
                .connection,
            Err(ConnectionAttemptFailure::Deadline)
        );
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &left_before,
            "an expired attempt never navigates"
        );
        assert!(
            ws.list_locations(false)
                .iter()
                .any(|location| location.root == Path::new(matching)),
            "the late mount still becomes catalogue truth"
        );
    }

    /// A tab closed while the work is pending is never replaced by a sibling;
    /// a live subscriber of the same shared transport still opens its own tab.
    #[test]
    fn connection_attempt_completion_never_substitutes_a_closed_tab() {
        let matching = "/mnt/closed.example/Public";
        let (mut ws, opener, _creds) = attempt_workspace(&[(matching, "closed.example")]);
        ws.new_tab(PaneSide::Left).expect("a second left tab");
        let doomed = ws.column(PaneSide::Left).active().id();
        opener.hold_invoke(0);

        let mut left = smb_args(1, "closed.example", "Public");
        left.pane = Some(PaneSide::Left);
        ws.begin_connection_attempt(left)
            .expect("begin for the doomed tab");
        opener.wait_holding(1);
        let mut right = smb_args(2, "closed.example", "Public");
        right.pane = Some(PaneSide::Right);
        ws.begin_connection_attempt(right)
            .expect("a live subscriber joins");

        ws.close_tab_by_id(doomed)
            .expect("the captured tab closes while the wait is pending");
        let sibling = ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .path()
            .clone();
        assert_ne!(
            sibling,
            VPath::from_os_path(Path::new(matching)).expect("path"),
            "fixture: the sibling is not already at the connected location"
        );

        opener.release_all();
        ws.settle_pending_attempts(Duration::from_secs(5));

        let closed = ws
            .connection_attempts()
            .terminal_attempt(1)
            .expect("terminal");
        assert!(
            closed.connection.is_ok(),
            "the mount still connects: {:?}",
            closed.connection
        );
        assert_eq!(
            closed.open,
            ConnectionAttemptOpen::IntentStale,
            "a closed captured tab is never substituted"
        );
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &sibling,
            "no sibling tab is chosen as a substitute for the closed target"
        );
        assert_eq!(
            ws.connection_attempts()
                .terminal_attempt(2)
                .expect("terminal")
                .open,
            ConnectionAttemptOpen::Navigated,
            "the live subscriber still opens its own captured tab"
        );
        assert!(
            ws.list_locations(false)
                .iter()
                .any(|location| location.root == Path::new(matching)),
            "a connection whose target tab closed still enters the catalogue"
        );
    }

    /// An endpoint already mounted more than once is never resolved silently:
    /// the attempt stops with the typed ambiguity and both mount instances
    /// stay available for an explicit choice.
    #[test]
    fn connection_attempt_ambiguous_mount_never_picks_one() {
        let first = "/mnt/amb.example/Public";
        let second = "/run/user/1000/gvfs/smb-share:server=amb.example,share=public";
        let (mut ws, _opener, _creds) =
            attempt_workspace(&[(first, "amb.example"), (second, "amb.example")]);
        let mut args = smb_args(1, "amb.example", "Public");
        args.pane = Some(PaneSide::Left);
        ws.begin_connection_attempt(args).expect("begin");
        ws.settle_pending_attempts(Duration::from_secs(5));

        let terminal = ws
            .connection_attempts()
            .terminal_attempt(1)
            .expect("terminal");
        let failure = terminal
            .connection
            .expect_err("an ambiguous endpoint has no single answer");
        // Task 3.6: the coordinator hands the caller the typed ambiguity with
        // every instance, so a frontend renders a chooser without parsing.
        let ConnectionAttemptFailure::AmbiguousMount {
            host,
            share,
            candidates,
        } = &failure
        else {
            panic!("an ambiguous endpoint must be a typed mount choice: {failure:?}");
        };
        assert_eq!(host, "amb.example");
        assert_eq!(share, "Public");
        assert_eq!(
            candidates.len(),
            2,
            "both mount instances are offered for the explicit choice"
        );
        let mut roots: Vec<&str> = candidates
            .iter()
            .map(|candidate| candidate.root.as_str())
            .collect();
        roots.sort_unstable();
        let mut expected = vec![first, second];
        expected.sort_unstable();
        assert_eq!(
            roots, expected,
            "the candidates must name the mounts that really match, not just one of them"
        );
        assert!(
            candidates
                .iter()
                .all(|candidate| !candidate.label.is_empty() && !candidate.location_id.is_empty()),
            "a choice needs mount details, not ids alone: {candidates:?}"
        );
        assert_eq!(
            terminal.open,
            ConnectionAttemptOpen::NotConnected,
            "an ambiguous mount navigates nothing"
        );
        assert_eq!(
            ws.list_locations(false)
                .into_iter()
                .filter(|location| {
                    location.root == Path::new(first) || location.root == Path::new(second)
                })
                .count(),
            2,
            "both mount instances stay available for explicit selection"
        );
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &VPath::parse("/home").expect("home"),
            "an ambiguous mount leaves the captured tab alone"
        );
    }

    // --- 3.2: provider/OS work off the workspace lock ----------------------

    #[test]
    fn connection_attempt_held_remote_leaves_local_commands_usable() {
        let (mut ws, opener, _creds) = attempt_workspace(&[]);
        opener.hold_invoke(0);
        ws.begin_connection_attempt(smb_args(9, "held.example", "Public"))
            .expect("begin returns while the OS wait is pending");
        opener.wait_holding(1);
        assert_eq!(
            opener.invokes(),
            1,
            "fixture: the OS helper really was invoked and is parked"
        );

        // A local listing/navigation command completes while that remote
        // worker is still held: nothing in dispatch waits on it.
        ws.parent()
            .expect("a local navigation must not wait on the remote");
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &VPath::parse("/").expect("root"),
            "the local command must reach its destination while the remote is held"
        );
        assert_eq!(
            ws.connection_attempts()
                .pending_attempt(9)
                .expect("the remote is still pending")
                .stage,
            ConnectionAttemptStage::AwaitingOs,
            "the local command must not have released the remote worker"
        );
        assert_eq!(
            opener.holding(),
            1,
            "the remote worker is still inside the OS helper"
        );

        opener.release_all();
        ws.settle_pending_attempts(Duration::from_secs(5));
        assert_eq!(ws.connection_attempts().pending_count(), 0);
    }

    /// The mount only appears from the *second* probe onward — the "landed
    /// during the wait" shape the regression target uses.
    struct AppearLaterProbe {
        matching: DriveEntry,
        base: DriveSnapshot,
        calls: std::sync::atomic::AtomicUsize,
    }

    impl DriveProbe for AppearLaterProbe {
        fn probe(&self) -> DriveSnapshot {
            let n = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut snapshot = self.base.clone();
            if n >= 1 {
                snapshot.entries.push(self.matching.clone());
            }
            snapshot
        }
    }

    #[test]
    fn connection_attempt_smb_mount_landing_after_the_wait_still_connects() {
        let matching = "/mnt/late.example/Public";
        let base = DriveSnapshot {
            entries: vec![
                drive_entry("/", "/", VolumeKind::System),
                drive_entry(
                    "/mnt/fileserver.lan/docs",
                    "fileserver.lan",
                    VolumeKind::Network,
                ),
            ],
            errors: Vec::new(),
        };
        let vfs = FakeVfs::builder()
            .dir("/")
            .dir("/home")
            .dir("/mnt")
            .dir("/mnt/fileserver.lan")
            .dir("/mnt/fileserver.lan/docs")
            .dir("/mnt/late.example")
            .dir(matching)
            .build();
        let mut table = MountTable::new();
        table.mount(VPath::from_segments(Vec::new()), Arc::new(vfs));
        let mut ws = Workspace::new_with_drives(
            table,
            VPath::parse("/home").expect("left"),
            VPath::parse("/home").expect("right"),
            DriveCache::new(Box::new(AppearLaterProbe {
                matching: drive_entry(matching, "late.example", VolumeKind::Network),
                base,
                calls: std::sync::atomic::AtomicUsize::new(0),
            })),
        )
        .expect("workspace");
        let opener = Arc::new(FakeOpener::new());
        ws.set_system_opener(Arc::clone(&opener) as Arc<dyn SystemOpener>);

        // One listing pass lands before the attempt starts, so the mount that
        // appears next is the one the attempt's own refresh must find.
        let _ = ws.list_locations(true);
        ws.begin_connection_attempt(smb_args(31, "late.example", "Public"))
            .expect("begin");
        ws.settle_pending_attempts(Duration::from_secs(5));
        assert_eq!(
            ws.connection_attempts()
                .terminal_attempt(31)
                .expect("terminal")
                .connection
                .clone(),
            Ok(ws
                .list_locations(false)
                .iter()
                .find(|location| location.root == Path::new(matching))
                .expect("the late mount must be listed")
                .id
                .clone())
        );
    }

    #[test]
    fn connection_attempt_bounded_admission_refuses_the_33rd_without_spawning() {
        let (mut ws, opener, _creds) = attempt_workspace(&[]);
        for index in 0..MAX_PENDING_ATTEMPTS {
            opener.hold_invoke(index);
        }
        for attempt in 1..=MAX_PENDING_ATTEMPTS as u64 {
            ws.begin_connection_attempt(smb_args(
                attempt,
                &format!("pending-{attempt}.example"),
                "Public",
            ))
            .unwrap_or_else(|err| panic!("{}", failed("admission", &err)));
        }
        opener.wait_holding(MAX_PENDING_ATTEMPTS);
        assert_eq!(
            ws.connection_attempts().pending_count(),
            MAX_PENDING_ATTEMPTS
        );
        let invokes = opener.invokes();

        let err = ws
            .begin_connection_attempt(smb_args(
                MAX_PENDING_ATTEMPTS as u64 + 1,
                "overflow.example",
                "Public",
            ))
            .expect_err("the 33rd distinct attempt must be refused with Busy");
        assert!(
            err.to_string().to_ascii_lowercase().contains("pending"),
            "the refusal must name the cap: {err}"
        );
        assert_eq!(
            opener.invokes(),
            invokes,
            "a refused admission must not spawn work for the overflow attempt"
        );
        assert_eq!(
            ws.connection_attempts().pending_count(),
            MAX_PENDING_ATTEMPTS,
            "no pending attempt may be evicted to make room"
        );

        opener.release_all();
        ws.settle_pending_attempts(Duration::from_secs(10));
        assert_eq!(
            ws.connection_attempts().pending_count(),
            0,
            "every admitted attempt settles"
        );
    }

    #[test]
    fn connection_attempt_connect_and_open_register_the_listed_location() {
        let matching = "/mnt/open.example/Public";
        let (mut ws, _opener, _creds) = attempt_workspace(&[(matching, "open.example")]);
        let mut args = smb_args(5, "open.example", "Public");
        args.pane = Some(PaneSide::Left);
        ws.begin_connection_attempt(args).expect("begin");
        ws.settle_pending_attempts(Duration::from_secs(5));

        let terminal = ws
            .connection_attempts()
            .terminal_attempt(5)
            .expect("terminal");
        let id = terminal
            .connection
            .clone()
            .unwrap_or_else(|failure| panic!("the listed mount must connect, got {failure:?}"));
        assert!(
            ws.list_locations(false)
                .iter()
                .any(|location| location.id == id),
            "the connected location must be listed"
        );
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &VPath::from_os_path(Path::new(matching)).expect("path"),
            "the captured tab must open the connected location"
        );
        assert_eq!(terminal.open, ConnectionAttemptOpen::Navigated);

        // Explicit Open stays available after the fact.
        ws.open_connection_attempt(5)
            .expect("an explicit open must address a connected attempt");
    }

    #[test]
    fn connection_attempt_shortcut_save_is_a_separate_outcome() {
        let matching = "/mnt/save.example/Public";
        let (mut ws, _opener, _creds) = attempt_workspace(&[(matching, "save.example")]);
        let dir = tempfile::tempdir().expect("tempdir");
        ws.set_connection_store(ConnectionStore::at(dir.path().join("connections.toml")));

        let mut args = smb_args(6, "save.example", "Public");
        args.save = Some(ConnectionAttemptSaveIntent {
            nickname: "media".to_owned(),
            kind: Some("smb".to_owned()),
            host: "save.example".to_owned(),
            port: None,
            username: None,
            remote_root: None,
            share: Some("Public".to_owned()),
            auto_reconnect: false,
        });
        ws.begin_connection_attempt(args).expect("begin");
        ws.settle_pending_attempts(Duration::from_secs(5));

        let terminal = ws
            .connection_attempts()
            .terminal_attempt(6)
            .expect("terminal");
        assert!(
            terminal.connection.is_ok(),
            "the mount must connect: {:?}",
            terminal.connection
        );
        assert_eq!(
            terminal.save,
            Some(Ok("saved".to_owned())),
            "the shortcut is reported separately from the connection"
        );
        assert!(ws
            .list_saved_connections()
            .expect("list")
            .iter()
            .any(|saved| saved.nickname == "media"));
    }

    #[test]
    fn connection_attempt_host_key_refusals_keep_their_typed_wire_evidence() {
        // RG-6: SFTP connects through the observed attempt, so a first-seen or
        // changed host key must reach the subscriber as a typed failure with
        // the algorithm and complete fingerprint — never as prose to parse.
        for (failure, expected_kind, expected_algorithm) in [
            (
                quickthorn_vfs::VfsError::HostKeyUntrusted {
                    host: "devbox.local".to_owned(),
                    port: 2222,
                    algorithm: "ssh-ed25519".to_owned(),
                    fingerprint: "SHA256:first-seen".to_owned(),
                },
                quickthorn_api::ConnectionAttemptFailureKind::HostKeyUntrusted,
                "ssh-ed25519",
            ),
            (
                quickthorn_vfs::VfsError::HostKeyMismatch {
                    host: "devbox.local".to_owned(),
                    port: 2222,
                    algorithm: "rsa-sha2-512".to_owned(),
                    fingerprint: "SHA256:changed".to_owned(),
                },
                quickthorn_api::ConnectionAttemptFailureKind::HostKeyMismatch,
                "rsa-sha2-512",
            ),
        ] {
            let mut ws = empty_workspace();
            let stub = failure.clone();
            ws.set_sftp_connector(Arc::new(StubSftpConnector::new(move |_options| {
                Err(stub.clone())
            })));
            ws.begin_connection_attempt(sftp_args(41, "devbox.local", 2222, "irena", "pw"))
                .expect("begin");
            ws.settle_pending_attempts(Duration::from_secs(5));
            let terminal = ws
                .connection_attempts()
                .terminal_attempt(41)
                .expect("terminal");
            let wire = crate::dispatch::to_api_connection_outcome(terminal.connection.clone());
            match wire {
                quickthorn_api::ConnectionOutcome::Failed {
                    failure, host_key, ..
                } => {
                    assert_eq!(failure, expected_kind);
                    let evidence = host_key.expect("the presented key must ride the failure");
                    assert_eq!(evidence.host, "devbox.local");
                    assert_eq!(evidence.port, 2222);
                    assert_eq!(evidence.algorithm, expected_algorithm);
                    assert!(
                        !evidence.fingerprint.is_empty(),
                        "a prompt must never render a blank fingerprint"
                    );
                }
                other => panic!("expected a typed host-key failure, got {other:?}"),
            }
        }
    }

    #[test]
    fn connection_attempt_connect_never_writes_the_keychain_without_consent() {
        let server = quickthorn_vfs::sftp_fixture::FixtureServer::start(&[(
            "consent.txt",
            quickthorn_vfs::sftp_fixture::FixtureNode::File(b"ok"),
        )]);
        let host = server.addr().ip().to_string();
        let port = server.addr().port();
        let mut ws = empty_workspace();
        let credentials = Arc::new(FakeCredentialStore::new());
        ws.set_credential_store(Arc::clone(&credentials) as Arc<dyn CredentialStore>);

        let mut args = sftp_args(11, &host, port, FIXTURE_USER, FIXTURE_PASS);
        args.store_secret = false;
        ws.begin_connection_attempt(args).expect("connect");
        // Begin returns at admission (C3); the host settles the attempt's
        // completion before reading the keychain and catalogue halves. The
        // test's meaning is unchanged: declining storage writes nothing and
        // the session-only connection is usable.
        ws.settle_pending_attempts(Duration::from_secs(10));

        let account = sftp_account(FIXTURE_USER, &host, port);
        assert!(
            !credentials
                .has(SFTP_SERVICE, &account)
                .expect("keychain readable"),
            "declining storage must write nothing"
        );
        assert!(
            ws.list_locations(false)
                .iter()
                .any(|location| location.kind == LocationKind::Remote),
            "the session-only connection must still be usable"
        );

        // The same endpoint with explicit consent does write, after success.
        let mut args = sftp_args(12, &host, port, FIXTURE_USER, FIXTURE_PASS);
        args.store_secret = true;
        ws.begin_connection_attempt(args)
            .expect("connect with consent");
        ws.settle_pending_attempts(Duration::from_secs(10));
        assert!(
            credentials
                .has(SFTP_SERVICE, &account)
                .expect("keychain readable"),
            "explicit consent stores the password after a successful authentication"
        );
    }

    #[test]
    fn connection_attempt_begin_seeds_a_held_worker_slots_before_spawning() {
        // The registration order matters: a host draining completions in the
        // same call as begin must still find the attempt pending, not lost.
        let (mut ws, opener, _creds) = attempt_workspace(&[]);
        opener.hold_invoke(0);
        ws.begin_connection_attempt(smb_args(21, "order.example", "Public"))
            .expect("begin");
        assert_eq!(
            ws.connection_attempts().pending_count(),
            1,
            "an SMB attempt is pending the moment begin returns"
        );
        opener.release_all();
        ws.settle_pending_attempts(Duration::from_secs(5));
    }

    // --- 3.5: separate outcomes and retry-only-the-failed-step -------------

    /// Retry save performs no network work: the mount it already holds is
    /// never re-opened, and only the persistence half changes.
    #[test]
    fn connection_attempt_retry_save_does_no_network_work() {
        let matching = "/mnt/retry-save.example/Public";
        let (mut ws, opener, _creds) = attempt_workspace(&[(matching, "retry-save.example")]);
        let dir = tempfile::tempdir().expect("tempdir");
        let blocked = dir.path().join("blocked");
        std::fs::write(&blocked, b"not a directory").expect("seed blocking file");
        let store_path = blocked.join("connections.toml");
        ws.set_connection_store(ConnectionStore::at(&store_path));

        let mut args = smb_args(7, "retry-save.example", "Public");
        args.pane = Some(PaneSide::Left);
        args.save = Some(ConnectionAttemptSaveIntent {
            nickname: "media".to_owned(),
            kind: Some("smb".to_owned()),
            host: "retry-save.example".to_owned(),
            share: Some("Public".to_owned()),
            port: None,
            username: None,
            remote_root: None,
            auto_reconnect: false,
        });
        ws.begin_connection_attempt(args).expect("begin");
        ws.settle_pending_attempts(Duration::from_secs(5));
        // The baseline is taken *after* the connection: everything that
        // follows a retry-save has to leave the network counts alone.
        let opener_invokes = opener.invokes();

        let opened = ws
            .connection_attempts()
            .terminal_attempt(7)
            .expect("terminal");
        assert!(
            opened.connection.is_ok(),
            "the mount connects even when the shortcut cannot be saved: {:?}",
            opened.connection
        );
        assert!(
            opened
                .save
                .as_ref()
                .is_some_and(std::result::Result::is_err),
            "a denied save is its own reported half: {:?}",
            opened.save
        );
        assert_eq!(opened.open, ConnectionAttemptOpen::Navigated);
        let pane_before = ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .path()
            .clone();
        assert_eq!(
            pane_before,
            VPath::from_os_path(Path::new(matching)).expect("path")
        );

        // Unblock the store path by hand, then retry only the save: the
        // connection is already held, so a retry that reconnected would show
        // up as a second OS invoke.
        std::fs::remove_file(&blocked).expect("unblock the store path");
        std::fs::create_dir(&blocked).expect("store directory");
        let registry = crate::build_registry().expect("registry");
        registry
            .dispatch(
                &mut ws,
                "connections.attempt.retry_save",
                serde_json::json!({ "attempt": 7 }),
            )
            .expect("retry save must succeed once the store can be written");
        ws.settle_pending_attempts(Duration::from_secs(5));

        let retried = ws
            .connection_attempts()
            .terminal_attempt(7)
            .expect("terminal");
        assert_eq!(
            retried.connection, opened.connection,
            "retrying the save must not repeat the successful connection"
        );
        assert_eq!(
            retried.save,
            Some(Ok("saved".to_owned())),
            "retry save persists the shortcut the failed attempt asked for"
        );
        assert!(
            store_path.exists(),
            "the retried save really wrote the store"
        );
        assert_eq!(
            opener.invokes(),
            opener_invokes,
            "retry save must perform no network work: the OS helper is not invoked again"
        );
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &pane_before,
            "retry save must not move the pane"
        );
        assert_eq!(
            ws.list_saved_connections()
                .expect("list")
                .iter()
                .filter(|saved| saved.nickname == "media")
                .count(),
            1,
            "exactly the requested record is persisted"
        );
    }

    /// A retry with nothing to save is a typed refusal, not a silent success.
    #[test]
    fn connection_attempt_retry_save_without_a_save_request_is_refused() {
        let matching = "/mnt/retry-none.example/Public";
        let (mut ws, _opener, _creds) = attempt_workspace(&[(matching, "retry-none.example")]);
        let dir = tempfile::tempdir().expect("tempdir");
        ws.set_connection_store(ConnectionStore::at(dir.path().join("connections.toml")));

        let mut args = smb_args(8, "retry-none.example", "Public");
        args.pane = Some(PaneSide::Left);
        ws.begin_connection_attempt(args).expect("begin");
        ws.settle_pending_attempts(Duration::from_secs(5));
        assert_eq!(
            ws.connection_attempts()
                .terminal_attempt(8)
                .expect("terminal")
                .save,
            None,
            "fixture: this attempt never asked to save"
        );

        let registry = crate::build_registry().expect("registry");
        let err = registry
            .dispatch(
                &mut ws,
                "connections.attempt.retry_save",
                serde_json::json!({ "attempt": 8 }),
            )
            .expect_err("a retry with no failed save to retry must be refused");
        assert!(
            err.to_string().contains("no shortcut"),
            "the refusal must name the missing save intent: {err}"
        );
    }

    /// NW10 (review 2026-11-19): with no credential, the host is checked
    /// before a password is asked for. A dead address fails as itself; only a
    /// host that answers reaches the sign-in request.
    #[test]
    fn connection_attempt_checks_the_host_before_asking_for_a_password() {
        let server = quickthorn_vfs::sftp_fixture::FixtureServer::start(&[]);
        let host = server.addr().ip().to_string();
        let closed = std::net::TcpListener::bind("127.0.0.1:0")
            .expect("bind")
            .local_addr()
            .expect("addr")
            .port();
        let mut ws = empty_workspace();
        ws.set_credential_store(Arc::new(FakeCredentialStore::new()));

        ws.begin_connection_attempt(sftp_args(31, &host, closed, FIXTURE_USER, ""))
            .expect("admitted");
        ws.begin_connection_attempt(sftp_args(32, &host, server.addr().port(), FIXTURE_USER, ""))
            .expect("admitted");
        ws.settle_pending_attempts(Duration::from_secs(10));

        let dead = ws
            .connection_attempts()
            .terminal_attempt(31)
            .expect("terminal");
        assert!(
            matches!(
                dead.connection,
                Err(ConnectionAttemptFailure::ProviderTyped(_))
            ),
            "a host that does not answer is a connection failure, not a sign-in request: {:?}",
            dead.connection
        );
        let live = ws
            .connection_attempts()
            .terminal_attempt(32)
            .expect("terminal");
        assert!(
            matches!(
                live.connection,
                Err(ConnectionAttemptFailure::CredentialsRequired { .. })
            ),
            "a host that answers asks for the password: {:?}",
            live.connection
        );
    }

    fn key_args(
        attempt: u64,
        server: &quickthorn_vfs::sftp_fixture::FixtureServer,
        key_file: &std::path::Path,
        passphrase: Option<&str>,
    ) -> ConnectionAttemptBeginArgs {
        let mut args = sftp_args(
            attempt,
            &server.addr().ip().to_string(),
            server.addr().port(),
            FIXTURE_USER,
            passphrase.unwrap_or(""),
        );
        args.auth = quickthorn_api::SftpAuthMethod::Key;
        args.key_file = Some(key_file.to_string_lossy().into_owned());
        args
    }

    /// `sftp-key-agent-sign-in`: a key file signs in with no password and
    /// leaves nothing to store.
    #[test]
    fn connection_attempt_signs_in_with_a_key_file() {
        let server = quickthorn_vfs::sftp_fixture::FixtureServer::start(&[]);
        let mut ws = empty_workspace();
        let credentials = Arc::new(FakeCredentialStore::new());
        ws.set_credential_store(Arc::clone(&credentials) as Arc<dyn CredentialStore>);

        ws.begin_connection_attempt(key_args(41, &server, &server.client_key_path(), None))
            .expect("admitted");
        ws.settle_pending_attempts(Duration::from_secs(10));

        let terminal = ws
            .connection_attempts()
            .terminal_attempt(41)
            .expect("terminal");
        assert!(terminal.connection.is_ok(), "{:?}", terminal.connection);
        assert!(ws.connection_attempts.held_secret(41).is_none());
        let password_account = sftp_account(
            FIXTURE_USER,
            &server.addr().ip().to_string(),
            server.addr().port(),
        );
        assert!(!credentials
            .has(SFTP_SERVICE, &password_account)
            .expect("credential state"));

        // A key begin without its file is refused before any work.
        let mut missing = key_args(42, &server, &server.client_key_path(), None);
        missing.key_file = None;
        assert!(ws.begin_connection_attempt(missing).is_err());
    }

    /// An encrypted key asks for its passphrase only after the host answered,
    /// stores it under the key (never the host) on consent, and then signs in
    /// from the store.
    #[test]
    fn connection_attempt_resolves_a_key_passphrase_like_a_password() {
        let server = quickthorn_vfs::sftp_fixture::FixtureServer::start(&[]);
        let key = server.encrypted_client_key_path();
        let key_account = sftp_key_account(&key);
        let closed = std::net::TcpListener::bind("127.0.0.1:0")
            .expect("bind")
            .local_addr()
            .expect("addr")
            .port();
        let mut ws = empty_workspace();
        let credentials = Arc::new(FakeCredentialStore::new());
        ws.set_credential_store(Arc::clone(&credentials) as Arc<dyn CredentialStore>);

        let mut dead = key_args(51, &server, &key, None);
        dead.port = Some(closed);
        ws.begin_connection_attempt(dead).expect("admitted");
        ws.begin_connection_attempt(key_args(52, &server, &key, None))
            .expect("admitted");
        ws.settle_pending_attempts(Duration::from_secs(10));
        let terminal = |ws: &Workspace, attempt| {
            ws.connection_attempts()
                .terminal_attempt(attempt)
                .expect("terminal")
                .connection
        };
        assert!(
            matches!(
                terminal(&ws, 51),
                Err(ConnectionAttemptFailure::ProviderTyped(_))
            ),
            "a dead host fails as itself before any passphrase prompt"
        );
        assert!(
            matches!(
                terminal(&ws, 52),
                Err(ConnectionAttemptFailure::CredentialsRequired { ref account })
                    if *account == key_account
            ),
            "a host that answers asks for the key's passphrase"
        );

        let mut wrong = key_args(53, &server, &key, Some("not it"));
        wrong.store_secret = true;
        ws.begin_connection_attempt(wrong).expect("admitted");
        ws.settle_pending_attempts(Duration::from_secs(10));
        assert!(matches!(
            terminal(&ws, 53),
            Err(ConnectionAttemptFailure::ProviderTyped(
                quickthorn_vfs::VfsError::AuthenticationFailed { .. }
            ))
        ));
        assert!(
            !credentials
                .has(SFTP_SERVICE, &key_account)
                .expect("credential state"),
            "a failed sign-in stores nothing"
        );

        let mut right = key_args(
            54,
            &server,
            &key,
            Some(quickthorn_vfs::sftp_fixture::FIXTURE_KEY_PASSPHRASE),
        );
        right.store_secret = true;
        ws.begin_connection_attempt(right).expect("admitted");
        ws.settle_pending_attempts(Duration::from_secs(10));
        assert!(terminal(&ws, 54).is_ok(), "{:?}", terminal(&ws, 54));
        assert_eq!(
            credentials
                .get(SFTP_SERVICE, &key_account)
                .expect("stored passphrase"),
            quickthorn_vfs::sftp_fixture::FIXTURE_KEY_PASSPHRASE,
            "the passphrase is filed under the key file"
        );

        ws.begin_connection_attempt(key_args(55, &server, &key, None))
            .expect("admitted");
        ws.settle_pending_attempts(Duration::from_secs(10));
        assert!(terminal(&ws, 55).is_ok(), "the stored passphrase signs in");
    }

    /// Agent sign-in carries no secret: the worker hands the connector an
    /// agent request and never touches the credential store.
    #[test]
    fn connection_attempt_signs_in_through_the_agent() {
        let server = quickthorn_vfs::sftp_fixture::FixtureServer::start(&[]);
        let agent = server.start_agent();
        let socket = agent.socket().to_path_buf();
        let mut ws = empty_workspace();
        let credentials = Arc::new(FakeCredentialStore::new());
        ws.set_credential_store(Arc::clone(&credentials) as Arc<dyn CredentialStore>);
        // Core leaves the agent endpoint to the environment; the test names
        // the fixture agent instead of touching process environment.
        ws.set_sftp_connector(Arc::new(StubSftpConnector::new(move |mut options| {
            assert_eq!(
                options.auth,
                quickthorn_vfs::SftpAuth::Agent { socket: None }
            );
            options.auth = quickthorn_vfs::SftpAuth::Agent {
                socket: Some(socket.clone()),
            };
            StubSftpConnector::connect(options)
        })));

        let mut args = sftp_args(
            61,
            &server.addr().ip().to_string(),
            server.addr().port(),
            FIXTURE_USER,
            "",
        );
        args.auth = quickthorn_api::SftpAuthMethod::Agent;
        ws.begin_connection_attempt(args).expect("admitted");
        ws.settle_pending_attempts(Duration::from_secs(10));

        let terminal = ws
            .connection_attempts()
            .terminal_attempt(61)
            .expect("terminal");
        assert!(terminal.connection.is_ok(), "{:?}", terminal.connection);
        assert!(ws.connection_attempts.held_secret(61).is_none());
        let password_account = sftp_account(
            FIXTURE_USER,
            &server.addr().ip().to_string(),
            server.addr().port(),
        );
        assert!(!credentials
            .has(SFTP_SERVICE, &password_account)
            .expect("credential state"));
    }

    /// Begins that sign in differently never share one worker.
    #[test]
    fn connection_attempt_auth_method_is_part_of_the_coalescing_key() {
        let password = sftp_args(0, "coalesce.example", 22, "alice", "");
        let mut agent = password.clone();
        agent.auth = quickthorn_api::SftpAuthMethod::Agent;
        let mut key = password.clone();
        key.auth = quickthorn_api::SftpAuthMethod::Key;
        key.key_file = Some("/keys/a".to_owned());
        let mut other_key = key.clone();
        other_key.key_file = Some("/keys/b".to_owned());
        let tags: std::collections::HashSet<String> = [&password, &agent, &key, &other_key]
            .into_iter()
            .map(|args| AttemptAuthContext::from_args(args).tag())
            .collect();
        assert_eq!(tags.len(), 4);
    }

    /// Retry keychain does not reconnect: it writes the credential the live
    /// session already authenticated with, and only after explicit consent.
    #[test]
    fn connection_attempt_retry_keychain_does_not_reconnect() {
        let server = quickthorn_vfs::sftp_fixture::FixtureServer::start(&[(
            "keychain.txt",
            quickthorn_vfs::sftp_fixture::FixtureNode::File(b"ok"),
        )]);
        let host = server.addr().ip().to_string();
        let port = server.addr().port();
        let mut ws = empty_workspace();
        let credentials = Arc::new(FakeCredentialStore::new());
        let account = sftp_account(FIXTURE_USER, &host, port);
        credentials
            .set(SFTP_SERVICE, &account, FIXTURE_PASS)
            .expect("seed keychain");
        ws.set_credential_store(Arc::clone(&credentials) as Arc<dyn CredentialStore>);

        let mut args = sftp_args(9, &host, port, FIXTURE_USER, "");
        args.pane = Some(PaneSide::Left);
        ws.begin_connection_attempt(args).expect("session connect");
        ws.settle_pending_attempts(Duration::from_secs(10));
        let connected = ws
            .connection_attempts()
            .terminal_attempt(9)
            .expect("terminal");
        assert!(
            connected.connection.is_ok(),
            "the keychain credential must connect: {:?}",
            connected.connection
        );
        let location_id = connected.connection.clone().expect("connected id");
        assert_eq!(
            connected.keychain, None,
            "without consent no keychain half is requested"
        );
        let pane_before = ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .path()
            .clone();

        let registry = crate::build_registry().expect("registry");
        registry
            .dispatch(
                &mut ws,
                "connections.attempt.retry_keychain",
                serde_json::json!({ "attempt": 9, "store_secret": true }),
            )
            .expect("an explicit consent retry must store the live credential");
        assert_eq!(
            ws.connection_attempts()
                .terminal_attempt(9)
                .expect("terminal")
                .keychain,
            Some(Ok(())),
            "the retried keychain write is reported separately"
        );
        assert_eq!(
            credentials.get(SFTP_SERVICE, &account).expect("stored"),
            FIXTURE_PASS,
            "the live session password is what is stored"
        );
        assert_eq!(
            ws.connection_attempts()
                .terminal_attempt(9)
                .expect("terminal")
                .connection,
            Ok(location_id),
            "retrying the keychain write must not replace the connection"
        );
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &pane_before,
            "a keychain retry navigates nothing"
        );
    }

    /// `save_only` stages the record with zero network activity and no pane
    /// change — the editor's "Save only" confirmation.
    #[test]
    fn connection_attempt_save_only_does_no_network_work() {
        let matching = "/mnt/save-only.example/Public";
        let (mut ws, opener, _creds) = attempt_workspace(&[(matching, "save-only.example")]);
        let dir = tempfile::tempdir().expect("tempdir");
        ws.set_connection_store(ConnectionStore::at(dir.path().join("connections.toml")));
        let pane_before = ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file fixture")
            .path()
            .clone();

        let mut args = smb_args(10, "save-only.example", "Public");
        args.action = Some("save_only".to_owned());
        args.save = Some(ConnectionAttemptSaveIntent {
            nickname: "draft".to_owned(),
            kind: Some("smb".to_owned()),
            host: "save-only.example".to_owned(),
            share: Some("Public".to_owned()),
            port: None,
            username: None,
            remote_root: None,
            auto_reconnect: true,
        });
        ws.begin_connection_attempt(args)
            .expect("save only must be accepted without a worker");
        ws.settle_pending_attempts(Duration::from_secs(5));

        assert_eq!(
            opener.invokes(),
            0,
            "save only must not reach the platform opener"
        );
        assert_eq!(
            ws.connection_attempts().retained_count(),
            1,
            "save only is still one observable attempt"
        );
        let terminal = ws
            .connection_attempts()
            .terminal_attempt(10)
            .expect("terminal");
        assert_eq!(
            terminal.save,
            Some(Ok("saved".to_owned())),
            "save only persists the record"
        );
        assert!(
            terminal.connection.is_err(),
            "save only connects nothing: {:?}",
            terminal.connection
        );
        assert_eq!(
            terminal.open,
            ConnectionAttemptOpen::NotConnected,
            "save only opens nothing"
        );
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &pane_before,
            "save only must not move the pane"
        );
        assert_eq!(
            ws.list_saved_connections()
                .expect("list")
                .iter()
                .filter(|saved| saved.nickname == "draft" && saved.auto_reconnect)
                .count(),
            1,
            "the saved record carries the editor's fields"
        );
    }

    /// A denied starting folder is a folder failure, not an offline endpoint:
    /// the connection stays usable, nothing navigates, and retry listing does
    /// not reauthenticate.
    #[test]
    fn connection_attempt_denied_folder_is_not_an_offline_failure() {
        // `denied` exists but is a regular file, so the sign-in succeeds and
        // the starting folder cannot be listed: the "auth ok, folder denied"
        // shape the spec separates from an offline endpoint.
        let server = quickthorn_vfs::sftp_fixture::FixtureServer::start(&[
            (
                "quiet.txt",
                quickthorn_vfs::sftp_fixture::FixtureNode::File(b"ok"),
            ),
            (
                "denied",
                quickthorn_vfs::sftp_fixture::FixtureNode::File(b"not a folder"),
            ),
        ]);
        let host = server.addr().ip().to_string();
        let port = server.addr().port();
        let mut ws = empty_workspace();
        let credentials = Arc::new(FakeCredentialStore::new());
        ws.set_credential_store(Arc::clone(&credentials) as Arc<dyn CredentialStore>);

        let mut args = sftp_args(13, &host, port, FIXTURE_USER, FIXTURE_PASS);
        args.remote_root = Some("/denied".to_owned());
        args.pane = Some(PaneSide::Left);
        ws.begin_connection_attempt(args)
            .expect("a denied folder is not a refused sign-in");
        // The folder half is probed by the worker and carried in the
        // completion (C2); settling applies it.
        ws.settle_pending_attempts(Duration::from_secs(10));
        let terminal = ws
            .connection_attempts()
            .terminal_attempt(13)
            .expect("terminal");
        assert!(
            terminal.connection.is_ok(),
            "authentication succeeded, so the connection half is a success: {:?}",
            terminal.connection
        );
        let folder = terminal
            .folder
            .as_ref()
            .expect("a captured pane asks for a folder");
        assert_eq!(
            folder.root, "/denied",
            "the folder outcome names the target folder"
        );
        let reason = folder
            .access
            .as_ref()
            .err()
            .unwrap_or_else(|| panic!("a denied folder must be reported, got {folder:?}"));
        assert!(
            !reason.to_ascii_lowercase().contains("offline"),
            "a denied folder must never be classified offline: {reason}"
        );
        assert!(
            !reason.to_ascii_lowercase().contains("auth"),
            "a folder denial is not a sign-in failure: {reason}"
        );
        assert_eq!(
            terminal.open,
            ConnectionAttemptOpen::Navigated,
            "the mount itself is usable, so the captured pane still lands on it"
        );
        let remote_root = ws
            .list_locations(false)
            .into_iter()
            .find(|location| location.kind == LocationKind::Remote)
            .and_then(|location| VPath::from_os_path(&location.root).ok())
            .expect("the connected remote root maps into the VFS");
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &remote_root,
            "the pane is on the connected mount, not abandoned as offline"
        );
        assert!(
            ws.list_locations(false)
                .iter()
                .any(|location| location.kind == LocationKind::Remote),
            "the server stays a usable connected Location"
        );

        // The folder really is denied: enumerating it fails, which is what
        // makes the connection half succeeding and the folder half failing
        // two different outcomes rather than one offline verdict.
        assert!(
            ws.vfs_provider()
                .list(&remote_root, Default::default())
                .is_err(),
            "fixture: the target folder must really refuse enumeration"
        );

        // Retry listing re-reads the folder the live session already opened:
        // it is still denied, and nothing reconnects.
        let registry = crate::build_registry().expect("registry");
        registry
            .dispatch(
                &mut ws,
                "connections.attempt.retry_listing",
                serde_json::json!({ "attempt": 13 }),
            )
            .expect("retry listing admits work; its settled folder must still report denial");
        ws.settle_pending_attempts(Duration::from_secs(10));
        let retried_reason = ws
            .connection_attempts()
            .terminal_attempt(13)
            .expect("terminal")
            .folder
            .as_ref()
            .expect("folder")
            .access
            .clone()
            .expect_err("retry listing reports the same typed folder denial");
        assert!(
            !retried_reason.to_ascii_lowercase().contains("offline"),
            "the retried folder denial is still not an offline verdict: {retried_reason}"
        );
        let retried = ws
            .connection_attempts()
            .terminal_attempt(13)
            .expect("terminal");
        assert!(
            retried.connection.is_ok(),
            "retry listing must not reauthenticate: {:?}",
            retried.connection
        );
        assert_eq!(
            retried.folder.as_ref().expect("folder").root,
            "/denied",
            "a retried listing still addresses the folder it tried"
        );
        assert_eq!(
            ws.column(PaneSide::Left)
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &remote_root,
            "retry listing never substitutes another route"
        );
    }

    /// Retry open addresses the failed open only: a location the attempt
    /// already connected opens without a second connect.
    #[test]
    fn connection_attempt_retry_open_does_not_remount() {
        let matching = "/mnt/retry-open.example/Public";
        let (mut ws, opener, _creds) = attempt_workspace(&[(matching, "retry-open.example")]);
        let args = smb_args(14, "retry-open.example", "Public");
        ws.begin_connection_attempt(args).expect("begin");
        ws.settle_pending_attempts(Duration::from_secs(5));
        // Baseline after the connect: a retry that remounted would show here.
        let opener_invokes = opener.invokes();
        let terminal = ws
            .connection_attempts()
            .terminal_attempt(14)
            .expect("terminal");
        assert!(terminal.connection.is_ok(), "{:?}", terminal.connection);
        assert_eq!(
            terminal.open,
            ConnectionAttemptOpen::NotRequested,
            "fixture: this attempt captured no pane, so its own open did nothing"
        );
        let id = terminal.connection.clone().expect("connected id");
        let before = ws
            .column(ws.active_side())
            .active()
            .file()
            .expect("file fixture")
            .path()
            .clone();

        let registry = crate::build_registry().expect("registry");
        registry
            .dispatch(
                &mut ws,
                "connections.attempt.retry_open",
                serde_json::json!({ "attempt": 14 }),
            )
            .expect("retry open must open the location the attempt already connected");
        let target = VPath::from_os_path(Path::new(matching)).expect("path");
        assert_ne!(before, target, "fixture: the pane was not there already");
        let retried = ws
            .connection_attempts()
            .terminal_attempt(14)
            .expect("terminal");
        assert_eq!(
            retried.connection,
            Ok(id),
            "retry open must not remount or invent a new location"
        );
        assert_eq!(
            retried.open,
            ConnectionAttemptOpen::Navigated,
            "the retried open is the half that changes"
        );
        assert_eq!(
            ws.column(ws.active_side())
                .active()
                .file()
                .expect("file fixture")
                .path(),
            &target,
            "retry open lands the pane on the connected location"
        );
        assert_eq!(
            opener.invokes(),
            opener_invokes,
            "retry open must not run a second OS mount"
        );
    }

    /// `connections.attempt.begin` returns at admission for **every** kind:
    /// an SFTP begin whose provider connect is still in progress must not
    /// block the caller (or the shell's one workspace lock) while it waits.
    #[test]
    fn connection_attempt_begin_returns_before_the_sftp_connect_finishes() {
        let gate = Arc::new(Mutex::new(std::sync::mpsc::channel::<()>().1));
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
        *lock_or_recover(&gate) = gate_rx;
        let mut ws = empty_workspace();
        ws.set_sftp_connector(Arc::new(StubSftpConnector::new(move |_options| {
            let _ = entered_tx.send(());
            // Park the provider connect until the test releases it, so the
            // begin below can only return before the connect finished.
            // A deadlock escape, not a correctness bound: the test always
            // releases this gate.
            let _ = lock_or_recover(&gate).recv_timeout(Duration::from_secs(5));
            Err(quickthorn_vfs::VfsError::Other {
                message: "released".to_owned(),
            })
        })));

        let (emptied_tx, emptied_rx) = std::sync::mpsc::channel::<Workspace>();
        let (return_tx, return_rx) = std::sync::mpsc::channel::<Workspace>();
        let begin = std::thread::spawn(move || {
            ws.begin_connection_attempt(sftp_args(61, "held-sftp.example", 22, "alice", "pw"))
                .expect("begin must be admitted");
            // Hand the workspace back while the connect is still parked.
            let _ = emptied_tx.send(ws);
            let mut ws = return_rx.recv().expect("the workspace comes back");
            ws.settle_pending_attempts(Duration::from_secs(10));
            ws
        });
        entered_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the provider connect really started");

        // Begin already returned, and the attempt is observable while its
        // provider connect is still in progress: the command never waits on
        // the worker.
        let ws = emptied_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("begin returns at admission, not after the connect");
        assert!(
            ws.connection_attempts().pending_attempt(61).is_some(),
            "the attempt is pending and observable while the connect is still running"
        );
        assert!(
            ws.connection_attempts().terminal_attempt(61).is_none(),
            "nothing has settled while the provider connect is parked"
        );

        let _ = gate_tx.send(());
        let _ = return_tx.send(ws);
        let ws = begin.join().expect("the begin thread joins");
        let terminal = ws
            .connection_attempts()
            .terminal_attempt(61)
            .expect("the host settles the attempt afterwards");
        assert!(
            terminal.connection.is_err(),
            "the released provider connect reports its own typed failure: {:?}",
            terminal.connection
        );
    }

    // --- review fixes: off-lock probe, id namespace, retention, redaction ---

    /// A connect that named no pane must not perform a folder metadata probe
    /// at all, and the completion path must never probe: the folder half is
    /// the worker's own pre-computed result.
    #[test]
    fn connection_attempt_folder_probe_runs_on_the_worker_and_only_when_asked() {
        let server = quickthorn_vfs::sftp_fixture::FixtureServer::start(&[(
            "probe.txt",
            quickthorn_vfs::sftp_fixture::FixtureNode::File(b"ok"),
        )]);
        let host = server.addr().ip().to_string();
        let port = server.addr().port();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut ws = counting_provider_workspace(&calls);

        // No pane: no folder was requested, so no provider metadata runs.
        ws.begin_connection_attempt(sftp_args(51, &host, port, FIXTURE_USER, FIXTURE_PASS))
            .expect("begin without a pane");
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "begin must not run provider I/O itself"
        );
        ws.settle_pending_attempts(Duration::from_secs(10));
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "a connect with no pane must perform no folder metadata probe"
        );
        let no_pane = ws
            .connection_attempts()
            .terminal_attempt(51)
            .expect("the connect reaches a terminal outcome");
        assert!(
            no_pane.connection.is_ok(),
            "the session still connects: {:?}",
            no_pane.connection
        );
        assert_eq!(
            no_pane.folder, None,
            "no pane asked for a folder, so there is no folder half"
        );

        // With a pane: exactly one probe, run by the worker.
        let mut args = sftp_args(52, &host, port, FIXTURE_USER, FIXTURE_PASS);
        args.pane = Some(PaneSide::Left);
        ws.begin_connection_attempt(args)
            .expect("begin with a pane");
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "the probe must not run while begin still holds the workspace lock"
        );
        ws.settle_pending_attempts(Duration::from_secs(10));
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "exactly one folder probe runs, from the worker"
        );
        let asked = ws
            .connection_attempts()
            .terminal_attempt(52)
            .expect("terminal");
        let folder = asked
            .folder
            .as_ref()
            .expect("a captured pane asks for a folder");
        assert_eq!(folder.root, "/", "the folder half names the asked root");
        assert!(
            folder.access.is_ok(),
            "the pre-computed folder result is applied: {:?}",
            folder.access
        );

        // The completion pass itself never probes: applying an already
        // finished attempt performs no further provider metadata work.
        let after_completion = calls.load(std::sync::atomic::Ordering::SeqCst);
        ws.take_attempt_completions();
        ws.settle_pending_attempts(Duration::from_millis(10));
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            after_completion,
            "applying completions under the lock performs no provider I/O"
        );
    }

    /// A caller-named wire id can never alias, replace or address a
    /// core-minted routed attempt: the two live in separate namespaces.
    #[test]
    fn connection_attempt_wire_id_cannot_alias_a_routed_attempt() {
        let matching = "/mnt/namespace.example/Public";
        let (mut ws, _opener, _creds) = attempt_workspace(&[(matching, "namespace.example")]);
        // A routed connect mints its id from the reserved namespace, and
        // settles inline against the mount that is already listed.
        let routed = ws.next_routed_attempt();
        assert!(
            routed >= ROUTED_ATTEMPT_BASE,
            "routed ids are minted from the reserved namespace: {routed}"
        );
        let args = smb_args(routed, "namespace.example", "Public");
        ws.begin_routed_attempt(args, true, false)
            .expect("a routed attempt admits its own minted id");
        let routed_record = ws
            .connection_attempts()
            .terminal_attempt(routed)
            .expect("the routed attempt retains its terminal outcome");

        // A wire begin naming the same id is refused before any admission: it
        // can neither overwrite nor address the routed attempt.
        let wire = smb_args(routed, "namespace.example", "Public");
        let err = ws
            .begin_connection_attempt(wire)
            .expect_err("a wire id inside the routed namespace must be refused");
        assert!(
            err.to_string().contains(&routed.to_string()),
            "the refusal names the reserved id: {err}"
        );
        assert_eq!(
            ws.connection_attempts().terminal_attempt(routed),
            Some(routed_record.clone()),
            "the routed terminal outcome is untouched by the refused wire begin"
        );

        // A wire begin in its own namespace still works and keeps its own id,
        // even for the same endpoint the routed attempt used.
        let wire = smb_args(7, "namespace.example", "Public");
        ws.begin_connection_attempt(wire)
            .expect("a wire id in its own namespace is admitted");
        ws.settle_pending_attempts(Duration::from_secs(10));
        assert_eq!(
            ws.connection_attempts()
                .terminal_attempt(7)
                .expect("wire terminal")
                .attempt,
            7,
            "the wire attempt keeps the caller-named id"
        );
        assert_ne!(
            ws.connection_attempts()
                .terminal_attempt(7)
                .expect("wire terminal")
                .attempt,
            routed,
            "the wire attempt and the routed attempt stay separate records"
        );
    }

    /// `Debug` never renders the session password, so a diagnostic, a log line
    /// or a panic message cannot leak it.
    #[test]
    fn connection_attempt_begin_args_debug_redacts_the_password() {
        let mut args = sftp_args(1, "secret.example", 22, "alice", "super-secret");
        args.password = Some("super-secret".to_owned());
        let rendered = format!("{args:?}");
        assert!(
            rendered.contains("<redacted>"),
            "Debug must mark the password redacted, got {rendered}"
        );
        assert!(
            !rendered.contains("super-secret"),
            "Debug must not leak the session password, got {rendered}"
        );
        args.password = None;
        assert!(
            format!("{args:?}").contains("password: None"),
            "an absent password renders as None"
        );
    }

    /// The retry that exists for a failed first store writes the live session
    /// credential held in memory, never one read back from the store, and the
    /// same retry succeeds once the store recovers.
    #[test]
    fn connection_attempt_retry_keychain_stores_the_live_session_credential() {
        let server = quickthorn_vfs::sftp_fixture::FixtureServer::start(&[(
            "retry-live.txt",
            quickthorn_vfs::sftp_fixture::FixtureNode::File(b"ok"),
        )]);
        let host = server.addr().ip().to_string();
        let port = server.addr().port();
        let failing = Arc::new(FailingCredentialStore::new());
        let mut ws = empty_workspace();
        ws.set_credential_store(Arc::clone(&failing) as Arc<dyn CredentialStore>);

        let mut args = sftp_args(9, &host, port, FIXTURE_USER, FIXTURE_PASS);
        args.store_secret = true;
        ws.begin_connection_attempt(args).expect("session connect");
        ws.settle_pending_attempts(Duration::from_secs(10));
        let account = sftp_account(FIXTURE_USER, &host, port);
        let connected = ws
            .connection_attempts()
            .terminal_attempt(9)
            .expect("terminal");
        assert!(
            connected.connection.is_ok(),
            "the session must connect despite the failed first store: {:?}",
            connected.connection
        );
        assert!(
            !failing.has(SFTP_SERVICE, &account),
            "fixture: the first store failed, so the store holds nothing to read back"
        );

        // Retry while the store still fails: the command must reach the write
        // with the live credential rather than answering "no credential".
        let registry = crate::build_registry().expect("registry");
        registry
            .dispatch(
                &mut ws,
                "connections.attempt.retry_keychain",
                serde_json::json!({ "attempt": 9, "store_secret": true }),
            )
            .expect_err("the injected store failure must surface");
        assert!(
            ws.connection_attempts()
                .terminal_attempt(9)
                .expect("terminal")
                .keychain
                .as_ref()
                .is_some_and(std::result::Result::is_err),
            "the failed retry is reported as the keychain half"
        );

        // The store recovers: the same retry now succeeds with the password
        // the session authenticated with, not one read back from the store.
        failing.recover();
        registry
            .dispatch(
                &mut ws,
                "connections.attempt.retry_keychain",
                serde_json::json!({ "attempt": 9, "store_secret": true }),
            )
            .expect("the recovered store accepts the live credential");
        assert_eq!(
            ws.connection_attempts()
                .terminal_attempt(9)
                .expect("terminal")
                .keychain,
            Some(Ok(())),
            "the retried keychain write is reported separately"
        );
        assert_eq!(
            failing.get(SFTP_SERVICE, &account).expect("stored"),
            FIXTURE_PASS,
            "the retry stores the live session password, not a store round trip"
        );
        assert_eq!(
            failing.writes(),
            vec![
                FIXTURE_PASS.to_owned(),
                FIXTURE_PASS.to_owned(),
                FIXTURE_PASS.to_owned()
            ],
            "both retries and the first store wrote the live credential itself, \
             never a value read back from the store"
        );
    }

    /// R2-I4: a coalesced joiner keeps the credential the shared transport
    /// authenticated with, so its retry after a failed first store writes the
    /// joiner's live session password instead of answering "no live credential
    /// to store".
    #[test]
    fn connection_attempt_retry_keychain_stores_a_coalesced_joiners_credential() {
        let server = quickthorn_vfs::sftp_fixture::FixtureServer::start(&[(
            "r2i4.txt",
            quickthorn_vfs::sftp_fixture::FixtureNode::File(b"ok"),
        )]);
        let host = server.addr().ip().to_string();
        let port = server.addr().port();
        let failing = Arc::new(FailingCredentialStore::new());
        let mut ws = empty_workspace();
        ws.set_credential_store(Arc::clone(&failing) as Arc<dyn CredentialStore>);

        // Gate the shared provider connect, so the second begin provably joins
        // the first instead of starting its own transport.
        let gate = Arc::new(Mutex::new(std::sync::mpsc::channel::<()>().1));
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
        *lock_or_recover(&gate) = gate_rx;
        ws.set_sftp_connector(Arc::new(StubSftpConnector::new(move |options| {
            let _ = entered_tx.send(());
            let _ = lock_or_recover(&gate).recv_timeout(Duration::from_secs(5));
            SftpProvider::connect(options)
                .map(|provider| Box::new(provider) as Box<dyn VfsProvider + Send + Sync>)
        })));

        let mut first = sftp_args(9, &host, port, FIXTURE_USER, FIXTURE_PASS);
        first.store_secret = true;
        ws.begin_connection_attempt(first)
            .expect("the first subscriber begins");
        entered_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the shared provider connect started");

        let mut joiner = sftp_args(10, &host, port, FIXTURE_USER, FIXTURE_PASS);
        joiner.store_secret = true;
        ws.begin_connection_attempt(joiner)
            .expect("the matching begin joins the shared transport");
        assert_eq!(
            ws.connection_attempts()
                .pending_attempt(10)
                .expect("the joiner addresses the shared attempt")
                .subscribers,
            2,
            "fixture: both subscribers share the one transport"
        );

        let _ = gate_tx.send(());
        ws.settle_pending_attempts(Duration::from_secs(10));

        let account = sftp_account(FIXTURE_USER, &host, port);
        assert!(
            ws.connection_attempts()
                .terminal_attempt(9)
                .expect("first terminal")
                .connection
                .is_ok(),
            "the shared connect succeeds"
        );
        assert!(
            ws.connection_attempts()
                .terminal_attempt(10)
                .expect("joiner terminal")
                .connection
                .is_ok(),
            "the joiner reports the shared connection"
        );
        assert!(
            !failing.has(SFTP_SERVICE, &account),
            "fixture: the first store failed, so the store holds nothing to read back"
        );

        failing.recover();
        ws.retry_connection_attempt_keychain(10, true)
            .expect("the coalesced joiner must still hold the live credential its retry stores");
        assert_eq!(
            failing.get(SFTP_SERVICE, &account).expect("stored"),
            FIXTURE_PASS,
            "the joiner's retry stores the live session password"
        );
    }

    #[test]
    fn direct_smb_mount_root_mounts_in_pane_without_drive_letter_or_explorer() {
        struct DirectUncOpener {
            root: PathBuf,
        }
        impl SystemOpener for DirectUncOpener {
            fn open(&self, _path: &Path) -> std::result::Result<(), OpenerError> {
                Ok(())
            }
            fn open_url(&self, _url: &str) -> std::result::Result<(), OpenerError> {
                Ok(())
            }
            fn invoke_wait(
                &self,
                _argv: &[String],
                _budget: Duration,
            ) -> std::result::Result<(), OpenerError> {
                Ok(())
            }
            fn direct_smb_mount_root(&self, _argv: &[String]) -> Option<PathBuf> {
                Some(self.root.clone())
            }
        }

        let share_dir = tempfile::tempdir().expect("fake share dir");
        std::fs::write(share_dir.path().join("movie.mp4"), b"demo").expect("seed file");

        let mut ws = empty_workspace();
        ws.set_system_opener(Arc::new(DirectUncOpener {
            root: share_dir.path().to_path_buf(),
        }));

        ws.open_smb_assist("atheneum.local", "MULTIMEDIA", Some(PaneSide::Left))
            .expect("open_smb_assist must admit direct UNC mount");
        ws.settle_pending_attempts(Duration::from_secs(5));

        let active_path = ws
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("left pane must navigate to mounted SMB share")
            .path()
            .display();
        assert_eq!(active_path, "/remote/smb/atheneum.local/MULTIMEDIA");

        // NetworkShares reports the direct UNC mount as connected.
        let shares = ws.network_shares().expect("network shares");
        let server = shares
            .servers
            .iter()
            .find(|s| s.host == "atheneum.local")
            .expect("server row");
        let multimedia = server
            .shares
            .iter()
            .find(|s| s.share == "MULTIMEDIA")
            .expect("share row");
        assert_eq!(multimedia.mounts.len(), 1);
        assert!(multimedia.mounts[0].disconnect_supported);
    }
}
