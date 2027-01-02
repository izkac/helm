//! Public fast-copy validation and atomic-publication failures.

#![allow(clippy::expect_used)]
// Linux-only tests use some imports; they idle elsewhere.
#![cfg_attr(not(target_os = "linux"), allow(unused_imports))]

use std::fs;
use std::sync::{mpsc, Arc};
use std::thread;

use quickthorn_vfs::{
    FastCopyOptions, LocalProvider, MountTable, MountedProvider, UndoBackupTag, VPath, VfsError,
    VfsName, VfsProvider, WriteOptions,
};

/// The OS path `LocalProvider` hands out for `path`: the same path, `\\?\`-prefixed
/// on Windows (not canonicalized, so an 8.3 short name survives).
fn provider_os_path(path: &std::path::Path) -> std::path::PathBuf {
    if cfg!(windows) {
        let mut verbatim = std::ffi::OsString::from(r"\\?\");
        verbatim.push(path);
        verbatim.into()
    } else {
        path.to_path_buf()
    }
}

#[test]
fn proof_required_fast_copy_proves_large_and_small_files() {
    let dir = tempfile::tempdir().expect("tempdir");
    // Too large to read just for Undo: copied natively, proved by identity.
    let large = vec![0xA5u8; 64 * 1024 + 1];
    fs::write(dir.path().join("large.bin"), &large).expect("large source");
    let provider = LocalProvider::new(dir.path().to_path_buf());
    let destination = VPath::parse("/large-dest.bin").expect("destination path");
    let report = provider
        .fast_copy(
            &VPath::parse("/large.bin").expect("source path"),
            &destination,
            FastCopyOptions {
                staging_tag: None,
                require_proof: true,
                no_replace: false,
                direct_new_file: false,
                source_stays: false,
            },
            &mut |_| true,
        )
        .expect("large fast copy");
    assert_eq!(
        fs::read(dir.path().join("large-dest.bin")).expect("copy"),
        large
    );
    if provider.capabilities().strong_mutation_proof {
        let proof = report.proof.expect("large copy is proved");
        assert_eq!(
            provider.mutation_proof_matches(&destination, &proof),
            Ok(true)
        );
        // Same bytes, so only the change time tells them apart. Let its clock tick.
        std::thread::sleep(std::time::Duration::from_millis(50));
        fs::write(dir.path().join("large-dest.bin"), &large).expect("rewrite");
        assert_eq!(
            provider.mutation_proof_matches(&destination, &proof),
            Ok(false)
        );
    }

    // Small files (<= 64 KiB) derive their strong proof inline on the fast
    // path and preserve source modification time.
    let small_src = dir.path().join("small.bin");
    fs::write(&small_src, b"proof-required-small").expect("small source");
    let past = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    fs::File::options()
        .write(true)
        .open(&small_src)
        .expect("open small source")
        .set_modified(past)
        .expect("set past mtime");
    let small_report = provider
        .fast_copy(
            &VPath::parse("/small.bin").expect("small source path"),
            &VPath::parse("/small-dest.bin").expect("small dest path"),
            FastCopyOptions {
                staging_tag: None,
                require_proof: true,
                no_replace: true,
                direct_new_file: false,
                source_stays: false,
            },
            &mut |_| true,
        )
        .expect("small local file fast-copy with proof should succeed");
    assert_eq!(
        small_report.bytes_copied,
        b"proof-required-small".len() as u64
    );
    assert_eq!(
        fs::read(dir.path().join("small-dest.bin")).expect("read copied small file"),
        b"proof-required-small"
    );
    let copied_mtime = fs::metadata(dir.path().join("small-dest.bin"))
        .expect("stat copied small file")
        .modified()
        .expect("copied mtime");
    assert_eq!(
        copied_mtime
            .duration_since(std::time::SystemTime::UNIX_EPOCH)
            .expect("unix secs")
            .as_secs(),
        1_700_000_000
    );
    if provider
        .capabilities_at(&VPath::parse("/small-dest.bin").expect("small dest"))
        .expect("caps")
        .strong_mutation_proof
    {
        let proof = small_report
            .proof
            .expect("small proof-required fast copy must return a proof");
        assert!(
            provider
                .mutation_proof_matches(
                    &VPath::parse("/small-dest.bin").expect("small dest"),
                    &proof,
                )
                .expect("proof match check"),
            "returned proof must match the published destination"
        );
    }
}

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid path")
}

#[test]
fn local_provider_rejects_root_and_directory_copy_sources_before_staging() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(dir.path().join("source-dir")).expect("source directory");
    std::fs::write(dir.path().join("file-parent"), b"not a directory").expect("file parent");
    let provider = LocalProvider::new(dir.path().to_path_buf());
    let mut continue_copy = |_| true;

    assert!(matches!(
        provider.fast_copy(
            &vp("/source-dir"),
            &vp("/destination"),
            FastCopyOptions::default(),
            &mut continue_copy,
        ),
        Err(VfsError::IsADirectory { .. })
    ));
    assert!(matches!(
        provider.fast_copy(
            &vp("/source-dir"),
            &vp("/"),
            FastCopyOptions::default(),
            &mut continue_copy,
        ),
        Err(VfsError::InvalidInput { .. })
    ));
    assert!(matches!(
        provider.write(&vp("/"), WriteOptions::default()),
        Err(VfsError::InvalidInput { .. })
    ));
    assert!(matches!(
        provider.write(&vp("/file-parent/child"), WriteOptions::default()),
        Err(VfsError::NotADirectory { .. })
    ));
    assert!(matches!(
        provider.mkdir(&vp("/source-dir")),
        Err(VfsError::AlreadyExists { .. })
    ));
    assert!(matches!(
        provider.mkdir(&vp("/")),
        Err(VfsError::AlreadyExists { .. })
    ));
    assert_eq!(
        provider.to_os_path(&vp("/source-dir")).expect("os path"),
        provider_os_path(&dir.path().join("source-dir"))
    );
}

#[test]
fn interrupting_the_first_native_copy_segment_never_publishes() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("source"), vec![7_u8; 4096]).expect("source");
    let provider = LocalProvider::new(dir.path().to_path_buf());
    let mut stop = |_| false;

    let result = provider.fast_copy(
        &vp("/source"),
        &vp("/destination"),
        FastCopyOptions::default(),
        &mut stop,
    );
    assert!(matches!(
        result,
        Err(VfsError::Other { message }) if message == "operation interrupted"
    ));
    assert!(!dir.path().join("destination").exists());
    assert!(
        std::fs::read_dir(dir.path())
            .expect("root listing")
            .all(|entry| !entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .starts_with(".quickthorn-staging.")),
        "interruption must remove staging data"
    );
}

#[test]
fn mounted_provider_routes_native_copy_and_refuses_cross_mount_copy() {
    let first = tempfile::tempdir().expect("first root");
    let second = tempfile::tempdir().expect("second root");
    std::fs::write(first.path().join("source"), b"mounted bytes").expect("source");
    let mut table = MountTable::new();
    table.mount(
        vp("/first"),
        Arc::new(LocalProvider::new(first.path().to_path_buf())),
    );
    table.mount(
        vp("/second"),
        Arc::new(LocalProvider::new(second.path().to_path_buf())),
    );
    let mounted = MountedProvider::new(table);
    let as_provider = mounted.as_provider();
    let mut continue_copy = |_| true;

    let report = as_provider
        .fast_copy(
            &vp("/first/source"),
            &vp("/first/destination"),
            FastCopyOptions::default(),
            &mut continue_copy,
        )
        .expect("same-mount copy");
    assert_eq!(report.bytes_copied, 13);
    assert_eq!(
        std::fs::read(first.path().join("destination")).expect("destination"),
        b"mounted bytes"
    );
    assert_eq!(
        as_provider
            .to_os_path(&vp("/first/destination"))
            .expect("os path"),
        provider_os_path(&first.path().join("destination"))
    );

    // Distinct LocalProvider mounts bridge via native local fast copy (e.g.
    // Windows C: -> S: or separate local mounts), including proof-producing
    // small copies.
    let cross_report = as_provider
        .fast_copy(
            &vp("/first/source"),
            &vp("/second/destination"),
            FastCopyOptions {
                require_proof: true,
                ..FastCopyOptions::default()
            },
            &mut continue_copy,
        )
        .expect("cross-mount local-to-local fast copy");
    assert_eq!(cross_report.bytes_copied, 13);
    #[cfg(any(target_os = "linux", windows))]
    assert!(
        cross_report.proof.is_some(),
        "cross-mount local small copy must derive an inline proof"
    );
    assert_eq!(
        std::fs::read(second.path().join("destination")).expect("cross-mount destination"),
        b"mounted bytes"
    );

    // Non-local cross-mount copies remain fail-closed (`Unsupported`).
    let mut mixed_table = MountTable::new();
    mixed_table.mount(
        vp("/local"),
        Arc::new(LocalProvider::new(first.path().to_path_buf())),
    );
    mixed_table.mount(vp("/fake"), Arc::new(quickthorn_testkit::FakeVfs::empty()));
    let mixed = MountedProvider::new(mixed_table).as_provider();
    assert!(matches!(
        mixed.fast_copy(
            &vp("/local/source"),
            &vp("/fake/destination"),
            FastCopyOptions::default(),
            &mut continue_copy,
        ),
        Err(VfsError::Unsupported { op: "fast_copy" })
    ));
}

#[test]
fn fast_copy_rejects_invalid_destination_shapes_without_partial_output() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("source"), b"source bytes").expect("source");
    let provider = LocalProvider::new(dir.path().to_path_buf());
    let mut continue_copy = |_| true;

    let missing_parent = provider.fast_copy(
        &vp("/source"),
        &vp("/missing/destination"),
        FastCopyOptions::default(),
        &mut continue_copy,
    );
    assert!(matches!(missing_parent, Err(VfsError::NotFound { .. })));
    assert!(!dir.path().join("missing/destination").exists());

    std::fs::write(dir.path().join("file-parent"), b"not a directory").expect("file parent");
    let file_parent = provider.fast_copy(
        &vp("/source"),
        &vp("/file-parent/destination"),
        FastCopyOptions::default(),
        &mut continue_copy,
    );
    assert!(matches!(file_parent, Err(VfsError::NotADirectory { .. })));

    std::fs::create_dir(dir.path().join("destination-dir")).expect("destination directory");
    let directory_destination = provider.fast_copy(
        &vp("/source"),
        &vp("/destination-dir"),
        FastCopyOptions::default(),
        &mut continue_copy,
    );
    assert!(matches!(
        directory_destination,
        Err(VfsError::IsADirectory { .. })
    ));
    assert!(dir.path().join("destination-dir").is_dir());
}

#[cfg(target_os = "linux")]
#[test]
fn fast_copy_cannot_publish_over_a_backup_owned_during_copy() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("source"), b"later fast-copy bytes").expect("source");
    std::fs::write(dir.path().join("public"), b"original public bytes").expect("public file");
    let provider = LocalProvider::new(dir.path().to_path_buf());
    let public = vp("/public");
    let backup_tag = UndoBackupTag::new("fast-copy-publication").expect("valid backup tag");

    provider
        .stash_undo_backup(&public, &backup_tag)
        .expect("discover deterministic backup name");
    let backup_name = std::fs::read_dir(dir.path())
        .expect("read root")
        .map(|entry| entry.expect("entry").file_name())
        .find(|name| name.to_string_lossy().starts_with(".quickthorn-undo-v1."))
        .expect("backup name");
    provider
        .restore_undo_backup(&public, &backup_tag)
        .expect("restore after name discovery");
    let backup = VPath::from_segments(vec![VfsName::from(backup_name.clone())]);

    let mut stashed = false;
    let mut own_destination_before_publish = |_| {
        if !stashed {
            provider
                .stash_undo_backup(&public, &backup_tag)
                .expect("own destination during fast-copy");
            stashed = true;
        }
        true
    };
    let result = provider.fast_copy(
        &vp("/source"),
        &backup,
        FastCopyOptions::default(),
        &mut own_destination_before_publish,
    );

    assert!(matches!(result, Err(VfsError::InvalidInput { .. })));
    assert_eq!(
        std::fs::read(dir.path().join(&backup_name)).expect("owned backup survives publication"),
        b"original public bytes"
    );
    assert!(
        std::fs::read_dir(dir.path())
            .expect("read root after refusal")
            .all(|entry| !entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .starts_with(".quickthorn-staging.")),
        "refused publication removes its staging file"
    );
    provider
        .restore_undo_backup(&public, &backup_tag)
        .expect("restore preserved backup");
    assert_eq!(
        std::fs::read(dir.path().join("public")).expect("restored public file"),
        b"original public bytes"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn direct_root_fast_copy_publication_waits_for_root_alias_stash() {
    assert_same_physical_root_fast_copy_publication_waits(true, false);
}

#[cfg(target_os = "linux")]
#[test]
fn root_alias_fast_copy_publication_waits_for_direct_root_stash() {
    assert_same_physical_root_fast_copy_publication_waits(false, false);
}

#[cfg(target_os = "linux")]
#[test]
fn same_root_fast_copy_publication_waits_for_stash() {
    assert_same_physical_root_fast_copy_publication_waits(true, true);
}

#[cfg(target_os = "linux")]
fn assert_same_physical_root_fast_copy_publication_waits(
    writer_is_direct: bool,
    same_textual_root: bool,
) {
    #[derive(Debug, PartialEq, Eq)]
    enum PublicationEvent {
        Contended,
        Finished,
    }

    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("source"), b"later fast-copy bytes").expect("source");
    std::fs::write(dir.path().join("public"), b"original public bytes").expect("public");
    let alias_parent = tempfile::tempdir().expect("alias parent");
    let alias = if same_textual_root {
        dir.path().to_path_buf()
    } else {
        let alias = alias_parent.path().join("same-root-alias");
        std::os::unix::fs::symlink(dir.path(), &alias).expect("create root alias");
        alias
    };
    let root = dir.path().to_path_buf();
    let (provider_a, provider_b) = if writer_is_direct {
        (
            Arc::new(LocalProvider::new(root.clone())),
            LocalProvider::new(alias),
        )
    } else {
        (
            Arc::new(LocalProvider::new(alias)),
            LocalProvider::new(root),
        )
    };
    let public = vp("/public");
    let backup_tag = UndoBackupTag::new(if same_textual_root {
        "same-root-fast-copy"
    } else if writer_is_direct {
        "direct-writer-fast-copy"
    } else {
        "alias-writer-fast-copy"
    })
    .expect("valid tag");

    provider_b
        .stash_undo_backup(&public, &backup_tag)
        .expect("discover backup name");
    let backup_name = std::fs::read_dir(dir.path())
        .expect("read root")
        .map(|entry| entry.expect("entry").file_name())
        .find(|name| name.to_string_lossy().starts_with(".quickthorn-undo-v1."))
        .expect("backup name");
    provider_b
        .restore_undo_backup(&public, &backup_tag)
        .expect("restore after name discovery");
    let backup = VPath::from_segments(vec![VfsName::from(backup_name.clone())]);

    let (locked_tx, locked_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let public_for_stash = public.clone();
    let tag_for_stash = backup_tag.clone();
    let stash_thread = thread::spawn(move || {
        let mut while_root_lock_is_held = || {
            locked_tx.send(()).expect("report held root lock");
            release_rx.recv().expect("release root lock");
        };
        provider_b.stash_undo_backup_with_lock_test_hook(
            &public_for_stash,
            &tag_for_stash,
            &mut while_root_lock_is_held,
        )
    });

    let (event_tx, event_rx) = mpsc::channel();
    let contention_tx = event_tx.clone();
    provider_a.set_mutation_lock_contention_hook(Some(Box::new(move || {
        contention_tx
            .send(PublicationEvent::Contended)
            .expect("report contention");
    })));
    let (staged_tx, staged_rx) = mpsc::channel();
    let (publish_tx, publish_rx) = mpsc::channel();
    let (result_tx, result_rx) = mpsc::channel();
    let copy_provider = Arc::clone(&provider_a);
    let copy_thread = thread::spawn(move || {
        let mut paused = false;
        let mut pause_after_staging = |_| {
            if !paused {
                staged_tx.send(()).expect("report staged copy");
                publish_rx.recv().expect("publish staged copy");
                paused = true;
            }
            true
        };
        let result = copy_provider.fast_copy(
            &vp("/source"),
            &backup,
            FastCopyOptions::default(),
            &mut pause_after_staging,
        );
        result_tx.send(result).expect("report fast-copy result");
        event_tx
            .send(PublicationEvent::Finished)
            .expect("report finished publication");
    });

    locked_rx.recv().expect("provider B holds root lock");
    staged_rx.recv().expect("provider A staged its copy");
    publish_tx.send(()).expect("attempt publication");
    let first_event = event_rx.recv().expect("publication event");
    release_tx.send(()).expect("release provider B");

    stash_thread
        .join()
        .expect("stash thread")
        .expect("provider B owns backup");
    copy_thread.join().expect("copy thread");
    assert_eq!(
        first_event,
        PublicationEvent::Contended,
        "publication must wait for the root lock before checking ownership"
    );
    assert!(matches!(
        result_rx.recv().expect("fast-copy result"),
        Err(VfsError::InvalidInput { .. })
    ));
    assert_eq!(
        std::fs::read(dir.path().join(&backup_name)).expect("owned backup survives"),
        b"original public bytes"
    );
    assert!(
        std::fs::read_dir(dir.path())
            .expect("read root after refusal")
            .all(|entry| !entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .starts_with(".quickthorn-staging.")),
        "refused publication removes staging residue"
    );
    provider_a
        .restore_undo_backup(&public, &backup_tag)
        .expect("restore original bytes");
    assert_eq!(
        std::fs::read(dir.path().join("public")).expect("restored public"),
        b"original public bytes"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn parent_root_fast_copy_publication_waits_for_child_root_stash() {
    assert_overlapping_fast_copy_publication_waits(true, false);
}

#[cfg(target_os = "linux")]
#[test]
fn child_root_fast_copy_publication_waits_for_parent_root_stash() {
    assert_overlapping_fast_copy_publication_waits(false, false);
}

#[cfg(target_os = "linux")]
#[test]
fn sibling_symlink_view_fast_copy_publication_waits_for_direct_root_stash() {
    assert_overlapping_fast_copy_publication_waits(true, true);
}

#[cfg(target_os = "linux")]
fn assert_overlapping_fast_copy_publication_waits(
    writer_is_parent: bool,
    via_sibling_symlink: bool,
) {
    #[derive(Debug, PartialEq, Eq)]
    enum PublicationEvent {
        Contended,
        Finished,
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let (parent_root, child_root, parent_segment) = if via_sibling_symlink {
        let first_root = dir.path().join("first");
        let second_root = dir.path().join("second");
        std::fs::create_dir(&first_root).expect("first sibling root");
        std::fs::create_dir(&second_root).expect("second sibling root");
        std::os::unix::fs::symlink(&second_root, first_root.join("into-second"))
            .expect("descendant symlink into sibling root");
        (first_root, second_root, "into-second")
    } else {
        let child_root = dir.path().join("child");
        std::fs::create_dir(&child_root).expect("child root");
        (dir.path().to_path_buf(), child_root, "child")
    };
    std::fs::write(child_root.join("source"), b"later nested fast-copy bytes").expect("source");
    std::fs::write(child_root.join("public"), b"original nested bytes").expect("public");
    let parent_public = vp(&format!("/{parent_segment}/public"));
    let child_public = vp("/public");
    let backup_tag = UndoBackupTag::new(if writer_is_parent && via_sibling_symlink {
        "sibling-symlink-fast-copy"
    } else if via_sibling_symlink {
        "sibling-direct-fast-copy"
    } else if writer_is_parent {
        "nested-parent-fast-copy"
    } else {
        "nested-child-fast-copy"
    })
    .expect("valid tag");
    let (writer_root, stasher_root, stasher_dest, writer_source) = if writer_is_parent {
        (
            parent_root.clone(),
            child_root.clone(),
            child_public.clone(),
            vp(&format!("/{parent_segment}/source")),
        )
    } else {
        (
            child_root.clone(),
            parent_root,
            parent_public.clone(),
            vp("/source"),
        )
    };
    let writer = Arc::new(LocalProvider::new(writer_root));
    let stasher = LocalProvider::new(stasher_root.clone());

    stasher
        .stash_undo_backup(&stasher_dest, &backup_tag)
        .expect("discover nested backup name");
    let backup_name = std::fs::read_dir(&child_root)
        .expect("read child root")
        .map(|entry| entry.expect("entry").file_name())
        .find(|name| name.to_string_lossy().starts_with(".quickthorn-undo-v1."))
        .expect("backup name");
    stasher
        .restore_undo_backup(&stasher_dest, &backup_tag)
        .expect("restore after name discovery");
    let writer_backup = if writer_is_parent {
        VPath::from_segments(vec![
            VfsName::from(parent_segment),
            VfsName::from(backup_name.clone()),
        ])
    } else {
        VPath::from_segments(vec![VfsName::from(backup_name.clone())])
    };

    let (locked_tx, locked_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let dest_for_stash = stasher_dest.clone();
    let tag_for_stash = backup_tag.clone();
    let stash_thread = thread::spawn(move || {
        let mut while_stasher_root_lock_is_held = || {
            locked_tx.send(()).expect("report stasher root lock");
            release_rx.recv().expect("release stasher root lock");
        };
        stasher.stash_undo_backup_with_lock_test_hook(
            &dest_for_stash,
            &tag_for_stash,
            &mut while_stasher_root_lock_is_held,
        )
    });

    let (event_tx, event_rx) = mpsc::channel();
    let contention_tx = event_tx.clone();
    writer.set_mutation_lock_contention_hook(Some(Box::new(move || {
        contention_tx
            .send(PublicationEvent::Contended)
            .expect("report nested-root contention");
    })));
    let (staged_tx, staged_rx) = mpsc::channel();
    let (publish_tx, publish_rx) = mpsc::channel();
    let (result_tx, result_rx) = mpsc::channel();
    let copy_provider = Arc::clone(&writer);
    let copy_thread = thread::spawn(move || {
        let mut paused = false;
        let mut pause_after_staging = |_| {
            if !paused {
                staged_tx.send(()).expect("report staged copy");
                publish_rx.recv().expect("publish staged copy");
                paused = true;
            }
            true
        };
        let result = copy_provider.fast_copy(
            &writer_source,
            &writer_backup,
            FastCopyOptions::default(),
            &mut pause_after_staging,
        );
        result_tx.send(result).expect("report fast-copy result");
        event_tx
            .send(PublicationEvent::Finished)
            .expect("report finished publication");
    });

    locked_rx.recv().expect("stasher holds hierarchy lock");
    staged_rx.recv().expect("writer staged its copy");
    publish_tx.send(()).expect("attempt nested publication");
    let first_event = event_rx.recv().expect("publication event");
    release_tx.send(()).expect("release stasher");

    stash_thread
        .join()
        .expect("stash thread")
        .expect("stasher owns nested backup");
    copy_thread.join().expect("copy thread");
    assert_eq!(
        first_event,
        PublicationEvent::Contended,
        "overlapping parent and child roots must contend"
    );
    assert!(matches!(
        result_rx.recv().expect("fast-copy result"),
        Err(VfsError::InvalidInput { .. })
    ));
    assert_eq!(
        std::fs::read(child_root.join(&backup_name)).expect("owned nested backup survives"),
        b"original nested bytes"
    );
    assert!(
        std::fs::read_dir(&child_root)
            .expect("read child root after refusal")
            .all(|entry| !entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .starts_with(".quickthorn-staging.")),
        "refused nested publication removes staging residue"
    );
    LocalProvider::new(stasher_root)
        .restore_undo_backup(&stasher_dest, &backup_tag)
        .expect("restore exact nested bytes");
    assert_eq!(
        std::fs::read(child_root.join("public")).expect("restored nested public"),
        b"original nested bytes"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn fast_copy_publication_refuses_when_bound_root_is_replaced_before_lock() {
    let parent = tempfile::tempdir().expect("temporary parent");
    let root = parent.path().join("provider-root");
    let accepted_root = parent.path().join("accepted-root");
    std::fs::create_dir(&root).expect("provider root");
    std::fs::write(root.join("source"), b"descriptor-bound fast-copy bytes").expect("source bytes");
    let provider = LocalProvider::new(root.clone());
    let mut replaced = false;
    let root_for_callback = root.clone();
    let accepted_for_callback = accepted_root.clone();
    let mut replace_after_staging = |_| {
        if !replaced {
            std::fs::rename(&root_for_callback, &accepted_for_callback)
                .expect("relocate accepted root");
            std::fs::create_dir(&root_for_callback).expect("install replacement root");
            std::fs::write(root_for_callback.join("published"), b"replacement bytes")
                .expect("replacement entry");
            replaced = true;
        }
        true
    };

    assert!(matches!(
        provider.fast_copy(
            &vp("/source"),
            &vp("/published"),
            FastCopyOptions::default(),
            &mut replace_after_staging,
        ),
        Err(VfsError::InvalidInput { .. })
    ));

    assert!(replaced, "copy callback must replace the textual root");
    assert_eq!(
        std::fs::read(root.join("published")).expect("replacement survives"),
        b"replacement bytes"
    );
    assert!(!accepted_root.join("published").exists());
    assert!(
        std::fs::read_dir(&accepted_root)
            .expect("accepted entries")
            .all(|entry| !entry
                .expect("accepted entry")
                .file_name()
                .to_string_lossy()
                .starts_with(".quickthorn-staging.")),
        "fast-copy publication removes descriptor-bound staging residue"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn child_fast_copy_refuses_when_parent_relocates_its_bound_root_first() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let child_root = dir.path().join("child");
    let relocated_root = dir.path().join("relocated");
    std::fs::create_dir(&child_root).expect("child root");
    std::fs::write(child_root.join("source"), b"accepted fast-copy bytes").expect("child source");
    std::fs::write(dir.path().join("holder"), b"parent lock holder").expect("holder entry");
    let child = Arc::new(LocalProvider::new(child_root.clone()));
    let parent = LocalProvider::new(dir.path().to_path_buf());
    let (contended_tx, contended_rx) = mpsc::channel();
    child.set_mutation_lock_contention_hook(Some(Box::new(move || {
        contended_tx
            .send(())
            .expect("report fast-copy publication waiting");
    })));
    let (result_tx, result_rx) = mpsc::channel();
    let mut child_thread = None;
    let child_root_for_hook = child_root.clone();
    let relocated_for_hook = relocated_root.clone();
    let mut relocate_while_parent_lock_is_held = || {
        let child_for_thread = Arc::clone(&child);
        let result_tx = result_tx.clone();
        child_thread = Some(thread::spawn(move || {
            let result = child_for_thread.fast_copy(
                &vp("/source"),
                &vp("/published"),
                FastCopyOptions::default(),
                &mut |_| true,
            );
            result_tx.send(result).expect("report fast-copy result");
        }));
        contended_rx
            .recv()
            .expect("fast-copy publication bound and waiting");
        std::fs::rename(&child_root_for_hook, &relocated_for_hook).expect("relocate child root");
        std::fs::create_dir(&child_root_for_hook).expect("install replacement child root");
        std::fs::write(child_root_for_hook.join("published"), b"replacement bytes")
            .expect("replacement publication path");
    };
    let holder_tag = UndoBackupTag::new("parent-first-fast-holder").expect("valid tag");

    parent
        .stash_undo_backup_with_lock_test_hook(
            &vp("/holder"),
            &holder_tag,
            &mut relocate_while_parent_lock_is_held,
        )
        .expect("parent completes its held mutation");
    child_thread
        .take()
        .expect("fast-copy thread started")
        .join()
        .expect("fast-copy thread");

    assert!(matches!(
        result_rx.recv().expect("fast-copy result"),
        Err(VfsError::InvalidInput { .. })
    ));
    assert_eq!(
        std::fs::read(child_root.join("published")).expect("replacement survives"),
        b"replacement bytes"
    );
    assert_eq!(
        std::fs::read(relocated_root.join("source")).expect("accepted source survives"),
        b"accepted fast-copy bytes"
    );
    assert!(
        std::fs::read_dir(&relocated_root)
            .expect("relocated entries")
            .all(|entry| {
                let name = entry.expect("relocated entry").file_name();
                name != "published" && !name.to_string_lossy().starts_with(".quickthorn-")
            }),
        "refused fast copy leaves no output or staging residue in the relocated root"
    );
    parent
        .restore_undo_backup(&vp("/holder"), &holder_tag)
        .expect("restore parent holder");
}
