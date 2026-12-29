//! The fault *scheduler*: what fails, and when.
//!
//! Every test here asserts the **observable consequence** — which call
//! returned an error, how many bytes reached the medium, what a listing shows
//! afterwards — never that a hook was reached. A schedule that accepted a
//! description and quietly never fired would make every future data-safety
//! test pass vacuously, so each test also asserts the schedule was *consumed*
//! (see [`FakeVfs::unfired_faults`](super::FakeVfs::unfired_faults)).

use std::time::Duration;

use proptest::prelude::*;
use quickthorn_core::Clock;
use quickthorn_vfs::{
    DeleteMode, ListOptions, RenameOptions, VPath, VfsError, VfsProvider, WriteOptions,
};

use super::{FakeVfs, FaultReport, FaultRule, OpKind, StagedWrite};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn denied() -> VfsError {
    VfsError::Other {
        message: "injected denial".to_owned(),
    }
}

#[test]
fn provider_identity_opt_in_preserves_in_memory_operations() {
    let local = FakeVfs::builder()
        .dir("/logical")
        .file("/logical/a.txt", 3)
        .build()
        .with_kind(quickthorn_vfs::ProviderKind::Local);
    assert_eq!(
        FakeVfs::empty().kind(),
        quickthorn_vfs::ProviderKind::Virtual
    );
    assert_eq!(local.kind(), quickthorn_vfs::ProviderKind::Local);
    assert_eq!(
        local
            .metadata(&vp("/logical/a.txt"))
            .expect("fake metadata")
            .size,
        3
    );
    assert!(
        local.to_os_path(&vp("/logical/a.txt")).is_err(),
        "an identity opt-in never supplies an OS path"
    );
}

/// Names visible in `dir`'s listing, in listing order.
fn listing(vfs: &FakeVfs, dir: &str) -> Vec<String> {
    vfs.list(&vp(dir), ListOptions::default())
        .expect("list must succeed")
        .map(|entry| entry.expect("entry").name.display())
        .collect()
}

fn read_all(vfs: &FakeVfs, path: &str) -> Vec<u8> {
    vfs.read(&vp(path))
        .expect("read must succeed")
        .read_to_end()
        .expect("read to end")
}

fn write_all(vfs: &FakeVfs, path: &str, bytes: &[u8]) {
    let mut handle = vfs
        .write(&vp(path), WriteOptions::default())
        .expect("write must open");
    handle.write_all(bytes).expect("write_all");
    handle.finish().expect("finish must publish");
}

/// Assert every scheduled fault fired, naming the ones that did not.
///
/// A schedule that never matched — misspelt path, wrong operation kind —
/// otherwise looks exactly like a passing test.
fn assert_all_fired(vfs: &FakeVfs) {
    let unfired = vfs.unfired_faults();
    assert!(
        unfired.is_empty(),
        "scheduled faults that never fired: {unfired:?}"
    );
}

// ---------------------------------------------- scoping by path and kind ---

/// The Phase-1 hook still means what it meant: `Fault::Error` on a path makes
/// every `list` of it fail, from the first call.
#[test]
fn the_legacy_error_hook_still_fails_every_list_of_its_path() {
    let mut vfs = FakeVfs::builder().dir("/").dir("/locked").build();
    vfs.inject(&vp("/locked"), super::Fault::Error(denied()));

    for attempt in 0..3 {
        match vfs.list(&vp("/locked"), ListOptions::default()) {
            Err(VfsError::Other { message }) => assert_eq!(message, "injected denial"),
            other => panic!("attempt {attempt} expected Other, got {other:?}"),
        }
    }
    // A sibling directory is untouched.
    assert_eq!(listing(&vfs, "/"), vec!["locked".to_owned()]);
    assert_all_fired(&vfs);
}

/// Scoping by path alone would make a copy untestable: failing the write
/// would fail the read of the same file too.
#[test]
fn a_write_fault_leaves_read_list_and_metadata_on_the_same_path_working() {
    let vfs = FakeVfs::builder().dir("/").build();
    write_all(&vfs, "/a.txt", b"still readable");
    vfs.schedule(FaultRule::fail(OpKind::Write, denied()).on_path(&vp("/a.txt")));

    assert!(matches!(
        vfs.write(&vp("/a.txt"), WriteOptions::default()),
        Err(VfsError::Other { .. })
    ));
    assert_eq!(read_all(&vfs, "/a.txt"), b"still readable");
    assert_eq!(vfs.metadata(&vp("/a.txt")).expect("metadata").size, 14);
    assert_eq!(listing(&vfs, "/"), vec!["a.txt".to_owned()]);
    assert_all_fired(&vfs);
}

/// ...and the mirror image: a fault on one path must not touch its siblings.
#[test]
fn a_fault_on_one_path_leaves_the_same_operation_on_another_path_working() {
    let vfs = FakeVfs::builder().dir("/").build();
    vfs.schedule(FaultRule::fail(OpKind::Mkdir, denied()).on_path(&vp("/blocked")));

    assert!(matches!(
        vfs.mkdir(&vp("/blocked")),
        Err(VfsError::Other { .. })
    ));
    vfs.mkdir(&vp("/allowed"))
        .expect("a sibling path is unaffected");

    assert_eq!(listing(&vfs, "/"), vec!["allowed".to_owned()]);
    assert_all_fired(&vfs);
}

// ------------------------------------------------------- fail after calls ---

/// The §8.1 shape: `EACCES` on the third call, not on the first.
#[test]
fn a_fault_scheduled_after_two_calls_lets_the_first_two_through() {
    let vfs = FakeVfs::builder().dir("/").build();
    vfs.schedule(FaultRule::fail(OpKind::Mkdir, denied()).after_calls(2));

    vfs.mkdir(&vp("/one")).expect("first call succeeds");
    vfs.mkdir(&vp("/two")).expect("second call succeeds");
    assert!(matches!(
        vfs.mkdir(&vp("/three")),
        Err(VfsError::Other { .. })
    ));
    assert!(matches!(
        vfs.mkdir(&vp("/four")),
        Err(VfsError::Other { .. })
    ));

    // The medium is the assertion: exactly the first two directories exist.
    assert_eq!(listing(&vfs, "/"), vec!["one".to_owned(), "two".to_owned()]);

    let report = vfs.fault_reports();
    assert_eq!(report.len(), 1);
    assert_eq!(report[0].fired, 2, "the schedule must report as consumed");
    assert_eq!(report[0].calls_seen, 4);
    assert_all_fired(&vfs);
}

/// The guard against the harness lulling us: a schedule whose path is
/// misspelt never matches, and that MUST be detectable.
#[test]
fn a_schedule_that_never_matched_is_reported_as_unfired() {
    let vfs = FakeVfs::builder().dir("/").build();
    vfs.schedule(FaultRule::fail(OpKind::Mkdir, denied()).on_path(&vp("/mispelt")));

    vfs.mkdir(&vp("/misspelt"))
        .expect("the real path is not targeted");

    let unfired = vfs.unfired_faults();
    assert_eq!(unfired.len(), 1);
    assert!(
        format!("{:?}", unfired[0]).contains("/mispelt"),
        "the report must name the target that never matched: {unfired:?}"
    );
}

// ------------------------------------------------------- fail after bytes ---

/// `ENOSPC` at byte N: the write must accept **exactly** N bytes and only
/// then fail.
///
/// The bytes are counted through [`FakeVfs::inspect`](super::FakeVfs::inspect)
/// while the handle is still open, because `finish` is no longer available as
/// a witness: a failed chunk poisons the handle and publication is refused
/// (see [`WriteHandle::finish`](quickthorn_vfs::WriteHandle::finish)). That is the
/// point of inspecting the staging area rather than the published tree — the
/// bytes that landed are observable without anyone being allowed to publish
/// them.
#[test]
fn a_byte_budget_accepts_exactly_n_bytes_and_then_fails() {
    let vfs = FakeVfs::builder().dir("/").build();
    let dest = vp("/big.bin");
    vfs.schedule(FaultRule::fail(OpKind::WriteChunk, denied()).after_bytes(4));

    let mut handle = vfs
        .write(&dest, WriteOptions::default())
        .expect("write must open");
    assert_eq!(
        handle
            .write(b"0123456789")
            .expect("the budget is not spent"),
        4,
        "the accept must stop exactly on the budget"
    );
    assert!(matches!(
        handle.write(b"456789"),
        Err(VfsError::Other { .. })
    ));

    assert_eq!(
        vfs.inspect(&vp("/")).expect("inspect").staged,
        vec![StagedWrite {
            dest: dest.clone(),
            bytes: 4,
        }],
        "exactly the budgeted bytes must have reached the staging slot"
    );
    assert!(
        handle.finish().is_err(),
        "a failed chunk must leave the handle unable to publish"
    );
    assert!(matches!(
        vfs.metadata(&dest),
        Err(VfsError::NotFound { .. })
    ));
    assert_eq!(
        vfs.inspect(&vp("/")).expect("inspect").staged,
        Vec::new(),
        "the refused publish must still release the staging slot"
    );

    let report = vfs.fault_reports();
    assert_eq!(report[0].bytes_seen, 4);
    assert_eq!(report[0].fired, 1);
    assert_all_fired(&vfs);
}

/// The same budget spent across many small chunks: the byte offset the fault
/// fires at is a property of the bytes, not of the chunking.
#[test]
fn a_byte_budget_is_spent_across_chunks_not_per_chunk() {
    let vfs = FakeVfs::builder().dir("/").build();
    let dest = vp("/big.bin");
    vfs.schedule(FaultRule::fail(OpKind::WriteChunk, denied()).after_bytes(5));

    let mut handle = vfs
        .write(&dest, WriteOptions::default())
        .expect("write must open");
    let mut accepted = 0usize;
    let payload = b"abcdefghij";
    // Bounded on purpose: a budget that never fires would otherwise spin here
    // forever, and a hanging test is a far worse signal than a failing one.
    let mut offers = 0;
    let outcome = loop {
        offers += 1;
        assert!(
            offers <= payload.len(),
            "the budget must fire within {} offers, not run forever",
            payload.len()
        );
        match handle.write(&payload[accepted..]) {
            Ok(taken) => accepted += taken,
            Err(err) => break err,
        }
    };
    assert!(matches!(outcome, VfsError::Other { .. }));
    assert_eq!(accepted, 5);

    assert_eq!(
        vfs.inspect(&vp("/")).expect("inspect").staged,
        vec![StagedWrite {
            dest: dest.clone(),
            bytes: 5,
        }],
        "the budget is spent by bytes, however the caller chunked them"
    );
    assert_all_fired(&vfs);
}

/// A zero-byte budget fails before anything is accepted at all — the
/// degenerate case the old always-on hook was the *only* case of.
///
/// Even here nothing may be published: an empty file at the destination is
/// still a file the caller never completed, and over an existing entry it
/// would be a truncation.
#[test]
fn a_zero_byte_budget_fails_the_very_first_chunk() {
    let vfs = FakeVfs::builder().dir("/").build();
    let dest = vp("/empty.bin");
    vfs.schedule(FaultRule::fail(OpKind::WriteChunk, denied()).after_bytes(0));

    let mut handle = vfs
        .write(&dest, WriteOptions::default())
        .expect("write must open");
    assert!(matches!(handle.write(b"x"), Err(VfsError::Other { .. })));
    assert_eq!(
        vfs.inspect(&vp("/")).expect("inspect").staged,
        vec![StagedWrite {
            dest: dest.clone(),
            bytes: 0,
        }],
        "the slot exists and holds nothing — the budget fired before the first byte"
    );
    assert!(handle.finish().is_err(), "a failed chunk is terminal");

    assert_eq!(listing(&vfs, "/"), Vec::<String>::new());
    assert_all_fired(&vfs);
}

/// The `vfs-write` scenario "A failed write leaves the previous content
/// intact", against a destination that **already had content**.
///
/// Every other byte-budget test here writes to a fresh path, where "nothing
/// was published" is the whole story. The dangerous case is the overwrite: a
/// caller that survived an `ENOSPC` five bytes into replacing a 61-byte file
/// must not be able to leave the user holding five bytes. The original is read
/// back in full, byte for byte, and its size checked separately so a
/// same-length corruption could not pass either.
#[test]
fn a_failed_overwrite_leaves_the_original_content_intact_and_complete() {
    let vfs = FakeVfs::builder().dir("/").build();
    let original = b"the original content, comfortably longer than the replacement";
    write_all(&vfs, "/a.txt", original);
    let dest = vp("/a.txt");
    vfs.schedule(
        FaultRule::fail(OpKind::WriteChunk, denied())
            .on_path(&dest)
            .after_bytes(5),
    );

    let mut handle = vfs
        .write(&dest, WriteOptions::default())
        .expect("write must open");
    assert!(
        handle.write_all(b"REPLACEMENT").is_err(),
        "the overwrite must fail partway"
    );
    assert_eq!(
        vfs.inspect(&vp("/")).expect("inspect").staged,
        vec![StagedWrite {
            dest: dest.clone(),
            bytes: 5,
        }],
        "five bytes of the replacement landed — in the staging slot, not at the destination"
    );
    assert!(
        handle.finish().is_err(),
        "the caller must not be able to publish a five-byte prefix over the original"
    );

    assert_eq!(
        read_all(&vfs, "/a.txt"),
        original,
        "a failed overwrite must not disturb a byte of the original"
    );
    assert_eq!(
        vfs.metadata(&dest).expect("metadata").size,
        original.len() as u64,
        "not a truncated result either"
    );
    assert_eq!(vfs.inspect(&vp("/")).expect("inspect").staged, Vec::new());
    assert_all_fired(&vfs);
}

// ------------------------------------------------------------ short write ---

/// A short write is **not** a failure: it reports accepting fewer bytes than
/// offered, and a caller that ignores the count silently loses the rest.
#[test]
fn a_short_write_accepts_fewer_bytes_without_an_error() {
    let vfs = FakeVfs::builder().dir("/").build();
    let dest = vp("/short.bin");
    vfs.schedule(FaultRule::short_write(3).on_path(&dest));

    let mut handle = vfs
        .write(&dest, WriteOptions::default())
        .expect("write must open");
    let accepted = handle
        .write(b"0123456789")
        .expect("a short write must not be an error");
    assert_eq!(accepted, 3);
    // The caller here is the one that ignores the count: it finishes as if
    // all ten bytes had landed.
    handle.finish().expect("finish");

    assert_eq!(
        read_all(&vfs, "/short.bin"),
        b"012",
        "ignoring the accepted count must lose the remainder"
    );
    assert_eq!(vfs.metadata(&dest).expect("metadata").size, 3);
    assert_all_fired(&vfs);
}

/// ...and the caller that *honours* the count loses nothing: `write_all`
/// re-offers the remainder until everything lands.
#[test]
fn a_caller_that_re_offers_the_remainder_still_writes_every_byte() {
    let vfs = FakeVfs::builder().dir("/").build();
    let dest = vp("/whole.bin");
    vfs.schedule(FaultRule::short_write(3).on_path(&dest));

    let mut handle = vfs
        .write(&dest, WriteOptions::default())
        .expect("write must open");
    handle
        .write_all(b"0123456789")
        .expect("short writes are not failures");
    handle.finish().expect("finish");

    assert_eq!(read_all(&vfs, "/whole.bin"), b"0123456789");
    assert_all_fired(&vfs);
}

/// A cap of zero must not become "accept nothing" — that would spin
/// `write_all` forever, so `WriteHandle` rejects it with a typed error and
/// the scheduled *short write* would arrive as a *failure*.
#[test]
fn a_zero_cap_short_write_still_accepts_one_byte_rather_than_erroring() {
    let vfs = FakeVfs::builder().dir("/").build();
    let dest = vp("/one.bin");
    vfs.schedule(FaultRule::short_write(0).on_path(&dest));

    let mut handle = vfs
        .write(&dest, WriteOptions::default())
        .expect("write must open");
    let accepted = handle
        .write(b"0123456789")
        .expect("a short write must never surface as an error");
    assert_eq!(accepted, 1);
    handle.finish().expect("finish");

    assert_eq!(read_all(&vfs, "/one.bin"), b"0");
    assert_all_fired(&vfs);
}

/// Counting is per operation kind: a `delete` fault does not consume the
/// budget of a `rename` fault, and vice versa.
#[test]
fn call_counts_are_kept_per_operation_kind() {
    let vfs = FakeVfs::builder().dir("/").build();
    write_all(&vfs, "/a.txt", b"a");
    write_all(&vfs, "/b.txt", b"b");
    vfs.schedule(FaultRule::fail(OpKind::Delete, denied()).after_calls(1));

    // Renames do not advance the delete rule's counter.
    vfs.rename(&vp("/a.txt"), &vp("/x.txt"), RenameOptions::default())
        .expect("rename");
    vfs.rename(&vp("/b.txt"), &vp("/y.txt"), RenameOptions::default())
        .expect("rename");

    vfs.delete(&vp("/x.txt"), DeleteMode::Single)
        .expect("the first delete is still allowed");
    assert!(matches!(
        vfs.delete(&vp("/y.txt"), DeleteMode::Single),
        Err(VfsError::Other { .. })
    ));

    assert_eq!(listing(&vfs, "/"), vec!["y.txt".to_owned()]);
    assert_all_fired(&vfs);
}

// ------------------------------------------------------- injected latency ---

/// A full day of injected latency, and the suite still runs in milliseconds —
/// because nothing sleeps. The delay is charged to the injected clock, which
/// is the only clock the harness has; if it were charged to wall time this
/// test would never finish rather than fail.
#[test]
fn injected_latency_is_charged_to_the_test_clock_and_nothing_waits_on_wall_time() {
    let vfs = FakeVfs::builder().dir("/").file("/slow.bin", 3).build();
    let clock = vfs.clock();
    let a_day = Duration::from_secs(24 * 60 * 60);
    vfs.schedule(FaultRule::delay(OpKind::Read, a_day).on_path(&vp("/slow.bin")));

    let before = clock.now();
    let bytes = read_all(&vfs, "/slow.bin");

    assert_eq!(bytes, vec![0u8; 3], "a delayed operation still completes");
    assert_eq!(clock.now() - before, a_day);
    assert_all_fired(&vfs);
}

/// `FaultRule::delay` on `list` charges the same clock — the substrate listing
/// deadline tests share with `ListingSession` via `vfs.clock()`.
#[test]
fn list_delay_charges_the_fake_vfs_clock() {
    let vfs = FakeVfs::builder().dir("/").file("/a.txt", 1).build();
    let clock = vfs.clock();
    let charge = Duration::from_millis(250);
    vfs.schedule(FaultRule::delay(OpKind::List, charge).on_path(&vp("/")));

    let before = clock.now();
    let names = listing(&vfs, "/");
    assert_eq!(names, vec!["a.txt"]);
    assert_eq!(clock.now() - before, charge);
    assert_all_fired(&vfs);
}

/// Hang blocks the call until release — models a stuck network mount without
/// burning wall-clock on a Delay that returns immediately after charging.
#[test]
fn list_hang_blocks_until_gate_released() {
    use std::sync::Arc;
    use std::thread;

    let vfs = Arc::new(FakeVfs::builder().dir("/").file("/a.txt", 1).build());
    let (rule, gate) = FaultRule::hang(OpKind::List);
    vfs.schedule(rule.on_path(&vp("/")));

    let vfs_thread = Arc::clone(&vfs);
    let handle = thread::spawn(move || listing(&vfs_thread, "/"));

    assert!(
        gate.wait_until_entered(Duration::from_secs(2)),
        "list must enter the hang"
    );
    assert!(
        !handle.is_finished(),
        "list must still be blocked before release"
    );
    gate.release();
    let names = handle.join().expect("list thread");
    assert_eq!(names, vec!["a.txt"]);
    assert_all_fired(&vfs);
}

/// A hung call blocks only itself: a second call on the same instance runs
/// and can hang on the same gate at the same time, so a caller that runs
/// work concurrently is observable as several simultaneous waiters
/// (`copy-engine-throughput` task 5.2 proves its parallel batch this way).
#[test]
fn a_hung_call_leaves_other_calls_free_and_concurrent_waiters_are_counted() {
    use std::sync::Arc;
    use std::thread;

    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/")
            .file("/a.txt", 1)
            .file("/b.txt", 1)
            .build(),
    );
    let (rule, gate) = FaultRule::hang(OpKind::Metadata);
    vfs.schedule(rule);

    let handles: Vec<_> = ["/a.txt", "/b.txt"]
        .into_iter()
        .map(|path| {
            let vfs = Arc::clone(&vfs);
            thread::spawn(move || vfs.metadata(&vp(path)).map(|meta| meta.size))
        })
        .collect();

    // Released whatever the answer, so a regression fails instead of
    // hanging the suite.
    let both = gate.wait_until_waiting(2, Duration::from_secs(5));
    gate.release();
    for handle in handles {
        assert_eq!(handle.join().expect("metadata thread").ok(), Some(1));
    }
    assert!(both, "both calls must be inside the hang at once");
    assert_eq!(gate.waiting(), 0, "released waiters are no longer counted");
    assert_all_fired(&vfs);
}

/// Task 2.5: retargets the old `hung_list_trips_slow_then_timeout_under_
/// shared_session_clock`, which asserted the now-removed `first_batch_by`
/// timeout (Slow then Failed with `ListingTimeout`). Matches the
/// `fault-injection` capability spec's "Delayed list trips slow then
/// stalled under TestClock" scenario: hang `list`, share `vfs.clock()` with
/// the session, advance past the indicator then the stall threshold — Slow
/// then Stalled, remains incomplete, records no listing error.
#[test]
fn hung_list_trips_slow_then_stalled_under_shared_session_clock() {
    use std::sync::Arc;
    use std::thread;
    use std::time::Instant;

    use quickthorn_core::{EnumerationPhase, ListingDeadlinePolicy, ListingSession};
    use quickthorn_vfs::VPath;

    let vfs = FakeVfs::builder().dir("/").file("/a.txt", 1).build();
    let clock = vfs.clock();
    let (rule, gate) = FaultRule::hang(OpKind::List);
    let root = VPath::parse("/").expect("root");
    vfs.schedule(rule.on_path(&root));

    let policy = ListingDeadlinePolicy {
        slow_after: Duration::from_millis(50),
        stall_after: Duration::from_millis(200),
        hard_deadline: Duration::from_millis(500),
    };
    let session =
        ListingSession::open_with_deadlines(Arc::new(vfs), root, Arc::new(clock.clone()), policy)
            .expect("open");

    assert!(gate.wait_until_entered(Duration::from_secs(2)));

    clock.advance(policy.slow_after);
    let deadline = Instant::now() + Duration::from_secs(2);
    while session.enumeration_phase() != EnumerationPhase::Slow {
        assert!(Instant::now() < deadline, "never reached Slow");
        thread::yield_now();
        thread::sleep(Duration::from_millis(1));
    }
    assert!(!session.is_complete(), "Slow is still incomplete");

    clock.advance(policy.stall_after - policy.slow_after);
    let deadline = Instant::now() + Duration::from_secs(2);
    while session.enumeration_phase() != EnumerationPhase::Stalled {
        assert!(Instant::now() < deadline, "never reached Stalled");
        thread::yield_now();
        thread::sleep(Duration::from_millis(1));
    }
    assert!(!session.is_complete(), "Stalled must stay incomplete");
    assert!(
        session.first_error().is_none(),
        "elapsed time must not record a listing error"
    );

    // query_window stays non-blocking while stalled, and reports no error.
    let q_started = Instant::now();
    let window = session.query_window(0, 10);
    assert!(q_started.elapsed() < Duration::from_millis(100));
    assert!(window.listing_error.is_none());

    gate.release();
}

/// Simulated time moves only when something steps the clock: an untargeted
/// operation moves it not at all, each targeted call moves it by exactly the
/// scheduled amount, and the test can still step it itself.
#[test]
fn simulated_time_advances_only_as_the_clock_is_stepped() {
    let vfs = FakeVfs::builder().dir("/").file("/slow.bin", 1).build();
    let clock = vfs.clock();
    let tick = Duration::from_secs(90);
    vfs.schedule(FaultRule::delay(OpKind::Read, tick).on_path(&vp("/slow.bin")));

    let origin = clock.now();
    vfs.metadata(&vp("/slow.bin")).expect("metadata");
    let _ = listing(&vfs, "/");
    assert_eq!(
        clock.now(),
        origin,
        "operations the rule does not target must not move the clock"
    );

    vfs.read(&vp("/slow.bin")).expect("first delayed read");
    assert_eq!(clock.now() - origin, tick);
    vfs.read(&vp("/slow.bin")).expect("second delayed read");
    assert_eq!(clock.now() - origin, tick * 2);

    clock.advance(Duration::from_secs(10));
    assert_eq!(clock.now() - origin, tick * 2 + Duration::from_secs(10));

    assert_eq!(vfs.fault_reports()[0].fired, 2);
    assert_all_fired(&vfs);
}

// ------------------------------------------------ composing over a sequence ---

/// The shape 3A-ii's fault matrix is built on: **the second write of the
/// fourth file**. The first three files complete, the fourth fails on its
/// second chunk, and the fifth is untouched.
#[test]
fn the_second_write_of_the_fourth_file_fails_and_leaves_the_sequence_otherwise_intact() {
    let vfs = FakeVfs::builder().dir("/").build();
    vfs.schedule(
        FaultRule::fail(OpKind::WriteChunk, denied())
            .on_nth_path(4)
            .after_calls(1),
    );

    let files = ["/f1.bin", "/f2.bin", "/f3.bin", "/f4.bin", "/f5.bin"];
    let mut failed = Vec::new();
    for name in files {
        let mut handle = vfs
            .write(&vp(name), WriteOptions::default())
            .expect("write must open");
        let mut ok = true;
        for chunk in [b"AA".as_slice(), b"BB".as_slice()] {
            if handle.write_all(chunk).is_err() {
                ok = false;
                failed.push(name.to_owned());
                break;
            }
        }
        if ok {
            handle.finish().expect("finish must publish");
        }
        // Otherwise the handle is dropped, which abandons the write.
    }

    assert_eq!(failed, vec!["/f4.bin".to_owned()]);
    assert_eq!(
        listing(&vfs, "/"),
        vec![
            "f1.bin".to_owned(),
            "f2.bin".to_owned(),
            "f3.bin".to_owned(),
            "f5.bin".to_owned()
        ]
    );
    for kept in ["/f1.bin", "/f2.bin", "/f3.bin", "/f5.bin"] {
        assert_eq!(read_all(&vfs, kept), b"AABB", "{kept} must be complete");
    }
    assert!(matches!(
        vfs.metadata(&vp("/f4.bin")),
        Err(VfsError::NotFound { .. })
    ));
    assert_eq!(
        vfs.in_flight_writes(),
        0,
        "the abandoned write must leave no staging slot"
    );
    assert_all_fired(&vfs);
}

/// The other half of composition: a budget spent **across** the sequence —
/// "`ENOSPC` after five bytes, whichever file we are on".
#[test]
fn a_sequence_wide_byte_budget_fires_on_whichever_file_crosses_it() {
    let vfs = FakeVfs::builder().dir("/").build();
    vfs.schedule(FaultRule::fail(OpKind::WriteChunk, denied()).after_bytes(5));

    for name in ["/g1.bin", "/g2.bin", "/g3.bin", "/g4.bin"] {
        let mut handle = vfs
            .write(&vp(name), WriteOptions::default())
            .expect("write must open");
        if handle.write_all(b"AB").is_ok() {
            handle.finish().expect("finish must publish");
        }
    }

    // 2 + 2 land whole; the fifth byte is the last the budget allows, so the
    // third file dies mid-write and the fourth never gets a byte.
    assert_eq!(
        listing(&vfs, "/"),
        vec!["g1.bin".to_owned(), "g2.bin".to_owned()]
    );
    assert_eq!(read_all(&vfs, "/g1.bin"), b"AB");
    assert_eq!(read_all(&vfs, "/g2.bin"), b"AB");
    assert_eq!(vfs.fault_reports()[0].bytes_seen, 5);
    assert_eq!(vfs.in_flight_writes(), 0);
    assert_all_fired(&vfs);
}

// -------------------------------------------------------------- determinism ---

/// One chunk write, as observed by the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Step {
    file: usize,
    call: usize,
    offset_before: usize,
    outcome: Result<usize, String>,
}

/// What one run of the scenario produced: every chunk write with the call
/// index and byte offset it happened at, the resulting listing and contents,
/// and what each rule reports having consumed.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Run {
    steps: Vec<Step>,
    listing: Vec<String>,
    contents: Vec<(String, Vec<u8>)>,
    reports: Vec<FaultReport>,
}

/// Drive `files` files of `chunks` chunks each through a fresh `FakeVfs`
/// carrying two overlapping rules, recording exactly where each fault fired.
fn run_scenario(
    files: usize,
    chunks: usize,
    chunk_len: usize,
    fail_after_calls: u64,
    short_cap: usize,
    nth: usize,
) -> Run {
    let vfs = FakeVfs::builder().dir("/").build();
    vfs.schedule(FaultRule::short_write(short_cap).on_nth_path(2));
    vfs.schedule(
        FaultRule::fail(OpKind::WriteChunk, denied())
            .on_nth_path(nth)
            .after_calls(fail_after_calls),
    );

    let names: Vec<String> = (0..files).map(|i| format!("/s{i}.bin")).collect();
    let payload: Vec<u8> = (0..chunk_len).map(|i| b'a' + (i % 26) as u8).collect();

    let mut steps = Vec::new();
    for (file, name) in names.iter().enumerate() {
        let mut handle = vfs
            .write(&vp(name), WriteOptions::default())
            .expect("write must open");
        let mut offset = 0usize;
        let mut alive = true;
        for call in 0..chunks {
            let outcome = match handle.write(&payload) {
                Ok(accepted) => Ok(accepted),
                Err(err) => Err(format!("{err:?}")),
            };
            steps.push(Step {
                file,
                call,
                offset_before: offset,
                outcome: outcome.clone(),
            });
            match outcome {
                Ok(accepted) => offset += accepted,
                Err(_) => {
                    alive = false;
                    break;
                }
            }
        }
        if alive {
            handle.finish().expect("finish must publish");
        }
    }

    let listing: Vec<String> = vfs
        .list(&vp("/"), ListOptions::default())
        .expect("list")
        .map(|entry| entry.expect("entry").name.display())
        .collect();
    let contents: Vec<(String, Vec<u8>)> = names
        .iter()
        .filter_map(|name| {
            vfs.read(&vp(name))
                .ok()
                .map(|mut handle| (name.clone(), handle.read_to_end().expect("read")))
        })
        .collect();

    Run {
        steps,
        listing,
        contents,
        reports: vfs.fault_reports(),
    }
}

proptest! {
    /// A scheduled fault must fire at the identical call and byte offset on
    /// every run of the same sequence. Anything that made the firing point
    /// depend on hash iteration order, thread scheduling or wall time would
    /// show up here as a diverging run — and a crash-safety suite that fires
    /// somewhere different each time gets re-run until green, then ignored.
    #[test]
    fn a_schedule_fires_at_the_identical_call_and_byte_offset_on_every_run(
        files in 1usize..5,
        chunks in 1usize..6,
        chunk_len in 1usize..7,
        fail_after_calls in 0u64..8,
        short_cap in 0usize..5,
        nth in 1usize..6,
    ) {
        let first = run_scenario(files, chunks, chunk_len, fail_after_calls, short_cap, nth);
        for repeat in 1..6 {
            let again = run_scenario(files, chunks, chunk_len, fail_after_calls, short_cap, nth);
            prop_assert_eq!(&again, &first, "run {} diverged from the first", repeat);
        }
    }
}

/// The scenario the property test generalises, pinned as a concrete example
/// so a regression names a firing point rather than a diff of two runs.
#[test]
fn the_recorded_firing_point_is_a_call_index_and_a_byte_offset() {
    let run = run_scenario(3, 4, 3, 2, 2, 3);

    let fired: Vec<&Step> = run
        .steps
        .iter()
        .filter(|step| step.outcome.is_err())
        .collect();
    assert_eq!(fired.len(), 1, "exactly one chunk write must fail");
    assert_eq!(
        fired[0].file, 2,
        "the third file (0-based) carries the fault"
    );
    assert_eq!(fired[0].call, 2, "after two calls, the third fails");
    assert_eq!(
        fired[0].offset_before, 6,
        "two whole 3-byte chunks landed first"
    );
    assert!(!run.listing.contains(&"s2.bin".to_owned()));
}

#[test]
fn link_contract_fake() {
    use quickthorn_vfs::{LinkKind, LinkTarget, StagingTag};
    let fs = FakeVfs::builder()
        .file("/source", 3)
        .dir("/other")
        .build()
        .with_volume(&vp("/other"), 2);
    let target = LinkTarget {
        path: vp("/source"),
        relative: None,
        staging_tag: StagingTag::new("test").unwrap(),
    };
    let link = vp("/link");
    assert!(matches!(
        fs.create_link(&vp("/other/link"), LinkKind::Hardlink, &target),
        Err(VfsError::CrossDevice { .. })
    ));
    fs.schedule(FaultRule::fail(OpKind::CreateLink, denied()).on_path(&vp("/blocked")));
    assert_eq!(
        fs.create_link(&vp("/blocked"), LinkKind::Symlink, &target),
        Err(denied())
    );
    let guard = fs
        .create_link(&link, LinkKind::Hardlink, &target)
        .unwrap()
        .guard
        .unwrap();
    assert!(matches!(
        fs.create_link(&link, LinkKind::Symlink, &target),
        Err(VfsError::AlreadyExists { .. })
    ));
    let mut write = fs.write(&link, WriteOptions::default()).unwrap();
    write.write_all(b"shared").unwrap();
    write.finish().unwrap();
    assert_eq!(
        fs.read_bounded_no_follow(&target.path, 10).unwrap(),
        b"shared"
    );
    fs.remove_link_guarded(&link, &guard).unwrap();
    assert!(fs.metadata(&target.path).is_ok());
    assert_eq!(fs.call_count(OpKind::RemoveLink), 1);
}
