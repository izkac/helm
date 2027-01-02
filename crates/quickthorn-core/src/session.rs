//! Streaming enumeration sessions (Task 4.4).
//!
//! [`ListingSession`] is the stateful unit that owns one [`ListingTable`] and
//! streams enumeration into it on a background worker thread, so windowed
//! queries return partial results immediately instead of blocking on
//! provider I/O until the whole directory has been read. This is the type
//! quickthorn-api dispatch (5.2) and quickthorn-cli (6.x) hold onto for `ls`/sort/filter
//! against a directory that may still be enumerating.
//!
//! # Enumeration threads (Task 7.1)
//! Enumeration runs on TWO threads, not one: [`pump_loop`] owns the
//! provider's `ListingStream` and does nothing but forward pulled entries
//! down a channel, and [`batch_loop`] accumulates from that channel into
//! [`BATCH_SIZE`] batches — closing a batch early, after
//! [`BATCH_IDLE_FLUSH`], only when nothing new has arrived. That split
//! is what lets a fast directory batch properly while a stalled provider
//! still surfaces what it has already produced; see [`worker_loop`] for the
//! full argument.
//!
//! # Lock discipline
//! The pump thread never touches the table at all. The batching thread
//! accumulates entries in a local buffer OUTSIDE the lock, and only takes
//! the shared table lock briefly to land one batch
//! ([`ListingTable::insert_batch`], an incremental merge into the sorted
//! view — Task 7.2). Every query method on [`ListingSession`]
//! (`query_window`, `set_sort`, `set_filter`, `clear_filter`, `len`, ...)
//! takes that same lock and nothing else — never provider I/O — so a query
//! can never block behind a slow provider. This is enforced structurally:
//! nothing in this module locks `table` around a `stream.next()` call.
//!
//! # Cancellation / Drop
//! Dropping a [`ListingSession`] sets a shared cancel flag and returns
//! immediately — it does **not** join any worker thread. The workers only
//! hold `Arc`s (no borrow of `Self`), so they keep running independently of
//! the handle. The batching thread notices cancellation within at most
//! [`IDLE_POLL_TICK`] and returns, dropping its `Receiver`; the pump's next
//! `send` then fails and it returns too. A provider whose `next()` blocks
//! indefinitely (e.g. a hung network mount) means the PUMP thread leaks
//! until that call finally returns — that is by design, so `Drop` itself
//! can never hang waiting on provider I/O.
//!
//! # Watch-driven patching (Tasks 4.5 + 4.6)
//! [`ListingSession::open_with_watch`] additionally spawns a second worker
//! ([`watch_worker_loop`]) that consumes the provider's `WatchStream`,
//! debounces under an injected [`Clock`], and patches the table in place —
//! per-event binary-search insert/remove/update
//! ([`ListingTable::insert_sorted`]/[`ListingTable::remove_by_name_sorted`])
//! with a full re-sort fallback ([`ListingTable::apply_patch_batch`]) past
//! [`RESORT_THRESHOLD`] pending changes, or a full re-enumeration
//! ([`rescan`]) on a `Rescan` event. Every applied batch — enumeration or
//! watch-patch — plus every `set_sort`/`set_filter`/`clear_filter` call
//! bumps [`ListingSession::generation`] and sends a minimal
//! [`ListingUpdated`] (`generation`/`total` only, never a re-listing) to
//! whoever's subscribed via [`ListingSession::events`].

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
#[cfg(feature = "soak-diag")]
use std::sync::atomic::{AtomicI64, AtomicUsize};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::OnceLock;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use quickthorn_api::{ApiError, EnumerationPhase as ApiEnumerationPhase, Row, WindowResult};
use quickthorn_vfs::{
    DirEntry, ListOptions, ListingStream, TryRecvResult, VPath, VfsError, VfsName, VfsProvider,
    WatchEvent, WatchEventKind, WatchStream,
};

use crate::clock::{Clock, SystemClock};
use crate::favorite_health::FavoriteFailureEvidence;
pub(crate) type EnumerationTerminal = std::result::Result<(), FavoriteFailureEvidence>;
use crate::error::{CoreError, Result};
use crate::listing::{EntryId, ListingTable, PreparedEntry, SortDirection, SortKey};
use crate::listing_deadline::{EnumerationPhase, ListingDeadlinePolicy};

/// Entries pulled from the provider stream per lock acquisition for the first
/// batch (and for cached refreshes / test sinks): keeps small and slow
/// directories prompt.
const BATCH_SIZE: usize = 1024;

/// Batch size once the first batch has landed and entries are still streaming
/// steadily: cuts table-lock acquisitions on 100k+ folders by 8x while
/// `BATCH_IDLE_FLUSH` / `MAX_BATCH_AGE` still keep slow providers responsive.
const STREAMING_BATCH_SIZE: usize = 8192;

/// Minimum spacing between intermediate `ListingUpdated` notifications during
/// sustained initial streaming (after the first batch). Prevents flooding UI
/// frontends with ~100 invalidations per 100k directory while still giving
/// smooth live progress counts; completion, cancellation, and phase changes
/// always emit immediately.
const STREAMING_EMIT_INTERVAL: Duration = Duration::from_millis(75);

/// How long a partially-filled batch waits through provider SILENCE before
/// it is landed anyway (Task 7.1).
const BATCH_IDLE_FLUSH: Duration = Duration::from_millis(4);

/// Hard cap on how long an open batch may accumulate before being landed,
/// however steadily entries keep arriving.
const MAX_BATCH_AGE: Duration = Duration::from_millis(32);

/// Keep `PUMP_QUEUE_DEPTH` at `BATCH_SIZE * 4` for single-item streams, and
/// bound pre-batched chunked streams via a fixed pool of `PUMP_CHUNK_TOKENS`
/// reusable `Vec` buffers (~8,000 entries in flight, zero per-chunk heap churn).
const PUMP_QUEUE_DEPTH: usize = BATCH_SIZE * 4;
const PUMP_CHUNK_TOKENS: usize = 16;

/// How long the batching loop blocks waiting for the FIRST entry of a batch
/// before re-checking [`Shared::cancel`]. Nothing is pending at that point,
/// so this costs no latency — it only bounds how long a dropped session's
/// batching thread lingers before exiting.
const IDLE_POLL_TICK: Duration = Duration::from_millis(5);

/// Watch-patch debounce window (Task 4.5, ~50 ms per spec). Measured via
/// the injected [`Clock`] — `SystemClock` in production (real elapsed
/// time), `TestClock` (stepped explicitly by tests) in deterministic tests.
const DEBOUNCE: Duration = Duration::from_millis(50);

/// Hard cap on how long a debounce-coalesced watch batch may stay open,
/// however continuously events keep arriving (finding F73) — the backstop
/// [`DEBOUNCE`] alone lacks.
///
/// [`watch_worker_loop`]'s debounce is trailing-edge only: a batch applies
/// once `clock.now() - last_event_at >= DEBOUNCE`. Under sustained event
/// traffic spaced BELOW `DEBOUNCE` (e.g. a watch storm's flat-out churn),
/// every new event resets `last_event_at` and that condition never fires,
/// so `ListingUpdated` delivery starves for as long as the traffic keeps
/// up — observed, not hypothetical: tens of thousands of real churn ops
/// pinned `ListingSession::generation()` for a storm's entire duration.
/// [`MAX_BATCH_AGE`] already plays this exact backstop role for
/// [`batch_loop`], just measured off real wall-clock `Instant::now()`
/// there; this constant mirrors its ROLE, not its clock source — the watch
/// loop's whole debounce architecture already commits to the injected
/// [`Clock`] for determinism (see this function's doc comment on why a
/// wall-clock sleep doesn't break `TestClock` tests), so the backstop stays
/// inside that same guarantee — `clock.now()`, never a bare `Instant::now()`
/// — rather than reintroducing a real-time dependency into an otherwise
/// fully clock-injected loop.
///
/// Set to 3x `DEBOUNCE`: still above the ~50 ms trailing-edge window so it
/// never fires on the normal bursts-then-silence path, and it is also how
/// stale a listing can look during sustained churn such as a bulk delete —
/// 150 ms keeps rows of already-deleted files from lingering visibly (it was
/// 400 ms). Each flush is one cheap batch apply, so the extra flushes cost
/// little.
const WATCH_MAX_BATCH_AGE: Duration = Duration::from_millis(150);

/// [`WATCH_MAX_BATCH_AGE`] once churn has already forced one flush without a
/// quiet gap — a mass move or delete. Each flush re-renders the pane, and
/// seven a second read as constant flicker; the first flush and the final
/// trailing-edge one stay prompt, only the storm's middle slows down.
const WATCH_SUSTAINED_BATCH_AGE: Duration = Duration::from_millis(500);

/// Wall-clock sleep between the watch worker's `try_recv` polls. This only
/// bounds LATENCY (how promptly an already-elapsed debounce window gets
/// noticed) — correctness comes entirely from the injected [`Clock`]
/// deciding whether [`DEBOUNCE`] has elapsed, never from this sleep's
/// timing. See [`watch_worker_loop`]'s docs for the full determinism
/// argument (this is the "poll-tick" the task brief calls for).
const WATCH_POLL_TICK: Duration = Duration::from_millis(5);
/// Idle wait when no watch events are pending so idle tabs park on the
/// channel instead of waking every 5 ms. Wakes immediately on the next event.
const WATCH_IDLE_WAIT: Duration = Duration::from_millis(100);

/// Most watch events [`watch_worker_loop`] takes in one pass before it
/// re-checks its flush conditions — the channel's own capacity, so one pass
/// can empty a full channel.
const WATCH_DRAIN_PER_TICK: usize = quickthorn_vfs::WATCH_CHANNEL_CAPACITY;

/// Above this many events in one debounce-coalesced batch, apply via one
/// full view rebuild ([`ListingTable::apply_patch_batch`]) instead of
/// per-entry binary-search splicing ([`ListingTable::insert_sorted`] /
/// [`ListingTable::remove_by_name_sorted`]) — past this size, a single
/// O(n log n) re-sort costs less than that many O(n) splices.
const RESORT_THRESHOLD: usize = 64;

/// Lock a [`Mutex`], recovering the inner value even if a prior panic
/// poisoned it — the same recovery precedent used in quickthorn-testkit
/// (`fake_vfs::lock_or_recover`). A panic anywhere else in the process must
/// not turn every subsequent session query into a panic too.
fn lock_or_recover<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Lock the listing table and flush any lazily staged streaming entries so
/// ordered view queries observe the exact sorted order (Tier A #4).
fn lock_table_ready(mutex: &Mutex<ListingTable>) -> MutexGuard<'_, ListingTable> {
    let mut table = lock_or_recover(mutex);
    table.flush_pending_view();
    table
}

/// A metadata-only window can skip sorting unless it also needs group totals.
fn lock_table_for_window(mutex: &Mutex<ListingTable>, len: u32) -> MutexGuard<'_, ListingTable> {
    let mut table = lock_or_recover(mutex);
    if len != 0 || table.has_sections() {
        table.flush_pending_view();
    }
    table
}

/// The one-shot closure [`BEFORE_VIEW_RESOLVE`] holds — see that static.
#[cfg(test)]
type ViewResolveInterleave = Box<dyn FnOnce(&ListingSession)>;

#[cfg(test)]
thread_local! {
    /// Test-only one-shot closure the CURRENT THREAD runs immediately **before**
    /// a view-id resolver takes the table lock — the exact window finding F65 is
    /// about, and the only way to open it deterministically.
    ///
    /// The window is between a caller reading the tab's cached enumeration epoch
    /// and the resolver acquiring the table lock. For a one-shot command those two
    /// steps are adjacent statements with no I/O, no wait and no second lock
    /// acquisition in between, so the gated-`VfsProvider` technique that made
    /// `find.jump`'s window deterministic (`workspace::find`'s `ListGate`, which
    /// parks the enumeration the jump's five-second wait loop depends on) has
    /// nothing to park here. Widening the window by contending for the table lock
    /// from a helper thread only replaces one race with another: whether the
    /// rescan or the command wins the mutex hand-off is not something a test can
    /// decide.
    ///
    /// So the hook is a synchronisation point, not a fake: the test lands a REAL
    /// `Rescan` through the real watch worker from inside it and waits for
    /// [`ListingSession::enumeration_epoch`] to move before returning, which puts
    /// the commit provably between the caller's epoch read and the resolver's
    /// lock. Nothing about the resolution itself is stubbed.
    ///
    /// Thread-local and one-shot: `cargo test` gives each test its own thread, and
    /// the hook is armed immediately before the command under test, so it can
    /// neither leak into another test nor be consumed by a test helper.
    static BEFORE_VIEW_RESOLVE: std::cell::RefCell<Option<ViewResolveInterleave>> =
        const { std::cell::RefCell::new(None) };

    /// Test-only one-shot probe run after a window has copied rows from the
    /// table but before it reads the listing generation.
    static AFTER_WINDOW_SNAPSHOT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether the armed probe found the table lock still held by the query.
    static WINDOW_SNAPSHOT_LOCK_HELD: std::cell::Cell<Option<bool>> =
        const { std::cell::Cell::new(None) };
}

/// Arm [`BEFORE_VIEW_RESOLVE`] for this thread. Fires once, on the next
/// `resolve_view_ids`/`resolve_matching_view_ids`/`resolve_id_at` call.
#[cfg(test)]
pub(crate) fn arm_view_resolve_interleave(hook: impl FnOnce(&ListingSession) + 'static) {
    BEFORE_VIEW_RESOLVE.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
}

/// Arm a deterministic same-thread `try_lock` probe after row capture.
#[cfg(test)]
pub(crate) fn arm_window_snapshot_try_lock_interleave() {
    AFTER_WINDOW_SNAPSHOT.with(|slot| slot.set(true));
    WINDOW_SNAPSHOT_LOCK_HELD.with(|slot| slot.set(None));
}

/// Take the result of the last armed window-snapshot lock probe.
#[cfg(test)]
pub(crate) fn take_window_snapshot_lock_held() -> bool {
    WINDOW_SNAPSHOT_LOCK_HELD.with(|slot| slot.take().unwrap_or(false))
}

/// Number of removed marks and their surviving submission identities.
pub(crate) type ClearedSourceMarks = (u64, Vec<(EntryId, Row, u64)>);

/// Whole accepted selection, shared with transfer capture rather than rebuilt
/// from every selected filename at confirmation or on later input.
pub(crate) struct SelectionProof {
    pub identities: Arc<Vec<(EntryId, u64)>>,
    pub facts: Arc<Vec<crate::listing::SelectionFacts>>,
    #[cfg(test)]
    pub checks: AtomicU64,
}

impl SelectionProof {
    pub(crate) fn from_rows(rows: &[(EntryId, Row, u64)]) -> Self {
        Self {
            identities: Arc::new(rows.iter().map(|(id, _, stamp)| (*id, *stamp)).collect()),
            facts: Arc::new(
                rows.iter()
                    .map(|(_, row, _)| crate::listing::SelectionFacts::from_row(row))
                    .collect(),
            ),
            #[cfg(test)]
            checks: AtomicU64::new(0),
        }
    }

    fn matching<'a>(&'a self, table: &'a ListingTable) -> impl Iterator<Item = EntryId> + 'a {
        self.identities
            .iter()
            .zip(self.facts.iter())
            .filter_map(|((id, stamp), facts)| {
                (table.slot_stamp(*id) == Some(*stamp)
                    && table.get(*id).is_some_and(|row| facts.matches(&row)))
                .then_some(*id)
            })
    }
}

/// Build the wire [`Row`] for one live [`crate::listing::RowRef`], shared by
/// [`ListingSession::entry`] and [`ListingSession::rows_within_epoch`] so the
/// single-id and batch paths cannot answer differently about the same entry.
fn row_from(row_ref: crate::listing::RowRef<'_>) -> Row {
    Row {
        name: row_ref.name().to_owned(),
        size: row_ref.size(),
        is_dir: row_ref.is_dir(),
        is_symlink: row_ref.is_symlink(),
        is_hidden: row_ref.is_hidden(),
        mtime: row_ref.mtime(),
        // A session has no tab/selection context of its own — see
        // `ListingTable::row_for`'s matching note. Callers that need a
        // selection-decorated row go through `workspace::Tab::query_window`.
        selected: false,
        // Nor of the owned Cut offer, which is the workspace's, not the
        // session's — `Workspace::query_list_window` decorates it.
        pending_cut: false,
        dir_size_computed: row_ref.is_dir() && row_ref.size_cached(),
        dir_size_pending: row_ref.is_dir() && row_ref.size_pending(),
        is_parent: false,
        // The object token needs the slot stamp, which this path does not
        // hold; `ListingSession::query_window_with_ids` decorates it, exactly
        // as `Tab::query_window` decorates selection.
        match_line: None,
        match_column: None,
        entry_token: None,
        file_color: None,
        content_identity: None,
        entry_kind: None,
    }
}

/// The opaque per-object token [`ListingSession::rename_target_identity`]
/// mints and compares.
///
/// Two ingredients, in preference order:
///
/// 1. **The provider's [`quickthorn_vfs::ObjectIdentity`]**, which
///    `crates/quickthorn-vfs/src/provider.rs` defines as "stable across rename and
///    distinct for a replacement object". It is the only thing that can tell a
///    same-name, same-size, same-second replacement apart from the object it
///    replaced, so it decides whenever it is present.
/// 2. **The slot's insert stamp**, when the provider reports no identity. A
///    freed slot is taken back by a same-name insert and every insert takes a fresh
///    stamp (`crate::listing::ListingTable::next_stamp`), so a replacement
///    lands on a different token — `workspace::reconcile` reaches for the same
///    evidence for the same reason.
///
/// The enumeration epoch is mixed into the fallback because stamps restart at
/// zero in a rebuilt table (`Rescan`): without it, a stale `(slot, stamp)`
/// from the previous epoch could coincide with an unrelated entry's in the new
/// one. The provider identity needs no epoch — it is neither slot- nor
/// generation-scoped.
fn entry_token_for(table: &crate::listing::ListingTable, epoch: u64, id: EntryId) -> String {
    match table.object_identity(id) {
        Some(identity) => {
            let [a, b, c, d] = identity.0;
            format!("oid:{a:016x}{b:016x}{c:016x}{d:016x}")
        }
        None => match table.slot_stamp(id) {
            Some(stamp) => format!("slot:{epoch}:{stamp}"),
            // No identity and no stamp: neither ingredient this token is
            // allowed to be made of exists, so there is nothing honest to
            // compare later. The empty token never equals a minted one.
            None => String::new(),
        },
    }
}

/// The object token a caller captured with a row identity, and how
/// [`ListingSession::resolve_context_row`] may use it.
#[derive(Debug, Clone, Copy)]
pub(crate) enum CapturedToken<'a> {
    /// No token: index/generation/source identity alone.
    Absent,
    /// The row at the captured index must carry this token (a drop onto the
    /// row under the pointer: positional by nature).
    AtIndex(&'a str),
    /// The token names the object; follow it to wherever it sits now when
    /// rows moved under it (inline rename, UX-08).
    Follow(&'a str),
}

/// Error bookkeeping for per-entry stream errors: a running count plus the
/// first error seen, so a mid-stream failure never aborts the rest of the
/// enumeration.
#[derive(Default)]
struct ErrorLog {
    count: u64,
    first: Option<CoreError>,
    initial_partial: bool,
}

impl ErrorLog {
    fn record(&mut self, err: CoreError) {
        self.count += 1;
        if self.first.is_none() {
            self.first = Some(err);
        }
    }
}

/// Minimal invalidation event (Task 4.6): [`ListingSession::events`]
/// subscribers get `generation`/`total` only, never a re-listing —
/// consumers re-query (`query_window`) if they want the actual rows. Sent
/// after every landed enumeration batch, every applied watch-patch batch
/// (Task 4.5), and every `set_sort`/`set_filter`/`clear_filter` call.
///
/// Core-side type only (quickthorn-api's wire mapping is Task 5.2's job).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListingUpdated {
    pub generation: u64,
    pub total: u64,
}

/// F77 diagnosis (group 1): [`ListingSession::diag_sizes`]'s return value —
/// one sample of every candidate per-event-retention structure the watch
/// pipeline holds, real state read straight out of the running session
/// (never a synthetic/derived counter). Dev/test-only.
#[cfg(feature = "soak-diag")]
#[derive(Debug, Clone, Copy, Default)]
pub struct DiagSizes {
    /// The listing table's own id/row bookkeeping — see
    /// [`crate::listing::ListingTableDiagSizes`]. Slots of removed entries are
    /// reused by name and capped (`release_retired`), so this is expected to
    /// track *live* state plus that cap, not cumulative event count.
    pub table: crate::listing::ListingTableDiagSizes,
    /// Running count of stream/metadata errors recorded on this session
    /// ([`ErrorLog::count`]) — unbounded in principle (a `u64` counter, no
    /// backing allocation per error: only the *first* `CoreError` is ever
    /// kept, see [`ErrorLog`]), included for completeness since it is also
    /// "per-event bookkeeping downstream of delivery".
    pub errors_count: u64,
    /// High-water mark of `watch_worker_loop`'s local `pending: Vec<WatchEvent>`
    /// (one open debounce window) across the session's lifetime.
    pub pending_batch_peak_len: usize,
    /// High-water mark of `apply_watch_batch`'s per-name `folded: HashMap`
    /// (one applied batch, after debounce) across the session's lifetime.
    pub folded_batch_peak_len: usize,
    /// Current number of events sitting in the raw `WatchStream`'s internal
    /// channel — sent by the provider's watch backend but not yet drained
    /// by `watch_worker_loop`'s `stream.try_recv()`. Zero once the worker
    /// has fully caught up; see [`Self::watch_channel_peak`] for the
    /// high-water mark instead.
    pub watch_channel_depth: i64,
    /// High-water mark of [`Self::watch_channel_depth`] across the
    /// session's lifetime — the number to watch for unbounded growth: it
    /// is bytes-of-`WatchEvent` sitting in an ordinary (unbounded)
    /// `std::sync::mpsc` channel, produced by the OS-notification callback
    /// thread and drained only by `watch_worker_loop`'s poll loop.
    pub watch_channel_peak: i64,
}

/// A lightweight, `Send + Sync + 'static` handle for applying an
/// externally-computed entry size into a session's table from OUTSIDE its
/// own worker threads — `workspace::selection`'s `select.toggle_size`
/// background job is the one caller today (group-7 follow-up:
/// `Command::Execute` made that command dispatchable from the wire, but its
/// result — a computed directory size — had no wire representation at all,
/// neither event nor query; a command a frontend can invoke whose entire
/// result is unobservable is not a wired capability, so this closes that
/// gap by making the size land in the SAME queryable state (`Row.size`)
/// every other listing value already crosses the boundary through, rather
/// than inventing a data-carrying event that would be state reachable only
/// through the event stream — exactly what ADR-0004 rules out).
///
/// Deliberately NOT a [`ListingSession`] clone: [`ListingSession`] carries
/// cancel-on-`Drop` semantics for ITS OWN enumeration/watch workers (see
/// that type's `Drop` impl), which a short-lived background thread must
/// never accidentally trigger or be tied to. `DirectorySizeHandle` shares
/// only the underlying [`Shared`] state (via `Arc`, cheap to clone) and
/// carries no `Drop` behavior of its own — dropping it does nothing.
///
/// # The Rescan aliasing hazard (fix-round finding, blocker)
/// A `Rescan` does `*table = fresh` — it does not remove-then-reinsert, it
/// REPLACES the table object this handle's `Arc<Shared>` still points at,
/// starting a fresh `EntryId` space from slot 0 again (see the free
/// function `rescan`'s doc comment). A background job's captured `id` is
/// therefore not merely "possibly gone" across a `Rescan` the way it is
/// across an ordinary removal — the SAME numeric id can come back OCCUPIED
/// by a completely unrelated fresh entry, and [`ListingTable::set_size`]'s
/// occupancy check cannot tell the difference (a table has no memory of
/// its own past incarnations). Demonstrated: mint a handle, let a `Rescan`
/// land, then `apply` the stale id — without the epoch check below, this
/// silently overwrote whatever entry now occupies that slot, reported
/// success, and bumped generation, making the corrupted value both
/// wire-visible and persistent. `Self::epoch`, captured when the handle is
/// minted, is what [`Self::apply`] compares against the CURRENT
/// [`ListingSession::enumeration_epoch`] — read under the same table lock
/// as the write, not before it, so a `Rescan` landing between the epoch
/// check and the write (impossible here, since `rescan` bumps its epoch
/// while still holding the very same lock) can never be missed.
#[derive(Clone)]
pub struct DirectorySizeHandle {
    shared: Arc<Shared>,
    /// [`ListingSession::enumeration_epoch`] as observed when this handle
    /// was minted ([`ListingSession::directory_size_handle`]) — see the
    /// struct doc comment.
    epoch: u64,
}

impl DirectorySizeHandle {
    /// Apply `size` for `id`, then bump [`ListingSession::generation`] and
    /// emit a [`ListingUpdated`] exactly like `set_sort`/`set_filter` do —
    /// so the tab's EXISTING pump (`workspace::EventBus::spawn_pump`, which
    /// was already forwarding every other [`ListingUpdated`] this session
    /// emits) republishes it pane/tab-tagged, with no new event variant and
    /// no new pump needed.
    ///
    /// A no-op — no table write, no generation bump, no event — when:
    /// - a `Rescan` has landed since this handle was minted (`Self::epoch`
    ///   no longer matches [`ListingSession::enumeration_epoch`]) — see the
    ///   struct doc comment for why this check exists at all and why it
    ///   must run under the SAME lock acquisition as the write;
    /// - `id` no longer names a live entry WITHIN THE SAME epoch (plainly
    ///   removed by an ordinary watch patch) — see
    ///   [`ListingTable::set_size`], which reports this back so the
    ///   generation bump / event below is skipped too: a no-op must not
    ///   even LOOK like a change.
    ///
    /// Whether the OWNING session has already been dropped (tab navigated
    /// away, or closed) is deliberately not checked here as a separate
    /// fast path: the [`super::selection::SizeJobHandle`] cancel flag
    /// `select.toggle_size`'s background job already polls stops the walk
    /// itself before this is ever reached in that case (see this method's
    /// caller) — a second guard here would be unverifiable, redundant
    /// belt-and-suspenders code, not a load-bearing one. If the walk
    /// somehow DOES reach this call against an abandoned session, applying
    /// the size costs one lock + rebuild against a table nothing will ever
    /// query again — wasted work, not a correctness hazard (unlike the
    /// Rescan case above, an abandoned-but-not-rescanned session's `EntryId`
    /// space is still its OWN, so there is no aliasing risk to guard).
    pub fn apply(&self, id: EntryId, size: u64) {
        let mut table = lock_or_recover(&self.shared.table);
        if self.shared.enumeration_epoch.load(Ordering::SeqCst) != self.epoch {
            // A `Rescan` replaced the table (and its `EntryId` space) since
            // this handle was minted — `id` may now alias an unrelated
            // entry in the fresh table. Discard rather than risk exactly
            // that; see the struct doc comment.
            return;
        }
        let applied = table.set_size(id, size);
        if applied {
            self.shared.bump_and_emit_locked(&table);
        }
    }

    /// Mark `id` as being sized while the job runs, or unmark it when the job
    /// ends without a total ([`Self::apply`] unmarks it itself). Epoch-guarded
    /// and announced exactly like [`Self::apply`].
    pub(crate) fn set_running(&self, id: EntryId, running: bool) {
        let mut table = lock_or_recover(&self.shared.table);
        if self.shared.enumeration_epoch.load(Ordering::SeqCst) != self.epoch {
            return;
        }
        if table.set_sizing(id, running) {
            self.shared.bump_and_emit_locked(&table);
        }
    }

    /// Apply a batch of `(directory_name, recursive_size)` updates under one
    /// table lock with at most one view rebuild and one generation bump.
    ///
    /// Discards the batch if a superseding `Rescan` has advanced
    /// [`ListingSession::enumeration_epoch`] since this handle was minted.
    /// Unknown names and non-directory rows are skipped.
    pub fn apply_many(&self, updates: &[(VfsName, u64)]) {
        if updates.is_empty() {
            return;
        }
        let mut table = lock_or_recover(&self.shared.table);
        if self.shared.enumeration_epoch.load(Ordering::SeqCst) != self.epoch {
            return;
        }
        let applied = table.set_sizes_by_name(updates);
        if applied > 0 {
            self.shared.bump_and_emit_locked(&table);
        }
    }

    /// Apply a batch of `(directory_name, bytes, precision)` updates under one
    /// table lock. `Exact` sets `dir_size_computed = true`; `Approximate` keeps
    /// `dir_size_computed = false` while still ranking the folder by `bytes` in
    /// `SortKey::Size`.
    pub(crate) fn apply_many_with_precision(
        &self,
        updates: &[(VfsName, u64, crate::listing::DirSizePrecision)],
    ) {
        if updates.is_empty() {
            return;
        }
        let mut table = lock_or_recover(&self.shared.table);
        if self.shared.enumeration_epoch.load(Ordering::SeqCst) != self.epoch {
            return;
        }
        let applied = table.set_sizes_by_name_with_precision(updates);
        if applied > 0 {
            self.shared.bump_and_emit_locked(&table);
        }
    }

    /// Clear `dir_size_computed` for the named directories under one table lock
    /// (epoch-guarded like [`Self::apply_many`]).
    pub(crate) fn clear_many(&self, names: &[VfsName]) {
        if names.is_empty() {
            return;
        }
        let mut table = lock_or_recover(&self.shared.table);
        if self.shared.enumeration_epoch.load(Ordering::SeqCst) != self.epoch {
            return;
        }
        let cleared = table.clear_dir_sizes_by_name(names);
        if cleared > 0 {
            self.shared.bump_and_emit_locked(&table);
        }
    }
}

/// Serialized state for explicit background rescans on watchless sessions.
#[derive(Default)]
struct RescanState {
    running: bool,
    pending: bool,
}

/// Pre-patch observer invoked with the raw debounced watch batch before
/// `apply_watch_batch` handles `Rescan` or mutates the table.
pub(crate) type WatchBatchObserver = Arc<dyn Fn(&[WatchEvent]) + Send + Sync>;

type EnumerationBatchSink = Arc<dyn Fn(&mut Vec<DirEntry>) + Send + Sync>;
type TreeEnumerationObserver = Box<dyn Fn(TreeEnumerationUpdate) + Send + Sync>;

pub(crate) enum TreeEnumerationUpdate {
    LoadingPhaseChanged,
    CancelledWorkerReleased,
    Finished,
}

static NEXT_FOLDER_ROWS_REVISION: AtomicU64 = AtomicU64::new(1);

/// State shared between a [`ListingSession`] handle and its worker thread(s).
struct Shared {
    batch_sink: Option<EnumerationBatchSink>,
    tree_observer: Option<TreeEnumerationObserver>,
    source_id: u64,
    folder_rows_revision: AtomicU64,
    initial_outcome: Arc<OnceLock<(u64, EnumerationTerminal)>>,
    table: Mutex<ListingTable>,
    identity_probes: Mutex<HashMap<(u64, EntryId, u64, u64), bool>>,
    rescan_state: Mutex<RescanState>,
    /// A refresh keeps its cached table visible until this replacement is complete.
    refresh_entries: Mutex<Option<Vec<DirEntry>>>,
    cached_refresh: bool,
    /// Bumped after each landed batch and after every view mutation
    /// (`set_sort`/`set_filter`/`clear_filter`/`set_show_hidden`) — sort,
    /// filter and hidden-entry visibility changes are view changes too, so
    /// callers polling for "something changed" only need to watch this one
    /// counter.
    generation: AtomicU64,
    /// Bumped once per completed `Rescan` — see [`ListingSession::enumeration_epoch`].
    enumeration_epoch: AtomicU64,
    /// Three setters: [`ListingSession::drop`], [`ListingSession::cancel_enumeration`],
    /// and [`Shared::fail_enumeration`] (a failure also stops further pulls).
    /// Two pollers: [`batch_loop`], between pulls (and between entries
    /// within a pulled batch), and — if this session was opened with
    /// [`ListingSession::open_with_watch`] — [`watch_worker_loop`], so it
    /// stops taking `Rescan`s too. Never unset once `true`: there is no
    /// "un-cancel", so a watch worker that observes it exits permanently,
    /// not just for the enumeration in progress.
    cancel: Arc<AtomicBool>,
    /// Set once enumeration finishes (success or failure). Never unset.
    complete: AtomicBool,
    /// [`EnumerationPhase`] as `u8` — see [`EnumerationPhase::from_u8`].
    phase: AtomicU8,
    /// Bumped once per landed batch — never for anything else (unlike
    /// [`Self::generation`], which also bumps on view-only changes). This
    /// is the enumeration's progress signal: [`apply_deadlines`] measures
    /// its indicator/stall thresholds from the last time this changed, not
    /// from enumeration start, so a provider that lands rows and then
    /// wedges is caught exactly like one that never produced anything.
    progress: AtomicU64,
    errors: Mutex<ErrorLog>,
    /// Sender half of the `ListingUpdated` channel (Task 4.6). `Sender` is
    /// `Send + Sync` (unlike `Receiver`), so it's stored bare, not behind a
    /// `Mutex`. Sending after the paired `Receiver` (see `event_rx`) is
    /// dropped is a documented no-op: [`Sender::send`] returns `Err`, which
    /// [`Shared::emit`] discards.
    event_tx: Sender<ListingUpdated>,
    /// Receiver half. `pub` API only allows a single subscriber
    /// ([`ListingSession::events`], `std::sync::mpsc` is not broadcast) —
    /// `None` once taken.
    event_rx: Mutex<Option<Receiver<ListingUpdated>>>,
    /// Pre-patch folder-watch observer installed by the workspace (composing
    /// project-places invalidation and, when active, space-usage staleness).
    /// Absent for sessions opened outside a workspace. The watch worker invokes
    /// it with the raw batch before `Rescan` handling or patching without
    /// starting another watch.
    watch_observer: Mutex<Option<WatchBatchObserver>>,
    /// Coarse watch mode: active while a bulk Quickthorn job is writing into this
    /// watched directory. Suppresses per-file `provider.metadata()` re-stats
    /// and mid-job rescans, deferring reconciliation to one clean in-place
    /// rescan when the job settles.
    coarse_watch: AtomicBool,
    /// Whether any watch event arrived while [`Self::coarse_watch`] was active.
    coarse_watch_dirty: AtomicBool,
    /// Non-blocking wakeup handle for the watch worker so [`ListingSession::drop`]
    /// and [`ListingSession::cancel_enumeration`] wake `recv_timeout` at once
    /// while leaving [`quickthorn_vfs::WatchGuard`] cleanup on the detached worker thread.
    watch_wake: Mutex<Option<quickthorn_vfs::WatchWake>>,

    /// Test-only receipt count for synchronizing stepped-clock watch tests
    /// with work accepted by the background worker. Compiled out of product
    /// builds; production behavior and watch-path cost stay unchanged.
    #[cfg(test)]
    test_watch_events_received: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    test_watch_waiting_for_refresh: AtomicBool,
    #[cfg(test)]
    test_watch_metadata_reads: AtomicU64,

    /// Test-only: make this session's rescans replace the table and start a
    /// new enumeration epoch, as every rescan did before the 2026-11-17
    /// reconcile change. Nothing in production supersedes an enumeration any
    /// more; the tab-level epoch guards stay until a follow-up removes them,
    /// and their tests use this to reach the state they guard against.
    #[cfg(test)]
    test_superseding_rescans: AtomicBool,

    /// F77 diagnosis (group 1): high-water mark of `watch_worker_loop`'s
    /// local `pending: Vec<WatchEvent>` (the per-debounce-window
    /// accumulation) across this session's lifetime. `#[cfg(feature =
    /// "soak-diag")]` only — no field, no `fetch_max` call, in a default
    /// build.
    #[cfg(feature = "soak-diag")]
    diag_pending_peak: AtomicUsize,
    /// F77 diagnosis: high-water mark of `apply_watch_batch`'s per-name
    /// `folded: HashMap` (one batch's worth of coalesced events) across
    /// this session's lifetime.
    #[cfg(feature = "soak-diag")]
    diag_folded_peak: AtomicUsize,
    /// F77 diagnosis: (depth, peak) counters cloned out of the real
    /// [`WatchStream`] this session's watch worker owns — see
    /// [`WatchStream::diag_counters`]. `None` until (unless) a watch worker
    /// is actually spawned (`open_with_watch*` with a watch-capable
    /// provider); set exactly once, before the stream is moved into the
    /// worker thread.
    #[cfg(feature = "soak-diag")]
    diag_watch_channel: OnceLock<(Arc<AtomicI64>, Arc<AtomicI64>)>,
}

impl Shared {
    /// Publish the revision after changing the complete snapshot, while still
    /// holding the table lock. Readers check it before locking to read the rows.
    fn advance_folder_rows(&self) {
        self.folder_rows_revision.store(
            NEXT_FOLDER_ROWS_REVISION.fetch_add(1, Ordering::Relaxed),
            Ordering::Release,
        );
    }

    fn discard_refresh_entries(&self) {
        if self.cached_refresh {
            if let Some(entries) = lock_or_recover(&self.refresh_entries).as_mut() {
                *entries = Vec::new();
            }
        }
    }

    /// Bump the generation counter. Prefer [`Self::bump_and_emit`] at call
    /// sites that also need to notify subscribers (nearly all of them) —
    /// this bare bump exists only where a caller deliberately wants the
    /// counter to move without an event (there is currently no such call
    /// site, but keeping the primitive separate from `emit` keeps their
    /// concerns — "did state change" vs. "notify a subscriber" — distinct).
    fn bump_generation(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    /// Bump generation and emit while the caller still holds `table`'s lock.
    /// This makes the table mutation, its generation, and event total one
    /// published state transition.
    fn bump_and_emit_locked(&self, table: &ListingTable) {
        self.bump_generation();
        let generation = self.generation.load(Ordering::SeqCst);
        let total = table.active_view_len() as u64;
        let _ = self.event_tx.send(ListingUpdated { generation, total });
    }

    /// Bump for a phase-only change. Taking the table lock keeps phase-only
    /// generations ordered with table mutations and coherent window reads.
    fn bump_and_emit(&self) {
        let table = lock_or_recover(&self.table);
        self.bump_and_emit_locked(&table);
    }

    fn phase(&self) -> EnumerationPhase {
        EnumerationPhase::from_u8(self.phase.load(Ordering::SeqCst))
    }

    fn set_phase(&self, phase: EnumerationPhase) {
        self.phase.store(phase as u8, Ordering::SeqCst);
    }

    fn notify_tree(&self, update: TreeEnumerationUpdate) {
        if let Some(observer) = &self.tree_observer {
            observer(update);
        }
    }

    /// Mark enumeration failed with `err`, complete the session, and notify.
    /// A no-op once the session is already `Failed` or `Cancelled` (Task
    /// 3.4 / review finding, Critical 1) — a cancel is a caller decision,
    /// and a provider error surfacing after one must not resurrect it as a
    /// failure with a listing error the user never caused.
    ///
    /// The phase is read and written under the SAME `Shared::table` lock
    /// hold — not read first and locked afterward — for the same reason
    /// [`apply_deadlines`]/`finish` do: a stale outside-lock read could
    /// already be superseded (by a concurrent `cancel_enumeration`, here)
    /// by the time this actually acquires the lock, letting an unconditional
    /// write below overwrite an outcome another writer already committed.
    ///
    /// # Lock order: `table` before `errors` (Task 3.5)
    /// This function takes `table`, THEN (only once past the no-op guard)
    /// `errors` — nested, not sequential. That is not a new ordering
    /// invented here: it is the SAME order [`ListingSession::query_window`]
    /// (and [`ListingSession::query_window_with_ids`]) already establish,
    /// holding `table` across a call into
    /// [`ListingSession::decorate_enumeration_observability`] ->
    /// [`ListingSession::first_error`], which takes `errors`. Every OTHER
    /// `errors` acquisition in this file is unnested — a statement-level
    /// temporary dropped at its semicolon (`accept`, `watch_worker_loop`,
    /// `apply_watch_batch`, `rescan`'s error branch) or a bare accessor
    /// (`error_count`, `first_error`) — so there is no `errors` -> `table`
    /// path anywhere in the crate to conflict with `table` -> `errors`,
    /// and therefore no lock-ordering cycle. Keep it that way: an
    /// `errors`-held call into anything that takes `table` would be
    /// exactly the missing edge that creates one.
    fn fail_enumeration(&self, err: CoreError) {
        let table = lock_or_recover(&self.table);
        if matches!(
            self.phase(),
            EnumerationPhase::Failed | EnumerationPhase::Cancelled
        ) {
            return;
        }
        {
            let mut errors = lock_or_recover(&self.errors);
            let _ = self.initial_outcome.set((
                self.enumeration_epoch.load(Ordering::SeqCst),
                Err(FavoriteFailureEvidence::from_core(&err)),
            ));
            errors.record(err);
        }
        self.set_phase(EnumerationPhase::Failed);
        self.complete.store(true, Ordering::SeqCst);
        self.cancel.store(true, Ordering::SeqCst);
        self.bump_and_emit_locked(&table);
    }
}

/// A live directory listing being enumerated in the background.
///
/// Construct with [`Self::open`]; query with `query_window`/`set_sort`/
/// `set_filter` while enumeration is still running (or after it has
/// finished — the same calls work either way). Progress is observable via
/// [`Self::generation`] (bumped as batches land or the view changes) and
/// [`Self::is_complete`].
pub struct ListingSession {
    shared: Arc<Shared>,
    /// The path this session was opened on ([`Self::open`]/
    /// [`Self::open_with_watch`]) — a session always answers queries for
    /// this one directory. `quickthorn_core::dispatch` (Task 5.2) reads this to
    /// reject a [`Query::ListWindow`] whose `path` targets somewhere else.
    ///
    /// [`Query::ListWindow`]: quickthorn_api::Query::ListWindow
    path: VPath,
    provider: std::sync::Weak<dyn VfsProvider + Send + Sync>,
    watch_active: bool,
}

pub(crate) struct DirectoryCompareView {
    pub epoch: u64,
    generation: u64,
    pub case_insensitive: bool,
    pub content_identity_source: Option<String>,
    pub entries: Vec<DirectoryCompareEntry>,
}

pub(crate) struct DirectoryCompareEntry {
    pub id: EntryId,
    pub name: VfsName,
    pub regular: bool,
    pub mtime: Option<i64>,
    pub content_identity: Option<String>,
}

/// Bounded session-save intent. Slot stamps prevent deferred name lookup
/// from persisting a replacement that recycled an earlier selected slot.
pub(crate) struct ListingNameCapture {
    shared: Arc<Shared>,
    epoch: u64,
    slots: Vec<Option<(EntryId, u64)>>,
}

impl ListingNameCapture {
    pub(crate) fn names(self) -> Vec<Option<String>> {
        let table = lock_or_recover(&self.shared.table);
        if self.shared.enumeration_epoch.load(Ordering::SeqCst) != self.epoch {
            return vec![None; self.slots.len()];
        }
        self.slots
            .into_iter()
            .map(|slot| {
                let (id, stamp) = slot?;
                (table.slot_stamp(id) == Some(stamp))
                    .then(|| table.get(id).map(|entry| entry.name().to_owned()))
                    .flatten()
            })
            .collect()
    }
}

/// Read-only lifecycle handle for background successful-visit promotion.
/// It owns no workers and dropping it never cancels the listing.
#[derive(Clone)]
pub(crate) struct EnumerationObserver {
    shared: std::sync::Weak<Shared>,
    epoch: u64,
    initial_outcome: Arc<OnceLock<(u64, EnumerationTerminal)>>,
}

impl EnumerationObserver {
    pub(crate) fn same_listing(&self, other: &Self) -> bool {
        self.shared.ptr_eq(&other.shared)
    }
    /// Typed terminal evidence. Failed enumeration sets the stop flag too,
    /// so inspecting that flag alone would confuse failure with cancellation.
    pub(crate) fn terminal(&self) -> Option<EnumerationTerminal> {
        if self
            .shared
            .upgrade()
            .is_some_and(|shared| shared.enumeration_epoch.load(Ordering::SeqCst) != self.epoch)
        {
            return Some(Err(FavoriteFailureEvidence::Cancelled));
        }
        self.initial_outcome.get().map(|(epoch, outcome)| {
            if *epoch == self.epoch {
                *outcome
            } else {
                Err(FavoriteFailureEvidence::Cancelled)
            }
        })
    }
    pub(crate) fn phase(&self) -> EnumerationPhase {
        match self.shared.upgrade() {
            Some(shared) if !shared.cancel.load(Ordering::SeqCst) => shared.phase(),
            _ => EnumerationPhase::Cancelled,
        }
    }
}

impl std::fmt::Debug for ListingSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ListingSession")
            .field("generation", &self.generation())
            .field("len", &self.len())
            .field("is_complete", &self.is_complete())
            .finish_non_exhaustive()
    }
}

/// Shared allocator for directory and find sessions. Zero is reserved for
/// windows without a live session; identity never changes during enumeration.
pub(crate) fn next_source_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Build the `Arc<Shared>` common to [`ListingSession::open`] and
/// [`ListingSession::open_with_watch`]: an empty table plus a fresh
/// `ListingUpdated` channel (Task 4.6), sender kept in `Shared`, receiver
/// tucked behind a `Mutex<Option<_>>` for [`ListingSession::events`] to take.
fn new_shared() -> Arc<Shared> {
    new_shared_with_cache(None)
}

fn new_shared_with_cache(cache: Option<ListingTable>) -> Arc<Shared> {
    new_shared_with_sink(cache, None, None)
}

fn new_shared_with_sink(
    cache: Option<ListingTable>,
    batch_sink: Option<EnumerationBatchSink>,
    tree_observer: Option<TreeEnumerationObserver>,
) -> Arc<Shared> {
    let cached_refresh = cache.is_some();
    let (event_tx, event_rx) = mpsc::channel();
    Arc::new(Shared {
        batch_sink,
        tree_observer,
        source_id: next_source_id(),
        folder_rows_revision: AtomicU64::new(0),
        initial_outcome: Arc::new(OnceLock::new()),
        table: Mutex::new(cache.unwrap_or_else(ListingTable::empty)),
        identity_probes: Mutex::new(HashMap::new()),
        rescan_state: Mutex::new(RescanState::default()),
        refresh_entries: Mutex::new(cached_refresh.then(Vec::new)),
        cached_refresh,
        generation: AtomicU64::new(0),
        enumeration_epoch: AtomicU64::new(0),
        cancel: Arc::default(),
        complete: AtomicBool::new(false),
        phase: AtomicU8::new(EnumerationPhase::Streaming as u8),
        progress: AtomicU64::new(0),
        errors: Mutex::new(ErrorLog::default()),
        event_tx,
        event_rx: Mutex::new(Some(event_rx)),
        watch_observer: Mutex::new(None),
        coarse_watch: AtomicBool::new(false),
        coarse_watch_dirty: AtomicBool::new(false),
        watch_wake: Mutex::new(None),
        #[cfg(test)]
        test_watch_events_received: std::sync::atomic::AtomicUsize::new(0),
        #[cfg(test)]
        test_watch_waiting_for_refresh: AtomicBool::new(false),
        #[cfg(test)]
        test_watch_metadata_reads: AtomicU64::new(0),
        #[cfg(test)]
        test_superseding_rescans: AtomicBool::new(SUPERSEDING_RESCANS.with(std::cell::Cell::get)),
        #[cfg(feature = "soak-diag")]
        diag_pending_peak: AtomicUsize::new(0),
        #[cfg(feature = "soak-diag")]
        diag_folded_peak: AtomicUsize::new(0),
        #[cfg(feature = "soak-diag")]
        diag_watch_channel: OnceLock::new(),
    })
}

/// Visible ids, parent-omission flags, cursor index, and epoch for a
/// keyboard range command, observed under one table lock.
pub(crate) struct KeyboardRangeView {
    pub(crate) view_ids: Vec<EntryId>,
    pub(crate) markable: Vec<bool>,
    pub(crate) epoch: u64,
    pub(crate) cursor: Option<usize>,
}

/// One atomic observation of the cursor for operation capture
/// (`workspace::reconcile`), taken under a single table lock.
pub(crate) struct CursorCapture {
    pub(crate) object_identity: Option<quickthorn_vfs::ObjectIdentity>,
    /// The row the cursor named, and the insert stamp of the slot it named it
    /// through. Both are re-read at reconciliation and both must still match:
    /// the row is the cheap gate, the **stamp is what decides**, because a
    /// freed slot is taken back by a new file of the same name and the row that lands
    /// in it can compare exactly equal (see [`crate::ListingTable::slot_stamp`]).
    pub(crate) row: Row,
    pub(crate) stamp: u64,
    /// The cursor's position in the active view at submission — the "former
    /// ordered position" the cursor contract lands on when its row goes away.
    pub(crate) index: u64,
    /// The captured sources the view ordered BEFORE the cursor, each with the
    /// insert stamp of the slot it occupied. However many of these have since
    /// left the listing is how far the former position itself slid up, which
    /// is what makes the landing the *nearest* survivor rather than whatever
    /// ended up at the raw former index.
    ///
    /// The stamp is here for the same reason it is on the cursor's own row: a
    /// freed slot is taken back by a new file of the same name, so an id that still
    /// resolves may name a different object, and counting it as a survivor
    /// would leave the former position too low.
    ///
    /// **Known limitation, deliberate.** Only the operation's own captured
    /// sources are recorded, so a row that was ordered before the cursor and
    /// left the listing without ever being marked — a foreign application's
    /// paste, an external tool, another Quickthorn pane — counts zero. The landing
    /// then clamps to the last survivor instead of the first survivor after
    /// the removed block: still a survivor, never a stale id, but not the
    /// former ordered position. Recording the whole prefix instead would be
    /// unbounded (a cursor can sit 100k rows down), and recording a bounded
    /// window of it would *regress* the ordinary case of marks scattered far
    /// above the cursor, which the captured set gets exactly right today.
    pub(crate) ordered_before: Vec<(EntryId, u64)>,
}

/// One atomic row observation for context-menu prepare.
pub(crate) struct ContextRow {
    pub(crate) id: EntryId,
    pub(crate) name: String,
    /// Exact native operation component, copied under the identity lock.
    pub(crate) raw_name: quickthorn_vfs::VfsName,
    /// Whether the resolved row is a directory, read under the same lock.
    pub(crate) is_dir: bool,
    pub(crate) epoch: u64,
    pub(crate) generation: u64,
    pub(crate) source_id: u64,
}

impl ListingSession {
    /// Start enumerating `path` via `provider`.
    ///
    /// Returns as soon as the worker is spawned — it does **not** wait for
    /// `provider.list` or the first stream item. A hung or slow `list` is
    /// observed as [`EnumerationPhase::Slow`] then [`EnumerationPhase::Stalled`]
    /// on the session (under [`ListingDeadlinePolicy::default`] and
    /// [`SystemClock`]), never as a blocked `open` — elapsed time alone
    /// never fails a listing. Immediate provider errors (e.g. `NotFound`)
    /// land asynchronously as [`EnumerationPhase::Failed`] with the error
    /// in [`Self::first_error`].
    ///
    /// Never starts a watch worker, even if the provider supports watching —
    /// use [`Self::open_with_watch`] for that.
    pub fn open(provider: Arc<dyn VfsProvider + Send + Sync>, path: VPath) -> Result<Self> {
        Self::open_with_deadlines(
            provider,
            path,
            Arc::new(SystemClock),
            ListingDeadlinePolicy::default(),
        )
    }

    /// Like [`Self::open`], with an explicit [`Clock`] and
    /// [`ListingDeadlinePolicy`]. Tests pass a stepped clock and short
    /// deadlines; production uses [`SystemClock`] +
    /// [`ListingDeadlinePolicy::default`] (what [`Self::open`] does).
    pub fn open_with_deadlines(
        provider: Arc<dyn VfsProvider + Send + Sync>,
        path: VPath,
        clock: Arc<dyn Clock>,
        policy: ListingDeadlinePolicy,
    ) -> Result<Self> {
        Self::open_with_batch_sink(provider, path, clock, policy, None)
    }

    /// Use the ordinary listing worker and deadlines with a different batch consumer.
    pub(crate) fn open_with_batch_sink(
        provider: Arc<dyn VfsProvider + Send + Sync>,
        path: VPath,
        clock: Arc<dyn Clock>,
        policy: ListingDeadlinePolicy,
        batch_sink: Option<EnumerationBatchSink>,
    ) -> Result<Self> {
        Self::open_enumeration(provider, path, clock, policy, batch_sink, None, None)
    }

    pub(crate) fn open_tree_enumeration(
        provider: Arc<dyn VfsProvider + Send + Sync>,
        path: VPath,
        clock: Arc<dyn Clock>,
        policy: ListingDeadlinePolicy,
        batch_sink: EnumerationBatchSink,
        provider_worker: Arc<()>,
        observer: Option<TreeEnumerationObserver>,
    ) -> Result<Self> {
        Self::open_enumeration(
            provider,
            path,
            clock,
            policy,
            Some(batch_sink),
            Some(provider_worker),
            observer,
        )
    }

    fn open_enumeration(
        provider: Arc<dyn VfsProvider + Send + Sync>,
        path: VPath,
        clock: Arc<dyn Clock>,
        policy: ListingDeadlinePolicy,
        batch_sink: Option<EnumerationBatchSink>,
        provider_worker: Option<Arc<()>>,
        tree_observer: Option<TreeEnumerationObserver>,
    ) -> Result<Self> {
        let provider_ref = Arc::downgrade(&provider);
        let shared = new_shared_with_sink(None, batch_sink, tree_observer);
        let worker_shared = Arc::clone(&shared);
        let worker_path = path.clone();
        thread::spawn(move || {
            enumerate_worker(
                &worker_shared,
                provider,
                worker_path,
                clock.as_ref(),
                policy,
                provider_worker,
            );
            worker_shared.notify_tree(TreeEnumerationUpdate::Finished);
        });
        Ok(Self {
            shared,
            path,
            provider: provider_ref,
            watch_active: false,
        })
    }

    /// Like [`Self::open`], plus watch-driven in-place patching (Task 4.5):
    /// if `provider.capabilities().watch` is `true`, also calls
    /// `provider.watch(&path)` and spawns a second worker thread consuming
    /// the returned `WatchStream`, debouncing (~`DEBOUNCE`) under `clock`
    /// before applying each coalesced batch of changes directly to the
    /// table (see `watch_worker_loop`/`apply_watch_batch`).
    ///
    /// `clock` should be [`crate::SystemClock`] in production and a
    /// deterministic test clock (`quickthorn_testkit::TestClock`) in tests — it's
    /// the sole source of the debounce window's timing **and** of listing
    /// deadline thresholds, so tests can step it explicitly instead of
    /// racing real wall-clock sleeps.
    ///
    /// Graceful degradation, not an error: if the provider doesn't support
    /// watching (`capabilities().watch == false`) or `provider.watch(&path)`
    /// itself returns `Err`, no watch worker is spawned and this still
    /// returns `Ok` — the session behaves exactly like [`Self::open`], just
    /// without live patching.
    ///
    /// Like [`Self::open`], does not wait on `provider.list`.
    pub fn open_with_watch(
        provider: Arc<dyn VfsProvider + Send + Sync>,
        path: VPath,
        clock: Arc<dyn Clock>,
    ) -> Result<Self> {
        Self::open_with_watch_and_deadlines(provider, path, clock, ListingDeadlinePolicy::default())
    }

    /// [`Self::open_with_watch`] with an explicit [`ListingDeadlinePolicy`].
    pub fn open_with_watch_and_deadlines(
        provider: Arc<dyn VfsProvider + Send + Sync>,
        path: VPath,
        clock: Arc<dyn Clock>,
        policy: ListingDeadlinePolicy,
    ) -> Result<Self> {
        Self::open_with_watch_deadlines_and_known_dir_size(provider, path, clock, policy, None)
    }

    /// [`Self::open_with_watch_and_deadlines`] with an optional insert-time
    /// directory size lookup installed before enumeration begins.
    pub(crate) fn open_with_watch_deadlines_and_known_dir_size(
        provider: Arc<dyn VfsProvider + Send + Sync>,
        path: VPath,
        clock: Arc<dyn Clock>,
        policy: ListingDeadlinePolicy,
        known_dir_size: Option<crate::listing::KnownDirSizeLookup>,
    ) -> Result<Self> {
        let shared = new_shared();
        if let Some(lookup) = known_dir_size {
            lock_or_recover(&shared.table).set_known_dir_size(Some(lookup));
        }
        Self::open_with_watch_shared(provider, path, clock, policy, shared)
    }

    pub(crate) fn open_refresh_with_watch(
        provider: Arc<dyn VfsProvider + Send + Sync>,
        path: VPath,
        clock: Arc<dyn Clock>,
        policy: ListingDeadlinePolicy,
        previous: &Self,
        known_dir_size: Option<crate::listing::KnownDirSizeLookup>,
    ) -> Result<Self> {
        // A remounted path must not inherit another provider's rows.
        let same_provider = previous.path == path
            && previous
                .provider
                .upgrade()
                .is_some_and(|old| Arc::ptr_eq(&old, &provider));
        let has_complete_snapshot = previous.shared.cached_refresh
            || (previous.enumeration_phase() == EnumerationPhase::Complete
                && previous.first_error().is_none());
        let cache = (same_provider && has_complete_snapshot).then(|| {
            previous.shared.cancel.store(true, Ordering::SeqCst);
            previous.shared.discard_refresh_entries();
            let mut table = std::mem::replace(
                &mut *lock_or_recover(&previous.shared.table),
                ListingTable::empty(),
            );
            // Keep the cached sort. Reset the transient filter and let the
            // workspace reapply the configured hidden-entry default.
            if table.filter().is_some() {
                table.set_filter("");
            }
            if table.show_hidden() {
                table.set_show_hidden(false);
            }
            table
        });
        let shared = new_shared_with_cache(cache);
        {
            let mut table = lock_or_recover(&shared.table);
            if !shared.cached_refresh {
                let (key, direction) = previous.sort();
                table.set_sort(key, direction);
            }
            table.set_known_dir_size(known_dir_size);
        }
        Self::open_with_watch_shared(provider, path, clock, policy, shared)
    }

    fn open_with_watch_shared(
        provider: Arc<dyn VfsProvider + Send + Sync>,
        path: VPath,
        clock: Arc<dyn Clock>,
        policy: ListingDeadlinePolicy,
        shared: Arc<Shared>,
    ) -> Result<Self> {
        let provider_ref = Arc::downgrade(&provider);

        let worker_shared = Arc::clone(&shared);
        let worker_provider = Arc::clone(&provider);
        let worker_path = path.clone();
        let enum_clock = Arc::clone(&clock);
        thread::spawn(move || {
            enumerate_worker(
                &worker_shared,
                worker_provider,
                worker_path,
                enum_clock.as_ref(),
                policy,
                None,
            );
        });

        let mut watch_active = false;
        if provider.capabilities().watch {
            if let Ok(watch_stream) = provider.watch(&path) {
                *lock_or_recover(&shared.watch_wake) = Some(watch_stream.wake_handle());
                // F77 diagnosis: clone the stream's diag (depth, peak)
                // counters into `shared` BEFORE the stream itself is moved
                // into the worker thread below — `ListingSession::diag_sizes`
                // reads these from outside that thread. No-op (empty block)
                // with the feature off.
                #[cfg(feature = "soak-diag")]
                {
                    let _ = shared.diag_watch_channel.set(watch_stream.diag_counters());
                }
                let watch_shared = Arc::clone(&shared);
                let watch_provider = Arc::clone(&provider);
                let watch_path = path.clone();
                thread::spawn(move || {
                    watch_worker_loop(
                        &watch_shared,
                        watch_stream,
                        watch_provider.as_ref(),
                        &watch_path,
                        clock.as_ref(),
                    );
                });
                watch_active = true;
            }
            // `provider.watch` erroring is the same graceful degradation as
            // an unsupported capability: no worker, no error surfaced here.
        }

        Ok(Self {
            shared,
            path,
            provider: provider_ref,
            watch_active,
        })
    }

    /// Whether a live watch worker thread is feeding this session.
    pub(crate) fn has_watch_worker(&self) -> bool {
        self.watch_active
    }

    /// Whether an explicit background rescan is currently running.
    pub(crate) fn has_pending_rescan(&self) -> bool {
        lock_or_recover(&self.shared.rescan_state).running
    }

    /// Schedule one background in-place [`rescan`] for this session.
    ///
    /// Serialized per session: at most one rescan thread runs at a time, and
    /// concurrent requests coalesce into a single follow-up pass so an older
    /// listing can never overwrite a newer mutation.
    pub(crate) fn request_rescan(&self) {
        request_rescan(&self.shared, &self.provider, &self.path);
    }

    /// Toggle coarse watch mode while a bulk Quickthorn operation mutates this
    /// watched directory. Leaving coarse mode after any suppressed event
    /// schedules one in-place background rescan and returns `true`.
    pub(crate) fn set_coarse_watch(&self, active: bool) -> bool {
        let was_active = self.shared.coarse_watch.swap(active, Ordering::AcqRel);
        if was_active && !active && self.shared.coarse_watch_dirty.swap(false, Ordering::AcqRel) {
            return request_rescan(&self.shared, &self.provider, &self.path);
        }
        false
    }

    #[cfg(test)]
    pub(crate) fn test_watch_metadata_reads(&self) -> u64 {
        self.shared.test_watch_metadata_reads.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    pub(crate) fn is_coarse_watch(&self) -> bool {
        self.shared.coarse_watch.load(Ordering::Acquire)
    }

    /// The caller can request a rescan from a worker without prolonging this
    /// session's lifetime or keeping a detached provider mounted.
    pub(crate) fn rescan_request(&self) -> impl FnOnce() -> bool + Send + 'static {
        let shared = Arc::downgrade(&self.shared);
        let provider = self.provider.clone();
        let path = self.path.clone();
        move || {
            shared
                .upgrade()
                .is_some_and(|shared| request_rescan(&shared, &provider, &path))
        }
    }

    /// Subscribe to [`ListingUpdated`] notifications.
    ///
    /// Single-subscriber only (`std::sync::mpsc`, not a broadcast channel):
    /// calling this more than once on the same session returns an
    /// already-disconnected `Receiver` (immediate `Err` from `recv`/
    /// `try_recv`) for every call after the first, rather than panicking —
    /// misuse here shouldn't crash a caller, it just means only the first
    /// subscriber ever sees anything.
    /// The workspace installs a pre-patch watch observer on open folder
    /// sessions (composing project places and, when active, space-usage
    /// staleness). It does not subscribe to anything by itself.
    pub(crate) fn on_watch_batch(&self, observer: WatchBatchObserver) {
        *lock_or_recover(&self.shared.watch_observer) = Some(observer);
    }

    /// Install or clear the insert-time directory size lookup on this listing.
    pub(crate) fn set_known_dir_size(&self, lookup: Option<crate::listing::KnownDirSizeLookup>) {
        lock_or_recover(&self.shared.table).set_known_dir_size(lookup);
    }

    #[cfg(test)]
    pub(crate) fn known_dir_size_lookup_count(&self) -> usize {
        lock_or_recover(&self.shared.table).known_dir_size_lookup_count()
    }

    pub fn events(&self) -> Receiver<ListingUpdated> {
        let mut slot = lock_or_recover(&self.shared.event_rx);
        slot.take().unwrap_or_else(|| mpsc::channel().1)
    }

    /// Bounded window over the current (possibly still-landing) view. Never
    /// blocks on provider I/O — only takes the table lock.
    ///
    /// `generation`: [`ListingTable::query_window`] always fills this with
    /// `0` (it has no session context) — this method OVERWRITES that `0`
    /// with [`Self::generation`], the session's real monotonically
    /// increasing counter. A session is the single source of truth for
    /// `generation` once one exists; the table-level `0` only ever surfaces
    /// when a `ListingTable` is queried with no owning session (documented
    /// there).
    ///
    /// `complete`: same story — [`ListingTable::query_window`] always fills
    /// this with `true` (no session, nothing to stream), and this method
    /// overwrites it with [`Self::is_complete`], the session's real
    /// "has enumeration finished landing every entry" flag. This is what a
    /// remote frontend polls (`quickthorn_api::WindowResult::complete`) instead
    /// of reaching for `Self::is_complete` directly — the wire-level answer
    /// to "is this listing still streaming?" (ADR-0004).
    pub fn query_window(&self, offset: u64, len: u32) -> WindowResult {
        let table = lock_table_for_window(&self.shared.table, len);
        let mut result = table.query_window(offset, len);
        if len == 0 {
            result.total = table.active_view_len() as u64;
        }
        self.run_window_snapshot_interleave();
        result.source_id = self.shared.source_id;
        result.generation = self.generation();
        result.complete = self.is_complete();
        result.initial_read_count =
            (!result.complete && !self.shared.cached_refresh).then_some(table.len() as u64);
        self.decorate_enumeration_observability(&mut result);
        drop(table);
        result
    }

    /// Like [`Self::query_window`], but also returns each row's [`EntryId`],
    /// aligned by index, from the SAME table-lock acquisition — one lock
    /// hold, not one-per-row.
    ///
    /// # Why this exists (fix-round finding, group 7)
    /// `workspace::Tab::query_window` used to call [`Self::query_window`]
    /// once, then [`Self::id_at`] once PER ROW to recover the id behind
    /// each one, for its `selected` decoration — each of those a SEPARATE
    /// lock acquisition. A batch landing (or a watch patch applying)
    /// between any two of those acquisitions shifts view indices, so a
    /// later `id_at(i)` could name a DIFFERENT entry than the row already
    /// fetched at that position — attaching `selected` to the wrong row,
    /// transiently, on the repaint path, while also contending the table
    /// lock N+1 times against the enumeration batcher for one window.
    /// Reading rows and ids together, once, under one lock, makes that
    /// class of bug structurally impossible: nothing else can touch the
    /// table between "read the row" and "read its id" when there is no gap
    /// between them for another lock acquisition to land in.
    ///
    /// Validate Cut slot stamps while the rows and ids are read, so a watch
    /// patch cannot replace a staged row between validation and decoration.
    #[cfg(test)]
    pub(crate) fn query_window_with_ids(
        &self,
        offset: u64,
        len: u32,
        pending: Option<(u64, &HashMap<EntryId, u64>)>,
    ) -> (WindowResult, Vec<EntryId>) {
        self.query_window_with_colors(offset, len, pending, None)
    }

    pub(crate) fn query_window_with_colors(
        &self,
        offset: u64,
        len: u32,
        pending: Option<(u64, &HashMap<EntryId, u64>)>,
        mut colors: Option<crate::file_colors::FileColorEvaluator<'_>>,
    ) -> (WindowResult, Vec<EntryId>) {
        let table = lock_table_for_window(&self.shared.table, len);
        let (mut result, ids) = table.query_window_with_ids(offset, len);
        if len == 0 {
            result.total = table.active_view_len() as u64;
        }
        if let Some((epoch, stamps)) = pending {
            if self.shared.enumeration_epoch.load(Ordering::SeqCst) == epoch {
                for (row, id) in result.rows.iter_mut().zip(&ids) {
                    row.pending_cut = stamps
                        .get(id)
                        .is_some_and(|stamp| table.slot_stamp(*id) == Some(*stamp));
                }
            }
        }
        // The per-row object token travels with the window it was read from:
        // minting it later, under a second lock, is exactly the stale-slot
        // hazard this method's one-acquisition shape exists to close.
        let epoch = self.shared.enumeration_epoch.load(Ordering::SeqCst);
        for (row, id) in result.rows.iter_mut().zip(&ids) {
            row.entry_token = Some(entry_token_for(&table, epoch, *id));
            if let Some(colors) = &mut colors {
                // IDs and attributes must come from the same table snapshot as the rows.
                let attributes = table.entry_attributes(*id).unwrap_or_default();
                row.file_color = colors.color_for(row, &row.name, attributes);
            }
        }
        result.file_colors_recheck_at = colors.and_then(|colors| colors.recheck_at());
        result.source_id = self.shared.source_id;
        result.generation = self.generation();
        result.complete = self.is_complete();
        result.initial_read_count =
            (!result.complete && !self.shared.cached_refresh).then_some(table.len() as u64);
        self.decorate_enumeration_observability(&mut result);
        drop(table);
        (result, ids)
    }

    /// Resolve a window's native names together, rejecting any intervening
    /// listing mutation that could have recycled the supplied slot IDs.
    /// Listing-time attribute flags for window ids; all `None` once the
    /// generation moved, like [`Self::window_native_names`].
    pub(crate) fn window_attributes(
        &self,
        generation: u64,
        ids: &[Option<EntryId>],
    ) -> Vec<Option<quickthorn_vfs::EntryAttributes>> {
        let table = lock_or_recover(&self.shared.table);
        if self.generation() != generation {
            return vec![None; ids.len()];
        }
        ids.iter().map(|&id| table.entry_attributes(id?)).collect()
    }

    pub(crate) fn window_native_names(
        &self,
        generation: u64,
        ids: &[Option<EntryId>],
    ) -> Vec<Option<VfsName>> {
        let table = lock_or_recover(&self.shared.table);
        if self.generation() != generation {
            return vec![None; ids.len()];
        }
        ids.iter()
            .map(|&id| table.chosen_entry(id?).map(|entry| entry.name.clone()))
            .collect()
    }

    /// Fill wire-level enumeration phase / failure from this session.
    ///
    /// A bare [`ListingTable`] window defaults to Complete; the session is
    /// the source of truth once one exists (same pattern as `generation` /
    /// `complete`).
    fn decorate_enumeration_observability(&self, result: &mut WindowResult) {
        result.enumeration_phase = match self.enumeration_phase() {
            EnumerationPhase::Streaming => ApiEnumerationPhase::Streaming,
            EnumerationPhase::Slow => ApiEnumerationPhase::Slow,
            EnumerationPhase::Complete => ApiEnumerationPhase::Complete,
            EnumerationPhase::Failed => ApiEnumerationPhase::Failed,
            EnumerationPhase::Stalled => ApiEnumerationPhase::Stalled,
            EnumerationPhase::Cancelled => ApiEnumerationPhase::Cancelled,
        };
        result.listing_error = match self.enumeration_phase() {
            EnumerationPhase::Failed => self.first_error().map(ApiError::from),
            // Stalled/Cancelled are not errors — elapsed time and an
            // explicit cancel both carry no listing_error.
            _ => None,
        };
    }

    /// Re-sort the current view. A view change, so it bumps [`Self::generation`]
    /// and emits a [`ListingUpdated`], just like a landed batch does.
    pub fn set_sort(&self, key: SortKey, direction: SortDirection) {
        let mut table = lock_or_recover(&self.shared.table);
        table.set_sort(key, direction);
        self.shared.bump_and_emit_locked(&table);
    }

    pub(crate) fn fold_sections(&self, group: Option<&str>, collapsed: bool) -> bool {
        let mut table = lock_table_ready(&self.shared.table);
        let changed = table.fold(group, collapsed);
        if changed {
            self.shared.bump_and_emit_locked(&table);
        }
        changed
    }

    pub(crate) fn calendar(&self, bounds: Option<crate::workspace::timeline::Bounds>) {
        let mut table = lock_or_recover(&self.shared.table);
        if table.calendar(bounds) {
            self.shared.bump_and_emit_locked(&table);
        }
    }

    pub(crate) fn set_sections(&self, mode: Option<crate::listing::SectionOrder>) -> bool {
        let mut table = lock_or_recover(&self.shared.table);
        let changed = table.set_sections(mode);
        if changed {
            self.shared.bump_and_emit_locked(&table);
        }
        changed
    }

    /// Ordering shown in the pane, including the temporary Timeline order.
    pub(crate) fn display_order(&self) -> (SortKey, SortDirection) {
        lock_or_recover(&self.shared.table).display_order()
    }

    /// User sort retained for navigation and session persistence.
    pub fn sort(&self) -> (SortKey, SortDirection) {
        lock_or_recover(&self.shared.table).sort()
    }

    /// Narrow the current view to entries matching `pattern` (see
    /// [`ListingTable::set_filter`] for pattern semantics). A view change,
    /// so it bumps [`Self::generation`] and emits a [`ListingUpdated`].
    pub fn set_filter(&self, pattern: &str) {
        let mut table = lock_or_recover(&self.shared.table);
        table.set_filter(pattern);
        self.shared.bump_and_emit_locked(&table);
    }

    /// Clear the active filter, reverting to the full sorted view. A view
    /// change, so it bumps [`Self::generation`] and emits a [`ListingUpdated`].
    pub fn clear_filter(&self) {
        let mut table = lock_or_recover(&self.shared.table);
        table.clear_filter();
        self.shared.bump_and_emit_locked(&table);
    }

    /// The active filter pattern, if any.
    pub fn filter(&self) -> Option<String> {
        lock_or_recover(&self.shared.table)
            .filter()
            .map(str::to_owned)
    }

    /// Whether hidden entries currently participate in the view (Task 5.1).
    pub fn show_hidden(&self) -> bool {
        lock_or_recover(&self.shared.table).show_hidden()
    }

    /// Set the hidden-entry visibility predicate. A view change, so it
    /// bumps [`Self::generation`] and emits a [`ListingUpdated`], exactly
    /// like [`Self::set_sort`]/[`Self::set_filter`] — see
    /// [`ListingTable::set_show_hidden`] for how it composes with the
    /// active filter.
    pub fn set_show_hidden(&self, show_hidden: bool) {
        let mut table = lock_or_recover(&self.shared.table);
        table.set_show_hidden(show_hidden);
        self.shared.bump_and_emit_locked(&table);
    }

    /// Position of `id` in the current active view (sorted, and filtered
    /// when a filter is active) — `None` once `id` no longer names a live
    /// entry in that view (removed, or filtered out).
    ///
    /// Task 5.7 (`workspace::Tab`'s cursor): a cursor is stored as a stable
    /// [`EntryId`], never a view index, precisely so this can be
    /// recomputed after every `set_sort`/`set_filter` instead of going
    /// stale. See [`ListingTable::position_of`].
    pub fn position_of(&self, id: EntryId) -> Option<u64> {
        lock_table_ready(&self.shared.table)
            .position_of(id)
            .map(|index| index as u64)
    }

    /// The id of the entry at `index` in the current active view, or `None`
    /// if `index` is out of range. See [`ListingTable::id_at`].
    ///
    /// **No production caller.** Anything that STORES the id it gets back must
    /// use [`Self::resolve_id_at`] instead, which also reports the enumeration
    /// the id belongs to — see that method for why the two-step form is a
    /// defect (F65). What is left here is test code that only needs to name an
    /// entry it is about to look up again immediately, plus this crate's own
    /// fixtures; kept rather than deleted for exactly that reason.
    pub fn id_at(&self, index: u64) -> Option<EntryId> {
        lock_table_ready(&self.shared.table).id_at(index as usize)
    }

    /// Every id in the current active view (post sort and filter). See
    /// [`ListingTable::view_ids`].
    ///
    /// **No production caller** — see [`Self::id_at`]'s note; the storing
    /// callers use [`Self::resolve_view_ids`].
    pub fn view_ids(&self) -> Vec<EntryId> {
        lock_table_ready(&self.shared.table).view_ids()
    }

    /// Ids in the current active view matching `pattern`. See
    /// [`ListingTable::matching_view_ids`].
    ///
    /// **No production caller** — see [`Self::id_at`]'s note; the storing
    /// callers use [`Self::resolve_matching_view_ids`].
    pub fn matching_view_ids(&self, pattern: &str) -> Vec<EntryId> {
        lock_table_ready(&self.shared.table).matching_view_ids(pattern)
    }

    /// Run (and disarm) this thread's [`BEFORE_VIEW_RESOLVE`] hook, if one is
    /// armed. Compiles to nothing outside `cfg(test)`.
    fn run_view_resolve_interleave(&self) {
        #[cfg(test)]
        {
            // Taken out of the cell BEFORE the call, so a hook that itself
            // resolves view ids re-borrows nothing.
            let hook = BEFORE_VIEW_RESOLVE.with(|slot| slot.borrow_mut().take());
            if let Some(hook) = hook {
                hook(self);
            }
        }
    }

    /// Run (and disarm) this thread's [`AFTER_WINDOW_SNAPSHOT`] hook.
    fn run_window_snapshot_interleave(&self) {
        #[cfg(test)]
        {
            let armed = AFTER_WINDOW_SNAPSHOT.with(|slot| slot.replace(false));
            if armed {
                let lock_held = match self.shared.table.try_lock() {
                    Ok(mut table) => {
                        // Old split-lock query path: the row copy's guard was
                        // already dropped. Mutate now, guaranteeing it returns
                        // old rows with the new generation.
                        table.set_sort(SortKey::Size, SortDirection::Desc);
                        self.shared.bump_and_emit_locked(&table);
                        false
                    }
                    Err(std::sync::TryLockError::Poisoned(poisoned)) => {
                        let mut table = poisoned.into_inner();
                        table.set_sort(SortKey::Size, SortDirection::Desc);
                        self.shared.bump_and_emit_locked(&table);
                        false
                    }
                    Err(std::sync::TryLockError::WouldBlock) => true,
                };
                WINDOW_SNAPSHOT_LOCK_HELD.with(|slot| slot.set(Some(lock_held)));
            }
        }
    }

    /// The full row for `id`, independent of the active sort/filter view —
    /// `None` only once `id` no longer names a live entry at all (a
    /// filtered-out entry still resolves; the row it names hasn't gone
    /// anywhere, only its view membership has).
    ///
    /// Task 5.4 (`nav.enter`/`nav.open_in_other_pane`): resolving a tab's
    /// cursor to the name it should navigate into goes through this rather
    /// than a window query, since the cursor's entry may not be in the
    /// current filtered view at all.
    pub fn entry(&self, id: EntryId) -> Option<Row> {
        let table = lock_or_recover(&self.shared.table);
        table.get(id).map(row_from)
    }

    /// Facts for every still-valid selected id, under one table lock.
    /// Missing ids are omitted; parent exclusion is applied by the helper.
    pub(crate) fn selection_entry_inputs(
        &self,
        selected: &HashSet<EntryId>,
    ) -> Vec<crate::SelectionEntryInput> {
        // Nothing to summarize — and no table lock or whole-view set. The
        // pane asks after every landed batch, so a 135k-entry listing
        // otherwise rebuilt a 135k set per batch while it was streaming.
        if selected.is_empty() {
            return Vec::new();
        }
        let table = lock_or_recover(&self.shared.table);
        // When no filter is active and streaming is settled, every occupied
        // visible entry is in `view` — avoid allocating a 100k-entry HashSet
        // of view IDs on every selection summary query.
        if table.filter().is_none() && table.pending_view_is_empty() {
            let show_hidden = table.show_hidden();
            return selected
                .iter()
                .copied()
                .filter_map(|id| {
                    let row = table.get(id)?;
                    Some(crate::SelectionEntryInput {
                        is_parent: false,
                        in_view: show_hidden || !row.is_hidden(),
                        is_dir: row.is_dir(),
                        size: row.size(),
                        size_known: row.size_cached(),
                    })
                })
                .collect();
        }
        let in_view: HashSet<EntryId> = table.view_ids().into_iter().collect();
        selected
            .iter()
            .copied()
            .filter_map(|id| {
                let row = table.get(id)?;
                Some(crate::SelectionEntryInput {
                    is_parent: false,
                    in_view: in_view.contains(&id),
                    is_dir: row.is_dir(),
                    size: row.size(),
                    size_known: row.size_cached(),
                })
            })
            .collect()
    }

    /// Export exact basenames from one source, epoch and rendered generation.
    /// The caller bounds the id count; this accessor bounds bytes before cloning.
    /// Names and listed facts are copied under the same identity-checked lock.
    #[cfg(test)]
    pub(crate) fn export_names(
        &self,
        expected_epoch: u64,
        source_id: u64,
        expected_generation: u64,
        ids: &[EntryId],
        fallback_index: Option<u64>,
    ) -> Result<Vec<quickthorn_vfs::VfsName>> {
        self.export_rows(
            expected_epoch,
            source_id,
            expected_generation,
            ids,
            fallback_index,
        )
        .map(|rows| rows.into_iter().map(|(name, _)| name).collect())
    }

    pub(crate) fn export_rows(
        &self,
        expected_epoch: u64,
        source_id: u64,
        expected_generation: u64,
        ids: &[EntryId],
        fallback_index: Option<u64>,
    ) -> Result<Vec<(quickthorn_vfs::VfsName, quickthorn_api::Row)>> {
        let table = lock_table_ready(&self.shared.table);
        if source_id == 0 || source_id != self.shared.source_id {
            return Err(CoreError::InvalidArguments {
                id: "file.export".into(),
                message: "The source listing was replaced; select the files again".into(),
            });
        }
        let actual = self.generation();
        if actual != expected_generation {
            return Err(CoreError::CursorGenerationMismatch {
                expected: expected_generation,
                actual,
            });
        }
        if self.shared.enumeration_epoch.load(Ordering::SeqCst) != expected_epoch {
            return Err(CoreError::NothingChosen);
        }
        let fallback = fallback_index
            .and_then(|index| usize::try_from(index).ok())
            .and_then(|index| table.id_at(index));
        let ids = if ids.is_empty() {
            fallback.as_slice()
        } else {
            ids
        };
        if ids.is_empty() {
            return Err(CoreError::NothingChosen);
        }
        let mut names = Vec::with_capacity(ids.len());
        let mut bytes = 0usize;
        for id in ids {
            let name = table.raw_name(*id).ok_or(CoreError::NothingChosen)?;
            let text = name
                .as_os_str()
                .to_str()
                .ok_or_else(|| CoreError::InvalidArguments {
                    id: "file.export".into(),
                    message: "This filename cannot be represented exactly as UTF-8".into(),
                })?;
            bytes = bytes.saturating_add(text.len());
            if bytes > quickthorn_api::MAX_FILE_HANDOFF_BYTES {
                return Err(CoreError::TransferCaptureLimit {
                    field: "bytes".into(),
                    max: quickthorn_api::MAX_FILE_HANDOFF_BYTES as u64,
                });
            }
            let row = table.get(*id).ok_or(CoreError::NothingChosen)?;
            // The parent entry is not stored, so it has no id to export.
            names.push((name.clone(), row_from(row)));
        }
        if names.is_empty() {
            return Err(CoreError::NothingChosen);
        }
        Ok(names)
    }

    /// Read bounded listing ownership and, for cursor fallback only, its
    /// object token while holding the listing-table lock. No selection IDs
    /// or row payloads leave this observation. Marks on files that are gone
    /// choose nothing, so the cursor is what a user sees as chosen then.
    pub(crate) fn capture_chosen_identity(
        &self,
        expected_epoch: u64,
        cursor: Option<EntryId>,
        marks: &HashSet<EntryId>,
    ) -> Result<(u64, u64, Option<String>)> {
        let table = lock_or_recover(&self.shared.table);
        let epoch = self.shared.enumeration_epoch.load(Ordering::SeqCst);
        if epoch != expected_epoch {
            return Err(CoreError::ContextScopeStale);
        }
        let token = if marks.iter().any(|id| table.get(*id).is_some()) {
            None
        } else {
            let id = cursor
                .filter(|id| table.get(*id).is_some())
                .ok_or(CoreError::NothingChosen)?;
            Some(entry_token_for(&table, epoch, id))
        };
        Ok((self.generation(), epoch, token))
    }

    /// Validate and copy every chosen native name under one table lock.
    /// Watch workers cannot recycle a slot between these checks and reads.
    pub(crate) fn resolve_captured_chosen(
        &self,
        capture: &quickthorn_api::ChosenSource,
        ids: &[EntryId],
        cursor: Option<EntryId>,
    ) -> Result<Vec<VfsName>> {
        self.resolve_captured_chosen_with(capture, ids, cursor, |entry, _| entry.name.clone())
    }

    /// Project native identities and only the facts a consumer needs under
    /// the same fenced table read, without allocating presentation Rows.
    pub(crate) fn resolve_captured_chosen_with<T>(
        &self,
        capture: &quickthorn_api::ChosenSource,
        ids: &[EntryId],
        cursor: Option<EntryId>,
        mut project: impl FnMut(crate::listing::ChosenEntryRef<'_>, EntryId) -> T,
    ) -> Result<Vec<T>> {
        self.run_view_resolve_interleave();
        let table = lock_or_recover(&self.shared.table);
        let quickthorn_api::ChosenSource::Directory {
            source_id,
            generation,
            epoch,
            cursor_token,
            ..
        } = capture
        else {
            return Err(CoreError::ContextScopeStale);
        };
        let actual = self.generation();
        if actual != *generation {
            return Err(CoreError::CursorGenerationMismatch {
                expected: *generation,
                actual,
            });
        }
        if *source_id == 0
            || self.shared.source_id != *source_id
            || self.shared.enumeration_epoch.load(Ordering::SeqCst) != *epoch
        {
            return Err(CoreError::ContextScopeStale);
        }
        if ids.is_empty() {
            let id = cursor
                .filter(|id| table.get(*id).is_some())
                .ok_or(CoreError::ContextScopeStale)?;
            if cursor_token.as_deref() != Some(entry_token_for(&table, *epoch, id).as_str()) {
                return Err(CoreError::ContextScopeStale);
            }
            return table
                .chosen_entry(id)
                .map(|entry| vec![project(entry, id)])
                .ok_or(CoreError::ContextScopeStale);
        }
        if cursor_token.is_some() {
            return Err(CoreError::ContextScopeStale);
        }
        // The generation is the captured one, so a mark without a row was
        // already dead then and was never part of what the user chose.
        let chosen: Vec<T> = ids
            .iter()
            .filter_map(|id| table.chosen_entry(*id).map(|entry| project(entry, *id)))
            .collect();
        if chosen.is_empty() {
            return Err(CoreError::ContextScopeStale);
        }
        Ok(chosen)
    }

    /// A transfer may outlive a view generation, but never a recycled chosen
    /// slot. Compare stamps and epoch together under the same table lock.
    pub(crate) fn transfer_entries_current(
        &self,
        epoch: u64,
        entries: impl Iterator<Item = (EntryId, u64)>,
    ) -> bool {
        let table = lock_or_recover(&self.shared.table);
        self.shared.enumeration_epoch.load(Ordering::SeqCst) == epoch
            && entries
                .into_iter()
                .all(|(id, stamp)| table.slot_stamp(id) == Some(stamp))
    }

    /// Resolve every id in `ids` **under one acquisition of the table lock**,
    /// and only while `expected_epoch` still matches this session's
    /// [`Self::enumeration_epoch`] — `None` the moment it does not.
    ///
    /// This is the read-side twin of [`DirectorySizeHandle::apply`], and it
    /// exists for the same reason that one compares under the lock rather
    /// than around it. ADR-0011 requires a holder to re-check the epoch
    /// "under the same lock acquisition as the write **or read** that uses
    /// it", and [`rescan`] is what makes that wording load-bearing: it
    /// installs the fresh table and bumps `enumeration_epoch` **while still
    /// holding this lock**, so a reader that takes the lock sees either
    /// (old table, old epoch) or (new table, new epoch) — never a mix.
    ///
    /// Comparing the epoch first and resolving afterwards would leave a real
    /// window, not a theoretical one: [`Self::entry`] takes the lock
    /// separately, once per id, so a `Rescan` landing mid-loop could return
    /// a set of rows drawn from **two different enumerations**. Resolving
    /// the whole id set inside one lock hold is what closes it.
    ///
    /// `None` means every id in `ids` belongs to a superseded enumeration:
    /// [`EntryId`] is a bare slot index with no generation tag, so those ids
    /// would not fail on resolution — they would silently name whatever
    /// entries now occupy those slots (finding F60). Ids that no longer name
    /// a live entry *within the same epoch* are skipped, the same "gone"
    /// semantics [`Self::entry`] has, so the returned `Vec` may be shorter
    /// than `ids` (and is empty for an empty `ids`, which is still a
    /// meaningful answer: "the epoch is current, you asked for nothing").
    pub fn rows_within_epoch(&self, expected_epoch: u64, ids: &[EntryId]) -> Option<Vec<Row>> {
        #[cfg(test)]
        self.run_view_resolve_interleave();
        let table = lock_or_recover(&self.shared.table);
        // Under the lock, so this cannot be overtaken by `rescan` between
        // the comparison and the reads below.
        if self.shared.enumeration_epoch.load(Ordering::SeqCst) != expected_epoch {
            return None;
        }
        Some(
            ids.iter()
                .filter_map(|id| table.get(*id).map(row_from))
                .collect(),
        )
    }

    /// Capture at most `limit` selected directory names without converting
    /// native path components to display strings. The epoch check and name
    /// reads share the table lock, just like [`Self::rows_within_epoch`].
    pub(crate) fn folder_names_within_epoch(
        &self,
        expected_epoch: u64,
        ids: &[EntryId],
        limit: usize,
    ) -> Option<Vec<VfsName>> {
        self.names_within_epoch(expected_epoch, ids, limit, Some(true))
    }

    /// Resolve file names without converting them to display strings.
    pub(crate) fn file_names_within_epoch(
        &self,
        expected_epoch: u64,
        ids: &[EntryId],
    ) -> Option<Vec<VfsName>> {
        #[cfg(test)]
        self.run_view_resolve_interleave();
        self.names_within_epoch(expected_epoch, ids, ids.len(), Some(false))
    }

    /// Resolve all entry names (files and directories) without converting them
    /// to display strings.
    pub(crate) fn entry_names_within_epoch(
        &self,
        expected_epoch: u64,
        ids: &[EntryId],
    ) -> Option<Vec<VfsName>> {
        #[cfg(test)]
        self.run_view_resolve_interleave();
        self.names_within_epoch(expected_epoch, ids, ids.len(), None)
    }

    fn names_within_epoch(
        &self,
        expected_epoch: u64,
        ids: &[EntryId],
        limit: usize,
        directories: Option<bool>,
    ) -> Option<Vec<VfsName>> {
        let table = lock_or_recover(&self.shared.table);
        if self.shared.enumeration_epoch.load(Ordering::SeqCst) != expected_epoch {
            return None;
        }
        Some(
            ids.iter()
                .filter_map(|id| {
                    table
                        .get(*id)
                        .filter(|row| directories.is_none_or(|want_dir| row.is_dir() == want_dir))
                        .and_then(|_| table.raw_name(*id).cloned())
                })
                .take(limit)
                .collect(),
        )
    }

    /// [`Self::rows_within_epoch`], keeping each row paired with the id it
    /// came from and that slot's insert stamp.
    ///
    /// Same lock hold, same epoch refusal, same "an id that no longer
    /// resolves is dropped" rule — the only difference is that the caller can
    /// still tell which id each surviving row belongs to, which
    /// `rows_within_epoch`'s flattened `Vec<Row>` cannot answer. Operation
    /// capture (`workspace::reconcile`) needs the pairing to key a mark
    /// against the destination the job will write.
    ///
    /// The stamp comes from the same lock hold as the row, and for the same
    /// reason the epoch does: an id that still resolves may name a DIFFERENT
    /// object than it did before (a freed slot is recycled by the next
    /// insert), and a row of equal size and mtime cannot tell a caller that.
    /// See [`crate::ListingTable::slot_stamp`].
    pub fn ids_and_rows_within_epoch(
        &self,
        expected_epoch: u64,
        ids: &[EntryId],
    ) -> Option<Vec<(EntryId, Row, u64)>> {
        let table = lock_or_recover(&self.shared.table);
        if self.shared.enumeration_epoch.load(Ordering::SeqCst) != expected_epoch {
            return None;
        }
        Some(
            ids.iter()
                .filter_map(|id| {
                    let row = row_from(table.get(*id)?);
                    Some((*id, row, table.slot_stamp(*id)?))
                })
                .collect(),
        )
    }

    pub(crate) fn capture_names_within_epoch(
        &self,
        epoch: u64,
        ids: &[Option<EntryId>],
    ) -> ListingNameCapture {
        let table = lock_or_recover(&self.shared.table);
        let current = self.shared.enumeration_epoch.load(Ordering::SeqCst) == epoch;
        let slots = ids
            .iter()
            .map(|id| {
                let id = (*id)?;
                current
                    .then(|| table.slot_stamp(id).map(|stamp| (id, stamp)))
                    .flatten()
            })
            .collect();
        ListingNameCapture {
            shared: Arc::clone(&self.shared),
            epoch,
            slots,
        }
    }

    /// Collect at most `limit` matching names from the current sorted and filtered view.
    /// The selector borrows each name without materializing a window of rows.
    pub(crate) fn collect_visible_names<T>(
        &self,
        limit: usize,
        mut select: impl FnMut(&str, bool) -> Option<T>,
    ) -> Vec<T> {
        let table = lock_table_ready(&self.shared.table);
        table
            .visible_entries()
            .filter_map(|(_, entry)| select(entry.name.as_os_str().to_str()?, entry.flags.is_dir()))
            .take(limit)
            .collect()
    }

    pub(crate) fn find_prefix(
        &self,
        prefix: &str,
        cursor: Option<EntryId>,
        cycle: i8,
    ) -> (Option<EntryId>, u64) {
        let table = lock_table_ready(&self.shared.table);
        (
            table.find_prefix(prefix, cursor, cycle).0,
            self.shared.enumeration_epoch.load(Ordering::SeqCst),
        )
    }

    /// Validate accepted source identities while clearing marks under the
    /// listing lock, so a concurrent watch insert cannot recycle a checked id.
    pub(crate) fn clear_matching_marks_within_epoch(
        &self,
        expected_epoch: u64,
        sources: &[(EntryId, Row, u64)],
        selection: &mut HashSet<EntryId>,
    ) -> Option<ClearedSourceMarks> {
        let table = lock_or_recover(&self.shared.table);
        if self.shared.enumeration_epoch.load(Ordering::SeqCst) != expected_epoch {
            return None;
        }
        let mut cleared = 0;
        let mut surviving = Vec::new();
        for (id, row, stamp) in sources {
            let present = table.get(*id);
            if let Some(current) = present {
                if table.slot_stamp(*id) != Some(*stamp) || row_from(current) != *row {
                    continue;
                }
                if selection.remove(id) {
                    cleared += 1;
                    surviving.push((*id, row.clone(), *stamp));
                }
            } else if selection.remove(id) {
                cleared += 1;
            }
        }
        Some((cleared, surviving))
    }

    pub(crate) fn clear_selection_proof(
        &self,
        epoch: u64,
        proof: &SelectionProof,
        selected: &mut HashSet<EntryId>,
    ) -> Option<HashSet<EntryId>> {
        let table = lock_or_recover(&self.shared.table);
        if self.shared.enumeration_epoch.load(Ordering::SeqCst) != epoch {
            return None;
        }
        Some(
            proof
                .matching(&table)
                .filter(|id| selected.remove(id))
                .collect(),
        )
    }

    pub(crate) fn selection_request_covers<'a>(
        &self,
        epoch: u64,
        selected: &HashSet<EntryId>,
        folder: &VPath,
        sources: impl Iterator<Item = &'a VPath>,
    ) -> bool {
        let table = lock_or_recover(&self.shared.table);
        if self.shared.enumeration_epoch.load(Ordering::SeqCst) != epoch {
            return false;
        }
        let names: Option<HashSet<_>> = sources
            .map(|path| {
                let (name, parent) = path.segments().split_last()?;
                (parent == folder.segments()).then_some(name)
            })
            .collect();
        names.is_some_and(|names| {
            names.len() == selected.len()
                && selected
                    .iter()
                    .all(|id| table.raw_name(*id).is_some_and(|name| names.contains(name)))
        })
    }

    pub(crate) fn restore_selection_proof(
        &self,
        epoch: u64,
        proof: &SelectionProof,
        eligible: &HashSet<EntryId>,
    ) -> Option<HashSet<EntryId>> {
        let table = lock_or_recover(&self.shared.table);
        if self.shared.enumeration_epoch.load(Ordering::SeqCst) != epoch {
            return None;
        }
        Some(
            proof
                .matching(&table)
                .filter(|id| eligible.contains(id))
                .collect(),
        )
    }

    pub(crate) fn has_selection_proof(
        &self,
        epoch: u64,
        proof: &SelectionProof,
        eligible: &HashSet<EntryId>,
    ) -> bool {
        #[cfg(test)]
        proof.checks.fetch_add(1, Ordering::SeqCst);
        let table = lock_or_recover(&self.shared.table);
        self.shared.enumeration_epoch.load(Ordering::SeqCst) == epoch
            && proof.matching(&table).any(|id| eligible.contains(&id))
    }

    /// Everything cursor continuity has to record about the cursor at
    /// operation submission, from ONE acquisition of the table lock — see
    /// [`CursorCapture`] for what each part is for.
    ///
    /// `None` when the enumeration has moved on (the same refusal
    /// [`Self::ids_and_rows_within_epoch`] makes, and for the same reason) or
    /// when `cursor` is not in the active view at all — filtered out, or
    /// already gone. Neither leaves a "former ordered position" to reconcile
    /// against later, so there is nothing honest to capture.
    ///
    /// One pass over the active view, stopping at the cursor: the ids ordered
    /// after it are irrelevant, because only removals *before* the cursor can
    /// shift where its former position lands among the survivors.
    pub(crate) fn cursor_capture_within_epoch(
        &self,
        expected_epoch: u64,
        cursor: EntryId,
        marked: &HashSet<EntryId>,
    ) -> Option<CursorCapture> {
        let table = lock_or_recover(&self.shared.table);
        if self.shared.enumeration_epoch.load(Ordering::SeqCst) != expected_epoch {
            return None;
        }
        let mut ordered_before = Vec::new();
        let mut index = None;
        for (at, id) in table.view_ids().into_iter().enumerate() {
            if id == cursor {
                index = Some(at as u64);
                break;
            }
            if marked.contains(&id) {
                if let Some(stamp) = table.slot_stamp(id) {
                    ordered_before.push((id, stamp));
                }
            }
        }
        Some(CursorCapture {
            object_identity: table.object_identity(cursor),
            row: row_from(table.get(cursor)?),
            stamp: table.slot_stamp(cursor)?,
            index: index?,
            ordered_before,
        })
    }

    /// Start at most one off-lock identity probe per live slot. Only operation
    /// arrivals call this; enumeration and ordinary panel polling do no extra I/O.
    /// True means the probe is still pending. Unsupported providers fail closed.
    pub(crate) fn ensure_entry_identity(&self, epoch: u64, id: EntryId) -> bool {
        let (stamp, name, generation) = {
            let table = lock_or_recover(&self.shared.table);
            if self.enumeration_epoch() != epoch || table.object_identity(id).is_some() {
                return false;
            }
            let (Some(stamp), Some(name)) = (table.slot_stamp(id), table.raw_name(id)) else {
                return false;
            };
            (stamp, name.clone(), self.generation())
        };
        let key = (epoch, id, stamp, generation);
        let mut probes = lock_or_recover(&self.shared.identity_probes);
        if let Some(pending) = probes.get(&key) {
            return *pending;
        }
        if probes.len() >= 16 {
            let completed = probes
                .iter()
                .find_map(|(key, pending)| (!pending).then_some(*key));
            if let Some(completed) = completed {
                probes.remove(&completed);
            } else {
                return false;
            }
        }
        let Some(provider) = self.provider.upgrade() else {
            return false;
        };
        probes.insert(key, true);
        let shared = Arc::clone(&self.shared);
        let mut path = self.path.clone();
        path.push(name);
        drop(probes);
        let failed = Arc::clone(&shared);
        if thread::Builder::new()
            .name("quickthorn-arrival-identity".into())
            .spawn(move || {
                let identity = provider.observe_identity(&path).ok().flatten();
                if let Some(identity) = identity {
                    bind_identity_if_unchanged(&shared, epoch, generation, id, stamp, identity);
                }
                lock_or_recover(&shared.identity_probes).insert(key, false);
            })
            .is_err()
        {
            lock_or_recover(&failed.identity_probes).insert(key, false);
        }
        true
    }

    /// [`Self::ensure_entry_identity`] for one row, observed now on the
    /// caller's thread instead of by a background probe. True means a listing
    /// change raced the observation and the caller should ask again later.
    ///
    /// For a rename's owed cursor landing only: on providers whose listing
    /// carries no identity (Windows local), an async probe left a window in
    /// which the tab's dead cursor id, recycled into the destination row,
    /// already showed the renamed row while the landing still read `Waiting`
    /// — so a key press in that window superseded a landing that had in fact
    /// happened. One observation of one row, never a listing or copy row.
    pub(crate) fn observe_entry_identity_now(&self, epoch: u64, id: EntryId) -> bool {
        let (stamp, name, generation) = {
            let table = lock_or_recover(&self.shared.table);
            if self.enumeration_epoch() != epoch || table.object_identity(id).is_some() {
                return false;
            }
            let (Some(stamp), Some(name)) = (table.slot_stamp(id), table.raw_name(id)) else {
                return false;
            };
            (stamp, name.clone(), self.generation())
        };
        let Some(provider) = self.provider.upgrade() else {
            return false;
        };
        let mut path = self.path.clone();
        path.push(name);
        let Some(identity) = provider.observe_identity(&path).ok().flatten() else {
            return false;
        };
        !bind_identity_if_unchanged(&self.shared, epoch, generation, id, stamp, identity)
    }

    pub(crate) fn object_identity_within_epoch(
        &self,
        expected_epoch: u64,
        id: EntryId,
    ) -> Option<quickthorn_vfs::ObjectIdentity> {
        let table = lock_or_recover(&self.shared.table);
        if self.shared.enumeration_epoch.load(Ordering::SeqCst) != expected_epoch {
            return None;
        }
        table.object_identity(id)
    }

    /// Capture a clipboard export's named slots in one table observation.
    /// Any intervening listing change makes its generation stale; never
    /// acquire replacement identity on behalf of an earlier export.
    pub(crate) fn capture_named_stamps(
        &self,
        epoch: u64,
        source_id: u64,
        generation: u64,
        names: &[&str],
    ) -> HashMap<EntryId, u64> {
        let table = lock_or_recover(&self.shared.table);
        if self.shared.enumeration_epoch.load(Ordering::SeqCst) != epoch
            || self.shared.source_id != source_id
            || self.generation() != generation
        {
            return HashMap::new();
        }
        let mut wanted: HashSet<&str> = names.iter().copied().collect();
        table
            .view_ids()
            .into_iter()
            .filter_map(|id| {
                let row = table.get(id)?;
                if !wanted.remove(row.name()) {
                    return None;
                }
                Some((id, table.slot_stamp(id)?))
            })
            .collect()
    }

    /// Resolve `names` to the ids currently naming them in the active view,
    /// **together with the enumeration epoch those ids belong to**, all under
    /// one acquisition of the table lock.
    ///
    /// The epoch is returned rather than checked because this is the *write*
    /// side: a caller resolving a basename is choosing a NEW id (a restored
    /// session rebinding by name, `find.jump` landing the cursor on a hit,
    /// `find.feed_to_listbox` ticking hits), so there is no prior epoch to
    /// compare against — what it needs is to record which enumeration the id
    /// it just obtained came from.
    ///
    /// Returning them together is the whole point. Reading the epoch and
    /// resolving the name in two steps lets a `Rescan` commit in between, and
    /// the caller then files a CURRENT id under a STALE epoch — which every
    /// epoch-checked reader ([`Self::rows_within_epoch`]) refuses, producing a
    /// "nothing chosen" for a cursor or selection the user can see. That is
    /// not hypothetical: it is reproducible whenever a rescan lands while an
    /// enumeration is still streaming (see `workspace::find`'s
    /// `find_jump_leaves_the_cursor_usable_when_a_rescan_lands_during_its_wait`).
    ///
    /// The result is **aligned with `names`** — `None` where the name is not
    /// in the view — so a caller resolving a cursor name and a selection in
    /// one call can tell them apart without a second lookup. First match wins
    /// on duplicates (both on repeated view entries and on repeated inputs).
    ///
    /// One pass over the view, indexed by the *requested* names — O(view +
    /// names), not O(view × names). The difference is a lock-hold, not a
    /// micro-optimisation: everything else that touches this listing (every
    /// `query_window` repaint, the enumeration worker, the watch worker)
    /// blocks for the whole call, and a nested scan measured 686 ms for a
    /// 20k-entry `select.all` restore. The map keys borrow from `names`
    /// rather than from the table, because [`crate::listing::RowRef::name`]
    /// borrows from the `RowRef` and cannot outlive it.
    pub fn resolve_basenames<S: AsRef<str>>(&self, names: &[S]) -> (Vec<Option<EntryId>>, u64) {
        let mut wanted: HashMap<&str, Option<EntryId>> =
            names.iter().map(|name| (name.as_ref(), None)).collect();

        let table = lock_or_recover(&self.shared.table);
        let epoch = self.shared.enumeration_epoch.load(Ordering::SeqCst);
        for id in table.view_ids() {
            let Some(row) = table.get(id) else { continue };
            if let Some(slot) = wanted.get_mut(row.name()) {
                slot.get_or_insert(id);
            }
        }
        drop(table);

        let ids = names
            .iter()
            .map(|name| wanted.get(name.as_ref()).copied().flatten())
            .collect();
        (ids, epoch)
    }

    /// Locate an exact platform-native name in the current view.
    pub(crate) fn resolve_native_name(&self, name: &std::ffi::OsStr) -> (Option<EntryId>, u64) {
        let table = lock_or_recover(&self.shared.table);
        let epoch = self.shared.enumeration_epoch.load(Ordering::SeqCst);
        let id = table
            .visible_entries()
            .find_map(|(id, entry)| (entry.name.as_os_str() == name).then_some(id));
        (id, epoch)
    }

    /// Every id in the current active view, **together with the enumeration
    /// epoch those ids belong to**, from one acquisition of the table lock.
    ///
    /// The view-based twin of [`Self::resolve_basenames`], and it exists for
    /// the same reason: `select.invert`/`select.all` file the ids they get back
    /// as a tab's selection, so what they need is not "is my epoch still
    /// current" (the read side's question) but "which enumeration did these ids
    /// come from". Reading the epoch and resolving the ids as two steps lets a
    /// `Rescan` commit in between and files CURRENT ids under a STALE epoch,
    /// which every epoch-checked reader ([`Self::rows_within_epoch`]) then
    /// refuses — "nothing chosen" for a selection the user can see. That is
    /// finding F65, and it is why the pair is returned rather than left to the
    /// caller to assemble.
    ///
    /// Pairing them is sound because [`rescan`] installs the fresh table and
    /// bumps `enumeration_epoch` **while holding this same lock**, so a reader
    /// inside the lock sees either (old table, old epoch) or (new table, new
    /// epoch) — never a mix.
    ///
    /// One pass, and nothing but the copy runs under the lock:
    /// `resolve_basenames` shipped an O(names × view) nested scan that measured
    /// 686 ms of continuous hold on a 20k-entry restore before it was fixed,
    /// and everything else touching this listing (every `query_window` repaint,
    /// the enumeration worker, the watch worker) blocks for the whole call.
    pub fn resolve_view_ids(&self) -> (Vec<EntryId>, u64) {
        self.run_view_resolve_interleave();
        let table = lock_table_ready(&self.shared.table);
        let epoch = self.shared.enumeration_epoch.load(Ordering::SeqCst);
        (table.view_ids(), epoch)
    }

    pub(crate) fn directory_compare_view(&self) -> DirectoryCompareView {
        let provider = self.provider.upgrade();
        let case_insensitive = provider
            .as_deref()
            .is_some_and(|provider| provider.case_insensitive_names(&self.path));
        let content_identity_source = provider
            .as_deref()
            .and_then(|provider| provider.content_identity_source(&self.path));
        let table = lock_table_ready(&self.shared.table);
        DirectoryCompareView {
            epoch: self.enumeration_epoch(),
            generation: self.generation(),
            case_insensitive,
            content_identity_source,
            entries: table
                .visible_entries()
                .map(|(id, entry)| DirectoryCompareEntry {
                    id,
                    name: entry.name.clone(),
                    regular: !entry.flags.is_dir()
                        && !entry.flags.is_symlink()
                        && !entry.flags.is_submodule(),
                    mtime: entry.mtime,
                    content_identity: table.content_identity(id).map(str::to_owned),
                })
                .collect(),
        }
    }

    /// Compare outside the table locks, then check both generations before
    /// installing either selection. A watch update can recycle an entry ID.
    pub(crate) fn apply_if_compare_views_current(
        &self,
        other: &Self,
        [left, right]: [&DirectoryCompareView; 2],
        apply: impl FnOnce(),
    ) -> bool {
        // Each pane owns its own session, even when both paths are the same.
        let _left = lock_or_recover(&self.shared.table);
        let _right = lock_or_recover(&other.shared.table);
        if self.generation() != left.generation || other.generation() != right.generation {
            return false;
        }
        apply();
        true
    }

    /// Ids in the current active view matching `pattern`, **together with the
    /// enumeration epoch they belong to**, from one acquisition of the table
    /// lock — `select.pattern`/`select.pattern_deselect`'s resolver. See
    /// [`Self::resolve_view_ids`] for why the epoch comes back with the ids.
    ///
    /// Uses the one matcher this crate has for name patterns
    /// ([`ListingTable::matching_view_ids`], shared with `nav.quick_filter`),
    /// in a single pass over the active view.
    pub fn resolve_matching_view_ids(&self, pattern: &str) -> (Vec<EntryId>, u64) {
        self.run_view_resolve_interleave();
        let table = lock_table_ready(&self.shared.table);
        let epoch = self.shared.enumeration_epoch.load(Ordering::SeqCst);
        (table.matching_view_ids(pattern), epoch)
    }

    /// Resolve every regular file in the active view sharing `cursor`'s
    /// extension under one table-lock hold, verifying `expected_epoch` so a
    /// raced `Rescan` cannot alias `cursor` to a newly allocated slot.
    pub(crate) fn resolve_same_extension_view_ids(
        &self,
        cursor: EntryId,
        expected_epoch: u64,
        case_insensitive: bool,
    ) -> (crate::listing::SameExtensionResolution, u64) {
        self.run_view_resolve_interleave();
        let table = lock_table_ready(&self.shared.table);
        let epoch = self.shared.enumeration_epoch.load(Ordering::SeqCst);
        if epoch != expected_epoch {
            return (
                crate::listing::SameExtensionResolution::MissingCursor,
                epoch,
            );
        }
        (
            table.same_extension_view_ids(cursor, case_insensitive),
            epoch,
        )
    }

    /// The id at `index` in the current active view (`None` when the index is
    /// out of range), **together with the enumeration epoch it belongs to**,
    /// from one acquisition of the table lock — every cursor movement's
    /// resolver (`workspace::cursor`'s `land_cursor_at`). See
    /// [`Self::resolve_view_ids`] for why the epoch comes back with the id.
    ///
    /// The epoch is returned even when the index resolves to `None`: it is a
    /// true statement about the listing this call observed, and the caller's
    /// `Tab::adopt_epoch_of` is what turns it into "and therefore nothing from
    /// an older enumeration survives".
    pub fn resolve_id_at(&self, index: u64) -> (Option<EntryId>, u64) {
        let (id, _, epoch) = self.resolve_id_at_with_total(index);
        (id, epoch)
    }

    /// The `newest-file` landing's entry ([`ListingTable::newest_file_in_view`])
    /// with the enumeration epoch it belongs to and the view rows compared,
    /// from one table-lock hold. Reads the listing in memory only.
    pub(crate) fn resolve_newest_file(&self) -> (Option<EntryId>, u64, u64) {
        self.run_view_resolve_interleave();
        let table = lock_table_ready(&self.shared.table);
        let epoch = self.shared.enumeration_epoch.load(Ordering::SeqCst);
        let (id, visited) = table.newest_file_in_view();
        (id, epoch, visited)
    }

    /// Resolve the active view for a keyboard range in one lock hold so a
    /// racing rescan cannot pair a stale cursor with current indices.
    pub(crate) fn resolve_keyboard_range_view(
        &self,
        cursor: Option<EntryId>,
        cursor_epoch: u64,
    ) -> KeyboardRangeView {
        self.run_view_resolve_interleave();
        let table = lock_table_ready(&self.shared.table);
        let epoch = self.shared.enumeration_epoch.load(Ordering::SeqCst);
        let view_ids = table.view_ids();
        let markable = view_ids
            .iter()
            .map(|&id| table.get(id).map(|_| true).unwrap_or(false))
            .collect();
        let cursor = if cursor_epoch == epoch {
            cursor.and_then(|id| view_ids.iter().position(|&visible| visible == id))
        } else {
            None
        };
        KeyboardRangeView {
            view_ids,
            markable,
            epoch,
            cursor,
        }
    }

    /// The id at `index`, the active-view total, and their enumeration epoch,
    /// all observed under one table-lock hold. Index-addressed commands that
    /// must report the observed bound without mutating on refusal use this
    /// rather than issuing a separate total query.
    pub(crate) fn resolve_id_at_with_total(&self, index: u64) -> (Option<EntryId>, u64, u64) {
        self.run_view_resolve_interleave();
        let table = lock_table_ready(&self.shared.table);
        let epoch = self.shared.enumeration_epoch.load(Ordering::SeqCst);
        let total = table.query_window(0, 0).total;
        let id = (index < total)
            .then(|| table.id_at(index as usize))
            .flatten();
        (id, total, epoch)
    }

    /// Resolve a generation-checked index, bound, and enumeration epoch from
    /// one table-lock hold. Every table mutation bumps generation before
    /// releasing this same lock, so a matching generation proves the index
    /// and id belong to the caller's rendered view.
    pub(crate) fn resolve_id_at_with_generation(
        &self,
        index: u64,
        expected_generation: Option<u64>,
    ) -> Result<(Option<EntryId>, u64, u64)> {
        self.run_view_resolve_interleave();
        let table = lock_table_ready(&self.shared.table);
        let actual = self.generation();
        if let Some(expected) = expected_generation {
            if expected != actual {
                return Err(CoreError::CursorGenerationMismatch { expected, actual });
            }
        }
        let epoch = self.shared.enumeration_epoch.load(Ordering::SeqCst);
        let total = table.query_window(0, 0).total;
        let id = (index < total)
            .then(|| table.id_at(index as usize))
            .flatten();
        Ok((id, total, epoch))
    }

    /// The listing identity callers pair with generation when addressing rows.
    pub(crate) fn source_id(&self) -> u64 {
        self.shared.source_id
    }

    /// Resolve a context-menu row (index or current cursor) with source
    /// identity and generation under one table-lock hold.
    pub(crate) fn resolve_context_row(
        &self,
        index: Option<u64>,
        cursor: Option<EntryId>,
        cursor_epoch: u64,
        expected_generation: Option<u64>,
        expected_source_id: Option<u64>,
        captured_token: CapturedToken<'_>,
    ) -> Result<ContextRow> {
        let (expected_entry_token, follow_token) = match captured_token {
            CapturedToken::Absent => (None, false),
            CapturedToken::AtIndex(token) => (Some(token), false),
            CapturedToken::Follow(token) => (Some(token), true),
        };
        self.run_view_resolve_interleave();
        let table = lock_table_ready(&self.shared.table);
        let actual_generation = self.generation();
        // Checked after the source: a captured token may still relocate the
        // row across generations (see `relocated` below).
        let generation_error = expected_generation
            .filter(|&expected| expected != actual_generation)
            .map(|expected| CoreError::CursorGenerationMismatch {
                expected,
                actual: actual_generation,
            });
        let generation_matches = generation_error.is_none();
        if let Some(expected) = expected_source_id {
            if expected == 0 || expected != self.shared.source_id {
                return Err(CoreError::ContextScopeStale);
            }
        }
        let epoch = self.shared.enumeration_epoch.load(Ordering::SeqCst);
        let view_ids = table.view_ids();
        let total = view_ids.len() as u64;
        // UX-08: with `follow_token` (inline rename), a captured object token
        // outlives the index and generation it was captured under — a sibling
        // arriving or leaving shifts rows and bumps the generation without
        // touching the captured object. When the row at `index` is not that
        // object, find it by token instead. Positional callers (a drop onto
        // the row under the pointer) keep the strict index meaning.
        let token = expected_entry_token.filter(|token| follow_token && !token.is_empty());
        let resolved = match index {
            Some(index) => {
                let at_index = |token: &str| {
                    view_ids
                        .get(index as usize)
                        .is_some_and(|&id| entry_token_for(&table, epoch, id) == token)
                };
                let relocated = token
                    .filter(|token| !(generation_matches && at_index(token)))
                    .and_then(|token| {
                        view_ids
                            .iter()
                            .position(|&id| entry_token_for(&table, epoch, id) == token)
                    });
                if let Some(found) = relocated {
                    found
                } else {
                    if let Some(error) = generation_error {
                        return Err(error);
                    }
                    if index >= total {
                        return Err(CoreError::CursorIndexOutOfRange { index, total });
                    }
                    index as usize
                }
            }
            None => {
                if let Some(error) = generation_error {
                    return Err(error);
                }
                if cursor_epoch != epoch {
                    return Err(CoreError::NothingChosen);
                }
                cursor
                    .and_then(|id| view_ids.iter().position(|&visible| visible == id))
                    .ok_or(CoreError::NothingChosen)?
            }
        };
        let id = view_ids[resolved];
        let (name, is_dir) = table
            .get(id)
            .map(|row| (row.name().to_owned(), row.is_dir()))
            .ok_or(CoreError::NothingChosen)?;
        let raw_name = table
            .raw_name(id)
            .cloned()
            .ok_or(CoreError::NothingChosen)?;
        // A captured object token, when the caller supplied one, is checked
        // here — under the same lock hold that resolved the row — so a slot
        // recycled between the frontend's refresh reconciliation and this
        // dispatch cannot be renamed as if it were the captured object. Absent
        // token keeps the historical meaning: index/generation/source identity
        // alone, which is what `quickthorn-cli` and the TUI send.
        if let Some(captured) = expected_entry_token {
            if entry_token_for(&table, epoch, id) != captured {
                return Err(CoreError::ContextScopeStale);
            }
        }
        Ok(ContextRow {
            id,
            name,
            raw_name,
            is_dir,
            epoch,
            generation: actual_generation,
            source_id: self.shared.source_id,
        })
    }

    /// Object-identity evidence for the row at `index`, under the caller's
    /// claimed generation/source — the read-only question an inline rename
    /// draft asks after a refresh moved the listing under it.
    ///
    /// `entry_token` is the token the caller captured from the window
    /// ([`quickthorn_api::Row::entry_token`]) — the same value, computed by the same
    /// function that decorated that window, so a captured token and this answer
    /// can never disagree about what identifies an object.
    ///
    /// Unlike [`Self::resolve_context_row`] this MUTATES NOTHING and reports
    /// absence in the answer instead of erroring: a superseded generation, a
    /// foreign source, or an out-of-range index all answer
    /// `same_object: false`. That is deliberate — the refresh reconciliation
    /// path runs on every listing batch while an editor is open, and a typed
    /// error there would have to be caught and reinterpreted anyway; the
    /// honest answer is "this is not the object you captured".
    pub(crate) fn rename_target_identity(
        &self,
        index: u64,
        expected_generation: u64,
        expected_source_id: u64,
        entry_token: &str,
    ) -> quickthorn_api::RenameTargetIdentity {
        let table = lock_or_recover(&self.shared.table);
        let actual_generation = self.generation();
        let actual_source_id = self.shared.source_id;
        let miss = |name: &str| quickthorn_api::RenameTargetIdentity {
            same_object: false,
            generation: actual_generation,
            source_id: actual_source_id,
            name: name.to_owned(),
            entry_token: String::new(),
            index,
        };
        // A foreign source is proof the caller's captured enumeration is not
        // the one to resolve against — refuse before touching any slot.
        if expected_source_id == 0 || expected_source_id != actual_source_id {
            return miss("");
        }
        let epoch = self.shared.enumeration_epoch.load(Ordering::SeqCst);
        let at_index = table.id_at(index as usize);
        let hit = |id: EntryId, at: usize, token: String| quickthorn_api::RenameTargetIdentity {
            same_object: true,
            generation: actual_generation,
            source_id: actual_source_id,
            name: table
                .get(id)
                .map(|row| row.name().to_owned())
                .unwrap_or_default(),
            entry_token: token,
            index: at as u64,
        };
        if expected_generation == actual_generation {
            if let Some(id) = at_index {
                let token = entry_token_for(&table, epoch, id);
                if !entry_token.is_empty() && token == entry_token {
                    return hit(id, index as usize, token);
                }
            }
        }
        // UX-08: the generation moved (a sibling arrived or left, a sort or
        // filter ran) or another row now sits at `index`. The captured token
        // still names the object, so follow it to wherever it sits now. No
        // token, no relocation: a position alone proves nothing.
        if !entry_token.is_empty() {
            if let Some(at) =
                table.view_position(|&id| entry_token_for(&table, epoch, id) == entry_token)
            {
                if let Some(id) = table.id_at(at) {
                    return hit(id, at, entry_token.to_owned());
                }
            }
        }
        if expected_generation != actual_generation {
            return miss("");
        }
        miss(
            &at_index
                .and_then(|id| table.get(id))
                .map(|row| row.name().to_owned())
                .unwrap_or_default(),
        )
    }

    /// Visit a complete raw folder snapshot when its revision is newer.
    pub(crate) fn visit_updated_folders(
        &self,
        since: u64,
        provider: &Arc<dyn VfsProvider + Send + Sync>,
        relative: &VPath,
        visit: impl FnMut(&VfsName, &str, bool, bool),
    ) -> Option<u64> {
        if self.folder_revision_for(provider, relative) <= since {
            return None;
        }
        let table = lock_or_recover(&self.shared.table);
        let revision = self.shared.folder_rows_revision.load(Ordering::Relaxed);
        table.visit_folders(visit);
        Some(revision)
    }

    pub(crate) fn serving_provider(&self) -> Option<Arc<dyn VfsProvider + Send + Sync>> {
        self.provider.upgrade()
    }

    pub(crate) fn folder_revision_for(
        &self,
        provider: &Arc<dyn VfsProvider + Send + Sync>,
        relative: &VPath,
    ) -> u64 {
        if self.path == *relative
            && self
                .serving_provider()
                .is_some_and(|live| Arc::ptr_eq(&live, provider))
        {
            self.shared.folder_rows_revision.load(Ordering::Acquire)
        } else {
            0
        }
    }

    pub(crate) fn folder_rows_watermark() -> u64 {
        NEXT_FOLDER_ROWS_REVISION.load(Ordering::Acquire) - 1
    }

    /// Monotonically increasing counter, bumped once per landed batch and
    /// once per view mutation (`set_sort`/`set_filter`/`clear_filter`).
    /// Callers poll this to detect "something changed" without re-reading
    /// the whole window.
    pub fn generation(&self) -> u64 {
        self.shared.generation.load(Ordering::SeqCst)
    }

    /// Bumped once per completed `Rescan` — never by an ordinary landed
    /// batch, sort, or filter change (those only bump [`Self::generation`]).
    /// This is the documented exception to [`EntryId`] stability (see
    /// `listing.rs`'s `Rescan` note on the free function [`rescan`]):
    /// [`crate::workspace::Tab`] caches the value it last observed here and,
    /// whenever it moves, clears its cursor/selection rather than risk a
    /// stale id silently aliasing whatever entry now occupies that same
    /// numeric slot in the freshly rebuilt table. A plain [`Self::generation`]
    /// check can't serve that purpose — it also advances on every ordinary
    /// batch/sort/filter change, none of which reassign ids.
    pub fn enumeration_epoch(&self) -> u64 {
        self.shared.enumeration_epoch.load(Ordering::SeqCst)
    }

    /// The path this session was opened on ([`Self::open`]/
    /// [`Self::open_with_watch`]). Never changes for the lifetime of the
    /// session — there is no "re-point an existing session" operation.
    pub fn path(&self) -> &VPath {
        &self.path
    }

    /// Build a [`DirectorySizeHandle`] for this session — the write path
    /// `select.toggle_size`'s background job uses to land a computed
    /// recursive directory size into queryable state (`Row.size`) once it
    /// finishes, instead of reporting the result ONLY through an event (see
    /// that type's doc comment for why: a command whose entire result was
    /// otherwise unobservable on the wire is not a wired capability).
    ///
    /// Captures [`Self::enumeration_epoch`] AT MINT TIME — the anchor
    /// [`DirectorySizeHandle::apply`] checks against before ever writing,
    /// so a job whose target directory gets `Rescan`ned while the walk is
    /// still running can never alias its stale id onto an unrelated entry
    /// in the fresh table (see that type's doc comment for the hazard this
    /// closes).
    pub fn directory_size_handle(&self) -> DirectorySizeHandle {
        DirectorySizeHandle {
            shared: Arc::clone(&self.shared),
            epoch: self.enumeration_epoch(),
        }
    }

    #[cfg(test)]
    pub(crate) fn table_rebuild_count(&self) -> usize {
        lock_or_recover(&self.shared.table).rebuild_count()
    }

    /// Live entry count landed so far (grows as enumeration proceeds).
    pub fn len(&self) -> usize {
        lock_or_recover(&self.shared.table).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// F77 diagnosis (group 1, task 1.1): sample every candidate
    /// per-event-retention structure this session's pipeline holds. Dev/
    /// test-only (`#[cfg(feature = "soak-diag")]`) — see each field's doc
    /// comment on [`DiagSizes`] for what it measures and why. Nothing on
    /// this method exists in a default production build; the fields it
    /// reads (`diag_pending_peak`, `diag_folded_peak`, `diag_watch_channel`)
    /// are compiled out entirely.
    #[cfg(feature = "soak-diag")]
    pub fn diag_sizes(&self) -> DiagSizes {
        let table = lock_or_recover(&self.shared.table).diag_sizes();
        let errors_count = lock_or_recover(&self.shared.errors).count;
        let (watch_channel_depth, watch_channel_peak) = self
            .shared
            .diag_watch_channel
            .get()
            .map(|(depth, peak)| (depth.load(Ordering::Relaxed), peak.load(Ordering::Relaxed)))
            .unwrap_or((0, 0));
        DiagSizes {
            table,
            errors_count,
            pending_batch_peak_len: self.shared.diag_pending_peak.load(Ordering::Relaxed),
            folded_batch_peak_len: self.shared.diag_folded_peak.load(Ordering::Relaxed),
            watch_channel_depth,
            watch_channel_peak,
        }
    }

    /// Whether the provider stream has been fully consumed (or the session
    /// has failed closed). Once `true`, always `true` — enumeration never
    /// restarts on its own.
    pub fn is_complete(&self) -> bool {
        self.shared.complete.load(Ordering::SeqCst)
    }

    /// Put the session back into the moment when its phase already says
    /// `Complete` and [`Self::is_complete`] does not yet.
    #[cfg(test)]
    pub(crate) fn set_complete_flag_for_test(&self, complete: bool) {
        self.shared.complete.store(complete, Ordering::SeqCst);
    }

    pub(crate) fn enumeration_observer(&self) -> EnumerationObserver {
        // A completed Rescan owns a fresh, fully enumerated table. New
        // activations may select it; observers minted before that Rescan
        // retain their old epoch and cannot be certified by its completion.
        let _table = lock_or_recover(&self.shared.table);
        let epoch = self.enumeration_epoch();
        let initial_outcome = if epoch != 0
            && self.shared.phase() == EnumerationPhase::Complete
            && !self.shared.cancel.load(Ordering::SeqCst)
        {
            Arc::new(OnceLock::from((epoch, Ok(()))))
        } else {
            self.shared.initial_outcome.clone()
        };
        EnumerationObserver {
            shared: Arc::downgrade(&self.shared),
            epoch,
            initial_outcome,
        }
    }

    /// Current enumeration lifecycle phase — see [`EnumerationPhase`].
    pub fn enumeration_phase(&self) -> EnumerationPhase {
        self.shared.phase()
    }

    /// Explicit caller-initiated cancel (Task 3.1) — distinct from the
    /// cancellation [`Drop`] already raises: it raises the same
    /// `Shared::cancel` flag [`batch_loop`] polls (see the module docs'
    /// "Cancellation / Drop" section), but the session handle itself is NOT
    /// dropped, so every row already landed stays queryable through
    /// [`Self::query_window`] afterwards.
    ///
    /// # What this does NOT stop
    /// The `cancel` flag only reaches the BATCHING thread — [`pump_loop`]
    /// never checks it (it can't: it's blocked inside `provider.list()`/
    /// `stream.next()`, exactly the module docs' "hung network mount"
    /// case). A wedged provider's pump thread keeps running, and its
    /// eventual `Err` return is what [`Shared::fail_enumeration`] must
    /// treat as a no-op against an already-`Cancelled` session (see that
    /// function's doc comment) — cancel stops this session from accepting
    /// more rows, it does not interrupt in-flight provider I/O.
    ///
    /// If this session was opened with [`Self::open_with_watch`], its watch
    /// worker is not restarted either: [`Shared::cancel`] is a one-way
    /// flag, never reset, so [`watch_worker_loop`] — which polls the same
    /// flag — exits permanently. No `Rescan` will ever run on this session
    /// again; a caller that wants to keep watching the directory has to
    /// open a fresh session.
    ///
    /// # Observable effect
    /// Moves the session to [`EnumerationPhase::Cancelled`] and marks it
    /// [`Self::is_complete`] (see that variant's doc comment for why).
    /// Records **no** listing error: a cancel is a caller decision, not a
    /// provider failure — [`Self::decorate_enumeration_observability`]
    /// already treats `Cancelled` like `Stalled` on that point
    /// (`listing_error: None`).
    ///
    /// # No-op on an already-terminal session (Task 3.2)
    /// A no-op — no flag flip, no phase write, no generation bump, no event
    /// — once the session is already `Complete`, `Failed`, or `Cancelled`.
    ///
    /// This does NOT follow from "the mutex serialises every writer" alone
    /// — a mutex only orders the writes; it does not make a loser's write
    /// into a no-op. What actually makes this safe is that **every**
    /// terminal writer on `Shared` — this one, [`Shared::fail_enumeration`],
    /// and `finish` — tests phase against an explicit allowlist of the
    /// source phases it may legally overwrite, INSIDE the same
    /// `Shared::table` lock hold it writes in (never read first and locked
    /// afterward): this one only proceeds from `Streaming`/`Slow`/`Stalled`
    /// (i.e. not already `Complete`/`Failed`/`Cancelled`), `finish` only
    /// from "not `Failed`/`Cancelled`", `fail_enumeration` only from "not
    /// `Failed`/`Cancelled`". Whichever writer acquires the lock first sees
    /// its own source phase still current and commits; every later writer
    /// reads the NEW phase under that same lock, finds itself outside its
    /// own allowlist, and returns without touching anything. Adding a
    /// fourth terminal writer safely means giving it this same shape — an
    /// explicit source-phase allowlist checked inside the lock it writes in
    /// — not just "take the lock somewhere in the function".
    pub fn cancel_enumeration(&self) {
        let table = lock_or_recover(&self.shared.table);
        if matches!(
            self.shared.phase(),
            EnumerationPhase::Complete | EnumerationPhase::Failed | EnumerationPhase::Cancelled
        ) {
            return;
        }
        self.shared.cancel.store(true, Ordering::SeqCst);
        if let Some(wake) = lock_or_recover(&self.shared.watch_wake).as_ref() {
            wake.wake();
        }
        self.shared.set_phase(EnumerationPhase::Cancelled);
        let _ = self.shared.initial_outcome.set((
            self.enumeration_epoch(),
            Err(FavoriteFailureEvidence::Cancelled),
        ));
        self.shared.complete.store(true, Ordering::SeqCst);
        self.shared.bump_and_emit_locked(&table);
    }

    /// Count of per-entry stream errors seen so far. A stream error never
    /// aborts enumeration — it's recorded here and the worker moves on to
    /// the next entry. Listing-setup / deadline failures are also recorded
    /// here (see [`Self::first_error`]).
    pub fn error_count(&self) -> u64 {
        lock_or_recover(&self.shared.errors).count
    }

    /// The first per-entry stream error (or listing-setup / timeout error)
    /// seen, if any.
    pub fn first_error(&self) -> Option<CoreError> {
        lock_or_recover(&self.shared.errors).first.clone()
    }
}

impl Drop for ListingSession {
    /// Signal the worker to stop; does **not** join it (see module docs) —
    /// a worker blocked inside a provider's `stream.next()` must never make
    /// the dropper hang.
    fn drop(&mut self) {
        let _ = self.shared.initial_outcome.set((
            self.enumeration_epoch(),
            Err(FavoriteFailureEvidence::Cancelled),
        ));
        self.shared.cancel.store(true, Ordering::SeqCst);
        if let Some(wake) = lock_or_recover(&self.shared.watch_wake).take() {
            wake.wake();
        }
        self.shared.discard_refresh_entries();
    }
}

/// Enumeration worker: obtain the provider stream **on this worker**, then
/// split pump/batch across threads under [`ListingDeadlinePolicy`].
///
/// `provider.list` runs here (not on the `open` caller) so a hung mount
/// cannot stall `ListingSession::open`. [`batch_loop`] polls the injected
/// [`Clock`] for the indicator/stall thresholds throughout, measured from
/// the enumeration's last progress rather than from this `started` instant
/// (Task 2.7) — `started` only seeds that clock before anything has landed.
enum PumpItem {
    One(quickthorn_vfs::Result<DirEntry>),
    Chunk(Vec<quickthorn_vfs::Result<DirEntry>>),
}

fn enumerate_worker(
    shared: &Arc<Shared>,
    provider: Arc<dyn VfsProvider + Send + Sync>,
    path: VPath,
    clock: &dyn Clock,
    policy: ListingDeadlinePolicy,
    provider_worker: Option<Arc<()>>,
) {
    let started = clock.now();
    let (tx, rx) = mpsc::sync_channel::<PumpItem>(PUMP_QUEUE_DEPTH);
    let (recycle_tx, recycle_rx) =
        mpsc::sync_channel::<Vec<quickthorn_vfs::Result<DirEntry>>>(PUMP_CHUNK_TOKENS);
    for _ in 0..PUMP_CHUNK_TOKENS {
        let _ = recycle_tx.try_send(Vec::new());
    }
    let list_shared = Arc::clone(shared);
    thread::spawn(move || {
        let is_tree = provider_worker.is_some();
        let error = if list_shared.cancel.load(Ordering::Acquire) {
            None
        } else {
            let options = ListOptions {
                cancel: Some(Arc::clone(&list_shared.cancel)),
                dirs_only: is_tree,
                ..ListOptions::default()
            };
            let listing = if is_tree {
                provider.list_without_recovery(&path, options)
            } else {
                provider.list(&path, options)
            };
            match listing {
                Ok(stream) => {
                    pump_loop(stream, &tx, &recycle_rx);
                    None
                }
                Err(error) => Some(error),
            }
        };
        // Release the slot before any terminal notification can trigger scheduling.
        drop(provider_worker);
        if is_tree && list_shared.phase() == EnumerationPhase::Cancelled {
            list_shared.notify_tree(TreeEnumerationUpdate::CancelledWorkerReleased);
        }
        if let Some(error) = error {
            // Record failure before `tx` drops so the batch side cannot
            // interpret disconnect as an empty successful listing.
            list_shared.fail_enumeration(CoreError::from(error));
        }
    });
    batch_loop(shared, &rx, &recycle_tx, clock, policy, started);
}

/// Pull `stream` to exhaustion, forwarding every item (entry or per-entry
/// error) to [`batch_loop`] untouched.
///
/// This thread holds no locks and touches no shared state, so a provider
/// that blocks here — the "hung network mount" case — can only delay
/// entries, never a query or a `Drop`. A failed `send` means the batching
/// side is gone (session dropped / cancelled / timed out), which is the
/// signal to stop pulling.
///
/// For pre-batched chunked streams (e.g. Windows `BulkDirReader`), each
/// kernel buffer is forwarded as a single [`PumpItem::Chunk`] gated by the
/// bounded `recycle_rx` buffer pool so in-flight memory stays flat while
/// cutting cross-thread channel traffic by ~500×.
fn pump_loop(
    mut stream: ListingStream,
    tx: &SyncSender<PumpItem>,
    recycle_rx: &Receiver<Vec<quickthorn_vfs::Result<DirEntry>>>,
) {
    if stream.is_chunked() {
        while let Ok(mut chunk) = recycle_rx.recv() {
            chunk.clear();
            if !stream.next_chunk(&mut chunk) {
                return;
            }
            if tx.send(PumpItem::Chunk(chunk)).is_err() {
                return;
            }
        }
        return;
    }
    for item in stream {
        if tx.send(PumpItem::One(item)).is_err() {
            return;
        }
    }
}

/// Accumulate pumped entries into batches and land each batch into
/// `shared.table` under one lock hold, bumping `shared.generation` and
/// emitting a [`ListingUpdated`] per landed batch (Task 4.6 — partial
/// results are "listing updated" too).
///
/// A batch closes on whichever comes first:
/// - it reaches [`BATCH_SIZE`] — the fast-directory case, which is what
///   keeps the number of view merges at ⌈entries / [`BATCH_SIZE`]⌉ rather
///   than one per entry;
/// - the provider goes quiet for [`BATCH_IDLE_FLUSH`] — the slow-provider
///   case, so already-pulled entries surface promptly instead of waiting on
///   entries that have not arrived;
/// - the batch has been open for [`MAX_BATCH_AGE`] — the backstop for a
///   provider that trickles just fast enough to never look idle;
/// - the stream ends (channel disconnects), which also marks the session
///   complete;
/// - the provider has already failed the enumeration ([`Shared::fail_enumeration`])
///   — `apply_deadlines`'s terminal-phase check stops the loop; elapsed
///   time alone never does (see that function's docs).
///
/// Per-entry stream errors are recorded into `shared.errors` immediately;
/// they never enter a batch and never delay a flush.
fn batch_loop(
    shared: &Arc<Shared>,
    rx: &Receiver<PumpItem>,
    recycle_tx: &SyncSender<Vec<quickthorn_vfs::Result<DirEntry>>>,
    clock: &dyn Clock,
    policy: ListingDeadlinePolicy,
    started: Instant,
) {
    let mut buffer: Vec<DirEntry> = Vec::with_capacity(BATCH_SIZE);
    let mut prepared_buf: Vec<PreparedEntry> = Vec::new();
    // `Some(instant)` once the current batch has its first entry — what
    // [`MAX_BATCH_AGE`] is measured from. Idleness needs no instant of its
    // own: "the provider went quiet" is precisely "the channel drained and
    // the timed receive below expired".
    let mut batch_opened: Option<Instant> = None;
    let mut first_batch_landed = false;
    let mut last_emit: Option<Instant> = None;
    // (progress count, instant of last progress) — `apply_deadlines`
    // measures its thresholds from `.1`, reset whenever `.0` changes (Task
    // 2.7). Seeded at `started` so, before anything lands, thresholds are
    // measured from enumeration start exactly as before.
    let mut last_progress: (u64, Instant) = (0, started);

    loop {
        if shared.cancel.load(Ordering::SeqCst) {
            // Land any partial buffer before exiting on cancel so
            // already-accepted rows survive a dropped session.
            if !buffer.is_empty() || !prepared_buf.is_empty() {
                land_batch_with_emit(shared, &mut buffer, &mut prepared_buf, BatchEmit::Always);
            }
            return;
        }

        // Land any buffered rows before the deadline check so it cannot
        // fire while entries have already arrived but not yet landed
        // (TestClock jumps / large BATCH_SIZE).
        if !first_batch_landed && (!buffer.is_empty() || !prepared_buf.is_empty()) {
            land_batch_with_cadence(shared, &mut buffer, &mut prepared_buf, true, &mut last_emit);
            first_batch_landed = true;
            batch_opened = None;
        }

        if apply_deadlines(shared, clock, policy, &mut last_progress) {
            if !buffer.is_empty() || !prepared_buf.is_empty() {
                land_batch_with_emit(shared, &mut buffer, &mut prepared_buf, BatchEmit::Always);
            }
            return;
        }

        let batch_target =
            if first_batch_landed && !shared.cached_refresh && shared.batch_sink.is_none() {
                STREAMING_BATCH_SIZE
            } else {
                BATCH_SIZE
            };

        // Fast path: drain everything already queued in a tight loop without
        // consulting `clock.now()` on every single entry. Check cancellation
        // periodically so large directories still cancel promptly.
        let mut drained_any = false;
        let mut drained_since_cancel = 0usize;
        loop {
            match rx.try_recv() {
                Ok(pump_item) => {
                    drained_any = true;
                    let (landed, count) = accept_pump_item(
                        shared,
                        pump_item,
                        &mut buffer,
                        &mut prepared_buf,
                        &mut batch_opened,
                        batch_target,
                        first_batch_landed,
                        &mut last_emit,
                        recycle_tx,
                    );
                    if landed {
                        first_batch_landed = true;
                        break;
                    }
                    drained_since_cancel += count;
                    if drained_since_cancel >= 256 {
                        drained_since_cancel = 0;
                        if shared.cancel.load(Ordering::Relaxed) {
                            break;
                        }
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    if shared.phase() == EnumerationPhase::Failed {
                        return;
                    }
                    finish_with_scratch(shared, &mut buffer, &mut prepared_buf);
                    return;
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        if drained_any {
            continue;
        }

        let timeout = match batch_opened {
            Some(opened) => BATCH_IDLE_FLUSH.min(MAX_BATCH_AGE.saturating_sub(opened.elapsed())),
            None => IDLE_POLL_TICK,
        };

        match rx.recv_timeout(timeout) {
            Ok(pump_item) => {
                let (landed, _) = accept_pump_item(
                    shared,
                    pump_item,
                    &mut buffer,
                    &mut prepared_buf,
                    &mut batch_opened,
                    batch_target,
                    first_batch_landed,
                    &mut last_emit,
                    recycle_tx,
                );
                if landed {
                    first_batch_landed = true;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if !buffer.is_empty() || !prepared_buf.is_empty() {
                    let force_emit = !first_batch_landed;
                    land_batch_with_cadence(
                        shared,
                        &mut buffer,
                        &mut prepared_buf,
                        force_emit,
                        &mut last_emit,
                    );
                    first_batch_landed = true;
                }
                batch_opened = None;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                if shared.phase() == EnumerationPhase::Failed {
                    return;
                }
                finish_with_scratch(shared, &mut buffer, &mut prepared_buf);
                return;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn accept_pump_item(
    shared: &Arc<Shared>,
    pump_item: PumpItem,
    buffer: &mut Vec<DirEntry>,
    prepared_buf: &mut Vec<PreparedEntry>,
    batch_opened: &mut Option<Instant>,
    batch_target: usize,
    first_batch_landed: bool,
    last_emit: &mut Option<Instant>,
    recycle_tx: &SyncSender<Vec<quickthorn_vfs::Result<DirEntry>>>,
) -> (bool, usize) {
    match pump_item {
        PumpItem::One(item) => (
            accept_with_cadence(
                shared,
                item,
                buffer,
                prepared_buf,
                batch_opened,
                batch_target,
                first_batch_landed,
                last_emit,
            ),
            1,
        ),
        PumpItem::Chunk(mut chunk) => {
            let mut landed_any = false;
            let mut first_landed = first_batch_landed;
            let count = chunk.len();
            if count == 0 {
                // An empty filtered chunk (e.g. `dirs_only` over a batch of
                // ordinary files) still proves the provider is actively
                // scanning, so record progress and clear any Slow/Stalled phase.
                shared.progress.fetch_add(1, Ordering::SeqCst);
                if matches!(
                    shared.phase(),
                    EnumerationPhase::Slow | EnumerationPhase::Stalled
                ) {
                    let table = lock_or_recover(&shared.table);
                    if matches!(
                        shared.phase(),
                        EnumerationPhase::Slow | EnumerationPhase::Stalled
                    ) {
                        shared.set_phase(EnumerationPhase::Streaming);
                        shared.notify_tree(TreeEnumerationUpdate::LoadingPhaseChanged);
                        shared.bump_and_emit_locked(&table);
                    }
                }
            } else if shared.batch_sink.is_none() && !shared.cached_refresh {
                // Direct chunk-to-PreparedEntry path: encode NameKey and
                // casefolded names incrementally per kernel chunk (overlapping
                // CPU work with the pump thread's next directory syscall and
                // avoiding the intermediate 100k-entry `Vec<DirEntry>` buffer).
                prepared_buf.reserve(count);
                for item in chunk.drain(..) {
                    if shared.cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    match item {
                        Ok(entry) => {
                            if prepared_buf.is_empty() {
                                *batch_opened = Some(Instant::now());
                            }
                            prepared_buf.push(PreparedEntry::from_dir_entry(entry));
                            if prepared_buf.len() >= batch_target {
                                let force_emit = !first_landed;
                                land_batch_with_cadence(
                                    shared,
                                    buffer,
                                    prepared_buf,
                                    force_emit,
                                    last_emit,
                                );
                                *batch_opened = None;
                                landed_any = true;
                                first_landed = true;
                            }
                        }
                        Err(err) => {
                            let error = CoreError::from(err);
                            let mut errors = lock_or_recover(&shared.errors);
                            errors.initial_partial = true;
                            errors.record(error);
                        }
                    }
                }
            } else {
                for item in chunk.drain(..) {
                    if accept_with_cadence(
                        shared,
                        item,
                        buffer,
                        prepared_buf,
                        batch_opened,
                        batch_target,
                        first_landed,
                        last_emit,
                    ) {
                        landed_any = true;
                        first_landed = true;
                    }
                }
            }
            let _ = recycle_tx.try_send(chunk);
            (landed_any, count)
        }
    }
}

/// Apply the indicator/stall threshold policy, measured from the
/// enumeration's **last progress** — the later of enumeration start and the
/// most recent landed batch (Task 2.7) — never from enumeration start
/// alone. `last_progress` is `batch_loop`'s persistent `(progress count,
/// instant)` pair; this function updates it in place whenever
/// `shared.progress` (bumped once per landed batch — see [`land_batch`])
/// has moved since the last call, exactly mirroring
/// `find::engine::apply_deadlines`'s `last_progress: (scanned, Instant)`
/// shape.
///
/// A provider that lands rows and then wedges is therefore caught exactly
/// like one that never produced anything: past the indicator threshold
/// since last progress it marks Slow, past the stall threshold it marks
/// Stalled, and landing another batch (`land_batch`) clears either back to
/// Streaming and resets the thresholds again. This can happen more than
/// once per session — a provider trickling one row every few seconds
/// genuinely does alternate between progressing and stalling, and that
/// oscillation is intentional here; damping it (if ever wanted) is a UI
/// concern, not this function's.
///
/// Elapsed time alone never fails a listing (see module docs): the only
/// `true` this returns is the pre-existing terminal-phase short-circuit
/// above, for a provider error already recorded by [`Shared::fail_enumeration`].
///
/// # Race safety (Task 2.9)
/// [`Shared::fail_enumeration`] can run concurrently on the pump thread
/// while this runs on the batch thread, and both take `shared.table`'s
/// lock before writing `phase`. Reading `phase` *before* attempting that
/// lock (then writing unconditionally once woken) is not safe: this
/// function could read `Streaming`, block acquiring the lock,
/// `fail_enumeration` could run to completion and set `Failed` while it
/// waits, and it would then overwrite `Failed` with `Stalled`/`Slow` on
/// wake — a provider error presented as a slow, error-free listing, which
/// is exactly the state confusion this whole policy exists to prevent.
/// Every phase read that gates a write here happens while already holding
/// the same lock the write itself takes, so there is no window between
/// "decide to write" and "write" for another lock holder to invalidate the
/// decision.
fn apply_deadlines(
    shared: &Arc<Shared>,
    clock: &dyn Clock,
    policy: ListingDeadlinePolicy,
    last_progress: &mut (u64, Instant),
) -> bool {
    if shared.phase() == EnumerationPhase::Failed || shared.phase() == EnumerationPhase::Complete {
        return shared.phase() == EnumerationPhase::Failed;
    }

    let now = clock.now();
    let progress = shared.progress.load(Ordering::SeqCst);
    if progress != last_progress.0 {
        *last_progress = (progress, now);
    }
    let elapsed = now.saturating_duration_since(last_progress.1);

    // Task 2.9: the phase that gates each write is re-read HERE, inside
    // the same table-lock hold the write itself takes — not before it (see
    // this function's doc comment for why a stale outside-lock read is
    // unsafe: `fail_enumeration` takes this same lock, and a read that
    // happens before we block trying to acquire it can be arbitrarily
    // stale by the time we get it). The allowed *source* phases are also
    // an explicit allowlist (`Streaming | Slow`), not merely "not already
    // the target" — the old `!= Stalled` form was satisfied by `Failed`
    // too, which is exactly the state a concurrent `fail_enumeration`
    // could have just set.
    if elapsed >= policy.stall_after {
        let table = lock_or_recover(&shared.table);
        if matches!(
            shared.phase(),
            EnumerationPhase::Streaming | EnumerationPhase::Slow
        ) {
            shared.set_phase(EnumerationPhase::Stalled);
            shared.bump_and_emit_locked(&table);
            shared.notify_tree(TreeEnumerationUpdate::LoadingPhaseChanged);
        }
    } else if elapsed >= policy.slow_after {
        let table = lock_or_recover(&shared.table);
        if shared.phase() == EnumerationPhase::Streaming {
            shared.set_phase(EnumerationPhase::Slow);
            shared.bump_and_emit_locked(&table);
            shared.notify_tree(TreeEnumerationUpdate::LoadingPhaseChanged);
        }
    }

    false
}

/// Fold one pumped item into the open batch: an entry joins `buffer`
/// (opening the batch, and landing it once it reaches [`BATCH_SIZE`]), a
/// per-entry error is recorded and otherwise ignored (it never enters a
/// batch and never delays a flush).
///
/// Returns `true` when a batch was landed (so the caller can mark
/// first-batch-landed).
#[cfg(test)]
fn accept(
    shared: &Arc<Shared>,
    item: quickthorn_vfs::Result<DirEntry>,
    buffer: &mut Vec<DirEntry>,
    batch_opened: &mut Option<Instant>,
) -> bool {
    let mut ignored = None;
    let mut scratch = Vec::new();
    accept_with_cadence(
        shared,
        item,
        buffer,
        &mut scratch,
        batch_opened,
        BATCH_SIZE,
        false,
        &mut ignored,
    )
}

#[allow(clippy::too_many_arguments)]
fn accept_with_cadence(
    shared: &Arc<Shared>,
    item: quickthorn_vfs::Result<DirEntry>,
    buffer: &mut Vec<DirEntry>,
    prepared_buf: &mut Vec<PreparedEntry>,
    batch_opened: &mut Option<Instant>,
    batch_target: usize,
    first_batch_landed: bool,
    last_emit: &mut Option<Instant>,
) -> bool {
    // A cancelled listing publishes no later rows: an entry the provider
    // yields after cancellation is dropped (rows accepted before it still
    // land when the loop exits).
    if shared.cancel.load(Ordering::Relaxed) {
        return false;
    }
    match item {
        Ok(entry) => {
            if buffer.is_empty() {
                *batch_opened = Some(Instant::now());
            }
            buffer.push(entry);
            if buffer.len() >= batch_target {
                let force_emit = !first_batch_landed;
                land_batch_with_cadence(shared, buffer, prepared_buf, force_emit, last_emit);
                *batch_opened = None;
                return true;
            }
            false
        }
        Err(err) => {
            let error = CoreError::from(err);
            let mut errors = lock_or_recover(&shared.errors);
            errors.initial_partial = true;
            errors.record(error);
            false
        }
    }
}

/// The stream ended: land whatever is still buffered, mark the session
/// complete, and emit the final [`ListingUpdated`].
///
/// # Race safety (Task 2.9)
/// Same discipline as [`apply_deadlines`]: the guard is re-checked *inside*
/// the table-lock hold, not before it, so a concurrent [`Shared::fail_enumeration`]
/// or [`ListingSession::cancel_enumeration`] — both of which take the same
/// lock — cannot set `Failed`/`Cancelled` in the window between an
/// outside-lock read here and this function's own write, only for that
/// stale read to let this overwrite it with `Complete` on wake.
///
/// The guard is `Failed | Cancelled` (Task 3.4 / review finding, Critical
/// 2), not `Failed` alone: a stream disconnect noticed just after a cancel
/// commits is exactly the "user pressed Cancel right as the enumeration
/// finished" scenario, and it must not read back as `Complete`.
#[cfg(test)]
fn finish(shared: &Arc<Shared>, buffer: &mut Vec<DirEntry>) {
    let mut scratch = Vec::new();
    finish_with_scratch(shared, buffer, &mut scratch);
}

fn finish_with_scratch(
    shared: &Arc<Shared>,
    buffer: &mut Vec<DirEntry>,
    prepared_buf: &mut Vec<PreparedEntry>,
) {
    if !buffer.is_empty() || !prepared_buf.is_empty() {
        // Stage the final tail without a redundant pre-completion emit; the
        // completion transition immediately below emits the authoritative event.
        land_batch_with_emit(shared, buffer, prepared_buf, BatchEmit::Suppress);
    }
    let replacement = lock_or_recover(&shared.refresh_entries).take();
    let mut table = lock_or_recover(&shared.table);
    if matches!(
        shared.phase(),
        EnumerationPhase::Failed | EnumerationPhase::Cancelled
    ) {
        return;
    }
    if let Some(entries) = replacement {
        if !lock_or_recover(&shared.errors).initial_partial {
            table.reconcile(entries);
        }
    }
    table.flush_pending_view();
    shared.set_phase(EnumerationPhase::Complete);
    let initial = if lock_or_recover(&shared.errors).initial_partial {
        Err(FavoriteFailureEvidence::Unclassified)
    } else {
        shared.advance_folder_rows();
        Ok(())
    };
    let _ = shared
        .initial_outcome
        .set((shared.enumeration_epoch.load(Ordering::SeqCst), initial));
    shared.complete.store(true, Ordering::SeqCst);
    shared.bump_and_emit_locked(&table);
}

/// Land one accumulated batch: a single table-lock hold covers the
/// [`ListingTable::insert_batch`] merge, generation bump, phase transition,
/// and [`ListingUpdated`] total. `buffer` is left empty and reusable.
///
/// # What a concurrent query waits for
/// The lock is held across the whole merge, which is O(n) in the
/// ALREADY-LANDED entries (the sorted view's block move), so a query
/// arriving mid-landing blocks for one merge — never for provider I/O,
/// which is the guarantee the module docs make, but not zero either.
/// Measured on a 100k Vec-backed enumeration with a filter active and a
/// second thread querying in a tight loop: p50 ≈ 30 ns (no contention at
/// all), p99 in the microseconds-to-~1 ms range, max ≈ 8-13 ms on a loaded
/// 8-core host.
///
/// The group-7 fix round improved this by ~10x as a side effect: before it,
/// re-deriving an active filter from the whole accumulated view happened
/// INSIDE this lock hold, taking the same worst case to 68-125 ms. Cutting
/// it further means the table would have to be updated off to the side and
/// swapped in (double-buffering the view, or an RCU-shaped hand-off) —
/// which buys back single-digit milliseconds at the cost of holding two
/// copies of the view and a much larger correctness surface, so it is
/// deliberately not done here.
enum BatchEmit<'a> {
    Always,
    Cadenced(&'a mut Option<Instant>),
    Suppress,
}

#[cfg(test)]
fn land_batch(shared: &Arc<Shared>, buffer: &mut Vec<DirEntry>) {
    let mut scratch = Vec::new();
    land_batch_with_emit(shared, buffer, &mut scratch, BatchEmit::Always);
}

fn land_batch_with_cadence(
    shared: &Arc<Shared>,
    buffer: &mut Vec<DirEntry>,
    prepared_buf: &mut Vec<PreparedEntry>,
    force_emit: bool,
    last_emit: &mut Option<Instant>,
) {
    if force_emit {
        land_batch_with_emit(shared, buffer, prepared_buf, BatchEmit::Always);
        *last_emit = Some(Instant::now());
    } else {
        land_batch_with_emit(shared, buffer, prepared_buf, BatchEmit::Cadenced(last_emit));
    }
}

fn land_batch_with_emit(
    shared: &Arc<Shared>,
    buffer: &mut Vec<DirEntry>,
    prepared_buf: &mut Vec<PreparedEntry>,
    emit: BatchEmit<'_>,
) {
    if shared.cached_refresh {
        let mut replacement = lock_or_recover(&shared.refresh_entries);
        if let Some(entries) = replacement.as_mut() {
            entries.append(buffer);
            shared.progress.fetch_add(1, Ordering::SeqCst);
            let mut phase_changed = false;
            if matches!(
                shared.phase(),
                EnumerationPhase::Slow | EnumerationPhase::Stalled
            ) {
                shared.set_phase(EnumerationPhase::Streaming);
                phase_changed = true;
            }
            drop(replacement);
            let should_emit = match emit {
                BatchEmit::Always => true,
                BatchEmit::Suppress => phase_changed,
                BatchEmit::Cadenced(last_emit) => {
                    let due = phase_changed
                        || last_emit.is_none_or(|prev| prev.elapsed() >= STREAMING_EMIT_INTERVAL);
                    if due {
                        *last_emit = Some(Instant::now());
                    }
                    due
                }
            };
            if should_emit {
                shared.bump_and_emit();
            } else {
                shared.bump_generation();
            }
            return;
        }
    }
    if shared.batch_sink.is_none() && !buffer.is_empty() {
        // Compute casefolded display strings and encoded NameKeys off the table
        // lock into a reused scratch Vec so concurrent UI queries never wait on
        // per-entry key encoding and batches do not churn heap allocations.
        prepared_buf.reserve(buffer.len());
        prepared_buf.extend(buffer.drain(..).map(PreparedEntry::from_dir_entry));
    }
    let mut table = lock_or_recover(&shared.table);
    if let Some(sink) = &shared.batch_sink {
        sink(buffer);
    } else {
        table.stage_prepared_batch(prepared_buf.drain(..));
    }
    // This is the enumeration's progress signal (Task 2.7) — every landed
    // batch resets the indicator/stall thresholds in `apply_deadlines`.
    shared.progress.fetch_add(1, Ordering::SeqCst);
    let mut phase_changed = false;
    if matches!(
        shared.phase(),
        EnumerationPhase::Slow | EnumerationPhase::Stalled
    ) {
        shared.set_phase(EnumerationPhase::Streaming);
        shared.notify_tree(TreeEnumerationUpdate::LoadingPhaseChanged);
        phase_changed = true;
    }
    let should_emit = match emit {
        BatchEmit::Always => true,
        BatchEmit::Suppress => phase_changed,
        BatchEmit::Cadenced(last_emit) => {
            let due = phase_changed
                || shared.batch_sink.is_some()
                || last_emit.is_none_or(|prev| prev.elapsed() >= STREAMING_EMIT_INTERVAL);
            if due {
                *last_emit = Some(Instant::now());
            }
            due
        }
    };
    if should_emit {
        shared.bump_and_emit_locked(&table);
    } else {
        shared.bump_generation();
    }
}

/// Watch worker body (Task 4.5), spawned by
/// [`ListingSession::open_with_watch`] when the provider supports watching.
///
/// Polls `stream.try_recv()` in a loop: an event is pushed onto `pending`,
/// stamps `last_event_at = clock.now()`, and — if `pending` was empty before
/// this push — opens the batch by stamping `batch_opened = clock.now()` too.
/// The coalesced batch is applied ([`apply_watch_batch`]) and both stamps
/// reset whenever EITHER backstop fires:
/// - trailing-edge (the common case): `pending` is non-empty and
///   `clock.now() - last_event_at >= DEBOUNCE` — a burst followed by
///   silence flushes promptly;
/// - max-batch-age (finding F73): `pending` is non-empty and
///   `clock.now() - batch_opened >= WATCH_MAX_BATCH_AGE` — sustained
///   traffic spaced BELOW `DEBOUNCE` keeps resetting `last_event_at` and so
///   can never trip the trailing-edge condition; this is what still forces
///   a flush, bounding worst-case starvation instead of leaving it
///   unbounded. See [`WATCH_MAX_BATCH_AGE`]'s doc comment for the full
///   argument and the value's derivation.
///
/// Between polls the thread sleeps [`WATCH_POLL_TICK`] (a plain wall-clock
/// `std::thread::sleep`).
///
/// # Why a wall-clock sleep doesn't break `TestClock` determinism
///
/// The sleep only paces how often this loop re-checks — it is never part of
/// either backstop's DECISION. Both are `clock.now() - some_stamp >=
/// some_duration`, entirely driven by the injected [`Clock`]: with a
/// `TestClock`, which only moves when a test calls `advance()`, neither
/// comparison can flip from `false` to `true` on its own no matter how many
/// times (or how slowly) this loop polls in real wall time. So
/// `TestClock`-driven tests get an exact, reproducible boundary — emit
/// events, `advance()` the clock, then poll-wait (bounded, real wall-clock
/// deadline) for the applied batch's effect to become observable. The
/// polling/sleeping is what makes that wait finite in practice; it is not
/// what makes the test correct.
///
/// Stops (without joining — see module docs) as soon as `shared.cancel` is
/// observed, or once `stream` reports [`TryRecvResult::Terminated`] (any
/// still-pending, not-yet-flushed batch is applied first, so a terminating
/// stream never silently drops a real change).
fn watch_worker_loop(
    shared: &Arc<Shared>,
    stream: WatchStream,
    provider: &(dyn VfsProvider + Send + Sync),
    watched_path: &VPath,
    clock: &dyn Clock,
) {
    let mut pending: Vec<WatchEvent> = Vec::new();
    let mut last_event_at: Option<Instant> = None;
    // `Some(instant)` once the current batch received its first event —
    // what [`WATCH_MAX_BATCH_AGE`] is measured from. Reset alongside
    // `last_event_at` whenever the batch flushes, by either backstop.
    let mut batch_opened: Option<Instant> = None;
    // The last flush came from the max-age backstop, not a quiet gap.
    let mut sustained = false;

    loop {
        if shared.cancel.load(Ordering::SeqCst) {
            return;
        }

        // Preserve event order: apply queued changes after the replacement,
        // never to cached rows that the snapshot would overwrite.
        if shared.cached_refresh && !shared.complete.load(Ordering::SeqCst) {
            #[cfg(test)]
            shared
                .test_watch_waiting_for_refresh
                .store(true, Ordering::SeqCst);
            thread::sleep(WATCH_POLL_TICK);
            continue;
        }

        // Take everything already waiting, not one event per poll tick: one
        // per tick capped intake at ~60-200 events/s (Windows rounds the tick
        // up to ~15 ms), so a bulk delete left the listing working through
        // its backlog for many seconds after the files were gone — and the
        // backed-up channel overflowed into full rescans. Capped per pass so
        // the flush checks below still run under a flood.
        let mut idle = false;
        let mut waited_idle = false;
        for drained in 0..WATCH_DRAIN_PER_TICK {
            let received = if drained == 0 && pending.is_empty() {
                waited_idle = true;
                stream.recv_timeout(WATCH_IDLE_WAIT)
            } else {
                stream.try_recv()
            };
            match received {
                TryRecvResult::Event(Ok(event)) => {
                    let now = clock.now();
                    if pending.is_empty() {
                        batch_opened = Some(now);
                    }
                    pending.push(event);
                    // F77 diagnosis: high-water mark of the per-debounce-window
                    // buffer. No-op with the feature off.
                    #[cfg(feature = "soak-diag")]
                    shared
                        .diag_pending_peak
                        .fetch_max(pending.len(), Ordering::Relaxed);
                    last_event_at = Some(now);
                    #[cfg(test)]
                    shared
                        .test_watch_events_received
                        .fetch_add(1, Ordering::SeqCst);
                }
                TryRecvResult::Event(Err(err)) => {
                    lock_or_recover(&shared.errors).record(CoreError::from(err));
                }
                TryRecvResult::Terminated => {
                    if !pending.is_empty() {
                        apply_watch_batch(
                            shared,
                            provider,
                            watched_path,
                            std::mem::take(&mut pending),
                        );
                    }
                    return;
                }
                TryRecvResult::Empty => {
                    idle = true;
                    break;
                }
            }
        }

        if shared.coarse_watch.load(Ordering::Acquire) {
            if !pending.is_empty() {
                notify_watch_observer(shared, &pending);
                pending.clear();
                last_event_at = None;
                batch_opened = None;
                shared.coarse_watch_dirty.store(true, Ordering::Release);
            }
            if idle && !waited_idle {
                thread::sleep(WATCH_POLL_TICK);
            }
            continue;
        }

        let trailing_edge_elapsed = last_event_at
            .is_some_and(|last| clock.now().saturating_duration_since(last) >= DEBOUNCE);
        let max_age = if sustained {
            WATCH_SUSTAINED_BATCH_AGE
        } else {
            WATCH_MAX_BATCH_AGE
        };
        let max_age_elapsed = batch_opened
            .is_some_and(|opened| clock.now().saturating_duration_since(opened) >= max_age);

        if trailing_edge_elapsed || max_age_elapsed {
            sustained = !trailing_edge_elapsed;
            apply_watch_batch(shared, provider, watched_path, std::mem::take(&mut pending));
            last_event_at = None;
            batch_opened = None;
        }

        // Sleep only when caught up with pending debounce work; when
        // `pending` was already empty, the next iteration blocks in
        // `recv_timeout(WATCH_IDLE_WAIT)`.
        if idle && !pending.is_empty() {
            thread::sleep(WATCH_POLL_TICK);
        }
    }
}

/// Bind an off-lock identity observation to `id`, but only while the listing
/// is still the one it was taken from. False when anything moved meanwhile.
fn bind_identity_if_unchanged(
    shared: &Shared,
    epoch: u64,
    generation: u64,
    id: EntryId,
    stamp: u64,
    identity: quickthorn_vfs::ObjectIdentity,
) -> bool {
    let mut table = lock_or_recover(&shared.table);
    let bound = shared.enumeration_epoch.load(Ordering::SeqCst) == epoch
        && shared.generation.load(Ordering::SeqCst) == generation
        && table.bind_observed_identity(id, stamp, identity);
    if bound {
        shared.bump_and_emit_locked(&table);
    }
    bound
}

fn notify_watch_observer(shared: &Shared, events: &[WatchEvent]) {
    let observer = lock_or_recover(&shared.watch_observer).clone();
    if let Some(observer) = observer {
        observer(events);
    }
}

/// Apply one debounce-coalesced batch of watch events under a single table
/// lock hold (per-event I/O — `provider.metadata` — happens OUTSIDE the
/// lock, before it's taken; see below).
///
/// - A [`WatchEventKind::Rescan`] anywhere in `events` supersedes per-event
///   patching entirely: [`rescan`] re-enumerates `watched_path` and this
///   function returns without looking at any other event in the batch.
/// - Otherwise, `events` is folded per-name (last segment of
///   `WatchEvent::path`) into a `HashMap` — only the FINAL event for a given
///   name matters within one debounce window, so e.g. a `Created` followed
///   by a `Deleted` for the same path in the same batch correctly ends as a
///   removal, not a resurrected row.
/// - `Created`/`Modified` fold to a `provider.metadata` call (outside the
///   lock — I/O); a `NotFound` result is the documented race (the path is
///   already gone again by the time it's stat'd) and folds to a removal of
///   that name. Any other metadata error is
///   recorded like a stream error, and that name is simply skipped for this
///   batch (a later event will retry it).
/// - `Deleted` folds straight to a removal, no I/O needed.
/// - The resulting upsert/removal set is applied via
///   [`ListingTable::insert_sorted`]/[`ListingTable::remove_by_name_sorted`]
///   (binary-search splice, no full re-sort) when `events.len() <=
///   [`RESORT_THRESHOLD`]`, else via [`ListingTable::apply_patch_batch`] (one
///   full rebuild) — the task brief's targeted-insert/fallback-rebuild
///   split.
///
/// Bumps the generation and emits a [`ListingUpdated`]
/// ([`Shared::bump_and_emit`]) exactly once for the whole applied batch —
/// never a re-listing, only `generation`/`total` (Task 4.6).
fn apply_watch_batch(
    shared: &Arc<Shared>,
    provider: &(dyn VfsProvider + Send + Sync),
    watched_path: &VPath,
    events: Vec<WatchEvent>,
) {
    notify_watch_observer(shared, &events);
    if shared.coarse_watch.load(Ordering::Acquire) {
        shared.coarse_watch_dirty.store(true, Ordering::Release);
        return;
    }
    if events.iter().any(|e| e.kind == WatchEventKind::Rescan) {
        rescan(shared, provider, watched_path);
        return;
    }

    let use_targeted = events.len() <= RESORT_THRESHOLD;

    // Fold per-name: only the final event for a given name matters within
    // one debounce window (see doc comment above).
    let mut folded: HashMap<VfsName, WatchEvent> = HashMap::new();
    for event in events {
        if let Some(name) = event.path.segments().last().cloned() {
            folded.insert(name, event);
        }
    }
    // F77 diagnosis: high-water mark of one batch's coalesced-by-name map
    // (dropped at the end of this function either way — this only records
    // how large it got). No-op with the feature off.
    #[cfg(feature = "soak-diag")]
    shared
        .diag_folded_peak
        .fetch_max(folded.len(), Ordering::Relaxed);

    let mut upserts = Vec::new();
    let mut removals = Vec::new();
    for (name, event) in folded {
        match event.kind {
            WatchEventKind::Created | WatchEventKind::Modified => {
                #[cfg(test)]
                shared
                    .test_watch_metadata_reads
                    .fetch_add(1, Ordering::SeqCst);
                match provider.metadata(&event.path) {
                    Ok(metadata) => upserts.push(DirEntry { name, metadata }),
                    // Race: the path is gone again already, so it is a
                    // removal. Its `Deleted` either folded away under this
                    // name or is still coming; a re-creation brings its own
                    // `Created`. (A full rescan here ran about once a second
                    // during a Quickthorn copy — UX audit 2026-11-17, T1.)
                    Err(VfsError::NotFound { .. }) => removals.push(name),
                    Err(other) => {
                        lock_or_recover(&shared.errors).record(CoreError::from(other));
                    }
                }
            }
            WatchEventKind::Deleted => removals.push(name),
            WatchEventKind::Rescan => {
                // Guarded against above (a Rescan-containing batch returns
                // before this fold runs) — handled again here rather than
                // assumed unreachable, so a stray one never panics.
                rescan(shared, provider, watched_path);
                return;
            }
        }
    }

    {
        let mut table = lock_or_recover(&shared.table);
        let slots_before = table.slot_count();
        // A folder whose computed size is current and whose re-stat changed
        // nothing listed keeps its row as is (UX-04).
        upserts.retain(|entry| !table.refresh_attributes_preserving_computed_dir_size(entry));
        if use_targeted {
            for name in &removals {
                table.remove_by_name_sorted(name);
            }
            for entry in upserts {
                table.remove_by_name_sorted(&entry.name);
                table.insert_sorted(entry);
            }
        } else {
            table.apply_patch_batch(removals, upserts);
        }
        release_retired_slots(shared, &mut table, slots_before);
        if shared.folder_rows_revision.load(Ordering::Relaxed) != 0 {
            shared.advance_folder_rows();
        }
        shared.bump_and_emit_locked(&table);
    }
}

/// Keep a long-open, busy folder's table bounded: when a change had to add
/// slots while too many retired ones pile up, free those and start a new
/// enumeration epoch, so every id held from before is refused instead of
/// naming another file. Tabs then drop their marks and find the cursor again
/// by name. A change that only removes entries never does this.
fn release_retired_slots(shared: &Shared, table: &mut ListingTable, slots_before: usize) {
    if table.slot_count() > slots_before && table.release_retired() {
        shared.enumeration_epoch.fetch_add(1, Ordering::SeqCst);
    }
}

/// Re-enumerate `watched_path` and reconcile the table with the result — the
/// escape hatch for a [`WatchEventKind::Rescan`] event (the provider lost
/// the watch, or a backend overflow).
///
/// The table is NOT replaced: [`ListingTable::reconcile`] matches the fresh
/// entries by name, so survivors keep their [`EntryId`]s and the session's
/// sort, filter and hidden visibility are untouched by construction. The
/// enumeration epoch does not move, so tabs keep their cursor and selection
/// for every entry that still exists (UX audit 2026-11-17, T1/T2). Before
/// this, a rescan swapped in a fresh table, reassigned every id and made
/// every tab drop its marks — about once a second during a Quickthorn copy.
///
/// The enumeration runs before the table lock is taken. Enumeration errors
/// are recorded like any other stream error rather than propagated — a watch
/// worker has no caller to hand a `Result` back to — and leave the table as
/// it was. Either way, bumps the generation and emits a [`ListingUpdated`].
///
/// [`EntryId`]: crate::EntryId
fn rescan_worker_loop(
    shared: &Arc<Shared>,
    provider: &(dyn VfsProvider + Send + Sync),
    watched_path: &VPath,
) {
    loop {
        while !shared.complete.load(Ordering::SeqCst) {
            if shared.cancel.load(Ordering::SeqCst) {
                let mut state = lock_or_recover(&shared.rescan_state);
                state.running = false;
                state.pending = false;
                return;
            }
            thread::sleep(WATCH_POLL_TICK);
        }
        if shared.cancel.load(Ordering::SeqCst) {
            let mut state = lock_or_recover(&shared.rescan_state);
            state.running = false;
            state.pending = false;
            return;
        }
        rescan(shared, provider, watched_path);
        let mut state = lock_or_recover(&shared.rescan_state);
        if state.pending && !shared.cancel.load(Ordering::SeqCst) {
            state.pending = false;
        } else {
            state.running = false;
            state.pending = false;
            return;
        }
    }
}

fn request_rescan(
    shared: &Arc<Shared>,
    provider: &std::sync::Weak<dyn VfsProvider + Send + Sync>,
    path: &VPath,
) -> bool {
    if shared.cancel.load(Ordering::SeqCst) {
        return false;
    }
    let Some(provider) = provider.upgrade() else {
        return false;
    };
    {
        let mut state = lock_or_recover(&shared.rescan_state);
        if state.running {
            state.pending = true;
            return true;
        }
        state.running = true;
        state.pending = false;
    }
    let running = Arc::clone(shared);
    let path = path.clone();
    let spawned = thread::Builder::new()
        .name("quickthorn-rescan".to_owned())
        .spawn(move || {
            rescan_worker_loop(&running, provider.as_ref(), &path);
        });
    if spawned.is_err() {
        let mut state = lock_or_recover(&shared.rescan_state);
        state.running = false;
        state.pending = false;
        return false;
    }
    true
}

fn rescan(shared: &Arc<Shared>, provider: &(dyn VfsProvider + Send + Sync), watched_path: &VPath) {
    #[cfg(test)]
    if shared.test_superseding_rescans.load(Ordering::SeqCst) {
        superseding_rescan(shared, provider, watched_path);
        return;
    }
    let fresh = provider
        .list(watched_path, ListOptions::default())
        .map_err(CoreError::from)
        .and_then(|stream| {
            stream
                .map(|entry| entry.map_err(CoreError::from))
                .collect::<Result<Vec<_>>>()
        });
    if shared.cancel.load(Ordering::SeqCst) {
        return;
    }
    match fresh {
        Ok(entries) => {
            let mut table = lock_or_recover(&shared.table);
            let slots_before = table.slot_count();
            table.reconcile(entries);
            release_retired_slots(shared, &mut table, slots_before);
            shared.advance_folder_rows();
            shared.bump_and_emit_locked(&table);
        }
        Err(err) => {
            lock_or_recover(&shared.errors).record(err);
            shared.bump_and_emit();
        }
    }
}

#[cfg(test)]
thread_local! {
    static SUPERSEDING_RESCANS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Test-only: every listing session opened on this thread from now on
/// rescans the old way. See `Shared::test_superseding_rescans`.
#[cfg(test)]
pub(crate) fn use_superseding_rescans_on_this_thread() {
    SUPERSEDING_RESCANS.with(|flag| flag.set(true));
}

/// Test-only: the pre-2026-11-17 rescan — replace the table with a fresh
/// enumeration and start a new enumeration epoch, reassigning every id. See
/// `Shared::test_superseding_rescans`.
#[cfg(test)]
fn superseding_rescan(
    shared: &Arc<Shared>,
    provider: &(dyn VfsProvider + Send + Sync),
    watched_path: &VPath,
) {
    let known_dir_size = lock_or_recover(&shared.table).known_dir_size();
    match ListingTable::enumerate_with_known_dir_size(provider, watched_path, known_dir_size) {
        Ok(mut fresh) => {
            let mut table = lock_or_recover(&shared.table);
            let (key, direction) = table.sort();
            let filter = table.filter().map(str::to_owned);
            fresh.set_show_hidden(table.show_hidden());
            fresh.set_sort(key, direction);
            if let Some(pattern) = filter {
                fresh.set_filter(&pattern);
            }
            *table = fresh;
            shared.enumeration_epoch.fetch_add(1, Ordering::SeqCst);
            shared.bump_and_emit_locked(&table);
        }
        Err(err) => {
            lock_or_recover(&shared.errors).record(err);
            shared.bump_and_emit();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use quickthorn_vfs::{Capabilities, FileType, Metadata};

    /// Spin-poll `predicate` until it's `true` or `timeout` elapses.
    ///
    /// Bounded-deadline polling, not a fixed sleep-and-hope: callers assert
    /// on the return value, so a slow/stuck worker fails the test instead of
    /// hanging it.
    fn wait_for(mut predicate: impl FnMut() -> bool, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if predicate() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            thread::yield_now();
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn file_entry(name: &str) -> DirEntry {
        DirEntry {
            name: VfsName::from(name),
            metadata: Metadata {
                attributes: Default::default(),
                object_identity: None,
                file_type: FileType::File,
                is_hidden: false,
                size: 0,
                mtime: None,
                extras: None,
            },
        }
    }

    /// favorite-places review: a cancelled listing publishes no later rows.
    /// An entry accepted before cancellation still lands; one received
    /// after it is dropped, and nothing is recorded for it.
    #[test]
    fn accept_drops_an_entry_received_after_cancellation() {
        let shared = new_shared();
        let mut buffer = Vec::new();
        let mut batch_opened = None;
        accept(
            &shared,
            Ok(file_entry("before")),
            &mut buffer,
            &mut batch_opened,
        );
        shared.cancel.store(true, Ordering::SeqCst);
        accept(
            &shared,
            Ok(file_entry("after")),
            &mut buffer,
            &mut batch_opened,
        );
        accept(
            &shared,
            Err(quickthorn_vfs::VfsError::Io {
                message: "late".into(),
            }),
            &mut buffer,
            &mut batch_opened,
        );
        let names: Vec<String> = buffer.iter().map(|entry| entry.name.display()).collect();
        assert_eq!(names, ["before"]);
        assert_eq!(lock_or_recover(&shared.errors).count, 0);
        land_batch(&shared, &mut buffer);
        assert_eq!(lock_or_recover(&shared.table).len(), 1);
    }

    /// One item fed through a [`GatedProvider`]'s channel: either a
    /// (successful) entry or a per-entry stream error.
    enum GatedItem {
        Entry(DirEntry),
        Error(VfsError),
    }

    /// A `VfsProvider` whose `list()` stream yields entries only as the test
    /// releases them over an mpsc channel — `GatedIter::next()` blocks on
    /// `Receiver::recv()`, so the worker thread genuinely blocks on
    /// "provider I/O" the same way a slow real provider would. Dropping (or
    /// explicitly dropping) the paired `Sender` closes the channel, which
    /// `GatedIter` observes as stream end.
    struct GatedProvider {
        receiver: Mutex<Option<mpsc::Receiver<GatedItem>>>,
    }

    impl GatedProvider {
        /// Build a gated provider plus the sender the test uses to release
        /// entries into it.
        fn new() -> (Arc<Self>, Sender<GatedItem>) {
            let (tx, rx) = mpsc::channel();
            (
                Arc::new(Self {
                    receiver: Mutex::new(Some(rx)),
                }),
                tx,
            )
        }
    }

    impl VfsProvider for GatedProvider {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                list: true,
                ..Capabilities::default()
            }
        }

        fn list(&self, _path: &VPath, _opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
            let rx = lock_or_recover(&self.receiver)
                .take()
                .unwrap_or_else(|| panic!("GatedProvider::list called more than once in a test"));
            Ok(ListingStream::from_iter(GatedIter { rx }))
        }
    }

    struct GatedIter {
        rx: mpsc::Receiver<GatedItem>,
    }

    impl Iterator for GatedIter {
        type Item = quickthorn_vfs::Result<DirEntry>;

        fn next(&mut self) -> Option<Self::Item> {
            match self.rx.recv() {
                Ok(GatedItem::Entry(entry)) => Some(Ok(entry)),
                Ok(GatedItem::Error(err)) => Some(Err(err)),
                Err(_) => None,
            }
        }
    }

    /// A `VfsProvider` whose `list()` stream is backed by an already-built
    /// `Vec` but which **explicitly reports no size hint** — `size_hint()`
    /// returns `(0, None)`, exactly as `std::fs::ReadDir` (and so
    /// `LocalProvider::list`) does.
    ///
    /// This is deliberately NOT `ListingStream::from_entries`: that wraps a
    /// `vec::IntoIter`, whose `size_hint` reports the real remaining count,
    /// so a batching strategy that leans on `size_hint` would look healthy
    /// against it while the real `ReadDir` path stayed pathological. The
    /// override here is what keeps the batch-count regression test honest.
    struct NoSizeHintProvider {
        entries: Mutex<Option<Vec<DirEntry>>>,
    }

    impl NoSizeHintProvider {
        fn new(entries: Vec<DirEntry>) -> Arc<Self> {
            Arc::new(Self {
                entries: Mutex::new(Some(entries)),
            })
        }
    }

    impl VfsProvider for NoSizeHintProvider {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                list: true,
                ..Capabilities::default()
            }
        }

        fn list(&self, _path: &VPath, _opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
            let entries = lock_or_recover(&self.entries)
                .take()
                .unwrap_or_else(|| panic!("NoSizeHintProvider::list called more than once"));
            Ok(ListingStream::from_iter(NoSizeHintIter {
                inner: entries.into_iter(),
            }))
        }
    }

    struct NoSizeHintIter {
        inner: std::vec::IntoIter<DirEntry>,
    }

    impl Iterator for NoSizeHintIter {
        type Item = quickthorn_vfs::Result<DirEntry>;

        fn next(&mut self) -> Option<Self::Item> {
            self.inner.next().map(Ok)
        }

        /// The whole point of this adapter: pretend, like `ReadDir` does,
        /// that nothing is known about how many entries remain.
        fn size_hint(&self) -> (usize, Option<usize>) {
            (0, None)
        }
    }

    fn root() -> VPath {
        VPath::parse("/").unwrap()
    }

    fn names_in(session: &ListingSession) -> Vec<String> {
        session
            .query_window(0, u32::MAX)
            .rows
            .into_iter()
            .map(|r| r.name)
            .collect()
    }

    const POLL_TIMEOUT: Duration = Duration::from_secs(5);

    /// [`PUMP_QUEUE_DEPTH`] must stay at least one whole [`BATCH_SIZE`] deep.
    ///
    /// Its doc comment states the design constraint ("several batches deep,
    /// so a brief hiccup on either side never starves the other"): once the
    /// queue is SHORTER than a batch, the pump blocks partway through filling
    /// every single batch, so the two threads ping-pong instead of pipelining
    /// and the landed-batch count stops being a function of the entry count
    /// alone.
    ///
    /// Mutation-testing finding (docs/mutation-testing.md, task 8.4):
    /// `BATCH_SIZE * 4` → `BATCH_SIZE / 4` (256, below one batch) was caught
    /// on one sweep and MISSED on the next — the batch-count tests notice it
    /// only when the thread interleaving happens to go the right way. A
    /// timing-dependent catch is not a catch, so the invariant that actually
    /// matters is asserted directly here. The exact multiplier is still free
    /// to change: `* 4` and `+ 4` both satisfy this, and neither is
    /// behaviourally observable.
    #[test]
    fn pump_queue_stays_at_least_one_full_batch_deep() {
        // Spelled as `min` rather than `assert!(a >= b)` so it survives
        // clippy::assertions_on_constants, which (correctly, in general)
        // rejects an assertion the compiler can fold away — the whole point
        // here is that the folded value is the invariant.
        assert_eq!(
            PUMP_QUEUE_DEPTH.min(BATCH_SIZE),
            BATCH_SIZE,
            "PUMP_QUEUE_DEPTH ({PUMP_QUEUE_DEPTH}) must hold at least one \
             whole BATCH_SIZE ({BATCH_SIZE}) so the pump never blocks partway \
             through filling a batch"
        );
    }

    /// `is_empty` must track `len`, and `Debug` must actually render the
    /// session's state.
    ///
    /// Mutation-testing finding (docs/mutation-testing.md, task 8.4):
    /// `is_empty -> false`, `is_empty`'s `==` flipped to `!=`, and the whole
    /// `Debug` body replaced by a no-op all survived — none of the three was
    /// observed anywhere in the suite.
    #[test]
    fn is_empty_tracks_len_and_debug_renders_session_state() {
        let (provider, tx) = GatedProvider::new();
        let session = ListingSession::open(provider, root()).expect("open must succeed");

        assert!(session.is_empty(), "a session with nothing landed is empty");
        assert_eq!(session.len(), 0);

        tx.send(GatedItem::Entry(file_entry("only"))).expect("send");
        drop(tx);
        assert!(
            wait_for(|| session.is_complete(), POLL_TIMEOUT),
            "enumeration never completed"
        );

        assert_eq!(session.len(), 1);
        assert!(
            !session.is_empty(),
            "a session with a landed entry is not empty"
        );

        let rendered = format!("{session:?}");
        for expected in ["ListingSession", "generation", "len", "is_complete"] {
            assert!(
                rendered.contains(expected),
                "Debug output {rendered:?} must mention {expected:?}"
            );
        }
    }

    /// Task 5.7 foundation: `position_of`/`id_at`/`entry` must agree with
    /// each other and survive a `set_sort` — the session-level counterparts
    /// of `listing::tests::position_of_and_id_at_track_an_id_across_a_re_sort`,
    /// exercised through the public `ListingSession` surface a workspace
    /// cursor actually uses.
    #[test]
    fn position_of_id_at_and_entry_agree_and_survive_a_resort() {
        use quickthorn_testkit::FakeVfs;

        let vfs = FakeVfs::builder()
            .dir("/")
            .file("/bbb.txt", 1)
            .file("/aaa.txt", 2)
            .build();
        let session = ListingSession::open(Arc::new(vfs), root()).expect("open must succeed");
        assert!(
            wait_for(|| session.len() == 2, POLL_TIMEOUT),
            "enumeration never landed both entries"
        );

        // Default sort (name asc): aaa.txt (id_at 0), bbb.txt (id_at 1).
        let aaa_id = session.id_at(0).expect("id at index 0");
        let bbb_id = session.id_at(1).expect("id at index 1");
        assert_eq!(
            session.entry(aaa_id).map(|r| r.name),
            Some("aaa.txt".to_owned())
        );
        assert_eq!(
            session.entry(bbb_id).map(|r| r.name),
            Some("bbb.txt".to_owned())
        );
        assert_eq!(session.position_of(aaa_id), Some(0));
        assert_eq!(session.position_of(bbb_id), Some(1));
        assert_eq!(
            session.id_at(2),
            None,
            "past the end of the view must be None, not panic"
        );

        // Re-sort by size descending: aaa.txt (size 2) first, bbb.txt (size 1) second.
        session.set_sort(SortKey::Size, SortDirection::Desc);
        assert_eq!(
            session.position_of(aaa_id),
            Some(0),
            "the id must be found at its NEW view position after a re-sort"
        );
        assert_eq!(session.position_of(bbb_id), Some(1));
        // The row itself is unaffected by view order.
        assert_eq!(
            session.entry(aaa_id).map(|r| r.name),
            Some("aaa.txt".to_owned())
        );
    }

    /// Independent-review fix-round finding: `workspace::Tab::query_window`
    /// used to call [`ListingSession::query_window`] once (one lock
    /// acquisition), then [`ListingSession::id_at`] once PER ROW (one MORE
    /// acquisition each) to recover each row's id for `selected`
    /// decoration. This demonstrates the hazard class that split-lock
    /// pattern had: a mutation landing BETWEEN the row fetch and the id
    /// fetches shifts view indices, so a row already fetched no longer
    /// corresponds to the id fetched moments later at that same index — a
    /// real background batch/watch-patch landing between two separately
    /// held locks has the IDENTICAL effect on view indices as the
    /// synchronous `set_sort` used here to land it deterministically,
    /// without needing a real thread race.
    /// [`ListingSession::query_window_with_ids`] (what `Tab::query_window`
    /// now calls) reads rows and ids together under ONE acquisition, so
    /// there is no gap for anything to land in — proved on the same
    /// fixture, after the same mutation.
    #[test]
    fn query_window_with_ids_is_immune_to_the_split_lock_hazard_the_old_pattern_had() {
        use quickthorn_testkit::FakeVfs;

        let vfs = FakeVfs::builder()
            .dir("/")
            .file("/aaa.txt", 1)
            .file("/bbb.txt", 2)
            .file("/ccc.txt", 3)
            .build();
        let session = ListingSession::open(Arc::new(vfs), root()).expect("open must succeed");
        assert!(
            wait_for(|| session.len() == 3, POLL_TIMEOUT),
            "enumeration never completed"
        );
        assert_eq!(names_in(&session), vec!["aaa.txt", "bbb.txt", "ccc.txt"]);

        // --- Reproduce the hazard the OLD split-lock pattern had ---
        // 1st acquisition.
        let old_style_rows = session.query_window(0, 3).rows;

        // Something lands "in between" the two phases. A real background
        // batch/watch-patch landing between two separately held locks shifts
        // view indices exactly like this does — the synchronous `set_sort` is
        // a deterministic stand-in for that same effect, not a different bug.
        session.set_sort(SortKey::Name, SortDirection::Desc);
        let old_style_ids: Vec<EntryId> = (0..3)
            .map(|i| session.id_at(i).expect("id at index")) // 2nd..4th acquisitions, AFTER the shift
            .collect();
        let old_style_names: Vec<String> = old_style_ids
            .iter()
            .map(|&id| session.entry(id).expect("live entry").name)
            .collect();
        assert_ne!(
            old_style_rows
                .iter()
                .map(|r| r.name.clone())
                .collect::<Vec<_>>(),
            old_style_names,
            "the hazard: rows fetched BEFORE the shift no longer correspond \
             to the ids fetched AFTER it — this is what let `selected` land \
             on the wrong row under the old split-lock pattern"
        );

        // --- The fix: one acquisition, always self-consistent ---
        let (window, ids) = session.query_window_with_ids(0, 3, None);
        let paired_names: Vec<String> = ids
            .iter()
            .map(|&id| session.entry(id).expect("live entry").name)
            .collect();
        assert_eq!(
            window
                .rows
                .iter()
                .map(|r| r.name.clone())
                .collect::<Vec<_>>(),
            paired_names,
            "query_window_with_ids's rows and ids must always name the same entries"
        );
    }

    /// Dropping a session must signal its worker(s) to stop.
    ///
    /// Mutation-testing finding (docs/mutation-testing.md, task 8.4):
    /// replacing the whole `Drop` body with `()` survived. The existing
    /// `drop_while_worker_is_blocked_on_provider_io_returns_promptly` test
    /// only asserts that the DROP itself doesn't hang — which an empty
    /// `drop` trivially satisfies — never that the cancel flag was raised.
    /// Asserted through a retained `Arc<Shared>` so it is observable after
    /// the handle is gone.
    #[test]
    fn dropping_a_session_raises_the_cancel_flag_its_workers_poll() {
        let (provider, tx) = GatedProvider::new();
        let session = ListingSession::open(provider, root()).expect("open must succeed");
        let shared = Arc::clone(&session.shared);

        assert!(
            !shared.cancel.load(Ordering::SeqCst),
            "a live session must not be cancelled"
        );

        drop(session);

        assert!(
            shared.cancel.load(Ordering::SeqCst),
            "dropping a session must raise the cancel flag its workers poll"
        );

        // The batching thread observes it and exits, dropping the receiver;
        // the pump's next send then fails. Bounded, not a fixed sleep.
        assert!(
            wait_for(
                || tx.send(GatedItem::Entry(file_entry("late"))).is_err(),
                POLL_TIMEOUT
            ),
            "the worker must stop consuming after cancellation"
        );
    }

    /// Task 3.1 / listing-engine spec "Cancel keeps already-landed rows":
    /// cancelling after some batches have landed must retain those rows,
    /// move the session to `Cancelled`, and record no listing error.
    #[test]
    fn cancel_enumeration_after_batches_landed_retains_rows_reports_cancelled_and_no_error() {
        let (provider, tx) = GatedProvider::new();
        let session = ListingSession::open(provider, root()).expect("open must succeed");

        for name in ["a.txt", "b.txt", "c.txt"] {
            tx.send(GatedItem::Entry(file_entry(name))).unwrap();
        }
        assert!(
            wait_for(|| session.len() == 3, POLL_TIMEOUT),
            "the first batch never landed"
        );
        let landed_names = names_in(&session);

        session.cancel_enumeration();

        assert_eq!(session.enumeration_phase(), EnumerationPhase::Cancelled);
        assert!(
            session.is_complete(),
            "a cancelled session is terminal — no further rows will land"
        );
        assert!(
            session.first_error().is_none(),
            "a cancel is a caller decision, not a failure"
        );
        assert_eq!(
            session.len(),
            3,
            "every row already landed must be retained"
        );
        assert_eq!(names_in(&session), landed_names);

        let window = session.query_window(0, 10);
        assert_eq!(window.enumeration_phase, ApiEnumerationPhase::Cancelled);
        assert!(window.complete);
        assert!(window.listing_error.is_none());
        assert_eq!(
            window
                .rows
                .iter()
                .map(|r| r.name.clone())
                .collect::<Vec<_>>(),
            landed_names,
            "query_window after a cancel must still return the retained rows"
        );

        drop(tx);
    }

    /// Task 3.1 / listing-engine spec "Cancel before any batch lands": a
    /// session cancelled before anything landed must report `Cancelled`
    /// with zero rows — never `Complete`, which is what a slow but genuinely
    /// EMPTY directory now reports (group 2). The two states must stay
    /// distinguishable.
    #[test]
    fn cancel_enumeration_before_any_batch_lands_reports_cancelled_with_zero_rows() {
        let (provider, tx) = GatedProvider::new();
        let session = ListingSession::open(provider, root()).expect("open must succeed");

        session.cancel_enumeration();

        assert_eq!(session.enumeration_phase(), EnumerationPhase::Cancelled);
        assert_ne!(
            session.enumeration_phase(),
            EnumerationPhase::Complete,
            "cancelling an empty-so-far listing must not read as a completed empty directory"
        );
        assert!(session.is_complete());
        assert_eq!(session.len(), 0);
        assert!(session.first_error().is_none());

        let window = session.query_window(0, 10);
        assert_eq!(window.enumeration_phase, ApiEnumerationPhase::Cancelled);
        assert_eq!(window.total, 0);
        assert!(window.rows.is_empty());

        drop(tx);
    }

    /// Task 3.2 / listing-engine spec "Cancelling a finished session does
    /// not rewrite its outcome": a cancel arriving after the session has
    /// already completed successfully must be a no-op — the phase stays
    /// `Complete`, not `Cancelled`, and nothing else about the session
    /// (generation, retained rows) moves either.
    ///
    /// # Ordering guarantee this relies on
    /// [`ListingSession::cancel_enumeration`] and `finish` both acquire
    /// `Shared::table`'s lock BEFORE testing the current phase and write
    /// the terminal phase inside that same lock hold (see
    /// `cancel_enumeration`'s and `finish`'s doc comments). The mutex
    /// therefore serialises the two: whichever of them acquires the lock
    /// first commits its terminal phase, and the other — reading phase only
    /// once it already holds the same lock — observes that terminal phase
    /// already written and no-ops. This test exercises the deterministic
    /// half of that guarantee (`finish` has already fully committed
    /// `Complete` before `cancel_enumeration` is ever called), which is
    /// exactly the "enumeration already completed, then the caller cancels"
    /// scenario the spec names.
    #[test]
    fn cancel_enumeration_is_a_no_op_once_the_session_has_completed() {
        let (provider, tx) = GatedProvider::new();
        let session = ListingSession::open(provider, root()).expect("open must succeed");

        tx.send(GatedItem::Entry(file_entry("only.txt"))).unwrap();
        drop(tx);
        assert!(
            wait_for(|| session.is_complete(), POLL_TIMEOUT),
            "session never reached completion"
        );
        assert_eq!(session.enumeration_phase(), EnumerationPhase::Complete);
        let generation_before = session.generation();

        session.cancel_enumeration();

        assert_eq!(
            session.enumeration_phase(),
            EnumerationPhase::Complete,
            "a cancel arriving after completion must not rewrite it"
        );
        assert!(session.is_complete());
        assert_eq!(session.len(), 1, "the completed row must still be there");
        assert_eq!(
            session.generation(),
            generation_before,
            "a no-op cancel must not bump generation or emit an update"
        );
        assert_eq!(
            session.query_window(0, 10).enumeration_phase,
            ApiEnumerationPhase::Complete
        );
    }

    /// Task 3.2 / listing-engine spec: cancelling an already-`Failed`
    /// session must be a no-op too, keeping its recorded listing error
    /// rather than replacing it with a cancel's "no error" semantics.
    #[test]
    fn cancel_enumeration_is_a_no_op_once_the_session_has_failed_and_keeps_its_error() {
        use quickthorn_testkit::{FakeVfs, Fault};

        let mut vfs = FakeVfs::builder().dir("/").dir("/locked").build();
        let path = VPath::parse("/locked").unwrap();
        vfs.inject(
            &path,
            Fault::Error(VfsError::Other {
                message: "injected denial".into(),
            }),
        );
        let session = ListingSession::open(Arc::new(vfs), path).expect("open must return Ok");
        assert!(
            wait_for(|| session.is_complete(), POLL_TIMEOUT),
            "failed session must complete"
        );
        assert_eq!(session.enumeration_phase(), EnumerationPhase::Failed);
        let generation_before = session.generation();

        session.cancel_enumeration();

        assert_eq!(
            session.enumeration_phase(),
            EnumerationPhase::Failed,
            "a cancel must not overwrite an already-failed outcome"
        );
        assert_eq!(
            session.generation(),
            generation_before,
            "a no-op cancel must not bump generation"
        );
        match session.first_error() {
            Some(CoreError::Vfs(VfsError::Other { message })) => {
                assert_eq!(
                    message, "injected denial",
                    "the original listing error must survive a no-op cancel"
                );
            }
            other => panic!("expected the original recorded error, got {other:?}"),
        }
    }

    /// Task 3.4 / review finding (Critical 2): `finish` must treat an
    /// already-`Cancelled` session as terminal too, not just `Failed`.
    ///
    /// Not a timing race to force: `batch_loop`'s own per-iteration cancel
    /// check (checked before it would ever reach the stream-disconnected
    /// branch that calls `finish`) already prevents `finish` from running
    /// after a cancel in NORMAL control flow — the bug this guards against
    /// is the thin window where a disconnect is noticed in the SAME
    /// iteration a cancel commits behind it, which happens after
    /// `batch_loop`'s cancel check already read `false` for that pass.
    /// Reproducing that exact interleaving through real threads would be a
    /// stress loop, not a deterministic test. Calling `finish` directly
    /// against an already-cancelled `Shared` — the same free function
    /// `batch_loop` calls on that path — asks the only question that
    /// matters: does `finish`'s own terminal-phase guard hold, regardless
    /// of how it got invoked.
    #[test]
    fn finish_does_not_overwrite_an_already_cancelled_session() {
        let (provider, tx) = GatedProvider::new();
        let session = ListingSession::open(provider, root()).expect("open must succeed");

        tx.send(GatedItem::Entry(file_entry("a.txt"))).unwrap();
        assert!(
            wait_for(|| session.len() == 1, POLL_TIMEOUT),
            "the batch never landed"
        );

        session.cancel_enumeration();
        assert_eq!(session.enumeration_phase(), EnumerationPhase::Cancelled);

        let mut buffer = Vec::new();
        finish(&session.shared, &mut buffer);

        assert_eq!(
            session.enumeration_phase(),
            EnumerationPhase::Cancelled,
            "finish() must not overwrite an already-cancelled session with Complete"
        );
        assert!(session.is_complete());
        assert_eq!(
            session.len(),
            1,
            "the row landed before cancel must still be retained"
        );

        drop(tx);
    }

    #[test]
    fn partial_results_land_before_completion_then_stream_completes_sorted() {
        let (provider, tx) = GatedProvider::new();
        let session = ListingSession::open(provider, root()).expect("open must succeed");

        for i in 0..3 {
            tx.send(GatedItem::Entry(file_entry(&format!("file{i}"))))
                .unwrap();
        }

        // `size_hint`-gated batching (see `fill_batch`) may land these 3
        // entries as one batch or as several smaller ones depending on
        // scheduling, so the deterministic condition to poll for is the
        // actual entry count — not just "generation moved at all", which
        // could fire after only 1 or 2 have landed.
        assert!(
            wait_for(|| session.len() >= 3, POLL_TIMEOUT),
            "first 3 entries never landed"
        );
        assert_eq!(session.len(), 3);
        assert!(!session.is_complete());
        assert_eq!(names_in(&session), vec!["file0", "file1", "file2"]);
        let gen_after_first_batch = session.generation();
        assert!(gen_after_first_batch > 0);
        assert_eq!(
            session.query_window(0, 10).generation,
            gen_after_first_batch,
            "WindowResult.generation must carry the session's real counter, not the \
             table-level 0"
        );
        assert!(
            !session.query_window(0, 10).complete,
            "WindowResult.complete must report false while the session is still streaming — \
             a remote frontend has no `is_complete()` of its own to poll, only this field"
        );

        for i in 3..10 {
            tx.send(GatedItem::Entry(file_entry(&format!("file{i}"))))
                .unwrap();
        }
        drop(tx); // close the channel: stream ends.

        assert!(
            wait_for(|| session.is_complete(), POLL_TIMEOUT),
            "session never reached completion"
        );
        assert_eq!(session.len(), 10);
        assert_eq!(session.error_count(), 0);
        assert_eq!(
            names_in(&session),
            vec![
                "file0", "file1", "file2", "file3", "file4", "file5", "file6", "file7", "file8",
                "file9",
            ]
        );
        assert!(session.generation() > gen_after_first_batch);
        assert_eq!(
            session.query_window(0, 10).generation,
            session.generation(),
            "generation must have advanced across enumeration and stay in sync with \
             WindowResult"
        );
        assert!(
            session.query_window(0, 10).complete,
            "WindowResult.complete must flip to true once the stream ends — the wire-level \
             signal a remote frontend polls instead of a local `is_complete()` call"
        );
    }

    /// Collect every [`ListingUpdated`] currently queued on `rx`, stopping
    /// once the channel has stayed quiet for `quiet` (or disconnected).
    ///
    /// Unlike `watch_tests::drain_events_after` this keeps the
    /// enumeration-phase events — they are exactly what the batch-count
    /// regression test measures.
    fn drain_all_events(rx: &Receiver<ListingUpdated>, quiet: Duration) -> Vec<ListingUpdated> {
        let mut collected = Vec::new();
        let mut last_activity = Instant::now();
        loop {
            match rx.try_recv() {
                Ok(ev) => {
                    collected.push(ev);
                    last_activity = Instant::now();
                }
                Err(mpsc::TryRecvError::Disconnected) => break,
                Err(mpsc::TryRecvError::Empty) => {
                    if last_activity.elapsed() >= quiet {
                        break;
                    }
                    thread::sleep(Duration::from_millis(1));
                }
            }
        }
        collected
    }

    /// Task 7.1 regression: batching must NOT depend on `size_hint`.
    ///
    /// The provider's stream reports `(0, None)` — what `std::fs::ReadDir`
    /// (and so `LocalProvider::list`) really reports — so a `fill_batch`
    /// gated on `stream.size_hint().0 > 0` closes every batch after a single
    /// entry, giving one `ListingTable` view rebuild and one
    /// `ListingUpdated` per ENTRY: the quadratic enumeration this task
    /// exists to kill.
    ///
    /// Counting method: `ListingUpdated` emissions on `session.events()`.
    /// That is the observable signal the spec scenario names, and it is
    /// exactly one per landed batch plus one for the completion bump (see
    /// [`batch_loop`]) — so the event count IS the landed-batch count, with
    /// no test-only instrumentation to drift out of sync with production
    /// code. The channel is never dropped while the session lives, so no
    /// emission can be silently lost between the assertion and the worker.
    #[test]
    fn no_size_hint_stream_lands_batches_bounded_by_batch_size_not_entry_count() {
        const ENTRIES: usize = 5000;

        let provider = NoSizeHintProvider::new(
            (0..ENTRIES)
                .map(|i| file_entry(&format!("f{i:06}")))
                .collect(),
        );
        let session = ListingSession::open(provider, root()).expect("open must succeed");
        let rx = session.events();

        assert!(
            wait_for(|| session.is_complete(), POLL_TIMEOUT),
            "enumeration never completed"
        );
        assert_eq!(session.len(), ENTRIES);

        let events = drain_all_events(&rx, Duration::from_millis(100));
        let ideal_batches = ENTRIES.div_ceil(BATCH_SIZE) + 1;
        // Deliberate slack over the ideal count. The property under test is
        // "batching happens at all" — the bug this exists to kill emitted one
        // batch PER ENTRY (5001 emissions against an ideal of 6), so any
        // bound in this neighbourhood separates the two by three orders of
        // magnitude. Asserting the exact ideal instead makes the test
        // timing-sensitive and it does flake: `BATCH_IDLE_FLUSH` closes a
        // batch early whenever the batcher is descheduled mid-batch for more
        // than 4 ms, which a loaded machine running the full workspace suite
        // in parallel does occasionally (observed once in ~40 full-suite
        // runs, never in 45 isolated ones — exactly the profile of a test
        // that would fail rarely and confusingly on a shared CI runner).
        // Early flushes are correct behaviour, not a defect: they are how a
        // slow provider's partial results surface promptly.
        // An ABSOLUTE cap, deliberately not derived from `BATCH_SIZE`. A
        // bound computed from the constant scales with it, so shrinking
        // `BATCH_SIZE` to 1 would move the goalposts with the defect and the
        // mutation survives — verified: it did. A literal keeps the test
        // meaningful against that mutation (5001 emissions vs a cap of 32)
        // while leaving room for legitimate batch-size choices (the current
        // 1024 gives an ideal of 6; even 512 or 256 stay well inside).
        const MAX_EMISSIONS: usize = 32;
        assert!(
            events.len() <= MAX_EMISSIONS,
            "a stream reporting no size hint must still batch: expected at most \
             {MAX_EMISSIONS} ListingUpdated emissions (ideal is \
             ceil({ENTRIES} / {BATCH_SIZE}) + 1 = {ideal_batches}; the cap allows \
             idle-flush splits under load), got {} — one batch per entry \
             would be {ENTRIES}",
            events.len()
        );
        assert!(
            !events.is_empty(),
            "enumeration must emit at least one ListingUpdated"
        );
        assert_eq!(
            events.last().map(|e| e.total),
            Some(ENTRIES as u64),
            "the last emission must report the full landed total"
        );
    }

    /// [`MAX_BATCH_AGE`], the backstop for a provider that trickles just
    /// fast enough never to look idle.
    ///
    /// The releasing thread paces one entry every [`TRICKLE`] — comfortably
    /// under [`BATCH_IDLE_FLUSH`], so the idle flush can never fire and the
    /// batch would otherwise stay open until it reached [`BATCH_SIZE`]
    /// (1024 × 2 ms ≈ 2 seconds of invisible partial results). The only
    /// thing that can make an entry visible inside the deadline below is
    /// `MAX_BATCH_AGE` bounding the open batch's age: delete it (time out on
    /// `BATCH_IDLE_FLUSH` alone) and this fails with `len() == 0`.
    ///
    /// Paced by spinning, not `thread::sleep`: a sleep on a loaded host
    /// routinely overshoots past `BATCH_IDLE_FLUSH`, which would let the
    /// IDLE flush land the batch and quietly turn this into a test that
    /// passes either way.
    ///
    /// Deadline-bounded (`wait_for`), so a regression fails in ~100 ms
    /// instead of hanging.
    #[test]
    fn a_steadily_trickling_provider_lands_a_partial_batch_within_max_batch_age() {
        /// Entry spacing: well below [`BATCH_IDLE_FLUSH`] (4 ms) so the
        /// channel never goes quiet long enough to trigger an idle flush,
        /// and well below [`MAX_BATCH_AGE`] (32 ms) so many entries arrive
        /// inside one batch's lifetime.
        const TRICKLE: Duration = Duration::from_millis(2);

        let (provider, tx) = GatedProvider::new();
        let session = ListingSession::open(provider, root()).expect("open must succeed");

        let releaser = thread::spawn(move || {
            for i in 0..BATCH_SIZE {
                let start = Instant::now();
                while start.elapsed() < TRICKLE {
                    std::hint::spin_loop();
                }
                if tx
                    .send(GatedItem::Entry(file_entry(&format!("f{i:06}"))))
                    .is_err()
                {
                    return;
                }
            }
            // Hold the stream OPEN afterwards: the property under test is
            // about an unfinished enumeration, and end-of-stream would land
            // the buffer for an entirely different reason.
            thread::sleep(Duration::from_millis(500));
        });

        // 20 x MAX_BATCH_AGE: generous for a loaded CI host (a 96 ms bound
        // flaked on a 2-core Windows runner) yet still a third of the ~2 s a
        // batch without an age bound would stay invisible.
        let deadline = MAX_BATCH_AGE * 20;
        let landed = wait_for(|| !session.is_empty(), deadline);
        assert!(
            landed,
            "a provider trickling one entry every {TRICKLE:?} — never idle for \
             {BATCH_IDLE_FLUSH:?} — must still surface partial results within \
             {deadline:?} (20 x MAX_BATCH_AGE = {MAX_BATCH_AGE:?}); nothing landed, so \
             the open batch has no age bound and would stay invisible until it \
             reached BATCH_SIZE ({BATCH_SIZE} entries ≈ {:?})",
            TRICKLE * BATCH_SIZE as u32
        );
        assert!(
            !session.is_complete(),
            "the stream must still be open — this is about PARTIAL results"
        );
        assert!(
            session.len() < BATCH_SIZE,
            "the batch must have landed early, not because it filled up"
        );

        drop(session);
        releaser.join().expect("releaser thread must not panic");
    }

    #[test]
    fn immediate_provider_error_becomes_session_failed() {
        use quickthorn_testkit::{FakeVfs, Fault};

        let mut vfs = FakeVfs::builder().dir("/").dir("/locked").build();
        let path = VPath::parse("/locked").unwrap();
        vfs.inject(
            &path,
            Fault::Error(VfsError::Other {
                message: "injected denial".into(),
            }),
        );

        let session = ListingSession::open(Arc::new(vfs), path)
            .expect("open must return Ok; list errors land as session Failed");
        assert!(
            wait_for(|| session.is_complete(), POLL_TIMEOUT),
            "failed session must complete"
        );
        match session.first_error() {
            Some(CoreError::Vfs(VfsError::Other { message })) => {
                assert_eq!(message, "injected denial");
            }
            other => panic!("expected CoreError::Vfs(Other), got {other:?}"),
        }
    }

    #[test]
    fn mid_stream_error_is_recorded_without_aborting_enumeration() {
        let (provider, tx) = GatedProvider::new();
        let session = ListingSession::open(provider, root()).expect("open must succeed");

        tx.send(GatedItem::Entry(file_entry("a"))).unwrap();
        tx.send(GatedItem::Error(VfsError::Other {
            message: "transient failure".into(),
        }))
        .unwrap();
        tx.send(GatedItem::Entry(file_entry("b"))).unwrap();
        drop(tx);

        assert!(
            wait_for(|| session.is_complete(), POLL_TIMEOUT),
            "session never reached completion"
        );
        assert_eq!(session.len(), 2);
        assert_eq!(names_in(&session), vec!["a", "b"]);
        assert_eq!(session.error_count(), 1);
        match session.first_error() {
            Some(CoreError::Vfs(VfsError::Other { message })) => {
                assert_eq!(message, "transient failure");
            }
            other => panic!("expected a recorded Other error, got {other:?}"),
        }
    }

    #[test]
    fn drop_while_worker_is_blocked_on_provider_io_returns_promptly() {
        let (provider, tx) = GatedProvider::new();
        let session = ListingSession::open(provider, root()).expect("open must succeed");

        // Give the worker a moment to actually start blocking in `recv()`
        // (best-effort; the assertion below holds regardless of the race).
        thread::sleep(Duration::from_millis(20));

        let started = Instant::now();
        drop(session);
        let elapsed = started.elapsed();

        assert!(
            elapsed < Duration::from_secs(1),
            "Drop must not block waiting on a stuck provider pull, took {elapsed:?}"
        );

        // Keep the sender alive past the assertion so the still-running
        // worker thread (it leaks by design — see module docs) doesn't
        // observe a channel disconnect mid-test; dropping it here is just
        // cleanup.
        drop(tx);
    }

    #[test]
    fn set_sort_and_set_filter_apply_during_enumeration_and_bump_generation() {
        let (provider, tx) = GatedProvider::new();
        let session = ListingSession::open(provider, root()).expect("open must succeed");

        for name in ["zebra", "apple", "mango"] {
            tx.send(GatedItem::Entry(file_entry(name))).unwrap();
        }
        assert!(
            wait_for(|| session.len() == 3, POLL_TIMEOUT),
            "first batch never landed"
        );

        let gen_before_sort = session.generation();
        session.set_sort(SortKey::Name, SortDirection::Desc);
        assert!(session.generation() > gen_before_sort);
        assert_eq!(names_in(&session), vec!["zebra", "mango", "apple"]);

        let gen_before_filter = session.generation();
        session.set_filter("an");
        assert!(session.generation() > gen_before_filter);
        assert_eq!(names_in(&session), vec!["mango"]);
        assert_eq!(session.filter(), Some("an".to_owned()));

        session.clear_filter();
        assert_eq!(session.filter(), None);

        drop(tx);
        assert!(
            wait_for(|| session.is_complete(), POLL_TIMEOUT),
            "session never reached completion"
        );
    }

    /// listing-engine spec: `ListingSession::set_show_hidden` composes with
    /// the table's predicate (Task 5.1) and, like `set_sort`/`set_filter`,
    /// bumps `generation` — proof this is a real session-level setter, not
    /// just a `ListingTable` method nothing above it calls.
    #[test]
    fn set_show_hidden_reveals_hidden_entries_and_bumps_generation() {
        let (provider, tx) = GatedProvider::new();
        let session = ListingSession::open(provider, root()).expect("open must succeed");

        tx.send(GatedItem::Entry(file_entry("visible.txt")))
            .unwrap();
        tx.send(GatedItem::Entry(DirEntry {
            name: VfsName::from(".secret"),
            metadata: Metadata {
                attributes: Default::default(),
                object_identity: None,
                file_type: FileType::File,
                is_hidden: true,
                size: 0,
                mtime: None,
                extras: None,
            },
        }))
        .unwrap();
        drop(tx);
        assert!(
            wait_for(|| session.is_complete(), POLL_TIMEOUT),
            "session never reached completion"
        );

        assert!(!session.show_hidden(), "default must be hidden-excluded");
        assert_eq!(
            names_in(&session),
            vec!["visible.txt".to_string()],
            "hidden entries must be excluded from the default view"
        );

        let gen_before = session.generation();
        session.set_show_hidden(true);
        assert!(
            session.generation() > gen_before,
            "toggling visibility must bump generation, same as set_sort/set_filter"
        );
        assert!(session.show_hidden());
        assert_eq!(
            names_in(&session),
            vec![".secret".to_string(), "visible.txt".to_string()]
        );
    }

    /// `set_filter` (via `Shared::bump_and_emit`) must have already queued a
    /// [`ListingUpdated`] on [`ListingSession::events`] by the time it
    /// RETURNS — deterministically, not "eventually": `Shared::emit`'s
    /// `event_tx.send(..)` is an `mpsc::Sender::send` on the UNBOUNDED
    /// channel [`new_shared`] builds, which never blocks and touches no
    /// other thread — it runs on whichever thread calls `set_filter`, same
    /// as the generation bump right next to it in `bump_and_emit`. So
    /// `try_recv()` immediately afterward — no wait, no timeout, nothing
    /// that could be "too slow under load" — must already see it.
    ///
    /// This is the mutation-testing guard for
    /// `dispatch::dispatch_tests::a_consumer_that_misses_an_event_recovers_current_state_by_requerying`,
    /// which deliberately never reads any event itself (see that test's doc
    /// comment for why) and relies on THIS test to prove one really would
    /// have been there to miss. Fix-round finding: the original single test
    /// proved emission by reading `ws.events()` — the WORKSPACE BUS, fed by
    /// a separate pump thread relaying THIS session's own event across a
    /// real thread hop — bounded by a 5s `recv_timeout`. That crossed a
    /// genuinely asynchronous, load-dependent boundary for no reason (nothing
    /// about "was an event emitted" requires observing the pump), and it
    /// measurably flaked (~1 run in 3) under a heavily parallel combined
    /// `cargo test` invocation. This test proves the same fact — an event
    /// was really queued — one thread hop earlier, where it is provably
    /// synchronous instead of merely usually-fast.
    #[test]
    fn set_filter_synchronously_queues_a_listing_updated_before_returning() {
        let (provider, tx) = GatedProvider::new();
        let session = ListingSession::open(provider, root()).expect("open must succeed");
        tx.send(GatedItem::Entry(file_entry("f"))).unwrap();
        drop(tx);
        assert!(
            wait_for(|| session.is_complete(), POLL_TIMEOUT),
            "session never reached completion"
        );

        let events = session.events();
        // Drain whatever enumeration-phase events already queued — this
        // test is about `set_filter`'s OWN emit, not enumeration's, and
        // both land on the same unbounded, ordered channel.
        while events.try_recv().is_ok() {}

        let generation_before = session.generation();
        session.set_filter("f");

        let update = events.try_recv().unwrap_or_else(|err| {
            panic!(
                "set_filter must have already queued a ListingUpdated by the time it \
                 returns (no wait performed — this is a synchronous, same-thread channel \
                 send, not an eventual one): {err}"
            )
        });
        assert!(
            update.generation > generation_before,
            "the queued event must carry the bumped generation"
        );
    }

    // -- Tasks 4.5 + 4.6: watch-driven patching + ListingUpdated ---------

    mod watch_tests {
        use super::*;
        use std::sync::atomic::AtomicUsize;

        use quickthorn_testkit::FakeVfs;

        /// Minimal deterministic clock, LOCAL to this crate's own tests —
        /// NOT `quickthorn_testkit::TestClock`, even though that type exists and
        /// also implements [`Clock`] with the identical
        /// origin-plus-simulated-elapsed semantics used here.
        ///
        /// Why: quickthorn-core dev-depends on quickthorn-testkit, and quickthorn-testkit
        /// depends back on quickthorn-core for exactly this trait (`TestClock:
        /// Clock`) — a cyclic crate graph. Cargo compiles the
        /// crate-under-test build of quickthorn-core (this very test binary)
        /// SEPARATELY from the plain build quickthorn-testkit links against; to
        /// rustc those are two distinct compilations of the same source, so
        /// `quickthorn_testkit::TestClock` implements a `Clock` trait that is NOT
        /// (from in here) the same type as `crate::Clock`, even though it
        /// demonstrably is from every OTHER crate's point of view (e.g.
        /// quickthorn-cli, once it exists, using both quickthorn-core and quickthorn-testkit
        /// normally — no cycle, no duplication). Implementing `Clock`
        /// directly in this compilation sidesteps that entirely.
        #[derive(Clone)]
        struct LocalTestClock {
            state: Arc<Mutex<(Instant, Duration)>>,
        }

        impl LocalTestClock {
            fn new() -> Self {
                Self {
                    state: Arc::new(Mutex::new((Instant::now(), Duration::ZERO))),
                }
            }

            fn advance(&self, by: Duration) {
                let mut state = lock_or_recover(&self.state);
                state.1 += by;
            }
        }

        impl Clock for LocalTestClock {
            fn now(&self) -> Instant {
                let state = lock_or_recover(&self.state);
                state.0 + state.1
            }
        }

        /// Two-phase test provider: `list()` returns `initial`'s listing on
        /// its FIRST call and `current`'s on every call after — the
        /// two-phase shape the Rescan scenario needs (`FakeVfs` is
        /// immutable post-build, so "the directory changed" is modeled as
        /// "a second, already-different `FakeVfs`", not a live mutation).
        /// `metadata()` always goes to `current` — representing "the true
        /// on-disk state as of right now", which is what a real watch's
        /// `Created`/`Modified` handler re-stats — so `current` should
        /// already include whatever a test's watch events claim just
        /// changed, even before any `Rescan`. `watch()` always goes to
        /// `initial`, since that's the `FakeVfs` a test's `watch_script`
        /// call is bound to.
        struct TwoPhaseProvider {
            list_calls: AtomicUsize,
            initial: FakeVfs,
            current: FakeVfs,
        }

        impl VfsProvider for TwoPhaseProvider {
            fn capabilities(&self) -> Capabilities {
                Capabilities {
                    metadata_no_follow: false,
                    read_bounded_no_follow: false,
                    ..self.initial.capabilities()
                }
            }

            fn list(
                &self,
                path: &VPath,
                opts: ListOptions,
            ) -> quickthorn_vfs::Result<ListingStream> {
                let call = self.list_calls.fetch_add(1, Ordering::SeqCst);
                if call == 0 {
                    self.initial.list(path, opts)
                } else {
                    self.current.list(path, opts)
                }
            }

            fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
                self.current.metadata(path)
            }

            fn watch(&self, path: &VPath) -> quickthorn_vfs::Result<WatchStream> {
                self.initial.watch(path)
            }
        }

        /// Build a [`TwoPhaseProvider`] plus the [`quickthorn_testkit::WatchScript`]
        /// bound to its `initial` `FakeVfs` at `watch_path`.
        fn two_phase(
            initial: FakeVfs,
            current: FakeVfs,
            watch_path: &VPath,
        ) -> (
            Arc<dyn VfsProvider + Send + Sync>,
            quickthorn_testkit::WatchScript,
        ) {
            let script = initial.watch_script(watch_path);
            let provider = Arc::new(TwoPhaseProvider {
                list_calls: AtomicUsize::new(0),
                initial,
                current,
            });
            (provider, script)
        }

        /// Poll-collect `ListingUpdated`s with `generation > since_generation`
        /// from `rx`, stopping once the channel has been quiet for a short
        /// grace period (or `timeout` elapses, or the channel disconnects).
        ///
        /// This is the documented counting method the task brief asks for:
        /// events at or below `since_generation` are enumeration-phase (or
        /// earlier-patch) noise that a test captures `since_generation`
        /// specifically to exclude, so what's left is exactly the
        /// event(s) produced by the watch batch under test.
        fn drain_events_after(
            rx: &Receiver<ListingUpdated>,
            since_generation: u64,
            timeout: Duration,
        ) -> Vec<ListingUpdated> {
            let deadline = Instant::now() + timeout;
            let mut collected = Vec::new();
            let mut quiet_since: Option<Instant> = None;
            loop {
                match rx.try_recv() {
                    Ok(ev) => {
                        if ev.generation > since_generation {
                            collected.push(ev);
                        }
                        quiet_since = None;
                    }
                    Err(mpsc::TryRecvError::Disconnected) => break,
                    Err(mpsc::TryRecvError::Empty) => {
                        if !collected.is_empty() {
                            let quiet_start = *quiet_since.get_or_insert_with(Instant::now);
                            if quiet_start.elapsed() >= Duration::from_millis(50) {
                                break;
                            }
                        }
                        if Instant::now() >= deadline {
                            break;
                        }
                        thread::sleep(Duration::from_millis(1));
                    }
                }
            }
            collected
        }

        /// Wait for an exact amount of watch work to be accepted under the
        /// current stepped-clock value, then cross the debounce boundary.
        /// The old fixed sleep could advance first on a delayed worker,
        /// leaving the newly received batch stamped at the advanced time
        /// with no later clock step to flush it.
        fn settle_then_advance_past_debounce(
            session: &ListingSession,
            clock: &LocalTestClock,
            received_at_least: usize,
        ) {
            wait_for_watch_events(session, received_at_least);
            clock.advance(DEBOUNCE * 2);
        }

        fn wait_for_watch_events(session: &ListingSession, received_at_least: usize) {
            assert!(
                wait_for(
                    || {
                        session
                            .shared
                            .test_watch_events_received
                            .load(Ordering::SeqCst)
                            >= received_at_least
                    },
                    POLL_TIMEOUT,
                ),
                "watch worker did not receive {received_at_least} scripted events"
            );
        }

        fn size_of(session: &ListingSession, name: &str) -> Option<u64> {
            session
                .query_window(0, u32::MAX)
                .rows
                .into_iter()
                .find(|r| r.name == name)
                .map(|r| r.size)
        }

        #[test]
        fn created_event_lands_at_correct_sorted_position_with_generation_and_event() {
            let path = VPath::parse("/docs").expect("path");
            let initial = FakeVfs::builder()
                .dir("/docs")
                .file("/docs/alpha.txt", 1)
                .file("/docs/zulu.txt", 1)
                .build();
            let current = FakeVfs::builder()
                .dir("/docs")
                .file("/docs/alpha.txt", 1)
                .file("/docs/zulu.txt", 1)
                .file("/docs/mango.txt", 5)
                .build();
            let (provider, script) = two_phase(initial, current, &path);
            let clock = LocalTestClock::new();

            let session =
                ListingSession::open_with_watch(provider, path.clone(), Arc::new(clock.clone()))
                    .expect("open_with_watch must succeed");
            let rx = session.events();

            assert!(
                wait_for(|| session.is_complete(), POLL_TIMEOUT),
                "initial enumeration never completed"
            );
            assert_eq!(names_in(&session), vec!["alpha.txt", "zulu.txt"]);

            let gen_before = session.generation();
            script.emit(WatchEvent {
                path: VPath::parse("/docs/mango.txt").expect("path"),
                kind: WatchEventKind::Created,
            });
            settle_then_advance_past_debounce(&session, &clock, 1);

            assert!(
                wait_for(|| session.len() == 3, POLL_TIMEOUT),
                "created entry never landed"
            );
            assert_eq!(
                names_in(&session),
                vec!["alpha.txt", "mango.txt", "zulu.txt"],
                "new entry must land at its correct sorted position"
            );
            assert!(session.generation() > gen_before);

            let events = drain_events_after(&rx, gen_before, POLL_TIMEOUT);
            assert_eq!(
                events.len(),
                1,
                "expected exactly one ListingUpdated for the applied watch batch, got {events:?}"
            );
            assert_eq!(events[0].generation, session.generation());
            assert_eq!(events[0].total, 3);
        }

        #[test]
        fn burst_of_events_with_no_clock_advance_between_coalesces_into_one_batch_and_one_event() {
            let path = VPath::parse("/docs").expect("path");
            let initial = FakeVfs::builder().dir("/docs").build();
            let current = FakeVfs::builder()
                .dir("/docs")
                .file("/docs/a.txt", 1)
                .file("/docs/b.txt", 1)
                .file("/docs/c.txt", 1)
                .build();
            let (provider, script) = two_phase(initial, current, &path);
            let clock = LocalTestClock::new();

            let session =
                ListingSession::open_with_watch(provider, path.clone(), Arc::new(clock.clone()))
                    .expect("open_with_watch must succeed");
            let rx = session.events();
            assert!(
                wait_for(|| session.is_complete(), POLL_TIMEOUT),
                "initial enumeration never completed"
            );
            assert_eq!(session.len(), 0);

            let gen_before = session.generation();
            for name in ["a.txt", "b.txt", "c.txt"] {
                script.emit(WatchEvent {
                    path: VPath::parse(&format!("/docs/{name}")).expect("path"),
                    kind: WatchEventKind::Created,
                });
            }
            settle_then_advance_past_debounce(&session, &clock, 3);

            assert!(
                wait_for(|| session.len() == 3, POLL_TIMEOUT),
                "burst never landed"
            );
            assert_eq!(names_in(&session), vec!["a.txt", "b.txt", "c.txt"]);

            let events = drain_events_after(&rx, gen_before, POLL_TIMEOUT);
            assert_eq!(
                events.len(),
                1,
                "a rapid burst with no clock advance in between must coalesce into ONE \
                 applied batch / ONE ListingUpdated, got {events:?}"
            );
            assert_eq!(events[0].total, 3);
        }

        #[test]
        fn deleted_event_removes_row_in_place() {
            let path = VPath::parse("/docs").expect("path");
            let initial = FakeVfs::builder()
                .dir("/docs")
                .file("/docs/keep.txt", 1)
                .file("/docs/gone.txt", 1)
                .build();
            let current = FakeVfs::builder()
                .dir("/docs")
                .file("/docs/keep.txt", 1)
                .build();
            let (provider, script) = two_phase(initial, current, &path);
            let clock = LocalTestClock::new();

            let session =
                ListingSession::open_with_watch(provider, path.clone(), Arc::new(clock.clone()))
                    .expect("open_with_watch must succeed");
            assert!(
                wait_for(|| session.is_complete(), POLL_TIMEOUT),
                "initial enumeration never completed"
            );
            assert_eq!(names_in(&session), vec!["gone.txt", "keep.txt"]);

            script.emit(WatchEvent {
                path: VPath::parse("/docs/gone.txt").expect("path"),
                kind: WatchEventKind::Deleted,
            });
            settle_then_advance_past_debounce(&session, &clock, 1);

            assert!(
                wait_for(|| session.len() == 1, POLL_TIMEOUT),
                "deleted entry never removed"
            );
            assert_eq!(names_in(&session), vec!["keep.txt"]);
        }

        #[test]
        fn modified_event_updates_size_in_window() {
            let path = VPath::parse("/docs").expect("path");
            let initial = FakeVfs::builder()
                .dir("/docs")
                .file("/docs/report.txt", 10)
                .build();
            let current = FakeVfs::builder()
                .dir("/docs")
                .file("/docs/report.txt", 99)
                .build();
            let (provider, script) = two_phase(initial, current, &path);
            let clock = LocalTestClock::new();

            let session =
                ListingSession::open_with_watch(provider, path.clone(), Arc::new(clock.clone()))
                    .expect("open_with_watch must succeed");
            assert!(
                wait_for(|| session.is_complete(), POLL_TIMEOUT),
                "initial enumeration never completed"
            );
            assert_eq!(size_of(&session, "report.txt"), Some(10));

            script.emit(WatchEvent {
                path: VPath::parse("/docs/report.txt").expect("path"),
                kind: WatchEventKind::Modified,
            });
            settle_then_advance_past_debounce(&session, &clock, 1);

            assert!(
                wait_for(|| size_of(&session, "report.txt") == Some(99), POLL_TIMEOUT),
                "modified entry's size never updated"
            );
            assert_eq!(
                session.len(),
                1,
                "modified entry must update in place, not duplicate"
            );
        }

        /// UX-04 (native check on Windows, 2026-11-21): the `Space` size walk
        /// itself makes the parent watcher report `Modified` for the folder
        /// it just walked. The re-stat shows nothing a listing shows has
        /// changed, so the computed total must survive it — it used to land
        /// and be reverted ~70 ms later, leaving the Size column at "—".
        #[test]
        fn metadata_only_modified_keeps_a_computed_directory_size() {
            let path = VPath::parse("/docs").expect("path");
            let fixture = || {
                FakeVfs::builder()
                    .dir("/docs")
                    .dir("/docs/photos")
                    .file("/docs/photos/a.jpg", 5)
                    .build()
            };
            let (provider, script) = two_phase(fixture(), fixture(), &path);
            let clock = LocalTestClock::new();
            let session =
                ListingSession::open_with_watch(provider, path.clone(), Arc::new(clock.clone()))
                    .expect("open_with_watch must succeed");
            assert!(
                wait_for(|| session.is_complete(), POLL_TIMEOUT),
                "initial enumeration never completed"
            );
            let photos = session.id_at(0).expect("photos at index 0");
            session.directory_size_handle().apply(photos, 4242);
            let computed = |session: &ListingSession| {
                session
                    .query_window(0, u32::MAX)
                    .rows
                    .into_iter()
                    .find(|r| r.name == "photos")
                    .map(|r| (r.size, r.dir_size_computed))
            };
            assert_eq!(computed(&session), Some((4242, true)));
            let generation = session.generation();

            script.emit(WatchEvent {
                path: VPath::parse("/docs/photos").expect("path"),
                kind: WatchEventKind::Modified,
            });
            settle_then_advance_past_debounce(&session, &clock, 1);
            assert!(
                wait_for(|| session.generation() > generation, POLL_TIMEOUT),
                "the watch batch never landed"
            );

            assert_eq!(
                computed(&session),
                Some((4242, true)),
                "a re-stat that changes nothing listed must keep the computed size"
            );
        }

        /// The write-side resolver's contract, pinned because its matching
        /// internals were rewritten for lock-hold reasons (one indexed pass
        /// over the view instead of a scan per name): results stay **aligned
        /// with the input**, a name that is not in the view yields `None` in
        /// its own slot rather than shifting its neighbours, a repeated
        /// input resolves to the same id, and the reported epoch is the
        /// session's own.
        #[test]
        fn resolve_basenames_answers_aligned_with_its_input() {
            let vfs = FakeVfs::builder()
                .dir("/")
                .file("/aaa.txt", 1)
                .file("/bbb.txt", 1)
                .build();
            let session = ListingSession::open(Arc::new(vfs), root()).expect("open must succeed");
            assert!(
                wait_for(|| session.len() == 2, POLL_TIMEOUT),
                "enumeration never landed both entries"
            );
            let aaa = session.id_at(0).expect("aaa.txt at index 0");
            let bbb = session.id_at(1).expect("bbb.txt at index 1");

            let names = [
                "bbb.txt".to_owned(),
                "nope.txt".to_owned(),
                "aaa.txt".to_owned(),
                "bbb.txt".to_owned(),
            ];
            let (ids, epoch) = session.resolve_basenames(&names);
            assert_eq!(
                ids,
                vec![Some(bbb), None, Some(aaa), Some(bbb)],
                "each slot must answer for its OWN name — a miss must not \
                 shift the names after it"
            );
            assert_eq!(
                epoch,
                session.enumeration_epoch(),
                "the epoch reported must be the one the ids belong to"
            );

            assert_eq!(
                session.resolve_basenames::<String>(&[]).0,
                Vec::<Option<EntryId>>::new(),
                "no names is not an error, it is an empty answer"
            );
        }

        #[cfg(unix)]
        #[test]
        fn native_name_resolver_distinguishes_identical_lossy_display_names() {
            use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

            let vfs = FakeVfs::builder().dir("/").build();
            let session = ListingSession::open(Arc::new(vfs), root()).expect("open");
            assert!(wait_for(|| session.is_complete(), POLL_TIMEOUT));
            let first = OsStr::from_bytes(b"file-\xfe");
            let second = OsStr::from_bytes(b"file-\xff");
            assert_eq!(first.to_string_lossy(), second.to_string_lossy());
            let (first_id, second_id) = {
                let mut table = lock_or_recover(&session.shared.table);
                let mut one = file_entry("one");
                one.name = VfsName::from(first);
                let mut two = file_entry("two");
                two.name = VfsName::from(second);
                (table.insert_sorted(one), table.insert_sorted(two))
            };
            assert_ne!(first_id, second_id);
            assert_eq!(session.resolve_native_name(first).0, Some(first_id));
            assert_eq!(session.resolve_native_name(second).0, Some(second_id));
        }

        #[test]
        fn phase4_deferred_names_refuse_recycled_slots_and_superseded_epochs() {
            let vfs = FakeVfs::builder()
                .dir("/")
                .file("/old.txt", 1)
                .file("/keep.txt", 1)
                .build();
            let session = ListingSession::open(Arc::new(vfs), root()).expect("open");
            assert!(wait_for(|| session.is_complete(), POLL_TIMEOUT));
            let (ids, epoch) = session.resolve_basenames(&["old.txt", "keep.txt"]);
            let capture = session.capture_names_within_epoch(epoch, &ids);
            let old = ids[0].expect("old id");
            {
                let mut table = lock_or_recover(&session.shared.table);
                table.remove_by_name_sorted(&VfsName::from("old.txt"));
                assert_eq!(table.insert_sorted(file_entry("old.txt")), old);
            }
            assert_eq!(capture.names(), vec![None, Some("keep.txt".into())]);
            let capture = session.capture_names_within_epoch(epoch, &ids);
            {
                let _table = lock_or_recover(&session.shared.table);
                session
                    .shared
                    .enumeration_epoch
                    .fetch_add(1, Ordering::SeqCst);
            }
            assert_eq!(capture.names(), vec![None, None]);
        }

        #[test]
        fn many_retired_slots_are_released_under_a_new_epoch_only_when_a_file_is_added() {
            let vfs = FakeVfs::builder().dir("/").file("/new.txt", 1).build();
            let vfs = Arc::new(vfs);
            let session = ListingSession::open(vfs.clone(), root()).expect("open");
            assert!(wait_for(|| session.is_complete(), POLL_TIMEOUT));
            let gone = crate::listing::RETIRED_SLOT_LIMIT + 1;
            let names = || (0..gone).map(|i| format!("gone-{i}"));
            {
                let mut table = lock_or_recover(&session.shared.table);
                table.remove_by_name(&VfsName::from("new.txt"));
                table.apply_patch_batch([], names().map(|name| file_entry(&name)));
                table.apply_patch_batch(names().map(|name| VfsName::from(name.as_str())), []);
            }
            let epoch = session.enumeration_epoch();
            let at = |name: &str| {
                let mut path = root();
                path.push(VfsName::from(name));
                path
            };
            let event = |name: &str, kind| WatchEvent {
                path: at(name),
                kind,
            };
            let apply =
                |event| apply_watch_batch(&session.shared, vfs.as_ref(), &root(), vec![event]);

            apply(event("gone-0", WatchEventKind::Deleted));
            apply(event("new.txt", WatchEventKind::Created));
            assert_eq!(session.enumeration_epoch(), epoch, "nothing new was added");

            vfs.write(&at("second.txt"), quickthorn_vfs::WriteOptions::default())
                .expect("write")
                .finish()
                .expect("publish");
            apply(event("second.txt", WatchEventKind::Created));
            assert_eq!(session.enumeration_epoch(), epoch + 1);
            let slots = lock_or_recover(&session.shared.table).slot_count();
            lock_or_recover(&session.shared.table).insert_sorted(file_entry("third.txt"));
            assert_eq!(
                lock_or_recover(&session.shared.table).slot_count(),
                slots,
                "released slots serve any name"
            );
        }

        #[test]
        fn phase4_whole_selection_refuses_replacement_and_changed_metadata() {
            let vfs = FakeVfs::builder()
                .dir("/")
                .file("/old.txt", 1)
                .file("/keep.txt", 1)
                .build();
            let session = ListingSession::open(Arc::new(vfs), root()).expect("open");
            assert!(wait_for(|| session.is_complete(), POLL_TIMEOUT));
            let (ids, epoch) = session.resolve_basenames(&["old.txt", "keep.txt"]);
            let ids = ids
                .into_iter()
                .map(|id| id.expect("id"))
                .collect::<Vec<_>>();
            let rows = session
                .ids_and_rows_within_epoch(epoch, &ids)
                .expect("rows");
            let proof = SelectionProof::from_rows(&rows);
            let mut selected = ids.iter().copied().collect::<HashSet<_>>();
            {
                let mut table = lock_or_recover(&session.shared.table);
                table.remove_by_name_sorted(&VfsName::from("old.txt"));
                assert_eq!(table.insert_sorted(file_entry("old.txt")), ids[0]);
            }
            let cleared = session
                .clear_selection_proof(epoch, &proof, &mut selected)
                .expect("same epoch");
            assert_eq!(cleared, HashSet::from([ids[1]]));
            assert_eq!(
                selected,
                HashSet::from([ids[0]]),
                "same-name recycled slot must retain its mark"
            );
            assert_eq!(
                session.restore_selection_proof(epoch, &proof, &cleared),
                Some(cleared.clone())
            );
            {
                let mut table = lock_or_recover(&session.shared.table);
                table.set_size(ids[1], 99);
            }
            assert_eq!(
                session.restore_selection_proof(epoch, &proof, &cleared),
                Some(HashSet::new()),
                "metadata remains part of the proof even with a surviving insert stamp"
            );
        }

        /// F60 / ADR-0011, read side: [`ListingSession::rows_within_epoch`]
        /// must refuse ids captured before a `Rescan` outright, rather than
        /// resolving them against the rebuilt table where they alias.
        ///
        /// The fixture discriminates by construction — the two enumerations
        /// share no names at all, so the id captured from `old.txt` cannot
        /// coincidentally still name `old.txt` afterwards. The negative
        /// control is the same call with the CURRENT epoch, which resolves
        /// the rebuilt table's own id normally: without it, a method that
        /// simply always returned `None` would pass.
        #[test]
        fn rows_within_epoch_refuses_ids_from_a_superseded_enumeration() {
            // Guards the epoch path a rescan no longer takes (2026-11-17 reconcile).
            crate::session::use_superseding_rescans_on_this_thread();
            let path = VPath::parse("/docs").expect("path");
            let initial = FakeVfs::builder()
                .dir("/docs")
                .file("/docs/old.txt", 1)
                .build();
            let current = FakeVfs::builder()
                .dir("/docs")
                .file("/docs/fresh_a.txt", 1)
                .file("/docs/fresh_b.txt", 1)
                .build();
            let (provider, script) = two_phase(initial, current, &path);
            let clock = LocalTestClock::new();

            let session =
                ListingSession::open_with_watch(provider, path.clone(), Arc::new(clock.clone()))
                    .expect("open_with_watch must succeed");
            assert!(
                wait_for(|| session.is_complete(), POLL_TIMEOUT),
                "initial enumeration never completed"
            );
            let epoch_before = session.enumeration_epoch();
            let id = session.id_at(0).expect("old.txt at index 0");
            assert_eq!(
                session
                    .rows_within_epoch(epoch_before, &[id])
                    .expect("the epoch is current before the rescan")
                    .into_iter()
                    .map(|row| row.name)
                    .collect::<Vec<_>>(),
                vec!["old.txt".to_owned()],
                "fixture assumption: the id resolves to old.txt before the rescan"
            );

            script.emit(WatchEvent {
                path: path.clone(),
                kind: WatchEventKind::Rescan,
            });
            settle_then_advance_past_debounce(&session, &clock, 1);
            assert!(
                wait_for(|| session.len() == 2, POLL_TIMEOUT),
                "rescan never landed the fresh directory contents"
            );

            // The id still resolves — that is exactly the hazard. It now
            // names one of the fresh entries, which nobody asked for.
            let aliased = session.entry(id).map(|row| row.name);
            assert!(
                matches!(aliased.as_deref(), Some(name) if name != "old.txt"),
                "fixture must discriminate: the superseded id must now name a \
                 DIFFERENT entry, got {aliased:?}"
            );

            assert_eq!(
                session.rows_within_epoch(epoch_before, &[id]),
                None,
                "an id from the superseded enumeration must resolve to nothing \
                 at all, not to `{aliased:?}`"
            );
            // Desktop file tools must not bless stale selection ids merely
            // because a caller obtained a window with the fresh generation.
            assert!(matches!(
                session.export_names(
                    epoch_before,
                    session.shared.source_id,
                    session.generation(),
                    &[id],
                    None
                ),
                Err(CoreError::NothingChosen)
            ));
            // Negative control: the same call under the CURRENT epoch still
            // resolves, so the refusal is the epoch check and not a method
            // that never answers.
            let fresh_id = session.id_at(0).expect("an entry at index 0");
            assert_eq!(
                session
                    .rows_within_epoch(session.enumeration_epoch(), &[fresh_id])
                    .expect("the current epoch must resolve")
                    .len(),
                1,
                "ids of the CURRENT enumeration must still resolve normally"
            );
        }

        #[test]
        fn rescan_event_triggers_re_enumeration_and_preserves_active_sort() {
            let path = VPath::parse("/docs").expect("path");
            let initial = FakeVfs::builder()
                .dir("/docs")
                .file("/docs/old.txt", 1)
                .build();
            let current = FakeVfs::builder()
                .dir("/docs")
                .file("/docs/fresh_a.txt", 1)
                .file("/docs/fresh_b.txt", 1)
                .build();
            let (provider, script) = two_phase(initial, current, &path);
            let clock = LocalTestClock::new();

            let session =
                ListingSession::open_with_watch(provider, path.clone(), Arc::new(clock.clone()))
                    .expect("open_with_watch must succeed");
            assert!(
                wait_for(|| session.is_complete(), POLL_TIMEOUT),
                "initial enumeration never completed"
            );
            assert_eq!(names_in(&session), vec!["old.txt"]);

            session.set_sort(SortKey::Name, SortDirection::Desc);

            script.emit(WatchEvent {
                path: path.clone(),
                kind: WatchEventKind::Rescan,
            });
            settle_then_advance_past_debounce(&session, &clock, 1);

            assert!(
                wait_for(|| session.len() == 2, POLL_TIMEOUT),
                "rescan never landed the fresh directory contents"
            );
            assert_eq!(names_in(&session), vec!["fresh_b.txt", "fresh_a.txt"]);
            assert_eq!(
                session.sort(),
                (SortKey::Name, SortDirection::Desc),
                "rescan must preserve the session's active sort"
            );
        }

        /// UX audit 2026-11-17 (T1): a `Created`/`Modified` name that is gone
        /// again by its re-stat used to escalate to a full re-enumeration,
        /// which during a Quickthorn copy (staging files) happened about once a
        /// second and wiped the pane's selection. It is a removal now.
        /// `only_on_rescan.txt` exists only in the second listing, so it
        /// appearing would prove a re-enumeration ran.
        #[test]
        fn a_name_gone_before_its_restat_is_removed_without_a_rescan() {
            let path = VPath::parse("/docs").expect("path");
            let initial = FakeVfs::builder()
                .dir("/docs")
                .file("/docs/flash.txt", 1)
                .file("/docs/keep.txt", 1)
                .build();
            let current = FakeVfs::builder()
                .dir("/docs")
                .file("/docs/keep.txt", 1)
                .file("/docs/new.txt", 2)
                .file("/docs/only_on_rescan.txt", 3)
                .build();
            let (provider, script) = two_phase(initial, current, &path);
            let clock = LocalTestClock::new();
            let session =
                ListingSession::open_with_watch(provider, path.clone(), Arc::new(clock.clone()))
                    .expect("open_with_watch must succeed");
            assert!(wait_for(|| session.is_complete(), POLL_TIMEOUT));
            assert_eq!(names_in(&session), vec!["flash.txt", "keep.txt"]);

            script.emit(WatchEvent {
                path: VPath::parse("/docs/flash.txt").expect("path"),
                kind: WatchEventKind::Modified,
            });
            script.emit(WatchEvent {
                path: VPath::parse("/docs/new.txt").expect("path"),
                kind: WatchEventKind::Created,
            });
            settle_then_advance_past_debounce(&session, &clock, 2);

            assert!(
                wait_for(
                    || names_in(&session) == vec!["keep.txt", "new.txt"],
                    POLL_TIMEOUT
                ),
                "expected flash.txt removed and new.txt added, got {:?}",
                names_in(&session)
            );
            assert_eq!(session.enumeration_epoch(), 0);
        }

        /// UX audit 2026-11-17 (T1/T2): a rescan used to build a new table,
        /// giving every entry a new id, so tabs dropped every mark. It now
        /// reconciles by name: survivors keep their ids and get fresh
        /// metadata, gone names leave, new names arrive in sorted place.
        #[test]
        fn a_rescan_reconciles_in_place_and_keeps_surviving_ids() {
            let path = VPath::parse("/docs").expect("path");
            let initial = FakeVfs::builder()
                .dir("/docs")
                .file("/docs/a.txt", 1)
                .file("/docs/b.txt", 1)
                .file("/docs/gone.txt", 1)
                .build();
            let current = FakeVfs::builder()
                .dir("/docs")
                .file("/docs/a.txt", 1)
                .file("/docs/b.txt", 1)
                .file("/docs/z_added.txt", 1)
                .build();
            let (provider, script) = two_phase(initial, current, &path);
            let clock = LocalTestClock::new();
            let session =
                ListingSession::open_with_watch(provider, path.clone(), Arc::new(clock.clone()))
                    .expect("open_with_watch must succeed");
            assert!(wait_for(|| session.is_complete(), POLL_TIMEOUT));
            let (before, _) = session.resolve_basenames(&["a.txt", "b.txt"]);

            script.emit(WatchEvent {
                path: path.clone(),
                kind: WatchEventKind::Rescan,
            });
            settle_then_advance_past_debounce(&session, &clock, 1);

            assert!(
                wait_for(
                    || names_in(&session) == vec!["a.txt", "b.txt", "z_added.txt"],
                    POLL_TIMEOUT
                ),
                "rescan never landed, got {:?}",
                names_in(&session)
            );
            let (after, epoch) = session.resolve_basenames(&["a.txt", "b.txt"]);
            assert_eq!(after, before, "surviving entries keep their ids");
            assert_eq!(
                epoch, 0,
                "a rescan no longer starts a new enumeration epoch"
            );
        }

        /// Independent-review fix-round finding (Critical): [`rescan`]
        /// replaces the WHOLE table with a freshly enumerated one, so it must
        /// carry every piece of view state across — not just sort and filter.
        /// A fresh [`ListingTable`] starts at `show_hidden: false`, so before
        /// this test a `Rescan` (the watch backend's overflow /
        /// dropped-event recovery, a normal production event) silently
        /// reverted a user-enabled hidden-entry toggle, and
        /// `bump_and_emit` told every consumer to re-query immediately — so
        /// the reversion was instantly visible with no user action.
        ///
        /// All three pieces of view state are asserted together, on a
        /// fixture that makes each one discriminating rather than
        /// incidental:
        ///
        /// - a HIDDEN entry that ALSO matches the filter pattern, so
        ///   dropping `show_hidden` changes the *filtered* result and not
        ///   merely the unfiltered one;
        /// - a VISIBLE entry that does NOT match the pattern, so dropping
        ///   the filter changes the result too;
        /// - two matching names that differ, so dropping the sort changes
        ///   their order.
        ///
        /// The expected view is derived from the fixture list in code (the
        /// matching names, ordered by the active sort), never written down.
        #[test]
        fn rescan_preserves_show_hidden_alongside_sort_and_filter() {
            const PATTERN: &str = "fresh";
            // (path, is_hidden) — the single source of truth this test
            // derives every expectation from.
            let fresh_entries: &[(&str, bool)] = &[
                ("/docs/fresh_alpha.txt", false),
                ("/docs/.fresh_secret.txt", true),
                ("/docs/other.txt", false),
            ];
            let leaf = |p: &str| p.rsplit('/').next().expect("leaf").to_owned();

            let path = VPath::parse("/docs").expect("path");
            let initial = FakeVfs::builder()
                .dir("/docs")
                .file("/docs/old.txt", 1)
                .build();
            let current = {
                let mut builder = FakeVfs::builder().dir("/docs");
                for (p, hidden) in fresh_entries {
                    builder = if *hidden {
                        builder.hidden_file(p, 1)
                    } else {
                        builder.file(p, 1)
                    };
                }
                builder.build()
            };
            let (provider, script) = two_phase(initial, current, &path);
            let clock = LocalTestClock::new();

            let session =
                ListingSession::open_with_watch(provider, path.clone(), Arc::new(clock.clone()))
                    .expect("open_with_watch must succeed");
            assert!(
                wait_for(|| session.is_complete(), POLL_TIMEOUT),
                "initial enumeration never completed"
            );

            session.set_show_hidden(true);
            session.set_sort(SortKey::Name, SortDirection::Desc);
            session.set_filter(PATTERN);

            script.emit(WatchEvent {
                path: path.clone(),
                kind: WatchEventKind::Rescan,
            });
            settle_then_advance_past_debounce(&session, &clock, 1);

            // Every fixture entry whose name matches the filter, hidden or
            // not, in the active sort's order (Name/Desc — dirs first is
            // moot here, all three are files).
            let mut expected: Vec<String> = fresh_entries
                .iter()
                .map(|(p, _)| leaf(p))
                .filter(|name| name.to_lowercase().contains(PATTERN))
                .collect();
            expected.sort_by_key(|name| std::cmp::Reverse(name.to_lowercase()));
            assert_eq!(
                expected.len(),
                2,
                "fixture must offer two matching names (one hidden, one not) \
                 or this test cannot discriminate"
            );

            assert!(
                wait_for(|| names_in(&session) == expected, POLL_TIMEOUT),
                "rescan never landed the fresh contents under the preserved \
                 view state: wanted {expected:?}, got {:?} (show_hidden={}, \
                 sort={:?}, filter={:?})",
                names_in(&session),
                session.show_hidden(),
                session.sort(),
                session.filter()
            );
            assert!(
                session.show_hidden(),
                "rescan must preserve the session's hidden-entry visibility"
            );
            assert_eq!(
                session.sort(),
                (SortKey::Name, SortDirection::Desc),
                "rescan must preserve the session's active sort"
            );
            assert_eq!(
                session.filter().as_deref(),
                Some(PATTERN),
                "rescan must preserve the session's active filter"
            );
        }

        /// Independent-review fix-round finding (blocker): reproduces the
        /// reviewer's exact probe for `DirectorySizeHandle::apply`'s
        /// id-aliasing hazard across a `Rescan`. Before the epoch guard,
        /// `apply` relied only on [`ListingTable::set_size`]'s slot-occupancy
        /// check, which cannot tell a truly-live id from one whose numeric
        /// slot was reused by an UNRELATED entry after `*table = fresh`
        /// replaced the whole table (see that method's doc comment). Here:
        /// `aaa_dir`'s id (0 — directories sort first) is captured, then a
        /// `Rescan` removes `aaa_dir` entirely, leaving `keep.txt` as the
        /// ONLY entry — which then gets the SAME numeric id (0) in the fresh
        /// table. Applying the stale `aaa_dir` id must not silently land its
        /// size on `keep.txt`.
        #[test]
        fn apply_after_a_rescan_does_not_alias_an_unrelated_entry() {
            // Guards the epoch path a rescan no longer takes (2026-11-17 reconcile).
            crate::session::use_superseding_rescans_on_this_thread();
            let path = VPath::parse("/docs").expect("path");
            let initial = FakeVfs::builder()
                .dir("/docs")
                .dir("/docs/aaa_dir")
                .file("/docs/keep.txt", 42)
                .build();
            let current = FakeVfs::builder()
                .dir("/docs")
                .file("/docs/keep.txt", 42)
                .build();
            let (provider, script) = two_phase(initial, current, &path);
            let clock = LocalTestClock::new();

            let session =
                ListingSession::open_with_watch(provider, path.clone(), Arc::new(clock.clone()))
                    .expect("open_with_watch must succeed");
            assert!(
                wait_for(|| session.is_complete(), POLL_TIMEOUT),
                "initial enumeration never completed"
            );
            assert_eq!(names_in(&session), vec!["aaa_dir", "keep.txt"]);

            let stale_id = session
                .id_at(0)
                .expect("aaa_dir at index 0 (dirs sort first)");
            assert_eq!(
                session.entry(stale_id).map(|r| r.name),
                Some("aaa_dir".to_owned()),
                "test fixture assumption: index 0 is aaa_dir before the rescan"
            );
            // Minted BEFORE the rescan — this is what a real
            // `select.toggle_size` background job would have captured the
            // moment it started walking `aaa_dir`.
            let handle = session.directory_size_handle();

            script.emit(WatchEvent {
                path: path.clone(),
                kind: WatchEventKind::Rescan,
            });
            settle_then_advance_past_debounce(&session, &clock, 1);
            assert!(
                wait_for(|| session.enumeration_epoch() > 0, POLL_TIMEOUT),
                "the rescan never landed"
            );
            assert_eq!(names_in(&session), vec!["keep.txt"]);

            let fresh_keep_id = session
                .id_at(0)
                .expect("keep.txt is now the only entry, at index 0");
            assert_eq!(
                fresh_keep_id, stale_id,
                "test fixture assumption: the fresh table reused the SAME \
                 numeric id — this is exactly what makes the aliasing hazard \
                 possible in the first place"
            );
            let generation_before_apply = session.generation();

            // The probe: apply the STALE id (captured before the rescan,
            // naming the now-gone `aaa_dir`) — without the epoch guard, this
            // corrupts `keep.txt`, which now occupies that same numeric slot.
            handle.apply(stale_id, 999_999);

            assert_eq!(
                session.entry(fresh_keep_id).map(|r| r.size),
                Some(42),
                "a stale id from a superseded enumeration must never overwrite \
                 whatever unrelated entry now occupies its numeric slot"
            );
            assert_eq!(
                session.generation(),
                generation_before_apply,
                "a discarded (epoch-mismatched) apply must not even bump generation"
            );
        }

        /// Task 1.2 (space-usage): `DirectorySizeHandle::apply_many` applies
        /// 500 directory sizes under one lock with exactly one view rebuild,
        /// skips unknown names and non-directories, and performs zero rebuilds
        /// when nothing matches.
        #[test]
        fn apply_many_lands_500_sizes_in_one_rebuild_and_skips_unknown_names() {
            let path = VPath::parse("/bulk").expect("path");
            let mut builder = FakeVfs::builder().dir("/bulk").file("/bulk/note.txt", 123);
            for i in 0..500 {
                builder = builder.dir(&format!("/bulk/dir_{i:03}"));
            }
            let provider = Arc::new(builder.build());
            let session = ListingSession::open(provider, path).expect("open must succeed");
            assert!(
                wait_for(|| session.is_complete(), POLL_TIMEOUT),
                "initial enumeration never completed"
            );

            let handle = session.directory_size_handle();
            let rebuilds_before = session.table_rebuild_count();
            let gen_before = session.generation();

            let mut updates: Vec<(VfsName, u64)> = (0..500)
                .map(|i| (VfsName::from(format!("dir_{i:03}")), (i as u64 + 1) * 1000))
                .collect();
            updates.push((VfsName::from("ghost_dir"), 9_999));
            updates.push((VfsName::from("note.txt"), 7_777));

            handle.apply_many(&updates);

            assert_eq!(
                session.table_rebuild_count(),
                rebuilds_before,
                "apply_many under SortKey::Name must skip full view rebuilds"
            );
            assert_eq!(
                session.generation(),
                gen_before + 1,
                "apply_many must bump generation exactly once for the batch"
            );

            // Under SortKey::Size, a 500-directory batch must still rebuild
            // the view at most once (never per entry).
            session.set_sort(SortKey::Size, SortDirection::Desc);
            let rebuilds_size_before = session.table_rebuild_count();
            handle.apply_many(&updates);
            assert_eq!(
                session.table_rebuild_count(),
                rebuilds_size_before + 1,
                "apply_many under SortKey::Size must rebuild the view exactly once for all 500 directories"
            );
            session.set_sort(SortKey::Name, SortDirection::Asc);

            let win = session.query_window(0, 600);
            assert_eq!(win.total, 501);
            for i in 0..500 {
                let expected_name = format!("dir_{i:03}");
                let expected_size = (i as u64 + 1) * 1000;
                let row = win
                    .rows
                    .iter()
                    .find(|r| r.name == expected_name)
                    .expect("dir row must be present");
                assert_eq!(row.size, expected_size, "size mismatch for {expected_name}");
                assert!(
                    row.dir_size_computed,
                    "{expected_name} must report dir_size_computed = true"
                );
            }
            let note = win
                .rows
                .iter()
                .find(|r| r.name == "note.txt")
                .expect("file row must be present");
            assert_eq!(note.size, 123, "apply_many must not overwrite file sizes");
            assert!(!note.dir_size_computed);

            // Unknown-only batch is a complete no-op: no rebuild, no generation bump.
            let rebuilds_after = session.table_rebuild_count();
            let gen_after = session.generation();
            handle.apply_many(&[(VfsName::from("still_missing"), 42)]);
            assert_eq!(session.table_rebuild_count(), rebuilds_after);
            assert_eq!(session.generation(), gen_after);
        }

        /// Task 1.2 (space-usage): a `Rescan` between minting the handle and
        /// calling `apply_many` discards the batch without mutating the fresh
        /// table or bumping generation.
        #[test]
        fn apply_many_after_rescan_discards_the_batch() {
            crate::session::use_superseding_rescans_on_this_thread();
            let path = VPath::parse("/docs").expect("path");
            let initial = FakeVfs::builder().dir("/docs").dir("/docs/aaa_dir").build();
            let current = FakeVfs::builder().dir("/docs").dir("/docs/aaa_dir").build();
            let (provider, script) = two_phase(initial, current, &path);
            let clock = LocalTestClock::new();

            let session =
                ListingSession::open_with_watch(provider, path.clone(), Arc::new(clock.clone()))
                    .expect("open_with_watch must succeed");
            assert!(
                wait_for(|| session.is_complete(), POLL_TIMEOUT),
                "initial enumeration never completed"
            );

            let handle = session.directory_size_handle();
            script.emit(WatchEvent {
                path: path.clone(),
                kind: WatchEventKind::Rescan,
            });
            settle_then_advance_past_debounce(&session, &clock, 1);
            assert!(
                wait_for(|| session.enumeration_epoch() > 0, POLL_TIMEOUT),
                "the rescan never landed"
            );

            let gen_before = session.generation();
            let rebuilds_before = session.table_rebuild_count();
            handle.apply_many(&[(VfsName::from("aaa_dir"), 999_999)]);

            assert_eq!(session.generation(), gen_before);
            assert_eq!(session.table_rebuild_count(), rebuilds_before);
            let row = session
                .query_window(0, 10)
                .rows
                .into_iter()
                .find(|r| r.name == "aaa_dir")
                .expect("aaa_dir row");
            assert!(!row.dir_size_computed);
            assert_eq!(row.size, 0);
        }

        /// Task 1.3 (space-usage): `known_dir_size` seeds directory rows on
        /// initial enumeration, watch re-insert (recycled slot / targeted
        /// insert), and Rescan rebuild, and is consulted only for directories.
        #[test]
        fn known_dir_size_seeds_enumeration_rescan_and_watch_reinsert_only_for_dirs() {
            let path = VPath::parse("/seeded").expect("path");
            let initial = FakeVfs::builder()
                .dir("/seeded")
                .dir("/seeded/sub_a")
                .dir("/seeded/sub_b")
                .file("/seeded/file.txt", 77)
                .build();
            let mut updated_builder = FakeVfs::builder()
                .dir("/seeded")
                .dir("/seeded/sub_a")
                .dir("/seeded/sub_b")
                .file("/seeded/file.txt", 77);
            updated_builder = updated_builder.dir("/seeded/sub_c");
            let current = updated_builder.build();
            let (provider, script) = two_phase(initial, current, &path);
            let clock = LocalTestClock::new();

            let seen_names: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
            let size_for_a: Arc<AtomicU64> = Arc::new(AtomicU64::new(42_000));
            let seen_clone = Arc::clone(&seen_names);
            let size_clone = Arc::clone(&size_for_a);
            let lookup: crate::listing::KnownDirSizeLookup = Arc::new(move |name: &VfsName| {
                let s = name.display();
                seen_clone.lock().expect("seen lock").push(s.clone());
                match s.as_str() {
                    "sub_a" => Some((
                        size_clone.load(Ordering::SeqCst),
                        crate::listing::DirSizePrecision::Exact,
                    )),
                    "sub_c" => Some((12_345, crate::listing::DirSizePrecision::Exact)),
                    _ => None,
                }
            });

            let session = ListingSession::open_with_watch_deadlines_and_known_dir_size(
                provider,
                path.clone(),
                Arc::new(clock.clone()),
                ListingDeadlinePolicy::default(),
                Some(lookup),
            )
            .expect("open must succeed");
            assert!(
                wait_for(|| session.is_complete(), POLL_TIMEOUT),
                "initial enumeration never completed"
            );

            let win = session.query_window(0, 10);
            let row_a = win.rows.iter().find(|r| r.name == "sub_a").expect("sub_a");
            let row_b = win.rows.iter().find(|r| r.name == "sub_b").expect("sub_b");
            assert_eq!((row_a.size, row_a.dir_size_computed), (42_000, true));
            assert!(!row_b.dir_size_computed);
            assert!(
                seen_names
                    .lock()
                    .expect("seen lock")
                    .iter()
                    .all(|n| n != "file.txt"),
                "known_dir_size must never be called for files"
            );

            // Watch re-insert: Delete sub_a then Create sub_a (exercises recycled
            // slot + insert_sorted) and Create sub_c.
            let gen_before = session.generation();
            size_for_a.store(84_000, Ordering::SeqCst);
            script.emit(WatchEvent {
                path: VPath::parse("/seeded/sub_a").expect("path"),
                kind: WatchEventKind::Deleted,
            });
            settle_then_advance_past_debounce(&session, &clock, 1);
            assert!(wait_for(|| session.generation() > gen_before, POLL_TIMEOUT));

            let gen_after_del = session.generation();
            script.emit(WatchEvent {
                path: VPath::parse("/seeded/sub_a").expect("path"),
                kind: WatchEventKind::Created,
            });
            script.emit(WatchEvent {
                path: VPath::parse("/seeded/sub_c").expect("path"),
                kind: WatchEventKind::Created,
            });
            settle_then_advance_past_debounce(&session, &clock, 3);
            assert!(wait_for(
                || session.generation() > gen_after_del,
                POLL_TIMEOUT
            ));
            let win = session.query_window(0, 10);
            let row_a = win.rows.iter().find(|r| r.name == "sub_a").expect("sub_a");
            let row_c = win.rows.iter().find(|r| r.name == "sub_c").expect("sub_c");
            assert_eq!((row_a.size, row_a.dir_size_computed), (84_000, true));
            assert_eq!((row_c.size, row_c.dir_size_computed), (12_345, true));

            // Rescan rebuild (reconcile path): update known size and emit Rescan.
            let gen_before_rescan = session.generation();
            size_for_a.store(99_000, Ordering::SeqCst);
            script.emit(WatchEvent {
                path: path.clone(),
                kind: WatchEventKind::Rescan,
            });
            settle_then_advance_past_debounce(&session, &clock, 4);
            assert!(wait_for(
                || session.generation() > gen_before_rescan,
                POLL_TIMEOUT
            ));
            let win = session.query_window(0, 10);
            let row_a = win.rows.iter().find(|r| r.name == "sub_a").expect("sub_a");
            assert_eq!((row_a.size, row_a.dir_size_computed), (99_000, true));

            // The computed size remains intact when Modified arrives with
            // unchanged metadata even after lookup is cleared.
            session.set_known_dir_size(None);
            let gen_before_echo = session.generation();
            script.emit(WatchEvent {
                path: VPath::parse("/seeded/sub_a").expect("path"),
                kind: WatchEventKind::Modified,
            });
            settle_then_advance_past_debounce(&session, &clock, 5);
            assert!(wait_for(
                || session.generation() > gen_before_echo,
                POLL_TIMEOUT
            ));
            let win = session.query_window(0, 10);
            let row_a = win.rows.iter().find(|r| r.name == "sub_a").expect("sub_a");
            assert_eq!((row_a.size, row_a.dir_size_computed), (99_000, true));
        }

        /// Task 1.3 (space-usage): superseding Rescan rebuild also consults
        /// `known_dir_size` for directories.
        #[test]
        fn known_dir_size_seeds_superseding_rescan_rebuild() {
            crate::session::use_superseding_rescans_on_this_thread();
            let path = VPath::parse("/seeded").expect("path");
            let initial = FakeVfs::builder()
                .dir("/seeded")
                .dir("/seeded/sub_a")
                .build();
            let current = FakeVfs::builder()
                .dir("/seeded")
                .dir("/seeded/sub_a")
                .build();
            let (provider, script) = two_phase(initial, current, &path);
            let clock = LocalTestClock::new();

            let lookup: crate::listing::KnownDirSizeLookup = Arc::new(|name: &VfsName| {
                (name.display() == "sub_a")
                    .then_some((55_555, crate::listing::DirSizePrecision::Exact))
            });
            let session = ListingSession::open_with_watch_deadlines_and_known_dir_size(
                provider,
                path.clone(),
                Arc::new(clock.clone()),
                ListingDeadlinePolicy::default(),
                Some(lookup),
            )
            .expect("open must succeed");
            assert!(wait_for(|| session.is_complete(), POLL_TIMEOUT));

            script.emit(WatchEvent {
                path: path.clone(),
                kind: WatchEventKind::Rescan,
            });
            settle_then_advance_past_debounce(&session, &clock, 1);
            assert!(wait_for(|| session.enumeration_epoch() > 0, POLL_TIMEOUT));

            let row_a = session
                .query_window(0, 10)
                .rows
                .into_iter()
                .find(|r| r.name == "sub_a")
                .expect("sub_a");
            assert_eq!((row_a.size, row_a.dir_size_computed), (55_555, true));
        }

        /// Task 1.3 (space-usage): when `known_dir_size` is unset, enumeration,
        /// watch patching and Rescan perform zero lookups.
        #[test]
        fn known_dir_size_unset_records_zero_lookups() {
            let path = VPath::parse("/idle").expect("path");
            let initial = FakeVfs::builder()
                .dir("/idle")
                .dir("/idle/d1")
                .file("/idle/f1.txt", 10)
                .build();
            let current = FakeVfs::builder()
                .dir("/idle")
                .dir("/idle/d1")
                .dir("/idle/d2")
                .file("/idle/f1.txt", 10)
                .build();
            let (provider, script) = two_phase(initial, current, &path);
            let clock = LocalTestClock::new();

            let session =
                ListingSession::open_with_watch(provider, path.clone(), Arc::new(clock.clone()))
                    .expect("open must succeed");
            assert!(wait_for(|| session.is_complete(), POLL_TIMEOUT));

            let gen1 = session.generation();
            script.emit(WatchEvent {
                path: VPath::parse("/idle/d2").expect("path"),
                kind: WatchEventKind::Created,
            });
            settle_then_advance_past_debounce(&session, &clock, 1);
            assert!(wait_for(|| session.generation() > gen1, POLL_TIMEOUT));

            let gen2 = session.generation();
            script.emit(WatchEvent {
                path: path.clone(),
                kind: WatchEventKind::Rescan,
            });
            settle_then_advance_past_debounce(&session, &clock, 2);
            assert!(wait_for(|| session.generation() > gen2, POLL_TIMEOUT));

            assert_eq!(
                session.known_dir_size_lookup_count(),
                0,
                "idle session without known_dir_size must perform zero lookups"
            );
        }

        /// Regression for Group 1 review (Task 1.3): when `known_dir_size` is
        /// installed and returns `None` for a surviving directory across a
        /// `Rescan` (for instance after the pre-patch watch observer marks the
        /// branch stale), `reconcile` must clear `dir_size_computed` and
        /// restore the provider's raw size rather than keeping the stale total,
        /// while a metadata-only `Modified` still keeps a computed total.
        #[test]
        fn known_dir_size_miss_on_rescan_clears_surviving_computed_dir() {
            let path = VPath::parse("/stale_rescan").expect("path");
            let initial = FakeVfs::builder()
                .dir("/stale_rescan")
                .dir("/stale_rescan/sub_a")
                .build();
            let current = FakeVfs::builder()
                .dir("/stale_rescan")
                .dir("/stale_rescan/sub_a")
                .build();
            let (provider, script) = two_phase(initial, current, &path);
            let clock = LocalTestClock::new();

            let stale = Arc::new(AtomicBool::new(false));
            let stale_for_lookup = Arc::clone(&stale);
            let lookup: crate::listing::KnownDirSizeLookup = Arc::new(move |name: &VfsName| {
                if name.display() == "sub_a" && !stale_for_lookup.load(Ordering::SeqCst) {
                    Some((77_777, crate::listing::DirSizePrecision::Exact))
                } else {
                    None
                }
            });

            let session = ListingSession::open_with_watch_deadlines_and_known_dir_size(
                provider,
                path.clone(),
                Arc::new(clock.clone()),
                ListingDeadlinePolicy::default(),
                Some(lookup),
            )
            .expect("open must succeed");
            assert!(wait_for(|| session.is_complete(), POLL_TIMEOUT));

            let row_a = session
                .query_window(0, 10)
                .rows
                .into_iter()
                .find(|r| r.name == "sub_a")
                .expect("sub_a");
            assert_eq!((row_a.size, row_a.dir_size_computed), (77_777, true));

            // Metadata-only Modified echo (not a Rescan) still keeps the total.
            let gen_before_mod = session.generation();
            script.emit(WatchEvent {
                path: VPath::parse("/stale_rescan/sub_a").expect("path"),
                kind: WatchEventKind::Modified,
            });
            settle_then_advance_past_debounce(&session, &clock, 1);
            assert!(wait_for(
                || session.generation() > gen_before_mod,
                POLL_TIMEOUT
            ));
            let row_a = session
                .query_window(0, 10)
                .rows
                .into_iter()
                .find(|r| r.name == "sub_a")
                .expect("sub_a");
            assert_eq!((row_a.size, row_a.dir_size_computed), (77_777, true));

            // Now the pre-patch observer marks the branch stale on Rescan so
            // `known_dir_size` returns `None` during reconcile.
            let stale_for_obs = Arc::clone(&stale);
            session.on_watch_batch(Arc::new(move |events: &[WatchEvent]| {
                if events.iter().any(|e| e.kind == WatchEventKind::Rescan) {
                    stale_for_obs.store(true, Ordering::SeqCst);
                }
            }));
            let gen_before_rescan = session.generation();
            script.emit(WatchEvent {
                path: path.clone(),
                kind: WatchEventKind::Rescan,
            });
            settle_then_advance_past_debounce(&session, &clock, 2);
            assert!(wait_for(
                || session.generation() > gen_before_rescan,
                POLL_TIMEOUT
            ));

            let row_a = session
                .query_window(0, 10)
                .rows
                .into_iter()
                .find(|r| r.name == "sub_a")
                .expect("sub_a");
            assert_eq!(
                (row_a.size, row_a.dir_size_computed),
                (0, false),
                "a surviving dir whose installed known_dir_size returns None on Rescan must clear dir_size_computed and restore raw size"
            );
        }

        /// Task 1.4 (space-usage): the generalised watch-batch observer sees
        /// arbitrary non-project events and executes strictly BEFORE the patch
        /// is applied, so `known_dir_size` during the patch already observes
        /// mutations made by the observer.
        #[test]
        fn watch_batch_observer_runs_before_patch_and_sees_non_project_events() {
            let path = VPath::parse("/watched").expect("path");
            let initial = FakeVfs::builder()
                .dir("/watched")
                .dir("/watched/existing")
                .build();
            let current = FakeVfs::builder()
                .dir("/watched")
                .dir("/watched/existing")
                .dir("/watched/new_sub")
                .build();
            let (provider, script) = two_phase(initial, current, &path);
            let clock = LocalTestClock::new();

            let order: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
            let marked_stale = Arc::new(AtomicBool::new(false));

            let order_for_lookup = Arc::clone(&order);
            let stale_for_lookup = Arc::clone(&marked_stale);
            let lookup: crate::listing::KnownDirSizeLookup = Arc::new(move |name: &VfsName| {
                if name.display() == "new_sub" {
                    order_for_lookup.lock().expect("order lock").push("lookup");
                    if stale_for_lookup.load(Ordering::SeqCst) {
                        None
                    } else {
                        Some((12_345, crate::listing::DirSizePrecision::Exact))
                    }
                } else {
                    None
                }
            });

            let session = ListingSession::open_with_watch_deadlines_and_known_dir_size(
                provider,
                path.clone(),
                Arc::new(clock.clone()),
                ListingDeadlinePolicy::default(),
                Some(lookup),
            )
            .expect("open must succeed");
            assert!(wait_for(|| session.is_complete(), POLL_TIMEOUT));

            let observed: Arc<Mutex<Vec<(String, WatchEventKind)>>> =
                Arc::new(Mutex::new(Vec::new()));
            let observed_clone = Arc::clone(&observed);
            let order_for_obs = Arc::clone(&order);
            let stale_for_obs = Arc::clone(&marked_stale);
            session.on_watch_batch(Arc::new(move |events: &[WatchEvent]| {
                order_for_obs.lock().expect("order lock").push("observer");
                stale_for_obs.store(true, Ordering::SeqCst);
                let mut guard = observed_clone.lock().expect("observed lock");
                for ev in events {
                    guard.push((ev.path.to_string(), ev.kind));
                }
            }));

            let gen_before = session.generation();
            script.emit(WatchEvent {
                path: VPath::parse("/watched/new_sub").expect("path"),
                kind: WatchEventKind::Created,
            });
            settle_then_advance_past_debounce(&session, &clock, 1);
            assert!(wait_for(|| session.generation() > gen_before, POLL_TIMEOUT));

            assert_eq!(
                *observed.lock().expect("observed lock"),
                vec![("/watched/new_sub".to_owned(), WatchEventKind::Created)],
                "general observer must receive arbitrary non-project watch events"
            );
            assert_eq!(
                *order.lock().expect("order lock"),
                vec!["observer", "lookup"],
                "observer must execute strictly before patch applies known_dir_size"
            );
            let row = session
                .query_window(0, 10)
                .rows
                .into_iter()
                .find(|r| r.name == "new_sub")
                .expect("new_sub row");
            assert!(
                !row.dir_size_computed,
                "stale flag set in pre-patch observer must suppress seeding during patch"
            );
        }

        #[test]
        fn filter_active_during_patch_reflects_only_matching_created_entries() {
            let path = VPath::parse("/docs").expect("path");
            let initial = FakeVfs::builder()
                .dir("/docs")
                .file("/docs/existing.txt", 1)
                .build();
            let current = FakeVfs::builder()
                .dir("/docs")
                .file("/docs/existing.txt", 1)
                .file("/docs/matching.txt", 1)
                .file("/docs/skip.txt", 1)
                .build();
            let (provider, script) = two_phase(initial, current, &path);
            let clock = LocalTestClock::new();

            let session =
                ListingSession::open_with_watch(provider, path.clone(), Arc::new(clock.clone()))
                    .expect("open_with_watch must succeed");
            assert!(
                wait_for(|| session.is_complete(), POLL_TIMEOUT),
                "initial enumeration never completed"
            );
            session.set_filter("match");
            assert_eq!(session.query_window(0, 10).total, 0);

            script.emit(WatchEvent {
                path: VPath::parse("/docs/matching.txt").expect("path"),
                kind: WatchEventKind::Created,
            });
            script.emit(WatchEvent {
                path: VPath::parse("/docs/skip.txt").expect("path"),
                kind: WatchEventKind::Created,
            });
            settle_then_advance_past_debounce(&session, &clock, 2);

            assert!(
                wait_for(|| session.len() == 3, POLL_TIMEOUT),
                "both created entries must land in the unfiltered table"
            );
            let window = session.query_window(0, 10);
            assert_eq!(window.total, 1, "total must reflect the filtered count");
            assert_eq!(
                window.rows.into_iter().map(|r| r.name).collect::<Vec<_>>(),
                vec!["matching.txt"]
            );
        }

        #[test]
        fn open_with_watch_on_watchless_provider_spawns_no_worker_and_returns_ok() {
            let (provider, tx) = GatedProvider::new();
            let clock: Arc<dyn Clock> = Arc::new(LocalTestClock::new());

            let session = ListingSession::open_with_watch(provider, root(), clock)
                .expect("open_with_watch on a watchless provider must still succeed");

            for name in ["one", "two"] {
                tx.send(GatedItem::Entry(file_entry(name))).unwrap();
            }
            drop(tx);

            assert!(
                wait_for(|| session.is_complete(), POLL_TIMEOUT),
                "session must enumerate normally with no watch worker spawned"
            );
            assert_eq!(names_in(&session), vec!["one", "two"]);
        }

        /// A watch stream that terminates with a batch still inside its
        /// debounce window must APPLY that batch on the way out, not discard
        /// it — otherwise the last change before a watcher goes away is
        /// silently lost.
        ///
        /// Mutation-testing finding (docs/mutation-testing.md, task 8.4):
        /// inverting the `!pending.is_empty()` guard on the `Terminated`
        /// branch survived the whole suite. Every other watch test advances
        /// the clock past `DEBOUNCE` first, so the batch was always already
        /// applied by the time anything terminated; this one deliberately
        /// never advances the clock.
        #[test]
        fn a_terminating_watch_stream_applies_its_still_pending_batch() {
            let path = VPath::parse("/docs").expect("path");
            let initial = FakeVfs::builder().dir("/docs").build();
            let current = FakeVfs::builder()
                .dir("/docs")
                .file("/docs/mango.txt", 5)
                .build();
            let (provider, script) = two_phase(initial, current, &path);
            let clock = LocalTestClock::new();

            let session =
                ListingSession::open_with_watch(provider, path.clone(), Arc::new(clock.clone()))
                    .expect("open_with_watch must succeed");
            assert!(
                wait_for(|| session.is_complete(), POLL_TIMEOUT),
                "initial enumeration never completed"
            );
            assert_eq!(session.len(), 0);

            script.emit(WatchEvent {
                path: VPath::parse("/docs/mango.txt").expect("path"),
                kind: WatchEventKind::Created,
            });

            // Let the worker drain the event into `pending`, but do NOT
            // advance the simulated clock: the debounce window is still open,
            // so nothing may have been applied yet.
            thread::sleep(Duration::from_millis(100));
            assert_eq!(
                session.len(),
                0,
                "the batch must still be pending — the debounce window has not elapsed"
            );

            script.close();

            assert!(
                wait_for(|| session.len() == 1, POLL_TIMEOUT),
                "a terminating stream must flush its still-pending batch rather \
                 than drop it"
            );
            assert_eq!(names_in(&session), vec!["mango.txt"]);
        }

        /// A normal (Rescan-free) watch batch is patched into the live table.
        /// Re-enumerating the directory is the `Rescan` ESCAPE HATCH, and it
        /// is not free — it costs a full provider `list` and, by design,
        /// throws away every [`EntryId`].
        ///
        /// Mutation-testing finding (docs/mutation-testing.md, task 8.4):
        /// flipping `apply_watch_batch`'s Rescan test from `==` to `!=` —
        /// turning EVERY batch into a full re-enumeration — survived the
        /// whole suite, because the resulting table contents are identical
        /// and nothing counted the `list` calls.
        #[test]
        fn a_patch_batch_updates_in_place_without_re_enumerating_the_directory() {
            let path = VPath::parse("/docs").expect("path");
            let initial = FakeVfs::builder()
                .dir("/docs")
                .file("/docs/alpha.txt", 1)
                .build();
            let current = FakeVfs::builder()
                .dir("/docs")
                .file("/docs/alpha.txt", 1)
                .file("/docs/mango.txt", 5)
                .build();
            let script = initial.watch_script(&path);
            let provider = Arc::new(TwoPhaseProvider {
                list_calls: AtomicUsize::new(0),
                initial,
                current,
            });
            let counted = Arc::clone(&provider);
            let clock = LocalTestClock::new();

            let session =
                ListingSession::open_with_watch(provider, path.clone(), Arc::new(clock.clone()))
                    .expect("open_with_watch must succeed");
            assert!(
                wait_for(|| session.is_complete(), POLL_TIMEOUT),
                "initial enumeration never completed"
            );
            assert_eq!(
                counted.list_calls.load(Ordering::SeqCst),
                1,
                "the initial enumeration is exactly one list call"
            );

            script.emit(WatchEvent {
                path: VPath::parse("/docs/mango.txt").expect("path"),
                kind: WatchEventKind::Created,
            });
            settle_then_advance_past_debounce(&session, &clock, 1);

            assert!(
                wait_for(|| session.len() == 2, POLL_TIMEOUT),
                "created entry never landed"
            );
            assert_eq!(names_in(&session), vec!["alpha.txt", "mango.txt"]);
            assert_eq!(
                counted.list_calls.load(Ordering::SeqCst),
                1,
                "a Rescan-free batch must be patched in place — re-listing the \
                 directory is the Rescan escape hatch, not the normal path"
            );
        }

        /// F73: the debounce is trailing-edge only — a batch applies once
        /// `clock.now() - last_event_at >= DEBOUNCE`. Under sustained events
        /// spaced BELOW `DEBOUNCE` (a watch storm), `last_event_at` keeps
        /// resetting and that condition never fires, so `ListingUpdated`
        /// delivery starves indefinitely. [`WATCH_MAX_BATCH_AGE`] is the
        /// backstop: a non-empty batch flushes once it has been open that
        /// long, however continuously events keep arriving.
        ///
        /// Every scripted gap here stays strictly below `DEBOUNCE`, so the
        /// trailing-edge condition can never fire on its own — only the
        /// backstop can flush this batch. The assertion fires the check
        /// WHILE more events are still due to be scripted (`i + 1 <
        /// names.len()`), proving delivery happens DURING sustained traffic,
        /// not merely once the stream goes quiet or terminates (the
        /// pre-fix, pre-F73 code only ever flushed on one of those two).
        #[test]
        fn sustained_sub_debounce_events_flush_via_max_batch_age_backstop() {
            let path = VPath::parse("/docs").expect("path");
            let names: Vec<String> = (0..14).map(|i| format!("f{i:02}.txt")).collect();
            let initial = FakeVfs::builder().dir("/docs").build();
            let mut current_builder = FakeVfs::builder().dir("/docs");
            for name in &names {
                current_builder = current_builder.file(&format!("/docs/{name}"), 1);
            }
            let current = current_builder.build();
            let (provider, script) = two_phase(initial, current, &path);
            let clock = LocalTestClock::new();

            let session =
                ListingSession::open_with_watch(provider, path.clone(), Arc::new(clock.clone()))
                    .expect("open_with_watch must succeed");
            assert!(
                wait_for(|| session.is_complete(), POLL_TIMEOUT),
                "initial enumeration never completed"
            );
            assert_eq!(session.len(), 0);

            let gen_before = session.generation();

            // Below DEBOUNCE (50ms), so the trailing-edge quiet condition
            // never fires between two consecutive scripted events.
            let step = DEBOUNCE - Duration::from_millis(10);
            let mut fired_mid_stream = false;

            for (i, name) in names.iter().enumerate() {
                script.emit(WatchEvent {
                    path: VPath::parse(&format!("/docs/{name}")).expect("path"),
                    kind: WatchEventKind::Created,
                });
                wait_for_watch_events(&session, i + 1);
                clock.advance(step);

                if !fired_mid_stream
                    && wait_for(
                        || session.generation() > gen_before,
                        Duration::from_millis(50),
                    )
                {
                    fired_mid_stream = true;
                    assert!(
                        i + 1 < names.len(),
                        "the backstop fired only once the loop stopped producing new \
                         events — that is trailing-edge behavior, not a mid-stream backstop"
                    );
                }
            }

            assert!(
                fired_mid_stream,
                "a batch kept open by continuous sub-debounce-spaced events must still \
                 flush once WATCH_MAX_BATCH_AGE elapses — a purely trailing-edge debounce \
                 starves ListingUpdated delivery indefinitely under sustained traffic (F73)"
            );

            // Let the tail settle and confirm every scripted create actually
            // landed — the backstop flush is a real domain side effect, not
            // just a generation bump.
            settle_then_advance_past_debounce(&session, &clock, names.len());
            assert!(
                wait_for(|| session.len() == names.len(), POLL_TIMEOUT),
                "every scripted create must eventually land once the stream settles, got {}",
                session.len()
            );
        }
        /// Regression: a mass move flushed the source listing every 150 ms
        /// for its whole run, which the pane showed as constant flicker. Once
        /// the backstop has fired, sustained churn flushes at
        /// [`WATCH_SUSTAINED_BATCH_AGE`] instead.
        #[test]
        fn sustained_churn_backs_off_after_the_first_backstop_flush() {
            let path = VPath::parse("/docs").expect("path");
            let names: Vec<String> = (0..40).map(|i| format!("f{i:02}.txt")).collect();
            let initial = FakeVfs::builder().dir("/docs").build();
            let mut current_builder = FakeVfs::builder().dir("/docs");
            for name in &names {
                current_builder = current_builder.file(&format!("/docs/{name}"), 1);
            }
            let (provider, script) = two_phase(initial, current_builder.build(), &path);
            let clock = LocalTestClock::new();
            let session =
                ListingSession::open_with_watch(provider, path.clone(), Arc::new(clock.clone()))
                    .expect("open_with_watch must succeed");
            assert!(wait_for(|| session.is_complete(), POLL_TIMEOUT));

            let step = DEBOUNCE - Duration::from_millis(10);
            let mut flushed_at = Vec::new();
            let mut elapsed = Duration::ZERO;
            let mut generation = session.generation();
            for (i, name) in names.iter().enumerate() {
                script.emit(WatchEvent {
                    path: VPath::parse(&format!("/docs/{name}")).expect("path"),
                    kind: WatchEventKind::Created,
                });
                wait_for_watch_events(&session, i + 1);
                clock.advance(step);
                elapsed += step;
                if wait_for(
                    || session.generation() > generation,
                    Duration::from_millis(50),
                ) {
                    generation = session.generation();
                    flushed_at.push(elapsed);
                }
            }

            assert!(flushed_at.len() >= 2, "flushes at {flushed_at:?}");
            assert!(
                flushed_at[0] <= WATCH_MAX_BATCH_AGE + step,
                "{flushed_at:?}"
            );
            for pair in flushed_at.windows(2) {
                assert!(
                    pair[1] - pair[0] >= WATCH_SUSTAINED_BATCH_AGE,
                    "sustained churn must flush at most every {WATCH_SUSTAINED_BATCH_AGE:?}: {flushed_at:?}"
                );
            }
        }
    }

    /// Tasks 1.1–1.4: listing deadline policy + non-blocking open.
    mod deadline_tests {
        use super::*;
        use crate::clock::test_support::LocalTestClock;
        use crate::listing_deadline::{EnumerationPhase, ListingDeadlinePolicy};
        use std::sync::atomic::AtomicBool;
        use std::sync::Condvar;

        /// Blocks inside `list` until [`HangGate::release`] — models a hung
        /// network mount that never returns a stream.
        struct HangListProvider {
            gate: Arc<HangGate>,
            entries: Mutex<Option<Vec<DirEntry>>>,
        }

        struct HangGate {
            released: Mutex<bool>,
            changed: Condvar,
            entered: AtomicBool,
        }

        impl HangGate {
            fn new() -> Arc<Self> {
                Arc::new(Self {
                    released: Mutex::new(false),
                    changed: Condvar::new(),
                    entered: AtomicBool::new(false),
                })
            }

            fn wait_until_entered(&self, timeout: Duration) -> bool {
                let deadline = Instant::now() + timeout;
                while !self.entered.load(Ordering::SeqCst) {
                    if Instant::now() >= deadline {
                        return false;
                    }
                    thread::yield_now();
                    thread::sleep(Duration::from_millis(1));
                }
                true
            }

            fn await_release(&self) {
                let mut released = lock_or_recover(&self.released);
                while !*released {
                    released = self.changed.wait(released).expect("wait");
                }
            }

            fn release(&self) {
                *lock_or_recover(&self.released) = true;
                self.changed.notify_all();
            }
        }

        impl HangListProvider {
            fn hanging() -> (Arc<Self>, Arc<HangGate>) {
                let gate = HangGate::new();
                (
                    Arc::new(Self {
                        gate: Arc::clone(&gate),
                        entries: Mutex::new(Some(Vec::new())),
                    }),
                    gate,
                )
            }
        }

        impl VfsProvider for HangListProvider {
            fn capabilities(&self) -> Capabilities {
                Capabilities {
                    list: true,
                    ..Capabilities::default()
                }
            }

            fn list(
                &self,
                _path: &VPath,
                _opts: ListOptions,
            ) -> quickthorn_vfs::Result<ListingStream> {
                self.gate.entered.store(true, Ordering::SeqCst);
                self.gate.await_release();
                let entries = lock_or_recover(&self.entries)
                    .take()
                    .unwrap_or_else(|| panic!("HangListProvider::list called more than once"));
                Ok(ListingStream::from_entries(entries))
            }
        }

        fn short_policy() -> ListingDeadlinePolicy {
            ListingDeadlinePolicy {
                slow_after: Duration::from_millis(50),
                stall_after: Duration::from_millis(200),
                hard_deadline: Duration::from_millis(500),
            }
        }

        /// `list()` blocks until released, then returns an error — models a
        /// provider whose enumeration setup fails only after a delay (a
        /// hung mount that eventually reports denial), which is what lets
        /// a test put `fail_enumeration` on the pump thread at a
        /// test-controlled moment (Task 2.9).
        struct HangThenFailProvider {
            gate: Arc<HangGate>,
        }

        impl HangThenFailProvider {
            fn new() -> (Arc<Self>, Arc<HangGate>) {
                let gate = HangGate::new();
                (
                    Arc::new(Self {
                        gate: Arc::clone(&gate),
                    }),
                    gate,
                )
            }
        }

        impl VfsProvider for HangThenFailProvider {
            fn capabilities(&self) -> Capabilities {
                Capabilities {
                    list: true,
                    ..Capabilities::default()
                }
            }

            fn list(
                &self,
                _path: &VPath,
                _opts: ListOptions,
            ) -> quickthorn_vfs::Result<ListingStream> {
                self.gate.entered.store(true, Ordering::SeqCst);
                self.gate.await_release();
                Err(VfsError::Other {
                    message: "injected list failure".into(),
                })
            }
        }

        /// [`GatedProvider`] whose `list()` also flags entry so a test can
        /// wait for the worker to have called it (and therefore for
        /// `enumerate_worker`'s `started` clock read, which happens before
        /// `list()`'s call, to be in the past) before advancing the test
        /// clock — the same synchronization [`HangGate`] gives the
        /// `HangListProvider` tests, needed here because plain
        /// [`GatedProvider`] returns from `list()` instantly with nothing
        /// to poll.
        struct EnteredGatedProvider {
            entered: Arc<AtomicBool>,
            receiver: Mutex<Option<mpsc::Receiver<GatedItem>>>,
        }

        impl EnteredGatedProvider {
            fn new() -> (Arc<Self>, Sender<GatedItem>, Arc<AtomicBool>) {
                let (tx, rx) = mpsc::channel();
                let entered = Arc::new(AtomicBool::new(false));
                (
                    Arc::new(Self {
                        entered: Arc::clone(&entered),
                        receiver: Mutex::new(Some(rx)),
                    }),
                    tx,
                    entered,
                )
            }
        }

        impl VfsProvider for EnteredGatedProvider {
            fn capabilities(&self) -> Capabilities {
                Capabilities {
                    list: true,
                    ..Capabilities::default()
                }
            }

            fn list(
                &self,
                _path: &VPath,
                _opts: ListOptions,
            ) -> quickthorn_vfs::Result<ListingStream> {
                self.entered.store(true, Ordering::SeqCst);
                let rx = lock_or_recover(&self.receiver).take().unwrap_or_else(|| {
                    panic!("EnteredGatedProvider::list called more than once in a test")
                });
                Ok(ListingStream::from_iter(GatedIter { rx }))
            }
        }

        /// Task 2.2: elapsed time alone must never fail a listing. Proves,
        /// with a stepped clock and no wall-clock sleeps, all four
        /// scenarios from the `Listing session enforces deadline policy`
        /// requirement in one continuous session: Slow at the indicator
        /// threshold, Stalled at the stall threshold, no failure no matter
        /// how far past the indicator/stall thresholds the clock advances,
        /// and — the actually-reported bug — a first batch landing after
        /// the stall threshold is still kept and the session proceeds to
        /// Complete.
        ///
        /// Deliberately stays well under `hard_deadline`: the hard-deadline
        /// abort that fires once a batch *has* landed is a separate,
        /// still-standing behavior removed by task 2.3, not this one.
        #[test]
        fn elapsed_time_alone_never_fails_marks_slow_then_stalled_and_accepts_late_batch() {
            let (provider, tx, entered) = EnteredGatedProvider::new();
            let clock = LocalTestClock::new();
            let policy = ListingDeadlinePolicy {
                slow_after: Duration::from_millis(50),
                stall_after: Duration::from_millis(200),
                hard_deadline: Duration::from_secs(10),
            };
            let session = ListingSession::open_with_deadlines(
                provider,
                root(),
                Arc::new(clock.clone()),
                policy,
            )
            .expect("open");

            assert!(
                wait_for(|| entered.load(Ordering::SeqCst), POLL_TIMEOUT),
                "worker must have entered provider.list before we advance the clock"
            );
            assert_eq!(session.enumeration_phase(), EnumerationPhase::Streaming);

            // Scenario: Slow phase before first batch.
            clock.advance(policy.slow_after);
            assert!(
                wait_for(
                    || session.enumeration_phase() == EnumerationPhase::Slow,
                    POLL_TIMEOUT
                ),
                "must mark Slow past the indicator threshold with no batch landed"
            );
            assert!(!session.is_complete(), "Slow must stay incomplete");

            // Scenario: Stalled phase after the stall threshold.
            clock.advance(policy.stall_after - policy.slow_after);
            assert!(
                wait_for(
                    || session.enumeration_phase() == EnumerationPhase::Stalled,
                    POLL_TIMEOUT
                ),
                "must mark Stalled past the stall threshold with no batch landed, not Failed"
            );
            assert!(
                !session.is_complete(),
                "Stalled must stay incomplete — it is not terminal"
            );
            assert!(
                session.first_error().is_none(),
                "elapsed time must not record a listing error"
            );
            let window = session.query_window(0, 10);
            assert_eq!(window.enumeration_phase, ApiEnumerationPhase::Stalled);
            assert!(
                window.listing_error.is_none(),
                "Stalled must carry no listing_error on the wire"
            );
            assert!(!window.complete);

            // Scenario: slowness alone never fails an enumeration, no
            // matter how far past the indicator/stall thresholds the clock
            // advances (kept comfortably under `hard_deadline` — see the
            // function doc comment above).
            clock.advance(policy.stall_after * 20);
            assert!(
                !wait_for(
                    || session.enumeration_phase() == EnumerationPhase::Failed,
                    Duration::from_millis(200)
                ),
                "elapsed time alone must never fail an enumeration"
            );
            assert_eq!(session.enumeration_phase(), EnumerationPhase::Stalled);
            assert!(!session.is_complete());
            assert!(session.first_error().is_none());

            // Scenario: late first batch is kept — the actual reported bug.
            tx.send(GatedItem::Entry(file_entry("late"))).unwrap();
            assert!(
                wait_for(|| session.len() == 1, POLL_TIMEOUT),
                "a first batch arriving after every threshold must still land"
            );
            assert_eq!(names_in(&session), vec!["late"]);
            assert_eq!(
                session.enumeration_phase(),
                EnumerationPhase::Streaming,
                "landing a batch must clear Stalled back to Streaming"
            );

            drop(tx);
            assert!(
                wait_for(|| session.is_complete(), POLL_TIMEOUT),
                "session must proceed to complete normally after the late batch"
            );
            assert_eq!(session.enumeration_phase(), EnumerationPhase::Complete);
            assert!(session.first_error().is_none());
        }

        #[test]
        fn open_returns_promptly_when_list_hangs() {
            let (provider, gate) = HangListProvider::hanging();
            let clock = LocalTestClock::new();

            let started = Instant::now();
            let session = ListingSession::open_with_deadlines(
                provider,
                root(),
                Arc::new(clock),
                short_policy(),
            )
            .expect("open must return Ok without waiting on list");
            let open_elapsed = started.elapsed();

            assert!(
                gate.wait_until_entered(POLL_TIMEOUT),
                "worker must have entered provider.list"
            );
            assert!(
                open_elapsed < Duration::from_millis(500),
                "open must not block on hung list, took {open_elapsed:?}"
            );
            assert_eq!(session.enumeration_phase(), EnumerationPhase::Streaming);

            // query_window must stay non-blocking while list is hung
            let q_started = Instant::now();
            let window = session.query_window(0, 10);
            assert!(
                q_started.elapsed() < Duration::from_millis(100),
                "query_window must not wait on hung list"
            );
            assert_eq!(window.total, 0);

            gate.release();
        }

        #[test]
        fn slow_phase_before_first_batch_under_test_clock() {
            let (provider, gate) = HangListProvider::hanging();
            let clock = LocalTestClock::new();
            let session = ListingSession::open_with_deadlines(
                provider,
                root(),
                Arc::new(clock.clone()),
                short_policy(),
            )
            .expect("open");

            assert!(gate.wait_until_entered(POLL_TIMEOUT));
            assert_eq!(session.enumeration_phase(), EnumerationPhase::Streaming);

            clock.advance(Duration::from_millis(50));
            assert!(
                wait_for(
                    || session.enumeration_phase() == EnumerationPhase::Slow,
                    POLL_TIMEOUT
                ),
                "session must enter Slow after slow_after with no batch landed"
            );
            assert!(
                !session.is_complete(),
                "Slow is still incomplete — elapsed time alone never fails a listing"
            );

            gate.release();
        }

        /// Task 2.5: retargets the old `first_batch_timeout_fails_closed_
        /// under_test_clock`, which asserted the now-removed `first_batch_by`
        /// timeout (`Failed` + `ListingTimeout` past 200ms with no batch).
        /// A hung `list` driven past both the indicator and stall thresholds
        /// now reaches `Stalled`, not `Failed`: still incomplete, no
        /// listing error, and — the most valuable assertion carried over
        /// from the old test — `query_window` reports the wire `Stalled`
        /// phase with `listing_error: None`, not a successful empty
        /// listing (`complete` alone can't tell those apart).
        #[test]
        fn hung_list_reaches_stalled_not_failed_under_test_clock() {
            let (provider, gate) = HangListProvider::hanging();
            let clock = LocalTestClock::new();
            let policy = short_policy();
            let session = ListingSession::open_with_deadlines(
                provider,
                root(),
                Arc::new(clock.clone()),
                policy,
            )
            .expect("open");

            assert!(gate.wait_until_entered(POLL_TIMEOUT));
            clock.advance(policy.stall_after);

            assert!(
                wait_for(
                    || session.enumeration_phase() == EnumerationPhase::Stalled,
                    POLL_TIMEOUT
                ),
                "session must reach Stalled (not Failed) past the stall threshold with no batch"
            );
            assert!(
                !session.is_complete(),
                "Stalled is not terminal — the session must stay incomplete"
            );
            assert!(
                session.first_error().is_none(),
                "elapsed time must not record a listing error"
            );

            // Wire: query_window must report Stalled with no listing_error,
            // not look like a Failed or a successful empty listing.
            let window = session.query_window(0, 10);
            assert_eq!(window.enumeration_phase, ApiEnumerationPhase::Stalled);
            assert!(!window.complete);
            assert!(window.listing_error.is_none());

            gate.release();
        }

        #[test]
        fn slow_phase_visible_on_query_window() {
            let (provider, gate) = HangListProvider::hanging();
            let clock = LocalTestClock::new();
            let session = ListingSession::open_with_deadlines(
                provider,
                root(),
                Arc::new(clock.clone()),
                short_policy(),
            )
            .expect("open");

            assert!(gate.wait_until_entered(POLL_TIMEOUT));
            assert_eq!(
                session.query_window(0, 10).enumeration_phase,
                ApiEnumerationPhase::Streaming
            );

            clock.advance(Duration::from_millis(50));
            assert!(
                wait_for(
                    || {
                        session.query_window(0, 10).enumeration_phase == ApiEnumerationPhase::Slow
                    },
                    POLL_TIMEOUT
                ),
                "query_window must expose Slow without blocking on hung list"
            );
            let window = session.query_window(0, 10);
            assert!(!window.complete);
            assert!(window.listing_error.is_none());

            gate.release();
        }

        /// Task 2.5: retargets the old `hard_abort_keeps_partial_rows`,
        /// which asserted the now-removed hard-deadline abort (`Failed` +
        /// `ListingTimeout` past `hard_deadline` once a batch had landed).
        /// Its distinguishing value — already-landed rows survive — still
        /// holds under the new contract; the session additionally now
        /// isn't failed at all, and further entries keep landing (proven
        /// end-to-end by `batches_keep_landing_past_hard_deadline_without_
        /// self_abort`; this test keeps the narrower "rows survive"
        /// angle the old one was written for).
        #[test]
        fn landed_rows_survive_past_hard_deadline_without_failing() {
            let (provider, tx) = GatedProvider::new();
            let clock = LocalTestClock::new();
            let policy = short_policy();
            let session = ListingSession::open_with_deadlines(
                provider,
                root(),
                Arc::new(clock.clone()),
                policy,
            )
            .expect("open");

            tx.send(GatedItem::Entry(file_entry("kept"))).unwrap();
            assert!(
                wait_for(|| session.len() == 1, POLL_TIMEOUT),
                "first batch never landed"
            );
            assert_eq!(names_in(&session), vec!["kept"]);

            clock.advance(policy.hard_deadline);
            // No event to `wait_for` here — the point is that nothing
            // happens. Give the old (now-removed) abort a fair chance to
            // have fired before asserting it did not.
            thread::sleep(Duration::from_millis(50));
            assert_ne!(
                session.enumeration_phase(),
                EnumerationPhase::Failed,
                "elapsed time past the old hard deadline must not fail the session"
            );
            assert_eq!(
                names_in(&session),
                vec!["kept"],
                "already-landed rows must remain queryable past the old hard deadline"
            );
            assert!(
                session.first_error().is_none(),
                "elapsed time must not record a listing error"
            );

            drop(tx);
        }

        /// Task 2.3: directory listing no longer self-aborts on elapsed
        /// time once a first batch has landed. A provider that keeps
        /// producing entries well past the old `hard_deadline` must keep
        /// having them accepted, never fail, and complete normally — the
        /// abort never freed a wedged worker anyway (see module docs on
        /// `Drop` as the real cancellation path).
        #[test]
        fn batches_keep_landing_past_hard_deadline_without_self_abort() {
            let (provider, tx) = GatedProvider::new();
            let clock = LocalTestClock::new();
            let policy = ListingDeadlinePolicy {
                slow_after: Duration::from_millis(50),
                stall_after: Duration::from_millis(200),
                hard_deadline: Duration::from_millis(500),
            };
            let session = ListingSession::open_with_deadlines(
                provider,
                root(),
                Arc::new(clock.clone()),
                policy,
            )
            .expect("open");

            tx.send(GatedItem::Entry(file_entry("first"))).unwrap();
            assert!(
                wait_for(|| session.len() == 1, POLL_TIMEOUT),
                "first batch never landed"
            );

            // Advance well past the old hard deadline while the provider is
            // still healthy and producing entries — must not truncate or
            // fail the session.
            clock.advance(policy.hard_deadline * 10);
            tx.send(GatedItem::Entry(file_entry("second"))).unwrap();
            assert!(
                wait_for(|| session.len() == 2, POLL_TIMEOUT),
                "a batch landing after the old hard deadline must not be dropped or blocked"
            );
            assert_eq!(
                session.enumeration_phase(),
                EnumerationPhase::Streaming,
                "must not self-abort past the old hard deadline"
            );
            assert!(session.first_error().is_none());

            clock.advance(policy.hard_deadline * 10);
            tx.send(GatedItem::Entry(file_entry("third"))).unwrap();
            assert!(
                wait_for(|| session.len() == 3, POLL_TIMEOUT),
                "enumeration must keep going arbitrarily far past the old hard deadline"
            );
            assert_ne!(session.enumeration_phase(), EnumerationPhase::Failed);

            drop(tx);
            assert!(
                wait_for(|| session.is_complete(), POLL_TIMEOUT),
                "session must complete normally once the provider stream ends"
            );
            assert_eq!(session.enumeration_phase(), EnumerationPhase::Complete);
            assert_eq!(names_in(&session).len(), 3);
            assert!(session.first_error().is_none());
        }

        /// Task 2.7: thresholds measure from the enumeration's *last
        /// progress* — the later of start and the most recent landed batch
        /// — not from start alone. Covers both new scenarios in one
        /// continuous session: "Enumeration that stops mid-listing is
        /// marked stalled" and "Progress resets the thresholds" (proven
        /// twice, so a reset isn't a one-shot). Before this task, once any
        /// batch had landed the session could never re-enter Slow/Stalled —
        /// a provider that yielded a few rows and then wedged reported
        /// `Streaming` forever, with no indicator and no Cancel control.
        #[test]
        fn thresholds_measure_from_last_progress_not_from_start() {
            let (provider, tx) = GatedProvider::new();
            let clock = LocalTestClock::new();
            let policy = ListingDeadlinePolicy {
                slow_after: Duration::from_millis(50),
                stall_after: Duration::from_millis(200),
                hard_deadline: Duration::from_secs(10),
            };
            let session = ListingSession::open_with_deadlines(
                provider,
                root(),
                Arc::new(clock.clone()),
                policy,
            )
            .expect("open");

            // Advance close to (but under) the stall threshold, then land a
            // batch — progress must reset the thresholds, not merely delay
            // a deadline still measured from start.
            clock.advance(policy.stall_after - Duration::from_millis(1));
            tx.send(GatedItem::Entry(file_entry("first"))).unwrap();
            assert!(
                wait_for(|| session.len() == 1, POLL_TIMEOUT),
                "first batch never landed"
            );
            assert_eq!(
                session.enumeration_phase(),
                EnumerationPhase::Streaming,
                "landing a batch must clear back to Streaming even this close to the old deadline"
            );

            // The provider goes quiet. Past slow_after since that landed
            // batch (not since session start): Slow again.
            clock.advance(policy.slow_after);
            assert!(
                wait_for(
                    || session.enumeration_phase() == EnumerationPhase::Slow,
                    POLL_TIMEOUT
                ),
                "must re-enter Slow measured from last progress, not from session start"
            );

            // Past the stall threshold since that same last progress:
            // Stalled — not stuck in Streaming forever, which is the bug
            // this task fixes.
            clock.advance(policy.stall_after - policy.slow_after);
            assert!(
                wait_for(
                    || session.enumeration_phase() == EnumerationPhase::Stalled,
                    POLL_TIMEOUT
                ),
                "a provider that lands a batch and then wedges must reach Stalled, not stay Streaming forever"
            );
            assert!(!session.is_complete(), "Stalled must stay incomplete");
            assert!(
                session.first_error().is_none(),
                "elapsed time must not record a listing error"
            );
            assert_eq!(
                names_in(&session),
                vec!["first"],
                "already-landed rows must remain queryable while stalled"
            );

            // Progress resets the thresholds again — proving the reset is
            // not a one-shot: a second late batch clears Stalled back to
            // Streaming just like the first one did.
            tx.send(GatedItem::Entry(file_entry("second"))).unwrap();
            assert!(
                wait_for(|| session.len() == 2, POLL_TIMEOUT),
                "second batch never landed"
            );
            assert_eq!(
                session.enumeration_phase(),
                EnumerationPhase::Streaming,
                "progress must clear Stalled back to Streaming a second time"
            );

            drop(tx);
            assert!(
                wait_for(|| session.is_complete(), POLL_TIMEOUT),
                "session must proceed to complete normally"
            );
            assert_eq!(session.enumeration_phase(), EnumerationPhase::Complete);
            assert!(session.first_error().is_none());
        }

        /// Task 2.4 (item 1): a directory that is genuinely empty — no
        /// entry ever lands — must still complete normally, even once the
        /// clock has advanced past every listing threshold first. Under the
        /// removed `first_batch_by` requirement this used to fail with a
        /// timeout, because an empty directory has no first batch to land
        /// by construction.
        #[test]
        fn task_2_4_slow_but_empty_directory_completes_with_zero_rows_no_error() {
            let (provider, tx, entered) = EnteredGatedProvider::new();
            let clock = LocalTestClock::new();
            let policy = ListingDeadlinePolicy {
                slow_after: Duration::from_millis(50),
                stall_after: Duration::from_millis(200),
                hard_deadline: Duration::from_secs(10),
            };
            let session = ListingSession::open_with_deadlines(
                provider,
                root(),
                Arc::new(clock.clone()),
                policy,
            )
            .expect("open");

            assert!(
                wait_for(|| entered.load(Ordering::SeqCst), POLL_TIMEOUT),
                "worker must have entered provider.list before we advance the clock"
            );

            // Past every threshold, still nothing has ever landed.
            clock.advance(policy.stall_after * 5);
            assert!(
                wait_for(
                    || session.enumeration_phase() == EnumerationPhase::Stalled,
                    POLL_TIMEOUT
                ),
                "must be Stalled (not Failed) before the stream ends"
            );

            // Now the provider's stream ends with zero entries ever sent.
            drop(tx);
            assert!(
                wait_for(|| session.is_complete(), POLL_TIMEOUT),
                "a genuinely empty directory must still complete"
            );
            assert_eq!(session.enumeration_phase(), EnumerationPhase::Complete);
            assert_eq!(session.len(), 0);
            assert!(session.first_error().is_none());

            let window = session.query_window(0, 10);
            assert!(window.complete);
            assert_eq!(window.enumeration_phase, ApiEnumerationPhase::Complete);
            assert!(window.listing_error.is_none());
            assert_eq!(window.total, 0);
        }

        #[test]
        fn list_error_becomes_session_failed_not_open_err() {
            use quickthorn_testkit::{FakeVfs, Fault};

            let mut vfs = FakeVfs::builder().dir("/").dir("/locked").build();
            let path = VPath::parse("/locked").unwrap();
            vfs.inject(
                &path,
                Fault::Error(VfsError::Other {
                    message: "injected denial".into(),
                }),
            );

            let session = ListingSession::open(Arc::new(vfs), path)
                .expect("open must return Ok; list errors land async as Failed");
            assert!(
                wait_for(
                    || session.enumeration_phase() == EnumerationPhase::Failed,
                    POLL_TIMEOUT
                ),
                "list error must become session Failed"
            );
            match session.first_error() {
                Some(CoreError::Vfs(VfsError::Other { message })) => {
                    assert_eq!(message, "injected denial");
                }
                other => panic!("expected recorded Vfs Other, got {other:?}"),
            }

            // Task 2.8: restores the only repo-level assertion that
            // `query_window` reports `Failed` WITH a `Some` listing_error —
            // every other listing_error assertion in this suite is
            // `is_none()`, so `decorate_enumeration_observability`'s
            // `Failed => self.first_error()` arm was otherwise untested at
            // session level (an inverted/dropped arm would ship green).
            let window = session.query_window(0, 10);
            assert_eq!(window.enumeration_phase, ApiEnumerationPhase::Failed);
            assert!(window.complete);
            let err = window
                .listing_error
                .as_ref()
                .expect("Failed phase must carry a Some listing_error on the wire");
            assert!(
                err.reason.contains("injected denial"),
                "listing_error must name the underlying cause, got: {}",
                err.reason
            );
        }

        /// Task 2.9: `apply_deadlines` used to read the phase, then
        /// possibly block trying to acquire the table lock, then write
        /// unconditionally on wake — a window in which a concurrent
        /// `fail_enumeration` (which takes that same lock) could finish
        /// setting `Failed` in between the read and the write, only for
        /// the stale read to overwrite it back to `Stalled`.
        ///
        /// This is an OPPORTUNISTIC integration check, not the guard's
        /// deterministic pin (Task 3.5 / review finding): it takes the
        /// table lock from the test thread itself so both the batch
        /// thread's stall check and the pump thread's `fail_enumeration`
        /// are genuinely queued on the *same* lock at once when it
        /// releases, but it deliberately does not — cannot — control which
        /// of them wakes first. `std::sync::Mutex` is explicitly not a
        /// fair lock, and on Linux the futex path lets a barging thread
        /// take it ahead of a queued waiter, so there is no wake-order
        /// guarantee here to lean on.
        ///
        /// The assertion below is written to hold under EITHER wake order,
        /// and under no contention at all: a concurrent `fail_enumeration`
        /// always ends in `Failed`, whether because it already wrote
        /// `Failed` before the stall write's now-locked re-check sees it
        /// and skips (the guard this test means to exercise, when the race
        /// lands), or because it writes after and unconditionally
        /// overwrites `Stalled` (still `Failed` in the end, but exercising
        /// nothing — what happens if the sleeps below miss the window
        /// under load). Under the pre-2.9 code the "stall write goes
        /// second" ordering left `Stalled` standing over a session that
        /// had actually failed.
        ///
        /// Because the assertion holds either way, this test can silently
        /// degrade to the no-contention case and still pass — see
        /// [`apply_deadlines_does_not_overwrite_an_already_terminal_phase`]
        /// for the actual deterministic pin on the guard itself, which
        /// needs no threads, no sleeps, and no wake-order luck. Kept here
        /// anyway as a real (if opportunistic) integration exercise of the
        /// same interleaving in the actual threaded worker.
        #[test]
        fn concurrent_list_failure_during_stall_check_does_not_get_overwritten() {
            let (provider, gate) = HangThenFailProvider::new();
            let clock = LocalTestClock::new();
            let policy = ListingDeadlinePolicy {
                slow_after: Duration::from_millis(10),
                stall_after: Duration::from_millis(20),
                hard_deadline: Duration::from_secs(10),
            };
            let session = ListingSession::open_with_deadlines(
                provider,
                root(),
                Arc::new(clock.clone()),
                policy,
            )
            .expect("open");

            assert!(
                gate.wait_until_entered(POLL_TIMEOUT),
                "worker must have entered provider.list"
            );

            // Take the table lock ourselves, then release the provider so
            // the pump thread's `fail_enumeration` starts trying to
            // acquire this same lock immediately. Task 3.4 moved BOTH the
            // phase guard and the error recording inside the lock hold (so
            // a no-op `fail_enumeration` never leaves a stray recorded
            // error behind for a session that stays `Cancelled`) — which
            // means there is no longer any externally observable step
            // `fail_enumeration` takes before reaching the lock to poll
            // for. A fixed, generous sleep is what's left to let it queue
            // on the lock before the clock advance below.
            let table_guard = lock_or_recover(&session.shared.table);
            gate.release();
            thread::sleep(Duration::from_millis(50));

            // Now advance the clock, so the batch thread's stall check —
            // still reading the phase `fail_enumeration` hasn't yet had a
            // chance to write, since it is blocked behind us — queues on
            // the SAME lock SECOND, behind the pump thread.
            clock.advance(policy.stall_after);
            thread::sleep(Duration::from_millis(50));

            // Release the lock. Whichever of the two waiters the OS wakes
            // first, the assertion below holds — see the doc comment above
            // for why neither wake order (nor no contention at all) can
            // fail it, and for the actual deterministic guard pin.
            drop(table_guard);

            assert!(
                wait_for(
                    || session.enumeration_phase() == EnumerationPhase::Failed,
                    POLL_TIMEOUT
                ),
                "a provider error racing the stall check must still end in Failed, got {:?}",
                session.enumeration_phase()
            );
            assert!(session.is_complete());
            match session.first_error() {
                Some(CoreError::Vfs(VfsError::Other { message })) => {
                    assert_eq!(message, "injected list failure");
                }
                other => panic!("expected recorded Vfs Other, got {other:?}"),
            }
        }

        /// Task 3.5 / review finding: the sibling test above is the only
        /// coverage of `apply_deadlines`'s "must not overwrite a terminal
        /// phase" guard, and it depends on a real thread race plus fixed
        /// sleeps to land the interleaving it needs — every OTHER deadline
        /// test in this module covers phase TRANSITIONS, not this guard.
        /// A test whose target can silently stop being exercised (the
        /// sibling's assertion holds even with no contention at all, so a
        /// missed race window is invisible) is not a pin.
        ///
        /// This calls `apply_deadlines` directly — the same white-box
        /// technique the `finish` regression test uses — against a bare
        /// `Shared` already sitting in each terminal phase, with a stale
        /// `last_progress` and a clock already past `stall_after`: exactly
        /// the inputs that flip a non-terminal session to `Stalled`. No
        /// threads, no sleeps, no wake-order assumption.
        #[test]
        fn apply_deadlines_does_not_overwrite_an_already_terminal_phase() {
            for terminal in [EnumerationPhase::Failed, EnumerationPhase::Cancelled] {
                let shared = new_shared();
                shared.set_phase(terminal);
                let generation_before = shared.generation.load(Ordering::SeqCst);

                let clock = LocalTestClock::new();
                let policy = ListingDeadlinePolicy {
                    slow_after: Duration::from_millis(10),
                    stall_after: Duration::from_millis(20),
                    hard_deadline: Duration::from_secs(10),
                };
                // Stale and already well past `stall_after` — exactly what
                // would flip a `Streaming`/`Slow` session to `Stalled`.
                let mut last_progress = (
                    0u64,
                    clock.now() - policy.stall_after - Duration::from_millis(1),
                );

                apply_deadlines(&shared, &clock, policy, &mut last_progress);

                assert_eq!(
                    shared.phase(),
                    terminal,
                    "apply_deadlines must not move an already-{terminal:?} session to Stalled"
                );
                assert_eq!(
                    shared.generation.load(Ordering::SeqCst),
                    generation_before,
                    "a no-op apply_deadlines must not bump generation or emit an update, \
                     for {terminal:?}"
                );
            }
        }

        /// Task 3.4 / review finding (Critical 1): a provider's `list()`
        /// call — wedged behind a hung mount — released only AFTER the
        /// caller has already cancelled must not resurrect a listing
        /// error. `fail_enumeration` must treat an already-`Cancelled`
        /// session as terminal, the same as `Failed`.
        ///
        /// Unlike the sibling test above, this is not a race to force: the
        /// provider is fully blocked inside `list()` (having touched
        /// neither `shared.table` nor `shared.errors`) for the whole time
        /// `cancel_enumeration` runs and commits `Cancelled`, so by the
        /// time the gate is released there is no ambiguity left about
        /// ordering — what's under test is purely `fail_enumeration`'s own
        /// terminal-phase guard once it finally runs.
        #[test]
        fn a_list_error_released_after_cancel_does_not_resurrect_it_as_failed() {
            let (provider, gate) = HangThenFailProvider::new();
            let session = ListingSession::open(provider, root()).expect("open");

            assert!(
                gate.wait_until_entered(POLL_TIMEOUT),
                "worker must have entered provider.list"
            );

            session.cancel_enumeration();
            assert_eq!(session.enumeration_phase(), EnumerationPhase::Cancelled);

            // The wedged mount's list() finally returns its error.
            gate.release();

            // A regression flips phase to Failed (and records the error)
            // within microseconds of fail_enumeration running once
            // unblocked — bounded-wait for that BAD outcome so a real
            // regression fails fast rather than relying on a fixed sleep.
            let regressed = wait_for(
                || session.enumeration_phase() != EnumerationPhase::Cancelled,
                Duration::from_millis(300),
            );
            assert!(
                !regressed,
                "a list() error released after cancel must not overwrite Cancelled, got {:?}",
                session.enumeration_phase()
            );
            assert!(
                session.first_error().is_none(),
                "a cancel must keep reporting no listing error even after a late provider failure"
            );
            assert!(session.is_complete());
        }

        /// Task 2.5: retargets the old `fake_vfs_list_hang_trips_slow_then_
        /// timeout_under_test_clock`, which asserted the now-removed
        /// `first_batch_by` timeout. Matches the `fault-injection`
        /// capability spec's "Delayed list trips slow then stalled under
        /// TestClock" scenario: slow then stalled, remains incomplete,
        /// records no listing error.
        #[test]
        fn fake_vfs_list_hang_trips_slow_then_stalled_under_test_clock() {
            use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};

            // Hang is native on FakeVfs. The session clock is LocalTestClock —
            // FakeVfs::clock() cannot be shared from quickthorn-core tests (dev-dep
            // cycle duplicates the Clock trait). quickthorn-testkit's own suite
            // proves the shared-clock pattern; here hang + stepped session
            // clock is enough.
            let vfs = FakeVfs::builder().dir("/").file("/a.txt", 1).build();
            let (rule, gate) = FaultRule::hang(OpKind::List);
            vfs.schedule(rule.on_path(&root()));
            let clock = LocalTestClock::new();
            let policy = short_policy();

            let session = ListingSession::open_with_deadlines(
                Arc::new(vfs),
                root(),
                Arc::new(clock.clone()),
                policy,
            )
            .expect("open must return without waiting on hung list");

            assert!(
                gate.wait_until_entered(POLL_TIMEOUT),
                "FakeVfs hang must enter list"
            );
            assert_eq!(session.enumeration_phase(), EnumerationPhase::Streaming);

            clock.advance(policy.slow_after);
            assert!(
                wait_for(
                    || session.enumeration_phase() == EnumerationPhase::Slow,
                    POLL_TIMEOUT
                ),
                "session clock past slow_after must mark Slow"
            );

            clock.advance(policy.stall_after - policy.slow_after);
            assert!(
                wait_for(
                    || session.enumeration_phase() == EnumerationPhase::Stalled,
                    POLL_TIMEOUT
                ),
                "session clock past stall_after must mark Stalled, not Failed"
            );
            assert!(!session.is_complete(), "Stalled must stay incomplete");
            assert!(
                session.first_error().is_none(),
                "elapsed time must not record a listing error"
            );
            let window = session.query_window(0, 10);
            assert_eq!(window.enumeration_phase, ApiEnumerationPhase::Stalled);
            assert!(!window.complete);
            assert!(window.listing_error.is_none());

            gate.release();
        }

        /// `fault-injection` capability spec, "Delayed list yields its rows
        /// once the delay elapses": once a hung `list` finally produces
        /// entries — after the clock has already crossed the stall
        /// threshold — those entries land and the session completes
        /// normally, rather than staying wedged in `Stalled`.
        #[test]
        fn delayed_list_entries_land_and_complete_after_stall_threshold() {
            use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};

            let vfs = FakeVfs::builder().dir("/").file("/a.txt", 1).build();
            let (rule, gate) = FaultRule::hang(OpKind::List);
            vfs.schedule(rule.on_path(&root()));
            let clock = LocalTestClock::new();
            let policy = short_policy();

            let session = ListingSession::open_with_deadlines(
                Arc::new(vfs),
                root(),
                Arc::new(clock.clone()),
                policy,
            )
            .expect("open must return without waiting on hung list");

            assert!(
                gate.wait_until_entered(POLL_TIMEOUT),
                "FakeVfs hang must enter list"
            );

            clock.advance(policy.stall_after);
            assert!(
                wait_for(
                    || session.enumeration_phase() == EnumerationPhase::Stalled,
                    POLL_TIMEOUT
                ),
                "session clock past stall_after must mark Stalled before the delayed list resolves"
            );

            // The delayed list finally resolves and yields its entries.
            gate.release();

            assert!(
                wait_for(|| session.is_complete(), POLL_TIMEOUT),
                "session must proceed to complete normally once the delayed list yields"
            );
            assert_eq!(session.enumeration_phase(), EnumerationPhase::Complete);
            assert_eq!(names_in(&session), vec!["a.txt".to_owned()]);
            assert!(session.first_error().is_none());
        }
    }
}

#[cfg(test)]
mod cached_refresh_tests {
    use super::*;
    use quickthorn_testkit::FakeVfs;

    #[test]
    fn grouped_sections_metadata_only_windows_include_staged_entries() {
        let (provider, _, path) = fixture();
        let mut entries = provider
            .list(&path, ListOptions::default())
            .unwrap()
            .collect::<quickthorn_vfs::Result<Vec<_>>>()
            .unwrap();
        let provider: Arc<dyn VfsProvider + Send + Sync> = provider;
        let session = ListingSession {
            shared: new_shared(),
            path,
            provider: Arc::downgrade(&provider),
            watch_active: false,
        };
        session.set_sections(Some(crate::listing::SectionOrder::Grouped(
            quickthorn_api::GroupBy::FileType,
        )));
        let mut first = vec![entries.pop().unwrap()];
        land_batch(&session.shared, &mut first);
        let win = session.query_window(0, 0);
        assert_eq!(win.total, 1);
        assert_eq!(win.sections.unwrap().groups[0].count, 1);
        land_batch(&session.shared, &mut entries);
        let (win, _) = session.query_window_with_ids(0, 0, None);
        assert!(win.total > 1);
        assert_eq!(
            win.sections
                .unwrap()
                .groups
                .iter()
                .map(|g| g.count)
                .sum::<u64>(),
            win.total
        );
    }

    #[test]
    fn initial_folder_loading_count_is_unfiltered_and_clears_on_terminal_states() {
        let (provider, _, path) = fixture();
        let entries = provider
            .list(&path, ListOptions::default())
            .expect("list")
            .collect::<quickthorn_vfs::Result<Vec<_>>>()
            .expect("entries");
        let provider: Arc<dyn VfsProvider + Send + Sync> = provider;
        for phase in [
            EnumerationPhase::Complete,
            EnumerationPhase::Cancelled,
            EnumerationPhase::Failed,
        ] {
            let session = ListingSession {
                shared: new_shared(),
                path: path.clone(),
                provider: Arc::downgrade(&provider),
                watch_active: false,
            };
            let empty = serde_json::to_value(session.query_window(0, 1)).expect("window");
            assert_eq!(
                empty["initial_read_count"], 0,
                "initial loading must report zero before the first batch"
            );
            land_batch(&session.shared, &mut entries.clone());
            session.set_filter("no-match");
            let window = session.query_window(0, 1);
            assert_eq!(window.total, 0);
            assert_eq!(
                serde_json::to_value(&window).expect("window")["initial_read_count"],
                2
            );
            assert_eq!(
                session
                    .query_window_with_ids(0, 1, None)
                    .0
                    .initial_read_count,
                Some(2)
            );
            session.set_filter("");
            let window = session.query_window(0, 1);
            assert_eq!(
                window.rows.len(),
                1,
                "headless partial rows stay bounded and queryable"
            );
            session.shared.set_phase(EnumerationPhase::Stalled);
            assert_eq!(
                serde_json::to_value(session.query_window(0, 1)).expect("window")
                    ["initial_read_count"],
                2
            );
            session.shared.set_phase(phase);
            session.shared.complete.store(true, Ordering::SeqCst);
            assert!(serde_json::to_value(session.query_window(0, 1))
                .expect("window")
                .get("initial_read_count")
                .is_none());
        }
    }

    #[test]
    fn initial_folder_loading_refresh_does_not_promote_a_partial_first_read_to_a_cache() {
        let (provider, _, path) = fixture();
        let provider: Arc<dyn VfsProvider + Send + Sync> = provider;
        let previous = ListingSession {
            shared: new_shared(),
            path: path.clone(),
            provider: Arc::downgrade(&provider),
            watch_active: false,
        };
        let entries = provider
            .list(&path, ListOptions::default())
            .expect("list")
            .collect::<quickthorn_vfs::Result<Vec<_>>>()
            .expect("entries");
        land_batch(&previous.shared, &mut entries.clone());
        let refresh = ListingSession::open_refresh_with_watch(
            Arc::clone(&provider),
            path,
            Arc::new(SystemClock),
            ListingDeadlinePolicy::default(),
            &previous,
            None,
        )
        .expect("refresh");
        assert!(
            !refresh.shared.cached_refresh,
            "a first read has no completed snapshot to keep visible"
        );
    }

    fn fixture() -> (Arc<FakeVfs>, Arc<Shared>, VPath) {
        let provider = Arc::new(
            FakeVfs::builder()
                .dir("/a")
                .dir("/a/old-folder")
                .file("/a/file", 1)
                .build(),
        );
        let path = VPath::parse("/a").expect("path");
        let entries = provider
            .list(&path, ListOptions::default())
            .expect("list")
            .collect::<quickthorn_vfs::Result<Vec<_>>>()
            .expect("entries");
        let mut table = ListingTable::empty();
        table.insert_batch(entries);
        (provider, new_shared_with_cache(Some(table)), path)
    }

    #[test]
    fn file_color_listing_attributes_follow_enumeration_and_watch() {
        use quickthorn_testkit::OpKind;
        use quickthorn_vfs::{EntryAttributes, SetAttributesRequest};

        let directory = VPath::parse("/a").expect("directory");
        let file = VPath::parse("/a/tool").expect("file");
        let initial = EntryAttributes {
            readonly: Some(false),
            system: None,
            executable: Some(true),
        };
        let provider = FakeVfs::builder()
            .dir("/a")
            .file("/a/tool", 1)
            .entry_attributes(&file, initial)
            .expect("fixture attributes")
            .build();
        let shared = new_shared();
        *lock_or_recover(&shared.table) =
            ListingTable::enumerate(&provider, &directory).expect("listing");

        let window_attributes = || {
            let table = lock_or_recover(&shared.table);
            let (_, ids) = table.query_window_with_ids(0, 1);
            table.entry_attributes(ids[0]).expect("entry attributes")
        };
        assert_eq!(window_attributes(), initial);
        assert_eq!(provider.call_count(OpKind::List), 1);
        assert_eq!(provider.call_count(OpKind::Metadata), 0);

        let script = provider.watch_script(&directory);
        let stream = provider.watch(&directory).expect("watch");
        provider
            .set_attributes(
                &file,
                &SetAttributesRequest {
                    read_only: Some(true),
                    ..Default::default()
                },
            )
            .expect("set read-only");
        script.emit(WatchEvent {
            path: file,
            kind: WatchEventKind::Modified,
        });
        script.close();
        watch_worker_loop(&shared, stream, &provider, &directory, &SystemClock);

        assert_eq!(
            window_attributes(),
            EntryAttributes {
                readonly: Some(true),
                ..initial
            }
        );
        assert_eq!(provider.call_count(OpKind::List), 1);
        assert_eq!(provider.call_count(OpKind::Metadata), 1);
    }

    #[test]
    fn initial_folder_loading_is_absent_while_a_complete_cache_refreshes() {
        let (provider, shared, path) = fixture();
        let provider: Arc<dyn VfsProvider + Send + Sync> = provider;
        let session = ListingSession {
            shared,
            path,
            provider: Arc::downgrade(&provider),
            watch_active: false,
        };
        let window = session.query_window(0, 10);
        assert!(!window.complete);
        assert_eq!(window.rows.len(), 2);
        assert_eq!(window.initial_read_count, None);
        assert_eq!(
            session
                .query_window_with_ids(0, 10, None)
                .0
                .initial_read_count,
            None
        );
    }

    #[test]
    fn cached_refresh_watch_events_apply_after_the_replacement_snapshot() {
        let (provider, shared, path) = fixture();
        *lock_or_recover(&shared.refresh_entries) = Some(
            provider
                .list(&path, ListOptions::default())
                .expect("list")
                .collect::<quickthorn_vfs::Result<Vec<_>>>()
                .expect("snapshot"),
        );
        let script = provider.watch_script(&path);
        let stream = provider.watch(&path).expect("watch");
        script.emit(WatchEvent {
            path: VPath::parse("/a/old-folder").expect("path"),
            kind: WatchEventKind::Deleted,
        });
        script.close();
        let worker_shared = Arc::clone(&shared);
        let worker = thread::spawn(move || {
            watch_worker_loop(
                &worker_shared,
                stream,
                provider.as_ref(),
                &path,
                &SystemClock,
            )
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while !shared.test_watch_waiting_for_refresh.load(Ordering::SeqCst)
            && Instant::now() < deadline
        {
            thread::yield_now();
        }
        assert!(
            shared.test_watch_waiting_for_refresh.load(Ordering::SeqCst),
            "worker must wait at the snapshot boundary"
        );
        assert_eq!(shared.test_watch_events_received.load(Ordering::SeqCst), 0);
        finish(&shared, &mut Vec::new());
        worker.join().expect("watch worker");
        assert_eq!(shared.test_watch_events_received.load(Ordering::SeqCst), 1);
        assert!(
            !lock_or_recover(&shared.table)
                .query_window(0, 10)
                .rows
                .iter()
                .any(|r| r.name == "old-folder"),
            "a newer deletion must not be overwritten by the snapshot"
        );
    }

    #[test]
    fn cached_refresh_partial_read_never_replaces_the_visible_snapshot() {
        let (provider, shared, path) = fixture();
        let metadata = provider.metadata(&path).expect("metadata");
        let mut buffer = Vec::new();
        let mut opened = None;
        accept(
            &shared,
            Ok(DirEntry {
                name: quickthorn_vfs::VfsName::from("partial-new"),
                metadata,
            }),
            &mut buffer,
            &mut opened,
        );
        accept(
            &shared,
            Err(quickthorn_vfs::VfsError::Other {
                message: "partial read failed".into(),
            }),
            &mut buffer,
            &mut opened,
        );
        finish(&shared, &mut buffer);
        let rows = lock_or_recover(&shared.table).query_window(0, 10).rows;
        assert!(rows.iter().any(|r| r.name == "old-folder"));
        assert!(!rows.iter().any(|r| r.name == "partial-new"));
        assert!(lock_or_recover(&shared.errors).first.is_some());
    }

    #[test]
    fn cached_refresh_drop_releases_unpublished_entries() {
        let (provider, shared, path) = fixture();
        *lock_or_recover(&shared.refresh_entries) = Some(
            provider
                .list(&path, ListOptions::default())
                .expect("list")
                .collect::<quickthorn_vfs::Result<Vec<_>>>()
                .expect("snapshot"),
        );
        let erased: Arc<dyn VfsProvider + Send + Sync> = provider;
        let session = ListingSession {
            shared: Arc::clone(&shared),
            path,
            provider: Arc::downgrade(&erased),
            watch_active: false,
        };
        drop(session);
        assert!(shared.cancel.load(Ordering::SeqCst));
        assert_eq!(
            lock_or_recover(&shared.refresh_entries)
                .as_ref()
                .expect("pending buffer")
                .capacity(),
            0
        );
    }

    #[test]
    fn coarse_watch_suppresses_metadata_reads_and_rescans_on_exit() {
        let (provider, shared, path) = fixture();
        shared.complete.store(true, Ordering::SeqCst);
        let erased: Arc<dyn VfsProvider + Send + Sync> = Arc::clone(&provider) as _;
        let session = ListingSession {
            shared: Arc::clone(&shared),
            path: path.clone(),
            provider: Arc::downgrade(&erased),
            watch_active: true,
        };

        session.set_coarse_watch(true);
        let events: Vec<WatchEvent> = (0..100)
            .map(|i| WatchEvent {
                path: VPath::parse(&format!("/f_{i:04}.txt")).expect("vpath"),
                kind: WatchEventKind::Created,
            })
            .collect();
        apply_watch_batch(&shared, erased.as_ref(), &path, events);

        assert_eq!(
            session.test_watch_metadata_reads(),
            0,
            "coarse watch mode must perform zero per-file metadata reads"
        );
        assert!(shared.coarse_watch_dirty.load(Ordering::SeqCst));

        // Leaving coarse watch mode when dirty schedules one in-place rescan.
        session.set_coarse_watch(false);
        assert!(!shared.coarse_watch_dirty.load(Ordering::SeqCst));
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while session.has_pending_rescan() && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(!session.has_pending_rescan());
        let page = session.query_window(0, 10);
        assert!(page.rows.iter().any(|r| r.name == "old-folder"));
    }

    #[test]
    fn unfiltered_selection_entry_inputs_matches_visibility_for_hidden_and_visible_rows() {
        let (provider, shared, path) = fixture();
        shared.complete.store(true, Ordering::SeqCst);
        let erased: Arc<dyn VfsProvider + Send + Sync> = Arc::clone(&provider) as _;
        let session = ListingSession {
            shared: Arc::clone(&shared),
            path,
            provider: Arc::downgrade(&erased),
            watch_active: false,
        };
        {
            let mut table = lock_or_recover(&shared.table);
            table.insert_batch(vec![
                DirEntry {
                    name: quickthorn_vfs::VfsName::from("visible.txt"),
                    metadata: quickthorn_vfs::Metadata {
                        attributes: Default::default(),
                        object_identity: None,
                        file_type: quickthorn_vfs::FileType::File,
                        is_hidden: false,
                        size: 5,
                        mtime: None,
                        extras: None,
                    },
                },
                DirEntry {
                    name: quickthorn_vfs::VfsName::from(".secret"),
                    metadata: quickthorn_vfs::Metadata {
                        attributes: Default::default(),
                        object_identity: None,
                        file_type: quickthorn_vfs::FileType::File,
                        is_hidden: true,
                        size: 6,
                        mtime: None,
                        extras: None,
                    },
                },
            ]);
            table.flush_pending_view();
        }
        session.set_show_hidden(true);
        let (window, ids) = session.query_window_with_ids(0, 10, None);
        let visible_id = ids[window
            .rows
            .iter()
            .position(|r| r.name == "visible.txt")
            .expect("visible row")];
        let hidden_id = ids[window
            .rows
            .iter()
            .position(|r| r.name == ".secret")
            .expect("hidden row")];
        let selected: HashSet<EntryId> = [visible_id, hidden_id].into_iter().collect();

        // With show_hidden = true, both are in view.
        let shown = session.selection_entry_inputs(&selected);
        assert_eq!(shown.len(), 2);
        assert!(shown.iter().all(|i| i.in_view));

        // With show_hidden = false, only the non-hidden row is in view.
        session.set_show_hidden(false);
        let hidden_off = session.selection_entry_inputs(&selected);
        assert_eq!(hidden_off.len(), 2);
        assert_eq!(hidden_off.iter().filter(|i| i.in_view).count(), 1);
        assert_eq!(hidden_off.iter().filter(|i| !i.in_view).count(), 1);
    }

    #[test]
    fn zero_row_progress_probe_does_not_flush_pending_view_and_large_stream_bounds_events() {
        let mut builder = FakeVfs::builder().dir("/big");
        for i in 0..20_000usize {
            let name = format!("/big/item_{i:05}.dat");
            builder = builder.file(&name, 4);
        }
        let vfs: Arc<dyn VfsProvider + Send + Sync> = Arc::new(builder.build());
        let path = VPath::parse("/big").expect("valid path");
        let session = ListingSession::open(vfs, path).expect("open listing");
        let rx = session.events();

        // Issue a zero-row probe while streaming; it must report counts without
        // forcing an intermediate sort when `pending_view` is staged.
        let _probe = session.query_window(0, 0);

        let deadline = Instant::now() + Duration::from_secs(10);
        while !session.is_complete() {
            assert!(
                Instant::now() < deadline,
                "20k fake-vfs listing must complete"
            );
            thread::sleep(Duration::from_millis(1));
        }
        let events: Vec<ListingUpdated> = rx.try_iter().collect();
        assert!(
            !events.is_empty(),
            "completion must emit at least one ListingUpdated"
        );
        assert_eq!(
            events.last().map(|e| e.total),
            Some(20_000),
            "final ListingUpdated must report the complete total"
        );
        assert!(
            events.len() <= 10,
            "expected bounded cadenced streaming notifications for 20k entries, got {}",
            events.len()
        );
        let page = session.query_window(0, 5);
        assert!(page.complete);
        assert_eq!(page.total, 20_000);
        assert_eq!(page.rows[0].name, "item_00000.dat");
        assert_eq!(page.rows[4].name, "item_00004.dat");
    }
}
