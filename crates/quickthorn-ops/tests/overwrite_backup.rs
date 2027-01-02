//! Durable overwrite-backup ordering at the engine/provider boundary.

#![allow(clippy::expect_used)]

use std::sync::{Arc, Mutex};

use quickthorn_ops::{
    scan, BackupCheckpoint, BackupOwnership, BackupState, ConflictPolicy, Control, Engine,
    Executed, ItemContext, JobRequest, JobSpec, JobState, Journal, OverwriteBackupContext,
    ProviderIdentity, UndoEffect,
};
use quickthorn_platform::trash::FakeTrash;
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{
    DeleteMode, MountTable, MountedProvider, UndoBackupTag, VPath, VfsError, VfsProvider,
};

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("valid test path")
}

fn read(vfs: &FakeVfs, value: &str) -> Vec<u8> {
    vfs.read(&path(value))
        .expect("open file")
        .read_to_end()
        .expect("read file")
}

#[test]
fn default_open_overwrites_without_claiming_backup_ownership() {
    let directory = tempfile::tempdir().expect("tempdir");
    let journal_path = directory.path().join("queue.jsonl");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/source.txt", b"new bytes".to_vec())
            .dir("/destination")
            .file_with_content("/destination/source.txt", b"old bytes".to_vec())
            .build(),
    );
    let journal = Journal::open(&journal_path).expect("open journal");
    let engine = Engine::open(Arc::clone(&vfs) as Arc<_>, journal, |_| {}).expect("open engine");

    let job = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![path("/source.txt")],
                destination: path("/destination"),
            },
            ConflictPolicy::Overwrite,
        ))
        .expect("submit overwrite");
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    drop(engine);

    assert_eq!(read(&vfs, "/destination/source.txt"), b"new bytes");
    let recovered = quickthorn_ops::replay(&journal_path).expect("replay journal");
    assert!(recovered.pending_backups.is_empty());
    let journal_text = std::fs::read_to_string(&journal_path).expect("read journal");
    assert!(!journal_text.contains("BackupOwned"));
    assert!(!journal_text.contains("engine-vfs"));
}

#[test]
fn overwrite_publishes_only_after_the_exact_old_entry_is_durably_owned_and_stashed() {
    let directory = tempfile::tempdir().expect("tempdir");
    let journal_path = directory.path().join("queue.jsonl");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/source.txt", b"new bytes".to_vec())
            .dir("/destination")
            .file_with_content("/destination/source.txt", b"old bytes".to_vec())
            .build(),
    );
    let journal = Journal::open(&journal_path).expect("open journal");
    let engine = Engine::open(Arc::clone(&vfs) as Arc<_>, journal, |_| {})
        .expect("open engine")
        .with_provider_identity(ProviderIdentity::new("fake:backup-test-root"));

    let job = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![path("/source.txt")],
                destination: path("/destination"),
            },
            ConflictPolicy::Overwrite,
        ))
        .expect("submit overwrite");
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    drop(engine);

    assert_eq!(read(&vfs, "/destination/source.txt"), b"new bytes");
    let recovered = quickthorn_ops::replay(&journal_path).expect("replay journal");
    assert_eq!(recovered.pending_backups.len(), 1);
    let backup = &recovered.pending_backups[0];
    assert_eq!(backup.state, BackupState::Published);
    assert_eq!(
        backup.ownership.destination().provider().as_str(),
        "fake:backup-test-root"
    );
    assert_eq!(
        backup.ownership.destination().path(),
        &path("/destination/source.txt")
    );

    vfs.delete(&path("/destination/source.txt"), DeleteMode::Single)
        .expect("remove replacement for assertion");
    vfs.restore_undo_backup(
        backup.ownership.destination().path(),
        backup.ownership.tag(),
    )
    .expect("restore exact recorded backup");
    assert_eq!(read(&vfs, "/destination/source.txt"), b"old bytes");
}

#[test]
fn stash_failure_leaves_old_bytes_and_only_a_recorded_exact_ownership() {
    let directory = tempfile::tempdir().expect("tempdir");
    let journal_path = directory.path().join("queue.jsonl");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/source.txt", b"new bytes".to_vec())
            .dir("/destination")
            .file_with_content("/destination/source.txt", b"old bytes".to_vec())
            .build(),
    );
    vfs.schedule(
        FaultRule::fail(
            OpKind::StashUndoBackup,
            VfsError::Io {
                message: "stash refused".to_owned(),
            },
        )
        .on_path(&path("/destination/source.txt")),
    );
    let journal = Journal::open(&journal_path).expect("open journal");
    let engine = Engine::open(Arc::clone(&vfs) as Arc<_>, journal, |_| {})
        .expect("open engine")
        .with_provider_identity(ProviderIdentity::new("fake:backup-test-root"));

    let job = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![path("/source.txt")],
                destination: path("/destination"),
            },
            ConflictPolicy::Overwrite,
        ))
        .expect("submit overwrite");
    assert_eq!(engine.wait(job), Some(JobState::CompletedWithErrors));
    drop(engine);

    assert_eq!(read(&vfs, "/destination/source.txt"), b"old bytes");
    let recovered = quickthorn_ops::replay(&journal_path).expect("replay journal");
    assert_eq!(recovered.pending_backups.len(), 1);
    let backup = &recovered.pending_backups[0];
    assert_eq!(backup.state, BackupState::Recorded);
    assert_eq!(
        backup.ownership.destination().path(),
        &path("/destination/source.txt")
    );

    vfs.delete(&path("/destination/source.txt"), DeleteMode::Single)
        .expect("remove old public bytes for absence assertion");
    assert!(!vfs
        .undo_backup_exists(
            backup.ownership.destination().path(),
            backup.ownership.tag(),
        )
        .expect("query exact backup"));
}

#[test]
fn publication_failure_restores_old_bytes_before_returning() {
    let directory = tempfile::tempdir().expect("tempdir");
    let journal_path = directory.path().join("queue.jsonl");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/source.txt", b"new bytes".to_vec())
            .dir("/destination")
            .file_with_content("/destination/source.txt", b"old bytes".to_vec())
            .build(),
    );
    vfs.schedule(
        FaultRule::fail(
            OpKind::Write,
            VfsError::Io {
                message: "publication refused".to_owned(),
            },
        )
        .on_path(&path("/destination/source.txt")),
    );
    let journal = Journal::open(&journal_path).expect("open journal");
    let engine = Engine::open(Arc::clone(&vfs) as Arc<_>, journal, |_| {})
        .expect("open engine")
        .with_provider_identity(ProviderIdentity::new("fake:backup-test-root"));

    let job = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![path("/source.txt")],
                destination: path("/destination"),
            },
            ConflictPolicy::Overwrite,
        ))
        .expect("submit overwrite");
    assert_eq!(engine.wait(job), Some(JobState::CompletedWithErrors));
    drop(engine);

    assert_eq!(
        read(&vfs, "/destination/source.txt"),
        b"old bytes",
        "failed publication must restore the exact old destination before returning"
    );
    let recovered = quickthorn_ops::replay(&journal_path).expect("replay journal");
    assert_eq!(recovered.pending_backups.len(), 1);
    let backup = &recovered.pending_backups[0];
    assert_eq!(backup.state, BackupState::Stashed);

    assert!(!vfs
        .undo_backup_exists(
            backup.ownership.destination().path(),
            backup.ownership.tag(),
        )
        .expect("query exact backup"));
}

#[test]
fn publication_checkpoint_failure_guardedly_restores_old_bytes() {
    let vfs = FakeVfs::builder()
        .file_with_content("/source.txt", b"new bytes".to_vec())
        .dir("/destination")
        .file_with_content("/destination/source.txt", b"old bytes".to_vec())
        .build();
    let spec = JobSpec::new(
        JobRequest::Copy {
            sources: vec![path("/source.txt")],
            destination: path("/destination"),
        },
        ConflictPolicy::Overwrite,
    );
    let plan = scan(&vfs, &spec).expect("scan overwrite");
    let ownership = BackupOwnership::new(
        quickthorn_api::JobId::new(81),
        0,
        quickthorn_ops::EffectPath::new(
            ProviderIdentity::new("fake:backup-test-root"),
            path("/destination/source.txt"),
        ),
        UndoBackupTag::new("checkpoint-fails").expect("valid tag"),
    );
    let checkpoint =
        |kind: BackupCheckpoint, _ownership: &BackupOwnership| -> Result<(), VfsError> {
            if kind == BackupCheckpoint::Published {
                Err(VfsError::Io {
                    message: "published checkpoint refused".to_owned(),
                })
            } else {
                Ok(())
            }
        };
    let trash = FakeTrash::new();
    let outcome = quickthorn_ops::execute(
        &plan.items()[0],
        &ItemContext {
            provider: &vfs,
            policy: ConflictPolicy::Overwrite,
            control: Control::default(),
            progress: None,
            staging_tag: None,
            on_copy_path: None,
            force_generic_copy: false,
            require_copy_proof: false,
            fast_write: false,
            source_stays: false,
            trash: &trash,
            overwrite_backup: Some(OverwriteBackupContext {
                ownership: ownership.clone(),
                checkpoint: &checkpoint,
            }),
        },
    );

    assert!(matches!(outcome, Executed::Failed(VfsError::Io { .. })));
    assert_eq!(read(&vfs, "/destination/source.txt"), b"old bytes");
    assert!(!vfs
        .undo_backup_exists(ownership.destination().path(), ownership.tag())
        .expect("query exact backup"));
}

#[test]
fn failed_guarded_publication_rollback_emits_an_irreversible_barrier() {
    let vfs = FakeVfs::builder()
        .file_with_content("/source.txt", b"new bytes".to_vec())
        .dir("/destination")
        .file_with_content("/destination/source.txt", b"old bytes".to_vec())
        .build();
    vfs.schedule(
        FaultRule::fail(
            OpKind::RestoreBackupAfterStash,
            VfsError::Io {
                message: "guarded rollback interrupted".to_owned(),
            },
        )
        .on_path(&path("/destination/source.txt")),
    );
    let spec = JobSpec::new(
        JobRequest::Copy {
            sources: vec![path("/source.txt")],
            destination: path("/destination"),
        },
        ConflictPolicy::Overwrite,
    );
    let plan = scan(&vfs, &spec).expect("scan overwrite");
    let ownership = BackupOwnership::new(
        quickthorn_api::JobId::new(83),
        0,
        quickthorn_ops::EffectPath::new(
            ProviderIdentity::new("fake:backup-test-root"),
            path("/destination/source.txt"),
        ),
        UndoBackupTag::new("rollback-fails").expect("valid tag"),
    );
    let checkpoint =
        |kind: BackupCheckpoint, _ownership: &BackupOwnership| -> Result<(), VfsError> {
            if kind == BackupCheckpoint::Published {
                Err(VfsError::Io {
                    message: "published checkpoint refused".to_owned(),
                })
            } else {
                Ok(())
            }
        };
    let trash = FakeTrash::new();
    let outcome = quickthorn_ops::execute(
        &plan.items()[0],
        &ItemContext {
            provider: &vfs,
            policy: ConflictPolicy::Overwrite,
            control: Control::default(),
            progress: None,
            staging_tag: None,
            on_copy_path: None,
            force_generic_copy: false,
            require_copy_proof: false,
            fast_write: false,
            source_stays: false,
            trash: &trash,
            overwrite_backup: Some(OverwriteBackupContext {
                ownership,
                checkpoint: &checkpoint,
            }),
        },
    );

    assert!(matches!(
        outcome,
        Executed::FailedWithMutations { mutations, .. }
            if matches!(mutations.as_slice(), [quickthorn_ops::ItemMutation::Irreversible { .. }])
    ));
    assert_eq!(read(&vfs, "/destination/source.txt"), b"new bytes");
}

#[test]
fn pack_publication_failure_restores_old_archive_bytes() {
    let vfs = FakeVfs::builder()
        .file_with_content("/source.txt", b"member bytes".to_vec())
        .dir("/destination")
        .file_with_content("/destination/archive.zip", b"old archive bytes".to_vec())
        .build();
    vfs.schedule(
        FaultRule::fail(
            OpKind::Write,
            VfsError::Io {
                message: "archive publication refused".to_owned(),
            },
        )
        .on_path(&path("/destination/archive.zip")),
    );
    let spec = JobSpec::new(
        JobRequest::Pack {
            sources: vec![path("/source.txt")],
            destination: path("/destination/archive.zip"),
        },
        ConflictPolicy::Overwrite,
    );
    let plan = scan(&vfs, &spec).expect("scan pack overwrite");
    let ownership = BackupOwnership::new(
        quickthorn_api::JobId::new(82),
        0,
        quickthorn_ops::EffectPath::new(
            ProviderIdentity::new("fake:backup-test-root"),
            path("/destination/archive.zip"),
        ),
        UndoBackupTag::new("pack-publication-fails").expect("valid tag"),
    );
    let checkpoint =
        |_kind: BackupCheckpoint, _ownership: &BackupOwnership| -> Result<(), VfsError> { Ok(()) };
    let trash = FakeTrash::new();
    let report = quickthorn_ops::run_plan(
        plan.items(),
        &ItemContext {
            provider: &vfs,
            policy: ConflictPolicy::Overwrite,
            control: Control::default(),
            progress: None,
            staging_tag: None,
            on_copy_path: None,
            force_generic_copy: false,
            require_copy_proof: false,
            fast_write: false,
            source_stays: false,
            trash: &trash,
            overwrite_backup: Some(OverwriteBackupContext {
                ownership: ownership.clone(),
                checkpoint: &checkpoint,
            }),
        },
    );

    assert_eq!(report.failures.len(), 1);
    assert!(report.mutations.is_empty());
    assert_eq!(read(&vfs, "/destination/archive.zip"), b"old archive bytes");
    assert!(!vfs
        .undo_backup_exists(ownership.destination().path(), ownership.tag())
        .expect("query exact backup"));
}

#[test]
fn ownership_journal_failure_happens_before_stash_and_preserves_old_bytes() {
    let vfs = FakeVfs::builder()
        .file_with_content("/source.txt", b"new bytes".to_vec())
        .dir("/destination")
        .file_with_content("/destination/source.txt", b"old bytes".to_vec())
        .build();
    let spec = JobSpec::new(
        JobRequest::Copy {
            sources: vec![path("/source.txt")],
            destination: path("/destination"),
        },
        ConflictPolicy::Overwrite,
    );
    let plan = scan(&vfs, &spec).expect("scan overwrite");
    let ownership = BackupOwnership::new(
        quickthorn_api::JobId::new(80),
        0,
        quickthorn_ops::EffectPath::new(
            ProviderIdentity::new("fake:backup-test-root"),
            path("/destination/source.txt"),
        ),
        UndoBackupTag::new("ownership-write-fails").expect("valid tag"),
    );
    let checkpoints = Mutex::new(Vec::new());
    let fail_ownership =
        |checkpoint: BackupCheckpoint, _ownership: &BackupOwnership| -> Result<(), VfsError> {
            checkpoints
                .lock()
                .expect("checkpoint lock")
                .push(checkpoint);
            Err(VfsError::Io {
                message: "journal sync refused".to_owned(),
            })
        };
    let trash = FakeTrash::new();
    let outcome = quickthorn_ops::execute(
        &plan.items()[0],
        &ItemContext {
            provider: &vfs,
            policy: ConflictPolicy::Overwrite,
            control: Control::default(),
            progress: None,
            staging_tag: None,
            on_copy_path: None,
            force_generic_copy: false,
            require_copy_proof: false,
            fast_write: false,
            source_stays: false,
            trash: &trash,
            overwrite_backup: Some(OverwriteBackupContext {
                ownership: ownership.clone(),
                checkpoint: &fail_ownership,
            }),
        },
    );

    assert!(matches!(outcome, Executed::Failed(VfsError::Io { .. })));
    assert_eq!(
        *checkpoints.lock().expect("checkpoint lock"),
        vec![BackupCheckpoint::Owned]
    );
    assert_eq!(read(&vfs, "/destination/source.txt"), b"old bytes");

    vfs.delete(&path("/destination/source.txt"), DeleteMode::Single)
        .expect("remove public old bytes for absence assertion");
    assert!(matches!(
        vfs.restore_undo_backup(ownership.destination().path(), ownership.tag()),
        Err(VfsError::NotFound { .. })
    ));
}

#[test]
fn no_collision_skip_and_refusal_create_no_backup_ownership() {
    for (name, policy, occupied, expected_state) in [
        (
            "no-collision",
            ConflictPolicy::Overwrite,
            false,
            JobState::Completed,
        ),
        (
            "skip",
            ConflictPolicy::Skip,
            true,
            JobState::CompletedWithErrors,
        ),
        (
            "refusal",
            ConflictPolicy::Fail,
            true,
            JobState::CompletedWithErrors,
        ),
    ] {
        let directory = tempfile::tempdir().expect("tempdir");
        let journal_path = directory.path().join("queue.jsonl");
        let mut builder = FakeVfs::builder()
            .file_with_content("/source.txt", b"new bytes".to_vec())
            .dir("/destination");
        if occupied {
            builder = builder.file_with_content("/destination/source.txt", b"old bytes".to_vec());
        }
        let vfs = Arc::new(builder.build());
        let journal = Journal::open(&journal_path).expect("open journal");
        let engine = Engine::open(Arc::clone(&vfs) as Arc<_>, journal, |_| {})
            .expect("open engine")
            .with_provider_identity(ProviderIdentity::new("fake:backup-test-root"));
        let job = engine
            .submit(JobSpec::new(
                JobRequest::Copy {
                    sources: vec![path("/source.txt")],
                    destination: path("/destination"),
                },
                policy,
            ))
            .expect("submit copy");
        assert_eq!(engine.wait(job), Some(expected_state), "case {name}");
        drop(engine);

        let recovered = quickthorn_ops::replay(&journal_path).expect("replay journal");
        assert!(
            recovered.pending_backups.is_empty(),
            "case {name} must not claim backup ownership"
        );
        if occupied {
            assert_eq!(
                read(&vfs, "/destination/source.txt"),
                b"old bytes",
                "case {name} must preserve the existing destination"
            );
        } else {
            assert_eq!(
                read(&vfs, "/destination/source.txt"),
                b"new bytes",
                "case {name} must publish without creating a backup"
            );
        }
    }
}

#[test]
fn crash_after_publication_before_its_checkpoint_recovers_conservatively_as_stashed() {
    let directory = tempfile::tempdir().expect("tempdir");
    let journal_path = directory.path().join("queue.jsonl");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/source.txt", b"new bytes".to_vec())
            .dir("/destination")
            .file_with_content("/destination/source.txt", b"old bytes".to_vec())
            .build(),
    );
    let journal = Journal::open(&journal_path).expect("open journal");
    let engine = Engine::open(Arc::clone(&vfs) as Arc<_>, journal, |_| {})
        .expect("open engine")
        .with_provider_identity(ProviderIdentity::new("fake:backup-test-root"));
    let job = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![path("/source.txt")],
                destination: path("/destination"),
            },
            ConflictPolicy::Overwrite,
        ))
        .expect("submit overwrite");
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    drop(engine);
    assert_eq!(read(&vfs, "/destination/source.txt"), b"new bytes");

    let text = std::fs::read_to_string(&journal_path).expect("read journal");
    let durable_before_publication_checkpoint = text
        .lines()
        .take_while(|line| !line.contains("\"BackupPublished\""))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(
        &journal_path,
        format!("{durable_before_publication_checkpoint}\n"),
    )
    .expect("truncate at crash boundary");

    let recovered = quickthorn_ops::replay(&journal_path).expect("replay journal");
    assert_eq!(recovered.pending_backups.len(), 1);
    let backup = &recovered.pending_backups[0];
    assert_eq!(backup.state, BackupState::Stashed);
    vfs.delete(&path("/destination/source.txt"), DeleteMode::Single)
        .expect("remove replacement for restore assertion");
    vfs.restore_undo_backup(
        backup.ownership.destination().path(),
        backup.ownership.tag(),
    )
    .expect("restore exact backup after conservative recovery");
    assert_eq!(read(&vfs, "/destination/source.txt"), b"old bytes");
}

#[test]
fn cross_provider_move_fallback_publishes_before_source_delete_and_keeps_exact_prior_backup() {
    let directory = tempfile::tempdir().expect("tempdir");
    let journal_path = directory.path().join("queue.jsonl");
    let source = Arc::new(
        FakeVfs::builder()
            .file_with_content("/item.txt", b"moving bytes".to_vec())
            .build(),
    );
    let destination = Arc::new(
        FakeVfs::builder()
            .file_with_content("/item.txt", b"prior bytes".to_vec())
            .build(),
    );
    let mut mounts = MountTable::new();
    mounts.mount(path("/source"), Arc::clone(&source) as Arc<_>);
    mounts.mount(path("/destination"), Arc::clone(&destination) as Arc<_>);
    let provider = MountedProvider::new(mounts).as_provider();
    let journal = Journal::open(&journal_path).expect("open journal");
    let engine = Engine::open(Arc::clone(&provider), journal, |_| {})
        .expect("open engine")
        .with_provider_identity(ProviderIdentity::new("mounted:move-fallback"));

    let job = engine
        .submit(JobSpec::new(
            JobRequest::Move {
                sources: vec![path("/source/item.txt")],
                destination: path("/destination"),
            },
            ConflictPolicy::Overwrite,
        ))
        .expect("submit cross-provider move");
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    drop(engine);

    assert!(source.metadata(&path("/item.txt")).is_err());
    assert_eq!(read(&destination, "/item.txt"), b"moving bytes");
    let recovered = quickthorn_ops::replay(&journal_path).expect("replay journal");
    let backup = recovered
        .pending_backups
        .iter()
        .find(|backup| backup.state == BackupState::Published)
        .expect("published exact destination backup");
    provider
        .delete(backup.ownership.destination().path(), DeleteMode::Single)
        .expect("vacate mounted destination");
    provider
        .restore_undo_backup(
            backup.ownership.destination().path(),
            backup.ownership.tag(),
        )
        .expect("restore exact mounted backup");
    assert_eq!(read(&destination, "/item.txt"), b"prior bytes");
}

#[test]
fn pack_overwrite_emits_replaced_only_after_exact_backup_publication() {
    let directory = tempfile::tempdir().expect("tempdir");
    let journal_path = directory.path().join("queue.jsonl");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/member.txt", b"packed member".to_vec())
            .file_with_content("/result.zip", b"prior archive bytes".to_vec())
            .build(),
    );
    let journal = Journal::open(&journal_path).expect("open journal");
    let engine = Engine::open(Arc::clone(&vfs) as Arc<_>, journal, |_| {})
        .expect("open engine")
        .with_provider_identity(ProviderIdentity::new("fake:pack-overwrite"));

    let job = engine
        .submit(JobSpec::new(
            JobRequest::Pack {
                sources: vec![path("/member.txt")],
                destination: path("/result.zip"),
            },
            ConflictPolicy::Overwrite,
        ))
        .expect("submit pack overwrite");
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    let facts = engine.undo_facts(job).expect("pack undo facts");
    let [UndoEffect::Replaced { backup, .. }] = facts.effects() else {
        panic!("pack overwrite must emit one Replaced effect: {facts:?}");
    };
    let backup = backup.clone();
    drop(engine);

    let recovered = quickthorn_ops::replay(&journal_path).expect("replay journal");
    assert!(recovered
        .pending_backups
        .iter()
        .any(|pending| { pending.state == BackupState::Published && pending.ownership == backup }));
    vfs.delete(&path("/result.zip"), DeleteMode::Single)
        .expect("vacate packed result");
    vfs.restore_undo_backup(&path("/result.zip"), backup.tag())
        .expect("restore exact prior archive");
    assert_eq!(read(&vfs, "/result.zip"), b"prior archive bytes");
}
