//! Bounded, durable, workspace-global multi-step undo stack.

#![allow(clippy::expect_used, clippy::panic)]

use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::Arc;

use quickthorn_api::JobId;
use quickthorn_ops::{
    ConflictDecision, ConflictPolicy, EffectPath, Engine, EngineUndoEntry, EngineUndoStatus,
    JobRequest, JobSpec, JobState, Journal, OpsError, ProviderIdentity, RetentionPolicy,
    UndoEffect, UndoLimits, UndoOrigin, UndoReceipt, UndoSubmitError, UNDO_BACKUP_LIMIT_REASON,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{
    MountTable, MountedProvider, MutationProof, UndoBackupTag, VPath, VfsProvider,
};

const PROVIDER: &str = "fake:undo-stack";

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("valid test path")
}

fn open(vfs: &Arc<FakeVfs>, journal: &Path) -> Engine {
    Engine::open_with_provider_identity(
        Arc::clone(vfs) as Arc<_>,
        ProviderIdentity::new(PROVIDER),
        Journal::open(journal).expect("open journal"),
        |_| {},
    )
    .expect("open durable engine")
}

fn limits(steps: usize, bytes: u64) -> UndoLimits {
    UndoLimits::new(NonZeroUsize::new(steps).expect("nonzero steps"), bytes)
}

fn run(engine: &Engine, request: JobRequest, policy: ConflictPolicy) -> JobId {
    let job = engine
        .submit(JobSpec::new(request, policy))
        .expect("submit job");
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    job
}

fn mkdir(engine: &Engine, target: &str) -> JobId {
    run(
        engine,
        JobRequest::Mkdir { path: path(target) },
        ConflictPolicy::Fail,
    )
}

fn overwrite(engine: &Engine, source: &str, destination: &str) -> JobId {
    run(
        engine,
        JobRequest::Copy {
            sources: vec![path(source)],
            destination: path(destination),
        },
        ConflictPolicy::Overwrite,
    )
}

fn undo(engine: &Engine) -> JobId {
    let reverse = engine.submit_undo().expect("submit undo");
    assert_eq!(engine.wait(reverse), Some(JobState::Completed));
    reverse
}

/// Stack entries newest first as `(source job, ready?)`.
fn stack(engine: &Engine) -> Vec<(JobId, bool)> {
    engine
        .undo_stack_summary()
        .into_iter()
        .map(|entry| match entry {
            EngineUndoEntry::Ready(descriptor) => (descriptor.source_job_id(), true),
            EngineUndoEntry::Unavailable(descriptor) => (descriptor.source_job_id(), false),
        })
        .collect()
}

fn ready_top(engine: &Engine) -> JobId {
    match engine.undo_status() {
        EngineUndoStatus::Ready(descriptor) => descriptor.source_job_id(),
        other => panic!("expected a ready top entry, got {other:?}"),
    }
}

fn undo_error(engine: &Engine) -> UndoSubmitError {
    match engine.submit_undo().expect_err("undo must refuse") {
        OpsError::Undo(error) => error,
        other => panic!("expected a typed undo refusal, got {other:?}"),
    }
}

fn backup_tag(engine: &Engine, job: JobId) -> UndoBackupTag {
    let facts = engine.undo_facts(job).expect("job facts");
    let tags: Vec<UndoBackupTag> = facts
        .effects()
        .iter()
        .filter_map(|effect| match effect {
            UndoEffect::Replaced { backup, .. } => Some(backup.tag().clone()),
            UndoEffect::MovedCrossVolume {
                backup: Some(backup),
                ..
            } => Some(backup.tag().clone()),
            _ => None,
        })
        .collect();
    match tags.as_slice() {
        [tag] => tag.clone(),
        _ => panic!("expected one replacement backup, got {:?}", facts.effects()),
    }
}

fn read(vfs: &FakeVfs, target: &str) -> Vec<u8> {
    vfs.read(&path(target))
        .expect("open file")
        .read_to_end()
        .expect("file bytes")
}

/// Three overwrites of `/out/f{n}` whose old contents differ in size.
fn overwrite_fixture() -> (Arc<FakeVfs>, [&'static [u8]; 3]) {
    let old: [&'static [u8]; 3] = [b"old-1", b"old-two", b"old-three-longest"];
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/in")
            .file_with_content("/in/f1", b"new".to_vec())
            .file_with_content("/in/f2", b"new".to_vec())
            .file_with_content("/in/f3", b"new".to_vec())
            .dir("/out")
            .file_with_content("/out/f1", old[0].to_vec())
            .file_with_content("/out/f2", old[1].to_vec())
            .file_with_content("/out/f3", old[2].to_vec())
            .build(),
    );
    (vfs, old)
}

#[test]
fn mkdir_then_copy_undoes_one_reverse_job_per_step() {
    let dir = tempfile::tempdir().expect("journal directory");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/f", b"payload".to_vec())
            .build(),
    );
    let engine = open(&vfs, &dir.path().join("queue.jsonl"));
    let made = mkdir(&engine, "/A");
    let copied = run(
        &engine,
        JobRequest::Copy {
            sources: vec![path("/f")],
            destination: path("/A"),
        },
        ConflictPolicy::Fail,
    );
    assert_eq!(stack(&engine), vec![(copied, true), (made, true)]);

    let jobs_before = engine.jobs().len();
    let first = undo(&engine);
    assert_eq!(engine.job(first).expect("reverse job").verb, "undo");
    assert_eq!(engine.jobs().len(), jobs_before + 1, "one reverse job");
    assert!(vfs.metadata(&path("/A/f")).is_err());
    assert!(vfs.metadata(&path("/A")).is_ok());
    assert_eq!(ready_top(&engine), made);

    undo(&engine);
    assert_eq!(engine.jobs().len(), jobs_before + 2);
    assert!(vfs.metadata(&path("/A")).is_err());
    assert!(engine.undo_stack_summary().is_empty());
    assert!(matches!(undo_error(&engine), UndoSubmitError::Spent));
}

#[test]
fn copy_then_rename_undoes_the_rename_first_then_the_copy() {
    let dir = tempfile::tempdir().expect("journal directory");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/src.txt", b"copied".to_vec())
            .file_with_content("/a.txt", b"renamed".to_vec())
            .dir("/out")
            .build(),
    );
    let engine = open(&vfs, &dir.path().join("queue.jsonl"));
    let copy = run(
        &engine,
        JobRequest::Copy {
            sources: vec![path("/src.txt")],
            destination: path("/out"),
        },
        ConflictPolicy::Fail,
    );
    let rename = run(
        &engine,
        JobRequest::Rename {
            from: path("/a.txt"),
            to: path("/b.txt"),
        },
        ConflictPolicy::Fail,
    );

    assert_eq!(ready_top(&engine), rename);
    undo(&engine);
    assert_eq!(read(&vfs, "/a.txt"), b"renamed");
    assert!(
        vfs.metadata(&path("/out/src.txt")).is_ok(),
        "copy untouched"
    );
    assert_eq!(ready_top(&engine), copy);
    undo(&engine);
    assert!(vfs.metadata(&path("/out/src.txt")).is_err());
}

#[test]
fn an_earlier_submission_that_finishes_last_sits_beneath_the_newer_job() {
    let dir = tempfile::tempdir().expect("journal directory");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/source.txt", b"new".to_vec())
            .dir("/out")
            .file_with_content("/out/source.txt", b"old".to_vec())
            .build(),
    );
    let engine = open(&vfs, &dir.path().join("queue.jsonl"));
    let older = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![path("/source.txt")],
                destination: path("/out"),
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit older parked copy");
    assert_eq!(engine.wait(older), Some(JobState::AwaitingDecision));
    let newer = run(
        &engine,
        JobRequest::CreateFile {
            path: path("/newer.txt"),
        },
        ConflictPolicy::Fail,
    );
    engine
        .resolve_conflict(older, ConflictDecision::Overwrite, false)
        .expect("finish older overwrite");
    assert_eq!(engine.wait(older), Some(JobState::Completed));

    assert_eq!(stack(&engine), vec![(newer, true), (older, true)]);
    undo(&engine);
    assert_eq!(ready_top(&engine), older);
    undo(&engine);
    assert_eq!(read(&vfs, "/out/source.txt"), b"old");
}

#[test]
fn a_permanent_delete_barrier_blocks_undo_and_keeps_the_older_entry() {
    let dir = tempfile::tempdir().expect("journal directory");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/victim.txt", b"victim".to_vec())
            .build(),
    );
    let engine = open(&vfs, &dir.path().join("queue.jsonl"));
    let created = run(
        &engine,
        JobRequest::CreateFile {
            path: path("/older.txt"),
        },
        ConflictPolicy::Fail,
    );
    let deletion = run(
        &engine,
        JobRequest::Delete {
            targets: vec![path("/victim.txt")],
            recursive: false,
        },
        ConflictPolicy::Fail,
    );
    let jobs_before = engine.jobs().len();

    let UndoSubmitError::Unavailable { reason } = undo_error(&engine) else {
        panic!("a barrier must refuse as unavailable");
    };
    assert!(reason.contains("permanently deleted"), "{reason}");
    assert_eq!(engine.jobs().len(), jobs_before, "no reverse job");
    assert!(vfs.metadata(&path("/older.txt")).is_ok());
    assert_eq!(stack(&engine), vec![(deletion, false), (created, true)]);
}

#[test]
fn a_step_cap_of_two_keeps_only_the_latest_two_mkdirs() {
    let dir = tempfile::tempdir().expect("journal directory");
    let vfs = Arc::new(FakeVfs::builder().build());
    let engine = open(&vfs, &dir.path().join("queue.jsonl")).with_undo_limits(limits(2, u64::MAX));
    let jobs: Vec<JobId> = ["/a", "/b", "/c"]
        .into_iter()
        .map(|target| mkdir(&engine, target))
        .collect();

    assert_eq!(stack(&engine), vec![(jobs[2], true), (jobs[1], true)]);
    undo(&engine);
    undo(&engine);
    assert!(matches!(undo_error(&engine), UndoSubmitError::Spent));
    assert!(vfs.metadata(&path("/a")).is_ok(), "evicted step stays done");
    assert!(vfs.metadata(&path("/b")).is_err());
    assert!(vfs.metadata(&path("/c")).is_err());
}

#[test]
fn the_byte_cap_evicts_the_oldest_backup_and_keeps_the_newer_ones() {
    let dir = tempfile::tempdir().expect("journal directory");
    let (vfs, old) = overwrite_fixture();
    let cap = (old[1].len() + old[2].len()) as u64;
    let engine = open(&vfs, &dir.path().join("queue.jsonl")).with_undo_limits(limits(20, cap));
    let jobs: Vec<JobId> = (1..=3)
        .map(|n| overwrite(&engine, &format!("/in/f{n}"), "/out"))
        .collect();
    let tags: Vec<UndoBackupTag> = jobs.iter().map(|job| backup_tag(&engine, *job)).collect();

    assert_eq!(stack(&engine), vec![(jobs[2], true), (jobs[1], true)]);
    assert_eq!(
        vfs.undo_backup_exists(&path("/out/f1"), &tags[0]).ok(),
        Some(false)
    );
    assert_eq!(
        vfs.undo_backup_exists(&path("/out/f2"), &tags[1]).ok(),
        Some(true)
    );
    assert_eq!(
        vfs.undo_backup_exists(&path("/out/f3"), &tags[2]).ok(),
        Some(true)
    );
    assert!(engine.pending_backup_cleanups().is_empty());

    undo(&engine);
    undo(&engine);
    assert_eq!(read(&vfs, "/out/f3"), old[2]);
    assert_eq!(read(&vfs, "/out/f2"), old[1]);
    assert_eq!(read(&vfs, "/out/f1"), b"new", "the evicted overwrite stays");
}

#[test]
fn an_oversize_backup_completes_and_pushes_a_size_limit_barrier() {
    let dir = tempfile::tempdir().expect("journal directory");
    let (vfs, old) = overwrite_fixture();
    let cap = old[0].len() as u64 - 1;
    let engine = open(&vfs, &dir.path().join("queue.jsonl")).with_undo_limits(limits(20, cap));
    let made = mkdir(&engine, "/made");
    let job = overwrite(&engine, "/in/f1", "/out");
    let tag = backup_tag(&engine, job);

    assert_eq!(read(&vfs, "/out/f1"), b"new");
    assert_eq!(stack(&engine), vec![(job, false), (made, true)]);
    let EngineUndoStatus::Unavailable(barrier) = engine.undo_status() else {
        panic!("an oversize backup must be a barrier");
    };
    assert_eq!(barrier.reason(), UNDO_BACKUP_LIMIT_REASON);
    assert_eq!(
        vfs.undo_backup_exists(&path("/out/f1"), &tag).ok(),
        Some(false)
    );
    assert!(matches!(
        undo_error(&engine),
        UndoSubmitError::Unavailable { .. }
    ));
}

#[test]
fn a_barrier_keeps_its_own_backup_until_it_is_evicted() {
    let dir = tempfile::tempdir().expect("journal directory");
    let source = Arc::new(
        FakeVfs::builder()
            .file_with_content("/item.txt", b"moving".to_vec())
            .dir("/folder")
            .build(),
    );
    let destination = Arc::new(
        FakeVfs::builder()
            .file_with_content("/item.txt", b"prior".to_vec())
            .file_with_content("/folder", b"blocking file".to_vec())
            .build(),
    );
    let mut mounts = MountTable::new();
    mounts.mount(path("/source"), Arc::clone(&source) as Arc<_>);
    mounts.mount(path("/destination"), Arc::clone(&destination) as Arc<_>);
    let engine = Engine::open_with_provider_identity(
        MountedProvider::new(mounts).as_provider(),
        ProviderIdentity::new(PROVIDER),
        Journal::open(dir.path().join("queue.jsonl")).expect("open journal"),
        |_| {},
    )
    .expect("open durable engine")
    .with_undo_limits(limits(2, u64::MAX));
    // Replacing an existing file with a directory is irreversible: a barrier
    // that still replaced (and backed up) the regular destination file.
    let moved = run(
        &engine,
        JobRequest::Copy {
            sources: vec![path("/source/item.txt"), path("/source/folder")],
            destination: path("/destination"),
        },
        ConflictPolicy::Overwrite,
    );
    let tag = backup_tag(&engine, moved);
    let made = mkdir(&engine, "/destination/A");
    assert_eq!(stack(&engine), vec![(made, true), (moved, false)]);
    assert_eq!(
        destination
            .undo_backup_exists(&path("/item.txt"), &tag)
            .ok(),
        Some(true)
    );

    let newer = mkdir(&engine, "/destination/B");
    assert_eq!(stack(&engine), vec![(newer, true), (made, true)]);
    assert_eq!(
        destination
            .undo_backup_exists(&path("/item.txt"), &tag)
            .ok(),
        Some(false)
    );
    assert!(engine.pending_backup_cleanups().is_empty());
}

#[test]
fn lowering_the_limits_live_evicts_immediately_and_durably() {
    let dir = tempfile::tempdir().expect("journal directory");
    let journal = dir.path().join("queue.jsonl");
    let vfs = Arc::new(FakeVfs::builder().build());
    let engine = open(&vfs, &journal);
    let jobs: Vec<JobId> = ["/a", "/b", "/c"]
        .into_iter()
        .map(|target| mkdir(&engine, target))
        .collect();
    assert_eq!(stack(&engine).len(), jobs.len());

    engine
        .set_undo_limits(limits(1, u64::MAX))
        .expect("lower limits");
    assert_eq!(engine.undo_limits(), limits(1, u64::MAX));
    assert_eq!(stack(&engine), vec![(jobs[2], true)]);
    drop(engine);

    assert_eq!(stack(&open(&vfs, &journal)), vec![(jobs[2], true)]);
}

#[test]
fn a_restart_reopens_the_same_multi_entry_stack() {
    let dir = tempfile::tempdir().expect("journal directory");
    let journal = dir.path().join("queue.jsonl");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/victim.txt", b"victim".to_vec())
            .build(),
    );
    let engine = open(&vfs, &journal);
    mkdir(&engine, "/a");
    run(
        &engine,
        JobRequest::Delete {
            targets: vec![path("/victim.txt")],
            recursive: false,
        },
        ConflictPolicy::Fail,
    );
    let top = mkdir(&engine, "/b");
    let before = stack(&engine);
    assert_eq!(before.len(), 3);
    assert_eq!(before[0], (top, true));
    drop(engine);

    let reopened = open(&vfs, &journal);
    assert_eq!(stack(&reopened), before);
    undo(&reopened);
    assert!(vfs.metadata(&path("/b")).is_err());
    assert_eq!(stack(&reopened), before[1..].to_vec());
}

#[test]
fn compaction_rewrites_the_stack_in_the_stack_format() {
    let dir = tempfile::tempdir().expect("journal directory");
    let journal = dir.path().join("queue.jsonl");
    let vfs = Arc::new(FakeVfs::builder().build());
    let keep = 10u32;
    let engine = open(&vfs, &journal);
    for n in 0..=keep {
        mkdir(&engine, &format!("/d{n}"));
    }
    let before = stack(&engine);
    assert_eq!(before.len(), keep as usize + 1);
    drop(engine);
    let uncompacted = std::fs::read_to_string(&journal).expect("journal text");

    let policy = RetentionPolicy::new(keep, None).expect("valid policy");
    drop(Journal::open_with(&journal, policy).expect("open and compact"));
    let compacted = std::fs::read_to_string(&journal).expect("compacted text");
    assert!(compacted.len() < uncompacted.len(), "compaction ran");
    assert_eq!(compacted.lines().next(), Some("{\"Version\":15}"));

    let reopened = open(&vfs, &journal);
    assert_eq!(stack(&reopened), before);
    undo(&reopened);
    assert!(vfs.metadata(&path(&format!("/d{keep}"))).is_err());
}

fn created_receipt(job: u64, target: &str) -> UndoReceipt {
    UndoReceipt::new(
        JobId::new(job),
        UndoOrigin::Mkdir,
        job,
        vec![UndoEffect::Created {
            target: EffectPath::new(ProviderIdentity::new(PROVIDER), path(target)),
            proof: MutationProof::new(1, [job as u8; MutationProof::TOKEN_LEN]),
        }],
    )
}

fn legacy_ready_lines(receipt: &UndoReceipt) -> String {
    let receipt_line = serde_json::json!({
        "UndoReceipt": { "version": 1, "receipt": receipt }
    });
    let ready_line = serde_json::json!({
        "UndoReady": {
            "version": 1,
            "source_job": receipt.source_job_id().get(),
            "submission_sequence": receipt.submission_sequence(),
        }
    });
    format!("{receipt_line}\n{ready_line}\n")
}

#[test]
fn a_previous_format_journal_opens_with_only_its_newest_ready_slot() {
    let dir = tempfile::tempdir().expect("journal directory");
    let journal = dir.path().join("queue.jsonl");
    let mut text = String::from("{\"Version\":14}\n");
    for job in [3, 5, 7] {
        text.push_str(&legacy_ready_lines(&created_receipt(
            job,
            &format!("/d{job}"),
        )));
    }
    std::fs::write(&journal, text).expect("write format-14 journal");
    let vfs = Arc::new(FakeVfs::builder().build());

    let engine = open(&vfs, &journal);
    assert_eq!(stack(&engine), vec![(JobId::new(7), true)]);
    let next = mkdir(&engine, "/next");
    let expected = vec![(next, true), (JobId::new(7), true)];
    assert_eq!(stack(&engine), expected);
    drop(engine);

    assert_eq!(stack(&open(&vfs, &journal)), expected);
}

#[test]
fn a_legacy_replacement_without_a_recorded_size_counts_as_zero_bytes() {
    let dir = tempfile::tempdir().expect("journal directory");
    let journal = dir.path().join("queue.jsonl");
    let (vfs, _) = overwrite_fixture();
    let engine = open(&vfs, &journal);
    let job = overwrite(&engine, "/in/f1", "/out");
    let tag = backup_tag(&engine, job);
    drop(engine);
    let legacy: String = std::fs::read_to_string(&journal)
        .expect("journal text")
        .lines()
        .map(|line| {
            let mut record: serde_json::Value = serde_json::from_str(line).expect("json line");
            for kind in ["UndoReady", "BackupOwned"] {
                if let Some(body) = record.get_mut(kind).and_then(|b| b.as_object_mut()) {
                    body.retain(|key, _| key != "backup_bytes" && key != "bytes");
                }
            }
            format!("{record}\n")
        })
        .collect();
    std::fs::write(&journal, legacy).expect("strip recorded sizes");

    let reopened = open(&vfs, &journal).with_undo_limits(limits(20, 0));
    assert_eq!(stack(&reopened), vec![(job, true)]);
    assert_eq!(
        vfs.undo_backup_exists(&path("/out/f1"), &tag).ok(),
        Some(true)
    );
}

#[test]
fn a_crash_after_the_eviction_record_is_cleaned_up_on_reopen() {
    let dir = tempfile::tempdir().expect("journal directory");
    let journal = dir.path().join("queue.jsonl");
    let (vfs, _) = overwrite_fixture();
    let engine = open(&vfs, &journal);
    let evicted = overwrite(&engine, "/in/f1", "/out");
    let kept = mkdir(&engine, "/kept");
    let tag = backup_tag(&engine, evicted);
    drop(engine);
    {
        let mut journal = Journal::open(&journal).expect("append eviction");
        journal
            .record_undo_evicted(evicted, evicted.get())
            .expect("durable eviction without its cleanup");
    }
    assert_eq!(
        vfs.undo_backup_exists(&path("/out/f1"), &tag).ok(),
        Some(true)
    );

    let reopened = open(&vfs, &journal);
    assert_eq!(stack(&reopened), vec![(kept, true)]);
    assert_eq!(
        vfs.undo_backup_exists(&path("/out/f1"), &tag).ok(),
        Some(false)
    );
    assert!(reopened.pending_backup_cleanups().is_empty());
}

/// An overwrite of `/out/source.txt` parked on its collision question.
fn park_overwrite(engine: &Engine) -> JobId {
    let job = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![path("/source.txt")],
                destination: path("/out"),
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit parked overwrite");
    assert_eq!(engine.wait(job), Some(JobState::AwaitingDecision));
    job
}

fn finish_overwrite(engine: &Engine, job: JobId) {
    let generation = engine.job(job).expect("parked job").generation;
    engine
        .resolve_conflict_observed(job, ConflictDecision::Overwrite, false, Some(generation))
        .expect("answer the collision");
    assert_eq!(engine.wait(job), Some(JobState::Completed));
}

fn parked_fixture() -> Arc<FakeVfs> {
    Arc::new(
        FakeVfs::builder()
            .file_with_content("/source.txt", b"new".to_vec())
            .dir("/out")
            .file_with_content("/out/source.txt", b"old".to_vec())
            .build(),
    )
}

#[test]
fn an_older_parked_job_finishing_after_a_single_slot_journal_opens_sits_beneath() {
    let dir = tempfile::tempdir().expect("journal directory");
    let journal = dir.path().join("queue.jsonl");
    let vfs = parked_fixture();
    let engine = open(&vfs, &journal);
    let older = park_overwrite(&engine);
    let newer = mkdir(&engine, "/A");
    drop(engine);
    let text = std::fs::read_to_string(&journal).expect("journal text");
    assert!(
        !text.contains("{\"Version\":15}"),
        "one ready slot is still the previous format"
    );

    let engine = open(&vfs, &journal);
    finish_overwrite(&engine, older);
    assert_eq!(stack(&engine), vec![(newer, true), (older, true)]);
    drop(engine);

    let engine = open(&vfs, &journal);
    assert_eq!(stack(&engine), vec![(newer, true), (older, true)]);
    undo(&engine);
    undo(&engine);
    assert_eq!(read(&vfs, "/out/source.txt"), b"old");
    assert!(engine.undo_stack_summary().is_empty());
}

#[test]
fn an_older_job_finishing_beyond_the_cap_is_evicted_at_once_with_its_backup() {
    let dir = tempfile::tempdir().expect("journal directory");
    let journal = dir.path().join("queue.jsonl");
    let vfs = parked_fixture();
    let engine = open(&vfs, &journal).with_undo_limits(limits(2, u64::MAX));
    let older = park_overwrite(&engine);
    mkdir(&engine, "/A");
    let b = mkdir(&engine, "/B");
    let c = mkdir(&engine, "/C");
    assert_eq!(stack(&engine), vec![(c, true), (b, true)]);

    finish_overwrite(&engine, older);
    let tag = backup_tag(&engine, older);
    assert_eq!(read(&vfs, "/out/source.txt"), b"new");
    assert_eq!(stack(&engine), vec![(c, true), (b, true)]);
    assert_eq!(
        vfs.undo_backup_exists(&path("/out/source.txt"), &tag).ok(),
        Some(false)
    );
    assert!(engine.pending_backup_cleanups().is_empty());
    drop(engine);

    let engine = open(&vfs, &journal);
    assert_eq!(stack(&engine), vec![(c, true), (b, true)]);
    assert!(engine.pending_backup_cleanups().is_empty());
}

#[test]
fn a_crash_after_the_size_limit_barrier_still_discards_its_backup_on_reopen() {
    let dir = tempfile::tempdir().expect("journal directory");
    let journal = dir.path().join("queue.jsonl");
    let (vfs, old) = overwrite_fixture();
    let cap = old[0].len() as u64 - 1;
    let engine = open(&vfs, &journal).with_undo_limits(limits(20, cap));
    let job = overwrite(&engine, "/in/f1", "/out");
    let tag = backup_tag(&engine, job);
    drop(engine);
    // The process stopped right after the barrier became durable, before
    // the backup was discarded: the journal ends there, the backup is back.
    vfs.stash_undo_backup(&path("/out/f1"), &tag)
        .expect("exact backup present again");
    let text = std::fs::read_to_string(&journal).expect("journal text");
    let barrier = text.find("\"UndoUnavailable\"").expect("barrier record");
    let end = barrier + text[barrier..].find('\n').expect("barrier line end") + 1;
    std::fs::write(&journal, &text[..end]).expect("truncate after the barrier");
    assert_eq!(
        vfs.undo_backup_exists(&path("/out/f1"), &tag).ok(),
        Some(true)
    );

    let engine = open(&vfs, &journal).with_undo_limits(limits(20, cap));
    assert_eq!(stack(&engine), vec![(job, false)]);
    assert_eq!(
        vfs.undo_backup_exists(&path("/out/f1"), &tag).ok(),
        Some(false)
    );
    assert!(engine.pending_backup_cleanups().is_empty());
}

#[test]
fn link_contract_durable_node_only_undo() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("links");
    let fs = Arc::new(
        FakeVfs::builder()
            .file("/source", 3)
            .dir("/tree")
            .file("/tree/child", 5)
            .build(),
    );
    for (kind, source) in [
        (quickthorn_vfs::LinkKind::Symlink, "/source"),
        (quickthorn_vfs::LinkKind::Junction, "/tree"),
        (quickthorn_vfs::LinkKind::Hardlink, "/source"),
    ] {
        let engine = open(&fs, &journal);
        let request = JobRequest::CreateLinks {
            pairs: vec![(path(source), path("/link"))],
            kind,
            relative: false,
        };
        for policy in [ConflictPolicy::Overwrite, ConflictPolicy::OverwriteOlder] {
            assert!(engine
                .submit(JobSpec::new(request.clone(), policy))
                .is_err());
        }
        run(&engine, request, ConflictPolicy::Fail);
        assert!(fs.metadata_no_follow(&path("/link")).is_ok());
        drop(engine);
        let engine = open(&fs, &journal);
        let undo = engine.submit_undo().unwrap();
        assert_eq!(engine.wait(undo), Some(JobState::Completed));
        assert!(fs.metadata_no_follow(&path("/link")).is_err());
        assert_eq!(fs.metadata(&path("/tree/child")).unwrap().size, 5);
        assert_eq!(fs.metadata(&path("/source")).unwrap().size, 3);
    }
}

#[test]
fn link_contract_collision_cancels_the_remaining_batch() {
    let dir = tempfile::tempdir().unwrap();
    let fs = parked_fixture();
    let engine = open(&fs, &dir.path().join("links"));
    let request = JobRequest::CreateLinks {
        pairs: ["/out/first", "/out/source.txt", "/out/last"]
            .map(|to| (path("/source.txt"), path(to)))
            .to_vec(),
        kind: quickthorn_vfs::LinkKind::Hardlink,
        relative: false,
    };
    let job = engine
        .submit(JobSpec::new(request, ConflictPolicy::Ask))
        .unwrap();
    assert_eq!(engine.wait(job), Some(JobState::AwaitingDecision));
    let generation = engine.job(job).unwrap().generation;
    assert!(engine
        .resolve_conflict_observed(job, ConflictDecision::Overwrite, false, Some(generation))
        .is_err());
    engine.cancel(job).unwrap();
    assert_eq!(engine.wait_terminal(job), Some(JobState::Cancelled));
    assert_eq!(read(&fs, "/out/first"), b"new");
    assert_eq!(read(&fs, "/out/source.txt"), b"old");
    assert!(fs.metadata_no_follow(&path("/out/last")).is_err());
    assert_eq!(fs.call_count(quickthorn_testkit::OpKind::CreateLink), 1);
}

#[test]
fn link_contract_mixed_batch_does_not_copy_incompatible_items() {
    let dir = tempfile::tempdir().unwrap();
    let fs = Arc::new(
        FakeVfs::builder()
            .dir("/dest")
            .dir("/tree")
            .file("/other", 3)
            .file("/ok", 5)
            .build()
            .with_volume(&path("/other"), 2),
    );
    let engine = open(&fs, &dir.path().join("links"));
    let request = JobRequest::CreateLinks {
        pairs: ["ok", "tree", "other"]
            .map(|name| (path(&format!("/{name}")), path(&format!("/dest/{name}"))))
            .to_vec(),
        kind: quickthorn_vfs::LinkKind::Hardlink,
        relative: false,
    };
    let job = engine
        .submit(JobSpec::new(request, ConflictPolicy::Fail))
        .unwrap();
    assert_eq!(engine.wait(job), Some(JobState::CompletedWithErrors));
    assert_eq!(read(&fs, "/dest/ok").len(), 5);
    for skipped in ["/dest/tree", "/dest/other"] {
        assert!(fs.metadata_no_follow(&path(skipped)).is_err());
    }
}

#[test]
fn link_contract_no_guard_preserves_results_and_blocks_undo() {
    let dir = tempfile::tempdir().unwrap();
    let fs = Arc::new(
        FakeVfs::builder()
            .file("/source", 1)
            .build()
            .without_link_guards(),
    );
    let journal = dir.path().join("links");
    let engine = open(&fs, &journal);
    let kind = quickthorn_vfs::LinkKind::Symlink;
    let job = run(
        &engine,
        JobRequest::CreateLinks {
            pairs: vec![(path("/source"), path("/alias"))],
            kind,
            relative: false,
        },
        ConflictPolicy::Fail,
    );
    assert_eq!(
        engine.created_links(job),
        vec![(path("/alias"), kind, Some("/source".into()))]
    );
    drop(engine);
    let engine = open(&fs, &journal);
    assert_eq!(stack(&engine), vec![(job, false)]);
    assert!(engine.submit_undo().is_err());
    assert!(fs.metadata_no_follow(&path("/alias")).is_ok());
}

#[test]
fn link_contract_privilege_failure_does_not_repeat_a_successful_item() {
    use quickthorn_testkit::{FaultRule, OpKind};
    let dir = tempfile::tempdir().unwrap();
    let fs = parked_fixture();
    let engine = open(&fs, &dir.path().join("links"));
    let failure = quickthorn_vfs::VfsError::PrivilegeRequired {
        path: "/out/b".into(),
    };
    fs.schedule(FaultRule::fail(OpKind::CreateLink, failure.clone()).on_path(&path("/out/b")));
    let spec = JobSpec::new(
        JobRequest::CreateLinks {
            pairs: ["/out/a", "/out/b"]
                .map(|to| (path("/source.txt"), path(to)))
                .to_vec(),
            kind: quickthorn_vfs::LinkKind::Symlink,
            relative: true,
        },
        ConflictPolicy::Fail,
    );
    let job = engine.submit(spec).unwrap();
    assert_eq!(engine.wait(job), Some(JobState::CompletedWithErrors));
    assert_eq!(
        engine.failures(job, 0, 10).unwrap().failures[0].error,
        failure
    );
    assert!(fs.metadata_no_follow(&path("/out/b")).is_err());
    let quickthorn_api::RetryOutcome::DryRun { items, .. } =
        engine.retry_failed(job, true).unwrap()
    else {
        panic!("expected retry preview")
    };
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].target.as_str(), "/out/b");
}

#[test]
fn link_contract_reverse_recovery_skips_the_completed_link() {
    use quickthorn_testkit::{FaultRule, OpKind};
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("links");
    let fs = parked_fixture();
    let engine = open(&fs, &journal);
    run(
        &engine,
        JobRequest::CreateLinks {
            pairs: ["/out/a", "/out/b"]
                .map(|to| (path("/source.txt"), path(to)))
                .to_vec(),
            kind: quickthorn_vfs::LinkKind::Hardlink,
            relative: false,
        },
        ConflictPolicy::Fail,
    );
    let (rule, gate) = FaultRule::hang(OpKind::RemoveLink);
    fs.schedule(rule);
    let reverse = engine.submit_undo().unwrap();
    assert!(gate.wait_until_entered(std::time::Duration::from_secs(30)));
    engine.pause(reverse).unwrap();
    gate.release();
    assert_eq!(engine.wait(reverse), Some(JobState::Paused));
    assert_eq!(fs.call_count(OpKind::RemoveLink), 1);
    drop(engine);
    let reopened = open(&fs, &journal);
    assert_eq!(reopened.job(reverse).unwrap().progress.items_done, 1);
    reopened.resume_recovered_job(reverse).unwrap();
    assert_eq!(reopened.wait(reverse), Some(JobState::Completed));
    assert_eq!(fs.call_count(OpKind::RemoveLink), 2);
    assert_eq!(read(&fs, "/source.txt"), b"new");
}

#[test]
fn link_contract_last_name_survives_undo() {
    let dir = tempfile::tempdir().unwrap();
    let fs = parked_fixture();
    let engine = open(&fs, &dir.path().join("links"));
    run(
        &engine,
        JobRequest::CreateLinks {
            pairs: vec![(path("/source.txt"), path("/out/link"))],
            kind: quickthorn_vfs::LinkKind::Hardlink,
            relative: false,
        },
        ConflictPolicy::Fail,
    );
    fs.delete(&path("/source.txt"), quickthorn_vfs::DeleteMode::Single)
        .unwrap();
    let reverse = engine.submit_undo().unwrap();
    assert_ne!(engine.wait(reverse), Some(JobState::Completed));
    assert!(matches!(
        engine.failures(reverse, 0, 1).unwrap().failures[0].error,
        quickthorn_vfs::VfsError::StaleLink { .. }
    ));
    assert_eq!(read(&fs, "/out/link"), b"new");
}

#[test]
fn link_contract_occupant_arriving_after_scan_is_never_replaced() {
    use quickthorn_testkit::{FaultRule, OpKind};
    let dir = tempfile::tempdir().unwrap();
    let fs = parked_fixture();
    let engine = open(&fs, &dir.path().join("links"));
    let (rule, gate) = FaultRule::hang(OpKind::CreateLink);
    fs.schedule(rule);
    let link = path("/out/link");
    let job = engine
        .submit(JobSpec::new(
            JobRequest::CreateLinks {
                pairs: vec![(path("/source.txt"), link.clone())],
                kind: quickthorn_vfs::LinkKind::Hardlink,
                relative: false,
            },
            ConflictPolicy::Fail,
        ))
        .unwrap();
    assert!(gate.wait_until_entered(std::time::Duration::from_secs(30)));
    let mut writer = fs
        .write(&link, quickthorn_vfs::WriteOptions::default())
        .unwrap();
    writer.write_all(b"arrived").unwrap();
    writer.finish().unwrap();
    gate.release();
    assert_eq!(engine.wait(job), Some(JobState::CompletedWithErrors));
    assert!(matches!(
        engine.failures(job, 0, 1).unwrap().failures[0].error,
        quickthorn_vfs::VfsError::AlreadyExists { .. }
    ));
    assert_eq!(read(&fs, "/out/link"), b"arrived");
}

#[test]
fn link_contract_interrupted_rename_never_publishes_a_second_alias() {
    let dir = tempfile::tempdir().unwrap();
    let journal = dir.path().join("links");
    let fs = parked_fixture();
    let engine = open(&fs, &journal);
    let job = run(
        &engine,
        JobRequest::CreateLinks {
            pairs: vec![(path("/source.txt"), path("/out/source.txt"))],
            kind: quickthorn_vfs::LinkKind::Hardlink,
            relative: false,
        },
        ConflictPolicy::Rename,
    );
    let alias = engine.created_links(job)[0].0.clone();
    assert_ne!(alias, path("/out/source.txt"));
    drop(engine);
    let text = std::fs::read_to_string(&journal).unwrap();
    let start = text.rfind(r#"{"Started":"#).unwrap();
    let end = start + text[start..].find(char::from(10)).unwrap() + 1;
    std::fs::write(&journal, &text[..end]).unwrap();
    let reopened = open(&fs, &journal);
    reopened.resume_recovered_job(job).unwrap();
    assert_eq!(reopened.wait(job), Some(JobState::CompletedWithErrors));
    assert_eq!(fs.call_count(quickthorn_testkit::OpKind::CreateLink), 1);
    let failures = reopened.failures(job, 0, 1).unwrap();
    assert!(failures.failures[0]
        .error
        .to_string()
        .contains(&alias.display()));
    assert_eq!(read(&fs, "/out/source.txt"), b"old");
    assert_eq!(read(&fs, &alias.display()), b"new");
}

#[test]
fn cross_volume_move_of_file_is_undoable_and_survives_restart() {
    let dir = tempfile::tempdir().expect("journal dir");
    let journal = dir.path().join("queue.jsonl");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/vol_a")
            .file_with_content("/vol_a/report.txt", b"cross volume bytes".to_vec())
            .dir("/vol_b")
            .build(),
    );
    vfs.schedule(quickthorn_testkit::FaultRule::fail(
        quickthorn_testkit::OpKind::Rename,
        quickthorn_vfs::VfsError::CrossDevice {
            from: "/vol_a/report.txt".into(),
            to: "/vol_b/report.txt".into(),
        },
    ));

    let engine = open(&vfs, &journal);
    let moved = run(
        &engine,
        JobRequest::Move {
            sources: vec![path("/vol_a/report.txt")],
            destination: path("/vol_b"),
        },
        ConflictPolicy::Fail,
    );
    assert!(vfs.metadata(&path("/vol_a/report.txt")).is_err());
    assert_eq!(read(&vfs, "/vol_b/report.txt"), b"cross volume bytes");
    assert_eq!(ready_top(&engine), moved);
    drop(engine);

    // Reopen from journal and undo across restart.
    let reopened = open(&vfs, &journal);
    assert_eq!(ready_top(&reopened), moved);
    undo(&reopened);

    assert_eq!(read(&vfs, "/vol_a/report.txt"), b"cross volume bytes");
    assert!(vfs.metadata(&path("/vol_b/report.txt")).is_err());
}

#[test]
fn cross_mount_move_between_separate_volumes_is_undoable() {
    let dir = tempfile::tempdir().expect("journal dir");
    let source = Arc::new(
        FakeVfs::builder()
            .file_with_content("/item.txt", b"moving across mounts".to_vec())
            .build(),
    );
    let destination = Arc::new(
        FakeVfs::builder()
            .file_with_content("/item.txt", b"prior on destination".to_vec())
            .build(),
    );
    let mut mounts = MountTable::new();
    mounts.mount(path("/source"), Arc::clone(&source) as Arc<_>);
    mounts.mount(path("/destination"), Arc::clone(&destination) as Arc<_>);
    let engine = Engine::open_with_provider_identity(
        MountedProvider::new(mounts).as_provider(),
        ProviderIdentity::new(PROVIDER),
        Journal::open(dir.path().join("queue.jsonl")).expect("open journal"),
        |_| {},
    )
    .expect("open durable engine");

    let moved = run(
        &engine,
        JobRequest::Move {
            sources: vec![path("/source/item.txt")],
            destination: path("/destination"),
        },
        ConflictPolicy::Overwrite,
    );
    assert!(source.metadata(&path("/item.txt")).is_err());
    assert_eq!(read(&destination, "/item.txt"), b"moving across mounts");
    assert_eq!(ready_top(&engine), moved);

    undo(&engine);

    assert_eq!(read(&source, "/item.txt"), b"moving across mounts");
    assert_eq!(read(&destination, "/item.txt"), b"prior on destination");
}

#[test]
fn cross_volume_move_of_directory_tree_is_undoable() {
    let dir = tempfile::tempdir().expect("journal dir");
    let journal = dir.path().join("queue.jsonl");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/vol_a")
            .dir("/vol_a/tree")
            .dir("/vol_a/tree/sub")
            .file_with_content("/vol_a/tree/sub/a.txt", b"alpha".to_vec())
            .file_with_content("/vol_a/tree/root.txt", b"beta".to_vec())
            .dir("/vol_b")
            .build(),
    );
    vfs.schedule(quickthorn_testkit::FaultRule::fail(
        quickthorn_testkit::OpKind::Rename,
        quickthorn_vfs::VfsError::CrossDevice {
            from: "/vol_a/tree".into(),
            to: "/vol_b/tree".into(),
        },
    ));

    let engine = open(&vfs, &journal);
    let moved = run(
        &engine,
        JobRequest::Move {
            sources: vec![path("/vol_a/tree")],
            destination: path("/vol_b"),
        },
        ConflictPolicy::Fail,
    );
    assert!(vfs.metadata(&path("/vol_a/tree")).is_err());
    assert_eq!(read(&vfs, "/vol_b/tree/sub/a.txt"), b"alpha");
    assert_eq!(read(&vfs, "/vol_b/tree/root.txt"), b"beta");
    assert_eq!(ready_top(&engine), moved);

    undo(&engine);

    assert_eq!(read(&vfs, "/vol_a/tree/sub/a.txt"), b"alpha");
    assert_eq!(read(&vfs, "/vol_a/tree/root.txt"), b"beta");
    assert!(vfs.metadata(&path("/vol_b/tree")).is_err());
}

#[test]
fn cross_volume_move_overwrite_restores_destination_backup_on_undo() {
    let dir = tempfile::tempdir().expect("journal dir");
    let journal = dir.path().join("queue.jsonl");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/vol_a")
            .file_with_content("/vol_a/doc.txt", b"moved incoming".to_vec())
            .dir("/vol_b")
            .file_with_content("/vol_b/doc.txt", b"prior occupant".to_vec())
            .build(),
    );
    vfs.schedule(quickthorn_testkit::FaultRule::fail(
        quickthorn_testkit::OpKind::Rename,
        quickthorn_vfs::VfsError::CrossDevice {
            from: "/vol_a/doc.txt".into(),
            to: "/vol_b/doc.txt".into(),
        },
    ));

    let engine = open(&vfs, &journal);
    let moved = run(
        &engine,
        JobRequest::Move {
            sources: vec![path("/vol_a/doc.txt")],
            destination: path("/vol_b"),
        },
        ConflictPolicy::Overwrite,
    );
    assert!(vfs.metadata(&path("/vol_a/doc.txt")).is_err());
    assert_eq!(read(&vfs, "/vol_b/doc.txt"), b"moved incoming");
    assert_eq!(ready_top(&engine), moved);

    undo(&engine);

    assert_eq!(read(&vfs, "/vol_a/doc.txt"), b"moved incoming");
    assert_eq!(read(&vfs, "/vol_b/doc.txt"), b"prior occupant");
}

#[test]
fn cross_volume_move_undo_refuses_stale_edit_and_occupied_source() {
    let dir = tempfile::tempdir().expect("journal dir");
    let journal = dir.path().join("queue.jsonl");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/vol_a")
            .file_with_content("/vol_a/doc.txt", b"original".to_vec())
            .dir("/vol_b")
            .build(),
    );
    vfs.schedule(quickthorn_testkit::FaultRule::fail(
        quickthorn_testkit::OpKind::Rename,
        quickthorn_vfs::VfsError::CrossDevice {
            from: "/vol_a/doc.txt".into(),
            to: "/vol_b/doc.txt".into(),
        },
    ));

    let engine = open(&vfs, &journal);
    run(
        &engine,
        JobRequest::Move {
            sources: vec![path("/vol_a/doc.txt")],
            destination: path("/vol_b"),
        },
        ConflictPolicy::Fail,
    );

    // 1. Occupy original source -> must refuse without overwriting.
    let mut w = vfs
        .write(
            &path("/vol_a/doc.txt"),
            quickthorn_vfs::WriteOptions::default(),
        )
        .expect("write occupant");
    w.write_all(b"new occupant").expect("write bytes");
    w.finish().expect("finish occupant");
    assert!(matches!(
        undo_error(&engine),
        UndoSubmitError::Preflight { .. }
    ));
    assert_eq!(read(&vfs, "/vol_a/doc.txt"), b"new occupant");
    assert_eq!(read(&vfs, "/vol_b/doc.txt"), b"original");
    vfs.delete(&path("/vol_a/doc.txt"), quickthorn_vfs::DeleteMode::Single)
        .expect("clear occupant");

    // 2. Edit moved destination -> must refuse with stale and keep edits.
    let mut w = vfs
        .write(
            &path("/vol_b/doc.txt"),
            quickthorn_vfs::WriteOptions::default(),
        )
        .expect("edit destination");
    w.write_all(b"edited after move").expect("write edit");
    w.finish().expect("finish edit");
    assert!(matches!(
        undo_error(&engine),
        UndoSubmitError::Preflight { .. }
    ));
    assert_eq!(read(&vfs, "/vol_b/doc.txt"), b"edited after move");
    assert!(vfs.metadata(&path("/vol_a/doc.txt")).is_err());
}
