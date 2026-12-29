//! The fault *scheduler* for [`FakeVfs`](super::FakeVfs).
//!
//! A fault is not a flag on a path; it is a **rule** that says which
//! operation on which path fails, *when* it starts failing, and what failing
//! means. `ARCHITECTURE.md` §8.1 asks for "`EACCES` on the third write,
//! `ENOSPC` at byte 1 GB, latency spikes, torn/partial writes", and an
//! operation that fails before doing anything exercises far less than one
//! that fails halfway — halfway is where rollback bugs live.
//!
//! # Shape
//!
//! ```text
//! FaultRule = effect  ×  target(op kind, scope)  ×  trigger
//!
//! effect  : Fail(VfsError) | ShortWrite(cap) | Delay(Duration) | Hang | Abandon
//! scope   : one path | the Nth path this op kind touches | any path
//! trigger : after N calls | after N bytes
//! ```
//!
//! "The second write of the fourth file" is
//! `FaultRule::fail(OpKind::WriteChunk, err).on_nth_path(4).after_calls(1)`.
//!
//! # Listing deadlines
//!
//! [`FaultRule::delay`] on [`OpKind::List`] charges [`FakeVfs::clock`](super::FakeVfs::clock)
//! (nothing sleeps). [`FaultRule::hang`] blocks the call until the test
//! [`HangGate::release`]s — use hang when a [`quickthorn_core::ListingSession`] must
//! observe Slow then timeout: share `vfs.clock()` with
//! `ListingSession::open_with_deadlines`, hang `list`, advance the clock past
//! thresholds, then release. A pure delay that returns entries immediately
//! after charging races the first-batch land and often never trips
//! first-batch timeout.
//!
//! # Determinism
//!
//! Rules live in a [`Vec`] and are evaluated in insertion order; the
//! first-seen path order behind [`Scope::NthPath`] is a [`Vec`] too. Nothing
//! here iterates a hash-ordered collection, because a crash-safety suite that
//! fires at a different point on a different run gets re-run until green and
//! then ignored.
//!
//! # Consumption
//!
//! Every rule counts the calls it saw and the times its effect was applied.
//! [`FaultSchedule::reports`] surfaces both, so a test can assert a fault
//! *fired* — a schedule that silently never matched (wrong path spelling,
//! wrong operation kind) otherwise looks exactly like a passing test.
//!
//! # Crash simulation
//!
//! [`Effect::Abandon`] is the crash substrate: it reuses the same (path,
//! occurrence, byte offset) addressing as every other effect and differs in
//! what it asks the sink to do — die rather than fail. The distinction is not
//! cosmetic, and [`ChunkOutcome`] spells it out: a *failure* leaves the handle
//! live, so a caller can still `finish()` and publish what landed; an
//! *abandonment* kills it, so nothing can publish afterwards.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use quickthorn_vfs::{VPath, VfsError};

use super::util::lock_or_recover;
use crate::clock::TestClock;

/// The operation a fault targets.
///
/// [`Self::Write`] is *opening* a write handle; [`Self::WriteChunk`] is one
/// `WriteSink::write_chunk` on an open one. They are separate because
/// "fail the third file" and "fail the third chunk of one file" are different
/// tests, and a copy engine can lose data to either.
///
/// `watch` has no variant: the fake's watch feed is already fully scripted by
/// [`WatchScript`](super::WatchScript), so a second mechanism would be two
/// ways to say one thing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum OpKind {
    List,
    Metadata,
    /// Sampling the final node without consulting a link target.
    MetadataNoFollow,
    Read,
    /// Reading at most the caller's limit plus one from a regular file.
    ReadBoundedNoFollow,
    /// Opening a write handle (`VfsProvider::write`).
    Write,
    /// One chunk offered to an open write handle.
    WriteChunk,
    /// Opening a reader for a staged write, before it can publish.
    StagedReadback,
    Mkdir,
    CreateLink,
    RemoveLink,
    Delete,
    /// Moving an existing destination into an exact journal-owned backup.
    StashUndoBackup,
    /// Removing one exact journal-owned overwrite backup.
    DiscardUndoBackup,
    /// Guarded replacement reversal after quarantining the current result.
    RestoreBackupAfterStash,
    /// Guarded replacement reversal after publishing the prior backup.
    RestoreBackupAfterPublish,
    /// Keyed on the *source* path, which is the one that must exist.
    Rename,
    /// Publishing a write handle that asked for
    /// [`no_replace`](quickthorn_vfs::WriteOptions::no_replace) — the moment
    /// `finish` would make the destination observable. Consulted only for
    /// such handles, so a rule here never disturbs a replacing publish. A
    /// failing rule discards the staged bytes, as a refused no-replace publish
    /// does.
    NoReplacePublish,
    /// Updating node timestamps, Windows flags, or POSIX mode bits.
    SetAttributes,
}

impl fmt::Display for OpKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::List => "list",
            Self::Metadata => "metadata",
            Self::MetadataNoFollow => "metadata_no_follow",
            Self::Read => "read",
            Self::ReadBoundedNoFollow => "read_bounded_no_follow",
            Self::Write => "write",
            Self::WriteChunk => "write_chunk",
            Self::StagedReadback => "staged_readback",
            Self::CreateLink => "create_link",
            Self::RemoveLink => "remove_link",
            Self::Mkdir => "mkdir",
            Self::Delete => "delete",
            Self::StashUndoBackup => "stash_undo_backup",
            Self::DiscardUndoBackup => "discard_undo_backup",
            Self::RestoreBackupAfterStash => "restore_backup_after_stash",
            Self::RestoreBackupAfterPublish => "restore_backup_after_publish",
            Self::Rename => "rename",
            Self::NoReplacePublish => "no_replace_publish",
            Self::SetAttributes => "set_attributes",
        };
        f.write_str(name)
    }
}

/// Which paths a rule watches, and therefore which calls it counts.
#[derive(Debug, Clone)]
enum Scope {
    /// Exactly this path.
    Path(VPath),
    /// The *n*th distinct path (1-based) to receive this operation kind,
    /// in first-seen order. This is how a sequence is addressed without
    /// naming the paths in it.
    NthPath(usize),
    /// Every path — a sequence-wide budget ("`ENOSPC` after 1 GB, whichever
    /// file we are on").
    AnyPath,
}

/// When a rule starts applying its effect.
#[derive(Debug, Clone, Copy)]
enum Trigger {
    /// Apply from the call *after* this many matching calls, and on every
    /// matching call thereafter. `AfterCalls(0)` applies from the first.
    ///
    /// A fault does not heal: real media that start returning `EACCES` keep
    /// returning it, and a rule that fired exactly once would silently let a
    /// retrying caller through.
    AfterCalls(u64),
    /// Apply once this many bytes have been accepted by matching chunk
    /// writes. Bytes are only ever counted for [`OpKind::WriteChunk`], so a
    /// byte trigger on any other operation never fires — and shows up as
    /// unfired in [`FaultSchedule::reports`] rather than passing silently.
    AfterBytes(u64),
}

/// What a rule does once it applies.
#[derive(Debug, Clone)]
enum Effect {
    /// Return this typed error instead of performing the operation.
    Fail(VfsError),
    /// Accept at most this many bytes of whatever is offered, **without** an
    /// error — the caller re-offers the remainder, and a caller that ignores
    /// the accepted count silently loses the difference.
    ///
    /// A cap of zero still accepts one byte: a sink that accepts nothing would
    /// spin `WriteHandle::write_all` forever, which the trait forbids and
    /// `WriteHandle::write` rejects with a typed error — a short write that
    /// tripped that guard would arrive as a *failure*, not a short write.
    ///
    /// That floor is enforced in exactly one place, at the accept site in
    /// [`FaultSchedule::before_chunk`]. A second clamp here would mask it and
    /// neither would be provable: break either alone and every test still
    /// passes.
    ShortWrite(usize),
    /// Charge this much simulated time to the injected [`TestClock`].
    ///
    /// Nothing sleeps: `VfsProvider` is synchronous and the engine owns the
    /// threads (ADR-0005), so a delay that blocked would burn wall-clock time
    /// on every runner. Time in this harness moves only when something steps
    /// `TestClock` — the test, or this effect.
    Delay(Duration),
    /// Block the matching call until the paired [`HangGate`] is released.
    ///
    /// Unlike [`Self::Delay`], this *does* wait on the caller thread — that is
    /// the point: model a hung network `list` so a listing session can advance
    /// an injected clock and observe Slow / timeout while the call is still
    /// outstanding. The gate is the only sleep in the harness; simulated time
    /// still never moves unless something steps the clock.
    Hang(HangGate),
    /// Before the matching call runs, another writer creates a file at
    /// `path` holding `content` — **once**, on the first call that triggers.
    ///
    /// Not a failure of the call itself: the call then proceeds against the
    /// changed medium. This is how a test puts an entry where a job planned
    /// against a free destination, at a chosen point in the job's execution,
    /// without a second thread racing it. One-shot, unlike every failing
    /// effect: a second writer arriving at every retry would be a different
    /// scenario, and a job that resolves the collision and copies again must
    /// be able to finish.
    Occupy { path: VPath, content: Vec<u8> },
    /// Flip one bit at this offset before opening the staged reader.
    CorruptStagedByte(usize),
    /// Kill the write handle where it stands: discard everything staged and
    /// refuse every later call on it, including `finish`.
    ///
    /// This is what separates a simulated crash from a scheduled failure. A
    /// [`Self::Fail`] leaves the handle live — the caller may still publish
    /// the bytes that landed, which is exactly what a process that survived
    /// an `ENOSPC` would do. A crashed process publishes nothing, ever, and a
    /// substrate that could not express that difference would let a test
    /// assert "the destination is absent" without ever proving the handle
    /// was actually dead.
    Abandon,
}

/// Shared release handle for [`FaultRule::hang`].
///
/// Clone freely — every clone watches the same gate. Typical flow:
/// schedule a hang rule, open the session, [`Self::wait_until_entered`],
/// advance the shared clock, then [`Self::release`].
#[derive(Debug, Clone)]
pub struct HangGate {
    inner: Arc<HangInner>,
}

#[derive(Debug)]
struct HangInner {
    released: Mutex<bool>,
    changed: Condvar,
    entered: AtomicBool,
    /// Calls blocked on the gate right now.
    waiting: AtomicUsize,
}

impl HangGate {
    /// Create a closed gate (calls block until [`Self::release`]).
    pub fn new() -> Self {
        Self {
            inner: Arc::new(HangInner {
                released: Mutex::new(false),
                changed: Condvar::new(),
                entered: AtomicBool::new(false),
                waiting: AtomicUsize::new(0),
            }),
        }
    }

    /// Poll until a hang effect has entered the wait, or `timeout` elapses.
    pub fn wait_until_entered(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while !self.inner.entered.load(Ordering::SeqCst) {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::yield_now();
            std::thread::sleep(Duration::from_millis(1));
        }
        true
    }

    /// Poll until at least `count` calls are blocked on this gate *at the
    /// same time*, or `timeout` elapses.
    ///
    /// The concurrency probe: a caller that runs its calls one after another
    /// never has more than one blocked here, so this returns `false` for it
    /// rather than passing on a count that accumulated over time.
    pub fn wait_until_waiting(&self, count: usize, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while self.inner.waiting.load(Ordering::SeqCst) < count {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::yield_now();
            std::thread::sleep(Duration::from_millis(1));
        }
        true
    }

    /// How many calls are blocked on this gate right now.
    pub fn waiting(&self) -> usize {
        self.inner.waiting.load(Ordering::SeqCst)
    }

    /// Unblock every waiter. Idempotent.
    pub fn release(&self) {
        *lock_or_recover(&self.inner.released) = true;
        self.inner.changed.notify_all();
    }

    pub(crate) fn await_release(&self) {
        self.inner.entered.store(true, Ordering::SeqCst);
        let mut released = lock_or_recover(&self.inner.released);
        if !*released {
            self.inner.waiting.fetch_add(1, Ordering::SeqCst);
            while !*released {
                released = self
                    .inner
                    .changed
                    .wait(released)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
            self.inner.waiting.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

impl Default for HangGate {
    fn default() -> Self {
        Self::new()
    }
}

/// A rule outcome that ends the chunk without accepting a byte.
///
/// Carried out of the evaluation loop with the index of the rule that
/// produced it, so the "first rule in insertion order wins" tie-break stays
/// total across both terminal effects rather than each having its own slot
/// and an ad-hoc comparison between them.
enum Terminal {
    Fail(VfsError),
    Abandon,
}

/// One scheduled fault: an effect, a target, and a firing point.
///
/// Constructed effect-first so a rule without an effect cannot exist — a
/// schedule that accepts a description and never does anything is the one
/// outcome that would make every fault test pass vacuously.
#[derive(Debug, Clone)]
pub struct FaultRule {
    op: OpKind,
    scope: Scope,
    trigger: Trigger,
    effect: Effect,
    /// Distinct paths seen for this op kind, in first-seen order. Only
    /// populated (and only meaningful) for [`Scope::NthPath`].
    seen_paths: Vec<VPath>,
    calls_seen: u64,
    bytes_seen: u64,
    fired: u64,
}

impl FaultRule {
    fn new(op: OpKind, effect: Effect) -> Self {
        Self {
            op,
            scope: Scope::AnyPath,
            trigger: Trigger::AfterCalls(0),
            effect,
            seen_paths: Vec::new(),
            calls_seen: 0,
            bytes_seen: 0,
            fired: 0,
        }
    }

    /// Fail `op` with `err`, on any path, from the first call.
    pub fn fail(op: OpKind, err: VfsError) -> Self {
        Self::new(op, Effect::Fail(err))
    }

    /// Flip the low bit of the staged byte at `offset` on the first
    /// matching read-back. A retry stages fresh bytes.
    pub fn corrupt_staged_byte(offset: usize) -> Self {
        Self::new(OpKind::StagedReadback, Effect::CorruptStagedByte(offset))
    }

    /// Accept at most `cap` bytes per chunk offered, without an error.
    ///
    /// Always targets [`OpKind::WriteChunk`]: a short accept is only
    /// expressible where bytes are offered.
    pub fn short_write(cap: usize) -> Self {
        Self::new(OpKind::WriteChunk, Effect::ShortWrite(cap))
    }

    /// Charge `delay` of simulated time to the injected clock each time `op`
    /// runs.
    ///
    /// Nothing sleeps. `VfsProvider` is synchronous and the engine owns the
    /// threads (ADR-0005), so a delay that blocked would burn wall-clock time
    /// on every runner. Time here moves only when something steps
    /// [`FakeVfs::clock`](super::FakeVfs::clock) — the test, or this effect.
    pub fn delay(op: OpKind, delay: Duration) -> Self {
        Self::new(op, Effect::Delay(delay))
    }

    /// Before the first triggering `op` call, create a file at `occupant`
    /// holding `content`, then let the call proceed. See [`Effect::Occupy`].
    ///
    /// Only whole-call operations consult it; aimed at
    /// [`OpKind::WriteChunk`] it never fires and shows up in
    /// [`FakeVfs::unfired_faults`](super::FakeVfs::unfired_faults).
    pub fn occupy(op: OpKind, occupant: &VPath, content: impl Into<Vec<u8>>) -> Self {
        Self::new(
            op,
            Effect::Occupy {
                path: occupant.clone(),
                content: content.into(),
            },
        )
    }

    /// Block matching calls until the returned [`HangGate`] is released.
    ///
    /// For listing-deadline tests: hang `list`, share [`FakeVfs::clock`](super::FakeVfs::clock)
    /// with the session, advance past slow / first-batch thresholds, then
    /// release. See module docs.
    pub fn hang(op: OpKind) -> (Self, HangGate) {
        let gate = HangGate::new();
        (Self::new(op, Effect::Hang(gate.clone())), gate)
    }

    /// Simulate a process that died mid-write: discard everything staged and
    /// refuse every later call on the handle, `finish` included.
    ///
    /// This is what separates a simulated crash from a scheduled failure.
    /// [`Self::fail`] leaves the handle live — the caller may still publish
    /// the bytes that landed, which is exactly what a process that survived
    /// an `ENOSPC` would do. A crashed process publishes nothing, ever, and a
    /// test asserting only "the destination is absent" would pass for both.
    ///
    /// Always targets [`OpKind::WriteChunk`], so the firing point is
    /// addressed the same way a failure is — `.after_bytes(n)` for "the
    /// process died at byte n", `.after_calls(n)` for "on the n+1th chunk".
    /// There is deliberately no way to abandon at handle-open: a handle that
    /// never accepted a byte has nothing to abandon, and `write` failing is
    /// already expressible as [`Self::fail`].
    pub fn abandon() -> Self {
        Self::new(OpKind::WriteChunk, Effect::Abandon)
    }

    /// Narrow the rule to one path.
    #[must_use]
    pub fn on_path(mut self, path: &VPath) -> Self {
        self.scope = Scope::Path(path.clone());
        self
    }

    /// Narrow the rule to the `n`th distinct path (1-based) this operation
    /// kind touches, in first-seen order.
    #[must_use]
    pub fn on_nth_path(mut self, n: usize) -> Self {
        self.scope = Scope::NthPath(n);
        self
    }

    /// Let this many matching calls through first.
    #[must_use]
    pub fn after_calls(mut self, calls: u64) -> Self {
        self.trigger = Trigger::AfterCalls(calls);
        self
    }

    /// Let this many bytes be accepted first.
    ///
    /// Bytes are only ever counted for [`OpKind::WriteChunk`], so a byte
    /// trigger on any other operation never fires — and shows up in
    /// [`FakeVfs::unfired_faults`](super::FakeVfs::unfired_faults) rather than
    /// passing silently.
    #[must_use]
    pub fn after_bytes(mut self, bytes: u64) -> Self {
        self.trigger = Trigger::AfterBytes(bytes);
        self
    }

    /// Does this rule watch `op` on `path`? Advances first-seen path order
    /// for [`Scope::NthPath`], which is why it takes `&mut self`.
    fn matches(&mut self, op: OpKind, path: &VPath) -> bool {
        if self.op != op {
            return false;
        }
        match &self.scope {
            Scope::Path(target) => target == path,
            Scope::AnyPath => true,
            Scope::NthPath(n) => {
                if !self.seen_paths.iter().any(|seen| seen == path) {
                    self.seen_paths.push(path.clone());
                }
                self.seen_paths
                    .get(n.saturating_sub(1))
                    .is_some_and(|nth| nth == path)
            }
        }
    }

    /// Whether a call-triggered rule applies now. Call *after* incrementing
    /// `calls_seen`.
    fn call_triggered(&self) -> bool {
        match self.trigger {
            Trigger::AfterCalls(n) => self.calls_seen > n,
            // Byte budgets are spent by chunk writes, never by whole calls.
            Trigger::AfterBytes(_) => false,
        }
    }

    fn describe(&self) -> String {
        let effect = match &self.effect {
            Effect::Fail(err) => format!("fail with {err:?}"),
            Effect::ShortWrite(cap) => format!("accept at most {cap} bytes of"),
            Effect::Delay(d) => format!("charge {d:?} to the clock on"),
            Effect::Hang(_) => "hang".to_owned(),
            Effect::Abandon => "abandon the handle during".to_owned(),
            Effect::Occupy { path, .. } => format!("create {} before", path.display()),
            Effect::CorruptStagedByte(offset) => format!("corrupt byte {offset} before"),
        };
        let scope = match &self.scope {
            Scope::Path(path) => path.display(),
            Scope::NthPath(n) => format!("path #{n}"),
            Scope::AnyPath => "any path".to_owned(),
        };
        let trigger = match self.trigger {
            Trigger::AfterCalls(0) => String::new(),
            Trigger::AfterCalls(n) => format!(" after {n} calls"),
            Trigger::AfterBytes(n) => format!(" after {n} bytes"),
        };
        format!("{effect} {} on {scope}{trigger}", self.op)
    }
}

/// What one scheduled fault has seen and done.
///
/// `fired == 0` means the rule never matched anything — the failure mode this
/// report exists to make loud.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FaultReport {
    /// Human-readable rendering of the rule, so an assertion message names
    /// the target that was never hit.
    pub rule: String,
    /// How many times the effect was actually applied.
    pub fired: u64,
    /// How many matching calls the rule saw.
    pub calls_seen: u64,
    /// How many bytes matching chunk writes accepted.
    pub bytes_seen: u64,
}

impl fmt::Display for FaultReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "[{}] fired {}× over {} calls / {} bytes",
            self.rule, self.fired, self.calls_seen, self.bytes_seen
        )
    }
}

/// Outcome of consulting the schedule before a whole-call operation.
pub(crate) enum CallOutcome {
    Proceed(Vec<usize>),
    Fail(VfsError),
}

/// Outcome of consulting the schedule before accepting a chunk of bytes.
pub(crate) enum ChunkOutcome {
    /// Accept exactly this many bytes of what was offered. Never zero.
    Accept(usize),
    /// Return this error, leaving the handle live — the caller may still
    /// `finish` and publish the bytes that landed before it.
    Fail(VfsError),
    /// Die: discard what was staged and refuse everything afterwards. See
    /// [`Effect::Abandon`] for why this is not a [`Self::Fail`].
    Abandon,
}

/// The scheduled faults, in insertion order.
#[derive(Debug)]
pub(crate) struct FaultSchedule {
    rules: Vec<FaultRule>,
    /// Attempted operations, independent of whether any rule matches or fails.
    calls: BTreeMap<OpKind, u64>,
    /// The one clock this harness has. Injected delays are charged to it.
    clock: TestClock,
    /// Files [`Effect::Occupy`] rules asked for, not yet created. The
    /// provider drains them right after consulting the schedule.
    occupants: Vec<(VPath, Vec<u8>)>,
}

impl FaultSchedule {
    pub(crate) fn new(clock: TestClock) -> Self {
        Self {
            rules: Vec::new(),
            calls: BTreeMap::new(),
            clock,
            occupants: Vec::new(),
        }
    }

    /// Entries that triggered [`Effect::Occupy`] rules want created, in rule
    /// order. Emptied by the call.
    pub(crate) fn take_occupants(&mut self) -> Vec<(VPath, Vec<u8>)> {
        std::mem::take(&mut self.occupants)
    }

    pub(crate) fn push(&mut self, rule: FaultRule) {
        self.rules.push(rule);
    }

    pub(crate) fn clear_rules(&mut self) {
        self.rules.clear();
    }

    pub(crate) fn call_count(&self, op: OpKind) -> u64 {
        self.calls.get(&op).copied().unwrap_or(0)
    }

    pub(crate) fn reports(&self) -> Vec<FaultReport> {
        self.rules
            .iter()
            .map(|rule| FaultReport {
                rule: rule.describe(),
                fired: rule.fired,
                calls_seen: rule.calls_seen,
                bytes_seen: rule.bytes_seen,
            })
            .collect()
    }

    /// Consult the schedule before a whole-call operation.
    ///
    /// Every rule watching this event advances its own counter; the first
    /// triggered failure (in insertion order) decides the outcome, and
    /// delays accumulate regardless — a slow operation that then fails is one
    /// scenario, not two. A triggered hang is *returned*, not waited on: the
    /// caller ([`super::consult`]) releases the schedule lock and then blocks
    /// on the gate after counters/delays are applied and before the outcome
    /// returns, so the call stays outstanding while the test advances a
    /// shared clock — and every other call on the instance stays free to run,
    /// which is what lets a test hold several concurrent calls inside the
    /// provider at once ([`HangGate::wait_until_waiting`]).
    pub(crate) fn before_call(
        &mut self,
        op: OpKind,
        path: &VPath,
    ) -> (CallOutcome, Option<HangGate>) {
        *self.calls.entry(op).or_default() += 1;
        // The error travels with the index rather than being looked up again
        // afterwards: a second lookup needs a catch-all arm for variants that
        // cannot reach it, and that arm would silently *proceed* the day a new
        // failing effect is added.
        let mut failure: Option<(usize, VfsError)> = None;
        let mut corruptions = Vec::new();
        let mut delay = Duration::ZERO;
        let mut hang: Option<HangGate> = None;

        for (index, rule) in self.rules.iter_mut().enumerate() {
            if !rule.matches(op, path) {
                continue;
            }
            rule.calls_seen += 1;
            if !rule.call_triggered() {
                continue;
            }
            match &rule.effect {
                Effect::Fail(err) => failure = failure.or_else(|| Some((index, err.clone()))),
                Effect::Delay(d) => {
                    delay += *d;
                    rule.fired += 1;
                }
                Effect::Hang(gate) => {
                    hang = hang.or_else(|| Some(gate.clone()));
                    rule.fired += 1;
                }
                // Neither has anything to act on in a whole call: only a chunk
                // write has bytes to shorten, and only an open write handle
                // can be abandoned. `FaultRule::{short_write,abandon}` both
                // pin themselves to `OpKind::WriteChunk`, so a rule reaching
                // here with either effect never matched what it was aimed at
                // and shows up unfired.
                Effect::ShortWrite(_) | Effect::Abandon => {}
                Effect::CorruptStagedByte(offset) => {
                    if rule.fired == 0 {
                        corruptions.push((index, *offset));
                    }
                }
                Effect::Occupy { path, content } => {
                    if rule.fired == 0 {
                        self.occupants.push((path.clone(), content.clone()));
                        rule.fired += 1;
                    }
                }
            }
        }

        self.charge(delay);

        let outcome = match failure {
            Some((index, err)) => {
                self.rules[index].fired += 1;
                CallOutcome::Fail(err)
            }
            None => CallOutcome::Proceed(
                corruptions
                    .into_iter()
                    .map(|(index, offset)| {
                        self.rules[index].fired += 1;
                        offset
                    })
                    .collect(),
            ),
        };
        (outcome, hang)
    }

    /// Consult the schedule before accepting `offered` bytes for `dest`.
    ///
    /// A byte budget both *caps* the accept that would cross it and *fires*
    /// on the call after it is spent, which is what "accepts N bytes and then
    /// returns the scheduled typed error" means — and equally what "the
    /// process died at byte N" means for [`Effect::Abandon`], which is
    /// addressed identically.
    pub(crate) fn before_chunk(&mut self, dest: &VPath, offered: usize) -> ChunkOutcome {
        *self.calls.entry(OpKind::WriteChunk).or_default() += 1;
        let mut matched: Vec<usize> = Vec::new();
        let mut shortened: Vec<usize> = Vec::new();
        // Carried, not looked up again — see [`Self::before_call`].
        let mut terminal: Option<(usize, Terminal)> = None;
        let mut cap = offered;
        let mut delay = Duration::ZERO;
        let mut hang: Option<HangGate> = None;

        for (index, rule) in self.rules.iter_mut().enumerate() {
            if !rule.matches(OpKind::WriteChunk, dest) {
                continue;
            }
            rule.calls_seen += 1;
            matched.push(index);

            let triggered = match rule.trigger {
                Trigger::AfterCalls(n) => rule.calls_seen > n,
                Trigger::AfterBytes(n) => {
                    let remaining = n.saturating_sub(rule.bytes_seen);
                    if remaining == 0 {
                        true
                    } else {
                        // Stop exactly on the budget, so the failure lands on
                        // the next call with N bytes accepted, not N ± chunk.
                        cap = cap.min(usize::try_from(remaining).unwrap_or(usize::MAX));
                        false
                    }
                }
            };
            if !triggered {
                continue;
            }
            match &rule.effect {
                Effect::Fail(err) => {
                    terminal = terminal.or_else(|| Some((index, Terminal::Fail(err.clone()))));
                }
                Effect::Abandon => {
                    terminal = terminal.or(Some((index, Terminal::Abandon)));
                }
                Effect::ShortWrite(c) => {
                    cap = cap.min(*c);
                    shortened.push(index);
                }
                Effect::Delay(d) => {
                    delay += *d;
                    rule.fired += 1;
                }
                // Hang on a chunk is legal but uncommon; treat like whole-call hang.
                Effect::Hang(gate) => {
                    hang = hang.or_else(|| Some(gate.clone()));
                    rule.fired += 1;
                }
                // A chunk is not a whole call; the rule stays unfired.
                Effect::Occupy { .. } | Effect::CorruptStagedByte(_) => {}
            }
        }

        self.charge(delay);
        if let Some(gate) = hang {
            gate.await_release();
        }

        if let Some((index, outcome)) = terminal {
            self.rules[index].fired += 1;
            // Nothing was accepted, so no rule's byte counter advances.
            return match outcome {
                Terminal::Fail(err) => ChunkOutcome::Fail(err),
                Terminal::Abandon => ChunkOutcome::Abandon,
            };
        }

        // The single place the accept is floored and capped: `WriteHandle::write`
        // rejects zero and over-accept alike, and a short write must stay a
        // short write. `offered` is never zero — `StagedWriteSink` returns
        // before consulting the schedule — so the clamp bounds stay ordered.
        let accepted = cap.clamp(1, offered);
        for index in matched {
            self.rules[index].bytes_seen += accepted as u64;
        }
        if accepted < offered {
            for index in shortened {
                self.rules[index].fired += 1;
            }
        }
        ChunkOutcome::Accept(accepted)
    }

    fn charge(&self, delay: Duration) {
        if !delay.is_zero() {
            self.clock.advance(delay);
        }
    }
}

/// Phase-1 fault hook, retained as sugar over the schedule.
///
/// `inject(path, Fault::Error(err))` is
/// `FaultRule::fail(OpKind::List, err).on_path(path)` — which is exactly what
/// it has always meant, since `list` was the only operation that consulted
/// it. There is one mechanism, not two.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    /// Cause every `list` of the path to return this typed error.
    Error(VfsError),
}

impl From<Fault> for FaultRule {
    fn from(fault: Fault) -> Self {
        let Fault::Error(err) = fault;
        FaultRule::fail(OpKind::List, err)
    }
}
