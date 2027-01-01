#![allow(clippy::expect_used)]
// Linux/Windows-only tests use some imports; they idle elsewhere.
#![cfg_attr(not(any(target_os = "linux", windows)), allow(unused_imports))]

use quickthorn_api::JobId;
use quickthorn_ops::{
    execute_reverse_item, plan_reversal, preflight_reverse_plan, BackupOwnership, EffectPath,
    ProviderIdentity, RelocationIdentity, ReverseExecutionMode, ReverseItemOutcome,
    ReversePlanItem, ReversePreflightError, ReverseRefusal, UndoEffect, UndoOrigin, UndoReceipt,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{
    DeleteMode, LocalProvider, MutationProof, UndoBackupTag, VPath, VfsError, VfsProvider,
    WriteOptions,
};

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("valid test path")
}

fn provider_identity() -> ProviderIdentity {
    ProviderIdentity::new("fake:replacement-reversal")
}

fn ownership(job: u64, item: usize, target: EffectPath, tag: UndoBackupTag) -> BackupOwnership {
    BackupOwnership::new(JobId::new(job), item, target, tag)
}

fn write(provider: &dyn VfsProvider, target: &VPath, bytes: &[u8]) {
    let mut writer = provider
        .write(target, WriteOptions::default())
        .expect("open writer");
    writer.write_all(bytes).expect("write bytes");
    writer.finish().expect("publish bytes");
}

fn read(provider: &dyn VfsProvider, target: &VPath) -> Vec<u8> {
    let mut reader = provider.read(target).expect("open reader");
    reader.read_to_end().expect("read bytes")
}

fn replacement_fixture() -> (FakeVfs, UndoReceipt, UndoBackupTag) {
    let vfs = FakeVfs::builder()
        .file_with_content("/target", b"old bytes".to_vec())
        .build();
    let tag = UndoBackupTag::new("owned-prior").expect("valid backup tag");
    vfs.stash_undo_backup(&path("/target"), &tag)
        .expect("stash old bytes");
    write(&vfs, &path("/target"), b"published bytes");
    let proof = vfs
        .capture_mutation_proof(&path("/target"))
        .expect("capture result proof");
    let receipt = UndoReceipt::new(
        JobId::new(91),
        UndoOrigin::Copy,
        101,
        vec![UndoEffect::Replaced {
            target: EffectPath::new(provider_identity(), path("/target")),
            backup: ownership(
                91,
                0,
                EffectPath::new(provider_identity(), path("/target")),
                tag.clone(),
            ),
            proof,
        }],
    );
    (vfs, receipt, tag)
}

#[test]
fn replacement_plan_keeps_exact_prior_backup_and_has_a_distinct_rollback_tag() {
    let (_vfs, receipt, prior_tag) = replacement_fixture();

    let plan = plan_reversal(&receipt).expect("plan replacement reversal");

    assert!(matches!(
        &plan.items()[0],
        ReversePlanItem::RestoreReplaced { target, backup, rollback_tag, .. }
            if target.path() == &path("/target")
                && backup.tag() == &prior_tag
                && rollback_tag.as_str() == "ur-5b-65-0"
                && rollback_tag != backup.tag()
    ));
}

#[test]
fn exact_backup_restore_replaces_the_unchanged_result_and_consumes_only_its_tag() {
    let (vfs, receipt, prior_tag) = replacement_fixture();
    let lookalike = UndoBackupTag::new("owned-prior-lookalike").expect("lookalike tag");
    let lookalike_path = path("/lookalike");
    write(&vfs, &lookalike_path, b"lookalike bytes");
    vfs.stash_undo_backup(&lookalike_path, &lookalike)
        .expect("stash lookalike");
    let plan = plan_reversal(&receipt).expect("plan replacement reversal");

    preflight_reverse_plan(&plan, &provider_identity(), &vfs).expect("replacement preflight");
    assert_eq!(
        execute_reverse_item(
            &plan.items()[0],
            &provider_identity(),
            &vfs,
            ReverseExecutionMode::Fresh,
        ),
        ReverseItemOutcome::ReplacementRestored
    );
    assert_eq!(read(&vfs, &path("/target")), b"old bytes");
    assert!(vfs
        .restore_undo_backup(&path("/target"), &prior_tag)
        .is_err());
    vfs.restore_undo_backup(&lookalike_path, &lookalike)
        .expect("lookalike backup remains exact");
    assert_eq!(read(&vfs, &lookalike_path), b"lookalike bytes");
}

#[test]
fn changed_published_result_refuses_in_preflight_and_at_the_guard_boundary() {
    let (vfs, receipt, _prior_tag) = replacement_fixture();
    let plan = plan_reversal(&receipt).expect("plan replacement reversal");
    write(&vfs, &path("/target"), b"changed later");

    assert_eq!(
        preflight_reverse_plan(&plan, &provider_identity(), &vfs),
        Err(ReversePreflightError::Refused {
            item_index: 0,
            reason: ReverseRefusal::Stale,
        })
    );
    assert_eq!(
        execute_reverse_item(
            &plan.items()[0],
            &provider_identity(),
            &vfs,
            ReverseExecutionMode::Fresh,
        ),
        ReverseItemOutcome::Refused(ReverseRefusal::Stale)
    );
    assert_eq!(read(&vfs, &path("/target")), b"changed later");
}

#[test]
fn move_overwrite_reverses_relocation_before_restoring_the_old_destination() {
    let vfs = FakeVfs::builder()
        .file_with_content("/destination", b"old destination".to_vec())
        .file_with_content("/source", b"moved source".to_vec())
        .build();
    let backup = UndoBackupTag::new("move-prior-destination").expect("valid tag");
    vfs.stash_undo_backup(&path("/destination"), &backup)
        .expect("stash old destination");
    let identity = vfs
        .capture_relocation_identity(&path("/source"))
        .expect("capture source identity");
    vfs.rename(
        &path("/source"),
        &path("/destination"),
        quickthorn_vfs::RenameOptions::default(),
    )
    .expect("publish move");
    let proof = vfs
        .capture_mutation_proof(&path("/destination"))
        .expect("capture moved result proof");
    let receipt = UndoReceipt::new(
        JobId::new(92),
        UndoOrigin::Move,
        102,
        vec![
            UndoEffect::Replaced {
                target: EffectPath::new(provider_identity(), path("/destination")),
                backup: ownership(
                    92,
                    0,
                    EffectPath::new(provider_identity(), path("/destination")),
                    backup,
                ),
                proof,
            },
            UndoEffect::Relocated {
                from: EffectPath::new(provider_identity(), path("/source")),
                to: EffectPath::new(provider_identity(), path("/destination")),
                identity: RelocationIdentity::new(identity).expect("valid identity"),
            },
        ],
    );
    let plan = plan_reversal(&receipt).expect("plan move overwrite reversal");

    write(&vfs, &path("/destination"), b"moved source edited later");

    preflight_reverse_plan(&plan, &provider_identity(), &vfs).expect("whole-plan preflight");
    assert_eq!(
        execute_reverse_item(
            &plan.items()[0],
            &provider_identity(),
            &vfs,
            ReverseExecutionMode::Fresh,
        ),
        ReverseItemOutcome::Relocated
    );
    assert_eq!(read(&vfs, &path("/source")), b"moved source edited later");
    assert!(vfs.metadata(&path("/destination")).is_err());

    // This is the crash/checkpoint boundary: the relocation is durable, so
    // the remaining restore must not require its result proof at the now-vacant path.
    assert_eq!(
        execute_reverse_item(
            &plan.items()[1],
            &provider_identity(),
            &vfs,
            ReverseExecutionMode::Fresh,
        ),
        ReverseItemOutcome::ReplacementRestored
    );
    assert_eq!(read(&vfs, &path("/destination")), b"old destination");
    assert_eq!(read(&vfs, &path("/source")), b"moved source edited later");
}

#[test]
fn move_overwrite_directory_carries_later_nested_edits_back_before_restore() {
    let vfs = FakeVfs::builder()
        .dir("/destination")
        .file_with_content("/destination/prior.txt", b"old destination tree".to_vec())
        .dir("/source")
        .file_with_content("/source/child.txt", b"initial child".to_vec())
        .build();
    let tag = UndoBackupTag::new("move-directory-prior").expect("valid tag");
    vfs.stash_undo_backup(&path("/destination"), &tag)
        .expect("stash old destination tree");
    let identity = vfs
        .capture_relocation_identity(&path("/source"))
        .expect("capture source directory identity");
    vfs.rename(
        &path("/source"),
        &path("/destination"),
        quickthorn_vfs::RenameOptions::default(),
    )
    .expect("publish directory move");
    let proof = vfs
        .capture_mutation_proof(&path("/destination"))
        .expect("capture original publication proof");
    write(
        &vfs,
        &path("/destination/child.txt"),
        b"child edited after move",
    );
    write(&vfs, &path("/destination/later.txt"), b"new nested child");
    let target = EffectPath::new(provider_identity(), path("/destination"));
    let receipt = UndoReceipt::new(
        JobId::new(95),
        UndoOrigin::Move,
        105,
        vec![
            UndoEffect::Replaced {
                target: target.clone(),
                backup: ownership(95, 0, target, tag),
                proof,
            },
            UndoEffect::Relocated {
                from: EffectPath::new(provider_identity(), path("/source")),
                to: EffectPath::new(provider_identity(), path("/destination")),
                identity: RelocationIdentity::new(identity).expect("valid identity"),
            },
        ],
    );
    let plan = plan_reversal(&receipt).expect("plan directory move overwrite");

    preflight_reverse_plan(&plan, &provider_identity(), &vfs).expect("edited tree preflight");
    assert_eq!(
        execute_reverse_item(
            &plan.items()[0],
            &provider_identity(),
            &vfs,
            ReverseExecutionMode::Fresh,
        ),
        ReverseItemOutcome::Relocated
    );
    assert_eq!(
        execute_reverse_item(
            &plan.items()[1],
            &provider_identity(),
            &vfs,
            ReverseExecutionMode::Fresh,
        ),
        ReverseItemOutcome::ReplacementRestored
    );
    assert_eq!(
        read(&vfs, &path("/source/child.txt")),
        b"child edited after move"
    );
    assert_eq!(read(&vfs, &path("/source/later.txt")), b"new nested child");
    assert_eq!(
        read(&vfs, &path("/destination/prior.txt")),
        b"old destination tree"
    );
}

// Strong local undo (stash / mutation proofs) needs Linux or Windows NTFS; see
// `LocalProvider::strong_path_geometry`.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn local_guarded_replacement_restore_returns_exact_prior_bytes() {
    let root = tempfile::tempdir().expect("local root");
    std::fs::write(root.path().join("target"), b"old local bytes").expect("seed old file");
    let provider = LocalProvider::new(root.path().to_path_buf());
    let tag = UndoBackupTag::new("local-prior").expect("valid tag");
    provider
        .stash_undo_backup(&path("/target"), &tag)
        .expect("stash local prior bytes");
    write(&provider, &path("/target"), b"new local bytes");
    let proof = provider
        .capture_mutation_proof(&path("/target"))
        .expect("capture local result proof");
    let local_identity = ProviderIdentity::new("local:replacement-reversal");
    let receipt = UndoReceipt::new(
        JobId::new(93),
        UndoOrigin::Copy,
        103,
        vec![UndoEffect::Replaced {
            target: EffectPath::new(local_identity.clone(), path("/target")),
            backup: ownership(
                93,
                0,
                EffectPath::new(local_identity.clone(), path("/target")),
                tag,
            ),
            proof,
        }],
    );
    let plan = plan_reversal(&receipt).expect("plan local replacement");

    preflight_reverse_plan(&plan, &local_identity, &provider).expect("local preflight");
    assert_eq!(
        execute_reverse_item(
            &plan.items()[0],
            &local_identity,
            &provider,
            ReverseExecutionMode::Fresh,
        ),
        ReverseItemOutcome::ReplacementRestored
    );
    assert_eq!(read(&provider, &path("/target")), b"old local bytes");
}

#[test]
fn guarded_restore_rolls_the_current_result_back_when_old_publication_fails_early() {
    let (vfs, receipt, prior_tag) = replacement_fixture();
    vfs.schedule(
        FaultRule::fail(
            OpKind::RestoreBackupAfterStash,
            VfsError::Io {
                message: "injected after current stash".to_owned(),
            },
        )
        .on_path(&path("/target")),
    );
    let plan = plan_reversal(&receipt).expect("plan replacement reversal");

    assert!(matches!(
        execute_reverse_item(
            &plan.items()[0],
            &provider_identity(),
            &vfs,
            ReverseExecutionMode::Fresh,
        ),
        ReverseItemOutcome::Failed(VfsError::Io { .. })
    ));
    assert_eq!(read(&vfs, &path("/target")), b"published bytes");
    vfs.delete(&path("/target"), DeleteMode::Single)
        .expect("vacate target");
    vfs.restore_undo_backup(&path("/target"), &prior_tag)
        .expect("exact prior backup remains");
    assert_eq!(read(&vfs, &path("/target")), b"old bytes");
}

#[test]
fn failure_after_old_publication_keeps_current_result_under_the_exact_rollback_tag() {
    let (vfs, receipt, _prior_tag) = replacement_fixture();
    vfs.schedule(
        FaultRule::fail(
            OpKind::RestoreBackupAfterPublish,
            VfsError::Io {
                message: "injected after old publication".to_owned(),
            },
        )
        .on_path(&path("/target")),
    );
    let plan = plan_reversal(&receipt).expect("plan replacement reversal");
    let ReversePlanItem::RestoreReplaced { rollback_tag, .. } = &plan.items()[0] else {
        panic!("expected replacement restore item");
    };

    assert!(matches!(
        execute_reverse_item(
            &plan.items()[0],
            &provider_identity(),
            &vfs,
            ReverseExecutionMode::Fresh,
        ),
        ReverseItemOutcome::Failed(VfsError::Io { .. })
    ));
    assert_eq!(read(&vfs, &path("/target")), b"old bytes");
    vfs.delete(&path("/target"), DeleteMode::Single)
        .expect("vacate target");
    vfs.restore_undo_backup(&path("/target"), rollback_tag)
        .expect("exact current-result recovery remains");
    assert_eq!(read(&vfs, &path("/target")), b"published bytes");
}

#[test]
fn guarded_restore_replaces_a_matching_directory_tree_without_touching_other_entries() {
    let vfs = FakeVfs::builder()
        .dir("/target")
        .file_with_content("/target/prior.txt", b"prior tree".to_vec())
        .file_with_content("/unrelated.txt", b"keep me".to_vec())
        .build();
    let backup = UndoBackupTag::new("directory-prior").expect("valid tag");
    vfs.stash_undo_backup(&path("/target"), &backup)
        .expect("stash prior tree");
    vfs.mkdir(&path("/target"))
        .expect("publish replacement directory");
    write(&vfs, &path("/target/current.txt"), b"current tree");
    let proof = vfs
        .capture_mutation_proof(&path("/target"))
        .expect("capture directory proof");
    let receipt = UndoReceipt::new(
        JobId::new(94),
        UndoOrigin::Copy,
        104,
        vec![UndoEffect::Replaced {
            target: EffectPath::new(provider_identity(), path("/target")),
            backup: ownership(
                94,
                0,
                EffectPath::new(provider_identity(), path("/target")),
                backup,
            ),
            proof,
        }],
    );
    let plan = plan_reversal(&receipt).expect("plan directory replacement");

    assert_eq!(
        execute_reverse_item(
            &plan.items()[0],
            &provider_identity(),
            &vfs,
            ReverseExecutionMode::Fresh,
        ),
        ReverseItemOutcome::ReplacementRestored
    );
    assert_eq!(read(&vfs, &path("/target/prior.txt")), b"prior tree");
    assert!(vfs.metadata(&path("/target/current.txt")).is_err());
    assert_eq!(read(&vfs, &path("/unrelated.txt")), b"keep me");
}

#[test]
fn missing_exact_backup_and_provider_mismatch_refuse_without_changing_the_result() {
    let (vfs, receipt, prior_tag) = replacement_fixture();
    let plan = plan_reversal(&receipt).expect("plan replacement reversal");
    vfs.discard_undo_backup(&path("/target"), &prior_tag)
        .expect("remove exact backup");

    assert_eq!(
        preflight_reverse_plan(&plan, &provider_identity(), &vfs),
        Err(ReversePreflightError::Refused {
            item_index: 0,
            reason: ReverseRefusal::BackupMissing,
        })
    );
    assert_eq!(
        execute_reverse_item(
            &plan.items()[0],
            &provider_identity(),
            &vfs,
            ReverseExecutionMode::Fresh,
        ),
        ReverseItemOutcome::Refused(ReverseRefusal::BackupMissing)
    );
    assert_eq!(read(&vfs, &path("/target")), b"published bytes");
    assert_eq!(
        execute_reverse_item(
            &plan.items()[0],
            &ProviderIdentity::new("fake:wrong-provider"),
            &vfs,
            ReverseExecutionMode::Fresh,
        ),
        ReverseItemOutcome::Refused(ReverseRefusal::ProviderIdentityMismatch)
    );
    assert_eq!(read(&vfs, &path("/target")), b"published bytes");
}

/// The undo of a move over an old file does two steps. If the computer stops
/// after both and before they are recorded, both are asked for again.
// Undo needs file identities that macOS does not give yet.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn an_overwriting_move_put_back_before_a_crash_is_recognised() {
    let root = tempfile::tempdir().expect("folder");
    let read = |name: &str| std::fs::read_to_string(root.path().join(name)).expect("file");
    std::fs::write(root.path().join("destination"), "old").expect("old");
    std::fs::write(root.path().join("source"), "new").expect("new");
    let provider = LocalProvider::new(root.path().to_path_buf());
    let tag = UndoBackupTag::new("j96-i0").expect("valid tag");
    provider
        .stash_undo_backup(&path("/destination"), &tag)
        .expect("set the old file aside");
    let moved = provider
        .rename_with_undo_facts(
            &path("/source"),
            &path("/destination"),
            quickthorn_vfs::RenameOptions::default(),
        )
        .expect("move");
    let target = EffectPath::new(provider_identity(), path("/destination"));
    let receipt = UndoReceipt::new(
        JobId::new(96),
        UndoOrigin::Move,
        106,
        vec![
            UndoEffect::Replaced {
                target: target.clone(),
                backup: ownership(96, 0, target.clone(), tag),
                proof: MutationProof::new(0, [0; MutationProof::TOKEN_LEN]),
            },
            UndoEffect::Relocated {
                from: EffectPath::new(provider_identity(), path("/source")),
                to: target,
                identity: RelocationIdentity::new(moved.identity.expect("identity"))
                    .expect("valid identity"),
            },
        ],
    );
    let plan = plan_reversal(&receipt).expect("plan");
    let run = |mode| {
        plan.items()
            .iter()
            .map(|item| execute_reverse_item(item, &provider_identity(), &provider, mode))
            .collect::<Vec<_>>()
    };
    let fresh = run(ReverseExecutionMode::Fresh);
    assert_eq!(
        fresh,
        [
            ReverseItemOutcome::Relocated,
            ReverseItemOutcome::ReplacementRestored
        ]
    );
    assert_eq!(
        run(ReverseExecutionMode::RecoveredUncertain),
        [
            ReverseItemOutcome::AlreadyRelocated,
            ReverseItemOutcome::AlreadyRestored
        ]
    );
    assert_eq!(
        (read("source"), read("destination")),
        ("new".into(), "old".into())
    );
}
