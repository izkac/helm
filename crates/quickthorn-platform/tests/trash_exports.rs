//! Public-surface export check for the trash port (task 1.4).
//!
//! Lives in `tests/` so it imports only through `quickthorn_platform::trash::…` —
//! the same module path consumers (and a later operation-engine wiring) use.
//! Mirrors `tests/drives.rs` for drives.

use quickthorn_platform::trash::{FakeTrash, OsTrash, Trash, TrashError};
use std::path::Path;

#[test]
fn trash_types_are_reachable_via_module_path() {
    // Construct both backends through the public module path and exercise the
    // trait object so the export surface stays usable without crate-root
    // re-exports (consistent with `quickthorn_platform::drives::…`).
    let os: Box<dyn Trash> = Box::new(OsTrash::new());
    let fake: Box<dyn Trash> = Box::new(FakeTrash::new());

    let missing = Path::new("/tmp/quickthorn-trash-exports-never-created");
    let err = os
        .move_to_trash(missing)
        .expect_err("missing path must fail closed");
    assert!(matches!(
        err,
        TrashError::Unsupported { .. } | TrashError::Refused { .. } | TrashError::Io { .. }
    ));

    let err = fake
        .move_to_trash(missing)
        .expect_err("FakeTrash missing path must fail closed");
    assert!(matches!(err, TrashError::Io { .. }));
}
