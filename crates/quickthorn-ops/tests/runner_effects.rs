#![allow(clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use quickthorn_ops::{
    execute, run_plan, BackupOwnership, ConflictPolicy, Control, EffectPath, Engine, Executed,
    ItemContext, ItemMutation, JobRequest, JobSpec, JobState, Journal, OverwriteBackupContext,
    PlanItem, ProviderIdentity, UndoEffect,
};
use quickthorn_platform::trash::FakeTrash;
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{
    LocalProvider, MountTable, MountedProvider, UndoBackupTag, VPath, VfsError, VfsProvider,
};

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("valid test path")
}

fn context<'a>(provider: &'a dyn VfsProvider, trash: &'a FakeTrash) -> ItemContext<'a> {
    ItemContext {
        provider,
        policy: ConflictPolicy::Fail,
        control: Control::default(),
        progress: None,
        staging_tag: None,
        on_copy_path: None,
        force_generic_copy: true,
        require_copy_proof: false,
        fast_write: false,
        source_stays: false,
        trash,
        overwrite_backup: None,
    }
}

#[test]
fn completed_copy_emits_created_but_skip_and_refusal_emit_no_mutation() {
    let trash = FakeTrash::new();

    let completed = FakeVfs::builder()
        .file_with_content("/source.txt", b"new".to_vec())
        .dir("/out")
        .build();
    let completed_item = PlanItem::copy_file(path("/source.txt"), path("/out/source.txt"), 3);
    let completed_outcome = execute(&completed_item, &context(&completed, &trash));
    match completed_outcome {
        Executed::Done { mutations, .. } => {
            assert_eq!(mutations.len(), 1);
            let ItemMutation::Created { target, proof } = &mutations[0] else {
                panic!("completed copy must emit Created, got {:?}", mutations[0]);
            };
            assert_eq!(target, &path("/out/source.txt"));
            assert!(completed
                .mutation_proof_matches(target, proof)
                .expect("compare emitted proof"));
        }
        other => panic!("completed copy must be done, got {other:?}"),
    }

    let occupied = FakeVfs::builder()
        .file_with_content("/source.txt", b"new".to_vec())
        .dir("/out")
        .file_with_content("/out/source.txt", b"old".to_vec())
        .build();
    let mut skip_ctx = context(&occupied, &trash);
    skip_ctx.policy = ConflictPolicy::Skip;
    assert!(matches!(
        execute(&completed_item, &skip_ctx),
        Executed::Skipped
    ));
    assert!(matches!(
        execute(&completed_item, &context(&occupied, &trash)),
        Executed::Failed(_)
    ));
}

#[test]
fn cancellation_before_the_first_item_leaves_every_mutation_unreported() {
    let vfs = FakeVfs::builder().build();
    let trash = FakeTrash::new();
    let control = Control::default();
    control.cancel();
    let mut ctx = context(&vfs, &trash);
    ctx.control = control;

    let report = run_plan(&[PlanItem::create_dir(path("/never-started"))], &ctx);

    assert_eq!(report.done, 0);
    assert!(report.mutations.is_empty());
    assert!(vfs.metadata(&path("/never-started")).is_err());
}

#[test]
fn partial_run_report_contains_only_the_completed_items_mutation() {
    let vfs = FakeVfs::builder()
        .file_with_content("/first.txt", b"first".to_vec())
        .file_with_content("/second.txt", b"second".to_vec())
        .dir("/out")
        .file_with_content("/out/second.txt", b"occupied".to_vec())
        .build();
    let trash = FakeTrash::new();
    let report = run_plan(
        &[
            PlanItem::copy_file(path("/first.txt"), path("/out/first.txt"), 5),
            PlanItem::copy_file(path("/second.txt"), path("/out/second.txt"), 6),
        ],
        &context(&vfs, &trash),
    );

    assert_eq!(report.done, 1);
    assert_eq!(report.failures.len(), 1);
    assert!(matches!(
        report.mutations.as_slice(),
        [ItemMutation::Created { target, .. }] if target == &path("/out/first.txt")
    ));
}

#[test]
fn completed_directory_rename_and_overwrite_emit_their_exact_semantic_mutations() {
    let trash = FakeTrash::new();
    let vfs = FakeVfs::builder()
        .file_with_content("/source.txt", b"replacement".to_vec())
        .file_with_content("/old-name.txt", b"moved".to_vec())
        .dir("/out")
        .file_with_content("/out/source.txt", b"old bytes".to_vec())
        .build();

    let directory = execute(
        &PlanItem::create_dir(path("/created-dir")),
        &context(&vfs, &trash),
    );
    assert!(matches!(
        directory,
        Executed::Done {
            mutations,
            ..
        } if matches!(mutations.as_slice(), [ItemMutation::Created { target, .. }, ItemMutation::ObservedEntry { target: observed, identity }]
            if target == &path("/created-dir") && observed == target
                && Some(*identity) == vfs.metadata(target).expect("created identity").object_identity)
    ));

    let relocated = execute(
        &PlanItem::move_entry(path("/old-name.txt"), path("/new-name.txt"), 5),
        &context(&vfs, &trash),
    );
    assert!(matches!(
        relocated,
        Executed::Done { mutations, .. }
            if matches!(mutations.as_slice(), [ItemMutation::Relocated { from, to, .. }]
                if from == &path("/old-name.txt") && to == &path("/new-name.txt"))
    ));

    let tag = UndoBackupTag::new("runner-exact-overwrite").expect("valid backup tag");
    let ownership = BackupOwnership::new(
        quickthorn_api::JobId::new(7),
        0,
        EffectPath::new(
            ProviderIdentity::new("fake:runner-effects"),
            path("/out/source.txt"),
        ),
        tag.clone(),
    );
    let checkpoint = |_, _: &BackupOwnership| Ok(());
    let mut overwrite_ctx = context(&vfs, &trash);
    overwrite_ctx.policy = ConflictPolicy::Overwrite;
    overwrite_ctx.overwrite_backup = Some(OverwriteBackupContext {
        ownership,
        checkpoint: &checkpoint,
    });
    let replaced = execute(
        &PlanItem::copy_file(path("/source.txt"), path("/out/source.txt"), 11),
        &overwrite_ctx,
    );
    match replaced {
        Executed::Done { mutations, .. } => {
            let [ItemMutation::Replaced {
                target,
                backup,
                proof,
            }] = mutations.as_slice()
            else {
                panic!("overwrite must emit one Replaced mutation: {mutations:?}");
            };
            assert_eq!(target, &path("/out/source.txt"));
            assert_eq!(backup.tag(), &tag);
            assert!(vfs
                .mutation_proof_matches(target, proof)
                .expect("compare replacement proof"));
        }
        other => panic!("overwrite must complete, got {other:?}"),
    }
}

#[test]
fn same_provider_move_overwrite_stashes_before_rename_and_emits_both_effects() {
    let vfs = FakeVfs::builder()
        .file_with_content("/source.txt", b"moving bytes".to_vec())
        .file_with_content("/target.txt", b"prior bytes".to_vec())
        .build();
    let trash = FakeTrash::new();
    let tag = UndoBackupTag::new("move-overwrite-prior").expect("valid tag");
    let ownership = BackupOwnership::new(
        quickthorn_api::JobId::new(71),
        0,
        EffectPath::new(
            ProviderIdentity::new("fake:runner-effects"),
            path("/target.txt"),
        ),
        tag.clone(),
    );
    let checkpoints = Mutex::new(Vec::new());
    let checkpoint = |state, _: &BackupOwnership| {
        checkpoints.lock().expect("checkpoint lock").push(state);
        Ok(())
    };
    let mut ctx = context(&vfs, &trash);
    ctx.policy = ConflictPolicy::Overwrite;
    ctx.overwrite_backup = Some(OverwriteBackupContext {
        ownership,
        checkpoint: &checkpoint,
    });

    let outcome = execute(
        &PlanItem::move_entry(path("/source.txt"), path("/target.txt"), 12),
        &ctx,
    );

    let Executed::Done { mutations, .. } = outcome else {
        panic!("move overwrite must complete: {outcome:?}");
    };
    assert!(matches!(
        mutations.as_slice(),
        [
            ItemMutation::Replaced { target, backup, .. },
            ItemMutation::Relocated { from, to, .. }
        ] if target == &path("/target.txt")
            && backup.tag() == &tag
            && from == &path("/source.txt")
            && to == &path("/target.txt")
    ));
    assert_eq!(
        *checkpoints.lock().expect("checkpoint lock"),
        vec![
            quickthorn_ops::BackupCheckpoint::Owned,
            quickthorn_ops::BackupCheckpoint::Stashed,
            quickthorn_ops::BackupCheckpoint::Published,
        ]
    );
    assert_eq!(
        vfs.read(&path("/target.txt"))
            .expect("read moved result")
            .read_to_end()
            .expect("read result bytes"),
        b"moving bytes"
    );
}

#[test]
fn failed_move_after_stash_restores_destination_and_preserves_source() {
    let vfs = FakeVfs::builder()
        .file_with_content("/source.txt", b"moving bytes".to_vec())
        .file_with_content("/target.txt", b"prior bytes".to_vec())
        .build();
    vfs.schedule(
        FaultRule::fail(
            OpKind::Rename,
            VfsError::Io {
                message: "rename refused".to_owned(),
            },
        )
        .on_path(&path("/source.txt")),
    );
    let trash = FakeTrash::new();
    let ownership = BackupOwnership::new(
        quickthorn_api::JobId::new(72),
        0,
        EffectPath::new(
            ProviderIdentity::new("fake:runner-effects"),
            path("/target.txt"),
        ),
        UndoBackupTag::new("move-failure-prior").expect("valid tag"),
    );
    let checkpoint = |_, _: &BackupOwnership| Ok(());
    let mut ctx = context(&vfs, &trash);
    ctx.policy = ConflictPolicy::Overwrite;
    ctx.overwrite_backup = Some(OverwriteBackupContext {
        ownership,
        checkpoint: &checkpoint,
    });

    assert!(matches!(
        execute(
            &PlanItem::move_entry(path("/source.txt"), path("/target.txt"), 12),
            &ctx,
        ),
        Executed::Failed(VfsError::Io { .. })
    ));
    assert_eq!(
        vfs.read(&path("/source.txt"))
            .expect("source remains")
            .read_to_end()
            .expect("read source"),
        b"moving bytes"
    );
    assert_eq!(
        vfs.read(&path("/target.txt"))
            .expect("destination restored")
            .read_to_end()
            .expect("read destination"),
        b"prior bytes"
    );
}

#[test]
fn restorable_trash_emits_a_receipt_and_nonrestorable_trash_emits_a_barrier() {
    let exact_root = tempfile::tempdir().expect("exact root");
    std::fs::write(exact_root.path().join("item.txt"), b"trash me").expect("write exact item");
    let exact_provider = LocalProvider::new(exact_root.path().to_path_buf());
    let exact_trash = FakeTrash::new();
    let exact = execute(
        &PlanItem::trash(path("/item.txt")),
        &context(&exact_provider, &exact_trash),
    );
    assert!(matches!(
        exact,
        Executed::Done { mutations, .. }
            if matches!(mutations.as_slice(), [ItemMutation::Trashed { original, .. }]
                if original == &path("/item.txt"))
    ));

    let unavailable_root = tempfile::tempdir().expect("unavailable root");
    std::fs::write(unavailable_root.path().join("item.txt"), b"trash me")
        .expect("write unavailable item");
    let unavailable_provider = LocalProvider::new(unavailable_root.path().to_path_buf());
    let unavailable_trash = FakeTrash::without_receipts("test backend has no exact receipt");
    let unavailable = execute(
        &PlanItem::trash(path("/item.txt")),
        &context(&unavailable_provider, &unavailable_trash),
    );
    assert!(matches!(
        unavailable,
        Executed::Done { mutations, .. }
            if matches!(mutations.as_slice(), [ItemMutation::Irreversible { reason }]
                if reason.contains("no exact receipt"))
    ));
}

#[test]
fn mixed_trash_keeps_the_exact_effect_and_the_provider_delete_barrier() {
    let local_root = tempfile::tempdir().expect("local root");
    std::fs::write(local_root.path().join("restorable.txt"), b"restorable")
        .expect("seed local item");
    let provider_delete = Arc::new(
        FakeVfs::builder()
            .file_with_content("/permanent.txt", b"provider-delete".to_vec())
            .build(),
    );
    let mut mounts = MountTable::new();
    mounts.mount(
        path("/local"),
        Arc::new(LocalProvider::new(local_root.path().to_path_buf())),
    );
    mounts.mount(
        path("/archive"),
        Arc::clone(&provider_delete) as Arc<dyn VfsProvider + Send + Sync>,
    );
    let mounted = MountedProvider::new(mounts);
    let trash = FakeTrash::new();

    let report = run_plan(
        &[
            PlanItem::trash(path("/local/restorable.txt")),
            PlanItem::trash(path("/archive/permanent.txt")),
        ],
        &context(&mounted, &trash),
    );

    assert!(report.is_clean(), "mixed trash must complete: {report:?}");
    assert!(matches!(
        report.mutations.as_slice(),
        [
            ItemMutation::Trashed { original, .. },
            ItemMutation::Irreversible { reason },
        ] if original == &path("/local/restorable.txt")
            && reason.contains("permanently removed")
            && reason.contains("no restorable trash path")
    ));
    assert!(provider_delete.metadata(&path("/permanent.txt")).is_err());
}

#[test]
fn completed_pack_publication_emits_created_with_its_streamed_proof() {
    let vfs = FakeVfs::builder()
        .dir("/src")
        .file_with_content("/src/member.txt", b"archive member".to_vec())
        .dir("/out")
        .build();
    let trash = FakeTrash::new();
    let target = path("/out/result.zip");

    let outcome = execute(
        &PlanItem::pack_member(path("/src/member.txt"), target.clone(), 14),
        &context(&vfs, &trash),
    );

    let Executed::Done { mutations, .. } = outcome else {
        panic!("pack must complete: {outcome:?}");
    };
    let [ItemMutation::Created {
        target: actual,
        proof,
    }] = mutations.as_slice()
    else {
        panic!("new pack must emit one Created mutation: {mutations:?}");
    };
    assert_eq!(actual, &target);
    assert!(vfs
        .mutation_proof_matches(actual, proof)
        .expect("compare pack proof"));
}

#[test]
fn engine_finished_checkpoints_preserve_only_completed_effects_across_reopen() {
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
    let provider_identity = ProviderIdentity::new("fake:runner-effects");
    let engine = Engine::open_with_provider_identity(
        Arc::clone(&vfs) as Arc<_>,
        provider_identity.clone(),
        Journal::open(&journal_path).expect("open journal"),
        |_| {},
    )
    .expect("open engine");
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
    let before = engine.undo_facts(job).expect("completed job facts");
    assert_eq!(before.effects().len(), 1);
    assert!(before.unavailable_reasons().is_empty());
    assert!(matches!(
        before.effects(),
        [UndoEffect::Created { target, .. }]
            if target.provider() == &provider_identity && target.path() == &path("/out/first.txt")
    ));
    drop(engine);

    let reopened = Engine::open_with_provider_identity(
        Arc::clone(&vfs) as Arc<_>,
        provider_identity,
        Journal::open(&journal_path).expect("reopen journal"),
        |_| {},
    )
    .expect("reopen engine");
    assert_eq!(reopened.undo_facts(job), Some(before));
}
