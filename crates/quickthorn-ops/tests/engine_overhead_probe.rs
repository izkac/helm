//! F9 investigation probe (kept, `#[ignore]`d): why eight parallel workers
//! give the copy engine less than 2x throughput on small files.
//!
//! Five manual measurements, each printing markdown table rows:
//!
//! - `null_engine_matrix` — the engine over a provider whose copies cost
//!   nothing (`NullVfs`): items/s by N, width, journal, event sink, and a
//!   production-shaped `MountedProvider` + provider identity variant.
//! - `null_engine_cost` — the same provider with a simulated per-item cost
//!   (busy wait), with and without stragglers, against the ideal
//!   work-conserving time.
//! - `local_engine_matrix` — the engine over the real `LocalProvider`
//!   (width capped by a delegating wrapper) next to `std::fs::copy` x1/x8.
//! - `local_publish_steps` — `LocalProvider::fast_copy` (no-replace, as the
//!   engine calls it, and replacing) from 1 and 8 threads against hand-built
//!   replicas of its steps, with a per-step time split (Windows only).
//! - `copy_size_cutover` — per file size, `CopyFileExW` into a staging file
//!   against a plain read + write into it (both then no-replace renamed), and
//!   `LocalProvider::fast_copy` itself, from 1 and 8 threads: the basis of
//!   `SMALL_FILE_READ_WRITE_MAX_BYTES` (Windows only).
//! - `journal_fsync_cost` — what one `sync_data` of a journal-sized append
//!   costs on the probe volume.
//!
//! Run all in release (from the repo root):
//! `CARGO_PROFILE_RELEASE_DEBUG=line-tables-only cargo test --release -p quickthorn-ops --test engine_overhead_probe -- --ignored --nocapture --test-threads=1`
//!
//! Knobs: `PROBE_ROOT` (default `S:\quickthorn-f9-probe` on Windows, a temp dir
//! elsewhere; removed before and after each test), `PROBE_N` (local file
//! count, default 5000; `copy_size_cutover` caps it per size), `PROBE_REPS`
//! (repeats, default 3), `PROBE_FILE_SIZE` (bytes per seeded file for the
//! real-provider measurements, default 5000), `PROBE_PRODUCTION` (set: `local_engine_matrix` runs
//! only the production shape — journal on, `MountedProvider` + identity — at
//! widths 1/2/4/8, next to `std::fs::copy`).
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::print_stderr,
    clippy::cast_precision_loss,
    clippy::too_many_lines
)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use quickthorn_ops::{ConflictPolicy, Engine, JobEvent, JobRequest, JobSpec, JobState, Journal};
use quickthorn_vfs::{
    Capabilities, DirEntry, FastCopyMechanism, FastCopyOptions, FastCopyProgress, FastCopyReport,
    FileType, ListOptions, ListingStream, LocalProvider, Metadata, MountTable, MountedProvider,
    ReadHandle, StagingTag, VPath, VfsError, VfsProvider, WriteHandle, WriteOptions,
};

const FILE_SIZE: usize = 5000;

/// Bytes per seeded file for the real-provider measurements: `PROBE_FILE_SIZE`
/// or [`FILE_SIZE`].
fn local_file_size() -> usize {
    env_usize("PROBE_FILE_SIZE", FILE_SIZE)
}

type Provider = Arc<dyn VfsProvider + Send + Sync>;

// ------------------------------------------------------------ helpers ---

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .map(|v| v.parse().expect("positive integer"))
        .unwrap_or(default)
}

fn probe_root() -> PathBuf {
    if let Ok(root) = std::env::var("PROBE_ROOT") {
        return PathBuf::from(root);
    }
    if cfg!(windows) {
        PathBuf::from("S:\\quickthorn-f9-probe")
    } else {
        std::env::temp_dir().join("quickthorn-f9-probe")
    }
}

/// Removes the probe tree on drop, even when an assertion fails mid-run.
struct Cleanup(PathBuf);
impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fresh_root() -> Cleanup {
    let root = probe_root();
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    Cleanup(root)
}

fn file_name(i: usize) -> String {
    format!("f{i:07}.txt")
}

fn sources(n: usize) -> Vec<VPath> {
    (0..n)
        .map(|i| VPath::parse(&format!("/src/{}", file_name(i))).unwrap())
        .collect()
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

fn spin(d: Duration) {
    if d.is_zero() {
        return;
    }
    let t = Instant::now();
    while t.elapsed() < d {
        std::hint::spin_loop();
    }
}

fn not_found(path: &VPath) -> VfsError {
    VfsError::NotFound {
        path: path.display(),
    }
}

fn file_meta(size: u64) -> Metadata {
    Metadata {
        attributes: Default::default(),
        object_identity: None,
        file_type: FileType::File,
        is_hidden: false,
        size,
        mtime: None,
        extras: None,
    }
}

fn dir_meta() -> Metadata {
    Metadata {
        attributes: Default::default(),
        object_identity: None,
        file_type: FileType::Dir,
        is_hidden: false,
        size: 0,
        mtime: None,
        extras: None,
    }
}

// ------------------------------------------------------------ NullVfs ---

/// Simulated per-copy cost: `base` for every item, `slow` instead for every
/// `slow_every`-th item (0 = none).
#[derive(Clone, Copy, Default)]
struct Cost {
    base: Duration,
    slow_every: usize,
    slow: Duration,
}

/// `/src` holds N files, `/dst` is an empty directory; `fast_copy` succeeds
/// after the simulated cost and stores nothing. Thread-safe, lock-free.
struct NullVfs {
    entries: Vec<DirEntry>,
    width: usize,
    cost: Cost,
    copies: AtomicU64,
}

impl NullVfs {
    fn new(n: usize, width: usize, cost: Cost) -> Self {
        let entries = (0..n)
            .map(|i| DirEntry {
                name: file_name(i).into(),
                metadata: file_meta(FILE_SIZE as u64),
            })
            .collect();
        Self {
            entries,
            width,
            cost,
            copies: AtomicU64::new(0),
        }
    }
}

impl VfsProvider for NullVfs {
    fn parallel_items(&self) -> usize {
        self.width
    }

    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
        let segs = path.segments();
        match segs.len() {
            0 => Ok(dir_meta()),
            1 if segs[0].as_os_str() == "src" || segs[0].as_os_str() == "dst" => Ok(dir_meta()),
            2 if segs[0].as_os_str() == "src" => Ok(file_meta(FILE_SIZE as u64)),
            _ => Err(not_found(path)),
        }
    }

    fn list(&self, path: &VPath, _opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
        match path.display().as_str() {
            "/src" => Ok(ListingStream::from_entries(self.entries.clone())),
            "/dst" | "/" => Ok(ListingStream::from_entries(Vec::new())),
            _ => Err(not_found(path)),
        }
    }

    fn fast_copy(
        &self,
        source: &VPath,
        _dest: &VPath,
        _opts: FastCopyOptions,
        on_segment: &mut dyn FnMut(FastCopyProgress) -> bool,
    ) -> quickthorn_vfs::Result<FastCopyReport> {
        let cost = self.cost;
        if !cost.base.is_zero() || !cost.slow.is_zero() {
            let name = source
                .segments()
                .last()
                .unwrap()
                .as_os_str()
                .to_string_lossy();
            let index: usize = name[1..8].parse().unwrap();
            if cost.slow_every > 0 && index % cost.slow_every == cost.slow_every - 1 {
                spin(cost.slow);
            } else {
                spin(cost.base);
            }
        }
        if !on_segment(FastCopyProgress {
            bytes_copied: FILE_SIZE as u64,
        }) {
            return Err(VfsError::Other {
                message: "interrupted".into(),
            });
        }
        self.copies.fetch_add(1, Ordering::Relaxed);
        Ok(FastCopyReport {
            bytes_copied: FILE_SIZE as u64,
            mechanism: FastCopyMechanism::Unspecified,
            proof: None,
        })
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            list: true,
            metadata: true,
            read: true,
            write: true,
            mkdir: true,
            atomic_publish: true,
            fast_copy: true,
            ..Capabilities::default()
        }
    }
}

// ----------------------------------------------------------- WidthCap ---

/// Delegates the copy path to `inner`, reporting at most `cap` parallel items.
struct WidthCap {
    inner: Provider,
    cap: usize,
}

impl VfsProvider for WidthCap {
    fn stable_undo_identity(&self) -> Option<String> {
        self.inner.stable_undo_identity()
    }
    fn kind(&self) -> quickthorn_vfs::ProviderKind {
        self.inner.kind()
    }
    fn parallel_items(&self) -> usize {
        self.inner.parallel_items().min(self.cap)
    }
    fn list(&self, path: &VPath, opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
        self.inner.list(path, opts)
    }
    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
        self.inner.metadata(path)
    }
    fn read(&self, path: &VPath) -> quickthorn_vfs::Result<ReadHandle> {
        self.inner.read(path)
    }
    fn write(&self, path: &VPath, opts: WriteOptions) -> quickthorn_vfs::Result<WriteHandle> {
        self.inner.write(path, opts)
    }
    fn discard_incomplete(&self, dest: &VPath, tag: &StagingTag) -> quickthorn_vfs::Result<()> {
        self.inner.discard_incomplete(dest, tag)
    }
    fn fast_copy(
        &self,
        source: &VPath,
        dest: &VPath,
        opts: FastCopyOptions,
        on_segment: &mut dyn FnMut(FastCopyProgress) -> bool,
    ) -> quickthorn_vfs::Result<FastCopyReport> {
        self.inner.fast_copy(source, dest, opts, on_segment)
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }
    fn capabilities_at(&self, path: &VPath) -> quickthorn_vfs::Result<Capabilities> {
        self.inner
            .capabilities_at(path)
            .map(|capabilities| Capabilities {
                metadata_no_follow: false,
                read_bounded_no_follow: false,
                ..capabilities
            })
    }
}

/// `inner` at `/`, plus `extra` more mounts — the desktop's mount-table shape
/// (one mount per drive), which gives the engine a provider identity.
fn mounted(inner: Provider, extra: Vec<Provider>) -> Provider {
    let mut table = MountTable::new();
    table.mount(VPath::parse("/").unwrap(), inner);
    for (i, p) in extra.into_iter().enumerate() {
        table.mount(VPath::parse(&format!("/m{i}")).unwrap(), p);
    }
    Arc::new(MountedProvider::new(table))
}

// ------------------------------------------------------- engine driver ---

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Sink {
    /// `|_| {}`
    Noop,
    /// One relaxed atomic add per event.
    Count,
    /// `mpsc::Sender::send` per event, drained by a thread (the workspace's
    /// `job_event_sink` shape).
    Channel,
    /// As `Channel`, and the drain thread reads `Engine::observation` for
    /// every event — a UI that re-renders per event, contending the jobs lock.
    ChannelObserve,
}

struct JobRun {
    submit: Duration,
    total: Duration,
    events: u64,
}

impl JobRun {
    fn rate(&self, n: usize) -> f64 {
        n as f64 / self.total.as_secs_f64()
    }
}

/// Submit one copy of `sources` into `/dst` and wait for it. `journal` puts a
/// journal at that path; `identity` opens with the provider's own identity
/// (as desktop/tui/cli do when the provider mints one).
fn run_engine(
    provider: Provider,
    sources: &[VPath],
    journal: Option<&Path>,
    identity: bool,
    sink: Sink,
) -> JobRun {
    let events = Arc::new(AtomicU64::new(0));
    let engine_slot: Arc<OnceLock<Weak<Engine>>> = Arc::new(OnceLock::new());
    let (tx, rx) = std::sync::mpsc::channel::<JobEvent>();
    let drain = if matches!(sink, Sink::Channel | Sink::ChannelObserve) {
        let slot = Arc::clone(&engine_slot);
        let observe = sink == Sink::ChannelObserve;
        Some(std::thread::spawn(move || {
            let mut seen = 0u64;
            while let Ok(event) = rx.recv() {
                seen += 1;
                if observe {
                    if let Some(engine) = slot.get().and_then(Weak::upgrade) {
                        let _ = engine.observation(event.job);
                    }
                }
            }
            seen
        }))
    } else {
        drop(rx);
        None
    };
    let sink_fn: Box<dyn Fn(JobEvent) + Send + Sync> = match sink {
        Sink::Noop => Box::new(|_| {}),
        Sink::Count => {
            let events = Arc::clone(&events);
            Box::new(move |_| {
                events.fetch_add(1, Ordering::Relaxed);
            })
        }
        Sink::Channel | Sink::ChannelObserve => {
            let tx = Mutex::new(tx);
            Box::new(move |e| {
                let _ = tx.lock().unwrap().send(e);
            })
        }
    };
    let engine = match journal {
        Some(path) => {
            let j = Journal::open(path).unwrap();
            if identity {
                let id = provider
                    .stable_undo_identity()
                    .expect("provider mints an identity");
                Engine::open_with_provider_identity(
                    provider,
                    quickthorn_ops::ProviderIdentity::new(id),
                    j,
                    sink_fn,
                )
                .unwrap()
            } else {
                Engine::open(provider, j, sink_fn).unwrap()
            }
        }
        None => Engine::new(provider, sink_fn),
    };
    let engine = Arc::new(engine);
    let _ = engine_slot.set(Arc::downgrade(&engine));
    let t = Instant::now();
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: sources.to_vec(),
                destination: VPath::parse("/dst").unwrap(),
            },
            ConflictPolicy::Fail,
        ))
        .unwrap();
    let submit = t.elapsed();
    let state = if std::env::var_os("PROBE_WAIT").is_some() {
        // Condvar wait: woken by every `changed.notify_all()` (one per item).
        engine.wait(id).unwrap()
    } else {
        // Poll like `throughput_probe` and like production, where nothing
        // blocks in `Engine::wait`.
        loop {
            let s = engine.job(id).unwrap();
            if !matches!(s.state, JobState::Queued | JobState::Running) {
                break s.state;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    let total = t.elapsed();
    let summary = engine.job(id).unwrap();
    assert_eq!(state, JobState::Completed, "{summary:?}");
    assert_eq!(summary.progress.items_done as usize, sources.len());
    drop(engine);
    let events = match drain {
        Some(handle) => handle.join().unwrap(),
        None => events.load(Ordering::Relaxed),
    };
    JobRun {
        submit,
        total,
        events,
    }
}

/// Repeat a null-provider job `reps` times; returns (median rate, best rate,
/// median submit ms, events of the last run).
fn null_series(
    n: usize,
    width: usize,
    cost: Cost,
    journal_dir: Option<&Path>,
    mounted_identity: bool,
    sink: Sink,
    reps: usize,
) -> (f64, f64, f64, u64) {
    let srcs = sources(n);
    let mut rates = Vec::new();
    let mut submits = Vec::new();
    let mut events = 0;
    for rep in 0..reps {
        let null = Arc::new(NullVfs::new(n, width, cost));
        let provider: Provider = if mounted_identity {
            let extra = (0..4)
                .map(|_| Arc::new(NullVfs::new(0, width, Cost::default())) as Provider)
                .collect();
            mounted(Arc::clone(&null) as Provider, extra)
        } else {
            Arc::clone(&null) as Provider
        };
        let journal = journal_dir.map(|d| d.join(format!("q-{n}-{width}-{rep}-{sink:?}.jsonl")));
        let run = run_engine(
            provider,
            &srcs,
            journal.as_deref(),
            mounted_identity && journal.is_some(),
            sink,
        );
        assert_eq!(null.copies.load(Ordering::Relaxed) as usize, n);
        if let Some(j) = journal {
            let _ = std::fs::remove_file(j);
        }
        rates.push(run.rate(n));
        submits.push(run.submit.as_secs_f64() * 1e3);
        events = run.events;
    }
    let best = rates.iter().copied().fold(0.0, f64::max);
    (median(rates), best, median(submits), events)
}

// ------------------------------------------------ Q1/Q2: null provider ---

#[test]
#[ignore = "manual measurement"]
fn null_engine_matrix() {
    let root = fresh_root();
    let jdir = root.0.join("journal");
    std::fs::create_dir_all(&jdir).unwrap();
    let reps = env_usize("PROBE_REPS", 3);

    eprintln!("\n### Null provider: width x journal x N (sink = no-op)\n");
    eprintln!("| N | journal | width | items/s median | items/s best | submit ms |");
    eprintln!("|---|---|---|---|---|---|");
    for n in [5_000usize, 50_000] {
        for journal in [false, true] {
            for width in [1usize, 2, 4, 8] {
                let (med, best, submit, _) = null_series(
                    n,
                    width,
                    Cost::default(),
                    journal.then_some(jdir.as_path()),
                    false,
                    Sink::Noop,
                    reps,
                );
                eprintln!(
                    "| {n} | {} | {width} | {med:.0} | {best:.0} | {submit:.1} |",
                    if journal { "on" } else { "off" }
                );
            }
        }
    }

    eprintln!("\n### Null provider: N scaling (width 8)\n");
    eprintln!("| N | journal | items/s median | per-item us | submit ms |");
    eprintln!("|---|---|---|---|---|");
    for n in [1_000usize, 5_000, 50_000, 200_000] {
        for journal in [false, true] {
            let (med, _, submit, _) = null_series(
                n,
                8,
                Cost::default(),
                journal.then_some(jdir.as_path()),
                false,
                Sink::Noop,
                reps.min(2),
            );
            eprintln!(
                "| {n} | {} | {med:.0} | {:.1} | {submit:.1} |",
                if journal { "on" } else { "off" },
                1e6 / med
            );
        }
    }

    eprintln!("\n### Null provider: event sink (N 50000, width 8, journal on)\n");
    eprintln!("| sink | items/s median | events |");
    eprintln!("|---|---|---|");
    for sink in [Sink::Noop, Sink::Count, Sink::Channel, Sink::ChannelObserve] {
        let (med, _, _, events) =
            null_series(50_000, 8, Cost::default(), Some(&jdir), false, sink, reps);
        eprintln!("| {sink:?} | {med:.0} | {events} |");
    }

    eprintln!("\n### Null provider: production-shaped facade (N 50000, journal on)\n");
    eprintln!("| provider | width | items/s median |");
    eprintln!("|---|---|---|");
    for (label, mounted_identity) in [
        ("bare", false),
        ("MountedProvider (5 mounts) + identity", true),
    ] {
        for width in [1usize, 8] {
            let (med, _, _, _) = null_series(
                50_000,
                width,
                Cost::default(),
                Some(&jdir),
                mounted_identity,
                Sink::Noop,
                reps,
            );
            eprintln!("| {label} | {width} | {med:.0} |");
        }
    }
}

#[test]
#[ignore = "manual measurement"]
fn null_engine_cost() {
    let root = fresh_root();
    let jdir = root.0.join("journal");
    std::fs::create_dir_all(&jdir).unwrap();
    let reps = env_usize("PROBE_REPS", 3);
    let n = 5_000;
    let us = Duration::from_micros;
    let cases: [(&str, Cost); 5] = [
        (
            "0.25 ms each",
            Cost {
                base: us(250),
                ..Cost::default()
            },
        ),
        (
            "0.75 ms each",
            Cost {
                base: us(750),
                ..Cost::default()
            },
        ),
        (
            "3 ms each",
            Cost {
                base: us(3000),
                ..Cost::default()
            },
        ),
        (
            "0.75 ms, every 16th 6 ms",
            Cost {
                base: us(750),
                slow_every: 16,
                slow: us(6000),
            },
        ),
        (
            "0.75 ms, every 64th 24 ms",
            Cost {
                base: us(750),
                slow_every: 64,
                slow: us(24000),
            },
        ),
    ];
    eprintln!("\n### Null provider with simulated per-item cost (N {n}, busy wait)\n");
    eprintln!(
        "| cost | journal | width | items/s median | ideal items/s (sum cost / width) | efficiency |"
    );
    eprintln!("|---|---|---|---|---|---|");
    for (label, cost) in cases {
        let total_cost: f64 = (0..n)
            .map(|i| {
                if cost.slow_every > 0 && i % cost.slow_every == cost.slow_every - 1 {
                    cost.slow.as_secs_f64()
                } else {
                    cost.base.as_secs_f64()
                }
            })
            .sum();
        for journal in [false, true] {
            for width in [1usize, 8] {
                let (med, _, _, _) = null_series(
                    n,
                    width,
                    cost,
                    journal.then_some(jdir.as_path()),
                    false,
                    Sink::Noop,
                    reps,
                );
                let ideal = n as f64 / (total_cost / width as f64);
                eprintln!(
                    "| {label} | {} | {width} | {med:.0} | {ideal:.0} | {:.0}% |",
                    if journal { "on" } else { "off" },
                    100.0 * med / ideal
                );
            }
        }
    }
}

// ---------------------------------------------- Q2/Q3: local provider ---

fn seed_local(root: &Path, n: usize) {
    let body = vec![b'x'; local_file_size()];
    std::fs::create_dir_all(root.join("src")).unwrap();
    for i in 0..n {
        std::fs::write(root.join("src").join(file_name(i)), &body).unwrap();
    }
}

fn assert_copied(dir: &Path, n: usize) {
    let count = std::fs::read_dir(dir).unwrap().count();
    assert_eq!(count, n, "{} holds {count} entries", dir.display());
    let last = dir.join(file_name(n - 1));
    assert_eq!(
        std::fs::metadata(&last).unwrap().len(),
        local_file_size() as u64
    );
}

fn check_disk(root: &Path) {
    // Cheap guard against filling the volume: refuse to run with the tree
    // already larger than ~2 GB.
    let mut bytes = 0u64;
    if let Ok(rd) = std::fs::read_dir(root) {
        for e in rd.flatten() {
            if let Ok(m) = e.metadata() {
                bytes += m.len();
            }
        }
    }
    assert!(bytes < 2_000_000_000);
}

fn raw_copy(root: &Path, dst: &Path, n: usize, threads: usize) -> f64 {
    std::fs::create_dir_all(dst).unwrap();
    let names: Vec<String> = (0..n).map(file_name).collect();
    let t = Instant::now();
    std::thread::scope(|s| {
        for chunk in names.chunks(n.div_ceil(threads)) {
            s.spawn(move || {
                for name in chunk {
                    std::fs::copy(root.join("src").join(name), dst.join(name)).unwrap();
                }
            });
        }
    });
    n as f64 / t.elapsed().as_secs_f64()
}

#[test]
#[ignore = "manual measurement"]
fn local_engine_matrix() {
    let root = fresh_root();
    let n = env_usize("PROBE_N", 5000);
    let reps = env_usize("PROBE_REPS", 3);
    seed_local(&root.0, n);
    let srcs = sources(n);
    let dst = root.0.join("dst");
    let jdir = root.0.join("journal");
    std::fs::create_dir_all(&jdir).unwrap();

    #[derive(Clone, Copy)]
    enum Case {
        Engine {
            width: usize,
            journal: bool,
            mounted: bool,
        },
        Raw(usize),
    }
    let mut cases = Vec::new();
    let production_only = std::env::var_os("PROBE_PRODUCTION").is_some();
    if !production_only {
        for journal in [false, true] {
            for width in [1usize, 2, 4, 8] {
                cases.push((
                    format!(
                        "engine, journal {}, width {width}",
                        if journal { "on" } else { "off" }
                    ),
                    Case::Engine {
                        width,
                        journal,
                        mounted: false,
                    },
                ));
            }
        }
    }
    let production_widths: &[usize] = if production_only { &[1, 2, 4, 8] } else { &[8] };
    for &width in production_widths {
        cases.push((
            format!("engine, journal on, width {width}, MountedProvider + identity"),
            Case::Engine {
                width,
                journal: true,
                mounted: true,
            },
        ));
    }
    cases.push(("std::fs::copy x1".into(), Case::Raw(1)));
    cases.push(("std::fs::copy x8".into(), Case::Raw(8)));

    let mut results: Vec<Vec<f64>> = vec![Vec::new(); cases.len()];
    let mut submits: Vec<Vec<f64>> = vec![Vec::new(); cases.len()];
    for rep in 0..reps {
        for (k, (_, case)) in cases.iter().enumerate() {
            check_disk(&root.0);
            let _ = std::fs::remove_dir_all(&dst);
            std::fs::create_dir_all(&dst).unwrap();
            let rate = match *case {
                Case::Raw(threads) => raw_copy(&root.0, &dst, n, threads),
                Case::Engine {
                    width,
                    journal,
                    mounted: is_mounted,
                } => {
                    let local: Provider = Arc::new(LocalProvider::new(root.0.clone()));
                    let capped: Provider = Arc::new(WidthCap {
                        inner: local,
                        cap: width,
                    });
                    let provider = if is_mounted {
                        let extra = (0..4)
                            .map(|_| Arc::new(LocalProvider::new(root.0.clone())) as Provider)
                            .collect();
                        mounted(capped, extra)
                    } else {
                        capped
                    };
                    let jpath = jdir.join(format!("q{rep}-{k}.jsonl"));
                    let run = run_engine(
                        provider,
                        &srcs,
                        journal.then_some(jpath.as_path()),
                        is_mounted && journal,
                        Sink::Noop,
                    );
                    let _ = std::fs::remove_file(&jpath);
                    submits[k].push(run.submit.as_secs_f64() * 1e3);
                    run.rate(n)
                }
            };
            assert_copied(&dst, n);
            results[k].push(rate);
        }
    }
    let _ = std::fs::remove_dir_all(&dst);
    eprintln!(
        "\n### Local provider, {n} x {} B, {reps} reps (interleaved)\n",
        local_file_size()
    );
    eprintln!("| case | files/s median | min | max | submit ms |");
    eprintln!("|---|---|---|---|---|");
    for (k, (label, _)) in cases.iter().enumerate() {
        let r = &results[k];
        let min = r.iter().copied().fold(f64::MAX, f64::min);
        let max = r.iter().copied().fold(0.0, f64::max);
        let submit = if submits[k].is_empty() {
            "-".to_owned()
        } else {
            format!("{:.0}", median(submits[k].clone()))
        };
        eprintln!(
            "| {label} | {:.0} | {min:.0} | {max:.0} | {submit} |",
            median(r.clone())
        );
    }
}

/// Per-step nanosecond totals, summed over all threads.
#[cfg(windows)]
#[derive(Default)]
struct Steps {
    meta: AtomicU64,
    copy: AtomicU64,
    lock_wait: AtomicU64,
    rename: AtomicU64,
}

#[cfg(windows)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Variant {
    /// `std::fs::copy(src, dst)`.
    StdCopy,
    /// quickthorn `native_copy::copy_file` (`CopyFileExW`, fail-if-exists) straight to `dst`.
    NativeDirect,
    /// `CopyFileExW` to a staging name, then `std::fs::rename` (replace).
    StagedRename,
    /// `CopyFileExW` to a staging name, then `rename_no_replace`.
    StagedNoReplace,
    /// As `StagedNoReplace`, rename under one process-wide mutex.
    StagedNoReplaceLocked,
    /// As `StagedNoReplaceLocked`, plus the provider's four stat calls.
    ProviderReplica,
    /// `LocalProvider::fast_copy`, staging tag + no-replace (engine shape).
    Provider,
    /// `LocalProvider::fast_copy`, staging tag, replacing publish (the
    /// shape after a conflict policy said Overwrite; keeps its pre-checks).
    ProviderReplacing,
    /// As `StagedNoReplace`, but the staging name is 8.3-compliant
    /// (`s0001234.stg`), so NTFS generates no short name for it.
    Staged83,
    /// As `StagedNoReplace`, staging (long name) in a sibling directory.
    StagedOtherDir,
    /// Read the source, `create_new` + write the final name (no staging).
    WriteDirect,
    /// Read the source, write a long-named staging file, close, then
    /// `rename_no_replace`.
    WriteStagedRename,
    /// Read the source, write a long-named staging file opened with DELETE
    /// access, rename it by handle (`SetFileInformationByHandle`,
    /// `FileRenameInfo`, no replace) *before* closing it.
    WriteHandleRename,
    /// As `WriteHandleRename` with an 8.3-compliant staging name.
    WriteHandleRename83,
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::fs::File;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;

    const GENERIC_WRITE: u32 = 0x4000_0000;
    const DELETE: u32 = 0x0001_0000;
    const FILE_RENAME_INFO_CLASS: i32 = 3;

    #[link(name = "kernel32")]
    extern "system" {
        fn SetFileInformationByHandle(
            file: *mut c_void,
            class: i32,
            info: *const c_void,
            size: u32,
        ) -> i32;
    }

    pub fn create_with_delete(path: &Path) -> io::Result<File> {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .access_mode(GENERIC_WRITE | DELETE)
            .open(path)
    }

    /// `FILE_RENAME_INFO { ReplaceIfExists: FALSE, RootDirectory: NULL,
    /// FileNameLength, FileName }` on the open handle.
    pub fn rename_by_handle(file: &File, to: &Path) -> io::Result<()> {
        let name: Vec<u16> = to.as_os_str().encode_wide().collect();
        // x64 layout: flags u32 @0, HANDLE @8, length u32 @16, name @20.
        let bytes = 20 + (name.len() + 1) * 2;
        let mut buf = vec![0u64; bytes.div_ceil(8)];
        let base = buf.as_mut_ptr().cast::<u8>();
        // SAFETY: `buf` is 8-aligned and at least `bytes` long; every write
        // stays inside it.
        unsafe {
            base.add(16)
                .cast::<u32>()
                .write(u32::try_from(name.len() * 2).unwrap());
            std::ptr::copy_nonoverlapping(name.as_ptr(), base.add(20).cast::<u16>(), name.len());
        }
        // SAFETY: valid handle, correctly laid out info block of `bytes`.
        let ok = unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FILE_RENAME_INFO_CLASS,
                base.cast::<c_void>(),
                u32::try_from(bytes).unwrap(),
            )
        };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}

fn nanos(t: Instant) -> u64 {
    u64::try_from(t.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

#[cfg(windows)]
fn run_variant(
    root: &Path,
    dst_name: &str,
    variant: Variant,
    n: usize,
    threads: usize,
) -> (f64, Steps, Vec<u64>) {
    let dst = root.join(dst_name);
    std::fs::create_dir_all(&dst).unwrap();
    // Verbatim absolute paths, as `LocalProvider` hands them to the OS.
    let vroot = PathBuf::from(format!("\\\\?\\{}", root.display()));
    let src_dir = vroot.join("src");
    let dst_dir = vroot.join(dst_name);
    let provider = LocalProvider::new(root.to_path_buf());
    let lock = Mutex::new(());
    let steps = Steps::default();
    let names: Vec<(usize, String)> = (0..n).map(|i| (i, file_name(i))).collect();
    let latencies = Mutex::new(vec![0u64; n]);
    let t = Instant::now();
    std::thread::scope(|s| {
        for chunk in names.chunks(n.div_ceil(threads)) {
            let (src_dir, dst_dir, provider, lock, steps, latencies) =
                (&src_dir, &dst_dir, &provider, &lock, &steps, &latencies);
            s.spawn(move || {
                let mut mine = Vec::with_capacity(chunk.len());
                for (i, name) in chunk {
                    let item_start = Instant::now();
                    let src = src_dir.join(name);
                    let dest = dst_dir.join(name);
                    let staging = dst_dir.join(format!(
                        ".quickthorn-staging.probe.{}.{i}",
                        std::process::id()
                    ));
                    let staging83 = dst_dir.join(format!("s{i:07}.stg"));
                    let staging_other = src_dir.parent().unwrap().join("stage").join(format!(
                        ".quickthorn-staging.probe.{}.{i}",
                        std::process::id()
                    ));
                    match variant {
                        Variant::Staged83 | Variant::StagedOtherDir => {
                            let staging = if variant == Variant::Staged83 {
                                &staging83
                            } else {
                                &staging_other
                            };
                            let t = Instant::now();
                            quickthorn_platform::native_copy::copy_file(&src, staging, &mut |_| {
                                true
                            })
                            .unwrap();
                            steps.copy.fetch_add(nanos(t), Ordering::Relaxed);
                            let t = Instant::now();
                            quickthorn_platform::rename_no_replace(staging, &dest).unwrap();
                            steps.rename.fetch_add(nanos(t), Ordering::Relaxed);
                        }
                        Variant::WriteDirect | Variant::WriteStagedRename => {
                            let t = Instant::now();
                            let bytes = std::fs::read(&src).unwrap();
                            let target = if variant == Variant::WriteDirect {
                                &dest
                            } else {
                                &staging
                            };
                            let mut f = std::fs::OpenOptions::new()
                                .write(true)
                                .create_new(true)
                                .open(target)
                                .unwrap();
                            std::io::Write::write_all(&mut f, &bytes).unwrap();
                            drop(f);
                            steps.copy.fetch_add(nanos(t), Ordering::Relaxed);
                            if variant == Variant::WriteStagedRename {
                                let t = Instant::now();
                                quickthorn_platform::rename_no_replace(&staging, &dest).unwrap();
                                steps.rename.fetch_add(nanos(t), Ordering::Relaxed);
                            }
                        }
                        Variant::WriteHandleRename | Variant::WriteHandleRename83 => {
                            let staging = if variant == Variant::WriteHandleRename83 {
                                &staging83
                            } else {
                                &staging
                            };
                            let t = Instant::now();
                            let bytes = std::fs::read(&src).unwrap();
                            let f = win::create_with_delete(staging).unwrap();
                            let mut w = &f;
                            std::io::Write::write_all(&mut w, &bytes).unwrap();
                            steps.copy.fetch_add(nanos(t), Ordering::Relaxed);
                            let t = Instant::now();
                            win::rename_by_handle(&f, &dest).unwrap();
                            drop(f);
                            steps.rename.fetch_add(nanos(t), Ordering::Relaxed);
                        }
                        Variant::StdCopy => {
                            let t = Instant::now();
                            std::fs::copy(&src, &dest).unwrap();
                            steps.copy.fetch_add(nanos(t), Ordering::Relaxed);
                        }
                        Variant::NativeDirect => {
                            let t = Instant::now();
                            quickthorn_platform::native_copy::copy_file(&src, &dest, &mut |_| true)
                                .unwrap();
                            steps.copy.fetch_add(nanos(t), Ordering::Relaxed);
                        }
                        Variant::StagedRename
                        | Variant::StagedNoReplace
                        | Variant::StagedNoReplaceLocked
                        | Variant::ProviderReplica => {
                            if variant == Variant::ProviderReplica {
                                let t = Instant::now();
                                let _ = std::fs::symlink_metadata(&src).unwrap();
                                let _ = std::fs::metadata(dst_dir).unwrap();
                                let _ = std::fs::symlink_metadata(&dest);
                                steps.meta.fetch_add(nanos(t), Ordering::Relaxed);
                            }
                            let t = Instant::now();
                            quickthorn_platform::native_copy::copy_file(
                                &src,
                                &staging,
                                &mut |_| true,
                            )
                            .unwrap();
                            steps.copy.fetch_add(nanos(t), Ordering::Relaxed);
                            let t = Instant::now();
                            let guard = matches!(
                                variant,
                                Variant::StagedNoReplaceLocked | Variant::ProviderReplica
                            )
                            .then(|| lock.lock().unwrap());
                            steps.lock_wait.fetch_add(nanos(t), Ordering::Relaxed);
                            if variant == Variant::ProviderReplica {
                                let t = Instant::now();
                                let _ = std::fs::symlink_metadata(&dest);
                                steps.meta.fetch_add(nanos(t), Ordering::Relaxed);
                            }
                            let t = Instant::now();
                            if variant == Variant::StagedRename {
                                std::fs::rename(&staging, &dest).unwrap();
                            } else {
                                quickthorn_platform::rename_no_replace(&staging, &dest).unwrap();
                            }
                            steps.rename.fetch_add(nanos(t), Ordering::Relaxed);
                            drop(guard);
                        }
                        Variant::Provider | Variant::ProviderReplacing => {
                            let t = Instant::now();
                            let tag = StagingTag::new(format!("j1-i{i}")).unwrap();
                            provider
                                .fast_copy(
                                    &VPath::parse(&format!("/src/{name}")).unwrap(),
                                    &VPath::parse(&format!("/{dst_name}/{name}")).unwrap(),
                                    FastCopyOptions {
                                        staging_tag: Some(tag),
                                        require_proof: false,
                                        no_replace: variant == Variant::Provider,
                                        direct_new_file: false,
                                        source_stays: false,
                                    },
                                    &mut |_| true,
                                )
                                .unwrap();
                            steps.copy.fetch_add(nanos(t), Ordering::Relaxed);
                        }
                    }
                    mine.push((*i, nanos(item_start)));
                }
                let mut all = latencies.lock().unwrap();
                for (i, ns) in mine {
                    all[i] = ns;
                }
            });
        }
    });
    let rate = n as f64 / t.elapsed().as_secs_f64();
    assert_copied(&root.join(dst_name), n);
    (rate, steps, latencies.into_inner().unwrap())
}

#[cfg(windows)]
/// Makespan of `durations` pulled in order by `workers` (each takes the next
/// item when free), in nanoseconds.
fn greedy_makespan(durations: &[u64], workers: usize) -> u64 {
    let mut free = vec![0u64; workers];
    for &d in durations {
        let (k, _) = free.iter().enumerate().min_by_key(|(_, t)| **t).unwrap();
        free[k] += d;
    }
    free.into_iter().max().unwrap_or(0)
}

#[cfg(windows)]
/// Replay measured per-item latencies through the batch executor's shape
/// (runs of `batch` items, `workers` wide, each batch waiting for its slowest)
/// and through one work-conserving pool; returns (batched ns, pooled ns).
fn barrier_replay(durations: &[u64], workers: usize, batch: usize) -> (u64, u64) {
    let batched = durations
        .chunks(batch)
        .map(|c| greedy_makespan(c, workers))
        .sum();
    (batched, greedy_makespan(durations, workers))
}

#[cfg(windows)]
fn percentile(sorted: &[u64], p: f64) -> f64 {
    let idx = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[idx] as f64 / 1e3
}

#[cfg(windows)]
#[test]
#[ignore = "manual measurement"]
fn local_publish_steps() {
    publish_table(&[
        Variant::StdCopy,
        Variant::NativeDirect,
        Variant::StagedRename,
        Variant::StagedNoReplace,
        Variant::StagedNoReplaceLocked,
        Variant::ProviderReplica,
        Variant::Provider,
        Variant::ProviderReplacing,
    ]);
}

/// Which part of staged publication is slow on Windows/NTFS: the short-name
/// generation for the long staging name, the directory, the `CopyFileExW`
/// origin of the file, or reopening a closed file to rename it.
#[cfg(windows)]
#[test]
#[ignore = "manual measurement"]
fn local_publish_hypotheses() {
    publish_table(&[
        Variant::StdCopy,
        Variant::StagedNoReplace,
        Variant::Staged83,
        Variant::StagedOtherDir,
        Variant::WriteDirect,
        Variant::WriteStagedRename,
        Variant::WriteHandleRename,
        Variant::WriteHandleRename83,
        Variant::Provider,
    ]);
}

#[cfg(windows)]
fn publish_table(variants: &[Variant]) {
    let root = fresh_root();
    let n = env_usize("PROBE_N", 5000);
    let reps = env_usize("PROBE_REPS", 3);
    seed_local(&root.0, n);
    std::fs::create_dir_all(root.0.join("stage")).unwrap();
    // (variant, threads) -> rates, and summed step nanos
    let mut rates: Vec<Vec<f64>> = vec![Vec::new(); variants.len() * 2];
    let mut step_sums = vec![[0u64; 4]; variants.len() * 2];
    let mut lat: Vec<Vec<u64>> = vec![Vec::new(); variants.len() * 2];
    let mut replay: Vec<(u64, u64)> = vec![(0, 0); variants.len() * 2];
    for rep in 0..reps {
        for (vi, &variant) in variants.iter().enumerate() {
            for (ti, threads) in [1usize, 8].into_iter().enumerate() {
                // Alternate order across reps to spread warm-up / cache effects.
                let _ = rep;
                check_disk(&root.0);
                let (rate, steps, durations) = run_variant(&root.0, "dst", variant, n, threads);
                let _ = std::fs::remove_dir_all(root.0.join("dst"));
                let k = vi * 2 + ti;
                let (b, p) = barrier_replay(&durations, 8, 64);
                replay[k].0 += b;
                replay[k].1 += p;
                lat[k].extend(durations);
                rates[k].push(rate);
                step_sums[k][0] += steps.meta.load(Ordering::Relaxed);
                step_sums[k][1] += steps.copy.load(Ordering::Relaxed);
                step_sums[k][2] += steps.lock_wait.load(Ordering::Relaxed);
                step_sums[k][3] += steps.rename.load(Ordering::Relaxed);
            }
        }
    }
    eprintln!(
        "\n### Local publish path, {n} x {} B, {reps} reps\n",
        local_file_size()
    );
    eprintln!("Step columns: mean microseconds per file, per thread (wall time a thread spent in the step).\n");
    eprintln!("| variant | threads | files/s median | scale x8/x1 | stat us | copy us | lock wait us | rename us |");
    eprintln!("|---|---|---|---|---|---|---|---|");
    for (vi, variant) in variants.iter().enumerate() {
        let one = median(rates[vi * 2].clone());
        for (ti, threads) in [1usize, 8].into_iter().enumerate() {
            let k = vi * 2 + ti;
            let med = median(rates[k].clone());
            let per = |x: u64| x as f64 / 1e3 / (n * reps) as f64;
            eprintln!(
                "| {variant:?} | {threads} | {med:.0} | {} | {:.0} | {:.0} | {:.0} | {:.0} |",
                if threads == 8 {
                    format!("{:.2}", med / one)
                } else {
                    "-".into()
                },
                per(step_sums[k][0]),
                per(step_sums[k][1]),
                per(step_sums[k][2]),
                per(step_sums[k][3]),
            );
        }
    }
    eprintln!(
        "
### Per-item latency (us) and batch-barrier replay (64-item batches, 8 workers)
"
    );
    eprintln!("| variant | threads | p50 | p90 | p99 | p99.9 | max | replay: batched / pooled |");
    eprintln!("|---|---|---|---|---|---|---|---|");
    for (vi, variant) in variants.iter().enumerate() {
        for (ti, threads) in [1usize, 8].into_iter().enumerate() {
            let k = vi * 2 + ti;
            let mut sorted = lat[k].clone();
            sorted.sort_unstable();
            eprintln!(
                "| {variant:?} | {threads} | {:.0} | {:.0} | {:.0} | {:.0} | {:.0} | {:.2} |",
                percentile(&sorted, 0.5),
                percentile(&sorted, 0.9),
                percentile(&sorted, 0.99),
                percentile(&sorted, 0.999),
                percentile(&sorted, 1.0),
                replay[k].0 as f64 / replay[k].1 as f64,
            );
        }
    }
}

#[test]
#[ignore = "manual measurement"]
fn journal_fsync_cost() {
    use std::io::Write;
    let root = fresh_root();
    let path = root.0.join("fsync.jsonl");
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .unwrap();
    let line = vec![b'x'; 64 * 90];
    let reps = 200;
    let mut write_ns = 0u64;
    let t = Instant::now();
    for _ in 0..reps {
        let w = Instant::now();
        f.write_all(&line).unwrap();
        write_ns += nanos(w);
        f.sync_data().unwrap();
    }
    let per = t.elapsed().as_secs_f64() * 1e6 / f64::from(reps);
    eprintln!(
        "\n### journal fsync: {per:.0} us per (5.7 KB append + sync_data), write alone {:.0} us\n",
        write_ns as f64 / 1e3 / f64::from(reps)
    );
    let small = b"{\"Finished\":{\"job\":1,\"index\":123,\"outcome\":\"Done\",\"bytes\":5000}}\n";
    let t = Instant::now();
    for _ in 0..10_000 {
        f.write_all(small).unwrap();
    }
    eprintln!(
        "unsynced small append: {:.1} us each\n",
        t.elapsed().as_secs_f64() * 1e6 / 10_000.0
    );
}

/// Cost of one same-directory `rename_no_replace` by the state of the file:
/// freshly written and closed (as a staged copy is), already renamed once,
/// and with or without an extension change. Single thread.
#[cfg(windows)]
#[test]
#[ignore = "manual measurement"]
fn rename_cost() {
    let root = fresh_root();
    let dir = PathBuf::from(format!("\\\\?\\{}", root.0.display())).join("r");
    std::fs::create_dir_all(&dir).unwrap();
    let n = 2000;
    let body = vec![b'x'; FILE_SIZE];
    let time = |label: &str, pairs: &[(PathBuf, PathBuf)]| {
        let t = Instant::now();
        for (from, to) in pairs {
            quickthorn_platform::rename_no_replace(from, to).unwrap();
        }
        eprintln!(
            "| {label} | {:.0} |",
            t.elapsed().as_secs_f64() * 1e6 / pairs.len() as f64
        );
    };
    eprintln!("\n### Same-directory rename_no_replace, {n} x {FILE_SIZE} B, 1 thread\n");
    eprintln!("| file state | us per rename |");
    eprintln!("|---|---|");
    // Fresh, long staging-like name -> .txt (the staged-publish shape).
    let a: Vec<_> = (0..n)
        .map(|i| {
            let from = dir.join(format!(".quickthorn-staging.probe.1.{i}"));
            std::fs::write(&from, &body).unwrap();
            (from, dir.join(format!("a{i:07}.txt")))
        })
        .collect();
    time("fresh write, long name -> .txt", &a);
    // Fresh, .txt -> .txt (no extension change).
    let b: Vec<_> = (0..n)
        .map(|i| {
            let from = dir.join(format!("b{i:07}.txt"));
            std::fs::write(&from, &body).unwrap();
            (from, dir.join(format!("c{i:07}.txt")))
        })
        .collect();
    time("fresh write, .txt -> .txt", &b);
    // The files from `a`, renamed a second time.
    let c: Vec<_> = a
        .iter()
        .enumerate()
        .map(|(i, (_, to))| (to.clone(), dir.join(format!("d{i:07}.txt"))))
        .collect();
    time("already renamed once, .txt -> .txt", &c);
    // And back to a long, extension-less name.
    let d: Vec<_> = c
        .iter()
        .enumerate()
        .map(|(i, (_, to))| {
            (
                to.clone(),
                dir.join(format!(".quickthorn-staging.probe.2.{i}")),
            )
        })
        .collect();
    time("already renamed twice, .txt -> long name", &d);
}

// ------------------------------------------- 6b.2: size cut-over probe ---

#[cfg(windows)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SizeVariant {
    /// `CopyFileExW` into a long-named staging file, then `rename_no_replace`.
    CopyFileEx,
    /// Open the source, size it from the handle, read it whole, `create_new`
    /// + write a long-named staging file, close, then `rename_no_replace`.
    ReadWrite,
    /// `LocalProvider::fast_copy`, staging tag + no-replace (engine shape):
    /// whatever mechanism the provider picks for this size.
    Provider,
}

#[cfg(windows)]
fn run_size_variant(
    root: &Path,
    size: usize,
    n: usize,
    variant: SizeVariant,
    threads: usize,
) -> f64 {
    use std::io::{Read, Write};
    let dst_name = "dst";
    std::fs::create_dir_all(root.join(dst_name)).unwrap();
    let vroot = PathBuf::from(format!("\\\\?\\{}", root.display()));
    let src_dir = vroot.join("src");
    let dst_dir = vroot.join(dst_name);
    let provider = LocalProvider::new(root.to_path_buf());
    let names: Vec<(usize, String)> = (0..n).map(|i| (i, file_name(i))).collect();
    let t = Instant::now();
    std::thread::scope(|s| {
        for chunk in names.chunks(n.div_ceil(threads)) {
            let (src_dir, dst_dir, provider) = (&src_dir, &dst_dir, &provider);
            s.spawn(move || {
                for (i, name) in chunk {
                    let src = src_dir.join(name);
                    let dest = dst_dir.join(name);
                    let staging = dst_dir.join(format!(
                        ".quickthorn-staging.probe.{}.{i}",
                        std::process::id()
                    ));
                    match variant {
                        SizeVariant::CopyFileEx => {
                            quickthorn_platform::native_copy::copy_file(
                                &src,
                                &staging,
                                &mut |_| true,
                            )
                            .unwrap();
                            quickthorn_platform::rename_no_replace(&staging, &dest).unwrap();
                        }
                        SizeVariant::ReadWrite => {
                            let mut input = std::fs::File::open(&src).unwrap();
                            let len = input.metadata().unwrap().len();
                            let mut bytes = Vec::with_capacity(usize::try_from(len).unwrap());
                            input.read_to_end(&mut bytes).unwrap();
                            drop(input);
                            let mut out = std::fs::OpenOptions::new()
                                .write(true)
                                .create_new(true)
                                .open(&staging)
                                .unwrap();
                            out.write_all(&bytes).unwrap();
                            drop(out);
                            quickthorn_platform::rename_no_replace(&staging, &dest).unwrap();
                        }
                        SizeVariant::Provider => {
                            provider
                                .fast_copy(
                                    &VPath::parse(&format!("/src/{name}")).unwrap(),
                                    &VPath::parse(&format!("/{dst_name}/{name}")).unwrap(),
                                    FastCopyOptions {
                                        staging_tag: Some(
                                            StagingTag::new(format!("j1-i{i}")).unwrap(),
                                        ),
                                        require_proof: false,
                                        no_replace: true,
                                        direct_new_file: false,
                                        source_stays: false,
                                    },
                                    &mut |_| true,
                                )
                                .unwrap();
                        }
                    }
                }
            });
        }
    });
    let rate = n as f64 / t.elapsed().as_secs_f64();
    let dir = root.join(dst_name);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), n);
    assert_eq!(
        std::fs::metadata(dir.join(file_name(n - 1))).unwrap().len(),
        size as u64
    );
    rate
}

/// Where a plain read + write into the staging file stops beating
/// `CopyFileExW` into it, per file size, from 1 and 8 threads. Each size gets
/// its own source set (at most ~256 MiB, at least 64 files), removed after.
#[cfg(windows)]
#[test]
#[ignore = "manual measurement"]
fn copy_size_cutover() {
    let root = fresh_root();
    let reps = env_usize("PROBE_REPS", 3);
    let cap = env_usize("PROBE_N", 2000);
    let variants = [
        SizeVariant::CopyFileEx,
        SizeVariant::ReadWrite,
        SizeVariant::Provider,
    ];
    let sizes: [usize; 7] = [
        4 << 10,
        16 << 10,
        64 << 10,
        128 << 10,
        256 << 10,
        1 << 20,
        4 << 20,
    ];
    eprintln!("\n### Copy mechanism by file size ({reps} reps, interleaved; medians)\n");
    eprintln!("| size KiB | files | variant | files/s x1 | us/file x1 | MiB/s x1 | files/s x8 | MiB/s x8 |");
    eprintln!("|---|---|---|---|---|---|---|---|");
    for size in sizes {
        let n = ((256usize << 20) / size).clamp(64, cap);
        std::fs::create_dir_all(root.0.join("src")).unwrap();
        let body: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
        for i in 0..n {
            std::fs::write(root.0.join("src").join(file_name(i)), &body).unwrap();
        }
        let mut rates = vec![Vec::new(); variants.len() * 2];
        for _ in 0..reps {
            for (vi, &variant) in variants.iter().enumerate() {
                for (ti, threads) in [1usize, 8].into_iter().enumerate() {
                    let _ = std::fs::remove_dir_all(root.0.join("dst"));
                    rates[vi * 2 + ti].push(run_size_variant(&root.0, size, n, variant, threads));
                }
            }
        }
        let _ = std::fs::remove_dir_all(root.0.join("dst"));
        let _ = std::fs::remove_dir_all(root.0.join("src"));
        let mib = size as f64 / f64::from(1u32 << 20);
        for (vi, variant) in variants.iter().enumerate() {
            let one = median(rates[vi * 2].clone());
            let eight = median(rates[vi * 2 + 1].clone());
            eprintln!(
                "| {} | {n} | {variant:?} | {one:.0} | {:.0} | {:.1} | {eight:.0} | {:.1} |",
                size >> 10,
                1e6 / one,
                one * mib,
                eight * mib
            );
        }
    }
}
