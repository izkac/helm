//! Crash simulation: abandoning an in-flight write, and inspecting what
//! survived.
//!
//! # What this substrate is, and what it is not
//!
//! This is **abandon-and-inspect**: a test names the instant a write dies —
//! after N bytes or after N calls — and then asserts exactly what the medium
//! holds afterwards, published entries and leftover staging alike.
//!
//! It is **not** `ARCHITECTURE.md` §8.1's crash-and-restart simulation.
//! Killing the engine at every persisted checkpoint and restarting it needs a
//! persisted operation queue to have checkpoints *in*, and that queue arrives
//! with Phase 3A-ii. Nothing here restarts anything; the process under test
//! never dies, only a handle does.
//!
//! One further limit worth stating where it cannot be missed: in this fake a
//! leaked staging slot is unreachable by every operation **by construction**,
//! because staged bytes never enter the node map. That makes "no enumerable
//! temporary" true here for a reason that says nothing about a real
//! filesystem, where the same leftover would be an ordinary directory entry.
//! The assertion that actually earns that claim is `LocalProvider`'s (group
//! 6); [`FakeVfs::inspect`] exists so the in-memory half is at least
//! *checked* rather than assumed.

use quickthorn_vfs::{ListOptions, StagingTag, VPath, VfsError, VfsProvider, WriteOptions};

use super::{FakeVfs, FaultRule, StagedWrite};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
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
fn assert_all_fired(vfs: &FakeVfs) {
    let unfired = vfs.unfired_faults();
    assert!(
        unfired.is_empty(),
        "scheduled faults that never fired: {unfired:?}"
    );
}

fn denied() -> VfsError {
    VfsError::Other {
        message: "injected denial".to_owned(),
    }
}

// ------------------------------------------------- abandoning mid-write ---

/// The headline scenario: a write dies at a chosen byte, and the destination
/// never appears — not in a listing, not to `metadata`, not to `read`, and not
/// as a leftover staging slot.
#[test]
fn abandoning_mid_write_leaves_nothing_at_the_destination() {
    let vfs = FakeVfs::builder().dir("/").build();
    let dest = vp("/dies.bin");
    vfs.schedule(FaultRule::abandon().on_path(&dest).after_bytes(4));

    let mut handle = vfs
        .write(&dest, WriteOptions::default())
        .expect("write must open");
    assert_eq!(
        handle
            .write(b"0123456789")
            .expect("the budget is not spent"),
        4,
        "the accept must stop exactly on the byte the crash was scheduled at"
    );
    assert!(
        matches!(handle.write(b"456789"), Err(VfsError::Other { .. })),
        "the next chunk is where the process died"
    );
    assert!(
        handle.finish().is_err(),
        "a crashed handle must not be able to publish"
    );

    assert!(matches!(
        vfs.metadata(&dest),
        Err(VfsError::NotFound { .. })
    ));
    assert!(matches!(vfs.read(&dest), Err(VfsError::NotFound { .. })));
    let snapshot = vfs.inspect(&vp("/")).expect("inspect");
    assert_eq!(snapshot.names(), Vec::<String>::new());
    assert_eq!(
        snapshot.staged,
        Vec::new(),
        "the staging slot must be released, not merely unreachable"
    );
    assert_eq!(vfs.in_flight_writes(), 0);

    assert_eq!(vfs.fault_reports()[0].fired, 1, "a crash fires once");
    assert_all_fired(&vfs);
}

/// The distinction that makes "crash" a different word from "failure", tested
/// at the identical firing point so nothing else can explain the difference.
///
/// Neither one can publish — that is settled by the contract, in
/// [`WriteHandle::finish`](quickthorn_vfs::WriteHandle::finish), and it is settled
/// for both. What still differs is *when the staged content goes*:
///
/// - a **crash** discards it on the spot, at the failing chunk, because the
///   process that owned it is gone;
/// - a **failure** leaves it staged and inspectable until the caller drops or
///   finishes the handle, and hands that caller the provider's typed error to
///   act on.
///
/// That difference is the reason `Abandon` exists as an effect of its own
/// rather than as a synonym for `Fail`, so it is asserted here through
/// [`FakeVfs::inspect`](super::FakeVfs::inspect) at the moment it is
/// observable. A test asserting only "the destination is absent" would pass
/// for both.
#[test]
fn a_failure_leaves_its_staged_bytes_inspectable_and_a_crash_discards_them() {
    // Failure: four bytes land and stay staged, and the caller gets the
    // provider's own error rather than a "your handle is dead" one.
    let survived = FakeVfs::builder().dir("/").build();
    let dest = vp("/survived.bin");
    survived.schedule(
        FaultRule::fail(super::OpKind::WriteChunk, denied())
            .on_path(&dest)
            .after_bytes(4),
    );
    let mut handle = survived
        .write(&dest, WriteOptions::default())
        .expect("write must open");
    assert_eq!(handle.write(b"0123456789").expect("accept"), 4);
    match handle.write(b"456789") {
        Err(VfsError::Other { message }) => assert_eq!(
            message, "injected denial",
            "a failure reports the provider's own error, not a crash"
        ),
        other => panic!("expected the injected denial, got {other:?}"),
    }
    assert_eq!(
        survived.inspect(&vp("/")).expect("inspect").staged,
        vec![StagedWrite {
            dest: dest.clone(),
            bytes: 4,
        }],
        "a failure leaves what landed staged and inspectable"
    );
    assert!(
        handle.finish().is_err(),
        "...and still cannot publish it: the file would be a four-byte prefix"
    );
    assert_eq!(listing(&survived, "/"), Vec::<String>::new());
    assert_eq!(
        survived.inspect(&vp("/")).expect("inspect").staged,
        Vec::new(),
        "the slot is released once the caller lets go of the handle"
    );
    assert_all_fired(&survived);

    // Crash: the same four bytes land and are gone at the failing chunk,
    // before the caller can look.
    let crashed = FakeVfs::builder().dir("/").build();
    let dest = vp("/crashed.bin");
    crashed.schedule(FaultRule::abandon().on_path(&dest).after_bytes(4));
    let mut handle = crashed
        .write(&dest, WriteOptions::default())
        .expect("write must open");
    assert_eq!(handle.write(b"0123456789").expect("accept"), 4);
    match handle.write(b"456789") {
        Err(VfsError::Other { message }) => assert!(
            message.contains("simulated crash"),
            "a crash says the handle died, got {message:?}"
        ),
        other => panic!("expected the crash error, got {other:?}"),
    }
    assert_eq!(
        crashed.inspect(&vp("/")).expect("inspect").staged,
        Vec::new(),
        "a crash takes the staging slot with it, at the failing chunk"
    );
    assert!(handle.finish().is_err());
    assert!(matches!(
        crashed.metadata(&vp("/crashed.bin")),
        Err(VfsError::NotFound { .. })
    ));
    assert_eq!(listing(&crashed, "/"), Vec::<String>::new());
    assert_all_fired(&crashed);
}

/// A second handle opened after the crash still works: the process is dead,
/// not the provider. Without this, "no subsequent call can publish" would be
/// satisfiable by wedging the whole `FakeVfs`.
#[test]
fn a_crash_kills_one_handle_and_not_the_destination_itself() {
    let vfs = FakeVfs::builder().dir("/").build();
    let dest = vp("/retried.bin");
    vfs.schedule(FaultRule::abandon().on_path(&dest).after_calls(0));

    let mut doomed = vfs
        .write(&dest, WriteOptions::default())
        .expect("write must open");
    assert!(doomed.write(b"lost").is_err());
    assert!(doomed.finish().is_err());

    // The rule fires from the first chunk of every handle, so the retry can
    // only publish by writing nothing at all — which is precisely a caller
    // that recovered rather than a provider that healed.
    let retry = vfs
        .write(&dest, WriteOptions::default())
        .expect("the provider is still usable");
    retry.finish().expect("a fresh handle can still publish");

    assert_eq!(read_all(&vfs, "/retried.bin"), b"");
    assert_eq!(listing(&vfs, "/"), vec!["retried.bin".to_owned()]);
    assert_all_fired(&vfs);
}

/// A crash and a failure aimed at the same chunk are both terminal, so one
/// has to lose. Insertion order is the only tie-break the schedule has, and
/// an undecided winner here would make 3A-ii's mixed matrix fire differently
/// between runs. `unfired_faults` is deliberately not asserted empty: the
/// loser genuinely never applies, and each report is checked instead.
///
/// The winner is identified by the two things that still differ once neither
/// outcome can publish: the error the caller is handed, and whether the
/// staging slot is still there afterwards.
#[test]
fn between_a_crash_and_a_failure_on_one_chunk_the_first_scheduled_wins() {
    let dest = vp("/contested.bin");

    // Crash scheduled first: the handle dies and takes its staging slot.
    let crash_first = FakeVfs::builder().dir("/").build();
    crash_first.schedule(FaultRule::abandon().on_path(&dest));
    crash_first.schedule(
        FaultRule::fail(super::OpKind::WriteChunk, denied())
            .on_path(&dest)
            .after_calls(0),
    );
    let mut handle = crash_first
        .write(&dest, WriteOptions::default())
        .expect("write must open");
    match handle.write(b"x") {
        Err(VfsError::Other { message }) => assert!(
            message.contains("simulated crash"),
            "the crash won, so its error is the one the caller sees: {message:?}"
        ),
        other => panic!("expected the crash error, got {other:?}"),
    }
    assert_eq!(
        crash_first.inspect(&vp("/")).expect("inspect").staged,
        Vec::new(),
        "the crash won, so the slot is already gone"
    );
    assert!(matches!(
        crash_first.metadata(&dest),
        Err(VfsError::NotFound { .. })
    ));
    let reports = crash_first.fault_reports();
    assert_eq!((reports[0].fired, reports[1].fired), (1, 0));

    // Failure scheduled first: the caller gets the provider's error and the
    // slot survives for it to inspect.
    let fail_first = FakeVfs::builder().dir("/").build();
    fail_first.schedule(
        FaultRule::fail(super::OpKind::WriteChunk, denied())
            .on_path(&dest)
            .after_calls(0),
    );
    fail_first.schedule(FaultRule::abandon().on_path(&dest));
    let mut handle = fail_first
        .write(&dest, WriteOptions::default())
        .expect("write must open");
    match handle.write(b"x") {
        Err(VfsError::Other { message }) => assert_eq!(
            message, "injected denial",
            "the failure won, so its error is the one the caller sees"
        ),
        other => panic!("expected the injected denial, got {other:?}"),
    }
    assert_eq!(
        fail_first.inspect(&vp("/")).expect("inspect").staged,
        vec![StagedWrite {
            dest: dest.clone(),
            bytes: 0,
        }],
        "the failure won, so the slot is still there"
    );
    assert!(handle.finish().is_err(), "neither outcome may publish");
    let reports = fail_first.fault_reports();
    assert_eq!((reports[0].fired, reports[1].fired), (1, 0));
}

/// The other half of 4.1's "after N bytes **or** N calls", and the proof that
/// staged bytes are observable while a write is still in flight: the byte
/// count climbs chunk by chunk, then the crash takes the whole slot.
#[test]
fn a_crash_scheduled_after_two_calls_dies_on_the_third_chunk() {
    let vfs = FakeVfs::builder().dir("/").build();
    let dest = vp("/counted.bin");
    vfs.schedule(FaultRule::abandon().on_path(&dest).after_calls(2));

    let mut handle = vfs
        .write(&dest, WriteOptions::default())
        .expect("write must open");
    for expected in [3u64, 6] {
        handle
            .write_all(b"abc")
            .expect("the call budget is not spent");
        assert_eq!(
            vfs.inspect(&vp("/")).expect("inspect").staged,
            vec![StagedWrite {
                dest: dest.clone(),
                bytes: expected,
            }],
            "an in-flight write must be inspectable, with the bytes it has taken"
        );
    }

    assert!(
        matches!(handle.write(b"abc"), Err(VfsError::Other { .. })),
        "the third chunk is where the process died"
    );
    assert!(handle.finish().is_err());

    let snapshot = vfs.inspect(&vp("/")).expect("inspect");
    assert_eq!(snapshot.names(), Vec::<String>::new());
    assert_eq!(snapshot.staged, Vec::new());
    assert_all_fired(&vfs);
}

// -------------------------------------------- abandoning over a survivor ---

/// A crashed overwrite must leave the previous content readable **in full** —
/// not truncated to the bytes the doomed write had taken, and not a mixture.
#[test]
fn abandoning_over_an_existing_file_leaves_the_original_intact_and_complete() {
    let vfs = FakeVfs::builder().dir("/").build();
    let original = b"the original content, comfortably longer than the replacement";
    write_all(&vfs, "/a.txt", original);
    let dest = vp("/a.txt");
    vfs.schedule(FaultRule::abandon().on_path(&dest).after_bytes(5));

    let mut handle = vfs
        .write(&dest, WriteOptions::default())
        .expect("write must open");
    assert!(
        handle.write_all(b"REPLACEMENT").is_err(),
        "the overwrite must die partway"
    );
    assert!(handle.finish().is_err());

    assert_eq!(
        read_all(&vfs, "/a.txt"),
        original,
        "an abandoned overwrite must not disturb a byte of the original"
    );
    let snapshot = vfs.inspect(&vp("/")).expect("inspect");
    assert_eq!(snapshot.names(), vec!["a.txt".to_owned()]);
    assert_eq!(snapshot.published[0].metadata.size, original.len() as u64);
    assert_eq!(snapshot.staged, Vec::new());
    assert_all_fired(&vfs);
}

// ------------------------------------------------------ medium inspection ---

/// Inspection is the point of the substrate, so it has to be able to *find* a
/// leftover, not only report its absence. In flight, the snapshot names every
/// pending destination and how far it got, in the order the handles were
/// opened; once they are gone, it says so.
#[test]
fn inspection_names_pending_writes_in_open_order_and_scopes_them_to_one_directory() {
    let vfs = FakeVfs::builder().dir("/").dir("/sub").build();
    write_all(&vfs, "/existing.txt", b"kept");

    let mut first = vfs
        .write(&vp("/pending-a.bin"), WriteOptions::default())
        .expect("open a");
    let mut second = vfs
        .write(&vp("/pending-b.bin"), WriteOptions::default())
        .expect("open b");
    let mut nested = vfs
        .write(&vp("/sub/pending-c.bin"), WriteOptions::default())
        .expect("open c");
    first.write_all(b"ab").expect("write a");
    second.write_all(b"cdefg").expect("write b");
    nested.write_all(b"hij").expect("write c");

    let root = vfs.inspect(&vp("/")).expect("inspect root");
    assert_eq!(
        root.names(),
        vec!["sub".to_owned(), "existing.txt".to_owned()],
        "an in-flight write must not appear as a published entry"
    );
    assert_eq!(
        root.staged,
        vec![
            StagedWrite {
                dest: vp("/pending-a.bin"),
                bytes: 2,
            },
            StagedWrite {
                dest: vp("/pending-b.bin"),
                bytes: 5,
            },
        ],
        "pending writes are reported in the order their handles were opened"
    );

    // Scoped to the directory asked about: the nested write belongs to /sub.
    let sub = vfs.inspect(&vp("/sub")).expect("inspect sub");
    assert_eq!(sub.names(), Vec::<String>::new());
    assert_eq!(
        sub.staged,
        vec![StagedWrite {
            dest: vp("/sub/pending-c.bin"),
            bytes: 3,
        }]
    );

    drop(first);
    drop(second);
    drop(nested);

    let after = vfs.inspect(&vp("/")).expect("inspect root");
    assert_eq!(
        after.names(),
        vec!["sub".to_owned(), "existing.txt".to_owned()],
        "the medium must hold exactly what it held before the abandoned writes"
    );
    assert_eq!(after.staged, Vec::new());
    assert_eq!(
        vfs.inspect(&vp("/sub")).expect("inspect sub").staged,
        Vec::new()
    );
    assert_eq!(vfs.in_flight_writes(), 0);
}

/// Inspection reports the medium, not the schedule: a fault that fails `list`
/// must not also silence the assertion that checks what that failure left.
#[test]
fn inspection_is_out_of_band_and_a_list_fault_does_not_blind_it() {
    let vfs = FakeVfs::builder().dir("/").build();
    write_all(&vfs, "/kept.txt", b"kept");
    vfs.schedule(FaultRule::fail(super::OpKind::List, denied()).on_path(&vp("/")));

    assert!(vfs.list(&vp("/"), ListOptions::default()).is_err());
    assert_eq!(
        vfs.inspect(&vp("/"))
            .expect("inspect must not consult the schedule")
            .names(),
        vec!["kept.txt".to_owned()]
    );
    assert_all_fired(&vfs);
}

/// Inspecting a path that is not an enumerable directory reports the same
/// typed errors `list` does, rather than an empty snapshot that would read as
/// "nothing survived".
#[test]
fn inspecting_a_missing_path_or_a_file_is_a_typed_error_not_an_empty_snapshot() {
    let vfs = FakeVfs::builder().dir("/").file("/a.txt", 3).build();

    assert!(matches!(
        vfs.inspect(&vp("/ghost")),
        Err(VfsError::NotFound { .. })
    ));
    assert!(matches!(
        vfs.inspect(&vp("/a.txt")),
        Err(VfsError::NotADirectory { .. })
    ));
}

// ------------------------------------- what a killed process leaves behind ---
//
// Everything above this line abandons a write through code that *runs*: a
// scheduled `Abandon` effect, a dropped handle, an unwound `?`. A process
// killed outright runs none of it, and the staging slot survives — the
// in-memory shape of the orphan `LocalProvider` leaves on a real disk.
//
// `mem::forget` is the model, for the same reason it is over there: it skips
// the destructor exactly as a signal would. Simulating the kill by panicking
// would unwind, run `Drop`, release the slot, and prove the opposite of what
// it claimed to.

/// Open a tagged write, accept bytes, and let the handle die with no
/// destructor. Asserts the slot really leaked before returning.
fn orphan_a_tagged_write(vfs: &FakeVfs, path: &str, tag: &str) {
    let before = vfs.inspect(&vp("/")).expect("inspect").staged.len();
    let mut handle = vfs
        .write(
            &vp(path),
            WriteOptions {
                staging_tag: Some(StagingTag::new(tag).expect("valid tag")),
                ..WriteOptions::default()
            },
        )
        .expect("write must open");
    handle.write_all(&[3u8; 512]).expect("bytes are accepted");
    std::mem::forget(handle);

    assert_eq!(
        vfs.inspect(&vp("/")).expect("inspect").staged.len(),
        before + 1,
        "the killed write must have leaked its staging slot — a test that only \
         checks the medium is clean afterwards passes against a kill that left \
         nothing to clean up"
    );
}

#[test]
fn a_killed_write_leaks_a_staging_slot_that_no_operation_can_see() {
    let vfs = FakeVfs::empty();
    write_all(&vfs, "/marker.txt", b"marker");
    orphan_a_tagged_write(&vfs, "/killed.bin", "job7-item3");

    assert_eq!(
        listing(&vfs, "/"),
        vec!["marker.txt".to_owned()],
        "an orphaned staging slot must be invisible to every operation"
    );
    assert!(matches!(
        vfs.metadata(&vp("/killed.bin")),
        Err(VfsError::NotFound { .. })
    ));
}

#[test]
fn discarding_the_recorded_tag_releases_what_the_kill_left() {
    let vfs = FakeVfs::empty();
    write_all(&vfs, "/marker.txt", b"marker");
    orphan_a_tagged_write(&vfs, "/killed.bin", "job7-item3");

    vfs.discard_incomplete(
        &vp("/killed.bin"),
        &StagingTag::new("job7-item3").expect("valid tag"),
    )
    .expect("discarding a recorded write must succeed");

    let snapshot = vfs.inspect(&vp("/")).expect("inspect");
    assert!(
        snapshot.staged.is_empty(),
        "recovery must release the slot, not merely make it unreachable — it \
         was already unreachable; got {:?}",
        snapshot.staged
    );
    assert_eq!(snapshot.names(), vec!["marker.txt".to_owned()]);
}

#[test]
fn discarding_one_tag_leaves_every_other_tags_slot_alone() {
    let vfs = FakeVfs::empty();
    orphan_a_tagged_write(&vfs, "/mine.bin", "mine");
    orphan_a_tagged_write(&vfs, "/theirs.bin", "theirs");

    vfs.discard_incomplete(&vp("/mine.bin"), &StagingTag::new("mine").expect("tag"))
        .expect("discard");

    let staged: Vec<String> = vfs
        .inspect(&vp("/"))
        .expect("inspect")
        .staged
        .iter()
        .map(|write| write.dest.display())
        .collect();
    assert_eq!(
        staged,
        vec!["/theirs.bin".to_owned()],
        "only the named tag's slot may go: the other may belong to a write \
         still in flight"
    );
}

/// The destination is half the key, not decoration.
///
/// Two writes to the *same* destination under different tags is the shape a
/// retried item produces. Matching on the tag alone would take both; matching
/// on the destination alone would take both; only the pair is correct.
#[test]
fn discarding_matches_on_destination_and_tag_together() {
    let vfs = FakeVfs::empty();
    orphan_a_tagged_write(&vfs, "/contested.bin", "attempt-1");
    orphan_a_tagged_write(&vfs, "/contested.bin", "attempt-2");
    orphan_a_tagged_write(&vfs, "/elsewhere.bin", "attempt-1");

    vfs.discard_incomplete(
        &vp("/contested.bin"),
        &StagingTag::new("attempt-1").expect("tag"),
    )
    .expect("discard");

    let mut staged: Vec<String> = vfs
        .inspect(&vp("/"))
        .expect("inspect")
        .staged
        .iter()
        .map(|write| write.dest.display())
        .collect();
    staged.sort();
    assert_eq!(
        staged,
        vec!["/contested.bin".to_owned(), "/elsewhere.bin".to_owned()],
        "the same destination under another tag, and the same tag at another \
         destination, must both survive"
    );
}

#[test]
fn discarding_a_tag_that_never_staged_anything_is_a_no_op() {
    let vfs = FakeVfs::empty();
    write_all(&vfs, "/kept.txt", b"kept");

    vfs.discard_incomplete(&vp("/never.bin"), &StagingTag::new("absent").expect("tag"))
        .expect("discarding nothing must succeed");

    assert_eq!(listing(&vfs, "/"), vec!["kept.txt".to_owned()]);
    assert_eq!(read_all(&vfs, "/kept.txt"), b"kept");
}

/// Recovery runs *after* something went wrong, so a scheduled fault must not
/// be able to make cleanup fail — that would leave the orphan it exists to
/// remove.
#[test]
fn a_scheduled_fault_cannot_sabotage_recovery() {
    let vfs = FakeVfs::empty();
    orphan_a_tagged_write(&vfs, "/killed.bin", "job7-item3");
    vfs.schedule(FaultRule::fail(
        super::OpKind::Write,
        VfsError::Io {
            message: "the disk that killed the job is still angry".to_owned(),
        },
    ));

    vfs.discard_incomplete(
        &vp("/killed.bin"),
        &StagingTag::new("job7-item3").expect("tag"),
    )
    .expect("recovery must not be schedulable to fail");

    assert!(vfs.inspect(&vp("/")).expect("inspect").staged.is_empty());
}
