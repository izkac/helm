//! Queue-level execution of one durable global undo receipt.

#![allow(clippy::expect_used, clippy::panic)]
// Linux/Windows-only tests use some imports; they idle elsewhere.
#![cfg_attr(not(any(target_os = "linux", windows)), allow(unused_imports))]

use std::sync::{Arc, Barrier, Mutex};
use std::time::Duration;

use quickthorn_ops::{
    BackupOwnership, ConflictPolicy, EffectPath, Engine, EngineUndoStatus, JobEvent, JobRequest,
    JobSpec, JobState, Journal, OpsError, ProviderIdentity, RecoveredUndo, RelocationIdentity,
    UndoEffect, UndoOrigin, UndoReceipt, UndoSubmitError,
};
use quickthorn_platform::trash::{FakeTrash, Trash, TrashMoveOutcome};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{
    LocalProvider, MountTable, MountedProvider, UndoBackupTag, VPath, VfsError, VfsProvider,
    WriteOptions,
};

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("valid test path")
}

#[test]
#[cfg(any(target_os = "linux", windows))]
fn durable_local_copy_earns_a_proof_and_can_be_undone() {
    let root = tempfile::tempdir().expect("local root");
    std::fs::write(root.path().join("source.txt"), b"copied bytes").expect("source");
    std::fs::create_dir(root.path().join("destination")).expect("destination");
    let provider = Arc::new(LocalProvider::new(root.path().to_path_buf()));
    let identity = ProviderIdentity::new(
        provider
            .stable_undo_identity()
            .expect("Linux local provider identity"),
    );
    let queue = tempfile::tempdir().expect("queue directory");
    let engine = Engine::open_with_provider_identity(
        Arc::clone(&provider) as Arc<_>,
        identity,
        Journal::open(queue.path().join("queue.jsonl")).expect("journal"),
        |_| {},
    )
    .expect("engine");

    let original = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![path("/source.txt")],
                destination: path("/destination"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("copy submission");
    assert_eq!(engine.wait(original), Some(JobState::Completed));
    assert!(matches!(engine.undo_status(), EngineUndoStatus::Ready(_)));

    let reverse = engine.submit_undo().expect("copy undo submission");
    assert_eq!(engine.wait(reverse), Some(JobState::Completed));
    assert!(!root.path().join("destination/source.txt").exists());
    assert_eq!(
        std::fs::read(root.path().join("source.txt")).expect("source remains"),
        b"copied bytes"
    );
}

#[test]
fn spend_prepared_without_submission_reconstructs_exactly_one_reserved_reverse_job() {
    let directory = tempfile::tempdir().expect("journal directory");
    let journal_path = directory.path().join("queue.jsonl");
    let vfs = Arc::new(FakeVfs::builder().build());
    let provider_identity = ProviderIdentity::new("fake:prepared-recovery");
    let engine = Engine::open_with_provider_identity(
        Arc::clone(&vfs) as Arc<_>,
        provider_identity.clone(),
        Journal::open(&journal_path).expect("open journal"),
        |_| {},
    )
    .expect("open engine");
    let original = engine
        .submit(JobSpec::new(
            JobRequest::CreateFile {
                path: path("/prepared.txt"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit original");
    assert_eq!(engine.wait(original), Some(JobState::Completed));
    drop(engine);

    let recovered = quickthorn_ops::replay(&journal_path).expect("read ready receipt");
    let RecoveredUndo::Ready(receipt) = recovered.undo else {
        panic!("original must have armed ready");
    };
    let reverse = quickthorn_api::JobId::new(recovered.last_id + 1);
    {
        let mut journal = Journal::open(&journal_path).expect("append spend preparation");
        journal
            .record_undo_spend_prepared(&receipt, reverse)
            .expect("durable spend preparation");
    }

    let reopened = Engine::open_with_provider_identity(
        Arc::clone(&vfs) as Arc<_>,
        provider_identity,
        Journal::open(&journal_path).expect("reopen prepared journal"),
        |_| {},
    )
    .expect("recover prepared reverse");
    let summary = reopened.job(reverse).expect("reserved reverse job");
    assert_eq!(summary.verb, "undo");
    assert_eq!(summary.state, JobState::Queued);
    assert!(summary.awaiting_resume);
    assert_eq!(summary.progress.items_total, 1);
    assert_eq!(reopened.jobs().len(), 2, "recovery must create one job");
    assert_eq!(reopened.undo_status(), EngineUndoStatus::Busy);

    reopened
        .resume_recovered_job(reverse)
        .expect("resume reconstructed undo");
    assert_eq!(reopened.wait(reverse), Some(JobState::Completed));
    assert!(vfs.metadata(&path("/prepared.txt")).is_err());
    assert_eq!(reopened.undo_status(), EngineUndoStatus::Empty);
    drop(reopened);

    let second_reopen = Engine::open_with_provider_identity(
        Arc::clone(&vfs) as Arc<_>,
        ProviderIdentity::new("fake:prepared-recovery"),
        Journal::open(&journal_path).expect("reopen completed undo"),
        |_| {},
    )
    .expect("second reopen");
    assert_eq!(second_reopen.jobs().len(), 2, "must not duplicate undo");
    assert_eq!(
        second_reopen.job(reverse).expect("same reverse id").state,
        JobState::Completed
    );
}

fn assert_undo_error(error: OpsError, expected: fn(&UndoSubmitError) -> bool) {
    let OpsError::Undo(error) = error else {
        panic!("expected typed undo error, got {error:?}");
    };
    assert!(expected(&error), "unexpected undo error: {error:?}");
}

fn replace_bytes(provider: &dyn VfsProvider, target: &VPath, bytes: &[u8]) {
    let mut writer = provider
        .write(target, WriteOptions::default())
        .expect("open replacement");
    writer.write_all(bytes).expect("write replacement");
    writer.finish().expect("publish replacement");
}

#[test]
#[cfg(any(target_os = "linux", windows))]
fn changing_the_live_mount_map_disables_existing_and_new_undo() {
    let queue = tempfile::tempdir().expect("queue directory");
    let original_root = tempfile::tempdir().expect("original root");
    let replacement_root = tempfile::tempdir().expect("replacement root");
    let root = path("/");
    let mut table = MountTable::new();
    table.mount(
        root.clone(),
        Arc::new(LocalProvider::new(original_root.path().to_path_buf())),
    );
    let mounted = MountedProvider::new(table);
    let identity = mounted
        .stable_undo_identity()
        .expect("Linux local mount has a stable identity");
    let engine = Engine::open_with_provider_identity(
        mounted.as_provider(),
        ProviderIdentity::new(identity),
        Journal::open(queue.path().join("queue.jsonl")).expect("open journal"),
        |_| {},
    )
    .expect("open engine");

    let original = engine
        .submit(JobSpec::new(
            JobRequest::CreateFile {
                path: path("/created.txt"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit original create");
    assert_eq!(engine.wait(original), Some(JobState::Completed));
    assert!(matches!(engine.undo_status(), EngineUndoStatus::Ready(_)));

    mounted.unmount(&root);
    mounted.mount(
        root,
        Arc::new(LocalProvider::new(replacement_root.path().to_path_buf())),
    );

    let EngineUndoStatus::Unavailable(descriptor) = engine.undo_status() else {
        panic!("changed mount ownership must disable undo");
    };
    assert!(descriptor.reason().contains("Storage locations changed"));
    assert_undo_error(
        engine.submit_undo().expect_err("undo must refuse"),
        |error| matches!(error, UndoSubmitError::Unavailable { reason } if reason.contains("Storage locations changed")),
    );
    assert!(original_root.path().join("created.txt").is_file());
    assert!(!replacement_root.path().join("created.txt").exists());

    let newer = engine
        .submit(JobSpec::new(
            JobRequest::CreateFile {
                path: path("/new.txt"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit create after mount change");
    assert_eq!(engine.wait(newer), Some(JobState::Completed));
    assert!(replacement_root.path().join("new.txt").is_file());
    assert!(matches!(
        engine.undo_status(),
        EngineUndoStatus::Unavailable(_)
    ));
}

#[test]
fn one_ready_receipt_runs_as_one_observable_reverse_job_without_arming_redo() {
    let directory = tempfile::tempdir().expect("journal directory");
    let journal_path = directory.path().join("queue.jsonl");
    let vfs = Arc::new(FakeVfs::builder().build());
    let events = Arc::new(Mutex::new(Vec::<JobEvent>::new()));
    let sink_events = Arc::clone(&events);
    let engine = Engine::open_with_provider_identity(
        Arc::clone(&vfs) as Arc<_>,
        ProviderIdentity::new("fake:undo-queue"),
        Journal::open(&journal_path).expect("open journal"),
        move |event| sink_events.lock().expect("events lock").push(event),
    )
    .expect("open engine");
    let original = engine
        .submit(JobSpec::new(
            JobRequest::CreateFile {
                path: path("/created.txt"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit original create");
    assert_eq!(engine.wait(original), Some(JobState::Completed));
    assert!(vfs.metadata(&path("/created.txt")).is_ok());

    let reverse = engine.submit_undo().expect("submit undo");
    assert_ne!(reverse, original);
    assert_eq!(engine.wait(reverse), Some(JobState::Completed));
    assert!(vfs.metadata(&path("/created.txt")).is_err());

    let summary = engine.job(reverse).expect("reverse summary");
    assert_eq!(summary.verb, "undo");
    assert_eq!(summary.progress.items_total, 1);
    assert_eq!(summary.progress.items_done, 1);
    assert_eq!(summary.failure_count, 0);
    assert!(events
        .lock()
        .expect("events lock")
        .iter()
        .any(|event| event.job == reverse));
    assert_eq!(engine.undo_status(), EngineUndoStatus::Empty);
    assert_eq!(engine.jobs().len(), 2, "undo must submit exactly one job");
}

#[test]
fn empty_unavailable_busy_consuming_and_spent_slots_are_typed_refusals() {
    let empty_dir = tempfile::tempdir().expect("empty journal directory");
    let empty_vfs = Arc::new(FakeVfs::builder().build());
    let empty = Engine::open_with_provider_identity(
        Arc::clone(&empty_vfs) as Arc<_>,
        ProviderIdentity::new("fake:empty"),
        Journal::open(empty_dir.path().join("queue.jsonl")).expect("empty journal"),
        |_| {},
    )
    .expect("open empty engine");
    assert_undo_error(
        empty.submit_undo().expect_err("empty must refuse"),
        |error| matches!(error, UndoSubmitError::Empty),
    );

    let unavailable_dir = tempfile::tempdir().expect("unavailable directory");
    let unavailable_vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/victim.txt", b"victim".to_vec())
            .build(),
    );
    let unavailable = Engine::open_with_provider_identity(
        Arc::clone(&unavailable_vfs) as Arc<_>,
        ProviderIdentity::new("fake:unavailable"),
        Journal::open(unavailable_dir.path().join("queue.jsonl")).expect("journal"),
        |_| {},
    )
    .expect("open unavailable engine");
    let deletion = unavailable
        .submit(JobSpec::new(
            JobRequest::Delete {
                targets: vec![path("/victim.txt")],
                recursive: false,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit deletion");
    assert_eq!(unavailable.wait(deletion), Some(JobState::Completed));
    assert_undo_error(
        unavailable
            .submit_undo()
            .expect_err("unavailable must refuse"),
        |error| matches!(error, UndoSubmitError::Unavailable { .. }),
    );

    let busy_dir = tempfile::tempdir().expect("busy directory");
    let busy_vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/source.txt", b"source".to_vec())
            .dir("/out")
            .file_with_content("/out/source.txt", b"occupied".to_vec())
            .build(),
    );
    let busy = Engine::open_with_provider_identity(
        Arc::clone(&busy_vfs) as Arc<_>,
        ProviderIdentity::new("fake:busy"),
        Journal::open(busy_dir.path().join("queue.jsonl")).expect("journal"),
        |_| {},
    )
    .expect("open busy engine");
    let parked = busy
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![path("/source.txt")],
                destination: path("/out"),
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit parked");
    assert_eq!(busy.wait(parked), Some(JobState::AwaitingDecision));
    assert_undo_error(busy.submit_undo().expect_err("busy must refuse"), |error| {
        matches!(error, UndoSubmitError::Busy)
    });

    let consuming_dir = tempfile::tempdir().expect("consuming directory");
    let consuming_path = consuming_dir.path().join("queue.jsonl");
    let prepared_receipt = UndoReceipt::new(
        quickthorn_api::JobId::new(41),
        UndoOrigin::Copy,
        41,
        Vec::new(),
    );
    {
        let mut journal = Journal::open(&consuming_path).expect("prepared journal");
        journal
            .record_undo_ready(&prepared_receipt)
            .expect("record ready");
        journal
            .record_undo_spend_prepared(&prepared_receipt, quickthorn_api::JobId::new(42))
            .expect("record prepared");
    }
    let consuming_vfs = Arc::new(FakeVfs::builder().build());
    let consuming = Engine::open_with_provider_identity(
        Arc::clone(&consuming_vfs) as Arc<_>,
        ProviderIdentity::new("fake:consuming"),
        Journal::open(&consuming_path).expect("reopen prepared"),
        |_| {},
    )
    .expect("open consuming engine");
    assert_undo_error(
        consuming.submit_undo().expect_err("consuming must refuse"),
        |error| matches!(error, UndoSubmitError::Consuming | UndoSubmitError::Busy),
    );

    let spent_dir = tempfile::tempdir().expect("spent directory");
    let spent_path = spent_dir.path().join("queue.jsonl");
    {
        let mut journal = Journal::open(&spent_path).expect("spent journal");
        journal
            .record_undo_ready(&prepared_receipt)
            .expect("record ready");
        journal
            .record_undo_spent(&prepared_receipt)
            .expect("record spent");
    }
    let spent_vfs = Arc::new(FakeVfs::builder().build());
    let spent = Engine::open_with_provider_identity(
        Arc::clone(&spent_vfs) as Arc<_>,
        ProviderIdentity::new("fake:spent"),
        Journal::open(&spent_path).expect("reopen spent"),
        |_| {},
    )
    .expect("open spent engine");
    assert_undo_error(
        spent.submit_undo().expect_err("spent must refuse"),
        |error| matches!(error, UndoSubmitError::Spent),
    );
}

#[test]
fn stale_whole_plan_preflight_submits_no_reverse_job_and_keeps_ready() {
    let directory = tempfile::tempdir().expect("journal directory");
    let vfs = Arc::new(FakeVfs::builder().build());
    let engine = Engine::open_with_provider_identity(
        Arc::clone(&vfs) as Arc<_>,
        ProviderIdentity::new("fake:preflight"),
        Journal::open(directory.path().join("queue.jsonl")).expect("journal"),
        |_| {},
    )
    .expect("open engine");
    let original = engine
        .submit(JobSpec::new(
            JobRequest::CreateFile {
                path: path("/changed.txt"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit original");
    assert_eq!(engine.wait(original), Some(JobState::Completed));
    replace_bytes(&*vfs, &path("/changed.txt"), b"changed after create");

    assert_undo_error(
        engine
            .submit_undo()
            .expect_err("stale preflight must refuse"),
        |error| matches!(error, UndoSubmitError::Preflight { .. }),
    );
    assert_eq!(engine.jobs().len(), 1);
    assert!(matches!(engine.undo_status(), EngineUndoStatus::Ready(_)));
    assert_eq!(
        vfs.metadata(&path("/changed.txt"))
            .expect("changed file preserved")
            .size,
        20
    );
}

#[test]
fn concurrent_undo_callers_submit_the_ready_receipt_once() {
    let directory = tempfile::tempdir().expect("journal directory");
    let vfs = Arc::new(FakeVfs::builder().build());
    let engine = Arc::new(
        Engine::open_with_provider_identity(
            Arc::clone(&vfs) as Arc<_>,
            ProviderIdentity::new("fake:concurrent"),
            Journal::open(directory.path().join("queue.jsonl")).expect("journal"),
            |_| {},
        )
        .expect("open engine"),
    );
    let original = engine
        .submit(JobSpec::new(
            JobRequest::CreateFile {
                path: path("/once.txt"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit original");
    assert_eq!(engine.wait(original), Some(JobState::Completed));

    let barrier = Arc::new(Barrier::new(3));
    let mut callers = Vec::new();
    for _ in 0..2 {
        let engine = Arc::clone(&engine);
        let barrier = Arc::clone(&barrier);
        callers.push(std::thread::spawn(move || {
            barrier.wait();
            engine.submit_undo()
        }));
    }
    barrier.wait();
    let results: Vec<_> = callers
        .into_iter()
        .map(|caller| caller.join().expect("caller thread"))
        .collect();
    let successes: Vec<_> = results
        .iter()
        .filter_map(|result| result.as_ref().ok())
        .collect();
    assert_eq!(successes.len(), 1);
    assert_eq!(engine.jobs().len(), 2);
    assert_eq!(
        engine.wait(**successes.first().expect("one reverse")),
        Some(JobState::Completed)
    );
    assert!(vfs.metadata(&path("/once.txt")).is_err());
}

// Strong local undo (stash / mutation proofs) needs Linux or Windows NTFS; see
// `LocalProvider::strong_path_geometry`.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn one_mixed_receipt_runs_every_guarded_inverse_in_reverse_order() {
    let root = tempfile::tempdir().expect("provider root");
    let journal_dir = tempfile::tempdir().expect("journal directory");
    let journal_path = journal_dir.path().join("queue.jsonl");
    let provider = Arc::new(LocalProvider::new(root.path().to_path_buf()));
    let provider_identity = ProviderIdentity::new(
        provider
            .stable_undo_identity()
            .unwrap_or_else(|| "local:mixed-undo".to_owned()),
    );

    std::fs::write(root.path().join("created.txt"), b"created").expect("seed created");
    let created_proof = provider
        .capture_mutation_proof(&path("/created.txt"))
        .expect("created proof");

    std::fs::write(root.path().join("moved.txt"), b"moved and edited").expect("seed moved");
    let relocation_identity = RelocationIdentity::new(
        provider
            .capture_relocation_identity(&path("/moved.txt"))
            .expect("relocation identity"),
    )
    .expect("valid relocation identity");

    let replacement_tag = UndoBackupTag::new("mixed-prior").expect("backup tag");
    std::fs::write(root.path().join("replaced.txt"), b"prior bytes").expect("seed prior");
    provider
        .stash_undo_backup(&path("/replaced.txt"), &replacement_tag)
        .expect("stash prior");
    std::fs::write(root.path().join("replaced.txt"), b"published bytes").expect("seed published");
    let replacement_proof = provider
        .capture_mutation_proof(&path("/replaced.txt"))
        .expect("replacement proof");
    let lookalike_tag = UndoBackupTag::new("mixed-prior-lookalike").expect("lookalike tag");
    std::fs::write(root.path().join("lookalike.txt"), b"lookalike bytes").expect("seed lookalike");
    provider
        .stash_undo_backup(&path("/lookalike.txt"), &lookalike_tag)
        .expect("stash lookalike");

    let trash = Arc::new(FakeTrash::new());
    // The receipt must name the path the provider projects (verbatim
    // extended-length form on Windows), exactly as a real trash job records it.
    let trash_path = provider
        .to_os_path(&path("/trashed.txt"))
        .expect("trash os path");
    std::fs::write(&trash_path, b"trashed bytes").expect("seed trash");
    let trash_receipt = match trash.move_to_trash(&trash_path).expect("trash fixture") {
        TrashMoveOutcome::Restorable(receipt) => receipt,
        TrashMoveOutcome::MovedWithoutReceipt { reason } => {
            panic!("expected exact fake receipt: {reason}")
        }
    };

    let source_job = quickthorn_api::JobId::new(91);
    let effect_path = |value| EffectPath::new(provider_identity.clone(), path(value));
    let ownership =
        BackupOwnership::new(source_job, 2, effect_path("/replaced.txt"), replacement_tag);
    let receipt = UndoReceipt::new(
        source_job,
        UndoOrigin::Move,
        91,
        vec![
            UndoEffect::Created {
                target: effect_path("/created.txt"),
                proof: created_proof,
            },
            UndoEffect::Relocated {
                from: effect_path("/original.txt"),
                to: effect_path("/moved.txt"),
                identity: relocation_identity,
            },
            UndoEffect::Replaced {
                target: effect_path("/replaced.txt"),
                backup: ownership.clone(),
                proof: replacement_proof,
            },
            UndoEffect::Trashed {
                original: effect_path("/trashed.txt"),
                receipt: trash_receipt,
            },
        ],
    );
    {
        let mut journal = Journal::open(&journal_path).expect("open journal");
        journal
            .record_backup_owned(&ownership)
            .expect("record backup ownership");
        journal
            .record_backup_stashed(&ownership)
            .expect("record backup stash");
        journal
            .record_backup_published(&ownership)
            .expect("record backup publication");
        journal.record_undo_ready(&receipt).expect("record ready");
    }

    let engine = Engine::open_with_provider_identity(
        Arc::clone(&provider) as Arc<_>,
        provider_identity,
        Journal::open(&journal_path).expect("reopen journal"),
        |_| {},
    )
    .expect("open engine")
    .with_trash(Arc::clone(&trash) as Arc<_>);
    let reverse = engine.submit_undo().expect("submit mixed undo");
    assert_eq!(engine.wait(reverse), Some(JobState::Completed));
    let summary = engine.job(reverse).expect("reverse summary");
    assert_eq!(summary.progress.items_total, 4);
    assert_eq!(summary.progress.items_done, 4);
    assert_eq!(summary.failure_count, 0);
    assert!(!root.path().join("created.txt").exists());
    assert_eq!(
        std::fs::read(root.path().join("original.txt")).expect("read relocated original"),
        b"moved and edited"
    );
    assert!(!root.path().join("moved.txt").exists());
    assert_eq!(
        std::fs::read(root.path().join("replaced.txt")).expect("read restored prior"),
        b"prior bytes"
    );
    assert_eq!(
        std::fs::read(&trash_path).expect("read restored trash"),
        b"trashed bytes"
    );
    drop(engine);
    let recovered = quickthorn_ops::replay(&journal_path).expect("replay completed undo");
    assert!(recovered.pending_backups.is_empty());
    assert!(recovered.pending_backup_cleanups.is_empty());
    provider
        .restore_undo_backup(&path("/lookalike.txt"), &lookalike_tag)
        .expect("lookalike backup remains exact");
    assert_eq!(
        std::fs::read(root.path().join("lookalike.txt")).expect("read lookalike"),
        b"lookalike bytes"
    );
}

/// Looking for a backup that was just put back searched the whole drive, which
/// took four seconds for each replaced file.
#[test]
fn replacement_restore_retires_exact_ownership_without_looking_for_the_backup() {
    let directory = tempfile::tempdir().expect("journal directory");
    let journal_path = directory.path().join("queue.jsonl");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/source.txt", b"new bytes".to_vec())
            .dir("/out")
            .file_with_content("/out/source.txt", b"old bytes".to_vec())
            .file_with_content("/lookalike.txt", b"lookalike".to_vec())
            .build(),
    );
    let identity = ProviderIdentity::new("fake:retire-replacement");
    let lookalike_tag = UndoBackupTag::new("retire-lookalike").expect("lookalike tag");
    vfs.stash_undo_backup(&path("/lookalike.txt"), &lookalike_tag)
        .expect("stash lookalike");
    let engine = Engine::open_with_provider_identity(
        Arc::clone(&vfs) as Arc<_>,
        identity.clone(),
        Journal::open(&journal_path).expect("journal"),
        |_| {},
    )
    .expect("open engine");
    let original = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![path("/source.txt")],
                destination: path("/out"),
            },
            ConflictPolicy::Overwrite,
        ))
        .expect("submit overwrite");
    assert_eq!(engine.wait(original), Some(JobState::Completed));
    let facts = engine.undo_facts(original).expect("undo facts");
    let [UndoEffect::Replaced { backup, .. }] = facts.effects() else {
        panic!("expected exact replacement ownership: {facts:?}");
    };
    let ownership = backup.clone();
    vfs.schedule(
        FaultRule::fail(
            OpKind::DiscardUndoBackup,
            VfsError::Io {
                message: "searched for the backup".to_owned(),
            },
        )
        .on_path(ownership.destination().path()),
    );

    let reverse = engine.submit_undo().expect("submit undo");
    assert_eq!(engine.wait(reverse), Some(JobState::Completed));
    assert_eq!(engine.pending_backup_cleanups(), vec![]);
    assert_eq!(engine.backup_cleanup_failures(), vec![]);
    drop(engine);

    let recovered = quickthorn_ops::replay(&journal_path).expect("replay retirement");
    assert_eq!(recovered.pending_backup_cleanups, vec![]);
    assert!(recovered.pending_backups.is_empty());
    vfs.restore_undo_backup(&path("/lookalike.txt"), &lookalike_tag)
        .expect("lookalike remains exact");
}

#[test]
fn inverse_item_failure_is_bounded_and_keeps_prior_checkpoints_without_redo() {
    let directory = tempfile::tempdir().expect("journal directory");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a-replaced.txt", b"published".to_vec())
            .file_with_content("/z-created.txt", b"created".to_vec())
            .dir("/out")
            .file_with_content("/out/a-replaced.txt", b"prior".to_vec())
            .build(),
    );
    let engine = Engine::open_with_provider_identity(
        Arc::clone(&vfs) as Arc<_>,
        ProviderIdentity::new("fake:partial-reverse"),
        Journal::open(directory.path().join("queue.jsonl")).expect("journal"),
        |_| {},
    )
    .expect("open engine");
    let original = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![path("/a-replaced.txt"), path("/z-created.txt")],
                destination: path("/out"),
            },
            ConflictPolicy::Overwrite,
        ))
        .expect("submit mixed copy");
    assert_eq!(engine.wait(original), Some(JobState::Completed));
    vfs.schedule(
        FaultRule::fail(
            OpKind::RestoreBackupAfterStash,
            VfsError::Io {
                message: "injected inverse failure".to_owned(),
            },
        )
        .on_path(&path("/out/a-replaced.txt")),
    );

    let reverse = engine.submit_undo().expect("submit reverse");
    assert_eq!(engine.wait(reverse), Some(JobState::Failed));
    let summary = engine.job(reverse).expect("reverse summary");
    assert_eq!(summary.progress.items_done, 2);
    assert_eq!(summary.progress.items_total, 2);
    assert_eq!(summary.failure_count, 1);
    let failures = engine.failures(reverse, 0, 10).expect("failure window");
    assert_eq!(failures.total, 1);
    assert_eq!(failures.failures.len(), 1);
    assert_eq!(failures.failures[0].path, "/out/a-replaced.txt");
    assert!(vfs.metadata(&path("/out/z-created.txt")).is_err());
    assert_eq!(
        vfs.read(&path("/out/a-replaced.txt"))
            .expect("read rolled back published file")
            .read_to_end()
            .expect("drain published file"),
        b"published"
    );
    assert_eq!(engine.undo_status(), EngineUndoStatus::Empty);
}

#[test]
fn reverse_jobs_pause_resume_and_cancel_at_guarded_item_boundaries() {
    let pause_dir = tempfile::tempdir().expect("pause journal directory");
    let pause_vfs = Arc::new(FakeVfs::builder().build());
    let pause_engine = Engine::open_with_provider_identity(
        Arc::clone(&pause_vfs) as Arc<_>,
        ProviderIdentity::new("fake:pause-undo"),
        Journal::open(pause_dir.path().join("queue.jsonl")).expect("journal"),
        |_| {},
    )
    .expect("open pause engine");
    let original = pause_engine
        .submit(JobSpec::new(
            JobRequest::CreateFile {
                path: path("/pause.txt"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit original");
    assert_eq!(pause_engine.wait(original), Some(JobState::Completed));
    let (pause_rule, pause_gate) = FaultRule::hang(OpKind::Delete);
    pause_vfs.schedule(pause_rule.on_path(&path("/pause.txt")));
    let reverse = pause_engine.submit_undo().expect("submit paused undo");
    assert!(pause_gate.wait_until_entered(Duration::from_secs(30)));
    pause_engine.pause(reverse).expect("pause reverse");
    pause_gate.release();
    assert_eq!(pause_engine.wait(reverse), Some(JobState::Paused));
    assert_eq!(
        pause_engine
            .job(reverse)
            .expect("paused summary")
            .progress
            .items_done,
        1
    );
    pause_engine.resume(reverse).expect("resume reverse");
    assert_eq!(pause_engine.wait(reverse), Some(JobState::Completed));
    assert!(pause_vfs.metadata(&path("/pause.txt")).is_err());

    let cancel_dir = tempfile::tempdir().expect("cancel journal directory");
    let cancel_vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a.txt", b"a".to_vec())
            .file_with_content("/b.txt", b"b".to_vec())
            .dir("/out")
            .build(),
    );
    let cancel_engine = Engine::open_with_provider_identity(
        Arc::clone(&cancel_vfs) as Arc<_>,
        ProviderIdentity::new("fake:cancel-undo"),
        Journal::open(cancel_dir.path().join("queue.jsonl")).expect("journal"),
        |_| {},
    )
    .expect("open cancel engine");
    let original = cancel_engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![path("/a.txt"), path("/b.txt")],
                destination: path("/out"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit original copy");
    assert_eq!(cancel_engine.wait(original), Some(JobState::Completed));
    let (cancel_rule, cancel_gate) = FaultRule::hang(OpKind::Delete);
    cancel_vfs.schedule(cancel_rule.on_path(&path("/out/b.txt")));
    let reverse = cancel_engine.submit_undo().expect("submit cancelled undo");
    assert!(cancel_gate.wait_until_entered(Duration::from_secs(30)));
    cancel_engine.cancel(reverse).expect("cancel reverse");
    cancel_gate.release();
    assert_eq!(cancel_engine.wait(reverse), Some(JobState::Cancelled));
    let summary = cancel_engine.job(reverse).expect("cancelled summary");
    assert_eq!(summary.progress.items_done, 1);
    assert_eq!(summary.progress.items_total, 2);
    assert!(cancel_vfs.metadata(&path("/out/b.txt")).is_err());
    assert!(cancel_vfs.metadata(&path("/out/a.txt")).is_ok());
    assert_eq!(cancel_engine.undo_status(), EngineUndoStatus::Empty);
}

#[test]
fn restart_resumes_after_the_last_durable_inverse_item_without_repeating_it() {
    let directory = tempfile::tempdir().expect("journal directory");
    let journal_path = directory.path().join("queue.jsonl");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a.txt", b"a".to_vec())
            .file_with_content("/b.txt", b"b".to_vec())
            .dir("/out")
            .build(),
    );
    let identity = ProviderIdentity::new("fake:checkpoint-resume");
    let engine = Engine::open_with_provider_identity(
        Arc::clone(&vfs) as Arc<_>,
        identity.clone(),
        Journal::open(&journal_path).expect("journal"),
        |_| {},
    )
    .expect("open engine");
    let original = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![path("/a.txt"), path("/b.txt")],
                destination: path("/out"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit original");
    assert_eq!(engine.wait(original), Some(JobState::Completed));
    let (rule, gate) = FaultRule::hang(OpKind::Delete);
    vfs.schedule(rule.on_path(&path("/out/b.txt")));
    let reverse = engine.submit_undo().expect("submit reverse");
    assert!(gate.wait_until_entered(Duration::from_secs(30)));
    engine
        .pause(reverse)
        .expect("pause after first guard entered");
    gate.release();
    assert_eq!(engine.wait(reverse), Some(JobState::Paused));
    assert!(vfs.metadata(&path("/out/b.txt")).is_err());
    assert!(vfs.metadata(&path("/out/a.txt")).is_ok());
    drop(engine);

    let reopened = Engine::open_with_provider_identity(
        Arc::clone(&vfs) as Arc<_>,
        identity,
        Journal::open(&journal_path).expect("reopen journal"),
        |_| {},
    )
    .expect("reopen engine");
    let recovered = reopened.job(reverse).expect("recovered reverse");
    assert_eq!(recovered.state, JobState::Queued);
    assert!(recovered.awaiting_resume);
    assert_eq!(recovered.progress.items_done, 1);
    assert_eq!(recovered.progress.items_total, 2);
    reopened
        .resume_recovered_job(reverse)
        .expect("resume remaining inverse");
    assert_eq!(reopened.wait(reverse), Some(JobState::Completed));
    assert!(vfs.metadata(&path("/out/a.txt")).is_err());
    assert_eq!(reopened.undo_status(), EngineUndoStatus::Empty);
}

/// Undo steps run in groups. The group must not hide how far it is.
#[test]
fn an_undo_shows_each_step_while_its_group_still_runs() {
    let directory = tempfile::tempdir().expect("journal directory");
    let names = ["a", "b", "c", "d"];
    let mut vfs = FakeVfs::builder().dir("/out").parallel_items(4);
    for name in names {
        vfs = vfs.file_with_content(&format!("/{name}"), name.as_bytes().to_vec());
    }
    let vfs = Arc::new(vfs.build());
    let engine = Engine::open_with_provider_identity(
        Arc::clone(&vfs) as Arc<_>,
        ProviderIdentity::new("fake:undo-progress"),
        Journal::open(directory.path().join("queue.jsonl")).expect("journal"),
        |_| {},
    )
    .expect("open engine");
    let copy = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: names.map(|name| path(&format!("/{name}"))).to_vec(),
                destination: path("/out"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit copy");
    assert_eq!(engine.wait(copy), Some(JobState::Completed));

    let (rule, gate) = FaultRule::hang(OpKind::Delete);
    vfs.schedule(rule.on_path(&path("/out/b")));
    let undo = engine.submit_undo().expect("submit undo");
    assert!(gate.wait_until_entered(Duration::from_secs(30)));
    let done = || engine.job(undo).expect("undo").progress.items_done;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while done() < 3 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    let shown = done();
    gate.release();
    assert_eq!(engine.wait(undo), Some(JobState::Completed));
    assert_eq!(shown, 3);
    assert_eq!(done(), 4);
}

/// A power cut can take the last checkpoints with it. The undo then looks at
/// those items again instead of stopping at the first file it already removed.
#[test]
fn restart_finishes_an_undo_whose_last_checkpoints_were_lost() {
    let directory = tempfile::tempdir().expect("journal directory");
    let journal_path = directory.path().join("queue.jsonl");
    let names = ["a", "b", "c", "d"];
    let mut vfs = FakeVfs::builder().dir("/out");
    for name in names {
        vfs = vfs.file_with_content(&format!("/{name}"), name.as_bytes().to_vec());
    }
    let vfs = Arc::new(vfs.build());
    let open = || {
        Engine::open_with_provider_identity(
            Arc::clone(&vfs) as Arc<_>,
            ProviderIdentity::new("fake:lost-checkpoints"),
            Journal::open(&journal_path).expect("journal"),
            |_| {},
        )
        .expect("open engine")
    };
    let engine = open();
    let original = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: names.map(|name| path(&format!("/{name}"))).to_vec(),
                destination: path("/out"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit original");
    assert_eq!(engine.wait(original), Some(JobState::Completed));
    // The undo removes d, c and b, and is stopped there.
    let (rule, gate) = FaultRule::hang(OpKind::Delete);
    vfs.schedule(rule.on_path(&path("/out/b")));
    let reverse = engine.submit_undo().expect("submit reverse");
    assert!(gate.wait_until_entered(Duration::from_secs(30)));
    engine.pause(reverse).expect("pause");
    gate.release();
    assert_eq!(engine.wait(reverse), Some(JobState::Paused));
    drop(engine);

    let journal = std::fs::read_to_string(&journal_path).expect("read journal");
    let mut lines: Vec<&str> = journal.lines().collect();
    for _ in 0..2 {
        let last = lines.pop().expect("a checkpoint");
        assert!(last.contains("Finished"), "{last}");
    }
    std::fs::write(&journal_path, lines.join("\n") + "\n").expect("lose two checkpoints");

    let reopened = open();
    let recovered = reopened.job(reverse).expect("recovered reverse");
    assert_eq!(recovered.progress.items_done, 1);
    reopened.resume_recovered_job(reverse).expect("resume");
    assert_eq!(reopened.wait(reverse), Some(JobState::Completed));
    for name in names {
        assert!(vfs.metadata(&path(&format!("/out/{name}"))).is_err());
    }
}

#[test]
fn a_future_reverse_item_record_version_fails_closed() {
    let directory = tempfile::tempdir().expect("journal directory");
    let journal_path = directory.path().join("queue.jsonl");
    let vfs = Arc::new(FakeVfs::builder().build());
    let engine = Engine::open_with_provider_identity(
        Arc::clone(&vfs) as Arc<_>,
        ProviderIdentity::new("fake:future-reverse-version"),
        Journal::open(&journal_path).expect("journal"),
        |_| {},
    )
    .expect("open engine");
    let original = engine
        .submit(JobSpec::new(
            JobRequest::CreateFile {
                path: path("/created.txt"),
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit original");
    assert_eq!(engine.wait(original), Some(JobState::Completed));
    let reverse = engine.submit_undo().expect("submit reverse");
    assert_eq!(engine.wait(reverse), Some(JobState::Completed));
    drop(engine);

    let text = std::fs::read_to_string(&journal_path).expect("read journal");
    let future = text.replacen(
        "\"ReverseItem\":{\"version\":1",
        "\"ReverseItem\":{\"version\":99",
        1,
    );
    assert_ne!(
        future, text,
        "fixture must contain one versioned reverse item"
    );
    std::fs::write(&journal_path, future).expect("write future record version");

    let error =
        quickthorn_ops::replay(&journal_path).expect_err("future reverse version must refuse");
    assert!(
        error.to_string().contains("reverse-item record version 99"),
        "unexpected error: {error}"
    );
}
