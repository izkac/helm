//! The workspace-global redo stack: what an undo arms, how redo replays it,
//! and when it is cleared.

#![allow(clippy::expect_used, clippy::panic)]
// Linux/Windows-only tests use some imports; they idle elsewhere.
#![cfg_attr(not(any(target_os = "linux", windows)), allow(unused_imports))]

use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use quickthorn_api::JobId;
use quickthorn_ops::{
    ConflictPolicy, EffectPath, Engine, EngineUndoEntry, EngineUndoStatus, JobRequest, JobSpec,
    JobState, Journal, OpsError, ProviderIdentity, RecoveredUndo, RedoSubmitError, RetentionPolicy,
    ReversePreflightError, ReverseRefusal, UndoEffect, UndoLimits, UndoOrigin, UndoReceipt,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{
    LocalProvider, MutationProof, RenameOptions, VPath, VfsError, VfsProvider, WriteOptions,
};

const PROVIDER: &str = "fake:redo-stack";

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

fn run(engine: &Engine, request: JobRequest) -> JobId {
    let job = engine
        .submit(JobSpec::new(request, ConflictPolicy::Fail))
        .expect("submit job");
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    job
}

fn rename(engine: &Engine, from: &str, to: &str) -> JobId {
    run(
        engine,
        JobRequest::Rename {
            from: path(from),
            to: path(to),
        },
    )
}

fn mkdir(engine: &Engine, target: &str) -> JobId {
    run(engine, JobRequest::Mkdir { path: path(target) })
}

fn undo(engine: &Engine) -> JobId {
    let reverse = engine.submit_undo().expect("submit undo");
    assert_eq!(engine.wait(reverse), Some(JobState::Completed));
    reverse
}

fn redo(engine: &Engine) -> JobId {
    let forward = engine.submit_redo().expect("submit redo");
    assert_eq!(engine.wait(forward), Some(JobState::Completed));
    forward
}

fn redo_error(engine: &Engine) -> RedoSubmitError {
    match engine.submit_redo().expect_err("redo must refuse") {
        OpsError::Redo(error) => error,
        other => panic!("expected a typed redo refusal, got {other:?}"),
    }
}

/// `(source job, origin, ready?)` newest first.
fn entries(summary: Vec<EngineUndoEntry>) -> Vec<(JobId, UndoOrigin, bool)> {
    summary
        .into_iter()
        .map(|entry| match entry {
            EngineUndoEntry::Ready(descriptor) => {
                (descriptor.source_job_id(), descriptor.origin(), true)
            }
            EngineUndoEntry::Unavailable(descriptor) => {
                (descriptor.source_job_id(), descriptor.origin(), false)
            }
        })
        .collect()
}

fn redo_stack(engine: &Engine) -> Vec<(JobId, UndoOrigin, bool)> {
    entries(engine.redo_stack_summary())
}

fn undo_stack(engine: &Engine) -> Vec<(JobId, UndoOrigin, bool)> {
    entries(engine.undo_stack_summary())
}

fn ready_redo(engine: &Engine) -> (JobId, UndoOrigin) {
    match engine.redo_status() {
        EngineUndoStatus::Ready(descriptor) => (descriptor.source_job_id(), descriptor.origin()),
        other => panic!("expected a ready redo entry, got {other:?}"),
    }
}

fn ready_undo(engine: &Engine) -> JobId {
    match engine.undo_status() {
        EngineUndoStatus::Ready(descriptor) => descriptor.source_job_id(),
        other => panic!("expected a ready undo entry, got {other:?}"),
    }
}

fn read(vfs: &dyn VfsProvider, target: &str) -> Vec<u8> {
    vfs.read(&path(target))
        .expect("open file")
        .read_to_end()
        .expect("file bytes")
}

fn write(vfs: &dyn VfsProvider, target: &str, bytes: &[u8]) {
    let mut writer = vfs
        .write(&path(target), WriteOptions::default())
        .expect("open writer");
    writer.write_all(bytes).expect("write bytes");
    writer.finish().expect("publish bytes");
}

fn exists(vfs: &dyn VfsProvider, target: &str) -> bool {
    vfs.metadata_no_follow(&path(target)).is_ok()
}

fn file_fixture(files: &[(&str, &[u8])]) -> Arc<FakeVfs> {
    let mut builder = FakeVfs::builder();
    for (name, bytes) in files {
        builder = builder.file_with_content(name, bytes.to_vec());
    }
    Arc::new(builder.build())
}

fn refusal(error: RedoSubmitError) -> (Option<VPath>, ReverseRefusal) {
    match error {
        RedoSubmitError::Preflight {
            target,
            source: ReversePreflightError::Refused { reason, .. },
        } => (target, reason),
        other => panic!("expected a preflight refusal, got {other:?}"),
    }
}

#[test]
fn a_rename_undone_then_redone_can_be_undone_again() {
    let dir = tempfile::tempdir().expect("journal directory");
    let vfs = file_fixture(&[("/a.txt", b"renamed")]);
    let engine = open(&vfs, &dir.path().join("queue.jsonl"));
    let renamed = rename(&engine, "/a.txt", "/b.txt");
    assert_eq!(engine.redo_status(), EngineUndoStatus::Empty);

    undo(&engine);
    assert!(exists(&*vfs, "/a.txt") && !exists(&*vfs, "/b.txt"));
    assert_eq!(ready_redo(&engine), (renamed, UndoOrigin::Rename));
    assert!(engine.undo_stack_summary().is_empty());

    let jobs_before = engine.jobs().len();
    let forward = redo(&engine);
    assert_eq!(engine.job(forward).expect("redo job").verb, "redo");
    assert_eq!(engine.jobs().len(), jobs_before + 1, "one redo job");
    assert_eq!(read(&*vfs, "/b.txt"), b"renamed");
    assert!(!exists(&*vfs, "/a.txt"));
    assert!(engine.redo_stack_summary().is_empty());
    assert_eq!(
        undo_stack(&engine),
        vec![(renamed, UndoOrigin::Rename, true)]
    );

    undo(&engine);
    assert_eq!(read(&*vfs, "/a.txt"), b"renamed");
    assert!(!exists(&*vfs, "/b.txt"));
    redo(&engine);
    assert_eq!(read(&*vfs, "/b.txt"), b"renamed");
    assert_eq!(ready_undo(&engine), renamed);
}

#[test]
#[cfg(any(target_os = "linux", windows))]
fn a_local_rename_cycles_through_undo_redo_and_undo_on_disk() {
    let root = tempfile::tempdir().expect("local root");
    std::fs::write(root.path().join("a.txt"), b"on disk").expect("source file");
    let provider = Arc::new(LocalProvider::new(root.path().to_path_buf()));
    let identity = ProviderIdentity::new(
        provider
            .stable_undo_identity()
            .expect("local provider identity"),
    );
    let queue = tempfile::tempdir().expect("queue directory");
    let engine = Engine::open_with_provider_identity(
        Arc::clone(&provider) as Arc<_>,
        identity,
        Journal::open(queue.path().join("queue.jsonl")).expect("journal"),
        |_| {},
    )
    .expect("engine");
    let (a, b) = (root.path().join("a.txt"), root.path().join("b.txt"));

    rename(&engine, "/a.txt", "/b.txt");
    undo(&engine);
    assert!(a.exists() && !b.exists());

    redo(&engine);
    assert!(!a.exists());
    assert_eq!(std::fs::read(&b).expect("redone file"), b"on disk");

    undo(&engine);
    assert!(!b.exists());
    assert_eq!(std::fs::read(&a).expect("undone file"), b"on disk");
}

#[test]
fn a_move_undone_then_redone_moves_the_entry_back() {
    let dir = tempfile::tempdir().expect("journal directory");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .file_with_content("/src/f.txt", b"moved".to_vec())
            .dir("/dst")
            .build(),
    );
    let engine = open(&vfs, &dir.path().join("queue.jsonl"));
    let moved = run(
        &engine,
        JobRequest::Move {
            sources: vec![path("/src/f.txt")],
            destination: path("/dst"),
        },
    );
    undo(&engine);
    assert!(exists(&*vfs, "/src/f.txt") && !exists(&*vfs, "/dst/f.txt"));
    assert_eq!(ready_redo(&engine), (moved, UndoOrigin::Move));

    redo(&engine);
    assert_eq!(read(&*vfs, "/dst/f.txt"), b"moved");
    assert!(!exists(&*vfs, "/src/f.txt"));
    assert_eq!(undo_stack(&engine), vec![(moved, UndoOrigin::Move, true)]);
}

#[test]
fn an_undone_mkdir_is_recreated_parents_first_and_can_be_undone_again() {
    let dir = tempfile::tempdir().expect("journal directory");
    let vfs = Arc::new(FakeVfs::builder().build());
    let engine = open(&vfs, &dir.path().join("queue.jsonl"));
    let made = run(
        &engine,
        JobRequest::MkdirAll {
            path: path("/p/q"),
            levels: 2,
        },
    );
    let created = engine
        .undo_facts(made)
        .expect("mkdir facts")
        .effects()
        .len();
    undo(&engine);
    assert!(!exists(&*vfs, "/p"));
    assert_eq!(ready_redo(&engine), (made, UndoOrigin::Mkdir));

    let forward = redo(&engine);
    assert!(vfs
        .metadata(&path("/p/q"))
        .expect("child recreated")
        .is_dir());
    let facts = engine.undo_facts(forward).expect("redo facts");
    assert_eq!(
        facts.effects().len(),
        created,
        "a fresh proof per directory"
    );
    assert!(facts
        .effects()
        .iter()
        .all(|effect| matches!(effect, UndoEffect::Created { .. })));
    assert_eq!(undo_stack(&engine), vec![(made, UndoOrigin::Mkdir, true)]);

    undo(&engine);
    assert!(!exists(&*vfs, "/p"), "the redone mkdir was undone again");
}

#[test]
fn two_undos_then_two_redos_restore_both_steps_in_order() {
    let dir = tempfile::tempdir().expect("journal directory");
    let vfs = file_fixture(&[("/a.txt", b"first")]);
    let engine = open(&vfs, &dir.path().join("queue.jsonl"));
    let renamed = rename(&engine, "/a.txt", "/b.txt");
    let made = mkdir(&engine, "/D");

    undo(&engine);
    undo(&engine);
    assert_eq!(
        redo_stack(&engine),
        vec![
            (renamed, UndoOrigin::Rename, true),
            (made, UndoOrigin::Mkdir, true)
        ],
        "the most recently undone step is on top"
    );

    redo(&engine);
    assert!(exists(&*vfs, "/b.txt") && !exists(&*vfs, "/D"));
    assert_eq!(ready_redo(&engine), (made, UndoOrigin::Mkdir));
    redo(&engine);
    assert!(exists(&*vfs, "/D"));
    assert!(engine.redo_stack_summary().is_empty());
    assert!(matches!(redo_error(&engine), RedoSubmitError::Empty));
    assert_eq!(
        undo_stack(&engine),
        vec![
            (made, UndoOrigin::Mkdir, true),
            (renamed, UndoOrigin::Rename, true)
        ]
    );
}

#[test]
fn a_new_mutation_clears_redo_durably_but_an_undo_does_not() {
    let dir = tempfile::tempdir().expect("journal directory");
    let journal = dir.path().join("queue.jsonl");
    let vfs = file_fixture(&[("/a.txt", b"renamed")]);
    let engine = open(&vfs, &journal);
    rename(&engine, "/a.txt", "/b.txt");
    mkdir(&engine, "/m");

    undo(&engine);
    assert_eq!(engine.redo_stack_summary().len(), 1);
    undo(&engine);
    assert_eq!(
        engine.redo_stack_summary().len(),
        2,
        "an undo submission keeps the redo stack"
    );

    mkdir(&engine, "/other");
    assert!(engine.redo_stack_summary().is_empty());
    assert_eq!(engine.redo_status(), EngineUndoStatus::Empty);
    let jobs_before = engine.jobs().len();
    assert!(matches!(redo_error(&engine), RedoSubmitError::Empty));
    assert_eq!(engine.jobs().len(), jobs_before, "nothing submitted");
    assert!(exists(&*vfs, "/a.txt") && !exists(&*vfs, "/m"));
    drop(engine);

    let reopened = open(&vfs, &journal);
    assert!(reopened.redo_stack_summary().is_empty(), "cleared durably");
}

#[test]
fn an_undone_copy_arms_an_honest_redo_unavailable_entry() {
    let dir = tempfile::tempdir().expect("journal directory");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/f.txt", b"copied".to_vec())
            .dir("/out")
            .build(),
    );
    let engine = open(&vfs, &dir.path().join("queue.jsonl"));
    let copied = run(
        &engine,
        JobRequest::Copy {
            sources: vec![path("/f.txt")],
            destination: path("/out"),
        },
    );
    undo(&engine);
    assert!(!exists(&*vfs, "/out/f.txt"));

    let EngineUndoStatus::Unavailable(descriptor) = engine.redo_status() else {
        panic!("an undone copy cannot be redone");
    };
    assert_eq!(descriptor.source_job_id(), copied);
    assert_eq!(descriptor.origin(), UndoOrigin::Copy);
    assert!(
        descriptor.reason().contains("copied"),
        "{}",
        descriptor.reason()
    );
    assert_eq!(redo_stack(&engine), vec![(copied, UndoOrigin::Copy, false)]);

    let jobs_before = engine.jobs().len();
    let RedoSubmitError::Unavailable { reason } = redo_error(&engine) else {
        panic!("redo must report the honest reason");
    };
    assert_eq!(reason, descriptor.reason());
    assert_eq!(engine.jobs().len(), jobs_before, "nothing submitted");
    assert!(!exists(&*vfs, "/out/f.txt"));
}

#[test]
fn redo_refuses_an_entry_replaced_since_the_undo_and_touches_nothing() {
    let dir = tempfile::tempdir().expect("journal directory");
    let vfs = file_fixture(&[("/a.txt", b"original")]);
    let engine = open(&vfs, &dir.path().join("queue.jsonl"));
    rename(&engine, "/a.txt", "/b.txt");
    undo(&engine);
    vfs.rename(&path("/a.txt"), &path("/c.txt"), RenameOptions::default())
        .expect("move the undone entry aside");
    write(&*vfs, "/a.txt", b"impostor");

    let jobs_before = engine.jobs().len();
    let (target, reason) = refusal(redo_error(&engine));
    assert_eq!(reason, ReverseRefusal::Stale);
    assert_eq!(target, Some(path("/a.txt")));
    assert_eq!(engine.jobs().len(), jobs_before, "nothing submitted");
    assert_eq!(read(&*vfs, "/a.txt"), b"impostor");
    assert_eq!(read(&*vfs, "/c.txt"), b"original");
    assert!(!exists(&*vfs, "/b.txt"));
    assert!(matches!(engine.redo_status(), EngineUndoStatus::Ready(_)));
}

#[test]
fn redo_refuses_an_occupied_destination_and_touches_neither_entry() {
    let dir = tempfile::tempdir().expect("journal directory");
    let vfs = file_fixture(&[("/a.txt", b"original")]);
    let engine = open(&vfs, &dir.path().join("queue.jsonl"));
    rename(&engine, "/a.txt", "/b.txt");
    undo(&engine);
    write(&*vfs, "/b.txt", b"newcomer");

    let (target, reason) = refusal(redo_error(&engine));
    assert_eq!(reason, ReverseRefusal::DestinationOccupied);
    assert_eq!(target, Some(path("/b.txt")));
    assert_eq!(read(&*vfs, "/a.txt"), b"original");
    assert_eq!(read(&*vfs, "/b.txt"), b"newcomer");
}

#[test]
fn redo_of_a_mkdir_refuses_an_occupied_path() {
    let dir = tempfile::tempdir().expect("journal directory");
    let vfs = Arc::new(FakeVfs::builder().build());
    let engine = open(&vfs, &dir.path().join("queue.jsonl"));
    mkdir(&engine, "/A");
    undo(&engine);
    write(&*vfs, "/A", b"a file now");

    let (target, reason) = refusal(redo_error(&engine));
    assert_eq!(reason, ReverseRefusal::DestinationOccupied);
    assert_eq!(target, Some(path("/A")));
    assert_eq!(read(&*vfs, "/A"), b"a file now");
}

#[test]
fn redo_is_refused_while_an_undo_is_still_running() {
    let dir = tempfile::tempdir().expect("journal directory");
    let vfs = Arc::new(FakeVfs::builder().build());
    let engine = open(&vfs, &dir.path().join("queue.jsonl"));
    let made = mkdir(&engine, "/A");
    let (rule, gate) = FaultRule::hang(OpKind::Delete);
    vfs.schedule(rule.on_path(&path("/A")));

    let reverse = engine.submit_undo().expect("submit held undo");
    assert!(gate.wait_until_entered(Duration::from_secs(30)));
    assert!(matches!(redo_error(&engine), RedoSubmitError::Busy));
    assert_eq!(engine.redo_status(), EngineUndoStatus::Busy);
    gate.release();
    assert_eq!(engine.wait(reverse), Some(JobState::Completed));
    assert_eq!(ready_redo(&engine), (made, UndoOrigin::Mkdir));
}

#[test]
fn an_undo_that_fails_arms_nothing_for_redo() {
    let dir = tempfile::tempdir().expect("journal directory");
    let vfs = Arc::new(FakeVfs::builder().build());
    let engine = open(&vfs, &dir.path().join("queue.jsonl"));
    mkdir(&engine, "/A");
    vfs.schedule(
        FaultRule::fail(
            OpKind::Delete,
            VfsError::Io {
                message: "injected inverse failure".to_owned(),
            },
        )
        .on_path(&path("/A")),
    );

    let reverse = engine.submit_undo().expect("submit failing undo");
    assert_eq!(engine.wait(reverse), Some(JobState::Failed));
    assert!(exists(&*vfs, "/A"));
    assert!(engine.redo_stack_summary().is_empty());
    assert!(matches!(redo_error(&engine), RedoSubmitError::Empty));
}

#[test]
fn lowering_the_step_limit_evicts_the_oldest_redo_entry() {
    let dir = tempfile::tempdir().expect("journal directory");
    let journal = dir.path().join("queue.jsonl");
    let vfs = Arc::new(FakeVfs::builder().build());
    let engine = open(&vfs, &journal);
    mkdir(&engine, "/one");
    let newest_undone = mkdir(&engine, "/two");
    let oldest_undone = mkdir(&engine, "/three");
    undo(&engine);
    undo(&engine);
    assert_eq!(
        redo_stack(&engine),
        vec![
            (newest_undone, UndoOrigin::Mkdir, true),
            (oldest_undone, UndoOrigin::Mkdir, true)
        ]
    );

    engine
        .set_undo_limits(UndoLimits::new(
            NonZeroUsize::new(1).expect("nonzero"),
            UndoLimits::DEFAULT.max_backup_bytes(),
        ))
        .expect("lower limits");
    let kept = vec![(newest_undone, UndoOrigin::Mkdir, true)];
    assert_eq!(redo_stack(&engine), kept);
    drop(engine);
    assert_eq!(redo_stack(&open(&vfs, &journal)), kept, "evicted durably");
}

#[test]
fn the_redo_stack_survives_a_restart_and_compaction() {
    let dir = tempfile::tempdir().expect("journal directory");
    let journal = dir.path().join("queue.jsonl");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a.txt", b"renamed".to_vec())
            .file_with_content("/f.txt", b"copied".to_vec())
            .dir("/c")
            .build(),
    );
    let engine = open(&vfs, &journal);
    let renamed = rename(&engine, "/a.txt", "/b.txt");
    for n in 0..8 {
        mkdir(&engine, &format!("/d{n}"));
    }
    let copied = run(
        &engine,
        JobRequest::Copy {
            sources: vec![path("/f.txt")],
            destination: path("/c"),
        },
    );
    for _ in 0..10 {
        undo(&engine);
    }
    let before = redo_stack(&engine);
    assert_eq!(before.len(), 10);
    assert_eq!(before[0], (renamed, UndoOrigin::Rename, true));
    assert_eq!(before[9], (copied, UndoOrigin::Copy, false));
    drop(engine);

    let reopened = open(&vfs, &journal);
    assert_eq!(redo_stack(&reopened), before);
    drop(reopened);

    let uncompacted = std::fs::read_to_string(&journal).expect("journal text");
    let policy = RetentionPolicy::new(10, None).expect("valid policy");
    drop(Journal::open_with(&journal, policy).expect("open and compact"));
    let compacted = std::fs::read_to_string(&journal).expect("compacted text");
    assert!(compacted.len() < uncompacted.len(), "compaction ran");

    let compacted_engine = open(&vfs, &journal);
    assert_eq!(redo_stack(&compacted_engine), before);
    redo(&compacted_engine);
    assert_eq!(read(&*vfs, "/b.txt"), b"renamed");
}

#[test]
fn a_crash_after_redo_spend_prepared_recovers_exactly_one_redo_job() {
    let dir = tempfile::tempdir().expect("journal directory");
    let journal = dir.path().join("queue.jsonl");
    let vfs = file_fixture(&[("/a.txt", b"renamed")]);
    let engine = open(&vfs, &journal);
    let renamed = rename(&engine, "/a.txt", "/b.txt");
    undo(&engine);
    let jobs_before = engine.jobs().len();
    drop(engine);

    let recovered = quickthorn_ops::replay(&journal).expect("replay journal");
    let RecoveredUndo::Ready(receipt) = recovered.redo() else {
        panic!("the undo must have armed a ready redo entry");
    };
    assert_eq!(receipt.source_job_id(), renamed);
    let forward = JobId::new(recovered.last_id + 1);
    {
        let mut journal = Journal::open(&journal).expect("append spend preparation");
        journal
            .record_redo_spend_prepared(&receipt, forward)
            .expect("durable redo spend preparation");
    }

    let reopened = open(&vfs, &journal);
    let summary = reopened.job(forward).expect("reserved redo job");
    assert_eq!(summary.verb, "redo");
    assert_eq!(summary.state, JobState::Queued);
    assert!(summary.awaiting_resume);
    assert_eq!(reopened.jobs().len(), jobs_before + 1, "exactly one job");
    assert!(reopened.redo_stack_summary().is_empty(), "spent once");
    reopened
        .resume_recovered_job(forward)
        .expect("resume reconstructed redo");
    assert_eq!(reopened.wait(forward), Some(JobState::Completed));
    assert_eq!(read(&*vfs, "/b.txt"), b"renamed");
    assert_eq!(ready_undo(&reopened), renamed);
    drop(reopened);

    let again = open(&vfs, &journal);
    assert_eq!(again.jobs().len(), jobs_before + 1, "never duplicated");
    assert!(again.redo_stack_summary().is_empty());
}

fn legacy_mkdir_lines(job: u64, target: &str) -> String {
    let receipt = UndoReceipt::new(
        JobId::new(job),
        UndoOrigin::Mkdir,
        job,
        vec![UndoEffect::Created {
            target: EffectPath::new(ProviderIdentity::new(PROVIDER), path(target)),
            proof: MutationProof::new(1, [job as u8; MutationProof::TOKEN_LEN]),
        }],
    );
    let receipt_line = serde_json::json!({
        "UndoReceipt": { "version": 1, "receipt": receipt }
    });
    let ready_line = serde_json::json!({
        "UndoReady": { "version": 1, "source_job": job, "submission_sequence": job }
    });
    format!("{receipt_line}\n{ready_line}\n")
}

#[test]
fn an_older_format_journal_opens_with_an_empty_redo_stack() {
    let dir = tempfile::tempdir().expect("journal directory");
    let journal = dir.path().join("queue.jsonl");
    let text = format!("{{\"Version\":14}}\n{}", legacy_mkdir_lines(4, "/legacy"));
    std::fs::write(&journal, text).expect("write format-14 journal");
    let vfs = Arc::new(FakeVfs::builder().build());

    let reopened = open(&vfs, &journal);
    assert_eq!(ready_undo(&reopened), JobId::new(4));
    assert!(reopened.redo_stack_summary().is_empty());
    assert_eq!(reopened.redo_status(), EngineUndoStatus::Empty);
    assert!(matches!(redo_error(&reopened), RedoSubmitError::Empty));
}

#[test]
fn a_redo_record_before_the_stack_format_is_refused() {
    let dir = tempfile::tempdir().expect("journal directory");
    let journal = dir.path().join("queue.jsonl");
    let vfs = file_fixture(&[("/a.txt", b"renamed")]);
    let engine = open(&vfs, &journal);
    rename(&engine, "/a.txt", "/b.txt");
    undo(&engine);
    drop(engine);
    let text = std::fs::read_to_string(&journal).expect("journal text");
    assert!(text.contains("\"Redo\""), "the undo armed a redo record");
    let downgraded = text.replace("{\"Version\":15}", "{\"Version\":14}");
    std::fs::write(&journal, downgraded).expect("rewrite header");

    let error = Journal::open(&journal).expect_err("a redo record needs format 15");
    let OpsError::Journal { message } = error else {
        panic!("expected a journal refusal, got {error:?}");
    };
    assert!(message.contains("redo"), "{message}");
}

#[test]
fn redo_status_names_redo_when_the_storage_identity_is_missing() {
    let dir = tempfile::tempdir().expect("journal directory");
    let journal = dir.path().join("queue.jsonl");
    let vfs = file_fixture(&[("/a.txt", b"renamed")]);
    let engine = open(&vfs, &journal);
    let renamed = rename(&engine, "/a.txt", "/b.txt");
    undo(&engine);
    drop(engine);

    let without_identity = Engine::open(
        Arc::clone(&vfs) as Arc<_>,
        Journal::open(&journal).expect("reopen journal"),
        |_| {},
    )
    .expect("reopen engine without a provider identity");

    match without_identity.redo_status() {
        EngineUndoStatus::Unavailable(descriptor) => {
            assert_eq!(descriptor.source_job_id(), renamed);
            assert_eq!(
                descriptor.reason(),
                "Redo requires a stable storage identity"
            );
        }
        other => panic!("expected an unavailable redo entry, got {other:?}"),
    }
}
