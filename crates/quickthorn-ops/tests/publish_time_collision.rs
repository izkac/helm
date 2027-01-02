//! A destination occupied at publication follows the conflict policy
//! (operation-engine, `copy-engine-throughput` design D3).
//!
//! A copy item whose plan found its destination free no longer stats the
//! destination before copying: it publishes with no-replace, and only when
//! that publication is refused does the runner look at what is there and ask
//! the job's policy — the same answer a collision found at planning time gets.
//! Every test here makes the destination appear *after* planning, at the
//! moment the item starts reading its source (a scheduled
//! [`FaultRule::occupy`]), so a runner that checked once up front and then
//! replaced whatever it found at publish would overwrite the newcomer.

#![allow(clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use quickthorn_ops::{
    execute, run_plan, scan, Collision, ConflictDecision, ConflictPolicy, Control, Engine,
    Executed, ItemContext, JobRequest, JobSpec, JobState, PlanItem,
};
use quickthorn_platform::trash::FakeTrash;
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{DeleteMode, FileType, LocalProvider, VPath, VfsError, VfsProvider};

const MINE: &[u8] = b"mine-a";
const THEIRS: &[u8] = b"theirs, written after planning";

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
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

/// `/a.txt` to copy into an empty `/dst`, with `/dst/a.txt` created by
/// another writer the moment the job opens `/a.txt` for reading — after
/// planning (which never reads a source) and after any pre-copy check.
fn occupied_during_the_copy() -> Arc<FakeVfs> {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a.txt", MINE.to_vec())
            .dir("/dst")
            .build(),
    );
    vfs.schedule(FaultRule::occupy(OpKind::Read, &vp("/dst/a.txt"), THEIRS).on_path(&vp("/a.txt")));
    vfs
}

fn copy_a() -> JobRequest {
    JobRequest::Copy {
        sources: vec![vp("/a.txt")],
        destination: vp("/dst"),
    }
}

fn engine(vfs: &Arc<FakeVfs>) -> Engine {
    Engine::new(Arc::clone(vfs) as Arc<_>, |_| {})
}

/// Plan against the fixture as it stands, asserting the plan found the
/// destination free — otherwise the test would exercise the check-first path.
fn submit(engine: &Engine, vfs: &FakeVfs, policy: ConflictPolicy) -> quickthorn_api::JobId {
    let plan = scan(vfs, &JobSpec::new(copy_a(), policy)).expect("plan");
    assert!(
        plan.items().iter().all(|item| item.collision().is_none()),
        "the destination must be free when the job is planned"
    );
    engine
        .submit(JobSpec::new(copy_a(), policy))
        .expect("submit")
}

fn assert_clean(vfs: &FakeVfs) {
    assert!(
        vfs.unfired_faults().is_empty(),
        "every scheduled event must have happened: {:?}",
        vfs.unfired_faults()
    );
    assert_eq!(vfs.in_flight_writes(), 0, "no staged write may survive");
}

#[test]
fn under_fail_the_item_fails_naming_the_collision_and_the_newcomer_is_unchanged() {
    let vfs = occupied_during_the_copy();
    let engine = engine(&vfs);

    let id = submit(&engine, &vfs, ConflictPolicy::Fail);
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));

    let failures = engine.failures(id, 0, 10).expect("failures");
    assert_eq!(failures.total, 1);
    assert_eq!(failures.failures[0].path, "/dst/a.txt");
    assert!(
        matches!(&failures.failures[0].error, VfsError::AlreadyExists { path } if path == "/dst/a.txt"),
        "the failure names the collision: {:?}",
        failures.failures[0].error
    );
    assert_eq!(read(&vfs, "/dst/a.txt"), THEIRS);
    assert_clean(&vfs);
}

#[test]
fn under_skip_the_item_is_skipped_and_the_newcomer_is_unchanged() {
    let vfs = occupied_during_the_copy();
    let engine = engine(&vfs);

    let id = submit(&engine, &vfs, ConflictPolicy::Skip);
    // A skip is reported (`settle`): the job completed, not cleanly.
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));

    let summary = engine.job(id).expect("job");
    assert_eq!(summary.skipped, 1);
    assert_eq!(summary.failure_count, 0);
    assert_eq!(read(&vfs, "/dst/a.txt"), THEIRS);
    assert_clean(&vfs);
}

#[test]
fn under_ask_the_job_parks_and_overwrite_then_publishes_the_new_content() {
    let vfs = occupied_during_the_copy();
    let engine = engine(&vfs);

    let id = submit(&engine, &vfs, ConflictPolicy::Ask);
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));

    let parked = engine.job(id).expect("job").parked_on.expect("parked");
    assert_eq!(parked.target, "/dst/a.txt");
    assert_eq!(parked.source.as_deref(), Some("/a.txt"));
    assert_eq!(
        parked.collision,
        Collision {
            existing: FileType::File,
            size: THEIRS.len() as u64,
            incoming: Some(Box::new(quickthorn_api::CollisionFacts {
                kind: quickthorn_api::FileInformationKind::File,
                size: Some(MINE.len() as u64),
                modified: None,
            })),
            observed: Some(Box::new(quickthorn_api::CollisionFacts {
                kind: quickthorn_api::FileInformationKind::File,
                size: Some(THEIRS.len() as u64),
                modified: None,
            })),
        },
        "the conflict details describe what appeared, not what was planned"
    );
    assert_eq!(read(&vfs, "/dst/a.txt"), THEIRS, "parking replaces nothing");

    engine
        .resolve_conflict(id, ConflictDecision::Overwrite, false)
        .expect("resolve");
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    assert_eq!(read(&vfs, "/dst/a.txt"), MINE);
    assert_clean(&vfs);
}

#[test]
fn under_overwrite_the_newcomer_is_replaced() {
    let vfs = occupied_during_the_copy();
    let engine = engine(&vfs);

    let id = submit(&engine, &vfs, ConflictPolicy::Overwrite);
    assert_eq!(engine.wait(id), Some(JobState::Completed));

    assert_eq!(read(&vfs, "/dst/a.txt"), MINE);
    assert_clean(&vfs);
}

/// F2: the bytes of a refused publish were counted, and then the second copy's
/// as well, so progress went past the size of the job.
#[test]
fn a_copy_made_twice_counts_its_bytes_once() {
    let size = 3 * quickthorn_ops::PROGRESS_STEP;
    for policy in [
        ConflictPolicy::Overwrite,
        ConflictPolicy::Rename,
        ConflictPolicy::Ask,
    ] {
        let vfs = Arc::new(
            FakeVfs::builder()
                .file_with_content("/a.txt", vec![7; size as usize])
                .dir("/dst")
                .build(),
        );
        vfs.schedule(
            FaultRule::occupy(OpKind::Read, &vp("/dst/a.txt"), THEIRS).on_path(&vp("/a.txt")),
        );
        let engine = engine(&vfs);
        let id = submit(&engine, &vfs, policy);
        if engine.wait(id) == Some(JobState::AwaitingDecision) {
            let done = engine.job(id).expect("job").progress.bytes_done;
            assert_eq!(done, 0, "nothing has been copied while it waits");
            engine
                .resolve_conflict(id, ConflictDecision::Overwrite, false)
                .expect("resolve");
        }
        assert_eq!(engine.wait(id), Some(JobState::Completed));
        let progress = engine.job(id).expect("job").progress;
        assert_eq!(progress.bytes_done, size, "{policy:?}");
        assert_eq!(progress.bytes_total, size, "{policy:?}");
    }
}

#[test]
fn under_rename_the_copy_lands_beside_the_newcomer() {
    let vfs = occupied_during_the_copy();
    let engine = engine(&vfs);

    let id = submit(&engine, &vfs, ConflictPolicy::Rename);
    assert_eq!(engine.wait(id), Some(JobState::Completed));

    assert_eq!(read(&vfs, "/dst/a.txt"), THEIRS);
    assert_eq!(read(&vfs, "/dst/a (2).txt"), MINE);
    assert_clean(&vfs);
}

/// The alternative name Rename picks is published with no-replace too: an
/// entry that takes that name after it was chosen is not replaced either. The
/// copy goes on to the next free name (F5).
#[test]
fn a_rename_alternative_taken_before_publication_moves_on_to_the_next_name() {
    let vfs = alternatives_taken_during_the_copy(&[2]);
    let engine = engine(&vfs);

    let id = submit(&engine, &vfs, ConflictPolicy::Rename);
    assert_eq!(engine.wait(id), Some(JobState::Completed));

    assert_eq!(read(&vfs, "/dst/a.txt"), THEIRS);
    assert_eq!(read(&vfs, "/dst/a (2).txt"), b"also theirs");
    assert_eq!(read(&vfs, "/dst/a (3).txt"), MINE);
    assert_clean(&vfs);
}

/// `/dst/a (n).txt` is taken by another writer just as the copy opens it.
fn alternatives_taken_during_the_copy(taken: &[u32]) -> Arc<FakeVfs> {
    let vfs = occupied_during_the_copy();
    for n in taken {
        let name = vp(&format!("/dst/a ({n}).txt"));
        vfs.schedule(
            FaultRule::occupy(OpKind::Write, &name, b"also theirs".to_vec()).on_path(&name),
        );
    }
    vfs
}

/// Names that keep being taken end in a reported failure, not an endless copy.
#[test]
fn rename_gives_up_when_every_new_name_is_taken() {
    let vfs = alternatives_taken_during_the_copy(&[2, 3, 4]);
    let engine = engine(&vfs);

    let id = submit(&engine, &vfs, ConflictPolicy::Rename);
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));

    let failures = engine.failures(id, 0, 10).expect("failures");
    assert!(
        matches!(&failures.failures[0].error, VfsError::AlreadyExists { .. }),
        "{:?}",
        failures.failures[0].error
    );
    assert_eq!(read(&vfs, "/dst/a.txt"), THEIRS);
    for n in 2..=4 {
        assert_eq!(read(&vfs, &format!("/dst/a ({n}).txt")), b"also theirs");
    }
    assert!(missing(&vfs, "/dst/a (5).txt"));
    assert_clean(&vfs);
}

fn context<'a>(
    provider: &'a dyn VfsProvider,
    trash: &'a FakeTrash,
    policy: ConflictPolicy,
    force_generic_copy: bool,
) -> ItemContext<'a> {
    ItemContext {
        provider,
        policy,
        control: Control::default(),
        progress: None,
        staging_tag: None,
        on_copy_path: None,
        force_generic_copy,
        require_copy_proof: false,
        fast_write: false,
        source_stays: false,
        trash,
        overwrite_backup: None,
    }
}

/// Planning stats the destination; executing a plan-free item must not stat
/// it again. Counted with a zero-length delay, which changes nothing but is
/// seen.
#[test]
fn a_plan_free_copy_does_not_stat_its_destination_before_copying() {
    let vfs = FakeVfs::builder()
        .file_with_content("/a.txt", MINE.to_vec())
        .dir("/dst")
        .build();
    let target = vp("/dst/a.txt");
    vfs.schedule(FaultRule::delay(OpKind::Metadata, std::time::Duration::ZERO).on_path(&target));
    let target_stats = || -> u64 {
        vfs.fault_reports()
            .iter()
            .map(|report| report.calls_seen)
            .sum()
    };

    let plan = scan(&vfs, &JobSpec::new(copy_a(), ConflictPolicy::Fail)).expect("plan");
    assert!(plan.items().iter().all(|item| item.collision().is_none()));
    let after_planning = target_stats();

    let trash = FakeTrash::new();
    let report = run_plan(
        plan.items(),
        &context(&vfs, &trash, ConflictPolicy::Fail, false),
    );

    assert_eq!(report.done, 1, "{report:?}");
    assert_eq!(read(&vfs, "/dst/a.txt"), MINE);
    assert_eq!(
        target_stats() - after_planning,
        0,
        "executing a plan-free copy must not stat its destination"
    );
}

/// A directory that appeared at a plan-free target meets the policy exactly
/// as a planned one would — whether the provider reports it at open (the
/// streaming write says `IsADirectory`) or at publish (`AlreadyExists`).
#[test]
fn a_directory_at_a_plan_free_target_meets_the_policy_on_the_fake() {
    let vfs = FakeVfs::builder()
        .file_with_content("/a.txt", MINE.to_vec())
        .dir("/dst")
        .dir("/dst/a.txt")
        .build();
    // Planned when the destination was free: no collision on the item.
    let item = PlanItem::copy_file(vp("/a.txt"), vp("/dst/a.txt"), MINE.len() as u64);
    let trash = FakeTrash::new();

    let skip = execute(&item, &context(&vfs, &trash, ConflictPolicy::Skip, false));
    assert!(matches!(skip, Executed::Skipped), "got {skip:?}");

    let fail = execute(&item, &context(&vfs, &trash, ConflictPolicy::Fail, false));
    assert!(
        matches!(&fail, Executed::Failed(VfsError::AlreadyExists { path }) if path == "/dst/a.txt"),
        "got {fail:?}"
    );

    let ask = execute(&item, &context(&vfs, &trash, ConflictPolicy::Ask, false));
    assert!(
        matches!(
            &ask,
            Executed::Parked(Collision {
                existing: FileType::Dir,
                ..
            })
        ),
        "got {ask:?}"
    );
    assert!(vfs.metadata(&vp("/dst/a.txt")).expect("stat").is_dir());
    assert_eq!(vfs.in_flight_writes(), 0);
}

#[test]
fn a_directory_at_a_plan_free_target_meets_the_policy_on_the_local_provider() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("a.txt"), MINE).expect("source");
    std::fs::create_dir(dir.path().join("a copy")).expect("directory occupant");
    let provider = LocalProvider::new(dir.path().to_path_buf());
    let item = PlanItem::copy_file(vp("/a.txt"), vp("/a copy"), MINE.len() as u64);
    let trash = FakeTrash::new();

    // Fast copy (AlreadyExists before copying) and streaming (IsADirectory
    // at open) must answer alike.
    for force_generic_copy in [false, true] {
        let skip = execute(
            &item,
            &context(&provider, &trash, ConflictPolicy::Skip, force_generic_copy),
        );
        assert!(
            matches!(skip, Executed::Skipped),
            "generic={force_generic_copy}: got {skip:?}"
        );
        let fail = execute(
            &item,
            &context(&provider, &trash, ConflictPolicy::Fail, force_generic_copy),
        );
        assert!(
            matches!(&fail, Executed::Failed(VfsError::AlreadyExists { .. })),
            "generic={force_generic_copy}: got {fail:?}"
        );
    }
    let mut names: Vec<String> = std::fs::read_dir(dir.path())
        .expect("read_dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    assert_eq!(names, vec!["a copy".to_owned(), "a.txt".to_owned()]);
    assert!(dir.path().join("a copy").is_dir());
}

/// Where the medium cannot refuse replacement the item fails and publishes
/// nothing: looking first and then replacing would lose a newcomer (F54).
#[test]
fn an_unsupported_no_replace_publish_fails_the_item() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a.txt", MINE.to_vec())
            .dir("/dst")
            .build(),
    );
    vfs.schedule(
        FaultRule::fail(OpKind::NoReplacePublish, VfsError::no_replace_unsupported())
            .on_path(&vp("/dst/a.txt")),
    );
    let engine = engine(&vfs);

    let id = submit(&engine, &vfs, ConflictPolicy::Fail);
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));

    let failures = engine.failures(id, 0, 10).expect("failures");
    assert!(
        failures.failures[0].error.is_no_replace_unsupported(),
        "{:?}",
        failures.failures[0].error
    );
    assert!(missing(&vfs, "/dst/a.txt"));
    assert_clean(&vfs);
}

/// `/dst/a.txt` is there when the job is planned, and `newcomer` appears the
/// moment the copy opens its source: after the runner's look at the occupant.
fn known_collision_then(newcomer: &str) -> Arc<FakeVfs> {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a.txt", MINE.to_vec())
            .dir("/dst")
            .file_with_content("/dst/a.txt", b"there all along".to_vec())
            .build(),
    );
    vfs.schedule(FaultRule::occupy(OpKind::Read, &vp(newcomer), THEIRS).on_path(&vp("/a.txt")));
    vfs
}

/// F54: Rename for a collision known at planning published its alternative
/// name with replacement, losing whatever took that name during the copy.
#[test]
fn a_known_collisions_rename_alternative_does_not_replace_a_newcomer() {
    let vfs = known_collision_then("/dst/a (2).txt");
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(copy_a(), ConflictPolicy::Rename))
        .expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    assert_eq!(read(&vfs, "/dst/a (2).txt"), THEIRS);
    assert_eq!(read(&vfs, "/dst/a (3).txt"), MINE);
    assert_eq!(read(&vfs, "/dst/a.txt"), b"there all along");
    assert_clean(&vfs);
}

/// F54: a planned collision whose occupant is gone when the item runs is a
/// free destination, and a newcomer there meets the policy like any other.
#[test]
fn a_newcomer_after_a_known_collision_went_away_is_not_replaced() {
    let vfs = known_collision_then("/dst/a.txt");
    let plan = scan(&*vfs, &JobSpec::new(copy_a(), ConflictPolicy::Fail)).expect("plan");
    assert!(plan.items()[0].collision().is_some());
    vfs.delete(&vp("/dst/a.txt"), DeleteMode::Single)
        .expect("the occupant goes away");

    let trash = FakeTrash::new();
    let ctx = context(&*vfs, &trash, ConflictPolicy::Fail, false);
    let done = execute(&plan.items()[0], &ctx);
    assert!(
        matches!(&done, Executed::Failed(VfsError::AlreadyExists { .. })),
        "{done:?}"
    );
    assert_eq!(read(&vfs, "/dst/a.txt"), THEIRS);
    assert_clean(&vfs);
}

/// F54: a packed archive does not replace a file that took its name while the
/// members were being read.
#[test]
fn a_packed_archive_does_not_replace_a_newcomer() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a.txt", MINE.to_vec())
            .dir("/dst")
            .build(),
    );
    let archive = vp("/dst/new.zip");
    vfs.schedule(FaultRule::occupy(OpKind::Read, &archive, THEIRS).on_path(&vp("/a.txt")));
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Pack {
                sources: vec![vp("/a.txt")],
                destination: archive,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
    assert_eq!(read(&vfs, "/dst/new.zip"), THEIRS);
    assert_clean(&vfs);
}

/// F54: a new empty file is published without replacing too.
#[test]
fn a_new_file_does_not_replace_a_newcomer() {
    let vfs = Arc::new(FakeVfs::builder().dir("/dst").build());
    let target = vp("/dst/new.txt");
    vfs.schedule(FaultRule::occupy(OpKind::Write, &target, THEIRS).on_path(&target));
    let engine = engine(&vfs);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::CreateFile { path: target },
            ConflictPolicy::Fail,
        ))
        .expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
    assert_eq!(read(&vfs, "/dst/new.txt"), THEIRS);
    assert_clean(&vfs);
}

/// An occupant on such a medium is still found, and still refused under Fail.
#[test]
fn an_unsupported_publish_still_reports_an_occupant_under_fail() {
    let vfs = occupied_during_the_copy();
    vfs.schedule(
        FaultRule::fail(OpKind::NoReplacePublish, VfsError::no_replace_unsupported())
            .on_path(&vp("/dst/a.txt")),
    );
    let engine = engine(&vfs);

    let id = submit(&engine, &vfs, ConflictPolicy::Fail);
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));

    let failures = engine.failures(id, 0, 10).expect("failures");
    assert!(
        matches!(&failures.failures[0].error, VfsError::AlreadyExists { .. }),
        "{:?}",
        failures.failures[0].error
    );
    assert_eq!(read(&vfs, "/dst/a.txt"), THEIRS);
    assert_clean(&vfs);
}

/// A refusal whose occupant is gone by the time the runner looks is retried
/// once — and only once: a refusal that keeps recurring with nothing there
/// fails the item rather than looping.
#[test]
fn a_refusal_with_no_occupant_is_retried_exactly_once() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a.txt", MINE.to_vec())
            .dir("/dst")
            .build(),
    );
    vfs.schedule(
        FaultRule::fail(
            OpKind::NoReplacePublish,
            VfsError::AlreadyExists {
                path: "/dst/a.txt".to_owned(),
            },
        )
        .on_path(&vp("/dst/a.txt")),
    );
    let engine = engine(&vfs);

    let id = submit(&engine, &vfs, ConflictPolicy::Fail);
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));

    let publishes: u64 = vfs
        .fault_reports()
        .iter()
        .map(|report| report.calls_seen)
        .sum();
    assert_eq!(publishes, 2, "one attempt and one retry");
    assert!(missing(&vfs, "/dst/a.txt"), "nothing was published");
    assert_eq!(vfs.in_flight_writes(), 0);
}
