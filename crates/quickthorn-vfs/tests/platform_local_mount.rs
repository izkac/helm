//! Regression coverage for Group 2 (`phase-2a-core-ui-state`): the
//! platform-local mount set is built from `quickthorn-platform` drive enumeration
//! rather than probed by `MountTable` itself.
//!
//! **What this file proves, precisely:** the composition
//! `MountTable::platform_local()` is built from — `DriveCache::read()`
//! followed by `MountTable::from_drive_snapshot(&snapshot)` — performs no
//! OS probing of its own beyond the `DriveCache`'s first `read()`.
//! `repeated_platform_local_style_resolution_probes_the_drive_cache_exactly_once`
//! injects a counting `DriveProbe` into a local `DriveCache` and asserts the
//! probe count stays at 1 across 25 read+build+resolve cycles, so a
//! `from_drive_snapshot` that itself touched the filesystem, or a
//! `DriveCache` that re-probed on every `read()`, would fail it.
//!
//! **What this file does NOT prove:** that `platform_local()` itself avoids
//! rebuilding on every call. `platform_local()`'s real cache is a
//! process-wide `OnceLock` that cannot be swapped for a fake probe
//! mid-test-binary, so this suite never calls `platform_local()` at all —
//! it only exercises the pieces it is built from. A `platform_local()` that
//! reconstructed `DriveCache::native()` fresh per call (or rebuilt the
//! table from an otherwise-cached snapshot on every call) would still pass
//! every test in this file. That guarantee — one process-wide table, one
//! shared `Arc` per provider across calls — is proven separately, directly
//! against the public API, by
//! `platform_local_shares_one_process_wide_provider_across_calls` in
//! `crates/quickthorn-vfs/src/mount.rs`'s own test module, via `Arc::ptr_eq` on
//! two `platform_local()` calls' resolved providers.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use quickthorn_platform::drives::{
    DriveAccess, DriveCache, DriveEntry, DriveProbe, DriveSnapshot, VolumeKind,
};
use quickthorn_platform::PlatformError;
use quickthorn_vfs::{ListOptions, MountTable, MountedProvider, VPath, VfsError};

/// Counting fake [`DriveProbe`]: records how many times the OS would have
/// been probed, and always reports one drive entry rooted at `root`.
struct CountingProbe {
    calls: Arc<AtomicUsize>,
    root: PathBuf,
    label: String,
}

impl DriveProbe for CountingProbe {
    fn probe(&self) -> DriveSnapshot {
        self.calls.fetch_add(1, Ordering::SeqCst);
        DriveSnapshot {
            entries: vec![DriveEntry {
                root: self.root.clone(),
                label: self.label.clone(),
                kind: VolumeKind::System,
                media: quickthorn_platform::drives::MediaKind::Unknown,
                access: DriveAccess::Reachable,
                total_bytes: None,
                available_bytes: None,
                smb_identity: None,
            }],
            errors: Vec::new(),
        }
    }
}

/// Platform-native "real" drive root/label pair, so the counting-probe test
/// mirrors what `DriveCache::native()` would actually report.
#[cfg(unix)]
fn native_root_and_label() -> (PathBuf, String) {
    (PathBuf::from("/"), "/".to_string())
}

#[cfg(windows)]
fn native_root_and_label() -> (PathBuf, String) {
    (PathBuf::from("C:\\"), "C:".to_string())
}

/// A query path guaranteed to resolve under the mount `native_root_and_label`
/// produces, plus the expected mount-relative result.
#[cfg(unix)]
fn sample_query() -> (&'static str, &'static str) {
    ("/some/nested/path", "/some/nested/path")
}

#[cfg(windows)]
fn sample_query() -> (&'static str, &'static str) {
    ("/C/some/nested/path", "/some/nested/path")
}

/// The central regression test: repeated `platform_local()`-style
/// resolution must probe the drive cache exactly once, no matter how many
/// resolutions run.
#[test]
fn repeated_platform_local_style_resolution_probes_the_drive_cache_exactly_once() {
    let calls = Arc::new(AtomicUsize::new(0));
    let (root, label) = native_root_and_label();
    let cache = DriveCache::new(Box::new(CountingProbe {
        calls: Arc::clone(&calls),
        root,
        label,
    }));

    let (query, expected_relative) = sample_query();
    let query_path = VPath::parse(query).expect("valid query path");

    for _ in 0..25 {
        // Exactly what `MountTable::platform_local()` does per call: fetch
        // the (shared, cached) snapshot, then map it to mounts.
        let snapshot = cache.read();
        let table = MountTable::from_drive_snapshot(&snapshot);

        let (_provider, relative) = table
            .resolve(&query_path)
            .expect("platform-local-style table must resolve the query path");
        assert_eq!(relative.display(), expected_relative);
    }

    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "25 successive platform_local-style resolutions must probe the drive \
         cache exactly once — a per-call-probing implementation would show \
         25 here instead"
    );
}

/// [`DriveSnapshot::errors`] candidates must never become mounts: a mount
/// built from a failed-to-enumerate candidate would fail confusingly on
/// every subsequent operation performed through it, instead of surfacing
/// the one enumeration failure up front. An errors-only snapshot must still
/// yield a table that fails resolution with a typed error, not a panic.
#[test]
fn from_drive_snapshot_never_mounts_a_candidate_reported_as_an_error() {
    let snapshot = DriveSnapshot {
        entries: Vec::new(),
        errors: vec![PlatformError::DriveUnavailable {
            root: "broken-candidate".to_string(),
            reason: "simulated enumeration failure".to_string(),
        }],
    };

    let table = MountTable::from_drive_snapshot(&snapshot);

    match table.resolve(&VPath::parse("/anything").expect("valid path")) {
        Err(VfsError::NoMount { .. }) => {}
        Err(other) => panic!("expected NoMount, got {other:?}"),
        Ok(_) => panic!("an errors-only snapshot must not resolve any path"),
    }
}

#[test]
fn malformed_drive_entry_is_skipped_instead_of_mounted() {
    #[cfg(unix)]
    let (root, label) = (PathBuf::from("relative-root"), "relative".to_owned());
    #[cfg(windows)]
    let (root, label) = (PathBuf::from("C:\\"), "not-a-drive-label".to_owned());
    let snapshot = DriveSnapshot {
        entries: vec![DriveEntry {
            root,
            label,
            kind: VolumeKind::Local,
            media: quickthorn_platform::drives::MediaKind::Unknown,
            access: DriveAccess::Reachable,
            total_bytes: None,
            available_bytes: None,
            smb_identity: None,
        }],
        errors: Vec::new(),
    };
    let table = MountTable::from_drive_snapshot(&snapshot);
    assert!(matches!(
        table.resolve(&VPath::parse("/anything").expect("path")),
        Err(VfsError::NoMount { .. })
    ));
}

/// Proves the mount table's providers are actually rooted at what the
/// snapshot reports, not a hardcoded real-OS path: a fake entry pointed at
/// a temp directory (with a marker file) must be listable through the
/// resulting `MountTable`, showing the mapping is real data-driven
/// derivation ("mount roots are those reported by quickthorn-platform drive
/// enumeration"), not a stub that ignores the snapshot.
#[test]
fn from_drive_snapshot_mounts_come_from_the_snapshot_not_a_hardcoded_real_os_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("marker.txt"), b"hi").expect("write marker file");

    #[cfg(unix)]
    let (entry_label, query_path) = {
        let vp = VPath::from_os_path(dir.path()).expect("tempdir must map to a VPath");
        ("ignored-on-unix".to_string(), vp)
    };
    #[cfg(windows)]
    let (entry_label, query_path) = ("Z:".to_string(), VPath::parse("/Z").expect("valid path"));

    let snapshot = DriveSnapshot {
        entries: vec![DriveEntry {
            root: dir.path().to_path_buf(),
            label: entry_label,
            kind: VolumeKind::Local,
            media: quickthorn_platform::drives::MediaKind::Unknown,
            access: DriveAccess::Reachable,
            total_bytes: None,
            available_bytes: None,
            smb_identity: None,
        }],
        errors: Vec::new(),
    };

    let table = MountTable::from_drive_snapshot(&snapshot);
    let (provider, relative) = table
        .resolve(&query_path)
        .expect("the fake entry must be mounted");

    let names: Vec<_> = provider
        .list(&relative, ListOptions::default())
        .expect("list must succeed against the snapshot-provided root")
        .map(|entry| entry.expect("entry must classify without error").name)
        .collect();

    assert!(
        names.iter().any(|name| name.display() == "marker.txt"),
        "listing must reflect the snapshot's own root ({:?}), not a real \
         OS drive — got {names:?}",
        dir.path()
    );
}

/// Phase 5 multi-mount: a snapshot with `/` plus a nested network root must
/// still resolve ordinary paths under `/` through the system provider — not
/// let the nested mount overwrite the root VPath.
#[test]
#[cfg(unix)]
fn unix_multi_mount_snapshot_keeps_root_covering_ordinary_paths() {
    let snapshot = DriveSnapshot {
        entries: vec![
            DriveEntry {
                root: PathBuf::from("/"),
                label: "/".into(),
                kind: VolumeKind::System,
                media: quickthorn_platform::drives::MediaKind::Unknown,
                access: DriveAccess::Reachable,
                total_bytes: None,
                available_bytes: None,
                smb_identity: None,
            },
            DriveEntry {
                root: PathBuf::from("/mnt/nas"),
                label: "nas".into(),
                kind: VolumeKind::Network,
                media: quickthorn_platform::drives::MediaKind::Unknown,
                access: DriveAccess::Reachable,
                total_bytes: None,
                available_bytes: None,
                smb_identity: None,
            },
        ],
        errors: Vec::new(),
    };
    let table = MountTable::from_drive_snapshot(&snapshot);
    let (provider, relative) = table
        .resolve(&VPath::parse("/tmp/some/path").expect("valid"))
        .expect("/ must still cover /tmp/...");
    assert_eq!(relative.display(), "/tmp/some/path");
    let (nas_provider, nas_rel) = table
        .resolve(&VPath::parse("/mnt/nas/readme").expect("valid"))
        .expect("network root must mount at its own VPath");
    assert_eq!(nas_rel.display(), "/readme");
    assert!(
        !std::sync::Arc::ptr_eq(&provider, &nas_provider),
        "nested network mount must be a distinct provider from `/`"
    );
}

#[test]
fn mounted_platform_local_routes_a_real_temp_path_through_public_provider() {
    let dir = tempfile::tempdir().expect("tempdir");
    let query = VPath::from_os_path(dir.path()).expect("temp path");
    let mounted = MountedProvider::platform_local();
    let provider = mounted.as_provider();

    let routed = provider.to_os_path(&query).expect("route to OS path");
    assert_eq!(
        std::fs::canonicalize(routed).expect("routed canonical path"),
        std::fs::canonicalize(dir.path()).expect("temp canonical path")
    );
}
