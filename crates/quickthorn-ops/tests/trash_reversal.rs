#![allow(clippy::expect_used, clippy::panic)]

use quickthorn_api::JobId;
use quickthorn_ops::{
    execute_reverse_item_with_trash, plan_reversal, preflight_reverse_plan_with_trash, EffectPath,
    ProviderIdentity, ReverseExecutionMode, ReverseItemOutcome, ReversePlanItem,
    ReversePreflightError, ReverseRefusal, UndoEffect, UndoOrigin, UndoReceipt,
};
use quickthorn_platform::trash::{FakeTrash, Trash, TrashMoveOutcome};
use quickthorn_vfs::{LocalProvider, VPath};

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("valid test path")
}

fn provider_identity() -> ProviderIdentity {
    ProviderIdentity::new("local:trash-reversal")
}

fn exact_receipt(
    trash: &FakeTrash,
    os_path: &std::path::Path,
) -> quickthorn_platform::trash::TrashReceipt {
    match trash.move_to_trash(os_path).expect("trash fixture") {
        TrashMoveOutcome::Restorable(receipt) => receipt,
        TrashMoveOutcome::MovedWithoutReceipt { reason } => {
            panic!("expected exact receipt: {reason}")
        }
    }
}

fn receipt_with_effect(
    logical_path: &str,
    receipt: quickthorn_platform::trash::TrashReceipt,
) -> UndoReceipt {
    UndoReceipt::new(
        JobId::new(111),
        UndoOrigin::Trash,
        211,
        vec![UndoEffect::Trashed {
            original: EffectPath::new(provider_identity(), path(logical_path)),
            receipt,
        }],
    )
}

#[test]
fn exact_trash_receipt_plans_and_restores_through_the_trash_port() {
    let dir = tempfile::tempdir().expect("root");
    // LocalProvider speaks canonical OS paths (`\\?\C:\...` on Windows).
    let root = dir.path().canonicalize().expect("canonical root");
    let os_path = root.join("item.txt");
    std::fs::write(&os_path, b"trashed bytes").expect("seed item");
    let provider = LocalProvider::new(root.clone());
    let trash = FakeTrash::new();
    let receipt = receipt_with_effect("/item.txt", exact_receipt(&trash, &os_path));

    let plan = plan_reversal(&receipt).expect("plan trash reversal");
    assert!(matches!(
        &plan.items()[0],
        ReversePlanItem::RestoreTrashed { original, .. }
            if original.path() == &path("/item.txt")
    ));
    preflight_reverse_plan_with_trash(&plan, &provider_identity(), &provider, &trash)
        .expect("trash preflight");
    assert_eq!(
        execute_reverse_item_with_trash(
            &plan.items()[0],
            &provider_identity(),
            &provider,
            &trash,
            ReverseExecutionMode::Fresh,
        ),
        ReverseItemOutcome::TrashRestored
    );
    assert_eq!(
        std::fs::read(&os_path).expect("read restored"),
        b"trashed bytes"
    );
}

#[test]
fn occupied_original_passes_preflight_then_is_still_refused_at_restore_boundary() {
    let dir = tempfile::tempdir().expect("root");
    // LocalProvider speaks canonical OS paths (`\\?\C:\...` on Windows).
    let root = dir.path().canonicalize().expect("canonical root");
    let os_path = root.join("race.txt");
    std::fs::write(&os_path, b"trashed bytes").expect("seed item");
    let provider = LocalProvider::new(root.clone());
    let trash = FakeTrash::new();
    let receipt = receipt_with_effect("/race.txt", exact_receipt(&trash, &os_path));
    let plan = plan_reversal(&receipt).expect("plan trash reversal");
    preflight_reverse_plan_with_trash(&plan, &provider_identity(), &provider, &trash)
        .expect("preflight before race");
    std::fs::write(&os_path, b"new occupant").expect("inject occupant");

    assert_eq!(
        execute_reverse_item_with_trash(
            &plan.items()[0],
            &provider_identity(),
            &provider,
            &trash,
            ReverseExecutionMode::Fresh,
        ),
        ReverseItemOutcome::Refused(ReverseRefusal::DestinationOccupied)
    );
    assert_eq!(
        std::fs::read(&os_path).expect("read occupant"),
        b"new occupant"
    );
}

#[test]
fn exact_twin_receipt_restores_only_its_item_and_fresh_spent_receipt_is_stale() {
    let dir = tempfile::tempdir().expect("root");
    // LocalProvider speaks canonical OS paths (`\\?\C:\...` on Windows).
    let root = dir.path().canonicalize().expect("canonical root");
    let os_path = root.join("twin.txt");
    let provider = LocalProvider::new(root.clone());
    let trash = FakeTrash::new();
    std::fs::write(&os_path, b"first twin").expect("seed first");
    let first = exact_receipt(&trash, &os_path);
    std::fs::write(&os_path, b"second twin").expect("seed second");
    let second = exact_receipt(&trash, &os_path);
    let first_plan =
        plan_reversal(&receipt_with_effect("/twin.txt", first)).expect("plan first twin");

    assert_eq!(
        execute_reverse_item_with_trash(
            &first_plan.items()[0],
            &provider_identity(),
            &provider,
            &trash,
            ReverseExecutionMode::Fresh,
        ),
        ReverseItemOutcome::TrashRestored
    );
    assert_eq!(std::fs::read(&os_path).expect("read first"), b"first twin");
    std::fs::remove_file(&os_path).expect("free original");
    let second_plan =
        plan_reversal(&receipt_with_effect("/twin.txt", second)).expect("plan second twin");
    assert_eq!(
        execute_reverse_item_with_trash(
            &second_plan.items()[0],
            &provider_identity(),
            &provider,
            &trash,
            ReverseExecutionMode::Fresh,
        ),
        ReverseItemOutcome::TrashRestored
    );
    assert_eq!(
        std::fs::read(&os_path).expect("read second"),
        b"second twin"
    );
    assert_eq!(
        execute_reverse_item_with_trash(
            &second_plan.items()[0],
            &provider_identity(),
            &provider,
            &trash,
            ReverseExecutionMode::Fresh,
        ),
        ReverseItemOutcome::Refused(ReverseRefusal::Missing)
    );
    assert_eq!(
        std::fs::read(&os_path).expect("spent leaves restored"),
        b"second twin"
    );
}

#[test]
fn recovered_checkpoint_does_not_call_restore_again() {
    let dir = tempfile::tempdir().expect("root");
    // LocalProvider speaks canonical OS paths (`\\?\C:\...` on Windows).
    let root = dir.path().canonicalize().expect("canonical root");
    let os_path = root.join("checkpoint.txt");
    std::fs::write(&os_path, b"checkpoint bytes").expect("seed item");
    let provider = LocalProvider::new(root.clone());
    let trash = FakeTrash::new();
    let plan = plan_reversal(&receipt_with_effect(
        "/checkpoint.txt",
        exact_receipt(&trash, &os_path),
    ))
    .expect("plan trash reversal");
    assert_eq!(
        execute_reverse_item_with_trash(
            &plan.items()[0],
            &provider_identity(),
            &provider,
            &trash,
            ReverseExecutionMode::Fresh,
        ),
        ReverseItemOutcome::TrashRestored
    );

    assert_eq!(
        execute_reverse_item_with_trash(
            &plan.items()[0],
            &provider_identity(),
            &provider,
            &trash,
            ReverseExecutionMode::RecoveredCheckpointed,
        ),
        ReverseItemOutcome::AlreadyTrashRestored
    );
    assert_eq!(
        std::fs::read(&os_path).expect("still restored"),
        b"checkpoint bytes"
    );
}

#[test]
fn a_restore_that_ran_just_before_a_power_cut_counts_only_when_the_file_is_back() {
    let dir = tempfile::tempdir().expect("root");
    let root = dir.path().canonicalize().expect("canonical root");
    let os_path = root.join("cut.txt");
    std::fs::write(&os_path, b"bytes").expect("seed item");
    let provider = LocalProvider::new(root);
    let trash = FakeTrash::new();
    let plan = plan_reversal(&receipt_with_effect(
        "/cut.txt",
        exact_receipt(&trash, &os_path),
    ))
    .expect("plan trash reversal");
    let run = || {
        execute_reverse_item_with_trash(
            &plan.items()[0],
            &provider_identity(),
            &provider,
            &trash,
            ReverseExecutionMode::RecoveredUncertain,
        )
    };
    assert_eq!(run(), ReverseItemOutcome::TrashRestored);
    assert_eq!(run(), ReverseItemOutcome::AlreadyTrashRestored);
    std::fs::remove_file(&os_path).expect("remove");
    assert_eq!(run(), ReverseItemOutcome::Refused(ReverseRefusal::Missing));
}

#[test]
fn mismatched_original_provider_or_receipt_path_refuses_before_restore() {
    let dir = tempfile::tempdir().expect("root");
    // LocalProvider speaks canonical OS paths (`\\?\C:\...` on Windows).
    let root = dir.path().canonicalize().expect("canonical root");
    let os_path = root.join("actual.txt");
    std::fs::write(&os_path, b"actual bytes").expect("seed item");
    let provider = LocalProvider::new(root.clone());
    let trash = FakeTrash::new();
    let plan = plan_reversal(&receipt_with_effect(
        "/different.txt",
        exact_receipt(&trash, &os_path),
    ))
    .expect("plan mismatched receipt");

    assert_eq!(
        preflight_reverse_plan_with_trash(&plan, &provider_identity(), &provider, &trash),
        Err(ReversePreflightError::Refused {
            item_index: 0,
            reason: ReverseRefusal::Stale,
        })
    );
    assert_eq!(
        preflight_reverse_plan_with_trash(
            &plan,
            &ProviderIdentity::new("local:other"),
            &provider,
            &trash,
        ),
        Err(ReversePreflightError::Refused {
            item_index: 0,
            reason: ReverseRefusal::ProviderIdentityMismatch,
        })
    );
    assert!(!os_path.exists());
}

#[test]
fn trash_effects_plan_in_receipt_reverse_order_and_foreign_backend_refuses_preflight() {
    let dir = tempfile::tempdir().expect("root");
    // LocalProvider speaks canonical OS paths (`\\?\C:\...` on Windows).
    let root = dir.path().canonicalize().expect("canonical root");
    let first_path = root.join("first.txt");
    let second_path = root.join("second.txt");
    std::fs::write(&first_path, b"first").expect("seed first");
    std::fs::write(&second_path, b"second").expect("seed second");
    let provider = LocalProvider::new(root.clone());
    let owning_trash = FakeTrash::new();
    let receipt = UndoReceipt::new(
        JobId::new(112),
        UndoOrigin::Trash,
        212,
        vec![
            UndoEffect::Trashed {
                original: EffectPath::new(provider_identity(), path("/first.txt")),
                receipt: exact_receipt(&owning_trash, &first_path),
            },
            UndoEffect::Trashed {
                original: EffectPath::new(provider_identity(), path("/second.txt")),
                receipt: exact_receipt(&owning_trash, &second_path),
            },
        ],
    );
    let plan = plan_reversal(&receipt).expect("plan two trash effects");
    assert!(matches!(
        &plan.items()[0],
        ReversePlanItem::RestoreTrashed { original, .. }
            if original.path() == &path("/second.txt")
    ));
    assert!(matches!(
        &plan.items()[1],
        ReversePlanItem::RestoreTrashed { original, .. }
            if original.path() == &path("/first.txt")
    ));

    let foreign_trash = FakeTrash::new();
    assert_eq!(
        preflight_reverse_plan_with_trash(&plan, &provider_identity(), &provider, &foreign_trash,),
        Err(ReversePreflightError::Refused {
            item_index: 0,
            reason: ReverseRefusal::Unsupported,
        })
    );
    assert!(!first_path.exists());
    assert!(!second_path.exists());
}
