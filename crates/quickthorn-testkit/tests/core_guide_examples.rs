//! The fault-injection and crash-simulation examples from
//! [`docs/core-guide.md`](../../../docs/core-guide.md), executed.
//!
//! That guide opens with "every code block below is compile-checked and was
//! executed against the real crates before being pasted here". Nothing
//! enforced it, and the claim had already gone stale: the fault-scheduling
//! examples name `FaultRule` and `OpKind`, which were `pub` inside a private
//! module and therefore unnameable by any crate but this one — a reader
//! following the guide could not compile a line of it.
//!
//! This is an **integration** test on purpose. A `#[cfg(test)]` module inside
//! the crate sees private items and would have kept the claim false while
//! passing. Here the compiler is the assertion: the examples are reachable
//! through the public API, or this file does not build.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::time::Duration;

use quickthorn_core::Clock;
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind, StagedWrite};
use quickthorn_vfs::{VPath, VfsError, VfsProvider, WriteOptions};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid path")
}

fn denied() -> VfsError {
    VfsError::Other {
        message: "permission denied".to_owned(),
    }
}

fn no_space() -> VfsError {
    VfsError::Other {
        message: "no space left on device".to_owned(),
    }
}

/// The guide's "Fault injection" schedule examples, verbatim in shape.
///
/// The guide shows them as a menu of rule forms rather than one scenario, so
/// this drives each far enough to prove it is a real rule and not a
/// description the schedule accepted and forgot.
#[test]
fn the_guides_fault_schedule_examples_compile_and_fire() {
    let vfs = FakeVfs::builder().dir("/").build();
    let dest = vp("/big.bin");
    let src = vp("/slow.bin");

    // EACCES on the third mkdir, whichever paths they are.
    vfs.schedule(FaultRule::fail(OpKind::Mkdir, denied()).after_calls(2));

    // ENOSPC at byte 1 GB of one file: the write accepts exactly that many
    // bytes, then the next chunk returns the error. Scaled down here — the
    // guide's 1 GB is the shape, not a number a test should allocate.
    vfs.schedule(
        FaultRule::fail(OpKind::WriteChunk, no_space())
            .on_path(&dest)
            .after_bytes(4),
    );

    // A torn write: accept at most 3 bytes per offer, with NO error.
    vfs.schedule(FaultRule::short_write(3).on_path(&dest));

    // Latency, charged to `vfs.clock()` — nothing sleeps.
    vfs.schedule(FaultRule::delay(OpKind::Read, Duration::from_secs(2)).on_path(&src));

    // Three mkdirs: the first two land, the third is denied.
    vfs.mkdir(&vp("/one")).expect("first mkdir");
    vfs.mkdir(&vp("/two")).expect("second mkdir");
    assert!(vfs.mkdir(&vp("/three")).is_err());

    // The short write caps each offer at three of the four the budget allows;
    // the budget then fails the next chunk.
    let mut handle = vfs.write(&dest, WriteOptions::default()).expect("open");
    assert_eq!(handle.write(b"0123456789").expect("short accept"), 3);
    assert_eq!(handle.write(b"3456789").expect("short accept"), 1);
    assert!(handle.write(b"456789").is_err());
    // Four bytes landed, and they are inspectable — but a failed chunk is
    // terminal for publication, so nothing reaches the destination.
    assert_eq!(
        vfs.inspect(&vp("/")).expect("inspect").staged,
        vec![StagedWrite {
            dest: dest.clone(),
            bytes: 4,
        }]
    );
    assert!(handle.finish().is_err());
    assert!(vfs.metadata(&dest).is_err());

    // The delay is charged to the injected clock; nothing waits on wall time.
    let clock = vfs.clock();
    let before = clock.now();
    vfs.read(&src)
        .expect_err("no such file, but the rule still fires");
    assert_eq!(clock.now() - before, Duration::from_secs(2));

    // The guide's "assert that the fault actually fired" block. Its `fired`
    // count is whatever the scenario produced — one denied mkdir here.
    assert!(
        vfs.unfired_faults().is_empty(),
        "{:?}",
        vfs.unfired_faults()
    );
    assert_eq!(vfs.fault_reports()[0].fired, 1);
}

/// The guide's "the second write of the fourth file" example, on its own
/// `FakeVfs`.
///
/// Its own, because executing the guide's rules as one block revealed a real
/// ambiguity: the ordinal counts distinct paths **that rule** has seen for its
/// operation kind, from the moment it was scheduled. Any earlier write to some
/// other path — the short-write illustration above, say — therefore consumes
/// an ordinal, and the rule lands on a file the reader did not mean. The guide
/// now says so; this test is what found it.
#[test]
fn the_guides_second_write_of_the_fourth_file_example_compiles_and_fires() {
    let vfs = FakeVfs::builder().dir("/").build();

    vfs.schedule(
        FaultRule::fail(OpKind::WriteChunk, denied())
            .on_nth_path(4)
            .after_calls(1),
    );

    for name in ["/f1.bin", "/f2.bin", "/f3.bin"] {
        let mut handle = vfs.write(&vp(name), WriteOptions::default()).expect("open");
        handle.write_all(b"AA").expect("first chunk");
        handle.write_all(b"BB").expect("second chunk");
        handle.finish().expect("publish");
    }

    let mut fourth = vfs
        .write(&vp("/f4.bin"), WriteOptions::default())
        .expect("open");
    fourth.write_all(b"AA").expect("the first chunk lands");
    assert!(fourth.write_all(b"BB").is_err(), "the second chunk fails");

    assert!(
        vfs.unfired_faults().is_empty(),
        "{:?}",
        vfs.unfired_faults()
    );
}

/// The guide's "Crash simulation — abandon and inspect" example, verbatim.
#[test]
fn the_guides_crash_simulation_example_compiles_and_runs() {
    let vfs = FakeVfs::builder().dir("/").build();

    let dest = vp("/big.bin");
    vfs.schedule(FaultRule::abandon().on_path(&dest).after_bytes(4));

    let mut handle = vfs.write(&dest, WriteOptions::default()).expect("open");
    assert_eq!(handle.write(b"0123456789").expect("accept"), 4); // stops on the budget
    assert!(handle.write(b"456789").is_err()); // the process died here
    assert!(handle.finish().is_err()); // ...and cannot publish

    let snapshot = vfs.inspect(&vp("/")).expect("inspect");
    assert_eq!(snapshot.names(), Vec::<String>::new());
    assert_eq!(snapshot.staged, Vec::new()); // no leftover staging slot

    assert!(
        vfs.unfired_faults().is_empty(),
        "{:?}",
        vfs.unfired_faults()
    );
}

/// The guide's `inject` sugar, which predates the schedule and must keep
/// meaning what it always meant.
#[test]
fn the_guides_legacy_inject_example_still_compiles_and_fires() {
    let mut vfs = FakeVfs::builder().dir("/").dir("/locked").build();
    vfs.inject(
        &vp("/locked"),
        quickthorn_testkit::Fault::Error(VfsError::Io {
            message: "permission denied: /locked".to_owned(),
        }),
    );

    let err = vfs
        .list(&vp("/locked"), quickthorn_vfs::ListOptions::default())
        .expect_err("injected fault must surface");
    assert!(matches!(err, VfsError::Io { .. }));
}
