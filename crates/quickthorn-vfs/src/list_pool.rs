//! Order-preserving parallel `map` over a lazily-pulled source, used by
//! `<LocalProvider as VfsProvider>::list` to fan per-entry
//! `stat` work across a small worker pool (Task 7.3).
#![cfg_attr(windows, allow(dead_code))]
//!
//! # Why this exists
//! Enumeration of a 100k-entry directory splits into two very different
//! costs: `read_dir` itself (~30 ms, inherently serial — one `getdents`
//! stream) and the per-entry `stat` that turns each name into a
//! [`DirEntry`] (~140 ms, embarrassingly parallel). The second alone
//! exceeds the whole §3 enumerate budget, so it is fanned out here while
//! `read_dir` stays on a single producer thread.
//!
//! # Shape
//! ```text
//!                    chunk 0        ┌── worker 0 ──┐ batch 0
//!   source ── producer ─ chunk 1 ── ├── worker 1 ──┤ batch 1 ── consumer
//!   (read_dir)         ─ chunk 2 ── └── worker 2 ──┘ batch 2   (round-robin)
//! ```
//! The producer slices the source into [`PoolConfig::chunk`]-sized chunks
//! and dispatches chunk `i` to worker `i % workers`. The consumer pulls
//! finished batches from worker `0, 1, .., workers-1, 0, ..` in that same
//! cyclic order. Each worker handles its own chunks strictly FIFO, so the
//! emitted item order is *byte-for-byte the source order* — parallelism
//! here is invisible to the caller except in wall-clock time. That is
//! deliberate: `LocalProvider::list` documented (and its callers' tests
//! assumed) `read_dir` order, and this change must not relax it.
//!
//! # Laziness
//! Nothing is spawned and nothing is pulled from the source until the
//! consumer calls `next()` for the first time — building the iterator is
//! free. A stream that is constructed and dropped without ever being
//! consumed therefore costs zero threads.
//!
//! # Small sources
//! The first `next()` pulls one chunk on the caller's thread. If the source
//! ends inside it, the chunk is mapped right there and no thread is ever
//! spawned: for a directory under [`CHUNK`] entries, two thread spawns cost
//! more than every `stat` in it. Only a full chunk starts the pool (which
//! then maps that chunk first).
//!
//! # Bounded memory
//! Every channel is a `sync_channel` of [`QUEUE_DEPTH`] chunks, in both
//! directions, so a consumer that stops pulling stalls the producer after
//! at most `workers × 2 × QUEUE_DEPTH × chunk` in-flight items regardless
//! of how large the directory is. There is no unbounded buffer anywhere:
//! enumerating a 10-million-entry directory and reading three entries
//! costs the same memory as enumerating a 100-entry one.
//!
//! # Shutdown
//! Dropping the consumer drops every output `Receiver`; each worker's next
//! `send` fails, so it returns, dropping its input `Receiver`; the
//! producer's next `send` then fails and it returns too. No flags, no
//! joins, no detached thread left spinning: the channel disconnects *are*
//! the shutdown protocol, and they propagate against the direction of data
//! flow. A worker blocked in a full `send` is woken by the disconnect
//! rather than waiting for a timeout, so termination is bounded by the
//! duration of a single in-flight `stat`, not by a poll interval.
//!
//! # Panics
//! A panicking `map` unwinds that one worker thread, which drops its
//! channel ends — so the producer stops and the consumer observes the
//! stream as *ended* (truncated) at that point. It can never hang, and it
//! can never poison the other workers into a deadlock. A small source is
//! mapped on the caller's thread, so there a panic unwinds the caller like
//! any other iterator adapter's would.

use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::Arc;
use std::thread;

use crate::error::Result;
use crate::provider::DirEntry;

/// Upper bound on pool size for [`PoolConfig::detect`], regardless of how
/// many cores the machine reports.
///
/// Per-entry `stat` is syscall-bound, not CPU-bound: past a handful of
/// threads the kernel's per-inode/VFS contention — not the core count — sets
/// the ceiling, while each extra thread still costs a spawn and a pair of
/// channels. Measured on the 100k stress tree (4-core/8-thread i7-1165G7,
/// ext4), a full drain flattens out around 4 workers and is indistinguishable
/// from 8; 12 and 16 are consistently *slower*. Eight therefore captures the
/// whole available win without spawning 64 threads to list one directory on
/// a large server.
const MAX_WORKERS: usize = 8;

/// Source items handed to a worker per dispatch.
///
/// Chunking is not a spawn-count optimisation, it is the difference between
/// this pool being worth having and not: an `mpsc` hand-off costs roughly
/// what one `stat` costs, so item-at-a-time dispatch hands most of the
/// parallel win straight back in channel traffic. Measured on the 100k
/// stress tree, an 8-worker drain took ~81 ms at `CHUNK = 64` and ~54 ms at
/// `CHUNK = 512`; larger chunks flatten the curve further but stop paying.
///
/// The cost of a large chunk is first-entry latency (the consumer waits for
/// one whole chunk) and in-flight memory — 512 stats is well under a
/// millisecond, and comfortably below `quickthorn-core`'s 1024-entry batch size,
/// so neither is observable.
const CHUNK: usize = 512;

/// Chunks a single channel may hold before its sender blocks — applied to
/// both directions of every worker's pair.
///
/// Two, not one: one chunk in flight plus one queued keeps a worker fed
/// across the gap where the producer is busy filling somebody else's chunk.
/// Deeper queues measured no faster once [`CHUNK`] was raised, and every
/// extra level of depth is pure in-flight memory — with these values the
/// worst case is `8 × 2 × 2 × 512` ≈ 16k entries (~1 MB), for any directory
/// size at all.
const QUEUE_DEPTH: usize = 2;

/// Pool geometry: how many workers, and how many source items each
/// dispatch carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PoolConfig {
    workers: usize,
    chunk: usize,
}

impl PoolConfig {
    /// Default geometry: one worker per hardware thread less the one the
    /// producer's `read_dir` keeps busy, clamped to `1..=MAX_WORKERS`, with
    /// the standard [`CHUNK`] size — so a pool never runs more threads than
    /// the machine has. A platform that cannot report its parallelism
    /// degrades to a single worker rather than guessing.
    pub(crate) fn detect() -> Self {
        let workers = thread::available_parallelism()
            .map_or(1, |n| n.get().saturating_sub(1))
            .clamp(1, MAX_WORKERS);
        Self {
            workers,
            chunk: CHUNK,
        }
    }

    /// This geometry with at most `max` workers (normalised to at least `1`,
    /// as in [`Self::with_workers`]).
    pub(crate) fn capped(self, max: usize) -> Self {
        Self {
            workers: self.workers.min(max.max(1)),
            ..self
        }
    }

    /// Explicit worker count (test seam — see
    /// [`LocalProvider::with_stat_workers`](crate::LocalProvider::with_stat_workers)).
    /// `0` is normalised to `1`: a pool with no workers could never make
    /// progress, and silently hanging is worse than quietly running serially.
    pub(crate) fn with_workers(workers: usize) -> Self {
        Self {
            workers: workers.max(1),
            chunk: CHUNK,
        }
    }

    /// Explicit chunk size (tests only, so a small fixture can still exercise
    /// multi-chunk dispatch). Normalised to at least `1` for the same reason
    /// as [`Self::with_workers`].
    #[cfg(test)]
    pub(crate) fn with_chunk(self, chunk: usize) -> Self {
        Self {
            chunk: chunk.max(1),
            ..self
        }
    }
}

impl Default for PoolConfig {
    fn default() -> Self {
        Self::detect()
    }
}

/// One worker's finished chunk, in source order.
type Batch = Vec<Result<DirEntry>>;

/// Build an order-preserving parallel `map` over `source`.
///
/// `map` runs on worker threads (one call per source item) and must
/// therefore be `Send + Sync`; every other property — item order, error
/// placement, laziness — is identical to `source.map(map)` run serially.
///
/// `liveness` is a token held by whatever is currently alive on the
/// producing side: the not-yet-started iterator holds one, and once started
/// it hands that one to the producer thread, which clones it into each
/// worker it spawns. Production callers pass a fresh `Arc::new(())` and
/// ignore it; tests keep a clone and watch [`Arc::strong_count`] fall back
/// to 1 — a precise, portable proof that nothing outlived the consumer,
/// without `/proc` or platform thread APIs.
pub(crate) fn parallel_map<I, F>(
    source: I,
    map: F,
    config: PoolConfig,
    liveness: Arc<()>,
) -> ParallelMap<I, F>
where
    I: Iterator + Send + 'static,
    I::Item: Send + 'static,
    F: Fn(I::Item) -> Result<DirEntry> + Send + Sync + 'static,
{
    ParallelMap {
        state: State::Pending(Box::new(Pending {
            source,
            map: Arc::new(map),
            config,
            liveness,
        })),
    }
}

/// Iterator returned by [`parallel_map`]. See the module docs for the full
/// design; the only thing a caller has to know is that it yields exactly
/// what a serial `source.map(map)` would, in exactly that order.
pub(crate) struct ParallelMap<I, F> {
    state: State<I, F>,
}

enum State<I, F> {
    /// Nothing spawned yet — the whole point of the lazy start.
    Pending(Box<Pending<I, F>>),
    Running(Running),
    /// Terminal. Reached by exhausting the stream, by an upstream
    /// disconnect (producer/worker gone), or by a worker panic.
    Done,
}

struct Pending<I, F> {
    source: I,
    map: Arc<F>,
    config: PoolConfig,
    liveness: Arc<()>,
}

/// Consumer-side state once the pool is live: one output channel per
/// worker, plus the round-robin cursor that makes the merge order-exact.
struct Running {
    outputs: Vec<Receiver<Batch>>,
    cursor: usize,
    buffer: std::vec::IntoIter<Result<DirEntry>>,
}

impl Running {
    /// Next item, pulling (and blocking on) the next worker in cycle order
    /// whenever the current batch runs dry. `None` means the cycle reached a
    /// disconnected worker, i.e. the source is exhausted (or a thread died);
    /// either way there is nothing more to merge.
    fn pull(&mut self) -> Option<Result<DirEntry>> {
        loop {
            if let Some(item) = self.buffer.next() {
                return Some(item);
            }
            let batch = {
                let rx = self.outputs.get(self.cursor)?;
                rx.recv().ok()?
            };
            self.cursor = (self.cursor + 1) % self.outputs.len();
            self.buffer = batch.into_iter();
        }
    }
}

impl<I, F> Iterator for ParallelMap<I, F>
where
    I: Iterator + Send + 'static,
    I::Item: Send + 'static,
    F: Fn(I::Item) -> Result<DirEntry> + Send + Sync + 'static,
{
    type Item = Result<DirEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        if matches!(self.state, State::Pending(_)) {
            // `Done` is a safe intermediate: if the `if let` below somehow
            // did not match we would simply report end-of-stream rather
            // than panic on an unreachable branch.
            if let State::Pending(pending) = std::mem::replace(&mut self.state, State::Done) {
                self.state = State::Running(start(*pending));
            }
        }

        let item = match &mut self.state {
            State::Running(running) => running.pull(),
            _ => None,
        };

        if item.is_none() {
            // Drops `Running` — and with it every output `Receiver` — the
            // moment the stream ends, so the pool tears itself down without
            // waiting for the caller to drop the iterator.
            self.state = State::Done;
        }
        item
    }
}

/// A worker's channel ends, held by the producer until that worker is
/// actually needed. `in_rx`/`out_tx` are `take`n at spawn time; a worker
/// that never receives a chunk is never spawned at all, and the producer
/// drops its ends on exit — which the consumer observes as that worker
/// being finished.
struct Slot<T> {
    in_tx: SyncSender<Vec<T>>,
    in_rx: Option<Receiver<Vec<T>>>,
    out_tx: Option<SyncSender<Batch>>,
}

/// Create the channels, hand them to a freshly spawned producer, and return
/// the consumer-side half. Workers themselves are spawned lazily by the
/// producer (see [`dispatch`]), so listing a 10-entry directory costs one
/// worker, not [`MAX_WORKERS`] of them.
fn start<I, F>(pending: Pending<I, F>) -> Running
where
    I: Iterator + Send + 'static,
    I::Item: Send + 'static,
    F: Fn(I::Item) -> Result<DirEntry> + Send + Sync + 'static,
{
    let Pending {
        mut source,
        map,
        config,
        liveness,
    } = pending;

    // A source that fits in one chunk — nearly every real directory — is
    // mapped right here. Spawning the producer and a worker costs more than
    // the whole listing (~450 µs per spawn measured on Windows), and a
    // recursive find lists thousands of such directories back to back. A
    // full chunk may have more behind it, so it goes to the pool, first.
    let first: Vec<I::Item> = source.by_ref().take(config.chunk).collect();
    if first.len() < config.chunk {
        let mapped: Batch = first.into_iter().map(map.as_ref()).collect();
        return Running {
            outputs: Vec::new(),
            cursor: 0,
            buffer: mapped.into_iter(),
        };
    }
    let source = first.into_iter().chain(source);

    let mut outputs = Vec::with_capacity(config.workers);
    let mut slots = Vec::with_capacity(config.workers);
    for _ in 0..config.workers {
        let (in_tx, in_rx) = mpsc::sync_channel::<Vec<I::Item>>(QUEUE_DEPTH);
        let (out_tx, out_rx) = mpsc::sync_channel::<Batch>(QUEUE_DEPTH);
        outputs.push(out_rx);
        slots.push(Slot {
            in_tx,
            in_rx: Some(in_rx),
            out_tx: Some(out_tx),
        });
    }

    // `liveness` moves in whole: it is the producer's own token for the
    // thread's lifetime and the source of each worker's clone. A second
    // clone here would count the producer twice.
    thread::spawn(move || {
        produce(source, config.chunk, slots, &map, &liveness);
    });

    Running {
        outputs,
        cursor: 0,
        buffer: Vec::new().into_iter(),
    }
}

/// Producer body: slice `source` into `chunk_size` chunks and deal them
/// round-robin. Returns as soon as a dispatch fails, which means the
/// consumer is gone — the cancellation path.
fn produce<I, F>(
    source: I,
    chunk_size: usize,
    mut slots: Vec<Slot<I::Item>>,
    map: &Arc<F>,
    liveness: &Arc<()>,
) where
    I: Iterator,
    I::Item: Send + 'static,
    F: Fn(I::Item) -> Result<DirEntry> + Send + Sync + 'static,
{
    let workers = slots.len();
    if workers == 0 {
        return;
    }

    let mut chunk: Vec<I::Item> = Vec::with_capacity(chunk_size);
    let mut index = 0usize;

    for item in source {
        chunk.push(item);
        if chunk.len() >= chunk_size {
            let full = std::mem::replace(&mut chunk, Vec::with_capacity(chunk_size));
            if !dispatch(&mut slots, index % workers, full, map, liveness) {
                return;
            }
            index = index.wrapping_add(1);
        }
    }

    if !chunk.is_empty() {
        let _ = dispatch(&mut slots, index % workers, chunk, map, liveness);
    }
    // Falling out of scope drops every `in_tx` (and any `out_tx` belonging
    // to a worker that was never needed), which is what tells the workers —
    // and through them the consumer — that the source is exhausted.
}

/// Hand one chunk to worker `k`, spawning it on first use. Returns `false`
/// once that worker is gone, which only happens when the consumer has
/// dropped the stream.
fn dispatch<T, F>(
    slots: &mut [Slot<T>],
    k: usize,
    chunk: Vec<T>,
    map: &Arc<F>,
    liveness: &Arc<()>,
) -> bool
where
    T: Send + 'static,
    F: Fn(T) -> Result<DirEntry> + Send + Sync + 'static,
{
    let Some(slot) = slots.get_mut(k) else {
        return false;
    };
    if let (Some(in_rx), Some(out_tx)) = (slot.in_rx.take(), slot.out_tx.take()) {
        let worker_map = Arc::clone(map);
        let worker_liveness = Arc::clone(liveness);
        thread::spawn(move || {
            let _live = worker_liveness;
            work(&in_rx, &out_tx, worker_map.as_ref());
        });
    }
    slot.in_tx.send(chunk).is_ok()
}

/// Worker body: map every item of every chunk it is given, in order, and
/// forward the finished batch. Stops on either disconnect — an exhausted
/// input (normal end) or a vanished consumer (cancellation).
fn work<T, F>(in_rx: &Receiver<Vec<T>>, out_tx: &SyncSender<Batch>, map: &F)
where
    F: Fn(T) -> Result<DirEntry>,
{
    while let Ok(chunk) = in_rx.recv() {
        let batch: Batch = chunk.into_iter().map(map).collect();
        if out_tx.send(batch).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::VfsError;
    use crate::name::VfsName;
    use crate::provider::{FileType, Metadata};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    fn entry(name: &str) -> DirEntry {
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

    /// Poll `predicate` until true or `timeout` elapses — a bounded
    /// deadline, never a fixed sleep, so a regression fails instead of
    /// hanging CI.
    fn wait_for(mut predicate: impl FnMut() -> bool, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if predicate() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(2));
        }
    }

    const DEADLINE: Duration = Duration::from_secs(10);

    /// The central guarantee: parallelism must be invisible in the emitted
    /// order. The map deliberately makes early items SLOWER than later ones
    /// (item `i` sleeps `(n - i)` units), so any merge that yields
    /// completions as they finish would come out visibly reordered.
    #[test]
    fn parallel_map_preserves_source_order_even_when_later_items_finish_first() {
        const N: usize = 400;
        let mapped: Vec<Result<DirEntry>> = parallel_map(
            0..N,
            |i: usize| {
                if i < 8 {
                    thread::sleep(Duration::from_millis(20));
                }
                Ok(entry(&format!("f{i:04}")))
            },
            PoolConfig::with_workers(8).with_chunk(4),
            Arc::new(()),
        )
        .collect();

        let names: Vec<String> = mapped
            .into_iter()
            .map(|r| r.map(|e| e.name.display()).unwrap_or_default())
            .collect();
        let expected: Vec<String> = (0..N).map(|i| format!("f{i:04}")).collect();
        assert_eq!(names, expected, "emitted order must equal source order");
    }

    /// Per-item failures stay inline, in position, and never abort the run
    /// or get dropped: every third item errors, everything else survives.
    #[test]
    fn parallel_map_yields_per_item_errors_inline_without_aborting() {
        const N: usize = 500;
        let items: Vec<Result<DirEntry>> = parallel_map(
            0..N,
            |i: usize| {
                if i.is_multiple_of(3) {
                    Err(VfsError::Io {
                        message: format!("boom {i}"),
                    })
                } else {
                    Ok(entry(&format!("f{i:04}")))
                }
            },
            PoolConfig::with_workers(4).with_chunk(7),
            Arc::new(()),
        )
        .collect();

        assert_eq!(items.len(), N, "no item may be dropped");
        for (i, item) in items.into_iter().enumerate() {
            match (i % 3, item) {
                (0, Err(VfsError::Io { message })) => assert_eq!(message, format!("boom {i}")),
                (0, other) => panic!("item {i} should have errored, got {other:?}"),
                (_, Ok(e)) => assert_eq!(e.name.display(), format!("f{i:04}")),
                (_, other) => panic!("item {i} should have succeeded, got {other:?}"),
            }
        }
    }

    /// Cancellation: dropping the iterator mid-stream must terminate every
    /// spawned thread promptly. Proven by the liveness token's strong count
    /// returning to 1 (the test's own clone) within a bounded deadline — a
    /// leaked worker keeps its clone alive forever and fails the assertion
    /// instead of hanging the suite.
    #[test]
    fn dropping_mid_stream_terminates_every_worker_and_the_producer() {
        let liveness = Arc::new(());
        let observed = Arc::new(AtomicUsize::new(0));
        let observed_in_map = Arc::clone(&observed);

        let mut stream = parallel_map(
            0..1_000_000usize,
            move |i: usize| {
                observed_in_map.fetch_add(1, Ordering::SeqCst);
                Ok(entry(&format!("f{i:07}")))
            },
            PoolConfig::with_workers(8).with_chunk(CHUNK),
            Arc::clone(&liveness),
        );

        for _ in 0..10 {
            assert!(stream.next().is_some(), "stream must produce entries");
        }
        assert!(
            Arc::strong_count(&liveness) > 1,
            "pulling must have spawned at least one thread"
        );

        let dropped_at = Instant::now();
        drop(stream);
        assert!(
            dropped_at.elapsed() < Duration::from_secs(1),
            "dropping the stream must not block on the pool"
        );

        assert!(
            wait_for(|| Arc::strong_count(&liveness) == 1, DEADLINE),
            "pool threads leaked after the consumer dropped: {} still alive",
            Arc::strong_count(&liveness) - 1
        );

        // Nothing keeps running after teardown: the observed-item counter
        // must be stable across a real pause.
        let settled = observed.load(Ordering::SeqCst);
        thread::sleep(Duration::from_millis(50));
        assert_eq!(
            observed.load(Ordering::SeqCst),
            settled,
            "a detached worker was still mapping items after teardown"
        );
        assert!(
            settled < 1_000_000,
            "cancellation must have stopped work well short of the source"
        );
    }

    /// Nothing at all happens until the consumer pulls: constructing (and
    /// dropping) the iterator spawns no threads and touches no source item.
    #[test]
    fn constructing_the_map_spawns_nothing_until_first_pull() {
        let liveness = Arc::new(());
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_in_map = Arc::clone(&calls);

        let stream = parallel_map(
            0..1000usize,
            move |i: usize| {
                calls_in_map.fetch_add(1, Ordering::SeqCst);
                Ok(entry(&format!("f{i}")))
            },
            PoolConfig::default(),
            Arc::clone(&liveness),
        );

        assert_eq!(Arc::strong_count(&liveness), 2, "no thread may be spawned");
        assert_eq!(calls.load(Ordering::SeqCst), 0, "no item may be mapped");
        drop(stream);
        assert_eq!(Arc::strong_count(&liveness), 1);
    }

    /// A panicking `map` kills one worker. That must surface as a truncated
    /// stream, never as a hang and never as a poisoned pool — the remaining
    /// threads still have to shut down.
    #[test]
    fn a_panicking_map_ends_the_stream_without_hanging_or_leaking() {
        let liveness = Arc::new(());
        let stream = parallel_map(
            0..10_000usize,
            |i: usize| {
                assert!(i != 500, "deliberate worker panic");
                Ok(entry(&format!("f{i:05}")))
            },
            PoolConfig::with_workers(4).with_chunk(16),
            Arc::clone(&liveness),
        );

        let (tx, rx) = mpsc::channel();
        let collector = thread::spawn(move || {
            let count = stream.count();
            let _ = tx.send(count);
        });
        let count = rx
            .recv_timeout(DEADLINE)
            .map_err(|err| format!("panicking map must not hang the consumer: {err}"))
            .unwrap_or_else(|err| panic!("{err}"));
        assert!(count < 10_000, "the stream must be truncated by the panic");
        let _ = collector.join();

        assert!(
            wait_for(|| Arc::strong_count(&liveness) == 1, DEADLINE),
            "a worker panic must not leave the rest of the pool alive"
        );
    }

    /// A source smaller than one chunk is mapped on the caller's thread —
    /// listing a two-entry directory spawns nothing. A recursive find lists
    /// one small directory after another, and two spawns per directory
    /// (~450 µs each on Windows) cost ten times the walk itself.
    #[test]
    fn a_source_smaller_than_one_chunk_is_mapped_inline_without_spawning() {
        let (off_caller, map) = counting_off_caller_map();
        let names: Vec<String> = parallel_map(
            0..3usize,
            map,
            PoolConfig::with_workers(8).with_chunk(CHUNK),
            Arc::new(()),
        )
        .map(|item| item.map(|e| e.name.display()).unwrap_or_default())
        .collect();
        assert_eq!(
            off_caller.load(Ordering::SeqCst),
            0,
            "a sub-chunk source must be mapped on the caller's thread"
        );
        assert_eq!(
            names,
            ["f0", "f1", "f2"],
            "inline mapping keeps source order"
        );
    }

    /// A source of exactly one chunk cannot be told apart from a larger one
    /// without pulling past it, so it goes to the pool — and the chunk the
    /// caller already pulled must come out first, in order, exactly once.
    #[test]
    fn a_source_past_one_chunk_hands_the_pulled_chunk_to_the_pool_in_order() {
        let (off_caller, map) = counting_off_caller_map();
        let names: Vec<String> = parallel_map(
            0..10usize,
            map,
            PoolConfig::with_workers(2).with_chunk(4),
            Arc::new(()),
        )
        .map(|item| item.map(|e| e.name.display()).unwrap_or_default())
        .collect();
        assert_eq!(
            off_caller.load(Ordering::SeqCst),
            10,
            "a multi-chunk source must be mapped by the pool"
        );
        let expected: Vec<String> = (0..10).map(|i| format!("f{i}")).collect();
        assert_eq!(names, expected);
    }

    /// A map that counts the items it maps on any thread other than the
    /// test's own — a deterministic witness of where the work ran, unlike a
    /// liveness count, which a fast pool can drop back to 1 before it is read.
    fn counting_off_caller_map() -> (
        Arc<AtomicUsize>,
        impl Fn(usize) -> Result<DirEntry> + Send + Sync + 'static,
    ) {
        let caller = thread::current().id();
        let off_caller = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&off_caller);
        let map = move |i: usize| {
            if thread::current().id() != caller {
                counter.fetch_add(1, Ordering::SeqCst);
            }
            Ok(entry(&format!("f{i}")))
        };
        (off_caller, map)
    }

    #[test]
    fn detect_never_yields_a_zero_or_oversized_pool() {
        let config = PoolConfig::detect();
        assert!(config.workers >= 1);
        assert!(config.workers <= MAX_WORKERS);
        assert_eq!(config.chunk, CHUNK);
        assert_eq!(PoolConfig::with_workers(0).workers, 1);
    }

    /// Workers plus the producer never outnumber the machine's threads
    /// (bar the one-worker floor on a single-threaded machine).
    #[test]
    fn detect_leaves_a_hardware_thread_for_the_producer() {
        let threads = thread::available_parallelism().map_or(1, |n| n.get());
        let workers = PoolConfig::detect().workers;
        assert!(
            workers < threads.max(2),
            "{workers} workers + producer on {threads} threads"
        );
    }

    #[test]
    fn capped_lowers_but_never_raises_or_zeroes_the_worker_count() {
        let pool = PoolConfig::with_workers(6);
        assert_eq!(pool.capped(2).workers, 2);
        assert_eq!(pool.capped(10).workers, 6);
        assert_eq!(pool.capped(0).workers, 1);
        assert_eq!(pool.capped(2).chunk, CHUNK);
    }

    #[test]
    fn an_empty_source_yields_nothing_and_tears_down() {
        let liveness = Arc::new(());
        let collected: Vec<Result<DirEntry>> = parallel_map(
            std::iter::empty::<usize>(),
            |_: usize| Ok(entry("never")),
            PoolConfig::with_workers(4),
            Arc::clone(&liveness),
        )
        .collect();
        assert!(collected.is_empty());
        assert!(wait_for(|| Arc::strong_count(&liveness) == 1, DEADLINE));
    }
}
