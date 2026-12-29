//! Criterion benches for the three Phase-1 budget operations
//! (docs/ARCHITECTURE.md §3), plus one unbudgeted line the group-7 fix
//! round added to keep filtered enumeration visible:
//!
//! | bench id           | measures                                                    | §3 budget |
//! |---------------------|-------------------------------------------------------------|-----------|
//! | `enumerate`         | `ListingSession::open` -> enumeration complete, 100k entries | 150 ms    |
//! | `enumerate-filtered`| the same enumeration with a filter active throughout         | none      |
//! | `re-sort`           | one `SetSort` dispatch on the fully-enumerated 100k table    | 50 ms     |
//! | `filter-keystroke`  | one `SetFilter` dispatch on the fully-enumerated 100k table  | 30 ms     |
//!
//! # Calibration instrument, not the gate
//!
//! These are the *calibration* instrument: tasks 7.6/8.3 record their numbers on
//! reference hardware in `docs/benchmarks.md`. `quickthorn-cli bench --check`
//! (`apps/quickthorn-cli/src/lib.rs`'s `run_bench`) is the *gate* CI runs on every
//! build, scaled by `QUICKTHORN_BENCH_MULTIPLIER`. Both measure the exact same
//! three BUDGETED operations at the exact same boundaries — this file was written by
//! reading `run_bench` first and copying its measurement boundaries and
//! anti-degenerate choices line for line, down to the hybrid spin-then-sleep
//! completion poll ([`wait_for_complete`]). If the two instruments ever
//! disagree materially, the boundaries have drifted apart and that is a bug
//! in one of them, not a discrepancy to paper over.
//!
//! What the two do NOT share is aggregation, deliberately: Criterion runs its
//! own sampling and reports a distribution, whereas the gate reports the
//! minimum of `BENCH_CHECK_SAMPLES` runs. That is a difference in how many
//! identical measurements are summarized and how, not in what is measured.
//!
//! # Sample size
//!
//! [`SAMPLE_SIZE`] (20, Criterion's floor is 10) applies to every
//! `bench_function` via one shared `BenchmarkGroup`. Rationale: the
//! `enumerate` bench's own per-iteration cost is budgeted at 150 ms *warm*,
//! and real (non-budget-meeting) hardware or a debug-ish build can run
//! several times slower — at Criterion's default sample size (100) that one
//! bench function alone could cost tens of seconds, and `cargo bench`
//! without a narrowed target runs every bench in the workspace. 20 samples
//! is still comfortably above Criterion's own floor (it refuses fewer than
//! 10) and enough to see a stable mean/variance at this fixture scale,
//! keeping a full `cargo bench -p quickthorn-core` run in the tens-of-seconds
//! range rather than minutes.
//!
//! # Fixture
//!
//! One 100k-entry stress tree ([`quickthorn_testkit::materialize_stress_tree`]) is
//! materialized ONCE, outside every timed closure, and reused by every
//! bench function — never rebuilt per-iteration (that would turn a
//! microseconds-to-milliseconds measurement into a multi-second one, tree
//! generation dominating everything it's supposed to measure).

#![allow(clippy::expect_used)]
// This bench binary is not `#[cfg(test)]` code, so `clippy.toml`'s
// `allow-expect-in-tests` doesn't cover it, and the workspace lints
// (`[lints] clippy.expect_used = "deny"`) would otherwise fire on every
// `.expect(...)` below. Criterion's `Bencher::iter*` closures have no way to
// propagate a `Result` out to a caller, so panicking on setup/dispatch
// failure (via `.expect`, with a message naming what failed) is the only
// option here — the same rationale `#[test]` code gets, just spelled out
// explicitly since this file falls outside that exemption.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use criterion::{criterion_group, criterion_main, BatchSize, Criterion};

use quickthorn_core::{ListingSession, SortDirection, SortKey};
use quickthorn_vfs::{MountTable, VPath, VfsProvider};

/// Sample size shared by every `bench_function` in the `listing` group — see
/// the module doc comment's "Sample size" section for the rationale.
const SAMPLE_SIZE: usize = 20;

/// Canonical Phase-1 stress-tree scale (docs/ARCHITECTURE.md §3) — matches
/// `quickthorn-cli bench`'s default `--entries` exactly, so both instruments
/// measure the same shape and size of input.
const ENTRIES: usize = 100_000;

/// Effective stress-tree entry count: [`ENTRIES`] unless overridden by
/// `QUICKTHORN_BENCH_STRESS_ENTRIES` (parsed as `usize`; any unset/invalid value
/// falls back to the canonical default). A local-iteration escape hatch
/// only — mirrors `quickthorn-cli bench --entries`'s own documented rationale
/// ("a testing/exploration knob for fast iteration on a small tree, not a
/// way to weaken the budget gate"): this crate has no CI-facing budget gate
/// of its own (that's `quickthorn-cli bench --check`, which always uses its own
/// hardcoded 100k default regardless of this variable), so there is nothing
/// here for the override to weaken — it exists purely so a slow-I/O dev
/// machine or CI runner can smoke-test the full statistical measurement
/// path in seconds instead of minutes.
fn entries() -> usize {
    std::env::var("QUICKTHORN_BENCH_STRESS_ENTRIES")
        .ok()
        .and_then(|raw| raw.parse().ok())
        .unwrap_or(ENTRIES)
}

/// Filter pattern matching exactly the first stress-tree entry's name (see
/// `materialize_stress_tree`'s `stress_{i:06}.dat` naming) — copied verbatim
/// from `run_bench`'s doc comment: a genuine subset match (1 of `ENTRIES`)
/// rather than a pattern that happens to match everything, so this exercises
/// the same narrowing work a real type-to-filter keystroke would.
const FILTER_PATTERN: &str = "stress_000000";

/// Resolve `dir` to its [`VfsProvider`]/[`VPath`] exactly like
/// `apps/quickthorn-cli/src/lib.rs`'s private `resolve_local_path`: canonicalize,
/// convert to a `VPath`, resolve through the platform `MountTable`.
/// Duplicated here rather than imported — `resolve_local_path` is a private
/// helper of the `quickthorn-cli` *binary* crate, not a reusable library export,
/// and a quickthorn-core bench cannot depend on an application crate.
fn resolve(dir: &Path) -> (Arc<dyn VfsProvider + Send + Sync>, VPath) {
    let canonical = dir.canonicalize().expect("canonicalize tempdir");
    let vpath = VPath::from_os_path(&canonical).expect("tempdir path must convert to VPath");
    MountTable::platform_local()
        .resolve(&vpath)
        .expect("tempdir must resolve under the platform mount table")
}

/// The 100k-entry stress tree plus the resolved provider/path pointing at
/// it — built ONCE per `cargo bench` process (see module docs), reused by
/// every bench function below.
struct Fixture {
    // Kept alive for the fixture's whole lifetime — dropping it would delete
    // the stress tree out from under every session still opening against
    // `path`. Never read directly, hence the leading underscore.
    _dir: tempfile::TempDir,
    provider: Arc<dyn VfsProvider + Send + Sync>,
    path: VPath,
}

impl Fixture {
    fn build() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        quickthorn_testkit::materialize_stress_tree(dir.path(), entries())
            .expect("materialize_stress_tree must succeed");
        let (provider, path) = resolve(dir.path());
        Self {
            _dir: dir,
            provider,
            path,
        }
    }

    fn open_session(&self) -> ListingSession {
        ListingSession::open(Arc::clone(&self.provider), self.path.clone())
            .expect("ListingSession::open must succeed against the stress-tree fixture")
    }
}

/// Initial busy-spin window, then sleep granularity — copied verbatim from
/// `apps/quickthorn-cli/src/lib.rs`'s `WAIT_SPIN_WINDOW`/`WAIT_SLEEP_TICK`
/// (duplicated rather than imported for the same reason [`resolve`] is: those
/// are private items of the `quickthorn-cli` *binary* crate, and a quickthorn-core bench
/// cannot depend on an application crate). See [`wait_for_complete`].
const WAIT_SPIN_WINDOW: Duration = Duration::from_millis(2);
const WAIT_SLEEP_TICK: Duration = Duration::from_millis(1);

/// Poll [`ListingSession::is_complete`] to completion, using the SAME hybrid
/// spin-then-sleep regime as `run_bench`'s `wait_for_session_complete`.
///
/// Final-review finding 5: this used to busy-spin on `yield_now()` for the
/// whole wait, while the gate used the hybrid poll — which contradicted this
/// file's own claim that both instruments measure "at the exact same
/// boundaries … copied line for line", and, worse, changed what was being
/// measured: `enumerate` waits on a parallel `lstat` pool, so on a 2-core
/// runner a spinning waiter steals a core from the very work it is timing.
/// The hybrid poll matches the gate and leaves the pool alone.
///
/// The one deliberate difference remains the absence of a timeout: a hung
/// enumeration would hang this bench process, but Criterion benches run
/// interactively or under CI's own outer timeout, and a `Result`-returning
/// waiter cannot be threaded through Criterion's `iter*` closures anyway.
fn wait_for_complete(session: &ListingSession) {
    let spin_until = Instant::now() + WAIT_SPIN_WINDOW;
    while !session.is_complete() {
        if Instant::now() < spin_until {
            std::thread::yield_now();
        } else {
            std::thread::sleep(WAIT_SLEEP_TICK);
        }
    }
}

fn bench_listing(c: &mut Criterion) {
    let fixture = Fixture::build();

    // Untimed warm-up pass, same as `run_bench`: budgets are "warm" (§3), so
    // prime the OS cache before ANY timed enumeration below runs.
    wait_for_complete(&fixture.open_session());

    let mut group = c.benchmark_group("listing");
    group.sample_size(SAMPLE_SIZE);

    // -- enumerate: ListingSession::open -> enumeration complete ---------
    //
    // Each iteration opens a brand-new session against the (already warm)
    // fixture directory and waits for it to finish — exactly the
    // `enumerate_start = Instant::now(); ListingSession::open(..); wait_for_
    // session_complete(..);` window `run_bench` times. `iter_batched` with a
    // no-op setup keeps Criterion's per-iteration bookkeeping consistent
    // with the other two bench functions below, even though there's no real
    // per-iteration setup to exclude here.
    group.bench_function("enumerate", |b| {
        b.iter_batched(
            || (),
            |()| wait_for_complete(&fixture.open_session()),
            BatchSize::SmallInput,
        );
    });

    // -- enumerate-filtered: the same enumeration with a filter ACTIVE ----
    //
    // Added by the group-7 fix round, whose Major finding was invisible to
    // every other line here: `filter-keystroke` measures one filter pass
    // over an already-settled table, and `enumerate` never has a filter
    // active, so a filter re-derived from the whole accumulated view on
    // every landed batch — quadratic in the entry count — showed up in
    // neither. This is the shape a user typing into a filter box while a
    // large directory loads produces, and it is a first-class supported
    // path (`ListingSession::set_filter` during enumeration).
    //
    // `"dat"` matches EVERY stress-tree name, unlike `FILTER_PATTERN`'s
    // deliberate 1-of-n above: the cost being watched here is per view
    // entry scanned, not per surviving entry, and a pattern matching
    // everything also maximizes the incremental splice's own work — worst
    // case on both halves.
    //
    // Note this is the calibration instrument, not the gate: the CI-visible
    // regression test for this property is quickthorn-core's
    // `filtered_enumeration_scaling`, which COUNTS per-entry filter
    // evaluations (n, not n²/2B) and so fails deterministically on a loaded
    // runner where a timing threshold could not.
    group.bench_function("enumerate-filtered", |b| {
        b.iter_batched(
            || (),
            |()| {
                let session = fixture.open_session();
                session.set_filter("dat");
                wait_for_complete(&session);
            },
            BatchSize::SmallInput,
        );
    });

    // One fully-enumerated session, built once (outside every timed
    // closure), shared by both `re-sort` and `filter-keystroke` below —
    // "measure the dispatch against an already-enumerated session, not
    // enumeration+dispatch".
    let session = fixture.open_session();
    wait_for_complete(&session);

    // -- re-sort: one SetSort dispatch on the fully-enumerated table -----
    //
    // Name/Desc, not Ext/Size/Mtime — copied from `run_bench`'s rationale:
    // `materialize_stress_tree`'s fixture is uniform in size (0 bytes) and
    // extension (`.dat`), so sorting by either would tie-break straight back
    // to name-ascending, i.e. the *current* default order — an
    // anti-no-op violation in disguise. Reversing the one column that
    // actually varies (name) guarantees a genuinely different final order.
    //
    // Plain `iter`, not `iter_batched`: `ListingTable::set_sort` (via
    // `rebuild_view`) always rebuilds `view` from `columns.occupied` in
    // ascending-EntryId (insertion) order before sorting, regardless of the
    // table's current order — so repeating the identical `SetSort{Name,
    // Desc}` dispatch on the same live session does the exact same amount
    // of real work on every iteration; there is no stateful shortcut here to
    // reset between iterations, unlike `filter-keystroke` below.
    // Group 7 moved `quickthorn_core::dispatch::handle_command` onto a
    // `Workspace` (its `Command::SetSort` arm now needs `tab`/pane context
    // this bare-session bench has none of); calling `session.set_sort`
    // directly measures the identical work `handle_command`'s `SetSort` arm
    // does (it is nothing more than this same call), so the boundary this
    // bench claims to share with `quickthorn-cli bench` is unchanged — see that
    // command's `measure_bench_sample` for the same reasoning.
    group.bench_function("re-sort", |b| {
        b.iter(|| {
            session.set_sort(SortKey::Name, SortDirection::Desc);
        });
    });

    // -- filter-keystroke: one SetFilter dispatch on the enumerated table -
    //
    // `iter_batched`, NOT plain `iter`: `ListingTable::set_filter` has an
    // "incremental narrowing" fast path (source = the current filtered
    // subset, not the full view) whenever the new pattern extends the
    // previous one — which repeating this exact call would trigger from the
    // SECOND iteration onward (each iteration would filter an already
    // ~1-entry subset instead of the full 100k-entry view), silently
    // degenerating into something much cheaper than the one real dispatch
    // `run_bench` measures. The untimed `iter_batched` setup calls
    // `clear_filter()` (an O(1) reset — see `ListingTable::clear_filter`)
    // before every iteration so each timed `SetFilter` dispatch always takes
    // the full-view path, exactly like `run_bench`'s single one-shot call.
    //
    // `BatchSize::PerIteration`, NOT `SmallInput` (fix-round finding 1 —
    // this WAS `SmallInput` and it was wrong): Criterion's `iter_batched`
    // batches its setup/routine pairs whenever `iters_per_batch(iters) > 1`
    // (`SmallInput` picks `(iters + 9) / 10`, i.e. up to hundreds or
    // thousands of pairs per batch at this bench's iteration counts) — and
    // for a batch of size N it runs ALL N setup closures first (collecting
    // their outputs into a `Vec`), THEN times running all N routine calls
    // back to back (`criterion::Bencher::iter_batched`, the `batch_size !=
    // 1` branch). So `clear_filter()` only ever runs once per batch, not
    // once per routine call: iteration 1 of each batch dispatches against a
    // genuinely-cleared, full 100k-entry table (correct), but iterations
    // 2..N dispatch the SAME `SetFilter{FILTER_PATTERN}` against a table
    // ALREADY narrowed to ~1 entry by iteration 1 — `starts_with` on an
    // identical pattern trivially holds, so every one of those hits the
    // incremental-narrowing fast path over an ~1-entry source instead of the
    // full view, exactly the degenerate case this bench's own doc comment
    // above claims to prevent. Averaged over a whole batch this reported
    // ~1.0–1.8 µs — about 1000x cheaper than the ~5.7 ms
    // `quickthorn-cli bench --entries 100000` measures for the identical
    // dispatch, and a benchmark that reports a number 1000x too good is
    // worse than no benchmark.
    //
    // `BatchSize::PerIteration` forces `iters_per_batch` to return exactly
    // `1`, which routes `iter_batched` through its OTHER branch: `setup();
    // time(routine(input));` strictly alternated, once per iteration, no
    // batching. That makes `clear_filter()` run immediately before every
    // single timed `SetFilter` dispatch, so every iteration — not just the
    // first of each batch — takes the full-view path. The measured cost of
    // the extra per-iteration `Bencher` bookkeeping this adds (one more
    // `Instant`-adjacent call pair per iteration, versus one per ~hundreds
    // under `SmallInput`) is negligible next to a millisecond-scale
    // full-table filter dispatch, so it does not distort the number the way
    // the batching bug did.
    group.bench_function("filter-keystroke", |b| {
        b.iter_batched(
            || session.clear_filter(),
            |()| {
                session.set_filter(FILTER_PATTERN);
            },
            BatchSize::PerIteration,
        );
    });

    group.finish();
}

criterion_group!(benches, bench_listing);
criterion_main!(benches);
