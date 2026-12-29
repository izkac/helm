//! F77 diagnosis (group 1, task 1.2): an in-process micro-storm under the
//! REAL `LocalProvider` watch backend (`notify`/inotify), sampling every
//! `#[cfg(feature = "soak-diag")]` size accessor
//! ([`quickthorn_core::ListingSession::diag_sizes`]) as churn lands, and printing
//! a per-structure CSV series plus a bytes/event (or count/event) slope
//! summary.
//!
//! # Why this lives here, not in `apps/quickthorn-cli`'s `soak` harness
//!
//! The `soak watch-storm` scenario (`apps/quickthorn-cli/src/soak/watch_storm.rs`)
//! is the ground-truth full-profile measurement (RSS growth) — see its
//! doc comment and the `f77-watch-retention-bounded` design doc. This file
//! is a DIFFERENT tool: it names WHICH structure(s) inside the pipeline
//! account for that growth, using dev/test-only accessors that scenario
//! cannot reach (they do not exist in a production/soak-CLI build).
//! `TestClock` determinism is deliberately NOT used — `SystemClock` and
//! real wall-clock pacing, because the debounce backstop's timing behavior
//! (`WATCH_MAX_BATCH_AGE`) is part of what is under measurement here.
//!
//! # Running it
//!
//! Both scale points are `#[ignore]`d (they drive real filesystem churn and
//! take real wall-clock time — not part of the routine green suite):
//!
//! ```text
//! cargo test -p quickthorn-core --features soak-diag --test diag_watch_retention \
//!     -- --ignored --nocapture
//! ```
//!
//! `--features soak-diag` is required, not optional: without it, none of
//! the `diag_*` accessors this file calls even exist in the compiled
//! `quickthorn-core`/`quickthorn-vfs` libraries (see `ListingTable::diag_sizes`'s doc
//! comment on the zero-cost argument), so the file will not compile without
//! that feature at all — this is deliberate, not an oversight, per the
//! group-1 brief's "NOTHING on the default production path" constraint.

#![cfg(feature = "soak-diag")]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use quickthorn_core::{Clock, DiagSizes, ListingSession, SystemClock};
use quickthorn_vfs::{LocalProvider, VPath, VfsProvider};

/// How many distinct file "slots" the churn writer cycles create/modify/
/// rename/delete through — mirrors `apps/quickthorn-cli/src/soak/watch_storm.rs`'s
/// `DEFAULT_BOUNDED_SET_SIZE`, the same bounded-churn shape F77 was measured
/// against.
const BOUNDED_SET_SIZE: usize = 200;

/// Sampling cadence for the printed series. Coarse on purpose: every
/// `diag_sizes` field that matters here is a true high-water-mark counter
/// (`fetch_max`, updated at the moment of the event, not inferred from
/// sampling), so a coarse cadence loses none of the peaks — it only trades
/// off how many rows the printed series has. 10ms keeps a 20k/100k-event run
/// to a few hundred/thousand rows instead of driving `diag_sizes` (which
/// takes the table lock) once per churn op.
const SAMPLE_INTERVAL: Duration = Duration::from_millis(10);

/// Real filesystem operation, cycled per slot: create -> modify -> rename ->
/// delete -> (back to create) — identical shape to `watch_storm.rs`'s
/// `churn_op`, kept independent (this crate cannot depend on `quickthorn-cli`).
fn churn_op(dir: &Path, slot: usize, phase: u8) -> std::io::Result<()> {
    let name = dir.join(format!("f{slot}"));
    let renamed = dir.join(format!("f{slot}.ren"));
    match phase {
        0 => std::fs::write(&name, b"churn"),
        1 => std::fs::write(&name, b"churn-modified"),
        2 => std::fs::rename(&name, &renamed),
        _ => std::fs::remove_file(&renamed),
    }
}

/// One row of the printed diagnosis series.
struct Sample {
    elapsed_ms: u128,
    ops: u64,
    sizes: DiagSizes,
}

fn print_csv_header() {
    println!(
        "elapsed_ms,ops,table_live_count,table_slot_count,table_free_list_len,\
         table_approx_bytes,errors_count,pending_batch_peak_len,folded_batch_peak_len,\
         watch_channel_depth,watch_channel_peak"
    );
}

fn print_csv_row(s: &Sample) {
    println!(
        "{},{},{},{},{},{},{},{},{},{},{}",
        s.elapsed_ms,
        s.ops,
        s.sizes.table.live_count,
        s.sizes.table.slot_count,
        s.sizes.table.free_list_len,
        s.sizes.table.approx_bytes,
        s.sizes.errors_count,
        s.sizes.pending_batch_peak_len,
        s.sizes.folded_batch_peak_len,
        s.sizes.watch_channel_depth,
        s.sizes.watch_channel_peak,
    );
}

/// Drive `n_events` real churn operations over a [`BOUNDED_SET_SIZE`]-slot
/// set against a real `LocalProvider` watch, sampling every
/// [`DiagSizes`] field on [`SAMPLE_INTERVAL`], and printing the CSV series
/// plus a slope summary (`label` tags the printed output — this function is
/// called at two scales by the tests below).
///
/// Unpaced (the churn writer issues ops as fast as the host allows): the
/// point of this harness is to expose which structure(s) grow with
/// cumulative event count, and an unpaced writer reaches both N-event scale
/// points in a few seconds on tmpfs/ordinary disk, without needing the
/// production pacer's token-bucket machinery (that machinery exists to hit
/// a literal target rate for the full soak scenario's own budget
/// calibration — irrelevant here).
fn run_harness(n_events: u64, label: &str) -> DiagSizes {
    let root = tempfile::tempdir().expect("tempdir");
    let churn_dir = root.path().to_path_buf();

    let provider: Arc<dyn VfsProvider + Send + Sync> =
        Arc::new(LocalProvider::new(churn_dir.clone()));
    let watch_path = VPath::parse("/").expect("root path parses");

    // Up-front watcher-init probe (same shape as watch_storm.rs) — fail
    // loudly rather than silently measuring a session with no live watch.
    provider
        .watch(&watch_path)
        .unwrap_or_else(|err| panic!("[{label}] watch backend failed to initialise: {err}"));

    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let session = ListingSession::open_with_watch(Arc::clone(&provider), watch_path, clock)
        .unwrap_or_else(|err| panic!("[{label}] failed to open watch-driven session: {err}"));

    let stop = Arc::new(AtomicBool::new(false));
    let ops = Arc::new(AtomicU64::new(0));
    let writer = spawn_unpaced_churn_writer(
        churn_dir,
        BOUNDED_SET_SIZE,
        n_events,
        Arc::clone(&stop),
        Arc::clone(&ops),
    );

    println!("\n# F77 diagnosis harness — {label} (target {n_events} events)");
    print_csv_header();

    let start = Instant::now();
    let mut samples: Vec<Sample> = Vec::new();
    loop {
        thread::sleep(SAMPLE_INTERVAL);
        let ops_now = ops.load(Ordering::Relaxed);
        let sample = Sample {
            elapsed_ms: start.elapsed().as_millis(),
            ops: ops_now,
            sizes: session.diag_sizes(),
        };
        print_csv_row(&sample);
        samples.push(sample);
        if ops_now >= n_events {
            break;
        }
    }
    stop.store(true, Ordering::Relaxed);
    writer.join().expect("churn writer thread panicked");

    // Let any still-open debounce window (and WATCH_MAX_BATCH_AGE backstop)
    // flush before the final sample — matches the liveness-grace shape
    // `watch_storm.rs` uses, generously (10x WATCH_MAX_BATCH_AGE's 400ms) so
    // a slow host still settles before this reads the final state.
    thread::sleep(Duration::from_millis(4_000));
    let final_ops = ops.load(Ordering::Relaxed);
    let final_sizes = session.diag_sizes();
    let final_sample = Sample {
        elapsed_ms: start.elapsed().as_millis(),
        ops: final_ops,
        sizes: final_sizes,
    };
    print_csv_row(&final_sample);
    samples.push(final_sample);

    let first = samples.first().expect("at least one sample");
    let last = samples.last().expect("at least one sample");
    let n = (last.ops.saturating_sub(first.ops)).max(1) as f64;

    println!("# [{label}] slope summary (Δ over {n} driven ops between first and last sample):");
    println!(
        "#   table.approx_bytes         : {:>10} -> {:>10}  (Δ {:>10}, {:>8.4} bytes/event)",
        first.sizes.table.approx_bytes,
        last.sizes.table.approx_bytes,
        last.sizes.table.approx_bytes as i64 - first.sizes.table.approx_bytes as i64,
        (last.sizes.table.approx_bytes as f64 - first.sizes.table.approx_bytes as f64) / n
    );
    println!(
        "#   table.slot_count            : {:>10} -> {:>10}  (Δ {:>10}, {:>8.4} slots/event)",
        first.sizes.table.slot_count,
        last.sizes.table.slot_count,
        last.sizes.table.slot_count as i64 - first.sizes.table.slot_count as i64,
        (last.sizes.table.slot_count as f64 - first.sizes.table.slot_count as f64) / n
    );
    println!(
        "#   pending_batch_peak_len      : {:>10} -> {:>10}  (Δ {:>10}, {:>8.4} events/event)",
        first.sizes.pending_batch_peak_len,
        last.sizes.pending_batch_peak_len,
        last.sizes.pending_batch_peak_len as i64 - first.sizes.pending_batch_peak_len as i64,
        (last.sizes.pending_batch_peak_len as f64 - first.sizes.pending_batch_peak_len as f64) / n
    );
    println!(
        "#   folded_batch_peak_len       : {:>10} -> {:>10}  (Δ {:>10}, {:>8.4} events/event)",
        first.sizes.folded_batch_peak_len,
        last.sizes.folded_batch_peak_len,
        last.sizes.folded_batch_peak_len as i64 - first.sizes.folded_batch_peak_len as i64,
        (last.sizes.folded_batch_peak_len as f64 - first.sizes.folded_batch_peak_len as f64) / n
    );
    println!(
        "#   watch_channel_peak (COUNT)  : {:>10} -> {:>10}  (Δ {:>10}, {:>8.4} events/event)",
        first.sizes.watch_channel_peak,
        last.sizes.watch_channel_peak,
        last.sizes.watch_channel_peak - first.sizes.watch_channel_peak,
        (last.sizes.watch_channel_peak - first.sizes.watch_channel_peak) as f64 / n
    );
    println!(
        "#   watch_channel_depth (final) : {}  (events still buffered, undrained, at the end)",
        last.sizes.watch_channel_depth
    );
    println!(
        "#   errors_count                : {:>10} -> {:>10}",
        first.sizes.errors_count, last.sizes.errors_count
    );
    println!(
        "#   size_of::<quickthorn_vfs::WatchEvent> (stack part only, excludes VPath heap) = {} bytes",
        std::mem::size_of::<quickthorn_vfs::WatchEvent>()
    );

    last.sizes
}

/// Unpaced churn writer: issues [`churn_op`] over `set_size` slots as fast
/// as the host allows, stopping at `target_ops` or when `stop` is set
/// (whichever comes first) — the harness's own event-count budget, not
/// production's rate-target pacer.
fn spawn_unpaced_churn_writer(
    dir: PathBuf,
    set_size: usize,
    target_ops: u64,
    stop: Arc<AtomicBool>,
    ops: Arc<AtomicU64>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut phase = vec![0u8; set_size.max(1)];
        let mut slot = 0usize;
        while !stop.load(Ordering::Relaxed) && ops.load(Ordering::Relaxed) < target_ops {
            let i = slot % set_size.max(1);
            churn_op(&dir, i, phase[i]).unwrap_or_else(|err| {
                panic!("churn op (slot {i}, phase {}) failed: {err}", phase[i])
            });
            phase[i] = (phase[i] + 1) % 4;
            ops.fetch_add(1, Ordering::Relaxed);
            slot = slot.wrapping_add(1);
        }
    })
}

/// Scale point 1: 20,000 events.
#[test]
#[ignore = "drives real filesystem churn against the real notify/inotify backend; run explicitly"]
fn diag_watch_retention_20k() {
    run_harness(20_000, "20k");
}

/// Scale point 2: 100,000 events.
#[test]
#[ignore = "drives real filesystem churn against the real notify/inotify backend; run explicitly"]
fn diag_watch_retention_100k() {
    run_harness(100_000, "100k");
}
