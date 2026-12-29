//! Engine-owned selection for the top of the durable undo stack.

#![allow(clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use quickthorn_ops::{
    BackupCleanupFailureKind, ConflictDecision, ConflictPolicy, Engine, EngineUndoStatus,
    JobRequest, JobSpec, JobState, Journal, ProviderIdentity, UndoEffect, UndoLimits, UndoOrigin,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{UndoBackupTag, VPath, VfsError, VfsProvider};

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("valid test path")
}

fn durable_engine(vfs: &Arc<FakeVfs>, journal: Journal) -> Engine {
    Engine::open_with_provider_identity(
        Arc::clone(vfs) as Arc<_>,
        ProviderIdentity::new("fake:undo-slot"),
        journal,
        |_| {},
    )
    .expect("open durable engine")
}

/// One undo step: every newer entry evicts the older one and its backups.
fn single_step_engine(vfs: &Arc<FakeVfs>, journal: Journal) -> Engine {
    durable_engine(vfs, journal).with_undo_limits(UndoLimits::new(
        std::num::NonZeroUsize::MIN,
        UndoLimits::DEFAULT.max_backup_bytes(),
    ))
}

fn ready_job(engine: &Engine) -> quickthorn_api::JobId {
    match engine.undo_status() {
        EngineUndoStatus::Ready(descriptor) => descriptor.source_job_id(),
        other => panic!("expected ready undo slot, got {other:?}"),
    }
}

#[test]
fn reopening_under_a_different_provider_identity_is_unavailable() {
    let directory = tempfile::tempdir().expect("journal directory");
    let journal_path = directory.path().join("queue.jsonl");
    let vfs = Arc::new(FakeVfs::builder().build());
    let engine = durable_engine(&vfs, Journal::open(&journal_path).expect("open journal"));
    let job = engine
        .submit(JobSpec::new(
            JobRequest::CreateFile {
                path: path("/created.txt"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit create");
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    assert!(matches!(engine.undo_status(), EngineUndoStatus::Ready(_)));
    drop(engine);

    let reopened = Engine::open_with_provider_identity(
        Arc::clone(&vfs) as Arc<_>,
        ProviderIdentity::new("fake:different-provider"),
        Journal::open(&journal_path).expect("reopen journal"),
        |_| {},
    )
    .expect("reopen engine");
    let EngineUndoStatus::Unavailable(descriptor) = reopened.undo_status() else {
        panic!("a receipt from another provider must not be ready");
    };
    assert_eq!(descriptor.source_job_id(), job);
    assert!(descriptor
        .reason()
        .contains("needs the drive this step was made on"));
    assert!(vfs.metadata(&path("/created.txt")).is_ok());
}

#[test]
fn completed_with_errors_arms_only_its_successful_effects_and_survives_restart() {
    let directory = tempfile::tempdir().expect("journal directory");
    let journal_path = directory.path().join("queue.jsonl");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/first.txt", b"first".to_vec())
            .file_with_content("/second.txt", b"second".to_vec())
            .dir("/out")
            .file_with_content("/out/second.txt", b"occupied".to_vec())
            .build(),
    );
    let engine = durable_engine(&vfs, Journal::open(&journal_path).expect("open journal"));
    let job = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![path("/first.txt"), path("/second.txt")],
                destination: path("/out"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit partial copy");

    assert_eq!(engine.wait(job), Some(JobState::CompletedWithErrors));
    let EngineUndoStatus::Ready(descriptor) = engine.undo_status() else {
        panic!("successful subset must arm ready");
    };
    assert_eq!(descriptor.source_job_id(), job);
    assert_eq!(descriptor.origin(), UndoOrigin::Copy);
    assert_eq!(descriptor.submission_sequence(), job.get());
    assert_eq!(engine.undo_facts(job).expect("facts").effects().len(), 1);
    drop(engine);

    let reopened = durable_engine(&vfs, Journal::open(&journal_path).expect("reopen journal"));
    assert_eq!(ready_job(&reopened), job);
}

#[test]
fn zero_mutation_and_parked_jobs_do_not_replace_the_older_slot() {
    let directory = tempfile::tempdir().expect("journal directory");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/source.txt", b"source".to_vec())
            .dir("/out")
            .file_with_content("/out/source.txt", b"occupied".to_vec())
            .build(),
    );
    let engine = durable_engine(
        &vfs,
        Journal::open(directory.path().join("queue.jsonl")).expect("open journal"),
    );
    let older = engine
        .submit(JobSpec::new(
            JobRequest::CreateFile {
                path: path("/older.txt"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit older mutation");
    assert_eq!(engine.wait(older), Some(JobState::Completed));
    assert_eq!(ready_job(&engine), older);

    let parked = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![path("/source.txt")],
                destination: path("/out"),
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit parked copy");
    assert_eq!(engine.wait(parked), Some(JobState::AwaitingDecision));
    assert_eq!(engine.undo_status(), EngineUndoStatus::Busy);

    engine.pause(parked).expect("pause parked job");
    engine
        .resolve_conflict(parked, ConflictDecision::Skip, false)
        .expect("unpark paused job");
    assert_eq!(engine.wait(parked), Some(JobState::Paused));
    assert_eq!(engine.undo_status(), EngineUndoStatus::Busy);
    engine.cancel(parked).expect("cancel parked job");
    assert_eq!(engine.wait(parked), Some(JobState::Cancelled));
    assert_eq!(ready_job(&engine), older);

    let skipped = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![path("/source.txt")],
                destination: path("/out"),
            },
            ConflictPolicy::Skip,
        ))
        .expect("submit skipped copy");
    assert_eq!(engine.wait(skipped), Some(JobState::CompletedWithErrors));
    assert_eq!(ready_job(&engine), older);
}

#[test]
fn a_cancelled_job_with_one_completed_item_arms_that_subset() {
    let directory = tempfile::tempdir().expect("journal directory");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/first.txt", b"first".to_vec())
            .file_with_content("/second.txt", b"second".to_vec())
            .dir("/out")
            .file_with_content("/out/second.txt", b"occupied".to_vec())
            .build(),
    );
    let engine = durable_engine(
        &vfs,
        Journal::open(directory.path().join("queue.jsonl")).expect("open journal"),
    );
    let job = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![path("/first.txt"), path("/second.txt")],
                destination: path("/out"),
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit partial copy");
    assert_eq!(engine.wait(job), Some(JobState::AwaitingDecision));
    engine.cancel(job).expect("cancel partial copy");
    assert_eq!(engine.wait(job), Some(JobState::Cancelled));
    assert_eq!(ready_job(&engine), job);
    assert_eq!(engine.undo_facts(job).expect("facts").effects().len(), 1);
}

#[test]
fn later_submission_wins_even_when_the_older_job_finishes_last() {
    let directory = tempfile::tempdir().expect("journal directory");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/source.txt", b"new".to_vec())
            .dir("/out")
            .file_with_content("/out/source.txt", b"old".to_vec())
            .build(),
    );
    let engine = durable_engine(
        &vfs,
        Journal::open(directory.path().join("queue.jsonl")).expect("open journal"),
    );
    let older = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![path("/source.txt")],
                destination: path("/out"),
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit older parked job");
    assert_eq!(engine.wait(older), Some(JobState::AwaitingDecision));

    let newer = engine
        .submit(JobSpec::new(
            JobRequest::CreateFile {
                path: path("/newer.txt"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit newer job");
    assert_eq!(engine.wait(newer), Some(JobState::Completed));
    assert_eq!(engine.undo_status(), EngineUndoStatus::Busy);

    engine
        .resolve_conflict(older, ConflictDecision::Overwrite, false)
        .expect("finish older overwrite");
    assert_eq!(engine.wait(older), Some(JobState::Completed));
    assert_eq!(ready_job(&engine), newer);
}

#[test]
fn recovered_unfinished_work_masks_a_durable_ready_slot_as_busy() {
    let directory = tempfile::tempdir().expect("journal directory");
    let journal_path = directory.path().join("queue.jsonl");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/source.txt", b"source".to_vec())
            .dir("/out")
            .file_with_content("/out/source.txt", b"occupied".to_vec())
            .build(),
    );
    let engine = durable_engine(&vfs, Journal::open(&journal_path).expect("open journal"));
    let older = engine
        .submit(JobSpec::new(
            JobRequest::CreateFile {
                path: path("/older.txt"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit older job");
    assert_eq!(engine.wait(older), Some(JobState::Completed));
    let unfinished = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![path("/source.txt")],
                destination: path("/out"),
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit parked job");
    assert_eq!(engine.wait(unfinished), Some(JobState::AwaitingDecision));
    drop(engine);

    let reopened = durable_engine(&vfs, Journal::open(&journal_path).expect("reopen journal"));
    let recovered = reopened.job(unfinished).expect("recovered job");
    assert_eq!(recovered.state, JobState::AwaitingDecision);
    assert!(
        !recovered.awaiting_resume,
        "a recovered unanswered collision is directly answerable"
    );
    assert_eq!(reopened.undo_status(), EngineUndoStatus::Busy);
    let source = vfs
        .read(&path("/source.txt"))
        .expect("source")
        .read_to_end()
        .expect("source bytes");
    let occupant = vfs
        .read(&path("/out/source.txt"))
        .expect("occupant")
        .read_to_end()
        .expect("occupant bytes");
    assert_eq!(source, b"source");
    assert_eq!(occupant, b"occupied");
    reopened
        .resolve_conflict_observed(
            unfinished,
            ConflictDecision::Skip,
            false,
            Some(recovered.generation),
        )
        .expect("answer recovered collision");
    assert_eq!(
        reopened.wait(unfinished),
        Some(JobState::CompletedWithErrors)
    );
    assert_eq!(ready_job(&reopened), older);
    assert_eq!(
        vfs.read(&path("/source.txt"))
            .expect("source")
            .read_to_end()
            .expect("source bytes"),
        source
    );
    assert_eq!(
        vfs.read(&path("/out/source.txt"))
            .expect("occupant")
            .read_to_end()
            .expect("occupant bytes"),
        occupant
    );
}

#[test]
fn an_irreversible_mutation_is_a_barrier_over_an_older_receipt() {
    let directory = tempfile::tempdir().expect("journal directory");
    let journal_path = directory.path().join("queue.jsonl");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/victim.txt", b"victim".to_vec())
            .build(),
    );
    let engine = durable_engine(&vfs, Journal::open(&journal_path).expect("open journal"));
    let older = engine
        .submit(JobSpec::new(
            JobRequest::CreateFile {
                path: path("/older.txt"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit older mutation");
    assert_eq!(engine.wait(older), Some(JobState::Completed));

    let deletion = engine
        .submit(JobSpec::new(
            JobRequest::Delete {
                targets: vec![path("/victim.txt")],
                recursive: false,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit permanent delete");
    assert_eq!(engine.wait(deletion), Some(JobState::Completed));
    let EngineUndoStatus::Unavailable(descriptor) = engine.undo_status() else {
        panic!("permanent delete must be an undo barrier");
    };
    assert_eq!(descriptor.source_job_id(), deletion);
    assert_eq!(descriptor.origin(), UndoOrigin::PermanentDelete);
    assert!(descriptor.reason().contains("permanently deleted"));
    drop(engine);

    let reopened = durable_engine(&vfs, Journal::open(&journal_path).expect("reopen journal"));
    let EngineUndoStatus::Unavailable(recovered) = reopened.undo_status() else {
        panic!("permanent-delete barrier must survive restart");
    };
    assert_eq!(recovered.source_job_id(), deletion);
    assert_eq!(recovered.origin(), UndoOrigin::PermanentDelete);
}

#[test]
fn mixed_reversible_and_irreversible_success_is_unavailable() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/new.txt", b"new".to_vec())
            .file_with_content("/replace.txt", b"replacement".to_vec())
            .dir("/out")
            .file_with_content("/out/replace.txt", b"old".to_vec())
            .build(),
    );
    // No journal means the overwrite cannot claim durable backup ownership.
    let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, |_| {})
        .with_provider_identity(ProviderIdentity::new("fake:undo-slot"));
    let job = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![path("/new.txt"), path("/replace.txt")],
                destination: path("/out"),
            },
            ConflictPolicy::Overwrite,
        ))
        .expect("submit mixed copy");
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    assert!(matches!(
        engine.undo_status(),
        EngineUndoStatus::Unavailable(_)
    ));
    let facts = engine.undo_facts(job).expect("mixed facts");
    assert_eq!(facts.effects().len(), 1);
    assert_eq!(facts.unavailable_reasons().len(), 1);
}

#[test]
fn evicting_a_ready_entry_cleans_only_its_exact_owned_backup() {
    let directory = tempfile::tempdir().expect("journal directory");
    let journal_path = directory.path().join("queue.jsonl");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/source.txt", b"new".to_vec())
            .dir("/out")
            .file_with_content("/out/source.txt", b"old".to_vec())
            .build(),
    );
    let engine = single_step_engine(&vfs, Journal::open(&journal_path).expect("open journal"));
    let overwritten = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![path("/source.txt")],
                destination: path("/out"),
            },
            ConflictPolicy::Overwrite,
        ))
        .expect("submit overwrite");
    assert_eq!(engine.wait(overwritten), Some(JobState::Completed));
    let tag = match engine
        .undo_facts(overwritten)
        .expect("overwrite facts")
        .effects()
    {
        [UndoEffect::Replaced { backup, .. }] => backup.clone(),
        effects => panic!("expected one replacement effect, got {effects:?}"),
    };

    let newer = engine
        .submit(JobSpec::new(
            JobRequest::CreateFile {
                path: path("/newer.txt"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit newer mutation");
    assert_eq!(engine.wait(newer), Some(JobState::Completed));
    assert_eq!(ready_job(&engine), newer);
    assert!(engine.pending_backup_cleanups().is_empty());
    assert!(vfs
        .restore_undo_backup(&path("/out/source.txt"), tag.tag())
        .is_err());

    let lookalike = UndoBackupTag::new("lookalike-user-tag").expect("valid tag");
    assert!(vfs
        .restore_undo_backup(&path("/out/source.txt"), &lookalike)
        .is_err());
}

#[test]
fn eviction_cleanup_refusal_stays_exact_durable_and_visible() {
    let directory = tempfile::tempdir().expect("journal directory");
    let journal_path = directory.path().join("queue.jsonl");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/source.txt", b"new".to_vec())
            .dir("/out")
            .file_with_content("/out/source.txt", b"old".to_vec())
            .build(),
    );
    let engine = single_step_engine(&vfs, Journal::open(&journal_path).expect("open journal"));
    let overwritten = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![path("/source.txt")],
                destination: path("/out"),
            },
            ConflictPolicy::Overwrite,
        ))
        .expect("submit overwrite");
    assert_eq!(engine.wait(overwritten), Some(JobState::Completed));
    vfs.schedule(
        FaultRule::fail(
            OpKind::DiscardUndoBackup,
            VfsError::Io {
                message: "cleanup refused".to_owned(),
            },
        )
        .on_path(&path("/out/source.txt")),
    );

    let newer = engine
        .submit(JobSpec::new(
            JobRequest::CreateFile {
                path: path("/newer.txt"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit newer job");
    assert_eq!(engine.wait(newer), Some(JobState::Completed));
    assert_eq!(ready_job(&engine), newer);
    assert_eq!(engine.pending_backup_cleanups().len(), 1);
    assert_eq!(engine.backup_cleanup_failures().len(), 1);
    assert_eq!(
        engine.backup_cleanup_failures()[0].kind(),
        BackupCleanupFailureKind::Provider
    );
    let exact = engine.pending_backup_cleanups()[0].clone();
    drop(engine);

    let recovered = quickthorn_ops::replay(&journal_path).expect("replay cleanup refusal");
    assert_eq!(recovered.pending_backup_cleanups, vec![exact]);
}

/// The old file is already set aside when its replacement is interrupted for
/// good. Reopening gives it its name back, before anything is resumed.
#[test]
fn an_interrupted_replacement_gives_the_old_file_back() {
    let directory = tempfile::tempdir().expect("journal directory");
    let journal_path = directory.path().join("queue.jsonl");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/source.txt", b"new".to_vec())
            .dir("/out")
            .file_with_content("/out/source.txt", b"old".to_vec())
            .build(),
    );
    let (hang, gate) = FaultRule::hang(OpKind::Write);
    vfs.schedule(hang);
    let engine = durable_engine(&vfs, Journal::open(&journal_path).expect("open journal"));
    let job = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![path("/source.txt")],
                destination: path("/out"),
            },
            ConflictPolicy::Overwrite,
        ))
        .expect("submit overwrite");
    assert!(gate.wait_until_entered(std::time::Duration::from_secs(20)));
    assert!(vfs.metadata(&path("/out/source.txt")).is_err());

    // What a killed process leaves: this journal and these files.
    let left_path = directory.path().join("left.jsonl");
    std::fs::copy(&journal_path, &left_path).expect("journal as it was left");
    let reopened = durable_engine(&vfs, Journal::open(&left_path).expect("reopen"));
    let old = vfs
        .read_bounded_no_follow(&path("/out/source.txt"), 16)
        .expect("old file is back");
    assert_eq!(old, b"old");
    drop(reopened);
    gate.release();
    let _ = engine.wait(job);
}
