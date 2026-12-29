use std::fs;
use std::path::Path;
use std::sync::Arc;

use quickthorn_platform::trash::{
    FakeTrash, Trash, TrashMoveOutcome, TrashReceipt, TrashRestoreError,
};

#[allow(clippy::panic)]
fn restorable(outcome: TrashMoveOutcome) -> TrashReceipt {
    match outcome {
        TrashMoveOutcome::Restorable(receipt) => receipt,
        TrashMoveOutcome::MovedWithoutReceipt { reason } => {
            panic!("expected an exact receipt, got non-restorable move: {reason}")
        }
    }
}

#[allow(clippy::expect_used)]
fn trash_file(trash: &dyn Trash, path: &Path, bytes: &[u8]) -> TrashReceipt {
    fs::write(path, bytes).expect("write fixture");
    restorable(trash.move_to_trash(path).expect("trash fixture"))
}

#[test]
fn move_reports_restorable_and_non_restorable_success() {
    let dir = tempfile::tempdir().expect("tempdir");
    let restorable_path = dir.path().join("restorable.txt");
    let restorable_trash = FakeTrash::new();

    let receipt = trash_file(&restorable_trash, &restorable_path, b"exact bytes");
    assert_eq!(receipt.version(), 1);
    assert_eq!(receipt.original_path(), restorable_path);

    let unavailable_path = dir.path().join("manual-recovery.txt");
    fs::write(&unavailable_path, b"manual recovery bytes").expect("write fixture");
    let unavailable = FakeTrash::without_receipts(
        "this backend cannot identify the exact trash item; recover it from the OS trash",
    );
    let outcome = unavailable
        .move_to_trash(&unavailable_path)
        .expect("move still succeeds");
    match outcome {
        TrashMoveOutcome::MovedWithoutReceipt { reason } => {
            assert!(
                reason.contains("cannot identify"),
                "unexpected reason: {reason}"
            );
            assert!(reason.len() <= 256, "reason must remain bounded");
        }
        TrashMoveOutcome::Restorable(_) => panic!("configured fake must not return a receipt"),
    }
    assert!(!unavailable_path.exists());
}

#[test]
fn receipt_json_round_trip_checks_the_version() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("round-trip.txt");
    let trash = FakeTrash::new();
    let receipt = trash_file(&trash, &path, b"round-trip bytes");

    let json = serde_json::to_string(&receipt).expect("serialize receipt");
    let decoded: TrashReceipt = serde_json::from_str(&json).expect("deserialize current version");
    assert_eq!(decoded.version(), receipt.version());
    assert_eq!(decoded.original_path(), path);

    let mut future: serde_json::Value = serde_json::from_str(&json).expect("parse receipt JSON");
    future["version"] = serde_json::Value::from(2_u64);
    let error = serde_json::from_value::<TrashReceipt>(future)
        .expect_err("unknown receipt versions must fail closed");
    assert!(
        error
            .to_string()
            .contains("unsupported trash receipt version"),
        "unexpected version error: {error}"
    );
}

#[test]
fn exact_restore_works_after_receipt_json_round_trip() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("restart-safe.bin");
    let original = b"\0restart-safe\xffbytes";
    let trash = FakeTrash::new();
    let receipt = trash_file(&trash, &path, original);
    let serialized = serde_json::to_vec(&receipt).expect("serialize receipt");
    let decoded: TrashReceipt = serde_json::from_slice(&serialized).expect("deserialize receipt");

    Trash::restore(&trash, &decoded).expect("restore exact staged item");

    assert_eq!(fs::read(&path).expect("read restored file"), original);
}

#[test]
fn spent_receipt_is_typed_and_changes_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("spent.txt");
    let original = b"original bytes";
    let trash = FakeTrash::new();
    let receipt = trash_file(&trash, &path, original);
    Trash::restore(&trash, &receipt).expect("first restore");

    let error = Trash::restore(&trash, &receipt).expect_err("receipt is spent");
    assert!(matches!(error, TrashRestoreError::MissingOrSpent { .. }));
    assert_eq!(
        fs::read(&path).expect("read unchanged restored file"),
        original
    );
}

#[test]
fn exact_receipts_distinguish_same_path_twins_and_path_helper_refuses() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("twin.txt");
    let trash = FakeTrash::new();
    let first = trash_file(&trash, &path, b"first twin");
    let second = trash_file(&trash, &path, b"second twin");

    let ambiguous = trash
        .restore_path(&path)
        .expect_err("path-only restore must not guess between twins");
    assert!(matches!(ambiguous, TrashRestoreError::Ambiguous { .. }));
    assert!(
        !path.exists(),
        "ambiguous refusal must not restore either twin"
    );

    Trash::restore(&trash, &first).expect("restore first exact identity");
    assert_eq!(fs::read(&path).expect("read first twin"), b"first twin");
    fs::remove_file(&path).expect("free original path");
    Trash::restore(&trash, &second).expect("restore second exact identity");
    assert_eq!(fs::read(&path).expect("read second twin"), b"second twin");
}

#[test]
fn occupied_original_refuses_and_keeps_trash_item_for_retry() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("collision.txt");
    let original = b"trashed bytes";
    let occupying = b"new occupying bytes";
    let trash = FakeTrash::new();
    let receipt = trash_file(&trash, &path, original);
    fs::write(&path, occupying).expect("write occupying file");

    let error = Trash::restore(&trash, &receipt).expect_err("occupied path must refuse");
    assert!(matches!(error, TrashRestoreError::Collision { .. }));
    assert_eq!(fs::read(&path).expect("read occupant"), occupying);

    fs::remove_file(&path).expect("free original path");
    Trash::restore(&trash, &receipt).expect("trash item remains available for retry");
    assert_eq!(fs::read(&path).expect("read retried restore"), original);
}

#[test]
fn cross_backend_receipt_fails_closed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let first_path = dir.path().join("first.txt");
    let second_path = dir.path().join("second.txt");
    let first_trash = FakeTrash::new();
    let second_trash = FakeTrash::new();
    let foreign_receipt = trash_file(&first_trash, &first_path, b"foreign bytes");
    let local_receipt = trash_file(&second_trash, &second_path, b"local bytes");

    let error = Trash::restore(&second_trash, &foreign_receipt)
        .expect_err("a receipt from another backend instance must fail closed");
    assert!(matches!(
        error,
        TrashRestoreError::UnsupportedReceipt { .. }
    ));
    assert!(!first_path.exists());
    assert!(!second_path.exists());

    Trash::restore(&second_trash, &local_receipt).expect("foreign refusal changed nothing");
    assert_eq!(
        fs::read(&second_path).expect("read local restore"),
        b"local bytes"
    );
}

#[test]
fn trait_object_supports_move_and_restore() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("trait-object.txt");
    let trash: Arc<dyn Trash> = Arc::new(FakeTrash::new());
    let receipt = trash_file(trash.as_ref(), &path, b"trait object bytes");

    trash
        .restore(&receipt)
        .expect("restore through trait object");

    assert_eq!(
        fs::read(&path).expect("read restored file"),
        b"trait object bytes"
    );
}

#[test]
fn validate_restore_checks_exact_current_identity_without_mutating() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("validate.txt");
    let trash = FakeTrash::new();
    let receipt = trash_file(&trash, &path, b"validate bytes");

    trash
        .validate_restore(&receipt)
        .expect("exact current receipt validates");
    assert!(!path.exists(), "validation must not restore the item");
    fs::write(&path, b"occupant").expect("write occupant");
    assert!(matches!(
        trash.validate_restore(&receipt),
        Err(TrashRestoreError::Collision { .. })
    ));
    assert_eq!(fs::read(&path).expect("read occupant"), b"occupant");
}
