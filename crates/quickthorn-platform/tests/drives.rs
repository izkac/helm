//! Real-OS drive enumeration (task 1.2/1.3): kept intentionally weak and
//! portable — "at least one entry, and its mount root is listable" — since
//! the deterministic cache/degradation behavior is proven by the injectable
//! seam in `src/drives.rs`'s unit tests, not here.
//!
//! Lives in `tests/` (not `#[cfg(test)]`) so it drives `DriveCache` only
//! through its public surface — the same surface a later `MountTable`/
//! `quickthorn-cli drives` caller will use.

use quickthorn_platform::drives::DriveCache;

#[test]
fn native_drive_cache_returns_a_listable_mount_root() {
    let cache = DriveCache::native();
    let snapshot = cache.read();

    assert!(
        !snapshot.entries.is_empty(),
        "native enumeration should find at least one drive/mount on this host"
    );

    let first = &snapshot.entries[0];
    assert!(
        first.root.exists(),
        "enumerated mount root should exist: {:?}",
        first.root
    );
    assert!(
        std::fs::read_dir(&first.root).is_ok(),
        "enumerated mount root should be listable: {:?}",
        first.root
    );
}
