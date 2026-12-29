//! Exact, crash-safe cleanup of obsolete overwrite backups.

#![allow(clippy::expect_used)]
// Linux/Windows-only tests use some imports; they idle elsewhere.
#![cfg_attr(not(any(target_os = "linux", windows)), allow(unused_imports))]

use std::sync::Arc;

use quickthorn_ops::{
    BackupCleanupFailureKind, BackupOwnership, BackupState, EffectPath, Engine, Journal,
    ProviderIdentity,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{
    LocalProvider, MountTable, MountedProvider, UndoBackupTag, VPath, VfsError, VfsProvider,
};

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("valid test path")
}

fn ownership(tag: &str) -> BackupOwnership {
    BackupOwnership::new(
        quickthorn_api::JobId::new(91),
        2,
        EffectPath::new(
            ProviderIdentity::new("fake:cleanup-root"),
            path("/destination/report.txt"),
        ),
        UndoBackupTag::new(tag).expect("valid backup tag"),
    )
}

#[test]
fn cleanup_pending_is_durable_until_the_exact_completion_record() {
    let directory = tempfile::tempdir().expect("tempdir");
    let journal_path = directory.path().join("queue.jsonl");
    let exact = ownership("cleanup-exact-tag");
    {
        let mut journal = Journal::open(&journal_path).expect("open journal");
        journal
            .record_backup_owned(&exact)
            .expect("record ownership");
        journal
            .record_backup_stashed(&exact)
            .expect("record stashed");
        journal
            .record_backup_cleanup_pending(&exact)
            .expect("record cleanup pending");
    }

    let recovered = quickthorn_ops::replay(&journal_path).expect("replay pending cleanup");
    assert_eq!(recovered.pending_backup_cleanups, vec![exact.clone()]);
    assert_eq!(recovered.pending_backups.len(), 1);
    assert_eq!(recovered.pending_backups[0].state, BackupState::Stashed);

    {
        let mut journal = Journal::open(&journal_path).expect("reopen journal");
        journal
            .record_backup_cleanup_complete(&exact)
            .expect("record cleanup complete");
    }
    let recovered = quickthorn_ops::replay(&journal_path).expect("replay completed cleanup");
    assert!(recovered.pending_backup_cleanups.is_empty());
    assert!(recovered.pending_backups.is_empty());
}

#[test]
fn default_open_with_no_stable_identity_deletes_neither_matching_provider_backup() {
    let directory = tempfile::tempdir().expect("tempdir");
    let journal_path = directory.path().join("queue.jsonl");
    let exact = BackupOwnership::new(
        quickthorn_api::JobId::new(93),
        0,
        EffectPath::new(ProviderIdentity::new("engine-vfs"), path("/same.txt")),
        UndoBackupTag::new("same-path-and-tag").expect("valid backup tag"),
    );
    let first = Arc::new(
        FakeVfs::builder()
            .file_with_content("/same.txt", b"first provider bytes".to_vec())
            .build(),
    );
    let second = Arc::new(
        FakeVfs::builder()
            .file_with_content("/same.txt", b"second provider bytes".to_vec())
            .build(),
    );
    first
        .stash_undo_backup(exact.destination().path(), exact.tag())
        .expect("stash first provider backup");
    second
        .stash_undo_backup(exact.destination().path(), exact.tag())
        .expect("stash second provider backup");
    {
        let mut journal = Journal::open(&journal_path).expect("open journal");
        journal
            .record_backup_owned(&exact)
            .expect("record ownership");
        journal
            .record_backup_stashed(&exact)
            .expect("record stashed");
        journal
            .record_backup_cleanup_pending(&exact)
            .expect("record cleanup pending");
    }

    let engine = Engine::open(
        Arc::clone(&second) as Arc<_>,
        Journal::open(&journal_path).expect("reopen journal"),
        |_| {},
    )
    .expect("open without identity");
    assert_eq!(engine.pending_backup_cleanups(), vec![exact.clone()]);
    let failures = engine.backup_cleanup_failures();
    assert_eq!(failures.len(), 1);
    assert_eq!(
        failures[0].kind(),
        BackupCleanupFailureKind::ProviderIdentityUnconfigured
    );
    drop(engine);

    first
        .restore_undo_backup(exact.destination().path(), exact.tag())
        .expect("first provider backup must survive");
    second
        .restore_undo_backup(exact.destination().path(), exact.tag())
        .expect("second provider backup must survive");
}

#[test]
fn mismatched_cleanup_completion_cannot_drop_the_exact_pending_fact() {
    let directory = tempfile::tempdir().expect("tempdir");
    let journal_path = directory.path().join("queue.jsonl");
    let exact = ownership("cleanup-exact-tag");
    let wrong = BackupOwnership::new(
        exact.source_job_id(),
        exact.item_index(),
        exact.destination().clone(),
        UndoBackupTag::new("cleanup-substitute-tag").expect("valid backup tag"),
    );
    {
        let mut journal = Journal::open(&journal_path).expect("open journal");
        journal
            .record_backup_owned(&exact)
            .expect("record ownership");
        journal
            .record_backup_cleanup_pending(&exact)
            .expect("record cleanup pending");
        journal
            .record_backup_cleanup_complete(&wrong)
            .expect("record mismatched completion");
    }

    let recovered = quickthorn_ops::replay(&journal_path).expect("replay mismatched completion");
    assert_eq!(recovered.pending_backup_cleanups, vec![exact.clone()]);
    assert_eq!(recovered.pending_backups.len(), 1);
    assert_eq!(recovered.pending_backups[0].ownership, exact);
}

#[test]
fn engine_cleanup_discards_only_the_exact_recorded_tag() {
    let directory = tempfile::tempdir().expect("tempdir");
    let journal_path = directory.path().join("queue.jsonl");
    let exact = ownership("cleanup-exact-tag");
    let lookalike = "/destination/.report.txt.quickthorn-undo-cleanup-exact-tag-copy";
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/destination")
            .file_with_content("/destination/report.txt", b"old bytes".to_vec())
            .file_with_content(lookalike, b"user bytes".to_vec())
            .build(),
    );
    vfs.stash_undo_backup(exact.destination().path(), exact.tag())
        .expect("stash exact backup");
    let journal = {
        let mut journal = Journal::open(&journal_path).expect("open journal");
        journal
            .record_backup_owned(&exact)
            .expect("record ownership");
        journal
            .record_backup_stashed(&exact)
            .expect("record stashed");
        journal
    };
    let engine = Engine::open(Arc::clone(&vfs) as Arc<_>, journal, |_| {})
        .expect("open engine")
        .with_provider_identity(ProviderIdentity::new("fake:cleanup-root"));

    engine
        .schedule_backup_cleanup(exact.clone())
        .expect("cleanup exact backup");
    engine
        .schedule_backup_cleanup(exact.clone())
        .expect("repeated exact cleanup is idempotent");
    assert!(engine.pending_backup_cleanups().is_empty());
    assert!(matches!(
        vfs.restore_undo_backup(exact.destination().path(), exact.tag()),
        Err(VfsError::NotFound { .. })
    ));
    assert_eq!(
        vfs.read(&path(lookalike))
            .expect("open lookalike")
            .read_to_end()
            .expect("read lookalike"),
        b"user bytes"
    );

    drop(engine);
    let recovered = quickthorn_ops::replay(&journal_path).expect("replay completed cleanup");
    assert!(recovered.pending_backup_cleanups.is_empty());
    assert!(recovered.pending_backups.is_empty());
}

#[test]
fn discard_refusal_keeps_the_exact_cleanup_and_error_visible() {
    let directory = tempfile::tempdir().expect("tempdir");
    let journal_path = directory.path().join("queue.jsonl");
    let exact = ownership("refused-cleanup-tag");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/destination")
            .file_with_content("/destination/report.txt", b"old bytes".to_vec())
            .build(),
    );
    vfs.stash_undo_backup(exact.destination().path(), exact.tag())
        .expect("stash exact backup");
    vfs.schedule(
        FaultRule::fail(
            OpKind::DiscardUndoBackup,
            VfsError::Io {
                message: "cleanup refused".to_owned(),
            },
        )
        .on_path(exact.destination().path()),
    );
    let journal = {
        let mut journal = Journal::open(&journal_path).expect("open journal");
        journal
            .record_backup_owned(&exact)
            .expect("record ownership");
        journal
            .record_backup_stashed(&exact)
            .expect("record stashed");
        journal
    };
    let engine = Engine::open(Arc::clone(&vfs) as Arc<_>, journal, |_| {})
        .expect("open engine")
        .with_provider_identity(ProviderIdentity::new("fake:cleanup-root"));

    let error = engine
        .schedule_backup_cleanup(exact.clone())
        .expect_err("provider refusal must surface");
    assert!(error.to_string().contains("cleanup refused"));
    assert_eq!(engine.pending_backup_cleanups(), vec![exact.clone()]);
    let failures = engine.backup_cleanup_failures();
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].ownership(), &exact);
    assert!(failures[0].message().contains("cleanup refused"));

    let recovered = quickthorn_ops::replay(&journal_path).expect("replay refused cleanup");
    assert_eq!(recovered.pending_backup_cleanups, vec![exact.clone()]);
    vfs.restore_undo_backup(exact.destination().path(), exact.tag())
        .expect("refusal must leave exact backup intact");
}

#[test]
fn startup_retries_one_pending_cleanup_and_records_success() {
    let directory = tempfile::tempdir().expect("tempdir");
    let journal_path = directory.path().join("queue.jsonl");
    let exact = ownership("startup-retry-tag");
    let lookalike = "/destination/.report.txt.quickthorn-undo-startup-retry-tag-copy";
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/destination")
            .file_with_content("/destination/report.txt", b"old bytes".to_vec())
            .file_with_content(lookalike, b"user bytes".to_vec())
            .build(),
    );
    vfs.stash_undo_backup(exact.destination().path(), exact.tag())
        .expect("stash exact backup");
    {
        let mut journal = Journal::open(&journal_path).expect("open journal");
        journal
            .record_backup_owned(&exact)
            .expect("record ownership");
        journal
            .record_backup_stashed(&exact)
            .expect("record stashed");
        journal
            .record_backup_cleanup_pending(&exact)
            .expect("record cleanup pending");
    }

    let journal = Journal::open(&journal_path).expect("reopen journal");
    let engine = Engine::open_with_provider_identity(
        Arc::clone(&vfs) as Arc<_>,
        ProviderIdentity::new("fake:cleanup-root"),
        journal,
        |_| {},
    )
    .expect("open engine and retry cleanup");

    assert!(engine.pending_backup_cleanups().is_empty());
    assert!(engine.backup_cleanup_failures().is_empty());
    assert!(matches!(
        vfs.restore_undo_backup(exact.destination().path(), exact.tag()),
        Err(VfsError::NotFound { .. })
    ));
    assert_eq!(
        vfs.read(&path(lookalike))
            .expect("open lookalike")
            .read_to_end()
            .expect("read lookalike"),
        b"user bytes"
    );

    drop(engine);
    let recovered = quickthorn_ops::replay(&journal_path).expect("replay startup cleanup");
    assert!(recovered.pending_backup_cleanups.is_empty());
    assert!(recovered.pending_backups.is_empty());
}

#[test]
fn startup_refuses_a_cleanup_whose_path_does_not_match_its_owned_backup() {
    let directory = tempfile::tempdir().expect("tempdir");
    let journal_path = directory.path().join("queue.jsonl");
    let exact = ownership("path-match-tag");
    let wrong = BackupOwnership::new(
        exact.source_job_id(),
        exact.item_index(),
        EffectPath::new(
            exact.destination().provider().clone(),
            path("/destination/different.txt"),
        ),
        exact.tag().clone(),
    );
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/destination")
            .file_with_content("/destination/report.txt", b"old bytes".to_vec())
            .build(),
    );
    vfs.stash_undo_backup(exact.destination().path(), exact.tag())
        .expect("stash exact backup");
    {
        let mut journal = Journal::open(&journal_path).expect("open journal");
        journal
            .record_backup_owned(&exact)
            .expect("record ownership");
        journal
            .record_backup_stashed(&exact)
            .expect("record stashed");
        journal
            .record_backup_cleanup_pending(&wrong)
            .expect("record mismatched cleanup");
    }

    let journal = Journal::open(&journal_path).expect("reopen journal");
    let engine = Engine::open_with_provider_identity(
        Arc::clone(&vfs) as Arc<_>,
        ProviderIdentity::new("fake:cleanup-root"),
        journal,
        |_| {},
    )
    .expect("open engine");

    assert_eq!(engine.pending_backup_cleanups(), vec![wrong.clone()]);
    let failures = engine.backup_cleanup_failures();
    assert_eq!(failures.len(), 1);
    assert!(failures[0].message().contains("does not match"));
    vfs.restore_undo_backup(exact.destination().path(), exact.tag())
        .expect("mismatch must preserve the exact owned backup");
}

#[test]
fn startup_refuses_a_cleanup_for_a_different_provider_identity() {
    let directory = tempfile::tempdir().expect("tempdir");
    let journal_path = directory.path().join("queue.jsonl");
    let exact = ownership("provider-match-tag");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/destination")
            .file_with_content("/destination/report.txt", b"old bytes".to_vec())
            .build(),
    );
    vfs.stash_undo_backup(exact.destination().path(), exact.tag())
        .expect("stash exact backup");
    {
        let mut journal = Journal::open(&journal_path).expect("open journal");
        journal
            .record_backup_owned(&exact)
            .expect("record ownership");
        journal
            .record_backup_stashed(&exact)
            .expect("record stashed");
        journal
            .record_backup_cleanup_pending(&exact)
            .expect("record cleanup pending");
    }

    let journal = Journal::open(&journal_path).expect("reopen journal");
    let engine = Engine::open_with_provider_identity(
        Arc::clone(&vfs) as Arc<_>,
        ProviderIdentity::new("fake:other-root"),
        journal,
        |_| {},
    )
    .expect("open engine");

    assert_eq!(engine.pending_backup_cleanups(), vec![exact.clone()]);
    let failures = engine.backup_cleanup_failures();
    assert_eq!(failures.len(), 1);
    assert!(failures[0]
        .message()
        .contains("does not match engine provider"));
    vfs.restore_undo_backup(exact.destination().path(), exact.tag())
        .expect("provider mismatch must preserve exact backup");
}

#[test]
fn startup_attempts_a_refused_pending_cleanup_once_and_keeps_it_visible() {
    let directory = tempfile::tempdir().expect("tempdir");
    let journal_path = directory.path().join("queue.jsonl");
    let exact = ownership("startup-refusal-tag");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/destination")
            .file_with_content("/destination/report.txt", b"old bytes".to_vec())
            .build(),
    );
    vfs.stash_undo_backup(exact.destination().path(), exact.tag())
        .expect("stash exact backup");
    vfs.schedule(
        FaultRule::fail(
            OpKind::DiscardUndoBackup,
            VfsError::Io {
                message: "startup cleanup refused".to_owned(),
            },
        )
        .on_path(exact.destination().path()),
    );
    {
        let mut journal = Journal::open(&journal_path).expect("open journal");
        journal
            .record_backup_owned(&exact)
            .expect("record ownership");
        journal
            .record_backup_stashed(&exact)
            .expect("record stashed");
        journal
            .record_backup_cleanup_pending(&exact)
            .expect("record cleanup pending");
    }

    let journal = Journal::open(&journal_path).expect("reopen journal");
    let engine = Engine::open_with_provider_identity(
        Arc::clone(&vfs) as Arc<_>,
        ProviderIdentity::new("fake:cleanup-root"),
        journal,
        |_| {},
    )
    .expect("open engine");

    assert_eq!(engine.pending_backup_cleanups(), vec![exact.clone()]);
    assert_eq!(engine.backup_cleanup_failures().len(), 1);
    let reports = vfs.fault_reports();
    assert_eq!(reports.len(), 1);
    assert_eq!((reports[0].calls_seen, reports[0].fired), (1, 1));
    let recovered = quickthorn_ops::replay(&journal_path).expect("replay refused startup cleanup");
    assert_eq!(recovered.pending_backup_cleanups, vec![exact]);
}

#[test]
fn crash_after_discard_before_completion_retries_idempotently() {
    let directory = tempfile::tempdir().expect("tempdir");
    let journal_path = directory.path().join("queue.jsonl");
    let exact = ownership("discarded-before-complete-tag");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/destination")
            .file_with_content("/destination/report.txt", b"old bytes".to_vec())
            .build(),
    );
    vfs.stash_undo_backup(exact.destination().path(), exact.tag())
        .expect("stash exact backup");
    let journal = {
        let mut journal = Journal::open(&journal_path).expect("open journal");
        journal
            .record_backup_owned(&exact)
            .expect("record ownership");
        journal
            .record_backup_stashed(&exact)
            .expect("record stashed");
        journal
    };
    let engine = Engine::open_with_provider_identity(
        Arc::clone(&vfs) as Arc<_>,
        ProviderIdentity::new("fake:cleanup-root"),
        journal,
        |_| {},
    )
    .expect("open engine");
    engine
        .schedule_backup_cleanup(exact.clone())
        .expect("perform cleanup");
    drop(engine);

    let text = std::fs::read_to_string(&journal_path).expect("read journal");
    let before_complete = text
        .lines()
        .take_while(|line| !line.contains("\"BackupCleanupComplete\""))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&journal_path, format!("{before_complete}\n"))
        .expect("simulate crash before completion record");
    let crashed = quickthorn_ops::replay(&journal_path).expect("replay crash boundary");
    assert_eq!(crashed.pending_backup_cleanups, vec![exact.clone()]);

    let journal = Journal::open(&journal_path).expect("reopen journal");
    let reopened = Engine::open_with_provider_identity(
        Arc::clone(&vfs) as Arc<_>,
        ProviderIdentity::new("fake:cleanup-root"),
        journal,
        |_| {},
    )
    .expect("retry idempotent cleanup");
    assert!(reopened.pending_backup_cleanups().is_empty());
    assert!(reopened.backup_cleanup_failures().is_empty());
    drop(reopened);

    let recovered = quickthorn_ops::replay(&journal_path).expect("replay completed retry");
    assert!(recovered.pending_backup_cleanups.is_empty());
    assert!(recovered.pending_backups.is_empty());
}

// Strong local undo (stash / mutation proofs) needs Linux or Windows NTFS; see
// `LocalProvider::strong_path_geometry`.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn local_cleanup_removes_the_exact_hidden_backup_and_preserves_a_public_lookalike() {
    let queue_directory = tempfile::tempdir().expect("queue tempdir");
    let root = tempfile::tempdir().expect("provider tempdir");
    let journal_path = queue_directory.path().join("queue.jsonl");
    let lookalike_name = ".quickthorn-undo-v1.user-lookalike";
    std::fs::write(root.path().join("report.txt"), b"old local bytes").expect("write destination");
    std::fs::write(root.path().join(lookalike_name), b"user lookalike bytes")
        .expect("write lookalike");
    let mut mounts = MountTable::new();
    mounts.mount(
        path("/local"),
        Arc::new(LocalProvider::new(root.path().to_path_buf())),
    );
    let provider = MountedProvider::new(mounts).as_provider();
    let provider_identity = ProviderIdentity::new(
        provider
            .stable_undo_identity()
            .expect("mounted Linux local provider has a stable identity"),
    );
    let exact = BackupOwnership::new(
        quickthorn_api::JobId::new(92),
        0,
        EffectPath::new(provider_identity.clone(), path("/local/report.txt")),
        UndoBackupTag::new("local-cleanup-exact-tag").expect("valid tag"),
    );
    provider
        .stash_undo_backup(exact.destination().path(), exact.tag())
        .expect("stash local backup");
    let journal = {
        let mut journal = Journal::open(&journal_path).expect("open journal");
        journal
            .record_backup_owned(&exact)
            .expect("record ownership");
        journal
            .record_backup_stashed(&exact)
            .expect("record stashed");
        journal
    };
    let engine = Engine::open_with_provider_identity(
        Arc::clone(&provider),
        provider_identity,
        journal,
        |_| {},
    )
    .expect("open local engine");

    engine
        .schedule_backup_cleanup(exact.clone())
        .expect("cleanup local backup");

    assert!(matches!(
        provider.restore_undo_backup(exact.destination().path(), exact.tag()),
        Err(VfsError::NotFound { .. })
    ));
    assert_eq!(
        std::fs::read(root.path().join(lookalike_name)).expect("read lookalike"),
        b"user lookalike bytes"
    );
}
