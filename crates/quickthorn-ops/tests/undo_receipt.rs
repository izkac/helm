#![allow(clippy::expect_used, clippy::panic)]

use std::fs;

use quickthorn_api::JobId;
use quickthorn_ops::{
    BackupOwnership, EffectPath, PreservedTargetGuard, ProviderIdentity, RelocationIdentity,
    UndoEffect, UndoOrigin, UndoReceipt, UndoUnavailable, MAX_RELOCATION_IDENTITY_BYTES,
    RELOCATION_IDENTITY_VERSION, UNDO_EFFECT_VERSION,
};
use quickthorn_platform::trash::{FakeTrash, Trash, TrashMoveOutcome, TrashReceipt};
use quickthorn_vfs::{MutationProof, UndoBackupTag, VPath};

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("valid test path")
}

fn location(provider: &str, value: &str) -> EffectPath {
    EffectPath::new(ProviderIdentity::new(provider), path(value))
}

fn proof(seed: u8) -> MutationProof {
    MutationProof::new(seed, [seed; MutationProof::TOKEN_LEN])
}

fn relocation_identity(value: &str) -> RelocationIdentity {
    RelocationIdentity::new(value).expect("valid relocation identity")
}

fn round_trip(effect: UndoEffect) {
    let encoded = serde_json::to_value(&effect).expect("serialize effect");
    assert_eq!(encoded["version"], UNDO_EFFECT_VERSION);
    let decoded: UndoEffect = serde_json::from_value(encoded).expect("deserialize effect");
    assert_eq!(decoded, effect);
}

fn trash_receipt() -> TrashReceipt {
    let directory = tempfile::tempdir().expect("temporary directory");
    let original = directory.path().join("trashed.txt");
    fs::write(&original, b"receipt model fixture").expect("write fixture");
    match FakeTrash::new()
        .move_to_trash(&original)
        .expect("trash fixture")
    {
        TrashMoveOutcome::Restorable(receipt) => receipt,
        TrashMoveOutcome::MovedWithoutReceipt { reason } => {
            panic!("fake trash should return a receipt: {reason}")
        }
    }
}

#[test]
fn created_effect_round_trips_with_exact_provider_path_and_proof() {
    round_trip(UndoEffect::Created {
        target: location("local:workspace", "/output/report.txt"),
        proof: proof(1),
    });
}

#[test]
fn relocated_effect_round_trips_both_exact_provider_paths() {
    round_trip(UndoEffect::Relocated {
        from: location("sftp:source", "/incoming/report.txt"),
        to: location("sftp:archive", "/done/report.txt"),
        identity: relocation_identity("sftp-entry:8091"),
    });
}

#[test]
fn relocation_identity_is_bounded_and_rejects_future_versions() {
    let identity = relocation_identity("provider-entry:42");
    let encoded = serde_json::to_value(&identity).expect("serialize relocation identity");
    assert_eq!(encoded["version"], RELOCATION_IDENTITY_VERSION);
    assert_eq!(encoded["token"], "provider-entry:42");

    let mut future = encoded;
    future["version"] = serde_json::Value::from(RELOCATION_IDENTITY_VERSION + 1);
    let error = serde_json::from_value::<RelocationIdentity>(future)
        .expect_err("future relocation identity version must fail closed");
    assert!(error.to_string().contains("relocation identity version"));

    let too_long = "x".repeat(MAX_RELOCATION_IDENTITY_BYTES + 1);
    assert!(RelocationIdentity::new(too_long).is_err());
}

#[test]
fn replaced_effect_round_trips_exact_backup_tag_and_result_proof() {
    let target = location("archive:project", "/bundle.zip");
    round_trip(UndoEffect::Replaced {
        target: target.clone(),
        backup: BackupOwnership::new(
            JobId::new(42),
            7,
            target,
            UndoBackupTag::new("job-42-item-7").expect("valid backup tag"),
        ),
        proof: proof(2),
    });
}

#[test]
fn trashed_effect_round_trips_portable_platform_receipt() {
    round_trip(UndoEffect::Trashed {
        original: location("local:workspace", "/documents/trashed.txt"),
        receipt: trash_receipt(),
    });
}

#[test]
fn cross_volume_move_effects_and_preserved_guards_round_trip() {
    let to = location("local:workspace", "/vol_b/report.txt");
    let backup = BackupOwnership::new(
        JobId::new(55),
        1,
        to.clone(),
        UndoBackupTag::new("job-55-item-1").expect("valid backup tag"),
    );
    round_trip(UndoEffect::MovedCrossVolume {
        from: location("local:workspace", "/vol_a/report.txt"),
        to: to.clone(),
        proof: proof(7),
        backup: Some(backup),
    });
    round_trip(UndoEffect::MovedCrossVolumeDir {
        from: location("local:workspace", "/vol_a/folder"),
        to: location("local:workspace", "/vol_b/folder"),
        created_proof: Some(proof(8)),
    });
    let receipt = UndoReceipt::new(
        JobId::new(56),
        UndoOrigin::Trash,
        56,
        vec![UndoEffect::Trashed {
            original: to.clone(),
            receipt: trash_receipt(),
        }],
    )
    .with_preserved_targets(vec![PreservedTargetGuard {
        target: to,
        prior_proof: proof(9),
        content_digest: [0xAB; 32],
        relocation_identity: Some(relocation_identity("ntfs:vol:1234")),
    }]);
    let encoded = serde_json::to_value(&receipt).expect("serialize receipt with guard");
    let decoded: UndoReceipt =
        serde_json::from_value(encoded).expect("deserialize receipt with guard");
    assert_eq!(decoded, receipt);
}

#[test]
fn receipt_metadata_and_origin_round_trip() {
    let receipt = UndoReceipt::new(
        JobId::new(42),
        UndoOrigin::MultiRename,
        91,
        vec![UndoEffect::Created {
            target: location("local:workspace", "/renamed.txt"),
            proof: proof(3),
        }],
    );

    assert_eq!(receipt.origin().operation_label(), "multi-rename");
    let encoded = serde_json::to_value(&receipt).expect("serialize receipt");
    assert_eq!(encoded["version"], 1);
    let decoded: UndoReceipt =
        serde_json::from_value(encoded).expect("deserialize current receipt");

    assert_eq!(decoded, receipt);
    assert_eq!(decoded.source_job_id(), JobId::new(42));
    assert_eq!(decoded.submission_sequence(), 91);
    assert_eq!(decoded.origin(), UndoOrigin::MultiRename);
}

#[test]
fn every_origin_has_a_stable_operation_label() {
    assert_eq!(UndoOrigin::Copy.operation_label(), "copy");
    assert_eq!(UndoOrigin::Move.operation_label(), "move");
    assert_eq!(UndoOrigin::Rename.operation_label(), "rename");
    assert_eq!(UndoOrigin::MultiRename.operation_label(), "multi-rename");
    assert_eq!(UndoOrigin::CreateFile.operation_label(), "create-file");
    assert_eq!(UndoOrigin::Mkdir.operation_label(), "mkdir");
    assert_eq!(UndoOrigin::Pack.operation_label(), "pack");
    assert_eq!(UndoOrigin::Trash.operation_label(), "trash");
    assert_eq!(
        UndoOrigin::PermanentDelete.operation_label(),
        "permanent-delete"
    );
}

#[test]
fn permanent_delete_unavailable_descriptor_round_trips() {
    let unavailable = UndoUnavailable::new(
        JobId::new(17),
        UndoOrigin::PermanentDelete,
        23,
        "permanent delete has no inverse",
    );
    let encoded = serde_json::to_vec(&unavailable).expect("serialize unavailable descriptor");
    let decoded: UndoUnavailable =
        serde_json::from_slice(&encoded).expect("deserialize unavailable descriptor");

    assert_eq!(decoded, unavailable);
    assert_eq!(decoded.origin(), UndoOrigin::PermanentDelete);
    assert_eq!(decoded.origin().operation_label(), "permanent-delete");
}

#[test]
fn receipt_and_effect_versions_fail_closed_independently() {
    let receipt = UndoReceipt::new(
        JobId::new(7),
        UndoOrigin::Copy,
        8,
        vec![UndoEffect::Created {
            target: location("local:workspace", "/child"),
            proof: proof(4),
        }],
    );
    let current = serde_json::to_value(receipt).expect("serialize receipt");

    let mut future_receipt = current.clone();
    future_receipt["version"] = serde_json::Value::from(2_u64);
    let receipt_error = serde_json::from_value::<UndoReceipt>(future_receipt)
        .expect_err("unknown receipt version must be rejected");
    assert!(
        receipt_error
            .to_string()
            .contains("unsupported undo receipt version"),
        "unexpected receipt error: {receipt_error}"
    );

    let mut future_effect = current;
    future_effect["effects"][0]["version"] =
        serde_json::Value::from(u64::from(UNDO_EFFECT_VERSION) + 1);
    let effect_error = serde_json::from_value::<UndoReceipt>(future_effect)
        .expect_err("unknown effect version must be rejected");
    assert!(
        effect_error
            .to_string()
            .contains("unsupported undo effect version"),
        "unexpected effect error: {effect_error}"
    );
}

#[test]
fn reverse_plan_unwinds_successful_effects_in_recorded_reverse_order() {
    let parent = UndoEffect::Created {
        target: location("local:workspace", "/tree"),
        proof: proof(5),
    };
    let child = UndoEffect::Created {
        target: location("local:workspace", "/tree/child.txt"),
        proof: proof(6),
    };
    let moved = UndoEffect::Relocated {
        from: location("local:workspace", "/before.txt"),
        to: location("local:workspace", "/after.txt"),
        identity: relocation_identity("local-entry:before-after"),
    };
    let receipt = UndoReceipt::new(
        JobId::new(9),
        UndoOrigin::Copy,
        10,
        vec![parent.clone(), child.clone(), moved.clone()],
    );

    assert_eq!(
        receipt.reverse_effects().cloned().collect::<Vec<_>>(),
        vec![moved, child, parent],
        "the child recorded after its parent must be planned before the parent"
    );
}
