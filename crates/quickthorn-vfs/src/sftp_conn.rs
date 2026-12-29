//! Shared SFTP connection handle: connect, session access, reconnect-with-backoff.
//!
//! Owned (via `Arc`) by [`crate::SftpProvider`] and mid-transfer read/write sinks.
//! Disconnect classification (`is_reconnectable`) gates transparent offset resume.

use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use russh::keys::ssh_key::PublicKey;
use russh_sftp::client::SftpSession;
use tokio::sync::{Mutex, MutexGuard, Notify};

use crate::error::{Result, VfsError};

/// Connection parameters for [`SftpConnection::connect`] / [`crate::SftpProvider::connect`].
#[derive(Clone)]
pub struct SftpConnectOptions {
    /// Hostname or IP.
    pub host: String,
    /// TCP port (typically 22).
    pub port: u16,
    /// SSH username.
    pub username: String,
    /// How to sign in: password, key file or the SSH agent.
    pub auth: SftpAuth,
    /// Absolute remote path that maps to VFS `/` (e.g. `"/"` or `"/home/user"`).
    pub remote_root: String,
    /// When true, accept any server host key (fixture / e2e only).
    ///
    /// Default is false: verify against OpenSSH-format `known_hosts`.
    /// Production/release builds reject a set flag ([`resolve_insecure_accept_any_host_key`]).
    pub insecure_accept_any_host_key: bool,
    /// When true, learn an **unknown** host key into `known_hosts` (OpenSSH
    /// accept-new). A **changed** key is still refused as [`VfsError::HostKeyMismatch`].
    pub accept_new_host_key: bool,
    /// OpenSSH-format known_hosts file. `None` → `~/.ssh/known_hosts`.
    pub known_hosts_path: Option<PathBuf>,
}

/// ADR-0037: `insecure_accept_any_host_key` is fixture/e2e-only.
///
/// Release/production builds never honor the bypass. Debug and `cfg(test)`
/// builds may, so the embedded SFTP fixture and existing product-loop tests
/// keep working without a feature flag on every test crate.
#[must_use]
pub fn insecure_accept_any_host_key_permitted() -> bool {
    cfg!(any(test, debug_assertions))
}

/// Production policy for the fixture-only host-key bypass.
///
/// Tests call this to lock the release path without compiling `--release`.
pub fn reject_insecure_accept_any_host_key_in_production(requested: bool) -> Result<bool> {
    if requested {
        Err(VfsError::InvalidInput {
            message:
                "insecure_accept_any_host_key is fixture-only and is not allowed in production"
                    .to_owned(),
        })
    } else {
        Ok(false)
    }
}

/// Resolve the fixture-only host-key bypass.
///
/// Returns `Ok(false)` when the flag was not requested. Returns `Ok(true)`
/// only when requested **and** this build may honor it. Returns
/// [`VfsError::InvalidInput`] when requested in production.
pub fn resolve_insecure_accept_any_host_key(requested: bool) -> Result<bool> {
    if insecure_accept_any_host_key_permitted() {
        Ok(requested)
    } else {
        reject_insecure_accept_any_host_key_in_production(requested)
    }
}

impl std::fmt::Debug for SftpConnectOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SftpConnectOptions")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("auth", &self.auth)
            .field("remote_root", &self.remote_root)
            .field(
                "insecure_accept_any_host_key",
                &self.insecure_accept_any_host_key,
            )
            .field("accept_new_host_key", &self.accept_new_host_key)
            .field("known_hosts_path", &self.known_hosts_path)
            .finish()
    }
}

/// How an SFTP connect signs in. Exactly one method is used; Quickthorn does not
/// fall back from one to another.
#[derive(Clone, PartialEq, Eq)]
pub enum SftpAuth {
    /// Password authentication.
    Password(String),
    /// A private key file (OpenSSH, PEM or PuTTY format).
    KeyFile {
        /// Path of the private key.
        path: PathBuf,
        /// Passphrase of an encrypted key.
        passphrase: Option<String>,
    },
    /// The running SSH agent signs; the private key never reaches Quickthorn.
    Agent {
        /// Agent endpoint (Unix socket, or named pipe on Windows). `None` →
        /// `SSH_AUTH_SOCK`; on Windows without it, the OpenSSH agent pipe,
        /// then Pageant.
        socket: Option<PathBuf>,
    },
}

/// Never prints a password or passphrase.
impl std::fmt::Debug for SftpAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Password(_) => f.write_str("Password(<redacted>)"),
            Self::KeyFile { path, passphrase } => f
                .debug_struct("KeyFile")
                .field("path", path)
                .field("passphrase", &passphrase.as_ref().map(|_| "<redacted>"))
                .finish(),
            Self::Agent { socket } => f.debug_struct("Agent").field("socket", socket).finish(),
        }
    }
}

/// Exponential backoff schedule for [`SftpConnection::reconnect_with_backoff`].
#[derive(Debug, Clone, Copy)]
pub struct SftpReconnectPolicy {
    /// Delay before the second attempt (first attempt is immediate after drop).
    pub initial_delay: Duration,
    /// Cap on delay growth after doubling.
    pub max_delay: Duration,
    /// Maximum connect attempts (including the first immediate try).
    pub max_attempts: u32,
}

impl Default for SftpReconnectPolicy {
    fn default() -> Self {
        Self {
            initial_delay: Duration::from_millis(50),
            max_delay: Duration::from_millis(800),
            max_attempts: 5,
        }
    }
}

/// Live SSH + SFTP session pair. The SSH handle must outlive the SFTP channel.
pub(crate) struct SftpSessionState {
    pub(crate) openssh: bool,
    hardlink: bool,
    /// Kept alive so the SFTP channel's SSH session is not torn down.
    pub(crate) _ssh: russh::client::Handle<HostKeyHandler>,
    pub(crate) sftp: Arc<SftpSession>,
}

/// Identity of one shared reconnect-with-backoff attempt, scoped to the
/// [`SftpConnection`] that minted it.
///
/// A distinct type from `quickthorn_core::workspace::connection_attempts`' caller-
/// named `u64` connect-attempt ids on purpose (KF7, `workspace-network-
/// connections`): that subsystem admits the *initial* connect before a
/// mount exists; this one instruments reconnect on an *already-mounted*
/// [`crate::SftpProvider`]. They are different Rust types minted from
/// different counters in different crates, so a caller cannot compare or
/// alias one against the other even by accident — the collision KF7 found
/// is structurally impossible here rather than merely avoided by
/// convention.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RetryAttemptId(u64);

impl RetryAttemptId {
    /// The raw counter value, for display/logging only — never compare this
    /// against another provider's attempt ids (see the type's own doc).
    pub fn get(self) -> u64 {
        self.0
    }

    /// Rebuild an id from the raw value carried across the
    /// [`crate::provider::VfsProvider::stop_recovery_attempt`] boundary,
    /// which is provider-agnostic and so cannot name this type. `pub(crate)`
    /// — only [`crate::SftpProvider`] reconstructs one, from a value that
    /// itself only ever came from [`RetryObservation::attempt_id`].
    pub(crate) fn from_raw(id: u64) -> Self {
        Self(id)
    }
}

/// Process-wide monotonic counter minting every [`RetryAttemptId`] value
/// (F1 fix, group-4 review): a *per-connection* counter let two
/// [`SftpConnection`]s retrying at the same time both mint "attempt 1", so
/// `Engine::jobs_waiting_on(attempt_id)` — which filters on the bare id
/// across every provider — could disclose one mount's jobs on a Stop
/// addressed at a different mount, and a stale id from an old connection
/// could address a brand-new connection's first attempt. Minting from one
/// process-wide counter instead makes every id unique regardless of which
/// connection (or how many, concurrently) ever mints one, so the existing
/// bare-id filters are simply correct.
static NEXT_GLOBAL_ATTEMPT_ID: AtomicU64 = AtomicU64::new(0);

/// Mint the next globally-unique attempt id. Never 0 (matches the previous
/// per-connection scheme's first value), monotonic, never reused.
fn mint_global_attempt_id() -> u64 {
    NEXT_GLOBAL_ATTEMPT_ID.fetch_add(1, Ordering::SeqCst) + 1
}

/// [`RetryState::settle_gate`]'s three states (F2 fix, group-4 review): a
/// small state machine making "Stop" and "the owner settling on its own"
/// mutually exclusive in one place, closing the race the plain
/// `stop_requested` boolean left open (see that field's own doc comment for
/// the exact gap). Represented as `u8` for a lock-free `compare_exchange`.
const SETTLE_LIVE: u8 = 0;
const SETTLE_STOPPING: u8 = 1;
const SETTLE_SETTLING: u8 = 2;

/// Where a live retry attempt is right now — a typed enum, never text parsed
/// from a log line, so a caller can render "reconnecting" vs "waiting to
/// retry" without interpreting a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryStage {
    /// A connect attempt is in flight right now.
    Connecting,
    /// Between attempts, sleeping out the backoff delay.
    Backoff,
}

/// A bounded, read-only snapshot of the connection's current retry.
///
/// Reading this can never start, extend or cancel anything (`frontend-api`
/// spec: "a bounded snapshot provides its current generation and outcome
/// without launching another retry") — see [`SftpConnection::observe_retry`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryObservation {
    pub attempt_id: RetryAttemptId,
    /// Mints alongside `attempt_id` today (both come from the same
    /// per-connection counter) — kept as its own field because the
    /// `remote-connect` spec names generation and attempt id as separate
    /// facts, and a caller that compares generations to detect a stale
    /// snapshot should not depend on them being numerically fused forever.
    pub generation: u64,
    pub stage: RetryStage,
    /// `None` while [`RetryStage::Connecting`] (nothing scheduled — a
    /// connect is already in flight); `Some` while [`RetryStage::Backoff`].
    pub next_retry_in: Option<Duration>,
}

/// How one retry attempt settled, for every waiter that was joined to it.
///
/// Every waiter gets exactly one of these — never a bare `Result` a stale
/// generation could stitch onto a newer state (`remote-connect` spec: "a
/// stale generation cannot publish success or navigation").
#[derive(Debug, Clone)]
pub(crate) enum RetryOutcome {
    Reconnected,
    Exhausted(VfsError),
    Stopped,
}

/// Map an already-settled [`RetryOutcome`] to the `Already*` shape
/// [`SftpConnection::stop_retry`] reports when it did not itself win the
/// settle race — never a bare success.
fn map_already_settled(outcome: RetryOutcome) -> StopRetryOutcome {
    match outcome {
        RetryOutcome::Reconnected => StopRetryOutcome::AlreadyReconnected,
        RetryOutcome::Exhausted(_) => StopRetryOutcome::AlreadyExhausted,
        RetryOutcome::Stopped => StopRetryOutcome::AlreadyStopped,
    }
}

fn outcome_to_result(outcome: RetryOutcome) -> Result<()> {
    match outcome {
        RetryOutcome::Reconnected => Ok(()),
        RetryOutcome::Exhausted(err) => Err(err),
        RetryOutcome::Stopped => Err(VfsError::Io {
            message: "SFTP retry attempt was stopped".to_owned(),
        }),
    }
}

/// [`SftpConnection::stop_retry`]'s real result — the attempt's actual
/// settled outcome, never a bare `bool`.
///
/// Closes a filed finding: the owner branch of
/// [`SftpConnection::reconnect_with_backoff_async`] sends the settled
/// outcome on [`RetryState::outcome`] and only clears the shared `retry`
/// slot afterward (see that method's own doc comment on why the ordering is
/// deliberate — a caller subscribing for the first time in that exact
/// window must still observe the value). A `stop_retry` landing in that
/// window used to read only "is `attempt_id` still the live slot's id",
/// find yes, and report `true` — even though the attempt had already
/// reconnected. A control that says "stopped" for a connection that
/// actually reconnected is exactly the dishonesty this change exists to
/// remove, so `stop_retry` now reads the same settled value before deciding
/// what it did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopRetryOutcome {
    /// The attempt was genuinely live and is now stopped: no subsequent
    /// scheduled retry starts for it, and every waiter joined to it
    /// (including this call's own, if it is one) settles
    /// [`RetryOutcome::Stopped`].
    Stopped,
    /// `attempt_id` named the live attempt, but it had already reconnected
    /// before this call reached it — nothing was stopped.
    AlreadyReconnected,
    /// `attempt_id` named the live attempt, but it had already exhausted its
    /// backoff schedule before this call reached it.
    AlreadyExhausted,
    /// `attempt_id` named the live attempt, but an earlier `stop_retry` call
    /// already stopped it.
    AlreadyStopped,
    /// `attempt_id` names no attempt this connection recognizes right now:
    /// never minted, already settled and cleared, or a different (older or
    /// newer) attempt than the one currently live. Cannot reach back and
    /// stop a newer attempt.
    UnknownOrStale,
}

/// One shared, in-flight (or just-settled) retry — the single owner of
/// retry scheduling a connection ever has at once (`remote-connect` spec:
/// "the existing handle SHALL remain the sole owner of retry scheduling").
///
/// A second caller that finds this already set joins it (subscribes to
/// `outcome`) instead of starting its own backoff loop and tearing down the
/// session state a second time — the "two competing retries" reading task
/// 3.3's brief flagged as `assumed — verify`.
struct RetryState {
    attempt_id: RetryAttemptId,
    generation: u64,
    stage: StdMutex<RetryStage>,
    next_retry_at: StdMutex<Option<Instant>>,
    /// Set by [`SftpConnection::stop_retry`]; checked between attempts and
    /// right after a connect resolves, so a connect that completes after
    /// Stop is discarded rather than published (task 3.4: "a connect that
    /// completes after Stop must not revive anything").
    stop_requested: AtomicBool,
    /// Wakes a waiting backoff sleep immediately on Stop, instead of leaving
    /// it to finish its delay before noticing.
    stop_notify: Notify,
    outcome: tokio::sync::watch::Sender<Option<RetryOutcome>>,
    /// F2 fix (group-4 review): the exclusive settle gate. `stop_requested`
    /// alone left a real gap open — in `run_retry_loop`'s `Ok(new_state)`
    /// arm, the owner used to check `stop_requested` (false), install the
    /// session and return `Reconnected`, and only *afterwards* did
    /// `reconnect_with_backoff_async` call `send_replace`. A `stop_retry`
    /// landing in that gap read `outcome == None`, set `stop_requested` and
    /// reported `Stopped` — while the owner went on to publish `Reconnected`
    /// moments later, so the caller was told "stopped" for a connection that
    /// was actually live.
    ///
    /// This gate closes it: both `SftpConnection::stop_retry` and every
    /// owner exit path that is about to declare a final outcome
    /// (`Reconnected`, `Exhausted`, or a late-connect discard) must first
    /// win a `compare_exchange(SETTLE_LIVE, target)` here. Only one of the
    /// two `compare_exchange`s in flight at once can ever succeed — the
    /// loser discards whatever it was about to do and reports/returns the
    /// winner's real outcome instead, so "stop" and "settle" can never both
    /// believe they won.
    settle_gate: AtomicU8,
}

impl RetryState {
    /// Attempt to become the exclusive owner of this attempt's final
    /// outcome as the connect-succeeded (or exhausted) branch. See
    /// [`Self::settle_gate`]'s own doc comment. Mirrored by
    /// [`SftpConnection::stop_retry`]'s own `compare_exchange` into
    /// [`SETTLE_STOPPING`] — whichever call's CAS lands first wins.
    fn claim_settle(&self) -> bool {
        self.settle_gate
            .compare_exchange(
                SETTLE_LIVE,
                SETTLE_SETTLING,
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .is_ok()
    }
}

/// Fail-closed safety net for the owner branch of
/// [`SftpConnection::reconnect_with_backoff_async`] (group-3 review fix 4).
///
/// If `run_retry_loop` itself unwinds, the owner's normal settle (send the
/// outcome, then clear the shared slot) never runs — `self.retry` would
/// keep the `Arc<RetryState>`, and with it the `watch::Sender` inside it,
/// alive forever with nothing left to ever send. Every later caller
/// joining that attempt would then block in `rx.changed()` with no
/// timeout, forever. Armed for the lifetime of the owner's attempt, this
/// guard settles it on drop instead — unless [`Self::disarm`] already ran,
/// which is the ordinary, non-unwinding path.
struct RetrySettleGuard<'a> {
    conn: &'a SftpConnection,
    state: Arc<RetryState>,
    armed: bool,
}

impl<'a> RetrySettleGuard<'a> {
    fn new(conn: &'a SftpConnection, state: Arc<RetryState>) -> Self {
        Self {
            conn,
            state,
            armed: true,
        }
    }

    /// Disarm after the normal settle (send-then-clear) already ran.
    fn disarm(mut self) {
        self.armed = false;
    }
}

impl Drop for RetrySettleGuard<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        // Same fact an ordinary Exhausted/Stopped settle would record: this
        // provider's session is genuinely gone, not merely mid-retry.
        self.conn.lost_provider.store(true, Ordering::SeqCst);
        // F2 follow-up (group-4 review, round 2): the outcome this drop
        // publishes must agree with whatever a concurrent `stop_retry`
        // already told its own caller. Claim the settle gate here too — the
        // same `compare_exchange(SETTLE_LIVE, ...)` every other exit path
        // uses. Winning it means the gate was still `SETTLE_LIVE` (nobody
        // else is settling this attempt): a genuine unclaimed crash,
        // published as `Exhausted` exactly as before. Losing it because
        // `stop_retry` already claimed `SETTLE_STOPPING` means that call
        // already returned `Stopped` to its caller — publish `Stopped` here
        // too, so a shared waiter reading this channel never disagrees with
        // what Stop already reported (the bug this closes: the old
        // unconditional `Exhausted` here could contradict a `Stopped` a
        // `stop_retry` caller had already been given). The remaining case —
        // the owner's OWN normal exit already won `SETTLE_SETTLING` an
        // instant before this same panic — cannot be told apart from a
        // Stop here; its intended `Reconnected`/`Exhausted` value is gone
        // with the unwind, so it falls back to `Exhausted`, the same
        // best-effort default this guard has always used for a genuine
        // crash (and a window with no I/O or panic-risk operations in it,
        // per the normal exit paths' own code between their `claim_settle`
        // and their `return`).
        let outcome = if self.state.claim_settle() {
            RetryOutcome::Exhausted(VfsError::Io {
                message: "SFTP retry attempt panicked before settling".to_owned(),
            })
        } else if self.state.settle_gate.load(Ordering::SeqCst) == SETTLE_STOPPING {
            RetryOutcome::Stopped
        } else {
            RetryOutcome::Exhausted(VfsError::Io {
                message: "SFTP retry attempt panicked before settling".to_owned(),
            })
        };
        // Send before clearing, and `send_replace` (not `send`) — same
        // reasoning as the ordinary settle path just above: a caller that
        // subscribes for the first time in the window this drop is running
        // must still observe the failure, not a stale `None` a
        // receiver-gated `send` would silently drop.
        self.state.outcome.send_replace(Some(outcome));
        let mut retry = self
            .conn
            .retry
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if retry
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &self.state))
        {
            *retry = None;
        }
    }
}

/// Test-only hook state, carried **per connection** rather than as crate
/// globals (group-3 review follow-up to fixes 3/4): a test used to flip a
/// shared `static` that `connect_sftp` read regardless of which
/// `SftpConnection` was dialing, so one test's delay or simulated panic
/// could fire inside an unrelated, concurrently-running test's real
/// connect — reproduced live as a spurious panic inside
/// `stop_retry_settles_every_shared_waiter_with_typed_stopped_outcome`
/// under a parallel `cargo test` run, with a serializing lock across only
/// the hook-arming tests unable to close it (that test arms no hook at
/// all). Scoping these to the instance a test itself constructs makes the
/// race structurally impossible instead of narrowing its window, and
/// closes Minor 9 (`TEST_CONNECT_DELAY_MS` shared by parallel unit tests)
/// as the same defect class in the same file.
#[cfg(test)]
#[derive(Debug, Default)]
struct TestHooks {
    /// Artificial delay before a reconnect's dial — lets a test hold a
    /// connect "in flight" for a controlled window, to prove a decision
    /// (e.g. Stop) made during that window is honoured rather than raced.
    connect_delay_ms: AtomicU64,
    /// Set once a reconnect has reached the delay above: past the last check
    /// that lets an early Stop skip the dial altogether.
    connect_delay_reached: AtomicBool,
    /// Panics instead of dialing when true. Used to prove the owner branch
    /// of `reconnect_with_backoff_async` settles its waiters even when the
    /// retry loop itself unwinds (group-3 review fix 4) — nothing on the
    /// real path panics today; this is a simulated crash site, not a
    /// reproduction of one.
    panic_on_connect: AtomicBool,
    /// Artificial pause inside the owner branch of
    /// `reconnect_with_backoff_async`, between its two settle-bookkeeping
    /// steps (sending the outcome and clearing the shared retry slot) —
    /// holds that window open long enough for a second caller to race into
    /// it deterministically (group-3 review fix 3).
    settle_pause_ms: AtomicU64,
    /// `true` for exactly the duration of the pause above, so a test can
    /// wait for the window to open instead of guessing a sleep.
    settle_pause_active: AtomicBool,
    /// F2 fix (group-4 review): artificial pause right after a connect
    /// resolves successfully, BEFORE the owner attempts to claim the settle
    /// gate — pins the exact gap the old `stop_requested` boolean check left
    /// open. A `stop_retry` landing during this pause is guaranteed to win
    /// the gate (the owner has not tried yet).
    pre_claim_pause_ms: AtomicU64,
    /// `true` for exactly the duration of the pause above.
    pre_claim_pause_active: AtomicBool,
    /// F2 fix: artificial pause right after the owner WINS the settle gate,
    /// before installing the new session. A `stop_retry` landing during this
    /// pause is guaranteed to lose the gate (the owner already claimed it)
    /// and must block for the owner's real settled outcome instead.
    post_claim_pause_ms: AtomicU64,
    /// `true` for exactly the duration of the pause above.
    post_claim_pause_active: AtomicBool,
}

/// Shared remote-connection handle used by [`crate::SftpProvider`].
pub struct SftpConnection {
    pub(crate) hardlink: AtomicBool,
    opts: SftpConnectOptions,
    policy: SftpReconnectPolicy,
    rt: tokio::runtime::Runtime,
    state: Mutex<Option<SftpSessionState>>,
    /// The one live (or just-settled, until cleared) retry, if any. `Some`
    /// exactly while a retry is in flight; cleared back to `None` the
    /// instant it settles so the next disconnect starts a fresh attempt.
    retry: StdMutex<Option<Arc<RetryState>>>,
    /// How many attempts THIS connection has ever minted (F1 fix, group-4
    /// review) — test-observable evidence that "two overlapping waiters
    /// share one attempt" / "no attempt is minted for an ordinary status
    /// error", now that the actual [`RetryAttemptId`] value comes from the
    /// process-wide [`NEXT_GLOBAL_ATTEMPT_ID`] counter instead of this
    /// field. Never itself the source of an id.
    local_attempts_minted: AtomicU64,
    /// True from the moment a retry attempt settles Exhausted or Stopped
    /// until the next attempt Reconnects — the authoritative "this
    /// provider's session is genuinely gone" fact the remote-recovery
    /// deferral (task 3.4/1.2) reads to drive a live remote tab to
    /// Unavailable with stale context. Never set by an ordinary status
    /// error (those never start a retry at all).
    lost_provider: AtomicBool,
    /// Set when a session had to be replaced although the link was still up:
    /// answers came too slowly. The next session asks for less at a time.
    // ponytail: a server that vanished without closing the link counts as slow
    // too, and the flag lasts until the next connect; measure the rate instead
    // if long-lived sessions turn out slow after network drops.
    slow_link: AtomicBool,
    /// See [`TestHooks`]. Absent (zero-cost) outside a test build.
    #[cfg(test)]
    test_hooks: TestHooks,
}

impl SftpConnection {
    /// Connect, sign in with the method in `opts.auth`, and open the SFTP subsystem.
    ///
    /// Spawns a dedicated tokio runtime for all subsequent sync callers.
    pub fn connect(opts: SftpConnectOptions) -> Result<Self> {
        Self::connect_with_policy(opts, SftpReconnectPolicy::default())
    }

    /// Like [`Self::connect`] with an explicit reconnect backoff policy.
    pub fn connect_with_policy(
        opts: SftpConnectOptions,
        policy: SftpReconnectPolicy,
    ) -> Result<Self> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("quickthorn-sftp")
            .build()
            .map_err(|err| VfsError::Other {
                message: format!("failed to create SFTP runtime: {err}"),
            })?;

        let state = rt.block_on(connect_sftp(opts.clone(), false))?;

        Ok(Self {
            opts,
            policy,
            rt,
            hardlink: AtomicBool::new(state.hardlink),
            state: Mutex::new(Some(state)),
            retry: StdMutex::new(None),
            local_attempts_minted: AtomicU64::new(0),
            lost_provider: AtomicBool::new(false),
            slow_link: AtomicBool::new(false),
            #[cfg(test)]
            test_hooks: TestHooks::default(),
        })
    }

    /// Tokio runtime owned by this connection (drives sync [`crate::VfsProvider`] calls).
    pub(crate) fn runtime(&self) -> &tokio::runtime::Runtime {
        &self.rt
    }

    /// Lock the live session state for the duration of a provider operation.
    pub(crate) async fn lock(&self) -> Result<MutexGuard<'_, Option<SftpSessionState>>> {
        let guard = self.state.lock().await;
        if guard.is_none() {
            return Err(VfsError::Io {
                message: "SFTP session is not connected".to_owned(),
            });
        }
        Ok(guard)
    }

    /// Borrow the live session from a lock guard (guard must be connected).
    pub(crate) fn session_ref<'a>(
        guard: &'a MutexGuard<'_, Option<SftpSessionState>>,
    ) -> Result<&'a SftpSessionState> {
        match guard.as_ref() {
            Some(state) => Ok(state),
            None => Err(VfsError::Io {
                message: "SFTP session is not connected".to_owned(),
            }),
        }
    }

    /// Run an async closure against a cloned [`SftpSession`] handle.
    ///
    /// The session mutex is released before `f` runs so the closure may await
    /// freely; callers that need exclusive use for a whole op should use
    /// [`Self::lock`] instead.
    pub fn with_session<F, Fut, T>(&self, f: F) -> Result<T>
    where
        F: FnOnce(Arc<SftpSession>) -> Fut,
        Fut: Future<Output = Result<T>>,
    {
        self.rt.block_on(async {
            let sftp = {
                let guard = self.lock().await?;
                Arc::clone(&Self::session_ref(&guard)?.sftp)
            };
            f(sftp).await
        })
    }

    /// Clear the live session without reconnecting.
    ///
    /// After this, [`Self::with_session`] / [`Self::lock`] fail until
    /// [`Self::reconnect_with_backoff`] restores a session. Test helper so
    /// reconnect coverage can fail closed on a no-op reconnect.
    pub fn drop_session_for_test(&self) {
        self.rt.block_on(async {
            let mut state = self.state.lock().await;
            let _ = state.take();
        });
    }

    /// Build a connection handle with no live session (inject failing reconnect).
    ///
    /// Used to prove [`Self::reconnect_with_backoff`] exhausts the schedule and
    /// surfaces a typed failure when the endpoint is unreachable — without
    /// requiring a successful first connect.
    pub fn disconnected_for_test(
        opts: SftpConnectOptions,
        policy: SftpReconnectPolicy,
    ) -> Result<Self> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("quickthorn-sftp")
            .build()
            .map_err(|err| VfsError::Other {
                message: format!("failed to create SFTP runtime: {err}"),
            })?;

        Ok(Self {
            opts,
            policy,
            rt,
            hardlink: AtomicBool::new(false),
            state: Mutex::new(None),
            retry: StdMutex::new(None),
            local_attempts_minted: AtomicU64::new(0),
            lost_provider: AtomicBool::new(false),
            slow_link: AtomicBool::new(false),
            #[cfg(test)]
            test_hooks: TestHooks::default(),
        })
    }

    /// Drop the current session and re-TCP + SSH + auth + SFTP with backoff.
    ///
    /// Re-authenticates with the same [`SftpConnectOptions`] used at connect.
    /// Exhausting the schedule surfaces the last connect failure.
    ///
    /// This handle is the **sole** owner of retry scheduling (`remote-connect`
    /// spec). A caller that finds a retry already in flight joins it instead
    /// of starting a second backoff loop that would tear down the session a
    /// second time — see [`RetryState`]'s own doc comment.
    pub fn reconnect_with_backoff(&self) -> Result<()> {
        self.rt.block_on(self.reconnect_with_backoff_async())
    }

    /// Run a sync provider op; on reconnectable failure, reconnect and retry once.
    ///
    /// Ordinary remote outcomes (`NotFound`, permission, …) propagate without
    /// reconnect. Used by [`crate::SftpProvider`] metadata/list/open paths so a
    /// killed TCP session still recovers without a fresh `connect`.
    pub(crate) fn run_with_reconnect<F, T>(&self, mut op: F) -> Result<T>
    where
        F: FnMut() -> Result<T>,
    {
        match op() {
            Ok(v) => Ok(v),
            Err(err) if is_reconnectable(&err) => {
                self.reconnect_with_backoff()?;
                op()
            }
            Err(err) => Err(err),
        }
    }

    /// Bounded, read-only snapshot of the current retry — `None` when
    /// nothing is retrying. Never starts, extends or cancels anything
    /// (`frontend-api` spec, "Reconnect observer resynchronizes").
    pub fn observe_retry(&self) -> Option<RetryObservation> {
        let retry = self.retry.lock().unwrap_or_else(|err| err.into_inner());
        retry.as_ref().map(|state| {
            let stage = *state.stage.lock().unwrap_or_else(|err| err.into_inner());
            let next_retry_at = *state
                .next_retry_at
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            RetryObservation {
                attempt_id: state.attempt_id,
                generation: state.generation,
                stage,
                next_retry_in: next_retry_at.map(|at| at.saturating_duration_since(Instant::now())),
            }
        })
    }

    /// Stop the retry identified by `attempt_id`, if it is still the live
    /// attempt. No subsequent scheduled retry starts for it, and every
    /// waiter joined to it (including this call's own, if it is one)
    /// settles with [`RetryOutcome::Stopped`] (task 3.4, `remote-connect`
    /// spec: "Stop a shared retry").
    ///
    /// A stale or unknown attempt id (already settled and cleared, or never
    /// minted) answers [`StopRetryOutcome::UnknownOrStale`] — it cannot
    /// reach back and stop a *newer* attempt. An attempt that matched but
    /// had already settled (by the time this call reached it, not because
    /// of this call) answers with that real settled outcome instead of
    /// claiming to have stopped it — see [`StopRetryOutcome`]'s own doc
    /// comment for the race this closes.
    pub fn stop_retry(&self, attempt_id: RetryAttemptId) -> StopRetryOutcome {
        let state = {
            let retry = self.retry.lock().unwrap_or_else(|err| err.into_inner());
            match retry.as_ref() {
                Some(state) if state.attempt_id == attempt_id => Arc::clone(state),
                _ => return StopRetryOutcome::UnknownOrStale,
            }
        };

        // Fast path (group-3 review fix): the owner sends the settled
        // outcome on this channel before clearing the shared slot, so a
        // Stop can still find `state` here after the attempt already
        // reconnected, exhausted or was already stopped. Read the settled
        // value itself rather than trusting the slot's mere presence.
        if let Some(settled) = state.outcome.borrow().clone() {
            return map_already_settled(settled);
        }

        // F2 fix: claim the exclusive settle gate. Only one of "this Stop"
        // and "the owner declaring a final outcome" can ever win this
        // `compare_exchange` — see `RetryState::settle_gate`'s own doc
        // comment for the exact gap this closes.
        match state.settle_gate.compare_exchange(
            SETTLE_LIVE,
            SETTLE_STOPPING,
            Ordering::SeqCst,
            Ordering::SeqCst,
        ) {
            Ok(_) => {
                state.stop_requested.store(true, Ordering::SeqCst);
                // `notify_one` keeps the signal for an owner that is just about
                // to wait; only the owner ever waits on it.
                state.stop_notify.notify_one();
                StopRetryOutcome::Stopped
            }
            Err(_) => {
                // The owner won the gate in the tiny window between our
                // fast-path read above and this `compare_exchange` — block
                // (via this connection's own runtime) for its REAL settled
                // outcome rather than guessing. Guaranteed to resolve:
                // `RetrySettleGuard` sends a value even if the retry loop
                // itself panics after winning the gate.
                let settled = self.rt.block_on(async {
                    let mut rx = state.outcome.subscribe();
                    loop {
                        if let Some(settled) = rx.borrow().clone() {
                            return settled;
                        }
                        if rx.changed().await.is_err() {
                            return RetryOutcome::Exhausted(VfsError::Io {
                                message: "SFTP retry coordinator closed without a result"
                                    .to_owned(),
                            });
                        }
                    }
                });
                map_already_settled(settled)
            }
        }
    }

    /// True from the moment a retry attempt settles Exhausted or Stopped
    /// until the next attempt Reconnects — see [`Self::lost_provider`]'s doc
    /// comment. Consumed by `quickthorn-core`'s workspace to drive a live remote
    /// tab on this provider's mount to Unavailable with stale context.
    pub fn lost_provider_signal(&self) -> bool {
        self.lost_provider.load(Ordering::SeqCst)
    }

    async fn reconnect_with_backoff_async(&self) -> Result<()> {
        let (state, owner) = {
            let mut retry = self.retry.lock().unwrap_or_else(|err| err.into_inner());
            match retry.as_ref() {
                Some(existing) => (Arc::clone(existing), false),
                None => {
                    // F1 fix: mint from the process-wide counter, not a
                    // per-connection one — see `NEXT_GLOBAL_ATTEMPT_ID`'s own
                    // doc comment.
                    let minted = mint_global_attempt_id();
                    self.local_attempts_minted.fetch_add(1, Ordering::SeqCst);
                    let (tx, _rx) = tokio::sync::watch::channel(None);
                    let fresh = Arc::new(RetryState {
                        attempt_id: RetryAttemptId(minted),
                        generation: minted,
                        stage: StdMutex::new(RetryStage::Connecting),
                        next_retry_at: StdMutex::new(None),
                        stop_requested: AtomicBool::new(false),
                        stop_notify: Notify::new(),
                        outcome: tx,
                        settle_gate: AtomicU8::new(SETTLE_LIVE),
                    });
                    *retry = Some(Arc::clone(&fresh));
                    (fresh, true)
                }
            }
        };

        if owner {
            // Fail-closed if `run_retry_loop` itself unwinds (group-3
            // review fix 4): without this, an unwind would skip the settle
            // below entirely, leaving `self.retry` holding the
            // `Arc<RetryState>` (and its `watch::Sender`) alive with
            // nothing ever sending — every later caller would join that
            // dead attempt and block forever in `rx.changed()`. Disarmed
            // once the normal settle below has run.
            let guard = RetrySettleGuard::new(self, Arc::clone(&state));
            let outcome = self.run_retry_loop(&state).await;
            // Send before clearing the shared slot (group-3 review fix 3):
            // a caller arriving between a clear and a later send would
            // otherwise see `None` and mint a fresh attempt of its own,
            // whose `run_retry_loop` immediately takes (and tears down)
            // the session this attempt just installed — surfacing to the
            // first attempt's own waiters as a transient error against a
            // session that was fine a moment ago. Every waiter subscribed
            // before this send observes it directly; one that subscribes
            // afterwards reads it back from the channel's retained last
            // value instead of hanging — and, with the slot still
            // occupied until the next statement, a caller in this exact
            // window now joins the same attempt rather than minting a new
            // one. `send_replace` (not `send`) matters here specifically:
            // `Sender::send` is a documented no-op when there are currently
            // zero receivers (tokio watch's `send` returns early without
            // updating the stored value at all in that case), and the
            // whole point of sending before clearing is to cover a caller
            // that subscribes for the FIRST time in this exact window —
            // `send` would silently drop that value and leave a fresh
            // subscriber's `rx.changed()` waiting forever.
            state.outcome.send_replace(Some(outcome.clone()));
            #[cfg(test)]
            {
                let ms = self.test_hooks.settle_pause_ms.load(Ordering::SeqCst);
                if ms > 0 {
                    self.test_hooks
                        .settle_pause_active
                        .store(true, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                    self.test_hooks
                        .settle_pause_active
                        .store(false, Ordering::SeqCst);
                }
            }
            {
                let mut retry = self.retry.lock().unwrap_or_else(|err| err.into_inner());
                if retry
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &state))
                {
                    *retry = None;
                }
            }
            guard.disarm();
            outcome_to_result(outcome)
        } else {
            let mut rx = state.outcome.subscribe();
            loop {
                if let Some(outcome) = rx.borrow().clone() {
                    return outcome_to_result(outcome);
                }
                if rx.changed().await.is_err() {
                    return Err(VfsError::Io {
                        message: "SFTP retry coordinator closed without a result".to_owned(),
                    });
                }
            }
        }
    }

    /// Own the backoff loop for `state` until it settles. Drops the live
    /// session first, then connects with the configured schedule, checking
    /// [`RetryState::stop_requested`] before every sleep, before every
    /// connect and right after a connect resolves — so Stop lands promptly
    /// (interrupts a sleep or a running connect via
    /// [`RetryState::stop_notify`]) and a connect that only finishes after
    /// Stop is discarded, never published.
    async fn run_retry_loop(&self, state: &Arc<RetryState>) -> RetryOutcome {
        {
            let mut live = self.state.lock().await;
            // Replacing a session whose link is still up: its answers were too slow.
            if live.take().is_some_and(|old| !old._ssh.is_closed()) {
                self.slow_link.store(true, Ordering::Relaxed);
            }
        }

        let mut delay = self.policy.initial_delay;
        let mut last_err: Option<VfsError> = None;
        let attempts = self.policy.max_attempts.max(1);

        for attempt in 0..attempts {
            if state.stop_requested.load(Ordering::SeqCst) {
                return self.settle_stopped();
            }
            if attempt > 0 {
                *state.stage.lock().unwrap_or_else(|err| err.into_inner()) = RetryStage::Backoff;
                *state
                    .next_retry_at
                    .lock()
                    .unwrap_or_else(|err| err.into_inner()) = Some(Instant::now() + delay);
                let stopped = tokio::select! {
                    () = tokio::time::sleep(delay) => false,
                    () = state.stop_notify.notified() => true,
                };
                if stopped || state.stop_requested.load(Ordering::SeqCst) {
                    return self.settle_stopped();
                }
                delay = delay.saturating_mul(2).min(self.policy.max_delay);
            }
            *state
                .next_retry_at
                .lock()
                .unwrap_or_else(|err| err.into_inner()) = None;
            *state.stage.lock().unwrap_or_else(|err| err.into_inner()) = RetryStage::Connecting;

            // Test-only hooks, scoped to THIS connection (group-3 review
            // follow-up): applied here, right before the dial, rather than
            // inside `connect_sftp` itself, because only this call site
            // has `self` to read them from — `connect_sftp`'s other call
            // site (`Self::connect_with_policy`'s initial dial) runs
            // before any `SftpConnection` exists to carry them, and no
            // test needs a hook on that dial.
            #[cfg(test)]
            {
                let ms = self.test_hooks.connect_delay_ms.load(Ordering::SeqCst);
                if ms > 0 {
                    self.test_hooks
                        .connect_delay_reached
                        .store(true, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                }
                if self.test_hooks.panic_on_connect.load(Ordering::SeqCst) {
                    panic!(
                        "TEST_PANIC_ON_CONNECT: simulated connect panic for the fail-closed retry test"
                    );
                }
            }

            let connected = tokio::select! {
                connected = connect_sftp(self.opts.clone(), self.slow_link.load(Ordering::Relaxed)) => connected,
                () = state.stop_notify.notified() => return self.settle_stopped(),
            };
            match connected {
                Ok(new_state) => {
                    // F2 fix (group-4 review): the old `stop_requested`
                    // boolean check and the session install below were two
                    // separate, non-atomic steps — a Stop landing in the gap
                    // between them used to read `outcome == None`, report
                    // `Stopped`, and then watch the owner install the
                    // session and publish `Reconnected` anyway. Claiming the
                    // settle gate FIRST closes that: only one of "this
                    // connect" and a concurrent `stop_retry` can ever win.
                    #[cfg(test)]
                    self.pause_on(
                        &self.test_hooks.pre_claim_pause_ms,
                        &self.test_hooks.pre_claim_pause_active,
                    )
                    .await;

                    if !state.claim_settle() {
                        // Stop already won the gate: the session this just
                        // opened must never be installed — task 3.4: "a
                        // connect that completes after Stop must not revive
                        // anything". `settle_stopped()` (not a bare
                        // `RetryOutcome::Stopped`) matters here just like
                        // every other Stop path: it is what sets
                        // `lost_provider`, the signal
                        // `settle_lost_provider_tab` reads to convert this
                        // mount's tabs (group-3 review fix 2).
                        drop(new_state);
                        return self.settle_stopped();
                    }
                    #[cfg(test)]
                    self.pause_on(
                        &self.test_hooks.post_claim_pause_ms,
                        &self.test_hooks.post_claim_pause_active,
                    )
                    .await;
                    let mut live = self.state.lock().await;
                    self.hardlink.store(new_state.hardlink, Ordering::Release);
                    *live = Some(new_state);
                    self.lost_provider.store(false, Ordering::SeqCst);
                    return RetryOutcome::Reconnected;
                }
                Err(err) => last_err = Some(err),
            }
        }

        // F2 fix: the same exclusive claim guards the exhaustion exit too —
        // a Stop landing in the tiny gap after the last attempt's connect
        // fails but before this declares Exhausted must win exactly like it
        // would against the Reconnected arm above, for the same reason.
        if !state.claim_settle() {
            return self.settle_stopped();
        }
        let err = last_err.unwrap_or_else(|| VfsError::Io {
            message: "SFTP reconnect exhausted backoff with no error detail".to_owned(),
        });
        self.lost_provider.store(true, Ordering::SeqCst);
        RetryOutcome::Exhausted(err)
    }

    /// Test-only pause helper shared by the two F2 hooks: sleeps `ms`
    /// milliseconds (no-op at 0, the production default) while `active` is
    /// `true`, so a test can wait for the window to open instead of
    /// guessing a sleep of its own.
    #[cfg(test)]
    async fn pause_on(&self, ms: &AtomicU64, active: &AtomicBool) {
        let delay = ms.load(Ordering::SeqCst);
        if delay > 0 {
            active.store(true, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(delay)).await;
            active.store(false, Ordering::SeqCst);
        }
    }

    fn settle_stopped(&self) -> RetryOutcome {
        self.lost_provider.store(true, Ordering::SeqCst);
        RetryOutcome::Stopped
    }
}

/// SSH client handler that verifies (or optionally learns) the server host key.
pub(crate) struct HostKeyHandler {
    links: Arc<LinkFeatures>,
    version: Option<Vec<u8>>,
    host: String,
    port: u16,
    insecure_accept_any: bool,
    accept_new: bool,
    known_hosts_path: Option<PathBuf>,
    /// Filled when verification refuses so [`map_ssh_connect_err`] can type the failure.
    refusal: Arc<StdMutex<Option<HostKeyRefusal>>>,
}

#[derive(Debug, Clone)]
enum HostKeyRefusal {
    Untrusted {
        algorithm: String,
        fingerprint: String,
    },
    Mismatch {
        algorithm: String,
        fingerprint: String,
    },
}

/// OpenSSH key-type name of the presented key (`ssh-ed25519`, `ssh-rsa`, …), so
/// a trust prompt can show what the administrator should compare, not just a hash.
fn host_key_algorithm(key: &PublicKey) -> String {
    key.algorithm().as_str().to_owned()
}

fn host_key_fingerprint(key: &PublicKey) -> String {
    key.fingerprint(russh::keys::ssh_key::HashAlg::Sha256)
        .to_string()
}

#[derive(Default)]
struct LinkFeatures {
    openssh: AtomicBool,
    hardlink: AtomicBool,
}

// SftpSession keeps its negotiated extension map private. This connection has
// one subsystem channel. Observe just its first (possibly fragmented) VERSION
// packet using the same decoder, without opening a second SSH session.
fn observe_version(buffer: &mut Option<Vec<u8>>, data: &[u8], features: &LinkFeatures) {
    use russh_sftp::protocol::Packet;
    let Some(frame) = buffer.as_mut() else { return };
    if frame.len() + data.len() > 65536 {
        *buffer = None;
        return;
    }
    frame.extend_from_slice(data);
    let Some(header) = frame.first_chunk::<4>() else {
        return;
    };
    let size = u32::from_be_bytes(*header) as usize;
    if frame.len() - 4 < size {
        return;
    }
    let mut packet = frame[4..4 + size].to_vec().into();
    if let Ok(Packet::Version(reply)) = Packet::try_from(&mut packet) {
        features.hardlink.store(
            reply
                .extensions
                .get("hardlink@openssh.com")
                .is_some_and(|v| v == "1"),
            Ordering::Release,
        );
    }
    *buffer = None;
}

impl russh::client::Handler for HostKeyHandler {
    async fn kex_done(
        &mut self,
        _: Option<&[u8]>,
        _: &russh::Names,
        session: &mut russh::client::Session,
    ) -> std::result::Result<(), Self::Error> {
        self.links.openssh.store(
            session.remote_sshid().starts_with(b"SSH-2.0-OpenSSH_"),
            Ordering::Release,
        );
        Ok(())
    }
    async fn data(
        &mut self,
        _: russh::ChannelId,
        data: &[u8],
        _: &mut russh::client::Session,
    ) -> std::result::Result<(), Self::Error> {
        observe_version(&mut self.version, data, &self.links);
        Ok(())
    }
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        presented: &russh::keys::PublicKeyOrCertificate,
    ) -> std::result::Result<bool, Self::Error> {
        if self.insecure_accept_any {
            return Ok(true);
        }
        // Quickthorn never asks for host certificates and cannot check who signed one,
        // so a server that sends one anyway is not trusted.
        let russh::keys::PublicKeyOrCertificate::PublicKey {
            key: server_public_key,
            ..
        } = presented
        else {
            return Ok(false);
        };

        let algorithm = host_key_algorithm(server_public_key);
        let fingerprint = host_key_fingerprint(server_public_key);
        let verified = match &self.known_hosts_path {
            Some(path) => {
                russh::keys::check_known_hosts_path(&self.host, self.port, server_public_key, path)
            }
            None => russh::keys::check_known_hosts(&self.host, self.port, server_public_key),
        };

        match verified {
            Ok(true) => Ok(true),
            Ok(false) => {
                if self.accept_new {
                    let learn = match &self.known_hosts_path {
                        Some(path) => russh::keys::known_hosts::learn_known_hosts_path(
                            &self.host,
                            self.port,
                            server_public_key,
                            path,
                        ),
                        None => russh::keys::known_hosts::learn_known_hosts(
                            &self.host,
                            self.port,
                            server_public_key,
                        ),
                    };
                    match learn {
                        Ok(()) => Ok(true),
                        Err(_) => {
                            let mut guard = self.refusal.lock().unwrap_or_else(|e| e.into_inner());
                            *guard = Some(HostKeyRefusal::Untrusted {
                                algorithm,
                                fingerprint,
                            });
                            Ok(false)
                        }
                    }
                } else {
                    let mut guard = self.refusal.lock().unwrap_or_else(|e| e.into_inner());
                    *guard = Some(HostKeyRefusal::Untrusted {
                        algorithm,
                        fingerprint,
                    });
                    Ok(false)
                }
            }
            Err(russh::keys::Error::KeyChanged { .. }) => {
                let mut guard = self.refusal.lock().unwrap_or_else(|e| e.into_inner());
                *guard = Some(HostKeyRefusal::Mismatch {
                    algorithm,
                    fingerprint,
                });
                Ok(false)
            }
            Err(_) => {
                let mut guard = self.refusal.lock().unwrap_or_else(|e| e.into_inner());
                *guard = Some(HostKeyRefusal::Untrusted {
                    algorithm,
                    fingerprint,
                });
                Ok(false)
            }
        }
    }
}

/// Reach the server and check its host key, without signing in.
///
/// Lets a caller that has no credential yet tell "this host does not answer"
/// or "this key is not trusted" apart from "a password is needed" before it
/// asks for one (review 2026-11-19, NW10). Honors `accept_new_host_key` the
/// same way a connect does.
///
/// # Errors
/// The same connect and host-key errors as [`SftpConnection::connect`].
pub fn verify_sftp_host(opts: &SftpConnectOptions) -> Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| VfsError::Other {
            message: format!("failed to create SFTP runtime: {err}"),
        })?;
    rt.block_on(async {
        let ssh = ssh_handshake(opts, Arc::default()).await?;
        let _ = ssh
            .disconnect(russh::Disconnect::ByApplication, "", "en")
            .await;
        Ok(())
    })
}

/// How long a server may take to greet us and agree on keys. Same as the FTP
/// and WebDAV limit.
const HANDSHAKE_LIMIT: Duration = Duration::from_secs(if cfg!(test) { 10 } else { 30 });
/// How long signing in may take. Longer, because an SSH agent may ask the user
/// to approve the key; OpenSSH servers give up after the same two minutes.
const SIGN_IN_LIMIT: Duration = Duration::from_secs(if cfg!(test) { 10 } else { 120 });

/// The SSH library waits forever for a server that stops answering.
async fn within<T>(
    limit: Duration,
    step: &str,
    work: impl Future<Output = Result<T>>,
) -> Result<T> {
    match tokio::time::timeout(limit, work).await {
        Ok(done) => done,
        Err(_) => Err(VfsError::Other {
            message: format!(
                "SFTP {step} failed: no answer from the server for {} seconds",
                limit.as_secs()
            ),
        }),
    }
}

/// TCP connect, key exchange and the host-key decision; no authentication.
async fn ssh_handshake(
    opts: &SftpConnectOptions,
    links: Arc<LinkFeatures>,
) -> Result<russh::client::Handle<HostKeyHandler>> {
    let insecure_accept_any =
        resolve_insecure_accept_any_host_key(opts.insecure_accept_any_host_key)?;
    let host = opts.host.clone();
    let port = opts.port;
    let refusal = Arc::new(StdMutex::new(None));
    let handler = HostKeyHandler {
        links,
        version: Some(Vec::new()),
        host: host.clone(),
        port,
        insecure_accept_any,
        accept_new: opts.accept_new_host_key,
        known_hosts_path: opts.known_hosts_path.clone(),
        refusal: Arc::clone(&refusal),
    };
    let mut config = russh::client::Config::default();
    // Send small requests at once instead of waiting to fill a packet.
    config.nodelay = true;
    let config = Arc::new(config);
    within(HANDSHAKE_LIMIT, "TCP/SSH connect", async {
        russh::client::connect(config, (opts.host.as_str(), opts.port), handler)
            .await
            .map_err(|err| {
                let taken = refusal.lock().unwrap_or_else(|e| e.into_inner()).take();
                map_ssh_connect_err(err, &host, port, taken)
            })
    })
    .await
}

async fn connect_sftp(opts: SftpConnectOptions, slow_link: bool) -> Result<SftpSessionState> {
    let links = Arc::<LinkFeatures>::default();
    let ssh = ssh_handshake(&opts, links.clone()).await?;
    within(
        SIGN_IN_LIMIT,
        "sign-in",
        open_session(opts, ssh, links, slow_link),
    )
    .await
}

/// Authenticate and open the SFTP channel.
async fn open_session(
    opts: SftpConnectOptions,
    mut ssh: russh::client::Handle<HostKeyHandler>,
    links: Arc<LinkFeatures>,
    slow_link: bool,
) -> Result<SftpSessionState> {
    let host = opts.host.clone();
    let port = opts.port;

    let auth_err = |err: russh::Error| VfsError::Other {
        message: format!("SFTP authentication failed: {err}"),
    };
    let signed_in = match opts.auth {
        SftpAuth::Password(password) => ssh
            .authenticate_password(opts.username, password)
            .await
            .map_err(auth_err)?
            .success(),
        SftpAuth::KeyFile { path, passphrase } => {
            let Some(key) = read_key_file(&path, passphrase.as_deref())? else {
                // Encrypted, and the passphrase is missing or wrong.
                return Err(VfsError::AuthenticationFailed { host, port });
            };
            let hash = ssh
                .best_supported_rsa_hash()
                .await
                .map_err(auth_err)?
                .flatten();
            ssh.authenticate_publickey(
                opts.username,
                russh::keys::PrivateKeyWithHashAlg::new(Arc::new(key), hash),
            )
            .await
            .map_err(auth_err)?
            .success()
        }
        SftpAuth::Agent { socket } => {
            authenticate_with_agent(&mut ssh, &opts.username, socket.as_deref()).await?
        }
    };
    if !signed_in {
        return Err(VfsError::AuthenticationFailed { host, port });
    }

    let channel = ssh
        .channel_open_session()
        .await
        .map_err(|err| VfsError::Other {
            message: format!("SFTP channel open failed: {err}"),
        })?;
    channel
        .request_subsystem(true, "sftp")
        .await
        .map_err(|err| VfsError::Other {
            message: format!("SFTP subsystem request failed: {err}"),
        })?;

    // How many requests may wait for an answer at once. Every request must be
    // answered within the library's 10 seconds, so this also sets the slowest
    // usable link: 4 reads of 255 KiB need about 100 KB/s, a single one 25 KB/s.
    let (reads, writes) = if slow_link { (1, 4) } else { (4, 16) };
    let config = russh_sftp::client::Config {
        max_concurrent_reads: reads,
        max_concurrent_writes: writes,
        ..Default::default()
    };
    let sftp = SftpSession::new_with_config(channel.into_stream(), config)
        .await
        .map_err(|err| VfsError::Other {
            message: format!("SFTP session init failed: {err}"),
        })?;

    Ok(SftpSessionState {
        openssh: links.openssh.load(Ordering::Acquire),
        hardlink: links.hardlink.load(Ordering::Acquire),
        _ssh: ssh,
        sftp: Arc::new(sftp),
    })
}

/// Decode a private key file. `Ok(None)` means the key is encrypted and
/// `passphrase` is missing or wrong; a file that cannot be read or is not a
/// private key is [`VfsError::InvalidInput`] naming the path.
fn read_key_file(
    path: &std::path::Path,
    passphrase: Option<&str>,
) -> Result<Option<russh::keys::PrivateKey>> {
    let invalid = |reason: String| VfsError::InvalidInput {
        message: format!("cannot use key file {}: {reason}", path.display()),
    };
    let text = std::fs::read_to_string(path).map_err(|err| invalid(err.to_string()))?;
    match russh::keys::decode_secret_key(&text, passphrase) {
        Ok(key) => Ok(Some(key)),
        Err(russh::keys::Error::KeyIsEncrypted) => Ok(None),
        // A passphrase was tried and the key still did not decode.
        // ponytail: an encrypted PuTTY/PKCS#8 key with NO passphrase reads as
        // "not a private key" here (only OpenSSH/PEM report "encrypted");
        // classify those formats when someone needs the prompt for them.
        Err(_) if passphrase.is_some() => Ok(None),
        Err(err) => Err(invalid(err.to_string())),
    }
}

/// Whether the key file at `path` is encrypted, decided without any network
/// work, so a caller only asks for a passphrase when one is needed.
///
/// # Errors
/// [`VfsError::InvalidInput`] when the file cannot be read or is not a
/// private key.
pub fn sftp_key_needs_passphrase(path: &std::path::Path) -> Result<bool> {
    Ok(read_key_file(path, None)?.is_none())
}

type DynAgent = russh::keys::agent::client::AgentClient<
    Box<dyn russh::keys::agent::client::AgentStream + Send + Unpin + 'static>,
>;

async fn connect_agent(socket: Option<&std::path::Path>) -> Result<DynAgent> {
    use russh::keys::agent::client::AgentClient;
    let unavailable = |err: russh::keys::Error| VfsError::Other {
        message: format!("SSH agent is not available: {err}"),
    };
    #[cfg(unix)]
    {
        let client = match socket {
            Some(path) => AgentClient::connect_uds(path).await,
            None => AgentClient::connect_env().await,
        };
        client.map(AgentClient::dynamic).map_err(unavailable)
    }
    #[cfg(windows)]
    {
        let named = socket
            .map(|path| path.as_os_str().to_owned())
            .or_else(|| std::env::var_os("SSH_AUTH_SOCK"));
        if let Some(pipe) = named {
            return AgentClient::connect_named_pipe(pipe)
                .await
                .map(AgentClient::dynamic)
                .map_err(unavailable);
        }
        match AgentClient::connect_named_pipe(r"\\.\pipe\openssh-ssh-agent").await {
            Ok(client) => Ok(client.dynamic()),
            Err(_) => AgentClient::connect_pageant()
                .await
                .map(AgentClient::dynamic)
                .map_err(unavailable),
        }
    }
}

/// Offer the agent's keys in order until the server accepts one.
// ponytail: plain public keys only, tried in agent order. Certificates and
// choosing one key (a server's MaxAuthTries) are the follow-up.
async fn authenticate_with_agent(
    ssh: &mut russh::client::Handle<HostKeyHandler>,
    username: &str,
    socket: Option<&std::path::Path>,
) -> Result<bool> {
    use russh::keys::agent::AgentIdentity;
    let agent_err = |reason: String| VfsError::Other {
        message: format!("SSH agent sign-in failed: {reason}"),
    };
    let mut agent = connect_agent(socket).await?;
    let identities = agent
        .request_identities()
        .await
        .map_err(|err| agent_err(err.to_string()))?;
    let hash = ssh
        .best_supported_rsa_hash()
        .await
        .map_err(|err| agent_err(err.to_string()))?
        .flatten();
    for identity in identities {
        let AgentIdentity::PublicKey { key, .. } = identity else {
            continue;
        };
        let accepted = ssh
            .authenticate_publickey_with(username, key, hash, &mut agent)
            .await
            .map_err(|err| agent_err(err.to_string()))?;
        if accepted.success() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn map_ssh_connect_err(
    err: russh::Error,
    host: &str,
    port: u16,
    refusal: Option<HostKeyRefusal>,
) -> VfsError {
    match (err, refusal) {
        (
            russh::Error::UnknownKey,
            Some(HostKeyRefusal::Mismatch {
                algorithm,
                fingerprint,
            }),
        ) => VfsError::HostKeyMismatch {
            host: host.to_owned(),
            port,
            algorithm,
            fingerprint,
        },
        (
            russh::Error::UnknownKey,
            Some(HostKeyRefusal::Untrusted {
                algorithm,
                fingerprint,
            }),
        ) => VfsError::HostKeyUntrusted {
            host: host.to_owned(),
            port,
            algorithm,
            fingerprint,
        },
        (russh::Error::UnknownKey, None) => VfsError::HostKeyUntrusted {
            host: host.to_owned(),
            port,
            algorithm: String::new(),
            fingerprint: String::new(),
        },
        (other, _) => VfsError::Other {
            message: format!("SFTP TCP/SSH connect failed: {other}"),
        },
    }
}

/// Whether `err` is a transport/session disconnect that warrants reconnect.
///
/// Ordinary remote outcomes (`NotFound`, permission denied, SFTP status codes,
/// auth rejection, host-key refusal) return false so callers surface them
/// without reconnect storms. Message shapes match [`crate::SftpProvider`]
/// mapping and measured post-disconnect chunk I/O (`{path}: Timeout` from
/// russh-sftp request timeout / our chunk I/O bound).
pub(crate) fn is_reconnectable(err: &VfsError) -> bool {
    match err {
        VfsError::Io { message } => is_reconnectable_io_message(message),
        // Auth, host-key, NotFound, AlreadyExists, … never trigger reconnect.
        _ => false,
    }
}

fn is_reconnectable_io_message(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();

    // Mapped remote status / permission — not a transport death.
    if lower.contains("permission denied") {
        return false;
    }
    // `map_sftp_err` status branch: "{path}: SFTP {code}: {msg}"
    if lower.contains(": sftp ") {
        return false;
    }

    const MARKERS: &[&str] = &[
        "i/o:",
        "broken pipe",
        "connection reset",
        "connection aborted",
        "unexpected end of file",
        "unexpected eof",
        "not connected",
        "session closed",
        "channel closed",
        "disconnected",
        "timeout",
        "senderror",
        "recverror",
        // The connection ended while a request waited for its answer.
        "sender dropped",
    ];
    MARKERS.iter().any(|marker| lower.contains(marker))
}

#[cfg(test)]
mod tests {
    #[test]
    fn link_contract_parses_only_negotiated_hardlink_extension() {
        let flags = super::LinkFeatures::default();
        let mut frame = Some(Vec::new());
        let mut data = vec![2, 0, 0, 0, 3];
        for value in ["hardlink@openssh.com", "1"] {
            data.extend_from_slice(&(value.len() as u32).to_be_bytes());
            data.extend_from_slice(value.as_bytes());
        }
        super::observe_version(&mut frame, &(data.len() as u32).to_be_bytes(), &flags);
        assert!(!flags.hardlink.load(std::sync::atomic::Ordering::Acquire));
        super::observe_version(&mut frame, &data, &flags);
        assert!(flags.hardlink.load(std::sync::atomic::Ordering::Acquire));
    }

    use std::net::{Ipv4Addr, SocketAddr, TcpListener};
    use std::time::Duration;

    use std::sync::atomic::Ordering;
    use std::sync::Arc;
    use std::thread;

    use super::{
        is_reconnectable, RetryAttemptId, RetryStage, SftpConnectOptions, SftpConnection,
        SftpReconnectPolicy, StopRetryOutcome,
    };
    use crate::VfsError;

    /// A bound-to-nothing port: connects always fail, deterministically and
    /// without any real network dependency (same trick
    /// `reconnect_with_backoff_exhausted_against_closed_port_fails_closed`
    /// already uses).
    fn dead_port_opts() -> SftpConnectOptions {
        let dead = {
            let listener =
                TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).expect("bind");
            listener.local_addr().expect("addr")
        }; // listener dropped → nothing accepts on this port
        SftpConnectOptions {
            host: dead.ip().to_string(),
            port: dead.port(),
            username: "quickthorn".to_owned(),
            auth: crate::SftpAuth::Password("unused".to_owned()),
            remote_root: "/".to_owned(),
            insecure_accept_any_host_key: true,
            accept_new_host_key: false,
            known_hosts_path: None,
        }
    }

    #[test]
    fn production_rejects_insecure_accept_any_host_key() {
        let err = super::reject_insecure_accept_any_host_key_in_production(true)
            .expect_err("production must reject the fixture-only flag");
        assert!(
            matches!(
                err,
                VfsError::InvalidInput { ref message } if message.contains("fixture-only")
            ),
            "{err:?}"
        );
        assert!(
            !super::reject_insecure_accept_any_host_key_in_production(false)
                .expect("unset flag is fine in production")
        );
        // This crate's tests compile with the fixture allowance, so resolve
        // still honors the flag here — the production function above is the
        // release-path lock.
        assert!(super::insecure_accept_any_host_key_permitted());
        assert!(super::resolve_insecure_accept_any_host_key(true).expect("fixture build"));
    }

    #[test]
    fn connect_options_debug_redacts_password() {
        let opts = SftpConnectOptions {
            host: "127.0.0.1".to_owned(),
            port: 22,
            username: "quickthorn".to_owned(),
            auth: crate::SftpAuth::Password("super-secret".to_owned()),
            remote_root: "/".to_owned(),
            insecure_accept_any_host_key: false,
            accept_new_host_key: false,
            known_hosts_path: None,
        };
        let rendered = format!("{opts:?}");
        assert!(
            rendered.contains("<redacted>"),
            "Debug must mark password redacted, got {rendered}"
        );
        assert!(
            !rendered.contains("super-secret"),
            "Debug must not leak password, got {rendered}"
        );
    }

    /// A dropped link says nothing about speed. Replacing a session whose link
    /// is still up means its answers were too slow.
    #[test]
    fn only_a_session_replaced_on_a_live_link_marks_it_slow() {
        let server = crate::sftp_fixture::FixtureServer::start(&[]);
        let conn = SftpConnection::connect(SftpConnectOptions {
            host: server.addr().ip().to_string(),
            port: server.addr().port(),
            username: crate::sftp_fixture::FIXTURE_USER.to_owned(),
            auth: crate::SftpAuth::Password(crate::sftp_fixture::FIXTURE_PASS.to_owned()),
            remote_root: "/".to_owned(),
            insecure_accept_any_host_key: true,
            accept_new_host_key: false,
            known_hosts_path: None,
        })
        .expect("connect");
        let touch = || {
            conn.runtime().block_on(async {
                let guard = conn.lock().await?;
                let state = SftpConnection::session_ref(&guard)?;
                let found = state.sftp.canonicalize("/").await;
                found.map(|_| ()).map_err(|err| VfsError::Io {
                    message: err.to_string(),
                })
            })
        };

        server.disconnect_clients();
        conn.run_with_reconnect(touch).expect("reconnect");
        assert!(!conn.slow_link.load(Ordering::Relaxed));

        conn.reconnect_with_backoff().expect("replace live session");
        assert!(conn.slow_link.load(Ordering::Relaxed));
        touch().expect("the slower session works");
    }

    /// Table-driven classification: transport/session-closed → reconnectable;
    /// NotFound / permission / ordinary SFTP status / auth rejection → not.
    ///
    /// Message shapes mirror `SftpProvider::map_sftp_err` and connect mapping so
    /// the guard matches real production errors, not invented strings.
    #[test]
    fn is_reconnectable_classifies_disconnect_vs_ordinary_errors() {
        let cases: &[(&str, VfsError, bool)] = &[
            (
                "connection reset (russh-sftp IO)",
                VfsError::Io {
                    message: "/file.bin: I/O: Connection reset by peer".to_owned(),
                },
                true,
            ),
            (
                "broken pipe",
                VfsError::Io {
                    message: "/file.bin: I/O: Broken pipe".to_owned(),
                },
                true,
            ),
            (
                "unexpected eof",
                VfsError::Io {
                    message: "/file.bin: I/O: unexpected end of file".to_owned(),
                },
                true,
            ),
            (
                "session cleared locally",
                VfsError::Io {
                    message: "SFTP session is not connected".to_owned(),
                },
                true,
            ),
            (
                "answer lost with the connection",
                VfsError::Io {
                    message: "/file.bin: sender dropped".to_owned(),
                },
                true,
            ),
            (
                "channel recv after peer close",
                VfsError::Io {
                    message: "/file.bin: RecvError: channel closed".to_owned(),
                },
                true,
            ),
            (
                "not found",
                VfsError::NotFound {
                    path: "/missing.txt".to_owned(),
                },
                false,
            ),
            (
                "permission denied status",
                VfsError::Io {
                    message: "/secret.txt: permission denied".to_owned(),
                },
                false,
            ),
            (
                "ordinary SFTP Failure status",
                VfsError::Io {
                    message: "/file.bin: SFTP Failure: failure".to_owned(),
                },
                false,
            ),
            (
                "auth rejection",
                VfsError::Other {
                    message: "SFTP authentication rejected".to_owned(),
                },
                false,
            ),
            (
                "auth protocol failure",
                VfsError::Other {
                    message: "SFTP authentication failed: protocol error".to_owned(),
                },
                false,
            ),
            (
                "host key untrusted",
                VfsError::HostKeyUntrusted {
                    host: "127.0.0.1".to_owned(),
                    port: 22,
                    algorithm: "ssh-ed25519".to_owned(),
                    fingerprint: "SHA256:test".to_owned(),
                },
                false,
            ),
        ];

        for (label, err, want) in cases {
            assert_eq!(is_reconnectable(err), *want, "case `{label}`: err={err:?}");
        }
    }

    /// Exhausting reconnect backoff against a closed port must fail closed with
    /// a typed connect failure (not hang / not Ok).
    #[test]
    fn reconnect_with_backoff_exhausted_against_closed_port_fails_closed() {
        let dead = {
            let listener =
                TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).expect("bind");
            listener.local_addr().expect("addr")
        }; // listener dropped → nothing accepts on this port

        let policy = SftpReconnectPolicy {
            initial_delay: Duration::from_millis(1),
            max_delay: Duration::from_millis(1),
            max_attempts: 1,
        };
        let conn = SftpConnection::disconnected_for_test(
            SftpConnectOptions {
                host: dead.ip().to_string(),
                port: dead.port(),
                username: "quickthorn".to_owned(),
                auth: crate::SftpAuth::Password("unused".to_owned()),
                remote_root: "/".to_owned(),
                insecure_accept_any_host_key: true,
                accept_new_host_key: false,
                known_hosts_path: None,
            },
            policy,
        )
        .expect("build disconnected handle");

        let err = conn
            .reconnect_with_backoff()
            .expect_err("reconnect to closed port must fail after exhausting attempts");
        assert!(
            matches!(
                err,
                VfsError::Other { .. }
                    | VfsError::Io { .. }
                    | VfsError::HostKeyUntrusted { .. }
                    | VfsError::HostKeyMismatch { .. }
            ),
            "exhausted backoff must surface typed failure, got {err:?}"
        );
    }

    /// Task 3.3: an idle connection has nothing to observe, and reading that
    /// fact must never itself start a retry — `observe_retry` is read-only.
    /// Once a retry is in flight, the observation is bounded (attempt id,
    /// generation, stage, next retry).
    #[test]
    fn observe_retry_is_none_when_idle_and_bounded_once_a_retry_starts() {
        let policy = SftpReconnectPolicy {
            initial_delay: Duration::from_millis(150),
            max_delay: Duration::from_millis(150),
            max_attempts: 2,
        };
        let conn = Arc::new(
            SftpConnection::disconnected_for_test(dead_port_opts(), policy)
                .expect("build disconnected handle"),
        );

        assert!(
            conn.observe_retry().is_none(),
            "an idle connection (no reconnect ever called) must report no retry"
        );
        // Reading twice must not itself mint an attempt.
        assert!(conn.observe_retry().is_none());
        assert_eq!(
            conn.local_attempts_minted.load(Ordering::SeqCst),
            0,
            "merely observing must never mint an attempt id"
        );

        let worker = Arc::clone(&conn);
        let handle = thread::spawn(move || worker.reconnect_with_backoff());

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let obs = loop {
            if let Some(obs) = conn.observe_retry() {
                break obs;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "retry observation never appeared"
            );
            thread::sleep(Duration::from_millis(5));
        };
        // F1 fix: attempt ids mint from a process-wide counter shared with
        // every other test in this binary, so a "fresh" connection's first
        // attempt is no longer necessarily id 1 — only that an id was
        // minted at all, and that generation mints alongside it (unchanged).
        assert!(
            obs.attempt_id.get() > 0,
            "an attempt id must have been minted"
        );
        assert_eq!(
            obs.generation,
            obs.attempt_id.get(),
            "generation mints alongside the attempt"
        );

        let _ = handle.join().expect("worker thread must not panic");
    }

    /// Task 3.3 — the `assumed — verify` reading in the brief: every caller
    /// of `reconnect_with_backoff` runs its own backoff loop, each tearing
    /// down the shared session state first, which looks like two competing
    /// retries rather than one shared retry both wait on.
    ///
    /// Deterministic proof (no network timing race): the dead port fails its
    /// immediate first attempt, then the owner sits in `Backoff` for a fixed
    /// window. A second waiter that calls in *during that window* — observed
    /// directly, not guessed from a sleep — must join the same attempt
    /// rather than mint a second one. If it minted its own, this connection
    /// would have started 2 attempts; it must have started exactly 1.
    #[test]
    fn two_overlapping_waiters_join_one_shared_retry_not_two_competing_loops() {
        let policy = SftpReconnectPolicy {
            initial_delay: Duration::from_millis(200),
            max_delay: Duration::from_millis(200),
            max_attempts: 3,
        };
        let conn = Arc::new(
            SftpConnection::disconnected_for_test(dead_port_opts(), policy)
                .expect("build disconnected handle"),
        );

        let owner = Arc::clone(&conn);
        let handle_a = thread::spawn(move || owner.reconnect_with_backoff());

        // Wait until the owner is observed sitting in Backoff — the window
        // the second waiter must arrive inside to prove joining, not a race.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            if matches!(
                conn.observe_retry(),
                Some(obs) if obs.stage == RetryStage::Backoff
            ) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "owner never reached Backoff stage"
            );
            thread::sleep(Duration::from_millis(5));
        }

        let joiner = Arc::clone(&conn);
        let handle_b = thread::spawn(move || joiner.reconnect_with_backoff());

        let result_a = handle_a.join().expect("thread a must not panic");
        let result_b = handle_b.join().expect("thread b must not panic");
        assert!(result_a.is_err(), "dead port must exhaust for the owner");
        assert!(
            result_b.is_err(),
            "a joined waiter must see the same exhausted outcome, not hang or succeed"
        );

        assert_eq!(
            conn.local_attempts_minted.load(Ordering::SeqCst),
            1,
            "two overlapping waiters must share exactly one retry attempt, not start a second"
        );
    }

    /// Task 3.3: an ordinary remote status error (not a transport failure)
    /// must never trigger a reconnect at all — no attempt is minted, and
    /// `run_with_reconnect` is the single place that decides this (no second
    /// scheduler anywhere else duplicates the check).
    #[test]
    fn run_with_reconnect_never_retries_an_ordinary_status_error() {
        let conn =
            SftpConnection::disconnected_for_test(dead_port_opts(), SftpReconnectPolicy::default())
                .expect("build disconnected handle");

        let result: Result<(), VfsError> = conn.run_with_reconnect(|| {
            Err(VfsError::NotFound {
                path: "/missing.txt".to_owned(),
            })
        });

        assert!(
            matches!(result, Err(VfsError::NotFound { .. })),
            "ordinary NotFound must propagate untouched, got {result:?}"
        );
        assert!(
            conn.observe_retry().is_none(),
            "an ordinary status error must never start a retry"
        );
        assert_eq!(
            conn.local_attempts_minted.load(Ordering::SeqCst),
            0,
            "no attempt id may ever be minted for a non-disconnect error"
        );
    }

    /// RAII reset for a [`super::TestHooks`] so a panic mid-assertion
    /// cannot leak an armed hook into a later test.
    ///
    /// Per-connection (holds `&SftpConnection`, not a crate-global lock):
    /// each hook lives on the `SftpConnection` a test itself constructed
    /// (group-3 review follow-up), so setting one can never reach an
    /// unrelated test's connection, and no cross-test serialization is
    /// needed — two tests each holding their own guard run in parallel
    /// exactly like every other test in this file.
    struct TestHookGuard<'a> {
        conn: &'a SftpConnection,
        delay: bool,
        panic_on_connect: bool,
        settle_pause: bool,
        pre_claim_pause: bool,
        post_claim_pause: bool,
    }
    impl<'a> TestHookGuard<'a> {
        fn connect_delay(conn: &'a SftpConnection, ms: u64) -> Self {
            conn.test_hooks.connect_delay_ms.store(ms, Ordering::SeqCst);
            Self {
                conn,
                delay: true,
                panic_on_connect: false,
                settle_pause: false,
                pre_claim_pause: false,
                post_claim_pause: false,
            }
        }

        fn connect_delay_then_panic(conn: &'a SftpConnection, ms: u64) -> Self {
            conn.test_hooks.connect_delay_ms.store(ms, Ordering::SeqCst);
            conn.test_hooks
                .panic_on_connect
                .store(true, Ordering::SeqCst);
            Self {
                conn,
                delay: true,
                panic_on_connect: true,
                settle_pause: false,
                pre_claim_pause: false,
                post_claim_pause: false,
            }
        }

        fn settle_pause(conn: &'a SftpConnection, ms: u64) -> Self {
            conn.test_hooks.settle_pause_ms.store(ms, Ordering::SeqCst);
            Self {
                conn,
                delay: false,
                panic_on_connect: false,
                settle_pause: true,
                pre_claim_pause: false,
                post_claim_pause: false,
            }
        }

        /// F2 fix: pause right after a connect resolves, BEFORE the owner
        /// attempts to claim the settle gate — a `stop_retry` landing during
        /// this pause is guaranteed to win it (the owner has not tried yet).
        fn pre_claim_pause(conn: &'a SftpConnection, ms: u64) -> Self {
            conn.test_hooks
                .pre_claim_pause_ms
                .store(ms, Ordering::SeqCst);
            Self {
                conn,
                delay: false,
                panic_on_connect: false,
                settle_pause: false,
                pre_claim_pause: true,
                post_claim_pause: false,
            }
        }

        /// F2 fix: pause right after the owner WINS the settle gate, before
        /// installing the session — a `stop_retry` landing during this
        /// pause is guaranteed to lose it and must report the owner's real
        /// (delayed) outcome instead.
        fn post_claim_pause(conn: &'a SftpConnection, ms: u64) -> Self {
            conn.test_hooks
                .post_claim_pause_ms
                .store(ms, Ordering::SeqCst);
            Self {
                conn,
                delay: false,
                panic_on_connect: false,
                settle_pause: false,
                pre_claim_pause: false,
                post_claim_pause: true,
            }
        }
    }
    impl Drop for TestHookGuard<'_> {
        fn drop(&mut self) {
            if self.delay {
                self.conn
                    .test_hooks
                    .connect_delay_ms
                    .store(0, Ordering::SeqCst);
            }
            if self.panic_on_connect {
                self.conn
                    .test_hooks
                    .panic_on_connect
                    .store(false, Ordering::SeqCst);
            }
            if self.settle_pause {
                self.conn
                    .test_hooks
                    .settle_pause_ms
                    .store(0, Ordering::SeqCst);
            }
            if self.pre_claim_pause {
                self.conn
                    .test_hooks
                    .pre_claim_pause_ms
                    .store(0, Ordering::SeqCst);
            }
            if self.post_claim_pause {
                self.conn
                    .test_hooks
                    .post_claim_pause_ms
                    .store(0, Ordering::SeqCst);
            }
        }
    }

    /// A server that accepts the connection and then never says a word.
    fn silent_server() -> (TcpListener, SftpConnectOptions) {
        let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).expect("bind");
        let opts = SftpConnectOptions {
            port: listener.local_addr().expect("addr").port(),
            ..dead_port_opts()
        };
        (listener, opts)
    }

    /// F135: connecting to a server that accepts and then stays silent waited
    /// forever, both before and during sign-in.
    #[test]
    fn a_silent_server_fails_the_connect_instead_of_hanging_it() {
        let (_listener, never_greets) = silent_server();
        let server = crate::sftp_fixture::FixtureServer::start(&[]);
        let never_signs_in = SftpConnectOptions {
            port: server.addr().port(),
            username: crate::sftp_fixture::FIXTURE_SILENT_USER.to_owned(),
            ..dead_port_opts()
        };
        let results = [never_greets, never_signs_in].map(|opts| {
            let (tx, rx) = std::sync::mpsc::channel();
            thread::spawn(move || tx.send(SftpConnection::connect(opts).map(|_| ())));
            rx
        });
        for rx in results {
            let err = rx
                .recv_timeout(Duration::from_secs(30))
                .expect("the connect must give up on its own")
                .expect_err("a silent server is not a connection");
            assert!(err.to_string().contains("no answer"), "{err}");
        }
    }

    /// F135: Stop answered "stopped" while the caller stayed stuck in the
    /// connect that was already running.
    #[test]
    fn stop_ends_a_connect_the_server_never_answers() {
        let (_listener, opts) = silent_server();
        let conn = Arc::new(
            SftpConnection::disconnected_for_test(opts, SftpReconnectPolicy::default())
                .expect("build disconnected handle"),
        );
        let (tx, rx) = std::sync::mpsc::channel();
        let owner = Arc::clone(&conn);
        thread::spawn(move || tx.send(owner.reconnect_with_backoff()));
        let attempt = loop {
            if let Some(retry) = conn.observe_retry() {
                break retry.attempt_id;
            }
            thread::sleep(Duration::from_millis(1));
        };
        // Long enough to be inside the connect; Stop must win at any point.
        thread::sleep(Duration::from_millis(100));
        assert_eq!(conn.stop_retry(attempt), StopRetryOutcome::Stopped);
        let err = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("Stop must release the waiting caller")
            .expect_err("a stopped retry is not a connection");
        assert!(err.to_string().contains("stopped"), "{err}");
    }

    /// Task 3.4: Stop retrying by attempt id settles **every** waiter shared
    /// on that attempt — not just the caller that happened to name it.
    #[test]
    fn stop_retry_settles_every_shared_waiter_with_typed_stopped_outcome() {
        let policy = SftpReconnectPolicy {
            initial_delay: Duration::from_millis(200),
            max_delay: Duration::from_millis(200),
            max_attempts: 5,
        };
        let conn = Arc::new(
            SftpConnection::disconnected_for_test(dead_port_opts(), policy)
                .expect("build disconnected handle"),
        );

        let owner = Arc::clone(&conn);
        let handle_a = thread::spawn(move || owner.reconnect_with_backoff());

        let attempt_id = {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(obs) = conn.observe_retry() {
                    if obs.stage == RetryStage::Backoff {
                        break obs.attempt_id;
                    }
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "owner never reached Backoff stage"
                );
                thread::sleep(Duration::from_millis(5));
            }
        };

        let joiner = Arc::clone(&conn);
        let handle_b = thread::spawn(move || joiner.reconnect_with_backoff());
        // Wait until the joiner has subscribed to THIS attempt before stopping.
        // A fixed sleep was not enough on a loaded machine: a joiner that only
        // started after Stop had settled and cleared the slot minted a fresh
        // attempt of its own and failed it as Exhausted ("connect failed"),
        // about one run in three on Windows. Only joiners subscribe to the
        // outcome channel (the owner sends on it), so a receiver means joined.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let joined = conn
                .retry
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .as_ref()
                .is_some_and(|state| {
                    state.attempt_id == attempt_id && state.outcome.receiver_count() > 0
                });
            if joined {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "joiner never subscribed to the live attempt"
            );
            thread::sleep(Duration::from_millis(5));
        }

        let stopped = conn.stop_retry(attempt_id);
        assert_eq!(
            stopped,
            StopRetryOutcome::Stopped,
            "stop_retry must find the still-live attempt and actually stop it"
        );

        let result_a = handle_a.join().expect("thread a must not panic");
        let result_b = handle_b.join().expect("thread b must not panic");
        for (label, result) in [("owner", &result_a), ("joiner", &result_b)] {
            let err = result
                .as_ref()
                .expect_err(&format!("{label} must settle Err on Stop"));
            let message = match err {
                VfsError::Io { message } => message.clone(),
                other => panic!("{label}: expected VfsError::Io for Stopped, got {other:?}"),
            };
            assert!(
                message.to_ascii_lowercase().contains("stopped"),
                "{label}: Stopped outcome must be distinguishable from an exhausted connect failure, got {message:?}"
            );
        }

        // No subsequent scheduled retry starts for the stopped attempt.
        assert!(
            conn.observe_retry().is_none(),
            "after both waiters settle, the stopped attempt must not still be scheduled"
        );
    }

    /// NW10 (review 2026-11-19): the host is checked before any credential is
    /// asked for, so a dead address or an unknown key is reported as itself.
    #[test]
    fn verify_sftp_host_checks_reachability_and_trust_without_signing_in() {
        let server = crate::sftp_fixture::FixtureServer::start(&[]);
        let dir = tempfile::tempdir().expect("trust dir");
        let pinned = dir.path().join("pinned");
        let empty = dir.path().join("empty");
        server.write_known_hosts(&pinned);
        std::fs::write(&empty, b"").expect("empty known_hosts");
        let opts = |known: &std::path::Path, port: u16| SftpConnectOptions {
            host: server.addr().ip().to_string(),
            port,
            username: "nobody".to_owned(),
            auth: crate::SftpAuth::Password(String::new()),
            remote_root: "/".to_owned(),
            insecure_accept_any_host_key: false,
            accept_new_host_key: false,
            known_hosts_path: Some(known.to_path_buf()),
        };
        let port = server.addr().port();

        crate::verify_sftp_host(&opts(&pinned, port)).expect("a trusted, reachable host verifies");
        assert!(matches!(
            crate::verify_sftp_host(&opts(&empty, port)),
            Err(VfsError::HostKeyUntrusted { .. })
        ));

        // A port nothing listens on: bind, read the port, close.
        let closed = std::net::TcpListener::bind("127.0.0.1:0")
            .expect("bind")
            .local_addr()
            .expect("addr")
            .port();
        let err = crate::verify_sftp_host(&opts(&pinned, closed)).expect_err("nothing answers");
        assert!(
            matches!(&err, VfsError::Other { message } if message.contains("connect failed")),
            "an unreachable host is a connect failure, got {err:?}"
        );
    }

    /// Task 3.4: a connect that only resolves **after** Stop landed must be
    /// discarded, not installed — "late completion" must not revive
    /// anything. Uses a real fixture (not a dead port) so the delayed
    /// connect actually *can* succeed, proving the discard is deliberate.
    #[test]
    fn late_completing_connect_after_stop_does_not_revive_the_session() {
        let marker = b"late-completion-marker";
        let server = crate::sftp_fixture::FixtureServer::start(&[(
            "marker.txt",
            crate::sftp_fixture::FixtureNode::File(marker),
        )]);
        let policy = SftpReconnectPolicy {
            initial_delay: Duration::from_millis(500),
            max_delay: Duration::from_millis(500),
            max_attempts: 3,
        };
        let conn = Arc::new(
            SftpConnection::connect_with_policy(
                SftpConnectOptions {
                    host: server.addr().ip().to_string(),
                    port: server.addr().port(),
                    username: crate::sftp_fixture::FIXTURE_USER.to_owned(),
                    auth: crate::SftpAuth::Password(crate::sftp_fixture::FIXTURE_PASS.to_owned()),
                    remote_root: "/".to_owned(),
                    insecure_accept_any_host_key: true,
                    accept_new_host_key: false,
                    known_hosts_path: None,
                },
                policy,
            )
            .expect("initial connect"),
        );

        server.disconnect_clients();
        // The fixture accept loop stays up, so the delayed connect below will
        // genuinely succeed — this is what proves the discard is deliberate,
        // not just "it never got the chance to reconnect".
        let _delay_guard = TestHookGuard::connect_delay(&conn, 300);

        let worker = Arc::clone(&conn);
        let handle = thread::spawn(move || worker.reconnect_with_backoff());

        // Wait for the attempt to be visibly Connecting (the delayed dial in
        // flight), then stop it well before the 300ms delay elapses.
        let attempt_id = {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(obs) = conn.observe_retry() {
                    break obs.attempt_id;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "attempt never became observable"
                );
                thread::sleep(Duration::from_millis(5));
            }
        };
        thread::sleep(Duration::from_millis(30));
        assert_eq!(
            conn.stop_retry(attempt_id),
            StopRetryOutcome::Stopped,
            "stop must find the in-flight attempt"
        );

        let result = handle.join().expect("worker thread must not panic");
        assert!(
            result.is_err(),
            "Stop must settle the waiter even though the connect later succeeds"
        );

        // The delayed connect (≈300ms) has had time to resolve by now; if it
        // were wrongly installed, a fresh op would succeed. It must not.
        thread::sleep(Duration::from_millis(400));
        let post = conn.with_session(|sftp| async move {
            let _ = sftp;
            Ok(())
        });
        assert!(
            post.is_err(),
            "a connect that completed after Stop must not have revived the session"
        );
        assert!(
            conn.observe_retry().is_none(),
            "the stopped attempt must not still be scheduled"
        );
    }

    /// Task 4.1: closes the filed finding that `stop_retry` returned a bare
    /// `true` for a connection that had already reconnected. The owner
    /// branch of `reconnect_with_backoff_async` sends `Reconnected` on the
    /// shared channel and only clears the `retry` slot afterward (group-3
    /// review fix 3); a `stop_retry` landing in exactly that window used to
    /// find `attempt_id` still matching the (about-to-clear) slot and report
    /// success. Uses this connection's own `settle_pause` hook — the same
    /// one `a_caller_arriving_between_settle_and_send_must_not_mint_a_second_attempt`
    /// uses — to hold the owner deterministically inside that window rather
    /// than reintroducing a second hook.
    #[test]
    fn stop_retry_reports_already_reconnected_when_it_loses_the_race_to_a_settling_owner() {
        let marker = b"stop-race-marker";
        let server = crate::sftp_fixture::FixtureServer::start(&[(
            "marker.txt",
            crate::sftp_fixture::FixtureNode::File(marker),
        )]);
        let conn = Arc::new(
            SftpConnection::connect(SftpConnectOptions {
                host: server.addr().ip().to_string(),
                port: server.addr().port(),
                username: crate::sftp_fixture::FIXTURE_USER.to_owned(),
                auth: crate::SftpAuth::Password(crate::sftp_fixture::FIXTURE_PASS.to_owned()),
                remote_root: "/".to_owned(),
                insecure_accept_any_host_key: true,
                accept_new_host_key: false,
                known_hosts_path: None,
            })
            .expect("initial connect"),
        );

        server.disconnect_clients();
        let _pause_guard = TestHookGuard::settle_pause(&conn, 300);

        let owner = Arc::clone(&conn);
        let owner_handle = thread::spawn(move || owner.reconnect_with_backoff());

        // Capture the live attempt id before the owner reaches its settle
        // window — exactly what a real caller would have read from
        // `observe_retry` (or a recovery snapshot) moments earlier.
        let attempt_id = {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(obs) = conn.observe_retry() {
                    break obs.attempt_id;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "attempt never became observable"
                );
                thread::sleep(Duration::from_millis(2));
            }
        };

        // Wait until the owner is genuinely inside the settle window: its
        // own connect already succeeded and `Reconnected` has been sent on
        // the shared channel, but the `retry` slot has not been cleared yet.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !conn.test_hooks.settle_pause_active.load(Ordering::SeqCst) {
            assert!(
                std::time::Instant::now() < deadline,
                "the owner never reached the settle window"
            );
            thread::sleep(Duration::from_millis(2));
        }

        // A Stop landing in exactly this window must not claim it stopped a
        // connection that had already reconnected.
        let outcome = conn.stop_retry(attempt_id);
        assert_eq!(
            outcome,
            StopRetryOutcome::AlreadyReconnected,
            "a Stop racing the settle window must report the attempt's real \
             settled outcome, not a bare success"
        );

        owner_handle
            .join()
            .expect("owner thread must not panic")
            .expect("the owner's own reconnect must succeed despite the race");

        // The connection must genuinely be usable — a Stop that lost this
        // race must not have torn anything down.
        let post = conn.with_session(|sftp| async move {
            let _ = sftp;
            Ok(())
        });
        assert!(
            post.is_ok(),
            "a Stop that lost the race to a real reconnect must not disturb \
             the session it reports as already reconnected"
        );
    }

    /// The remote-recovery deferral's signal (task 3.4): exhausting the
    /// backoff schedule is the authoritative "this provider's session is
    /// genuinely gone" fact — additional coverage alongside the RED/GREEN
    /// pair above (this method's true/false transitions were already
    /// written inside `run_retry_loop` as part of building the coordinator;
    /// this asserts them directly rather than only through Stop/exhaustion
    /// return values).
    #[test]
    fn lost_provider_signal_is_true_after_exhaustion() {
        let policy = SftpReconnectPolicy {
            initial_delay: Duration::from_millis(1),
            max_delay: Duration::from_millis(1),
            max_attempts: 1,
        };
        let conn = SftpConnection::disconnected_for_test(dead_port_opts(), policy)
            .expect("build disconnected handle");
        assert!(!conn.lost_provider_signal(), "must start false");
        let _ = conn.reconnect_with_backoff();
        assert!(
            conn.lost_provider_signal(),
            "exhausting the schedule must set the lost-provider signal"
        );
    }

    /// A real, successful reconnect clears the signal — a freshly recovered
    /// mount must not still read as lost.
    #[test]
    fn lost_provider_signal_clears_after_a_real_reconnect_succeeds() {
        let marker = b"lost-signal-marker";
        let server = crate::sftp_fixture::FixtureServer::start(&[(
            "marker.txt",
            crate::sftp_fixture::FixtureNode::File(marker),
        )]);
        let conn = SftpConnection::connect(SftpConnectOptions {
            host: server.addr().ip().to_string(),
            port: server.addr().port(),
            username: crate::sftp_fixture::FIXTURE_USER.to_owned(),
            auth: crate::SftpAuth::Password(crate::sftp_fixture::FIXTURE_PASS.to_owned()),
            remote_root: "/".to_owned(),
            insecure_accept_any_host_key: true,
            accept_new_host_key: false,
            known_hosts_path: None,
        })
        .expect("initial connect");

        server.disconnect_clients();
        conn.reconnect_with_backoff()
            .expect("reconnect must succeed while the fixture accept loop is up");
        assert!(
            !conn.lost_provider_signal(),
            "a successful reconnect must clear the lost-provider signal"
        );
    }

    /// Group-3 review fix 2: the "Stop arrived after a late connect" branch
    /// (`run_retry_loop`'s `Ok(new_state) => if stop_requested { ... }` arm,
    /// same scenario as `late_completing_connect_after_stop_does_not_revive_the_session`
    /// above) used to `return RetryOutcome::Stopped` directly, skipping
    /// `settle_stopped()` — so `lost_provider` was never set even though
    /// the session taken at the top of the loop was discarded and the new
    /// one thrown away. That silently disables fix 1's trigger
    /// (`settle_lost_provider_tab`) for any tab on this mount.
    #[test]
    fn stop_after_a_late_connect_still_sets_the_lost_provider_signal() {
        let marker = b"late-completion-lost-provider-marker";
        let server = crate::sftp_fixture::FixtureServer::start(&[(
            "marker.txt",
            crate::sftp_fixture::FixtureNode::File(marker),
        )]);
        let policy = SftpReconnectPolicy {
            initial_delay: Duration::from_millis(500),
            max_delay: Duration::from_millis(500),
            max_attempts: 3,
        };
        let conn = Arc::new(
            SftpConnection::connect_with_policy(
                SftpConnectOptions {
                    host: server.addr().ip().to_string(),
                    port: server.addr().port(),
                    username: crate::sftp_fixture::FIXTURE_USER.to_owned(),
                    auth: crate::SftpAuth::Password(crate::sftp_fixture::FIXTURE_PASS.to_owned()),
                    remote_root: "/".to_owned(),
                    insecure_accept_any_host_key: true,
                    accept_new_host_key: false,
                    known_hosts_path: None,
                },
                policy,
            )
            .expect("initial connect"),
        );
        assert!(
            !conn.lost_provider_signal(),
            "must start false right after a successful connect"
        );

        server.disconnect_clients();
        // The fixture accept loop stays up, so the delayed connect below
        // genuinely succeeds — proving `lost_provider` must be set even on
        // a Stop that lands after a connect that would otherwise revive
        // the session.
        let _delay_guard = TestHookGuard::connect_delay(&conn, 300);

        let worker = Arc::clone(&conn);
        let handle = thread::spawn(move || worker.reconnect_with_backoff());

        let attempt_id = {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(obs) = conn.observe_retry() {
                    break obs.attempt_id;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "attempt never became observable"
                );
                thread::sleep(Duration::from_millis(5));
            }
        };
        thread::sleep(Duration::from_millis(30));
        assert_eq!(
            conn.stop_retry(attempt_id),
            StopRetryOutcome::Stopped,
            "stop must find the in-flight attempt"
        );

        let result = handle.join().expect("worker thread must not panic");
        assert!(result.is_err(), "Stop must settle the waiter");

        // The delayed connect (~300ms) has had time to resolve and be
        // discarded by now.
        thread::sleep(Duration::from_millis(400));
        assert!(
            conn.lost_provider_signal(),
            "a Stop that lands after a late connect must still mark the \
             provider lost, exactly like every other Stopped/Exhausted \
             settle — the session taken at the top of the loop was \
             discarded and the new one thrown away"
        );
    }

    /// Group-3 review fix 3: the owner branch used to clear the shared
    /// retry slot BEFORE sending the settled outcome. A caller arriving in
    /// exactly that window sees `None` and mints a brand-new attempt of
    /// its own — even though the prior attempt already installed a fresh
    /// session — and that new attempt's `run_retry_loop` immediately tears
    /// the just-installed session down again (`let _ = live.take();` at
    /// its very top) before redialing.
    ///
    /// This connection's own `settle_pause` hook holds the real settle
    /// window open so this test can deterministically land a second
    /// caller inside it, then proves no *extra* attempt was minted —
    /// `local_attempts_minted` is this connection's own count of how many
    /// times an owner was ever taken (F1 fix: the actual id now comes from
    /// a process-wide counter, so this local count is what stays `1`), so
    /// anything beyond the one attempt this scenario needs is exactly the
    /// bug.
    #[test]
    fn a_caller_arriving_between_settle_and_send_must_not_mint_a_second_attempt() {
        let marker = b"settle-race-marker";
        let server = crate::sftp_fixture::FixtureServer::start(&[(
            "marker.txt",
            crate::sftp_fixture::FixtureNode::File(marker),
        )]);
        let conn = Arc::new(
            SftpConnection::connect(SftpConnectOptions {
                host: server.addr().ip().to_string(),
                port: server.addr().port(),
                username: crate::sftp_fixture::FIXTURE_USER.to_owned(),
                auth: crate::SftpAuth::Password(crate::sftp_fixture::FIXTURE_PASS.to_owned()),
                remote_root: "/".to_owned(),
                insecure_accept_any_host_key: true,
                accept_new_host_key: false,
                known_hosts_path: None,
            })
            .expect("initial connect"),
        );

        server.disconnect_clients();
        let _pause_guard = TestHookGuard::settle_pause(&conn, 300);

        let owner = Arc::clone(&conn);
        let owner_handle = thread::spawn(move || owner.reconnect_with_backoff());

        // Wait for the owner to reach the settle window (its own attempt
        // already reconnected, mid-bookkeeping) before racing a second
        // caller into it.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !conn.test_hooks.settle_pause_active.load(Ordering::SeqCst) {
            assert!(
                std::time::Instant::now() < deadline,
                "the owner never reached the settle window"
            );
            thread::sleep(Duration::from_millis(2));
        }

        let joiner = Arc::clone(&conn);
        let joiner_handle = thread::spawn(move || joiner.reconnect_with_backoff());

        owner_handle
            .join()
            .expect("owner thread must not panic")
            .expect("the owner's own reconnect must succeed");
        joiner_handle
            .join()
            .expect("joiner thread must not panic")
            .expect("a caller racing the settle window must still observe success");

        assert_eq!(
            conn.local_attempts_minted.load(Ordering::SeqCst),
            1,
            "exactly one attempt should ever have been minted for this \
             single disconnect — a second one means a caller in the \
             clear-before-send window wrongly started (and tore down) a \
             fresh attempt of its own"
        );
    }

    /// Group-3 review fix 4: if the owner branch's `run_retry_loop` future
    /// unwinds, `self.retry` used to keep the `Arc<RetryState>` (and
    /// therefore its `watch::Sender`) alive with nothing left to ever send
    /// on it — every later caller would join that dead attempt and block
    /// forever in `rx.changed()`. This connection's own `panic_on_connect`
    /// hook simulates a panic inside the retry loop (nothing on the real
    /// path panics today; this proves the fail-closed drop guard, not a
    /// real crash site) and its `connect_delay` hook holds the attempt
    /// "in flight" long enough for a joiner to subscribe before it fires.
    #[test]
    fn a_panic_in_the_retry_loop_settles_waiters_instead_of_wedging_them_forever() {
        let policy = SftpReconnectPolicy {
            initial_delay: Duration::from_millis(1),
            max_delay: Duration::from_millis(1),
            max_attempts: 1,
        };
        let conn = Arc::new(
            SftpConnection::disconnected_for_test(dead_port_opts(), policy)
                .expect("build disconnected handle"),
        );
        let _hook_guard = TestHookGuard::connect_delay_then_panic(&conn, 200);

        let owner = Arc::clone(&conn);
        let owner_handle = thread::spawn(move || owner.reconnect_with_backoff());

        // Wait for the owner to actually take ownership of the retry
        // before racing a joiner into it — `observe_retry` reflects the
        // shared slot as soon as it is minted, well before the
        // delayed/panicking connect resolves.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while conn.observe_retry().is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "the owner never started a retry attempt"
            );
            thread::sleep(Duration::from_millis(2));
        }

        let (tx, rx) = std::sync::mpsc::channel();
        let joiner = Arc::clone(&conn);
        thread::spawn(move || {
            let _ = tx.send(joiner.reconnect_with_backoff());
        });

        let owner_result = owner_handle.join();
        assert!(
            owner_result.is_err(),
            "the simulated connect panic must unwind through \
             reconnect_with_backoff_async and the owner's thread"
        );

        let joiner_result = rx.recv_timeout(Duration::from_secs(2)).expect(
            "a caller joined to a retry attempt that panics must still \
             settle, not hang forever in rx.changed()",
        );
        assert!(
            joiner_result.is_err(),
            "a panicked attempt must settle joiners with a failure, not a \
             phantom success"
        );

        assert!(
            conn.observe_retry().is_none(),
            "a panicked attempt must not be left occupying the shared \
             retry slot"
        );
    }

    // ----------------------------------------------------- F1 (group-4) ---

    /// F1: two DIFFERENT connections retrying at the same time must never
    /// mint the same attempt id. Under the old per-connection counter, each
    /// connection's own first-ever attempt was unconditionally id 1 — the
    /// exact collision that let a Stop on one mount disclose another
    /// mount's jobs (`Engine::jobs_waiting_on` filters on the bare id
    /// across every provider). Both connections here are fresh (first
    /// attempt each), held in `Backoff` at the same time, so this is a
    /// deterministic proof, not a probabilistic one.
    #[test]
    fn two_connections_retrying_at_the_same_time_get_different_attempt_ids() {
        let policy = SftpReconnectPolicy {
            initial_delay: Duration::from_millis(300),
            max_delay: Duration::from_millis(300),
            max_attempts: 2,
        };
        let conn_a = Arc::new(
            SftpConnection::disconnected_for_test(dead_port_opts(), policy)
                .expect("build connection A"),
        );
        let conn_b = Arc::new(
            SftpConnection::disconnected_for_test(dead_port_opts(), policy)
                .expect("build connection B"),
        );

        let worker_a = Arc::clone(&conn_a);
        let handle_a = thread::spawn(move || worker_a.reconnect_with_backoff());
        let worker_b = Arc::clone(&conn_b);
        let handle_b = thread::spawn(move || worker_b.reconnect_with_backoff());

        fn wait_backoff(conn: &SftpConnection) -> RetryAttemptId {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(obs) = conn.observe_retry() {
                    if obs.stage == RetryStage::Backoff {
                        return obs.attempt_id;
                    }
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "connection never reached Backoff stage"
                );
                thread::sleep(Duration::from_millis(2));
            }
        }
        let id_a = wait_backoff(&conn_a);
        let id_b = wait_backoff(&conn_b);

        assert_ne!(
            id_a, id_b,
            "two connections retrying concurrently must never mint the \
             same attempt id — under the old per-connection counter both \
             would be id 1"
        );

        let _ = handle_a.join().expect("thread a must not panic");
        let _ = handle_b.join().expect("thread b must not panic");
    }

    /// F1: a new connection's first-ever attempt must never reuse an id an
    /// older (unrelated) connection already handed out, and a Stop naming
    /// that stale id against the NEW connection must answer
    /// `UnknownOrStale` — never `Stopped`. Mirrors the review's exact
    /// concern: "an explicit reconnect creates a new `SftpConnection`, and
    /// its counter starts again at 0... a stale id can address the new
    /// connection's attempt 1".
    #[test]
    fn a_stale_id_from_an_older_connection_never_addresses_a_newer_connections_attempt() {
        let policy = SftpReconnectPolicy {
            initial_delay: Duration::from_millis(300),
            max_delay: Duration::from_millis(300),
            max_attempts: 2,
        };

        // Older connection: mint its one attempt, capture the id, clean up.
        let conn_old = Arc::new(
            SftpConnection::disconnected_for_test(dead_port_opts(), policy)
                .expect("build older connection"),
        );
        let worker_old = Arc::clone(&conn_old);
        let handle_old = thread::spawn(move || worker_old.reconnect_with_backoff());
        let old_id = {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(obs) = conn_old.observe_retry() {
                    if obs.stage == RetryStage::Backoff {
                        break obs.attempt_id;
                    }
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "older connection never reached Backoff stage"
                );
                thread::sleep(Duration::from_millis(2));
            }
        };
        assert_eq!(conn_old.stop_retry(old_id), StopRetryOutcome::Stopped);
        let _ = handle_old
            .join()
            .expect("older connection thread must not panic");

        // A brand-new, unrelated connection ("created after a reconnect" —
        // same effect as an explicit reconnect swapping in a fresh
        // `SftpConnection`): its own first attempt must not reuse `old_id`.
        let conn_new = Arc::new(
            SftpConnection::disconnected_for_test(dead_port_opts(), policy)
                .expect("build newer connection"),
        );
        let worker_new = Arc::clone(&conn_new);
        let handle_new = thread::spawn(move || worker_new.reconnect_with_backoff());
        let new_id = {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(obs) = conn_new.observe_retry() {
                    if obs.stage == RetryStage::Backoff {
                        break obs.attempt_id;
                    }
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "newer connection never reached Backoff stage"
                );
                thread::sleep(Duration::from_millis(2));
            }
        };
        assert_ne!(
            new_id, old_id,
            "a new connection's first attempt must never reuse an older, \
             unrelated connection's id"
        );

        // The stale id, addressed at the NEW connection, must never claim
        // to have stopped its live attempt.
        assert_eq!(
            conn_new.stop_retry(old_id),
            StopRetryOutcome::UnknownOrStale,
            "a stale id from a different connection must never address (let \
             alone stop) this connection's live attempt"
        );

        // Clean up the still-live new attempt with its own real id.
        assert_eq!(conn_new.stop_retry(new_id), StopRetryOutcome::Stopped);
        let _ = handle_new
            .join()
            .expect("newer connection thread must not panic");
    }

    // ----------------------------------------------------- F2 (group-4) ---

    /// F2, "Stop wins": a `stop_retry` landing BEFORE the owner attempts to
    /// claim the settle gate (i.e. in the exact gap the old `stop_requested`
    /// boolean check left open) must win — the session the connect just
    /// opened is discarded, never installed, every waiter settles
    /// `Stopped`, and the lost-provider signal is set.
    #[test]
    fn stop_landing_before_the_owner_claims_the_settle_gate_wins_and_discards_the_new_session() {
        let marker = b"f2-stop-wins-marker";
        let server = crate::sftp_fixture::FixtureServer::start(&[(
            "marker.txt",
            crate::sftp_fixture::FixtureNode::File(marker),
        )]);
        let policy = SftpReconnectPolicy {
            initial_delay: Duration::from_millis(500),
            max_delay: Duration::from_millis(500),
            max_attempts: 3,
        };
        let conn = Arc::new(
            SftpConnection::connect_with_policy(
                SftpConnectOptions {
                    host: server.addr().ip().to_string(),
                    port: server.addr().port(),
                    username: crate::sftp_fixture::FIXTURE_USER.to_owned(),
                    auth: crate::SftpAuth::Password(crate::sftp_fixture::FIXTURE_PASS.to_owned()),
                    remote_root: "/".to_owned(),
                    insecure_accept_any_host_key: true,
                    accept_new_host_key: false,
                    known_hosts_path: None,
                },
                policy,
            )
            .expect("initial connect"),
        );

        server.disconnect_clients();
        // The fixture accept loop stays up, so the reconnect genuinely
        // succeeds — this is what proves the discard is deliberate, not
        // just "it never got the chance to reconnect".
        let _pause_guard = TestHookGuard::pre_claim_pause(&conn, 300);

        let owner = Arc::clone(&conn);
        let owner_handle = thread::spawn(move || owner.reconnect_with_backoff());

        let attempt_id = {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(obs) = conn.observe_retry() {
                    break obs.attempt_id;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "attempt never became observable"
                );
                thread::sleep(Duration::from_millis(2));
            }
        };

        // Wait until the owner is genuinely paused right after its connect
        // resolved, before it has attempted to claim the settle gate.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !conn
            .test_hooks
            .pre_claim_pause_active
            .load(Ordering::SeqCst)
        {
            assert!(
                std::time::Instant::now() < deadline,
                "the owner never reached the pre-claim pause"
            );
            thread::sleep(Duration::from_millis(2));
        }

        let outcome = conn.stop_retry(attempt_id);
        assert_eq!(
            outcome,
            StopRetryOutcome::Stopped,
            "a Stop landing before the owner claims the settle gate must win"
        );

        let result = owner_handle.join().expect("owner thread must not panic");
        assert!(
            result.is_err(),
            "the owner must settle Err(Stopped) once it loses the gate, \
             even though its own connect had already succeeded"
        );

        let post = conn.with_session(|sftp| async move {
            let _ = sftp;
            Ok(())
        });
        assert!(
            post.is_err(),
            "the session the losing owner opened must never have been \
             installed"
        );
        assert!(
            conn.lost_provider_signal(),
            "a Stop-wins settle must set the lost-provider signal like \
             every other Stopped settle"
        );
        assert!(
            conn.observe_retry().is_none(),
            "the stopped attempt must not still be scheduled"
        );
    }

    /// F2, "owner wins": a `stop_retry` landing AFTER the owner has already
    /// won the settle gate (but before it has finished installing the
    /// session and publishing the outcome) must lose — it reports the
    /// owner's real outcome (`AlreadyReconnected`), and the connection ends
    /// up genuinely usable.
    #[test]
    fn stop_landing_after_the_owner_claims_the_settle_gate_loses_and_reports_the_real_outcome() {
        let marker = b"f2-owner-wins-marker";
        let server = crate::sftp_fixture::FixtureServer::start(&[(
            "marker.txt",
            crate::sftp_fixture::FixtureNode::File(marker),
        )]);
        let conn = Arc::new(
            SftpConnection::connect(SftpConnectOptions {
                host: server.addr().ip().to_string(),
                port: server.addr().port(),
                username: crate::sftp_fixture::FIXTURE_USER.to_owned(),
                auth: crate::SftpAuth::Password(crate::sftp_fixture::FIXTURE_PASS.to_owned()),
                remote_root: "/".to_owned(),
                insecure_accept_any_host_key: true,
                accept_new_host_key: false,
                known_hosts_path: None,
            })
            .expect("initial connect"),
        );

        server.disconnect_clients();
        let _pause_guard = TestHookGuard::post_claim_pause(&conn, 300);

        let owner = Arc::clone(&conn);
        let owner_handle = thread::spawn(move || owner.reconnect_with_backoff());

        let attempt_id = {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(obs) = conn.observe_retry() {
                    break obs.attempt_id;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "attempt never became observable"
                );
                thread::sleep(Duration::from_millis(2));
            }
        };

        // Wait until the owner has ALREADY won the settle gate and is
        // paused right before installing the session.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !conn
            .test_hooks
            .post_claim_pause_active
            .load(Ordering::SeqCst)
        {
            assert!(
                std::time::Instant::now() < deadline,
                "the owner never reached the post-claim pause"
            );
            thread::sleep(Duration::from_millis(2));
        }

        // This call blocks (via the connection's own runtime) until the
        // owner finishes installing and publishes — see `stop_retry`'s own
        // doc comment for why that block is bounded and safe.
        let outcome = conn.stop_retry(attempt_id);
        assert_eq!(
            outcome,
            StopRetryOutcome::AlreadyReconnected,
            "a Stop landing after the owner already won the gate must \
             report the owner's real outcome, not a bare success"
        );

        owner_handle
            .join()
            .expect("owner thread must not panic")
            .expect("the owner's own reconnect must succeed despite the race");

        let post = conn.with_session(|sftp| async move {
            let _ = sftp;
            Ok(())
        });
        assert!(
            post.is_ok(),
            "a Stop that lost the race to a real reconnect must not \
             disturb the session it reports as already reconnected"
        );
        assert!(
            !conn.lost_provider_signal(),
            "the owner's genuine Reconnected settle must clear the \
             lost-provider signal"
        );
    }

    /// F2 follow-up (group-4 review, round 2): if `stop_retry` wins the
    /// settle gate and the owner then panics before it can run its own
    /// normal settle, the fail-closed drop guard (`RetrySettleGuard`) must
    /// publish the SAME outcome (`Stopped`) `stop_retry`'s own caller was
    /// already told — not the unconditional `Exhausted` it used to send
    /// regardless of who, if anyone, already claimed the gate.
    ///
    /// Reaches into the connection's private `retry` slot directly (this is
    /// the same-file `mod tests`, not the public API) to subscribe to the
    /// attempt's outcome channel before Stop and the panic race — the
    /// public API alone cannot observe the settled value once the slot is
    /// cleared, since a later `reconnect_with_backoff` call would just mint
    /// a brand new attempt instead of reporting the old one's fate.
    #[test]
    fn a_panic_after_stop_has_claimed_the_settle_gate_still_settles_stopped() {
        let policy = SftpReconnectPolicy {
            initial_delay: Duration::from_millis(1),
            max_delay: Duration::from_millis(1),
            max_attempts: 1,
        };
        let conn = Arc::new(
            SftpConnection::disconnected_for_test(dead_port_opts(), policy)
                .expect("build disconnected handle"),
        );
        // Long enough that `stop_retry` below can land well before the
        // simulated panic fires.
        let _hook_guard = TestHookGuard::connect_delay_then_panic(&conn, 300);

        let owner = Arc::clone(&conn);
        let owner_handle = thread::spawn(move || owner.reconnect_with_backoff());

        let (attempt_id, outcome_rx) = {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                let found = {
                    let retry = conn.retry.lock().unwrap_or_else(|err| err.into_inner());
                    retry
                        .as_ref()
                        .map(|state| (state.attempt_id, state.outcome.subscribe()))
                };
                if let Some(found) = found {
                    break found;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "the owner never started a retry attempt"
                );
                thread::sleep(Duration::from_millis(2));
            }
        };

        // A Stop before the owner is in the delay would skip the panic (F58).
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !conn.test_hooks.connect_delay_reached.load(Ordering::SeqCst) {
            assert!(
                std::time::Instant::now() < deadline,
                "the owner never started connecting"
            );
            thread::yield_now();
        }

        // Stop while the owner is still mid-delay, well before its
        // simulated panic fires — this call must win the settle gate.
        let stop_outcome = conn.stop_retry(attempt_id);
        assert_eq!(
            stop_outcome,
            StopRetryOutcome::Stopped,
            "Stop must win the gate while the owner is still delayed pre-panic"
        );

        let owner_result = owner_handle.join();
        assert!(
            owner_result.is_err(),
            "the simulated connect panic must still unwind the owner's thread"
        );

        let settled = {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(settled) = outcome_rx.borrow().clone() {
                    break settled;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "the panicked attempt never settled"
                );
                thread::sleep(Duration::from_millis(2));
            }
        };
        match settled {
            super::RetryOutcome::Stopped => {}
            other => panic!(
                "a panic after Stop already claimed the settle gate must \
                 publish Stopped, matching what stop_retry's own caller was \
                 already told, got {other:?}"
            ),
        }

        assert!(
            conn.observe_retry().is_none(),
            "a settled (panicked) attempt must not be left occupying the \
             shared retry slot"
        );
    }
}
