use std::sync::atomic::AtomicUsize;

use super::*;

static LAUNCHES: AtomicUsize = AtomicUsize::new(0);

fn next_status(_: &Path, _: &AtomicBool) -> std::io::Result<&'static str> {
    LAUNCHES.fetch_add(1, Ordering::Relaxed);
    Ok("new")
}

#[test]
fn requests_during_a_slow_scan_queue_one_replacement_and_discard_the_old_result() {
    let (wake, ready) = mpsc::channel();
    let mut scans = Scans::new(next_status).with_waker(Arc::new(move || {
        wake.send(()).expect("scan completion");
    }));
    let root = PathBuf::from("fixture");
    // Reserve the running slot and hold its completion until all requests arrive.
    scans.next_generation += 1;
    let old = scans.next_generation;
    scans.running = Some((root.clone(), old));
    scans.entries.entry(root.clone()).or_default().generation = old;

    let batches = ["create", "modify", "rename", "delete"];
    for _ in batches {
        scans.request(&root, true);
    }
    let newest = scans.next_generation;
    assert_eq!(newest, old + batches.len() as u64);
    let expected_worktrees = vec![&root];
    assert_eq!(scans.queued.iter().collect::<Vec<_>>(), expected_worktrees);

    scans
        .send
        .send((root.clone(), old, Ok("obsolete")))
        .expect("old scan");
    assert!(scans.settle().is_empty());
    assert!(matches!(scans.state(&root), ScanState::Pending));

    ready
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("replacement");
    assert_eq!(scans.settle(), vec![root.clone()]);
    assert_eq!(scans.successful_generation(&root), newest);
    assert!(matches!(
        scans.state(&root),
        ScanState::Ready { status: &"new", .. }
    ));
    assert_eq!(LAUNCHES.load(Ordering::Relaxed), expected_worktrees.len());
}

#[test]
fn identical_rescan_does_not_notify_or_bump_generation_unless_refreshing_was_observed() {
    fn stable_status(_: &Path, _: &AtomicBool) -> std::io::Result<&'static str> {
        Ok("same")
    }

    let (wake, ready) = mpsc::channel();
    let mut scans = Scans::new(stable_status).with_waker(Arc::new(move || {
        wake.send(()).expect("scan completion");
    }));
    let root = PathBuf::from("stable-fixture");

    scans.request(&root, false);
    ready
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("initial scan");
    assert_eq!(scans.settle(), vec![root.clone()]);
    let initial_gen = scans.successful_generation(&root);
    assert!(initial_gen > 0);

    // Unobserved rescan with identical result: no notification and no generation bump.
    scans.request(&root, true);
    ready
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("second scan");
    assert!(scans.settle().is_empty());
    assert_eq!(scans.successful_generation(&root), initial_gen);

    // Observed refreshing rescan with identical result: notifies so header leaves
    // Refreshing, but keeps successful_generation stable so ignore cache survives.
    scans.request(&root, true);
    assert!(matches!(
        scans.state(&root),
        ScanState::Ready {
            refreshing: true,
            ..
        }
    ));
    ready
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("third scan");
    assert_eq!(scans.settle(), vec![root.clone()]);
    assert_eq!(scans.successful_generation(&root), initial_gen);
    assert!(matches!(
        scans.state(&root),
        ScanState::Ready {
            refreshing: false,
            ..
        }
    ));
}
