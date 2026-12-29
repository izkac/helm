//! Manual throughput probe for many small files (kept, `#[ignore]`d).
//!
//! Compares the operation engine (with and without a journal) against
//! `std::fs::copy` on one thread and on eight threads, copying `PROBE_N`
//! files (default 5000) of 5000 bytes each under `PROBE_ROOT` (default
//! `S:\quickthorn-throughput` on Windows, a directory under the system temp dir
//! elsewhere). The root is removed before and after the run.
//!
//! Run it in release:
//! `cargo test --release -p quickthorn-ops --test throughput_probe -- --ignored --nocapture`
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::print_stderr
)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_ops::{ConflictPolicy, Engine, JobRequest, JobSpec, JobState, Journal};
use quickthorn_vfs::{LocalProvider, VPath, VfsProvider};

const FILE_SIZE: usize = 5000;
const DEFAULT_N: usize = 5000;

fn file_count() -> usize {
    std::env::var("PROBE_N")
        .ok()
        .map(|v| v.parse().expect("PROBE_N must be a positive integer"))
        .unwrap_or(DEFAULT_N)
}

fn probe_root() -> PathBuf {
    if let Ok(root) = std::env::var("PROBE_ROOT") {
        return PathBuf::from(root);
    }
    if cfg!(windows) {
        PathBuf::from("S:\\quickthorn-throughput")
    } else {
        std::env::temp_dir().join("quickthorn-throughput")
    }
}

fn file_name(i: usize) -> String {
    format!("f{i:06}.txt")
}

fn seed(root: &Path, n: usize) -> Vec<VPath> {
    let _ = std::fs::remove_dir_all(root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join("q")).unwrap();
    (0..n)
        .map(|i| {
            let name = file_name(i);
            std::fs::write(root.join("src").join(&name), vec![b'x'; FILE_SIZE]).unwrap();
            VPath::parse(&format!("/src/{name}")).unwrap()
        })
        .collect()
}

fn run_engine(root: &Path, sources: &[VPath], journal: bool, dst: &str) -> f64 {
    std::fs::create_dir_all(root.join(dst)).unwrap();
    let provider =
        Arc::new(LocalProvider::new(root.to_path_buf())) as Arc<dyn VfsProvider + Send + Sync>;
    let engine = if journal {
        let j = Journal::open(root.join("q").join(format!("{dst}.jsonl"))).unwrap();
        Engine::open(provider, j, |_| {}).unwrap()
    } else {
        Engine::new(provider, |_| {})
    };
    let t = Instant::now();
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: sources.to_vec(),
                destination: VPath::parse(&format!("/{dst}")).unwrap(),
            },
            ConflictPolicy::Fail,
        ))
        .unwrap();
    loop {
        let s = engine.job(id).unwrap();
        if !matches!(s.state, JobState::Queued | JobState::Running) {
            assert_eq!(s.state, JobState::Completed, "{s:?}");
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let rate = sources.len() as f64 / t.elapsed().as_secs_f64();
    assert_copied(root, dst, sources.len());
    rate
}

fn raw(root: &Path, dst: &str, n: usize, threads: usize) -> f64 {
    let out = root.join(dst);
    std::fs::create_dir_all(&out).unwrap();
    let names: Vec<PathBuf> = (0..n).map(|i| PathBuf::from(file_name(i))).collect();
    let t = Instant::now();
    std::thread::scope(|s| {
        for chunk in names.chunks(n.div_ceil(threads).max(1)) {
            let (root, out) = (root, &out);
            s.spawn(move || {
                for name in chunk {
                    std::fs::copy(root.join("src").join(name), out.join(name)).unwrap();
                }
            });
        }
    });
    let rate = n as f64 / t.elapsed().as_secs_f64();
    assert_copied(root, dst, n);
    rate
}

/// Guards the numbers: a run that silently copied nothing must not report a rate.
fn assert_copied(root: &Path, dst: &str, n: usize) {
    let dir = root.join(dst);
    let count = std::fs::read_dir(&dir).unwrap().count();
    assert_eq!(
        count,
        n,
        "{} holds {count} entries, expected {n}",
        dir.display()
    );
    let last = dir.join(file_name(n - 1));
    assert_eq!(std::fs::metadata(&last).unwrap().len(), FILE_SIZE as u64);
}

#[test]
#[ignore = "manual measurement"]
fn measure() {
    let n = file_count();
    assert!(n > 0, "PROBE_N must be positive");
    let root = probe_root();
    // Removes the probe tree even when an assertion fails mid-run (~n × 25 KB).
    struct Cleanup<'a>(&'a Path);
    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(self.0);
        }
    }
    let _cleanup = Cleanup(&root);
    let sources = seed(&root, n);
    eprintln!("files: {n} x {FILE_SIZE} bytes under {}", root.display());
    eprintln!(
        "engine, no journal : {:>6.0} files/s",
        run_engine(&root, &sources, false, "d1")
    );
    eprintln!(
        "engine, journal    : {:>6.0} files/s",
        run_engine(&root, &sources, true, "d2")
    );
    eprintln!(
        "std::fs::copy x1   : {:>6.0} files/s",
        raw(&root, "d3", n, 1)
    );
    eprintln!(
        "std::fs::copy x8   : {:>6.0} files/s",
        raw(&root, "d4", n, 8)
    );
}
