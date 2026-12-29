//! Probe, not a gate: what a watched directory reports while many of its
//! files are deleted — how many `Deleted` events arrive, and whether any
//! `Modified`/`Rescan` do (a `Rescan` makes an open listing re-enumerate the
//! whole directory).
//!
//! `cargo test -p quickthorn-vfs --test watch_delete_probe -- --ignored --nocapture`

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use quickthorn_vfs::{LocalProvider, TryRecvResult, VPath, VfsProvider, WatchEventKind};

#[test]
#[ignore = "timing/behaviour probe against the real OS watcher"]
fn watch_events_while_deleting_many_files() {
    const N: usize = 5000;
    let dir = tempfile::tempdir().expect("tempdir");
    for i in 0..N {
        std::fs::write(dir.path().join(format!("f{i:05}.txt")), b"x").expect("seed");
    }
    let provider = LocalProvider::new(dir.path().to_path_buf());
    let stream = provider.watch(&VPath::root()).expect("watch");
    std::thread::sleep(Duration::from_millis(200));

    let started = Instant::now();
    for i in 0..N {
        std::fs::remove_file(dir.path().join(format!("f{i:05}.txt"))).expect("delete");
    }
    let deleted_in = started.elapsed();

    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let quiet_until = |last: Instant| last.elapsed() < Duration::from_secs(2);
    let mut last = Instant::now();
    while quiet_until(last) {
        match stream.try_recv() {
            TryRecvResult::Event(Ok(event)) => {
                last = Instant::now();
                let kind = match event.kind {
                    WatchEventKind::Created => "Created",
                    WatchEventKind::Modified => "Modified",
                    WatchEventKind::Deleted => "Deleted",
                    WatchEventKind::Rescan => "Rescan",
                };
                *counts.entry(kind.to_owned()).or_default() += 1;
            }
            TryRecvResult::Event(Err(err)) => {
                last = Instant::now();
                *counts.entry(format!("Err({err})")).or_default() += 1;
            }
            TryRecvResult::Terminated => break,
            TryRecvResult::Empty => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    println!("deleted {N} files in {deleted_in:?}; watch events: {counts:?}");
}

/// Same probe for a mass move out of (and into) watched directories — what
/// both panes see while a Move job renames files between them.
#[test]
#[ignore = "timing/behaviour probe against the real OS watcher"]
fn watch_events_while_moving_many_files() {
    const N: usize = 20000;
    let root = tempfile::tempdir().expect("tempdir");
    let (src, dst) = (root.path().join("src"), root.path().join("dst"));
    std::fs::create_dir(&src).expect("src");
    std::fs::create_dir(&dst).expect("dst");
    for i in 0..N {
        std::fs::write(src.join(format!("f{i:05}.txt")), b"x").expect("seed");
    }
    let provider = LocalProvider::new(root.path().to_path_buf());
    let streams = [
        (
            "src",
            provider
                .watch(&VPath::parse("/src").expect("vpath"))
                .expect("watch"),
        ),
        (
            "dst",
            provider
                .watch(&VPath::parse("/dst").expect("vpath"))
                .expect("watch"),
        ),
    ];
    std::thread::sleep(Duration::from_millis(200));

    // Drained concurrently, as a listing session would: an undrained channel
    // overflowing would only measure this probe.
    let drains: Vec<_> = streams
        .into_iter()
        .map(|(side, stream)| {
            std::thread::spawn(move || {
                let mut counts: BTreeMap<String, usize> = BTreeMap::new();
                let mut last = Instant::now();
                while last.elapsed() < Duration::from_secs(3) {
                    match stream.try_recv() {
                        TryRecvResult::Event(Ok(event)) => {
                            last = Instant::now();
                            *counts.entry(format!("{:?}", event.kind)).or_default() += 1;
                        }
                        TryRecvResult::Event(Err(err)) => {
                            last = Instant::now();
                            *counts.entry(format!("Err({err})")).or_default() += 1;
                        }
                        TryRecvResult::Terminated => break,
                        TryRecvResult::Empty => std::thread::sleep(Duration::from_millis(1)),
                    }
                }
                (side, counts)
            })
        })
        .collect();

    let started = Instant::now();
    for i in 0..N {
        let name = format!("f{i:05}.txt");
        std::fs::rename(src.join(&name), dst.join(&name)).expect("move");
    }
    let moved_in = started.elapsed();
    for drain in drains {
        let (side, counts) = drain.join().expect("drain");
        println!("moved {N} files in {moved_in:?}; {side} events: {counts:?}");
    }
}
