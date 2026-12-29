//! `soak remote-transfer`: a duration-driven transfer workload against the
//! embedded SFTP fixture, through the REAL operation queue
//! (`quickthorn_ops::Engine`, cross-mounted local <-> SFTP exactly like
//! `crates/quickthorn-ops/tests/sftp_cross_mount.rs`), with a deterministic,
//! timer-driven `disconnect_clients()` cadence firing throughout the run.
//!
//! Spec (`soak-suite`, "Remote-transfer soak proves resumed correctness over
//! hours"): run a duration-driven transfer workload (full profile default: 2
//! hours; smoke: ~2 minutes) against the embedded SFTP fixture through the
//! operation queue, forcing fixture-side disconnects on a deterministic
//! timer cadence throughout. At completion every transferred file SHALL be
//! verified by sha256 against its source, and the scenario SHALL assert that
//! no job remains stalled after the final reconnect and that queue errors do
//! not accumulate over the run.
//!
//! # Bounded workload: a fixed slot set, cycled in place
//!
//! Rather than growing an ever-larger tree the way `copy-tree` does, this
//! scenario cycles a small, fixed set of "slots" (source file names) over
//! and over for the whole run: each cycle regenerates every slot's content
//! (deterministic, seeded by slot + cycle number — see [`payload_bytes`]) and
//! copies the set through [`quickthorn_ops::Engine`] to the remote fixture,
//! overwriting the previous cycle's content in place
//! ([`quickthorn_api::ConflictPolicy::Overwrite`]). This keeps disk usage and the
//! engine's own job bookkeeping bounded regardless of how long the run
//! lasts (an hours-long full-profile run does not accumulate an
//! unbounded job history), while still genuinely exercising "payload
//! cycling" (spec/brief language) — the content transferred is never the
//! same bytes twice, so a verification that quietly checked stale content
//! from an early cycle would be caught by a later mismatch.
//!
//! # Disconnect timer: a real background thread
//!
//! The brief asks for "a background timer... deterministic, timer-based, no
//! signals" forcing `disconnect_clients()` "the whole time". [`DisconnectTimer`]
//! is exactly that: a dedicated thread that sleeps `disconnect_interval`,
//! calls `FixtureServer::disconnect_clients`, and repeats, independent of
//! the main cycle loop's own progress-polling cadence ([`POLL_TICK`]). An
//! earlier version of this scenario folded the disconnect check into the
//! same tick the progress poll already used — simpler, but it coupled two
//! independent things: a real SSH+SFTP reconnect handshake on loopback
//! often completes in low single-digit milliseconds, well inside a 20ms
//! poll gap, so a disconnect cadence gated on that same tick let most
//! reconnect attempts slip through untouched even at an aggressive
//! millisecond interval — flaky in exactly the FAIL-path test this
//! scenario's own guard exists to prove (task 6.3(a)). A genuine,
//! independently-scheduled thread (able to run at a sub-millisecond
//! cadence — see [`MICRO_DISCONNECT_INTERVAL_MICROS_ENV`]) is both what
//! the brief describes and the fix.
//!
//! # Verification: one-way transfer, real-network read-back
//!
//! The brief leaves "local -> sftp, and back for round-trip verify value"
//! as this scenario's choice, to document. This scenario transfers one way
//! (local -> sftp) through the engine, then verifies by reading the
//! **remote** bytes back directly (`VfsProvider::read` against the SAME
//! live SFTP mount, real network I/O, itself subject to ADR-0036's
//! transparent reconnect) and hashing them — not a second engine copy job
//! back to local. That already exercises the "round trip" data flow (write
//! then read over the real remote) that a second copy-back job would, while
//! keeping the job graph small enough that "queue errors... accumulate"
//! stays about the copy jobs, not a doubled job count that would dilute the
//! signal. It also matches the spec scenario's explicit phase vocabulary
//! (transfer / verify / reconnect): verification is its own phase, not
//! folded back into another transfer.
//!
//! # The "reconnect" phase
//!
//! ADR-0036 makes reconnect fully transparent inside the provider's
//! read/write calls — there is no separately observable "currently
//! reconnecting" state this scenario (or anything outside `quickthorn-vfs`) can
//! watch from the caller side, and `SftpConnection::reconnect_with_backoff`
//! is bounded by its own policy (never hangs indefinitely). This scenario's
//! observable phases are therefore `transfer` (a stall detected while a
//! copy job is in flight) and `verify` (a failure reading remote bytes back
//! at the end of the run) — both real, measured phases; `reconnect` is
//! never fabricated as a third distinct measurement point neither
//! `quickthorn-vfs` nor this scenario can actually observe.
//!
//! # Error classification: transient (reconnect-caused) vs. terminal
//!
//! `quickthorn_vfs::sftp_conn::is_reconnectable` is `pub(crate)` to `quickthorn-vfs` and
//! answers a narrower question (should THIS call retry right now) than this
//! scenario asks (was this item's ultimate failure connectivity-caused, so
//! it is expected fallout from the disconnect timer, or a genuine bug).
//! [`classify_item_failure`] is a local, independent classifier — mirroring
//! `soak::soak_multiplier`'s reasoning for duplicating `bench_multiplier`'s
//! validation rather than reaching into a sibling gate's private
//! implementation: two questions that happen to look at the same error
//! shapes, not one function two callers should share.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use quickthorn_ops::{ConflictPolicy, Engine, JobRequest, JobSpec};
use quickthorn_vfs::sftp_fixture::FixtureServer;
use quickthorn_vfs::{LocalProvider, MountTable, MountedProvider, VPath, VfsError, VfsProvider};

use crate::CliError;

use super::fixture::{self, FixtureRoot, PreflightOutcome, PreflightRequirement};
use super::{
    MetricDirection, Scenario, ScenarioContext, ScenarioMetric, ScenarioOutcome, ScenarioRun,
    SoakProfile,
};

/// How often the cycle loop polls the in-flight job's progress (and, in
/// [`submit_with_retry`], how often a connectivity-blocked submit is
/// retried). Independent of [`DisconnectTimer`]'s own cadence — see this
/// module's doc comment ("Disconnect timer: a real background thread").
const POLL_TICK: Duration = Duration::from_millis(20);

/// PRNG seed for [`payload_bytes`] — fixed so the same (slot, cycle) pair
/// always regenerates identical bytes across a run and across repeated test
/// invocations.
const PAYLOAD_SEED: u64 = 7_070_707;

/// Scale/timing parameters for one profile — see this module's doc comment
/// for why the workload is a fixed slot set cycled in place rather than a
/// growing tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RemoteTransferParams {
    duration: Duration,
    slot_count: usize,
    payload_bytes: usize,
    disconnect_interval: Duration,
    progress_deadline: Duration,
}

/// Production env knob (not test-only): overrides the `full` profile's
/// duration (spec: "full = `--duration` flag (scenario-specific arg or env;
/// default 2h)"). A CLI flag would have to be threaded through
/// [`super::SoakArgs`], which every other `soak` subcommand also flattens in
/// — a flag only `remote-transfer` reads would leak into `copy-tree`'s,
/// `watch-storm`'s, and `nav-leak`'s `--help` output for no reason any of
/// them could use. An env var (mirroring `QUICKTHORN_SOAK_MULTIPLIER`'s own
/// precedent one layer up) keeps that scenario-specific knob out of the
/// shared CLI surface entirely.
const DURATION_SECS_ENV: &str = "QUICKTHORN_SOAK_REMOTE_TRANSFER_DURATION_SECS";

/// Full profile's default duration when [`DURATION_SECS_ENV`] is unset
/// (spec: "default 2h").
const DEFAULT_FULL_DURATION: Duration = Duration::from_secs(2 * 60 * 60);

fn params_for(profile: SoakProfile) -> Result<RemoteTransferParams, CliError> {
    Ok(match profile {
        SoakProfile::Smoke => RemoteTransferParams {
            duration: Duration::from_secs(120),
            slot_count: 4,
            payload_bytes: 16 * 1024 * 1024,
            disconnect_interval: Duration::from_secs(20),
            progress_deadline: Duration::from_secs(15),
        },
        SoakProfile::Full => RemoteTransferParams {
            duration: full_duration_override()?.unwrap_or(DEFAULT_FULL_DURATION),
            slot_count: 4,
            payload_bytes: 64 * 1024 * 1024,
            disconnect_interval: Duration::from_secs(3 * 60),
            progress_deadline: Duration::from_secs(30),
        },
    })
}

fn full_duration_override() -> Result<Option<Duration>, CliError> {
    match std::env::var(DURATION_SECS_ENV) {
        Ok(raw) => {
            let secs: u64 = raw.trim().parse().map_err(|_| {
                CliError::Msg(format!(
                    "{DURATION_SECS_ENV} must be a positive integer number of seconds, got \
                     `{raw}`"
                ))
            })?;
            if secs == 0 {
                return Err(CliError::Msg(format!(
                    "{DURATION_SECS_ENV} must be a positive integer number of seconds, got \
                     `{raw}`"
                )));
            }
            Ok(Some(Duration::from_secs(secs)))
        }
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => Err(CliError::Msg(format!(
            "{DURATION_SECS_ENV} must be valid UTF-8"
        ))),
    }
}

/// Test-only, hidden knobs (brief: "Hidden env knobs
/// (`QUICKTHORN_SOAK_REMOTE_TRANSFER_*`): micro duration/payload/cadence"). Unset
/// in every production invocation — mirrors `copy_tree::MICRO_ENTRIES_ENV`'s
/// reasoning exactly: a test seam kept out of the shared [`ScenarioContext`]
/// surface, read only here, letting `tests/soak_remote_transfer.rs` drive
/// the REAL `remote-transfer` scenario end-to-end through the CLI in
/// seconds.
const MICRO_DURATION_MS_ENV: &str = "QUICKTHORN_SOAK_REMOTE_TRANSFER_MICRO_DURATION_MS";
const MICRO_PAYLOAD_BYTES_ENV: &str = "QUICKTHORN_SOAK_REMOTE_TRANSFER_MICRO_PAYLOAD_BYTES";
const MICRO_SLOT_COUNT_ENV: &str = "QUICKTHORN_SOAK_REMOTE_TRANSFER_MICRO_SLOT_COUNT";
/// Microseconds, not milliseconds (unlike this module's other duration
/// knobs): task 6.3(a)'s FAIL-path test needs a disconnect cadence tighter
/// than a real loopback SSH+SFTP reconnect handshake (typically low
/// single-digit milliseconds) can complete within, so this knob's unit
/// stays fine-grained enough to express that.
const MICRO_DISCONNECT_INTERVAL_MICROS_ENV: &str =
    "QUICKTHORN_SOAK_REMOTE_TRANSFER_MICRO_DISCONNECT_INTERVAL_MICROS";
const MICRO_PROGRESS_DEADLINE_MS_ENV: &str =
    "QUICKTHORN_SOAK_REMOTE_TRANSFER_MICRO_PROGRESS_DEADLINE_MS";

/// Parse one positive-`u64` hidden-knob env var: unset -> `None`; a valid
/// positive integer -> `Some(n)`; non-numeric, non-UTF8, or zero -> a typed
/// error. Shared by every micro knob below (mirrors
/// `copy_tree::micro_entries_override`'s shape).
fn parse_positive_u64_env(var: &str) -> Result<Option<u64>, CliError> {
    match std::env::var(var) {
        Ok(raw) => {
            let n: u64 = raw.trim().parse().map_err(|_| {
                CliError::Msg(format!("{var} must be a positive integer, got `{raw}`"))
            })?;
            if n == 0 {
                return Err(CliError::Msg(format!(
                    "{var} must be a positive integer, got `{raw}`"
                )));
            }
            Ok(Some(n))
        }
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => {
            Err(CliError::Msg(format!("{var} must be valid UTF-8")))
        }
    }
}

/// Apply every hidden micro-knob env var to `params`, in place. Each knob is
/// independent (distinct env var name), so no cross-knob env race is
/// possible between separate test functions each owning one var (mirrors
/// `soak::tests::soak_multiplier_unset_non_numeric_and_non_positive`'s doc
/// comment for the shape of race this avoids when a var IS shared).
fn apply_micro_overrides(params: &mut RemoteTransferParams) -> Result<(), CliError> {
    if let Some(ms) = parse_positive_u64_env(MICRO_DURATION_MS_ENV)? {
        params.duration = Duration::from_millis(ms);
    }
    if let Some(bytes) = parse_positive_u64_env(MICRO_PAYLOAD_BYTES_ENV)? {
        params.payload_bytes = bytes as usize;
    }
    if let Some(n) = parse_positive_u64_env(MICRO_SLOT_COUNT_ENV)? {
        params.slot_count = n as usize;
    }
    if let Some(micros) = parse_positive_u64_env(MICRO_DISCONNECT_INTERVAL_MICROS_ENV)? {
        params.disconnect_interval = Duration::from_micros(micros);
    }
    if let Some(ms) = parse_positive_u64_env(MICRO_PROGRESS_DEADLINE_MS_ENV)? {
        params.progress_deadline = Duration::from_millis(ms);
    }
    Ok(())
}

/// Tiny embedded PRNG (splitmix64) for [`payload_bytes`]. Mirrors
/// `copy_tree::SplitMix64` exactly, which itself mirrors
/// `quickthorn_testkit::stress`'s private one — see that module's doc comment for
/// why this stays a local, duplicated implementation rather than a shared
/// export.
struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

/// Deterministic, seeded content for one (slot, cycle) pair — "payload
/// cycling" (brief/spec language): every cycle's bytes differ from every
/// other cycle's for the same slot, so a verification that quietly checked
/// stale content from an earlier cycle would be caught by a mismatch, and
/// the same (slot, cycle) pair always regenerates identical bytes (spec:
/// "deterministic content, sizes documented").
fn payload_bytes(seed: u64, slot: usize, cycle: u64, size: usize) -> Vec<u8> {
    let mixed = seed
        ^ (slot as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ cycle.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    let mut rng = SplitMix64::new(mixed);
    let mut out = Vec::with_capacity(size);
    while out.len() < size {
        out.extend_from_slice(&rng.next_u64().to_le_bytes());
    }
    out.truncate(size);
    out
}

fn sha256_bytes(bytes: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().into()
}

/// Whether a job's lack of progress for `no_progress_for` has exceeded
/// `deadline` — the no-stalled-job guard's core comparison (spec: "a job
/// showing no progress within its deadline... FAIL"). Pulled out as a pure
/// function so the boundary (exactly at the deadline is NOT yet a stall;
/// one tick past it IS) is unit-tested directly, mirroring
/// `watch_storm::is_liveness_stall`'s shape.
fn is_stalled(no_progress_for: Duration, deadline: Duration) -> bool {
    no_progress_for > deadline
}

/// Classification [`classify_item_failure`] answers — see this module's doc
/// comment ("Error classification") for why this differs from
/// `quickthorn_vfs::sftp_conn::is_reconnectable`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FailureClass {
    /// Connectivity-caused — expected fallout from this scenario's own
    /// disconnect timer. Counted, never alone a FAIL.
    Transient,
    /// Anything else — a real bug (permission, a logic error, a corrupted
    /// write) that connectivity did not cause. FAILs the run, naming the
    /// job and the error (spec: "terminal job errors -> FAIL naming the
    /// job/error").
    Terminal,
}

/// Substrings that mark a failure as connectivity-caused. Mirrors
/// `quickthorn_vfs::sftp_conn::is_reconnectable_io_message`'s transport markers
/// (broken pipe, connection reset, timeout, disconnected, session/channel
/// closed, unexpected EOF, send/recv error) plus the wording
/// `quickthorn_vfs::sftp::connect_sftp` (`sftp_conn.rs`'s `connect_sftp`) uses for
/// the FINAL failure once `reconnect_with_backoff` exhausts its schedule —
/// a case `is_reconnectable` deliberately answers `false` for (it must not
/// retry a retry), but which this scenario's classifier must still call
/// connectivity-caused, since the disconnect timer forcing that exhaustion
/// is precisely why it happened.
const TRANSIENT_MARKERS: &[&str] = &[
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
    "sftp tcp/ssh connect failed",
    "sftp authentication failed",
    "sftp authentication rejected",
    "sftp channel open failed",
    "sftp subsystem request failed",
    "sftp session init failed",
    "sftp session is not connected",
];

/// Whether `message` names a connectivity-caused failure — the shared core
/// [`classify_item_failure`] and [`submit_with_retry`] both use, so a
/// disconnect that kills a job item's chunk I/O and a disconnect that kills
/// [`Engine::submit`]'s own up-front scan are classified identically.
fn is_transient_message(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    TRANSIENT_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
}

fn classify_item_failure(error: &VfsError) -> FailureClass {
    let message = match error {
        VfsError::Io { message } | VfsError::Other { message } => message,
        _ => return FailureClass::Terminal,
    };
    if is_transient_message(message) {
        FailureClass::Transient
    } else {
        FailureClass::Terminal
    }
}

/// Project the fixed slot set's disk/inode footprint before materializing
/// anything (spec: "no partial tree created" on skip). Only this
/// scenario's OWN local source directory is projected: the embedded SFTP
/// fixture's remote root is a separate `tempfile::TempDir` under the
/// system temp dir that `FixtureServer::start` creates on demand and this
/// scenario has no path to before that call — same-filesystem headroom for
/// the local slot set is the projection this preflight can honestly make.
fn projected_requirement(params: &RemoteTransferParams) -> PreflightRequirement {
    let per_cycle_bytes = (params.slot_count as u64).saturating_mul(params.payload_bytes as u64);
    PreflightRequirement {
        bytes: per_cycle_bytes,
        inodes: params.slot_count as u64,
    }
}

/// The `remote-transfer` soak scenario (spec: `soak-suite`, "Remote-transfer
/// soak proves resumed correctness over hours").
pub struct RemoteTransferScenario;

impl Scenario for RemoteTransferScenario {
    fn id(&self) -> &'static str {
        "remote-transfer"
    }

    fn run(&self, profile: SoakProfile, ctx: &ScenarioContext) -> Result<ScenarioRun, CliError> {
        run_remote_transfer(profile, ctx)
    }
}

fn vp(path: &str) -> Result<VPath, CliError> {
    VPath::parse(path).map_err(|err| CliError::Msg(format!("invalid VPath `{path}`: {err}")))
}

/// Local `/local` <-> embedded-SFTP `/remote` cross-mount, exactly like
/// `crates/quickthorn-ops/tests/sftp_cross_mount.rs`'s `cross_mount` helper — the
/// REAL operation-queue path this module's doc comment requires, not a
/// parallel reimplementation.
fn cross_mount(
    local_root: &Path,
    server: &FixtureServer,
) -> Result<Arc<dyn VfsProvider + Send + Sync>, CliError> {
    let mut table = MountTable::new();
    table.mount(
        vp("/local")?,
        Arc::new(LocalProvider::new(local_root.to_path_buf())),
    );
    table.mount(vp("/remote")?, Arc::new(server.connect_provider()));
    Ok(MountedProvider::new(table).as_provider())
}

fn slot_name(slot: usize) -> String {
    format!("slot-{slot}.bin")
}

/// A real background thread that calls `FixtureServer::disconnect_clients`
/// on a fixed cadence, independent of anything else this scenario does —
/// see this module's doc comment ("Disconnect timer: a real background
/// thread") for why it is not folded into the progress-poll loop.
struct DisconnectTimer {
    stop: Arc<AtomicBool>,
    forced: Arc<AtomicU64>,
    handle: Option<thread::JoinHandle<()>>,
}

impl DisconnectTimer {
    fn start(server: Arc<FixtureServer>, interval: Duration) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let forced = Arc::new(AtomicU64::new(0));
        let stop_for_thread = Arc::clone(&stop);
        let forced_for_thread = Arc::clone(&forced);
        // Plain `thread::spawn` (not `Builder`, which returns a `Result` this
        // crate's lints forbid `.expect()`/`.unwrap()`-ing in production
        // code): it panics internally on the rare OS failure to create a
        // thread at all, exactly like every other soak scenario's own
        // background worker (`watch_storm::spawn_churn_writer`).
        let handle = thread::spawn(move || {
            while !stop_for_thread.load(Ordering::Relaxed) {
                thread::sleep(interval);
                if stop_for_thread.load(Ordering::Relaxed) {
                    break;
                }
                server.disconnect_clients();
                forced_for_thread.fetch_add(1, Ordering::Relaxed);
            }
        });
        Self {
            stop,
            forced,
            handle: Some(handle),
        }
    }

    fn forced_count(&self) -> u64 {
        self.forced.load(Ordering::Relaxed)
    }

    /// Signal the thread to stop and join it — called once the whole run
    /// (every cycle) is done, before end-of-run verification, so
    /// verification reads back over a connection nothing is still actively
    /// trying to kill.
    fn stop_and_join(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// One cycle's outcome: how many bytes the job moved, whether it settled
/// clean, and (only when it did not) which slot names failed and why.
struct CycleOutcome {
    bytes_done: u64,
    clean: bool,
    /// `(slot file name, error)` for every item this cycle's job recorded
    /// as failed.
    item_failures: Vec<(String, VfsError)>,
}

/// Result of running one cycle's job to a terminal state or a detected
/// stall.
enum CyclePoll {
    Settled(CycleOutcome),
    /// No progress for longer than `progress_deadline` after at least one
    /// forced disconnect (spec: "no-stalled-job").
    Stalled {
        job_id: String,
    },
}

/// [`Engine::submit`] itself scans its sources/destination through the same
/// reconnect-aware provider calls a job's execution later uses (`plan::scan`
/// lists the destination and stats each source) — under a relentless
/// disconnect cadence, submission itself can fail before any [`JobId`] even
/// exists to poll. This retries submission under the identical no-progress-
/// deadline umbrella [`run_cycle`]'s own poll loop uses, rather than
/// propagating a hard [`CliError`] for what is, from this scenario's
/// perspective, the same "no progress because the connection is being
/// killed" condition a mid-transfer stall is — a connectivity-caused submit
/// failure is not a structural bug, and treating it as one would abort the
/// whole scenario run instead of reporting the honest stalled-job FAIL the
/// spec asks for. A non-connectivity submit failure (a real bug: e.g. a
/// malformed request) still propagates immediately.
fn submit_with_retry(
    engine: &Engine,
    timer: &DisconnectTimer,
    sources: &[VPath],
    destination: &VPath,
    progress_deadline: Duration,
) -> Result<Option<quickthorn_api::JobId>, CliError> {
    let attempt_start = Instant::now();
    loop {
        match engine.submit(JobSpec::new(
            JobRequest::Copy {
                sources: sources.to_vec(),
                destination: destination.clone(),
            },
            ConflictPolicy::Overwrite,
        )) {
            Ok(id) => return Ok(Some(id)),
            Err(err) => {
                if !is_transient_message(&err.to_string()) {
                    return Err(CliError::Msg(format!(
                        "remote-transfer: submit failed: {err}"
                    )));
                }
                if timer.forced_count() > 0
                    && is_stalled(attempt_start.elapsed(), progress_deadline)
                {
                    return Ok(None);
                }
                thread::sleep(POLL_TICK);
            }
        }
    }
}

fn run_cycle(
    engine: &Engine,
    timer: &DisconnectTimer,
    sources: Vec<VPath>,
    destination: VPath,
    progress_deadline: Duration,
) -> Result<CyclePoll, CliError> {
    let Some(id) = submit_with_retry(engine, timer, &sources, &destination, progress_deadline)?
    else {
        return Ok(CyclePoll::Stalled {
            job_id: "no job (submit never succeeded under the relentless disconnect cadence)"
                .to_owned(),
        });
    };

    let mut last_progress_bytes = 0u64;
    let mut last_progress_instant = Instant::now();

    loop {
        thread::sleep(POLL_TICK);
        let now = Instant::now();

        let Some(summary) = engine.job(id) else {
            return Err(CliError::Msg(format!(
                "remote-transfer: job {id} vanished from the queue mid-poll"
            )));
        };

        if summary.progress.bytes_done != last_progress_bytes {
            last_progress_bytes = summary.progress.bytes_done;
            last_progress_instant = now;
        }

        if summary.state.is_terminal() {
            let item_failures = if summary.failure_count == 0 {
                Vec::new()
            } else {
                engine
                    .failures(id, 0, summary.failure_count.min(u32::MAX as u64) as u32)
                    .map(|w| w.failures.into_iter().map(|f| (f.path, f.error)).collect())
                    .unwrap_or_default()
            };
            return Ok(CyclePoll::Settled(CycleOutcome {
                bytes_done: summary.progress.bytes_done,
                clean: summary.state.is_clean_success(),
                item_failures,
            }));
        }

        if timer.forced_count() > 0
            && is_stalled(now.duration_since(last_progress_instant), progress_deadline)
        {
            return Ok(CyclePoll::Stalled {
                job_id: id.to_string(),
            });
        }
    }
}

fn run_remote_transfer(
    profile: SoakProfile,
    ctx: &ScenarioContext,
) -> Result<ScenarioRun, CliError> {
    let mut params = params_for(profile)?;
    apply_micro_overrides(&mut params)?;

    let requirement = projected_requirement(&params);
    let probe_base = ctx.fixture_dir.clone().unwrap_or_else(std::env::temp_dir);
    match fixture::preflight(&probe_base, requirement) {
        PreflightOutcome::Skip(reason) => {
            return Ok(ScenarioRun {
                outcome: ScenarioOutcome::Skipped,
                metrics: Vec::new(),
                note: Some(reason),
            });
        }
        PreflightOutcome::Proceed => {}
    }

    let root = FixtureRoot::create("remote-transfer", ctx.fixture_dir.as_deref(), ctx.keep)?;
    let local_dir = root.path().join("local");
    std::fs::create_dir_all(&local_dir)?;

    let server = Arc::new(FixtureServer::start(&[]));
    let vfs = cross_mount(&local_dir, server.as_ref())?;
    let engine = Engine::new(Arc::clone(&vfs), |_| {});
    let timer = DisconnectTimer::start(Arc::clone(&server), params.disconnect_interval);

    let start = Instant::now();
    let deadline = start + params.duration;

    let mut cycle = 0u64;
    let mut cycles_completed = 0u64;
    let mut bytes_transferred = 0u64;
    let mut transient_errors = 0u64;
    let mut terminal_error: Option<String> = None;
    let mut stalled_job: Option<String> = None;
    // `last_good_cycle_hash[slot]`: the expected sha256 of that slot on the
    // remote, as of the last cycle whose item for that slot settled clean.
    // `None` means the slot has never once landed successfully.
    let mut last_good_cycle_hash: Vec<Option<[u8; 32]>> = vec![None; params.slot_count];
    let mut reconnects_observed = 0u64;

    let destination = vp("/remote")?;

    while Instant::now() < deadline && terminal_error.is_none() && stalled_job.is_none() {
        cycle += 1;
        let mut sources = Vec::with_capacity(params.slot_count);
        let mut expected: Vec<[u8; 32]> = Vec::with_capacity(params.slot_count);
        for slot in 0..params.slot_count {
            let bytes = payload_bytes(PAYLOAD_SEED, slot, cycle, params.payload_bytes);
            let name = slot_name(slot);
            std::fs::write(local_dir.join(&name), &bytes)?;
            expected.push(sha256_bytes(&bytes));
            sources.push(vp(&format!("/local/{name}"))?);
        }

        let disconnects_before_cycle = timer.forced_count();
        let poll = run_cycle(
            &engine,
            &timer,
            sources,
            destination.clone(),
            params.progress_deadline,
        )?;

        match poll {
            CyclePoll::Stalled { job_id } => {
                stalled_job = Some(job_id);
            }
            CyclePoll::Settled(outcome) => {
                bytes_transferred = bytes_transferred.saturating_add(outcome.bytes_done);
                if outcome.bytes_done > 0 && timer.forced_count() > disconnects_before_cycle {
                    reconnects_observed += 1;
                }

                if outcome.clean {
                    for slot in 0..params.slot_count {
                        last_good_cycle_hash[slot] = Some(expected[slot]);
                    }
                } else {
                    let failed_names: std::collections::HashSet<String> = outcome
                        .item_failures
                        .iter()
                        .map(|(path, _)| path.clone())
                        .collect();
                    for (path, error) in &outcome.item_failures {
                        match classify_item_failure(error) {
                            FailureClass::Transient => transient_errors += 1,
                            FailureClass::Terminal => {
                                terminal_error.get_or_insert_with(|| {
                                    format!("job for cycle {cycle}, item `{path}`: {error}")
                                });
                            }
                        }
                    }
                    for slot in 0..params.slot_count {
                        let name = slot_name(slot);
                        let target = format!("/remote/{name}");
                        if !failed_names.contains(&target) {
                            last_good_cycle_hash[slot] = Some(expected[slot]);
                        }
                    }
                }
                cycles_completed += 1;
            }
        }
    }

    let disconnects_forced = timer.forced_count();
    // Stop hammering the connection before end-of-run verification reads it
    // back — see `DisconnectTimer::stop_and_join`'s doc comment.
    timer.stop_and_join();

    let stalled = stalled_job.is_some();
    let terminal = terminal_error.is_some();

    // Verify (spec: "every transferred file SHALL be verified by sha256
    // against its source") only when the workload loop itself did not
    // already FAIL — a stalled or terminal-error run never reaches a state
    // worth reading back (this module's doc comment: verify is its own
    // phase, distinct from transfer).
    let mut verified_ok = vec![false; params.slot_count];
    let mut verify_error: Option<String> = None;
    if !stalled && !terminal {
        for slot in 0..params.slot_count {
            let Some(expected_hash) = last_good_cycle_hash[slot] else {
                continue;
            };
            let name = slot_name(slot);
            let target = vp(&format!("/remote/{name}"))?;
            match vfs.read(&target).and_then(|mut h| h.read_to_end()) {
                Ok(bytes) => {
                    verified_ok[slot] = sha256_bytes(&bytes) == expected_hash;
                }
                Err(err) => {
                    verify_error.get_or_insert_with(|| format!("reading `{name}` back: {err}"));
                }
            }
        }
    }

    let mismatches = verified_ok.iter().filter(|&&ok| !ok).count() as f64;
    let hash_mismatch_metric = ScenarioMetric {
        name: "remote-transfer-hash-mismatches".to_owned(),
        measured: mismatches,
        budget: 0.0,
        unit: "files".to_owned(),
        direction: MetricDirection::AtMost,
    };
    let stalled_metric = ScenarioMetric {
        name: "remote-transfer-stalled-jobs".to_owned(),
        measured: if stalled { 1.0 } else { 0.0 },
        budget: 0.0,
        unit: "jobs".to_owned(),
        direction: MetricDirection::AtMost,
    };
    let terminal_error_metric = ScenarioMetric {
        name: "remote-transfer-terminal-errors".to_owned(),
        measured: if terminal { 1.0 } else { 0.0 },
        budget: 0.0,
        unit: "errors".to_owned(),
        direction: MetricDirection::AtMost,
    };

    let metrics = vec![hash_mismatch_metric, stalled_metric, terminal_error_metric];
    let outcome = if metrics.iter().any(|m| m.exceeds_budget(ctx.multiplier)) {
        ScenarioOutcome::Fail
    } else {
        ScenarioOutcome::Pass
    };

    let mut note = format!(
        "duration {duration:?} (elapsed {elapsed:?}); {slots} slot(s) x {payload} bytes; \
         cycles completed {cycles_completed}; bytes transferred {bytes_transferred}; \
         disconnects forced {disconnects_forced}; reconnects observed {reconnects_observed}; \
         transient (reconnect-classified) errors {transient_errors}",
        duration = params.duration,
        elapsed = start.elapsed(),
        slots = params.slot_count,
        payload = params.payload_bytes,
    );
    if let Some(job_id) = &stalled_job {
        note.push_str(&format!(
            "; STALLED: {job_id} showed no progress within the {:?} progress deadline after \
             a forced reconnect (phase: transfer)",
            params.progress_deadline
        ));
    }
    if let Some(msg) = &terminal_error {
        note.push_str(&format!("; TERMINAL QUEUE ERROR (phase: transfer): {msg}"));
    }
    if let Some(msg) = &verify_error {
        note.push_str(&format!("; VERIFY FAILED (phase: verify): {msg}"));
    }
    if mismatches > 0.0 {
        let bad: Vec<String> = verified_ok
            .iter()
            .enumerate()
            .filter(|(_, ok)| !**ok)
            .map(|(slot, _)| slot_name(slot))
            .collect();
        note.push_str(&format!(
            "; hash mismatch (phase: verify) at: {}",
            bad.join(", ")
        ));
    }

    Ok(ScenarioRun {
        outcome,
        metrics,
        note: Some(note),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // -- payload_bytes --

    #[test]
    fn payload_bytes_is_stable_across_calls() {
        let a = payload_bytes(PAYLOAD_SEED, 2, 5, 128);
        let b = payload_bytes(PAYLOAD_SEED, 2, 5, 128);
        assert_eq!(
            a, b,
            "the same (slot, cycle) must always regenerate identically"
        );
        assert_eq!(a.len(), 128);
    }

    #[test]
    fn payload_bytes_differs_across_cycles_for_the_same_slot() {
        let cycle1 = payload_bytes(PAYLOAD_SEED, 0, 1, 64);
        let cycle2 = payload_bytes(PAYLOAD_SEED, 0, 2, 64);
        assert_ne!(
            cycle1, cycle2,
            "payload cycling must actually change bytes between cycles for the same slot"
        );
    }

    #[test]
    fn payload_bytes_differs_across_slots_for_the_same_cycle() {
        let slot0 = payload_bytes(PAYLOAD_SEED, 0, 1, 64);
        let slot1 = payload_bytes(PAYLOAD_SEED, 1, 1, 64);
        assert_ne!(
            slot0, slot1,
            "distinct slots in the same cycle must not share content"
        );
    }

    #[test]
    fn payload_bytes_respects_the_requested_size_not_a_multiple_of_eight() {
        let bytes = payload_bytes(PAYLOAD_SEED, 0, 1, 13);
        assert_eq!(
            bytes.len(),
            13,
            "size must be exact, not rounded up to a word boundary"
        );
    }

    // -- is_stalled --

    #[test]
    fn is_stalled_false_at_exactly_the_deadline() {
        assert!(
            !is_stalled(Duration::from_millis(100), Duration::from_millis(100)),
            "exactly at the deadline must not yet be a stall"
        );
    }

    #[test]
    fn is_stalled_true_one_tick_past_the_deadline() {
        assert!(is_stalled(
            Duration::from_millis(101),
            Duration::from_millis(100)
        ));
    }

    #[test]
    fn is_stalled_false_well_within_the_deadline() {
        assert!(!is_stalled(
            Duration::from_millis(1),
            Duration::from_millis(100)
        ));
    }

    // -- classify_item_failure --

    /// Table-driven, mirroring
    /// `quickthorn_vfs::sftp_conn::tests::is_reconnectable_classifies_disconnect_
    /// vs_ordinary_errors`'s shape but answering this module's different
    /// question (connectivity-caused vs. a genuine bug) — see this module's
    /// doc comment for why the two classifiers differ on the
    /// exhausted-backoff wording.
    #[test]
    fn classify_item_failure_table() {
        let cases: &[(&str, VfsError, FailureClass)] = &[
            (
                "connection reset",
                VfsError::Io {
                    message: "/f.bin: I/O: Connection reset by peer".to_owned(),
                },
                FailureClass::Transient,
            ),
            (
                "broken pipe",
                VfsError::Io {
                    message: "/f.bin: I/O: Broken pipe".to_owned(),
                },
                FailureClass::Transient,
            ),
            (
                "exhausted reconnect backoff (Other, connect failed wording)",
                VfsError::Other {
                    message: "SFTP TCP/SSH connect failed: timed out".to_owned(),
                },
                FailureClass::Transient,
            ),
            (
                "session not connected",
                VfsError::Io {
                    message: "SFTP session is not connected".to_owned(),
                },
                FailureClass::Transient,
            ),
            (
                "not found",
                VfsError::NotFound {
                    path: "/missing.txt".to_owned(),
                },
                FailureClass::Terminal,
            ),
            (
                "permission denied",
                VfsError::Io {
                    message: "/secret.txt: permission denied".to_owned(),
                },
                FailureClass::Terminal,
            ),
            (
                "host key untrusted",
                VfsError::HostKeyUntrusted {
                    host: "127.0.0.1".to_owned(),
                    port: 22,
                    algorithm: "ssh-ed25519".to_owned(),
                    fingerprint: "SHA256:test".to_owned(),
                },
                FailureClass::Terminal,
            ),
            (
                "an unrelated Other message",
                VfsError::Other {
                    message: "something else entirely went wrong".to_owned(),
                },
                FailureClass::Terminal,
            ),
        ];
        for (label, err, want) in cases {
            assert_eq!(
                classify_item_failure(err),
                *want,
                "case `{label}`: err={err:?}"
            );
        }
    }

    // -- env knobs --

    #[test]
    fn parse_positive_u64_env_unset_positive_zero_and_non_numeric() {
        const VAR: &str = "QUICKTHORN_SOAK_REMOTE_TRANSFER_TEST_PARSE_PROBE";
        std::env::remove_var(VAR);
        assert_eq!(parse_positive_u64_env(VAR).expect("unset must parse"), None);

        std::env::set_var(VAR, "42");
        assert_eq!(
            parse_positive_u64_env(VAR).expect("positive parses"),
            Some(42)
        );

        std::env::set_var(VAR, "0");
        assert!(
            parse_positive_u64_env(VAR).is_err(),
            "zero must be rejected"
        );

        std::env::set_var(VAR, "not-a-number");
        assert!(
            parse_positive_u64_env(VAR).is_err(),
            "non-numeric must be a typed error"
        );

        std::env::remove_var(VAR);
    }

    #[test]
    fn apply_micro_overrides_unset_then_every_knob_applied() {
        let knob_vars = [
            MICRO_DURATION_MS_ENV,
            MICRO_PAYLOAD_BYTES_ENV,
            MICRO_SLOT_COUNT_ENV,
            MICRO_DISCONNECT_INTERVAL_MICROS_ENV,
            MICRO_PROGRESS_DEADLINE_MS_ENV,
        ];
        for var in knob_vars {
            std::env::remove_var(var);
        }

        let mut params = params_for(SoakProfile::Smoke).expect("smoke params");
        let before = params;
        apply_micro_overrides(&mut params).expect("no env vars set must not error");
        assert_eq!(params, before, "unset knobs must not perturb defaults");

        std::env::set_var(MICRO_DURATION_MS_ENV, "500");
        std::env::set_var(MICRO_PAYLOAD_BYTES_ENV, "1024");
        std::env::set_var(MICRO_SLOT_COUNT_ENV, "2");
        std::env::set_var(MICRO_DISCONNECT_INTERVAL_MICROS_ENV, "50000");
        std::env::set_var(MICRO_PROGRESS_DEADLINE_MS_ENV, "300");

        apply_micro_overrides(&mut params).expect("valid overrides must apply");

        assert_eq!(params.duration, Duration::from_millis(500));
        assert_eq!(params.payload_bytes, 1024);
        assert_eq!(params.slot_count, 2);
        assert_eq!(params.disconnect_interval, Duration::from_micros(50000));
        assert_eq!(params.progress_deadline, Duration::from_millis(300));

        for var in knob_vars {
            std::env::remove_var(var);
        }
    }

    #[test]
    fn full_duration_override_unset_positive_and_zero() {
        std::env::remove_var(DURATION_SECS_ENV);
        assert_eq!(
            full_duration_override().expect("unset must parse"),
            None,
            "unset must be None, not a fallback default -- the default lives in params_for"
        );

        std::env::set_var(DURATION_SECS_ENV, "10");
        assert_eq!(
            full_duration_override().expect("positive parses"),
            Some(Duration::from_secs(10))
        );

        std::env::set_var(DURATION_SECS_ENV, "0");
        assert!(
            full_duration_override().is_err(),
            "zero seconds must be rejected"
        );

        std::env::remove_var(DURATION_SECS_ENV);
    }

    #[test]
    fn params_for_full_defaults_to_two_hours_without_the_env_var() {
        std::env::remove_var(DURATION_SECS_ENV);
        let params = params_for(SoakProfile::Full).expect("full params");
        assert_eq!(params.duration, DEFAULT_FULL_DURATION);
    }

    #[test]
    fn params_for_smoke_and_full_share_slot_count_and_only_scale_time_and_bytes() {
        let smoke = params_for(SoakProfile::Smoke).expect("smoke params");
        let full = params_for(SoakProfile::Full).expect("full params");
        assert_eq!(
            smoke.slot_count, full.slot_count,
            "profiles select scale, not code -- both profiles evaluate the identical set size"
        );
        assert!(full.duration > smoke.duration);
    }

    // -- projected_requirement --

    #[test]
    fn projected_requirement_scales_with_slot_count_and_payload_size() {
        let small = projected_requirement(&RemoteTransferParams {
            duration: Duration::from_secs(1),
            slot_count: 1,
            payload_bytes: 1024,
            disconnect_interval: Duration::from_secs(1),
            progress_deadline: Duration::from_secs(1),
        });
        let large = projected_requirement(&RemoteTransferParams {
            duration: Duration::from_secs(1),
            slot_count: 4,
            payload_bytes: 1024 * 1024,
            disconnect_interval: Duration::from_secs(1),
            progress_deadline: Duration::from_secs(1),
        });
        assert!(large.bytes > small.bytes);
        assert!(large.inodes > small.inodes);
    }
}
