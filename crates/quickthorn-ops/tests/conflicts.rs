//! Conflict policy: what the destination holds afterwards.
//!
//! The load-bearing test in this file is the last one — a sweep of every
//! operation kind against every policy over an occupied destination, which
//! fails if any combination writes without authorisation. The individual
//! tests above it explain *what* each policy does; the sweep is what makes
//! "a job never silently overwrites" a fact about the code rather than a
//! sentence in a document.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;

use quickthorn_ops::{
    ConflictDecision, ConflictPolicy, Engine, JobRequest, JobSpec, JobState, OpsError,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{VPath, VfsProvider};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn engine(vfs: &Arc<FakeVfs>) -> Engine {
    Engine::new(Arc::clone(vfs) as Arc<_>, |_| {})
}

fn read(vfs: &FakeVfs, path: &str) -> Vec<u8> {
    vfs.read(&vp(path))
        .expect("read must open")
        .read_to_end()
        .expect("read must drain")
}

fn missing(vfs: &FakeVfs, path: &str) -> bool {
    vfs.metadata(&vp(path)).is_err()
}

/// What is at `path`, as bytes, or `None` if it is absent or is no longer a
/// file at all.
///
/// The sweep needs the third answer. Copying a tree onto a file of the same
/// name under `Overwrite` legitimately replaces that file with a *directory* —
/// authorised, and not something a byte comparison can express. Folding
/// "absent" and "not a file" into one `None` keeps the assertion a single
/// equality against what was originally there.
fn occupant_bytes(vfs: &FakeVfs, path: &str) -> Option<Vec<u8>> {
    let meta = vfs.metadata(&vp(path)).ok()?;
    if meta.is_dir() {
        return None;
    }
    Some(read(vfs, path))
}

/// Three sources, all three of whose destinations are already occupied.
fn three_collisions() -> Arc<FakeVfs> {
    Arc::new(
        FakeVfs::builder()
            .file_with_content("/a.txt", b"mine-a".to_vec())
            .file_with_content("/b.txt", b"mine-b".to_vec())
            .file_with_content("/c.txt", b"mine-c".to_vec())
            .dir("/dst")
            .file_with_content("/dst/a.txt", b"theirs-a".to_vec())
            .file_with_content("/dst/b.txt", b"theirs-b".to_vec())
            .file_with_content("/dst/c.txt", b"theirs-c".to_vec())
            .build(),
    )
}

fn copy_three() -> JobRequest {
    JobRequest::Copy {
        sources: vec![vp("/a.txt"), vp("/b.txt"), vp("/c.txt")],
        destination: vp("/dst"),
    }
}

// ------------------------------------------------------------- parking ---

#[test]
fn a_job_that_asks_parks_on_its_first_collision_and_writes_nothing() {
    let vfs = three_collisions();
    let engine = engine(&vfs);

    let id = engine
        .submit(JobSpec::new(copy_three(), ConflictPolicy::Ask))
        .expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));

    let summary = engine.job(id).expect("job");
    let parked = summary.parked_on.expect("the job must say what it hit");
    assert_eq!(parked.target, "/dst/a.txt");
    assert_eq!(
        parked.source.as_deref(),
        Some("/a.txt"),
        "Ask parks must name the colliding source"
    );
    assert_eq!(parked.collision.size, 8);
    assert_eq!(read(&vfs, "/dst/a.txt"), b"theirs-a");
    assert_eq!(summary.progress.items_done, 0);
}

/// The resolution is a value, not a callback: nothing the engine holds could
/// reach back to the caller, which is what keeps a socket possible between
/// the two (ADR-0004).
#[test]
fn a_parked_job_continues_once_a_decision_arrives() {
    let vfs = three_collisions();
    let engine = engine(&vfs);

    let id = engine
        .submit(JobSpec::new(copy_three(), ConflictPolicy::Ask))
        .expect("submit");
    engine.wait(id);

    engine
        .resolve_conflict(id, ConflictDecision::Overwrite, false)
        .expect("resolve");

    // One decision, one item: the job parks again on the next collision.
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    assert_eq!(read(&vfs, "/dst/a.txt"), b"mine-a");
    assert_eq!(
        read(&vfs, "/dst/b.txt"),
        b"theirs-b",
        "a decision about one file must not settle the next"
    );
    assert_eq!(
        engine
            .job(id)
            .expect("job")
            .parked_on
            .expect("parked")
            .target,
        "/dst/b.txt"
    );
}

#[test]
fn each_decision_settles_only_the_item_it_was_asked_about() {
    let vfs = three_collisions();
    let engine = engine(&vfs);

    let id = engine
        .submit(JobSpec::new(copy_three(), ConflictPolicy::Ask))
        .expect("submit");

    for decision in [
        ConflictDecision::Overwrite,
        ConflictDecision::Skip,
        ConflictDecision::Rename,
    ] {
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        engine
            .resolve_conflict(id, decision, false)
            .expect("resolve");
    }

    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
    assert_eq!(read(&vfs, "/dst/a.txt"), b"mine-a", "overwritten");
    assert_eq!(read(&vfs, "/dst/b.txt"), b"theirs-b", "skipped");
    assert_eq!(read(&vfs, "/dst/c.txt"), b"theirs-c", "renamed beside");
    assert_eq!(read(&vfs, "/dst/c (2).txt"), b"mine-c");
}

#[test]
fn resolving_a_job_that_is_not_parked_is_refused() {
    let vfs = three_collisions();
    let engine = engine(&vfs);

    let id = engine
        .submit(JobSpec::new(copy_three(), ConflictPolicy::Skip))
        .expect("submit");
    engine.wait(id);

    let err = engine
        .resolve_conflict(id, ConflictDecision::Overwrite, false)
        .expect_err("nobody asked");
    assert!(matches!(err, OpsError::InvalidRequest { .. }));

    let ghost = quickthorn_api::JobId::new(999);
    assert!(engine
        .resolve_conflict(ghost, ConflictDecision::Skip, false)
        .is_err());
}

// --------------------------------------------------------- apply to all ---

/// Also the reason this file no longer carries a
/// `a_single_decision_overrides_a_standing_apply_to_all` (FINDING-15): once
/// the standing decision is in force the job never parks again — which is what
/// this test asserts — so a one-shot answer can no longer arrive through
/// `resolve_conflict`, and the test named for that precedence rule was
/// asserting the same skip count as this one under either ordering. The rule
/// itself is pinned where the state it arbitrates can be reached, beside
/// `effective_policy` (`engine::conflict_precedence_tests`).
#[test]
fn apply_to_all_settles_every_later_collision_without_parking_again() {
    let vfs = three_collisions();
    let engine = engine(&vfs);

    let id = engine
        .submit(JobSpec::new(copy_three(), ConflictPolicy::Ask))
        .expect("submit");
    engine.wait(id);
    engine
        .resolve_conflict(id, ConflictDecision::Skip, true)
        .expect("resolve");

    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
    assert_eq!(engine.job(id).expect("job").skipped, 3);
    for name in ["a", "b", "c"] {
        assert_eq!(read(&vfs, &format!("/dst/{name}.txt")), {
            let mut expected = b"theirs-".to_vec();
            expected.extend_from_slice(name.as_bytes());
            expected
        });
    }
}

/// Apply-to-all binds *that* job. A second job with its own policy is
/// unaffected — the decision was about one operation, not about the queue.
///
/// Both jobs are submitted **before** the decision is made. Submitting the
/// second afterwards would prove nothing: a leak into other jobs' records
/// cannot reach a record that does not exist yet, and the test would pass
/// against an engine that broadcast every decision to every job it could see.
#[test]
fn apply_to_all_does_not_reach_another_job() {
    let vfs = three_collisions();
    let engine = engine(&vfs);

    let first = engine
        .submit(JobSpec::new(copy_three(), ConflictPolicy::Ask))
        .expect("submit");
    // Queued behind the first, and already in the queue when the decision
    // lands. Max concurrency is one, so it cannot start until the first ends.
    let second = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/a.txt")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit");

    engine.wait(first);
    engine
        .resolve_conflict(first, ConflictDecision::Skip, true)
        .expect("resolve");
    engine.wait(first);

    assert_eq!(
        engine.wait(second),
        Some(JobState::AwaitingDecision),
        "the second job must park on its own collision, not inherit an answer \
         given about the first"
    );
    assert_eq!(read(&vfs, "/dst/a.txt"), b"theirs-a");
    engine.cancel(second).expect("cancel");
}

#[test]
fn apply_to_all_does_not_reach_back_to_items_already_resolved() {
    let vfs = three_collisions();
    let engine = engine(&vfs);

    let id = engine
        .submit(JobSpec::new(copy_three(), ConflictPolicy::Ask))
        .expect("submit");
    engine.wait(id);
    engine
        .resolve_conflict(id, ConflictDecision::Overwrite, false)
        .expect("resolve");
    engine.wait(id);
    engine
        .resolve_conflict(id, ConflictDecision::Skip, true)
        .expect("resolve");
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));

    assert_eq!(
        read(&vfs, "/dst/a.txt"),
        b"mine-a",
        "the first decision stands: apply-to-all is not retroactive"
    );
    assert_eq!(read(&vfs, "/dst/b.txt"), b"theirs-b");
    assert_eq!(read(&vfs, "/dst/c.txt"), b"theirs-c");
}

// ------------------------------------------------ the rule, exhaustively ---

/// One row of the sweep: a name, a fixture, the request, the path that is
/// contested, what was originally there, and whether `Overwrite` is allowed to
/// replace it.
///
/// The last field records the one authorised exception — a *directory*
/// destination is never discarded, not even under `Overwrite`, which is the
/// same position `VfsProvider::rename` takes. Declared per case rather than
/// omitted, so the exception is asserted instead of hidden.
type SweepCase = (
    &'static str,
    fn() -> Arc<FakeVfs>,
    fn() -> JobRequest,
    &'static str,
    &'static [u8],
    bool,
);

/// Every operation kind, against every policy, over an occupied destination.
///
/// `ARCHITECTURE.md` §5.4 states the rule as an absolute: a job never silently
/// overwrites. This is what makes that checkable rather than aspirational —
/// one test that enumerates the whole space and fails if any cell of it
/// destroys something the caller did not authorise.
///
/// Authorised means exactly two things: the policy was `Overwrite`, or the
/// caller answered a parked job with `Overwrite`. Everything else must leave
/// the destination byte-for-byte as it was.
#[test]
fn no_operation_kind_under_any_policy_writes_without_authorisation() {
    const POLICIES: [ConflictPolicy; 5] = [
        ConflictPolicy::Ask,
        ConflictPolicy::Overwrite,
        ConflictPolicy::Skip,
        ConflictPolicy::Rename,
        ConflictPolicy::Fail,
    ];

    let cases: Vec<SweepCase> = vec![
        (
            "copy a file onto a file",
            || {
                Arc::new(
                    FakeVfs::builder()
                        .file_with_content("/a.txt", b"mine".to_vec())
                        .dir("/dst")
                        .file_with_content("/dst/a.txt", b"occupied".to_vec())
                        .build(),
                )
            },
            || JobRequest::Copy {
                sources: vec![vp("/a.txt")],
                destination: vp("/dst"),
            },
            "/dst/a.txt",
            b"occupied",
            true,
        ),
        (
            "copy a tree onto a file of the same name",
            || {
                Arc::new(
                    FakeVfs::builder()
                        .dir("/src")
                        .file_with_content("/src/inner.txt", b"inner".to_vec())
                        .dir("/dst")
                        .file_with_content("/dst/src", b"occupied".to_vec())
                        .build(),
                )
            },
            || JobRequest::Copy {
                sources: vec![vp("/src")],
                destination: vp("/dst"),
            },
            "/dst/src",
            b"occupied",
            true,
        ),
        (
            "move a file onto a file",
            || {
                Arc::new(
                    FakeVfs::builder()
                        .file_with_content("/a.txt", b"mine".to_vec())
                        .dir("/dst")
                        .file_with_content("/dst/a.txt", b"occupied".to_vec())
                        .build(),
                )
            },
            || JobRequest::Move {
                sources: vec![vp("/a.txt")],
                destination: vp("/dst"),
            },
            "/dst/a.txt",
            b"occupied",
            true,
        ),
        (
            "rename onto an existing path",
            || {
                Arc::new(
                    FakeVfs::builder()
                        .file_with_content("/a.txt", b"mine".to_vec())
                        .file_with_content("/b.txt", b"occupied".to_vec())
                        .build(),
                )
            },
            || JobRequest::Rename {
                from: vp("/a.txt"),
                to: vp("/b.txt"),
            },
            "/b.txt",
            b"occupied",
            true,
        ),
        (
            "mkdir onto an existing file",
            || {
                Arc::new(
                    FakeVfs::builder()
                        .dir("/dst")
                        .file_with_content("/dst/taken", b"occupied".to_vec())
                        .build(),
                )
            },
            || JobRequest::Mkdir {
                path: vp("/dst/taken"),
            },
            "/dst/taken",
            b"occupied",
            true,
        ),
        (
            "mkdir onto an existing directory",
            || {
                Arc::new(
                    FakeVfs::builder()
                        .dir("/dst")
                        .dir("/dst/taken")
                        .file_with_content("/dst/taken/inside.txt", b"occupied".to_vec())
                        .build(),
                )
            },
            || JobRequest::Mkdir {
                path: vp("/dst/taken"),
            },
            "/dst/taken/inside.txt",
            b"occupied",
            false,
        ),
    ];

    for (name, fixture, request, contested, original, overwrite_replaces) in cases {
        for policy in POLICIES {
            let vfs = fixture();
            let engine = engine(&vfs);
            let id = engine
                .submit(JobSpec::new(request(), policy))
                .expect("submit");
            let state = engine.wait(id).expect("a state");

            // An asking job parks rather than deciding, which is itself the
            // proof that it did not write.
            let untouched = Some(original.to_vec());
            if state == JobState::AwaitingDecision {
                assert_eq!(policy, ConflictPolicy::Ask, "{name}: unexpected park");
                assert_eq!(
                    occupant_bytes(&vfs, contested),
                    untouched,
                    "{name} under {policy:?}: a parked job must not have written"
                );
                engine.cancel(id).expect("cancel");
                continue;
            }

            let now = occupant_bytes(&vfs, contested);
            if policy == ConflictPolicy::Overwrite && overwrite_replaces {
                assert_ne!(
                    now, untouched,
                    "{name} under Overwrite: the caller asked for a replacement \
                     and did not get one"
                );
            } else {
                assert_eq!(
                    now, untouched,
                    "{name} under {policy:?}: the destination was modified \
                     without authorisation"
                );
            }
        }
    }
}

/// The same sweep, for the one authorisation that arrives *after* the job
/// started: answering a parked job.
#[test]
fn a_parked_job_writes_only_what_the_answer_authorised() {
    for (decision, expect_replaced) in [
        (ConflictDecision::Overwrite, true),
        (ConflictDecision::Skip, false),
        (ConflictDecision::Rename, false),
        (ConflictDecision::Fail, false),
    ] {
        let vfs = Arc::new(
            FakeVfs::builder()
                .file_with_content("/a.txt", b"mine".to_vec())
                .dir("/dst")
                .file_with_content("/dst/a.txt", b"occupied".to_vec())
                .build(),
        );
        let engine = engine(&vfs);
        let id = engine
            .submit(JobSpec::new(
                JobRequest::Copy {
                    sources: vec![vp("/a.txt")],
                    destination: vp("/dst"),
                },
                ConflictPolicy::Ask,
            ))
            .expect("submit");
        engine.wait(id);
        engine
            .resolve_conflict(id, decision, false)
            .expect("resolve");
        engine.wait(id);

        let now = read(&vfs, "/dst/a.txt");
        if expect_replaced {
            assert_eq!(now, b"mine", "{decision:?} must replace");
        } else {
            assert_eq!(
                now, b"occupied",
                "{decision:?} must leave the destination alone"
            );
        }
        assert_eq!(
            missing(&vfs, "/dst/a (2).txt"),
            decision != ConflictDecision::Rename,
            "{decision:?}: only Rename may write beside"
        );
    }
}

/// A directory is never discarded to make room, not even under `Overwrite` —
/// the same position `VfsProvider::rename` takes about replacing one.
///
/// The directory here is **empty** on purpose. A populated one would be
/// protected by the provider's own refusal to remove a non-empty directory,
/// so the test would pass against an engine that tried and failed, and the
/// rule would be enforced somewhere else entirely.
#[test]
fn overwrite_never_discards_a_directory_even_an_empty_one() {
    let vfs = Arc::new(FakeVfs::builder().dir("/dst").dir("/dst/taken").build());
    let engine = engine(&vfs);

    let id = engine
        .submit(JobSpec::new(
            JobRequest::Mkdir {
                path: vp("/dst/taken"),
            },
            ConflictPolicy::Overwrite,
        ))
        .expect("submit");
    assert_eq!(
        engine.wait(id),
        Some(JobState::CompletedWithErrors),
        "the item must be refused, not quietly satisfied by removing and \
         recreating the directory"
    );

    let window = engine.failures(id, 0, 10).expect("window");
    assert_eq!(window.total, 1);
    assert!(
        matches!(
            window.failures[0].error,
            quickthorn_vfs::VfsError::AlreadyExists { .. }
        ),
        "got {:?}",
        window.failures[0].error
    );
    assert!(vfs.metadata(&vp("/dst/taken")).is_ok_and(|m| m.is_dir()));
}

/// The counterpart: a *file* in the way is exactly what `Overwrite` is for,
/// and refusing it would make the policy mean two different things depending
/// on which action reached the destination.
#[test]
fn overwrite_replaces_a_file_standing_where_a_directory_should_be() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/dst")
            .file_with_content("/dst/taken", b"a file".to_vec())
            .build(),
    );
    let engine = engine(&vfs);

    let id = engine
        .submit(JobSpec::new(
            JobRequest::Mkdir {
                path: vp("/dst/taken"),
            },
            ConflictPolicy::Overwrite,
        ))
        .expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    assert!(vfs.metadata(&vp("/dst/taken")).is_ok_and(|m| m.is_dir()));
}

// --------------------------------------- supplied names obey the same rule ---

const NAMED_SOURCE: &[u8] = b"source to publish under the chosen name";
const NAMED_ORIGINAL: &[u8] = b"original destination must survive";
const NAMED_OCCUPANT: &[u8] = b"another writer owns the chosen name";

fn supplied_name_fixture(occupied_name: bool) -> Arc<FakeVfs> {
    let mut fixture = FakeVfs::builder()
        .dir("/src")
        .file_with_content("/src/taken", NAMED_SOURCE.to_vec())
        .dir("/trees/taken")
        .file_with_content("/trees/taken/child.txt", NAMED_SOURCE.to_vec())
        .dir("/dst")
        .file_with_content("/dst/taken", NAMED_ORIGINAL.to_vec());
    if occupied_name {
        fixture = fixture.file_with_content("/dst/chosen", NAMED_OCCUPANT.to_vec());
    }
    Arc::new(fixture.build())
}

/// Extend the existing no-silent-overwrite conformance sweep with the new
/// answer path. Tree cases also require descendants to follow the new root.
fn supplied_name_requests() -> Vec<(&'static str, JobRequest, bool, Option<&'static str>)> {
    vec![
        (
            "copy file",
            JobRequest::Copy {
                sources: vec![vp("/src/taken")],
                destination: vp("/dst"),
            },
            false,
            None,
        ),
        (
            "move file",
            JobRequest::Move {
                sources: vec![vp("/src/taken")],
                destination: vp("/dst"),
            },
            false,
            Some("/src/taken"),
        ),
        (
            "rename file",
            JobRequest::Rename {
                from: vp("/src/taken"),
                to: vp("/dst/taken"),
            },
            false,
            Some("/src/taken"),
        ),
        (
            "mkdir",
            JobRequest::Mkdir {
                path: vp("/dst/taken"),
            },
            true,
            None,
        ),
        (
            "copy tree",
            JobRequest::Copy {
                sources: vec![vp("/trees/taken")],
                destination: vp("/dst"),
            },
            true,
            None,
        ),
        (
            "move tree",
            JobRequest::Move {
                sources: vec![vp("/trees/taken")],
                destination: vp("/dst"),
            },
            true,
            Some("/trees/taken"),
        ),
    ]
}

#[test]
fn supplied_name_writes_only_the_chosen_destination_for_every_destination_kind() {
    for (kind, request, directory, removed_source) in supplied_name_requests() {
        let tree = matches!(&request, JobRequest::Copy { sources, .. } | JobRequest::Move { sources, .. }
            if sources == &vec![vp("/trees/taken")]);
        let vfs = supplied_name_fixture(false);
        let engine = engine(&vfs);
        let id = engine
            .submit(JobSpec::new(request, ConflictPolicy::Ask))
            .expect("submit");
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision), "{kind}");
        let observed = engine.job(id).expect("parked job");
        assert_eq!(observed.parked_on.expect("collision").target, "/dst/taken");

        engine
            .resolve_conflict_named_observed(id, "chosen", Some(observed.generation))
            .expect("answer with a destination leaf");
        assert_eq!(engine.wait(id), Some(JobState::Completed), "{kind}");
        assert_eq!(read(&vfs, "/dst/taken"), NAMED_ORIGINAL, "{kind}");
        assert_eq!(
            vfs.metadata(&vp("/dst/chosen"))
                .expect("chosen result")
                .is_dir(),
            directory,
            "{kind}"
        );
        if !directory {
            assert_eq!(read(&vfs, "/dst/chosen"), NAMED_SOURCE, "{kind}");
        }
        if tree {
            assert_eq!(read(&vfs, "/dst/chosen/child.txt"), NAMED_SOURCE, "{kind}");
        }
        if let Some(source) = removed_source {
            assert!(missing(&vfs, source), "{kind}: move must remove its source");
        } else {
            assert_eq!(read(&vfs, "/src/taken"), NAMED_SOURCE, "{kind}");
            assert_eq!(read(&vfs, "/trees/taken/child.txt"), NAMED_SOURCE, "{kind}");
        }
        assert_eq!(vfs.in_flight_writes(), 0, "{kind}");
    }
}

#[test]
fn supplied_name_already_occupied_parks_without_overwriting_for_every_destination_kind() {
    for (kind, request, _, _) in supplied_name_requests() {
        let vfs = supplied_name_fixture(true);
        let engine = engine(&vfs);
        let id = engine
            .submit(JobSpec::new(request, ConflictPolicy::Ask))
            .expect("submit");
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision), "{kind}");
        let observed = engine.job(id).expect("parked job");
        engine
            .resolve_conflict_named_observed(id, "chosen", Some(observed.generation))
            .expect("accept the name for write-time checking");

        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision), "{kind}");
        let parked = engine
            .job(id)
            .expect("job")
            .parked_on
            .expect("new collision");
        assert_eq!(parked.target, "/dst/chosen", "{kind}");
        assert_eq!(parked.collision.size, NAMED_OCCUPANT.len() as u64, "{kind}");
        assert_eq!(read(&vfs, "/dst/taken"), NAMED_ORIGINAL, "{kind}");
        assert_eq!(read(&vfs, "/dst/chosen"), NAMED_OCCUPANT, "{kind}");
        assert_eq!(read(&vfs, "/src/taken"), NAMED_SOURCE, "{kind}");
        assert_eq!(read(&vfs, "/trees/taken/child.txt"), NAMED_SOURCE, "{kind}");
        assert_eq!(vfs.in_flight_writes(), 0, "{kind}");
        engine.cancel(id).expect("cancel parked job");
    }
}

#[test]
fn supplied_name_occupied_after_the_answer_before_publication_parks_without_overwriting() {
    use quickthorn_testkit::{FaultRule, OpKind};

    let vfs = supplied_name_fixture(false);
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/src/taken")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    assert!(missing(&vfs, "/dst/chosen"));
    let chosen = vp("/dst/chosen");
    // Inject at finish, after the answer and all pre-write checks. A replacing
    // publish bypasses this hook and fails both the fired and byte assertions.
    vfs.schedule(
        FaultRule::occupy(OpKind::NoReplacePublish, &chosen, NAMED_OCCUPANT).on_path(&chosen),
    );
    engine
        .resolve_conflict_named_observed(id, "chosen", None)
        .expect("answer before the competing writer arrives");

    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    assert!(
        vfs.unfired_faults().is_empty(),
        "publication race must occur"
    );
    assert_eq!(
        engine
            .job(id)
            .expect("job")
            .parked_on
            .expect("collision")
            .target,
        "/dst/chosen"
    );
    assert_eq!(read(&vfs, "/dst/taken"), NAMED_ORIGINAL);
    assert_eq!(read(&vfs, "/dst/chosen"), NAMED_OCCUPANT);
    assert_eq!(read(&vfs, "/src/taken"), NAMED_SOURCE);
    assert_eq!(
        vfs.in_flight_writes(),
        0,
        "refused staging must be discarded"
    );
    engine.cancel(id).expect("cancel parked job");
}

#[test]
fn supplied_name_invalid_leaf_or_stale_generation_leaves_the_parked_choice_unchanged() {
    let vfs = supplied_name_fixture(false);
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/src/taken")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    let observed = engine.job(id).expect("parked job");
    for (name, generation) in [
        ("", observed.generation),
        (".", observed.generation),
        ("..", observed.generation),
        ("../escape", observed.generation),
        ("child/name", observed.generation),
        ("child\\name", observed.generation),
        ("/escape", observed.generation),
        ("bad\0name", observed.generation),
        ("chosen", observed.generation.saturating_sub(1)),
    ] {
        assert!(
            matches!(
                engine.resolve_conflict_named_observed(id, name, Some(generation)),
                Err(OpsError::InvalidRequest { .. })
            ),
            "refuse invalid or stale answer {name:?}"
        );
        let after = engine.job(id).expect("job after refusal");
        assert_eq!(after.state, observed.state, "{name:?}");
        assert_eq!(after.generation, observed.generation, "{name:?}");
        assert_eq!(after.parked_on, observed.parked_on, "{name:?}");
        assert_eq!(read(&vfs, "/dst/taken"), NAMED_ORIGINAL);
        assert_eq!(read(&vfs, "/src/taken"), NAMED_SOURCE);
        assert!(missing(&vfs, "/dst/chosen"));
        assert!(missing(&vfs, "/escape"));
    }
    // A refused answer must not poison the pending choice or its generation.
    engine
        .resolve_conflict_named_observed(id, "chosen", Some(observed.generation))
        .expect("the original observation is still answerable");
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    assert_eq!(read(&vfs, "/dst/chosen"), NAMED_SOURCE);
    assert_eq!(read(&vfs, "/dst/taken"), NAMED_ORIGINAL);
}

#[test]
fn supplied_name_is_one_shot_and_does_not_answer_the_next_collision() {
    let vfs = three_collisions();
    let original_a = read(&vfs, "/dst/a.txt");
    let original_b = read(&vfs, "/dst/b.txt");
    let source_a = read(&vfs, "/a.txt");
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(copy_three(), ConflictPolicy::Ask))
        .expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    engine
        .resolve_conflict_named_observed(id, "chosen", None)
        .expect("name only a");

    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    assert_eq!(
        engine
            .job(id)
            .expect("job")
            .parked_on
            .expect("next collision")
            .target,
        "/dst/b.txt"
    );
    assert_eq!(read(&vfs, "/dst/chosen"), source_a);
    assert_eq!(read(&vfs, "/dst/a.txt"), original_a);
    assert_eq!(read(&vfs, "/dst/b.txt"), original_b);
    engine.cancel(id).expect("cancel parked job");
}

#[test]
fn supplied_name_occupied_by_a_directory_parks_instead_of_merging_trees() {
    for (kind, request, _, _) in supplied_name_requests() {
        let vfs = supplied_name_fixture(false);
        vfs.mkdir(&vp("/dst/chosen")).expect("occupied directory");
        let engine = engine(&vfs);
        let id = engine
            .submit(JobSpec::new(request, ConflictPolicy::Ask))
            .expect("submit");
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision), "{kind}");
        engine
            .resolve_conflict_named_observed(id, "chosen", None)
            .expect("choose name");
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision), "{kind}");
        assert_eq!(
            engine
                .job(id)
                .expect("job")
                .parked_on
                .expect("chosen collision")
                .target,
            "/dst/chosen",
            "{kind}"
        );
        assert_eq!(read(&vfs, "/dst/taken"), NAMED_ORIGINAL, "{kind}");
        assert!(missing(&vfs, "/dst/chosen/child.txt"), "{kind}");
        engine.cancel(id).expect("cancel");
    }
}

#[test]
fn supplied_name_can_be_changed_again_after_a_second_collision() {
    let vfs = supplied_name_fixture(true);
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/trees/taken")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    engine
        .resolve_conflict_named_observed(id, "chosen", None)
        .expect("first name");
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    engine
        .resolve_conflict_named_observed(id, "  final name  ", None)
        .expect("second name");
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    assert_eq!(read(&vfs, "/dst/  final name  /child.txt"), NAMED_SOURCE);
    assert_eq!(read(&vfs, "/dst/taken"), NAMED_ORIGINAL);
    assert_eq!(read(&vfs, "/dst/chosen"), NAMED_OCCUPANT);
}

#[test]
fn supplied_name_create_file_and_pack_preserve_originals_and_all_pack_members() {
    for pack in [false, true] {
        let vfs = Arc::new(
            FakeVfs::builder()
                .dir("/dst")
                .file_with_content("/dst/taken.zip", NAMED_ORIGINAL.to_vec())
                .file_with_content("/a.txt", b"first archive member".to_vec())
                .file_with_content("/b.txt", b"second distinct member".to_vec())
                .build(),
        );
        let request = if pack {
            JobRequest::Pack {
                sources: vec![vp("/a.txt"), vp("/b.txt")],
                destination: vp("/dst/taken.zip"),
            }
        } else {
            JobRequest::CreateFile {
                path: vp("/dst/taken.zip"),
            }
        };
        let engine = engine(&vfs);
        let id = engine
            .submit(JobSpec::new(request, ConflictPolicy::Ask))
            .expect("submit");
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        engine
            .resolve_conflict_named_observed(id, "chosen.zip", None)
            .expect("name");
        assert_eq!(engine.wait(id), Some(JobState::Completed));
        assert_eq!(read(&vfs, "/dst/taken.zip"), NAMED_ORIGINAL);
        if pack {
            let zip = quickthorn_vfs::ZipArchiveProvider::new(
                Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>,
                vp("/dst/chosen.zip"),
            );
            for member in ["a.txt", "b.txt"] {
                let path = vp(&format!("/{member}"));
                assert_eq!(
                    zip.read(&path)
                        .expect("member")
                        .read_to_end()
                        .expect("bytes"),
                    read(&vfs, &path.display())
                );
            }
        } else {
            assert!(read(&vfs, "/dst/chosen.zip").is_empty());
        }
        assert_eq!(vfs.in_flight_writes(), 0);
    }
}

#[test]
fn supplied_name_publication_races_park_for_create_file_pack_mkdir_and_move() {
    use quickthorn_testkit::{FaultRule, OpKind};
    for (kind, request, op, trigger) in [
        (
            "create file",
            JobRequest::CreateFile {
                path: vp("/dst/taken"),
            },
            OpKind::NoReplacePublish,
            vp("/dst/chosen.zip"),
        ),
        (
            "pack",
            JobRequest::Pack {
                sources: vec![vp("/src/taken"), vp("/trees/taken/child.txt")],
                destination: vp("/dst/taken.zip"),
            },
            OpKind::NoReplacePublish,
            vp("/dst/chosen.zip"),
        ),
        (
            "mkdir",
            JobRequest::Mkdir {
                path: vp("/dst/taken"),
            },
            OpKind::Mkdir,
            vp("/dst/chosen.zip"),
        ),
        (
            "move",
            JobRequest::Move {
                sources: vec![vp("/src/taken")],
                destination: vp("/dst"),
            },
            OpKind::Rename,
            vp("/src/taken"),
        ),
    ] {
        let vfs = supplied_name_fixture(false);
        let mut original = vfs
            .write(&vp("/dst/taken.zip"), Default::default())
            .expect("original");
        original.write(NAMED_ORIGINAL).expect("bytes");
        original.finish().expect("publish original");
        let engine = engine(&vfs);
        let id = engine
            .submit(JobSpec::new(request, ConflictPolicy::Ask))
            .expect("submit");
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision), "{kind}");
        let chosen = vp("/dst/chosen.zip");
        vfs.schedule(FaultRule::occupy(op, &chosen, NAMED_OCCUPANT).on_path(&trigger));
        engine
            .resolve_conflict_named_observed(id, "chosen.zip", None)
            .expect("name");
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision), "{kind}");
        assert!(vfs.unfired_faults().is_empty(), "{kind}: race must fire");
        assert_eq!(
            engine
                .job(id)
                .expect("job")
                .parked_on
                .expect("collision")
                .target,
            chosen.display(),
            "{kind}"
        );
        assert_eq!(read(&vfs, "/dst/chosen.zip"), NAMED_OCCUPANT, "{kind}");
        assert_eq!(read(&vfs, "/dst/taken"), NAMED_ORIGINAL, "{kind}");
        assert_eq!(read(&vfs, "/dst/taken.zip"), NAMED_ORIGINAL, "{kind}");
        assert_eq!(read(&vfs, "/src/taken"), NAMED_SOURCE, "{kind}");
        assert_eq!(vfs.in_flight_writes(), 0, "{kind}");
        engine.cancel(id).expect("cancel");
    }
}

#[test]
fn supplied_name_rewrites_nested_descendants_past_interleaved_siblings() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .dir("/src/tree")
            .dir("/dst")
            .dir("/src/tree/a")
            .file_with_content("/src/tree/a/child", NAMED_SOURCE.to_vec())
            .file_with_content("/src/tree/z-peer", b"peer bytes".to_vec())
            .dir("/dst/tree")
            .file_with_content("/dst/tree/a", NAMED_ORIGINAL.to_vec())
            .build(),
    );
    let spec = JobSpec::new(
        JobRequest::Copy {
            sources: vec![vp("/src/tree")],
            destination: vp("/dst"),
        },
        ConflictPolicy::Ask,
    );
    let plan = quickthorn_ops::scan(&*vfs, &spec).expect("plan");
    let index_of = |target: &str| {
        plan.items()
            .iter()
            .position(|item| item.target().display() == target)
            .expect("planned target")
    };
    assert!(index_of("/dst/tree/a") < index_of("/dst/tree/z-peer"));
    assert!(
        index_of("/dst/tree/z-peer") < index_of("/dst/tree/a/child"),
        "fixture discriminates noncontiguous descendants"
    );
    let engine = engine(&vfs);
    let id = engine.submit(spec).expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    assert_eq!(
        engine
            .job(id)
            .expect("job")
            .parked_on
            .expect("nested collision")
            .target,
        "/dst/tree/a"
    );
    engine
        .resolve_conflict_named_observed(id, "chosen", None)
        .expect("name nested tree");
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    assert_eq!(read(&vfs, "/dst/tree/chosen/child"), NAMED_SOURCE);
    assert_eq!(read(&vfs, "/dst/tree/a"), NAMED_ORIGINAL);
    assert_eq!(read(&vfs, "/dst/tree/z-peer"), b"peer bytes");
}

#[test]
fn supplied_name_pack_invalid_extension_keeps_the_pending_choice_unchanged() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/dst")
            .file_with_content("/src.txt", NAMED_SOURCE.to_vec())
            .file_with_content("/dst/taken.zip", NAMED_ORIGINAL.to_vec())
            .build(),
    );
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Pack {
                sources: vec![vp("/src.txt")],
                destination: vp("/dst/taken.zip"),
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    let before = engine.job(id).expect("job");
    for name in ["no-extension", "unsupported.iso", "unsupported.rar"] {
        assert!(
            matches!(
                engine.resolve_conflict_named_observed(id, name, Some(before.generation)),
                Err(OpsError::InvalidRequest { .. })
            ),
            "{name}"
        );
        let after = engine.job(id).expect("job");
        assert_eq!(after.state, before.state);
        assert_eq!(after.generation, before.generation);
        assert_eq!(after.parked_on, before.parked_on);
    }
    engine
        .resolve_conflict_named_observed(id, "chosen.tar.gz", Some(before.generation))
        .expect("supported archive format");
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    let tar = quickthorn_vfs::TarArchiveProvider::new(
        Arc::clone(&vfs) as Arc<dyn VfsProvider + Send + Sync>,
        vp("/dst/chosen.tar.gz"),
        quickthorn_vfs::ArchiveKind::TarGz,
    );
    assert_eq!(
        tar.read(&vp("/src.txt"))
            .expect("member")
            .read_to_end()
            .expect("bytes"),
        NAMED_SOURCE
    );
    assert_eq!(read(&vfs, "/dst/taken.zip"), NAMED_ORIGINAL);
}

#[test]
fn supplied_name_refuses_unsupported_no_replace_for_files_and_tree_descendants() {
    use quickthorn_testkit::{FaultRule, OpKind};
    use quickthorn_vfs::VfsError;
    for (kind, request, publication) in [
        (
            "copy file",
            JobRequest::Copy {
                sources: vec![vp("/src/taken")],
                destination: vp("/dst"),
            },
            "/dst/chosen",
        ),
        (
            "copy tree",
            JobRequest::Copy {
                sources: vec![vp("/trees/taken")],
                destination: vp("/dst"),
            },
            "/dst/chosen/child.txt",
        ),
        (
            "expanded move tree",
            JobRequest::Move {
                sources: vec![vp("/trees/taken")],
                destination: vp("/dst"),
            },
            "/dst/chosen/child.txt",
        ),
    ] {
        let vfs = supplied_name_fixture(false);
        let moving = matches!(request, JobRequest::Move { .. });
        let engine = engine(&vfs);
        let id = engine
            .submit(JobSpec::new(request, ConflictPolicy::Ask))
            .expect("submit");
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision), "{kind}");
        if moving {
            vfs.schedule(
                FaultRule::fail(
                    OpKind::Rename,
                    VfsError::CrossDevice {
                        from: "/trees/taken".to_owned(),
                        to: "/dst/chosen".to_owned(),
                    },
                )
                .on_path(&vp("/trees/taken")),
            );
        }
        vfs.schedule(
            FaultRule::fail(OpKind::NoReplacePublish, VfsError::no_replace_unsupported())
                .on_path(&vp(publication)),
        );
        engine
            .resolve_conflict_named_observed(id, "chosen", None)
            .expect("name");
        assert_eq!(
            engine.wait(id),
            Some(JobState::CompletedWithErrors),
            "{kind}"
        );
        assert!(
            vfs.unfired_faults().is_empty(),
            "{kind}: actual provider refusal must fire"
        );
        assert!(
            engine
                .failures(id, 0, 10)
                .expect("failures")
                .failures
                .iter()
                .any(|failure| failure.error.is_no_replace_unsupported()),
            "{kind}"
        );
        assert!(missing(&vfs, publication), "{kind}: no replacing fallback");
        assert_eq!(read(&vfs, "/dst/taken"), NAMED_ORIGINAL, "{kind}");
        assert_eq!(read(&vfs, "/src/taken"), NAMED_SOURCE, "{kind}");
        assert_eq!(
            read(&vfs, "/trees/taken/child.txt"),
            NAMED_SOURCE,
            "{kind}: guarded removal retains source"
        );
        assert_eq!(vfs.in_flight_writes(), 0, "{kind}");
    }
}

#[test]
fn supplied_name_unsupported_publication_still_honors_a_later_explicit_overwrite() {
    use quickthorn_testkit::{FaultRule, OpKind};
    let vfs = supplied_name_fixture(true);
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/src/taken")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    engine
        .resolve_conflict_named_observed(id, "chosen", None)
        .expect("name");
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    vfs.schedule(
        FaultRule::fail(
            OpKind::NoReplacePublish,
            quickthorn_vfs::VfsError::no_replace_unsupported(),
        )
        .on_path(&vp("/dst/chosen")),
    );
    engine
        .resolve_conflict(id, ConflictDecision::Overwrite, false)
        .expect("explicit replacement of chosen occupant");
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    assert!(vfs.unfired_faults().is_empty());
    assert_eq!(read(&vfs, "/dst/chosen"), NAMED_SOURCE);
    assert_eq!(read(&vfs, "/dst/taken"), NAMED_ORIGINAL);
}

#[test]
fn supplied_name_refuses_unsupported_automatic_alternative_after_reparking() {
    use quickthorn_testkit::{FaultRule, OpKind};
    let vfs = supplied_name_fixture(true);
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/src/taken")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    engine
        .resolve_conflict_named_observed(id, "chosen", None)
        .expect("name");
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    let alternative = vp("/dst/chosen (2)");
    vfs.schedule(
        FaultRule::fail(
            OpKind::NoReplacePublish,
            quickthorn_vfs::VfsError::no_replace_unsupported(),
        )
        .on_path(&alternative),
    );
    engine
        .resolve_conflict(id, ConflictDecision::Rename, false)
        .expect("derive an alternative");
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
    assert!(vfs.unfired_faults().is_empty());
    assert!(missing(&vfs, &alternative.display()));
    assert_eq!(read(&vfs, "/dst/chosen"), NAMED_OCCUPANT);
    assert_eq!(read(&vfs, "/dst/taken"), NAMED_ORIGINAL);
}
