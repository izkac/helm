#![allow(clippy::expect_used)]

#[cfg(any(target_os = "linux", windows))]
use std::fs;
use std::sync::Arc;

use quickthorn_testkit::FakeVfs;
#[cfg(any(target_os = "linux", windows))]
use quickthorn_vfs::LocalProvider;
use quickthorn_vfs::{
    GuardedRelocationOutcome, MountTable, MountedProvider, UndoBackupTag, VPath, VfsError,
    VfsProvider, WriteOptions,
};

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("valid test path")
}

fn guard() -> UndoBackupTag {
    UndoBackupTag::new("reverse-relocation-guard").expect("valid guard tag")
}

fn write(provider: &dyn VfsProvider, target: &VPath, bytes: &[u8]) {
    let mut writer = provider
        .write(target, WriteOptions::default())
        .expect("open write");
    writer.write_all(bytes).expect("write bytes");
    writer.finish().expect("publish bytes");
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn local_guarded_relocation_carries_later_file_edits_back_without_overwrite() {
    let root = tempfile::tempdir().expect("provider root");
    fs::write(root.path().join("moved.txt"), b"original").expect("create moved entry");
    let provider = LocalProvider::new(root.path().to_path_buf());
    let moved = path("/moved.txt");
    let original = path("/original.txt");
    let identity = provider
        .capture_relocation_identity(&moved)
        .expect("capture stable identity");
    fs::write(root.path().join("moved.txt"), b"edited later").expect("edit moved entry");

    assert_eq!(
        provider
            .relocate_if_identity_matches(&moved, &original, &identity, &guard())
            .expect("guarded relocation"),
        GuardedRelocationOutcome::Relocated
    );
    assert_eq!(
        fs::read(root.path().join("original.txt")).expect("read relocated entry"),
        b"edited later"
    );
    assert!(!root.path().join("moved.txt").exists());
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn local_guarded_relocation_refuses_recreated_source_and_occupied_destination() {
    let root = tempfile::tempdir().expect("provider root");
    fs::write(root.path().join("moved.txt"), b"recorded").expect("create moved entry");
    let provider = LocalProvider::new(root.path().to_path_buf());
    let moved = path("/moved.txt");
    let original = path("/original.txt");
    let identity = provider
        .capture_relocation_identity(&moved)
        .expect("capture identity");
    fs::remove_file(root.path().join("moved.txt")).expect("remove recorded entry");
    fs::write(root.path().join("moved.txt"), b"replacement").expect("recreate entry");

    assert_eq!(
        provider
            .relocate_if_identity_matches(&moved, &original, &identity, &guard())
            .expect("identity refusal"),
        GuardedRelocationOutcome::Stale
    );
    assert_eq!(
        fs::read(root.path().join("moved.txt")).expect("replacement"),
        b"replacement"
    );

    let replacement_identity = provider
        .capture_relocation_identity(&moved)
        .expect("replacement identity");
    fs::write(root.path().join("original.txt"), b"occupant").expect("occupy original");
    assert!(matches!(
        provider.relocate_if_identity_matches(&moved, &original, &replacement_identity, &guard(),),
        Err(VfsError::AlreadyExists { .. })
    ));
    assert_eq!(
        fs::read(root.path().join("moved.txt")).expect("source"),
        b"replacement"
    );
    assert_eq!(
        fs::read(root.path().join("original.txt")).expect("occupant"),
        b"occupant"
    );
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn local_directory_identity_carries_later_nested_edits_back() {
    let root = tempfile::tempdir().expect("provider root");
    fs::create_dir(root.path().join("moved")).expect("create moved directory");
    let provider = LocalProvider::new(root.path().to_path_buf());
    let moved = path("/moved");
    let original = path("/original");
    let identity = provider
        .capture_relocation_identity(&moved)
        .expect("capture directory identity");
    fs::write(root.path().join("moved/later.txt"), b"later child").expect("add later child");

    assert_eq!(
        provider
            .relocate_if_identity_matches(&moved, &original, &identity, &guard())
            .expect("relocate edited directory"),
        GuardedRelocationOutcome::Relocated
    );
    assert_eq!(
        fs::read(root.path().join("original/later.txt")).expect("read later child"),
        b"later child"
    );
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn local_guarded_relocation_quarantines_before_identity_check_and_rolls_back_races() {
    let root = tempfile::tempdir().expect("provider root");
    fs::write(root.path().join("moved.txt"), b"recorded").expect("seed source");
    let provider = LocalProvider::new(root.path().to_path_buf());
    let moved = path("/moved.txt");
    let original = path("/original.txt");
    let identity = provider
        .capture_relocation_identity(&moved)
        .expect("capture identity");
    let mut replace_before_quarantine = |checkpoint| {
        if checkpoint == 0 {
            fs::remove_file(root.path().join("moved.txt")).expect("remove recorded source");
            fs::write(root.path().join("moved.txt"), b"external replacement")
                .expect("replace source");
        }
        Ok(())
    };

    assert_eq!(
        provider
            .relocate_if_identity_matches_with_test_hook(
                &moved,
                &original,
                &identity,
                &guard(),
                &mut replace_before_quarantine,
            )
            .expect("typed stale result"),
        GuardedRelocationOutcome::Stale
    );
    assert_eq!(
        fs::read(root.path().join("moved.txt")).expect("replacement restored to source"),
        b"external replacement"
    );
    assert!(!root.path().join("original.txt").exists());
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn local_guarded_relocation_rolls_back_destination_race_and_preserves_exact_quarantine_on_collision(
) {
    let root = tempfile::tempdir().expect("provider root");
    fs::write(root.path().join("moved.txt"), b"recorded").expect("seed source");
    let provider = LocalProvider::new(root.path().to_path_buf());
    let moved = path("/moved.txt");
    let original = path("/original.txt");
    let identity = provider
        .capture_relocation_identity(&moved)
        .expect("capture identity");
    let mut occupy_destination = |checkpoint| {
        if checkpoint == 2 {
            fs::write(root.path().join("original.txt"), b"destination race")
                .expect("occupy destination");
        }
        Ok(())
    };
    assert!(matches!(
        provider.relocate_if_identity_matches_with_test_hook(
            &moved,
            &original,
            &identity,
            &guard(),
            &mut occupy_destination,
        ),
        Err(VfsError::AlreadyExists { .. })
    ));
    assert_eq!(
        fs::read(root.path().join("moved.txt")).expect("source rolled back"),
        b"recorded"
    );
    assert_eq!(
        fs::read(root.path().join("original.txt")).expect("racing destination"),
        b"destination race"
    );

    fs::remove_file(root.path().join("original.txt")).expect("clear destination");
    let identity = provider
        .capture_relocation_identity(&moved)
        .expect("identity remains");
    let mut block_rollback = |checkpoint| {
        if checkpoint == 1 {
            fs::write(root.path().join("moved.txt"), b"new source occupant")
                .expect("occupy source");
            return Err(VfsError::Io {
                message: "stop after quarantine".to_owned(),
            });
        }
        Ok(())
    };
    assert!(matches!(
        provider.relocate_if_identity_matches_with_test_hook(
            &moved,
            &original,
            &identity,
            &guard(),
            &mut block_rollback,
        ),
        Err(VfsError::Other { .. })
    ));
    assert_eq!(
        fs::read(root.path().join("moved.txt")).expect("new source preserved"),
        b"new source occupant"
    );
    assert_eq!(
        fs::read(
            root.path()
                .join(".quickthorn-staging.relocation.reverse-relocation-guard")
        )
        .expect("exact quarantined recovery artifact"),
        b"recorded"
    );
}

#[test]
fn mounted_provider_routes_same_backend_guard_and_refuses_cross_mount_relocation() {
    let first = Arc::new(FakeVfs::builder().dir("/").build());
    write(first.as_ref(), &path("/moved"), b"entry");
    let second = Arc::new(FakeVfs::builder().dir("/").build());
    let mut table = MountTable::new();
    table.mount(path("/first"), first.clone());
    table.mount(path("/second"), second);
    let mounted = MountedProvider::new(table);
    let moved = path("/first/moved");
    let original = path("/first/original");
    let identity = mounted
        .capture_relocation_identity(&moved)
        .expect("routed identity");

    assert!(mounted.supports_guarded_relocation(&moved, &original));
    assert!(!mounted.supports_guarded_relocation(&moved, &path("/second/original")));

    assert_eq!(
        mounted
            .relocate_if_identity_matches(&moved, &original, &identity, &guard())
            .expect("routed guarded relocation"),
        GuardedRelocationOutcome::Relocated
    );
    assert!(matches!(
        mounted.relocate_if_identity_matches(
            &path("/first/original"),
            &path("/second/original"),
            &identity,
            &guard(),
        ),
        Err(VfsError::Unsupported {
            op: "relocate_if_identity_matches"
        })
    ));
}
