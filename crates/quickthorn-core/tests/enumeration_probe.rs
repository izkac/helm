//! Probe, not a gate: how long a large real directory takes to enumerate,
//! alone and while a reader polls it the way the desktop does after every
//! landed batch.
//!
//! `QUICKTHORN_ENUM_PROBE_DIR=S:\Test cargo test -p quickthorn-core --release --test enumeration_probe -- --ignored --nocapture`

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_core::{ListingSession, SystemClock};
use quickthorn_vfs::{LocalProvider, VPath};

fn enumerate(dir: &std::path::Path, poll: bool) -> (Duration, u64) {
    let provider = Arc::new(LocalProvider::new(dir.to_path_buf()));
    // As the desktop opens a tab: watched, under the default deadlines.
    let session = Arc::new(
        ListingSession::open_with_watch(provider, VPath::root(), Arc::new(SystemClock))
            .expect("open"),
    );
    let started = Instant::now();
    let done = Arc::new(AtomicBool::new(false));
    let reader = poll.then(|| {
        let (session, done) = (Arc::clone(&session), Arc::clone(&done));
        std::thread::spawn(move || {
            let mut polls = 0u64;
            while !done.load(Ordering::SeqCst) {
                let _ = session.query_window(0, 60);
                polls += 1;
            }
            polls
        })
    });
    while !session.is_complete() {
        std::thread::sleep(Duration::from_millis(1));
    }
    let took = started.elapsed();
    done.store(true, Ordering::SeqCst);
    let polls = reader.map_or(0, |r| r.join().expect("reader"));
    assert!(!session.is_empty());
    (took, polls)
}

#[test]
#[ignore = "timing probe against a real directory"]
fn enumeration_alone_and_under_polling() {
    let Some(dir) = std::env::var_os("QUICKTHORN_ENUM_PROBE_DIR") else {
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    for _ in 0..2 {
        let t = Instant::now();
        let raw = std::fs::read_dir(&dir)
            .expect("read_dir")
            .filter_map(Result::ok)
            .filter(|e| e.metadata().is_ok())
            .count();
        println!("std read_dir+metadata {raw} in {:?}", t.elapsed());
        let t = Instant::now();
        let provider = LocalProvider::new(dir.clone());
        let listed = quickthorn_vfs::VfsProvider::list(
            &provider,
            &VPath::root(),
            quickthorn_vfs::ListOptions::default(),
        )
        .expect("list")
        .count();
        println!("provider.list {listed} in {:?}", t.elapsed());
        let (alone, _) = enumerate(&dir, false);
        let (polled, polls) = enumerate(&dir, true);
        println!("alone {alone:?}; polled {polled:?} ({polls} window queries)");
    }
}
