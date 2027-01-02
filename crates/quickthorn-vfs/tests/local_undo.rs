//! Real-filesystem checks for local mutation proofs and private undo backups.

#![cfg(any(target_os = "linux", windows))]
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::ffi::OsString;
use std::fs;
#[cfg(unix)]
use std::io::BufRead;
use std::io::{Read, Seek, SeekFrom, Write};
#[cfg(unix)]
use std::os::fd::AsRawFd;
#[cfg(unix)]
use std::path::PathBuf;
#[cfg(unix)]
use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc, Barrier};
use std::thread;

use quickthorn_vfs::{
    DeleteMode, FileType, GuardedDeleteOutcome, ListOptions, LocalProvider, MountTable,
    MountedProvider, MutationProof, RenameOptions, UndoBackupTag, VPath, VfsError, VfsName,
    VfsProvider, WriteOptions,
};
use tempfile::TempDir;

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn provider() -> (LocalProvider, TempDir) {
    let dir = tempfile::tempdir().expect("temporary directory");
    (LocalProvider::new(dir.path().to_path_buf()), dir)
}

fn tag(text: &str) -> UndoBackupTag {
    UndoBackupTag::new(text).expect("valid undo tag")
}

fn write_file(provider: &LocalProvider, path: &VPath, bytes: &[u8]) {
    let mut handle = provider
        .write(path, WriteOptions::default())
        .expect("write must open");
    handle.write_all(bytes).expect("write bytes");
    handle.finish().expect("publish file");
}

fn read_file(provider: &LocalProvider, path: &VPath) -> Vec<u8> {
    let mut handle = provider.read(path).expect("read must open");
    handle.read_to_end().expect("read bytes")
}

fn listed_names(provider: &LocalProvider) -> Vec<OsString> {
    listed_names_at(provider, &VPath::root())
}

fn listed_names_at(provider: &LocalProvider, path: &VPath) -> Vec<OsString> {
    let mut names: Vec<OsString> = provider
        .list(path, ListOptions::default())
        .expect("list directory")
        .map(|entry| entry.expect("listed entry").name.as_os_str().to_owned())
        .collect();
    names.sort();
    names
}

fn real_names(dir: &TempDir) -> Vec<OsString> {
    let mut names: Vec<OsString> = fs::read_dir(dir.path())
        .expect("read real root")
        .map(|entry| entry.expect("real entry").file_name())
        .collect();
    names.sort();
    names
}

#[test]
fn file_proof_detects_same_size_bytes_and_unknown_or_missing_state() {
    let (provider, dir) = provider();
    let path = vp("/proof.bin");
    let before = b"first bytes";
    let after = b"other bytes";
    assert_eq!(before.len(), after.len(), "fixture must keep the same size");
    fs::write(dir.path().join("proof.bin"), before).expect("seed file");

    let proof = provider
        .capture_mutation_proof(&path)
        .expect("capture proof");
    fs::write(dir.path().join("proof.bin"), after).expect("same-size edit");

    assert!(!provider
        .mutation_proof_matches(&path, &proof)
        .expect("compare stale proof"));
    let unknown = MutationProof::new(u8::MAX, [0; MutationProof::TOKEN_LEN]);
    assert!(!provider
        .mutation_proof_matches(&path, &unknown)
        .expect("compare unknown scheme"));
    fs::remove_file(dir.path().join("proof.bin")).expect("remove fixture");
    assert!(!provider
        .mutation_proof_matches(&path, &proof)
        .expect("compare missing state"));
}

#[cfg(debug_assertions)]
#[test]
fn proof_capture_refuses_an_open_handle_mutation_during_hashing() {
    const CHUNK: usize = 64 * 1024;

    let (provider, dir) = provider();
    let path = vp("/torn-proof.bin");
    let real = dir.path().join("torn-proof.bin");
    fs::write(&real, vec![b'a'; CHUNK * 2]).expect("seed two proof chunks");
    fs::File::options()
        .write(true)
        .open(&real)
        .expect("open fixture for deterministic timestamp")
        .set_times(
            fs::FileTimes::new().set_modified(
                std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1),
            ),
        )
        .expect("set old initial modification time");
    let before = provider
        .capture_mutation_proof(&path)
        .expect("capture stable initial proof");
    let mut external = fs::OpenOptions::new()
        .write(true)
        .open(&real)
        .expect("open independent writer before capture");
    let mut mutate_unread_half = || {
        external
            .seek(SeekFrom::Start(CHUNK as u64))
            .expect("seek external writer");
        external
            .write_all(&vec![b'b'; CHUNK])
            .expect("mutate unread half");
        external.sync_all().expect("make external mutation visible");
    };

    assert!(matches!(
        provider.capture_mutation_proof_with_test_hook(&path, &mut mutate_unread_half),
        Err(VfsError::InvalidInput { .. })
    ));
    let after = provider
        .capture_mutation_proof(&path)
        .expect("capture stable final proof");
    assert_ne!(before, after, "the completed external mutation must differ");
}

#[cfg(debug_assertions)]
#[test]
fn guarded_delete_never_unlinks_an_open_handle_mutated_during_quarantine_hashing() {
    const CHUNK: usize = 64 * 1024;

    let (provider, dir) = provider();
    let path = vp("/quarantine-torn.bin");
    let real = dir.path().join("quarantine-torn.bin");
    fs::write(&real, vec![b'a'; CHUNK * 2]).expect("seed two proof chunks");
    fs::File::options()
        .write(true)
        .open(&real)
        .expect("open fixture for deterministic timestamp")
        .set_times(
            fs::FileTimes::new().set_modified(
                std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1),
            ),
        )
        .expect("set old initial modification time");
    let proof = provider
        .capture_mutation_proof(&path)
        .expect("capture stable initial proof");
    let mut external = fs::OpenOptions::new()
        .write(true)
        .open(&real)
        .expect("keep original inode open across quarantine");
    let mut mutate_quarantined_inode = || {
        external
            .seek(SeekFrom::Start(CHUNK as u64))
            .expect("seek external writer");
        external
            .write_all(&vec![b'b'; CHUNK])
            .expect("mutate quarantined inode");
        external.sync_all().expect("publish quarantined mutation");
    };

    assert!(matches!(
        provider.delete_if_proof_matches_with_test_hook(
            &path,
            DeleteMode::Single,
            &proof,
            &tag("quarantine-torn"),
            &mut mutate_quarantined_inode,
        ),
        Err(VfsError::InvalidInput { .. })
    ));
    assert!(
        !real.exists(),
        "changed inode must not be restored as valid"
    );
    let names = real_names(&dir);
    assert_eq!(names.len(), 2, "changed backup and marker are preserved");
    let backup = names
        .iter()
        .find(|name| name.to_string_lossy().starts_with(".quickthorn-undo-v1."))
        .expect("preserved backup");
    let bytes = fs::read(dir.path().join(backup)).expect("read preserved changed backup");
    assert_eq!(&bytes[..CHUNK], vec![b'a'; CHUNK].as_slice());
    assert_eq!(&bytes[CHUNK..], vec![b'b'; CHUNK].as_slice());
}

#[test]
fn directory_child_set_proof_is_order_independent_and_guards_single_delete() {
    let (provider, dir) = provider();
    let path = vp("/folder");
    fs::create_dir(dir.path().join("folder")).expect("create folder");
    fs::write(dir.path().join("folder/b.txt"), b"b").expect("seed b");
    fs::write(dir.path().join("folder/a.txt"), b"a").expect("seed a");

    let proof = provider
        .capture_mutation_proof(&path)
        .expect("capture directory proof");
    let guarded_tag = tag("directory-stale");
    assert!(provider
        .mutation_proof_matches(&path, &proof)
        .expect("unchanged directory matches"));
    fs::write(dir.path().join("folder/c.txt"), b"c").expect("add child");
    assert!(!provider
        .mutation_proof_matches(&path, &proof)
        .expect("changed child set is stale"));
    assert_eq!(
        provider
            .delete_if_proof_matches(&path, DeleteMode::Single, &proof, &guarded_tag)
            .expect("guarded stale delete"),
        GuardedDeleteOutcome::Stale
    );
    assert!(dir.path().join("folder/c.txt").exists());

    fs::remove_dir_all(dir.path().join("folder")).expect("remove changed folder");
    fs::create_dir(dir.path().join("empty")).expect("create empty folder");
    let empty = vp("/empty");
    let empty_proof = provider
        .capture_mutation_proof(&empty)
        .expect("capture empty directory proof");
    let empty_tag = tag("directory-match");
    assert_eq!(
        provider
            .delete_if_proof_matches(&empty, DeleteMode::Single, &empty_proof, &empty_tag)
            .expect("guarded matching delete"),
        GuardedDeleteOutcome::Deleted
    );
    assert!(!dir.path().join("empty").exists());
}

#[test]
fn a_new_folder_comes_with_the_proof_a_later_look_gives() {
    let (provider, dir) = provider();
    fs::write(dir.path().join("file"), b"x").expect("write file");
    let folder = vp("/new");
    let proof = provider
        .mkdir_with_proof(&folder)
        .expect("create folder")
        .expect("prove folder");
    assert_eq!(
        provider
            .capture_mutation_proof(&folder)
            .expect("look again"),
        proof
    );
    for (path, refused) in [
        ("/new", "exists"),
        ("/none/x", "missing"),
        ("/file/x", "file"),
    ] {
        let plain = provider.mkdir(&vp(path)).expect_err(refused);
        let proven = provider.mkdir_with_proof(&vp(path)).expect_err(refused);
        assert_eq!(plain, proven, "{refused}");
    }
    fs::write(dir.path().join("new/inside"), b"x").expect("fill folder");
    assert_ne!(
        provider
            .capture_mutation_proof(&folder)
            .expect("look again"),
        proof,
        "a folder with something in it is no longer the one we made"
    );
}

#[test]
fn backup_is_hidden_byte_exact_and_refuses_every_direct_vfs_path() {
    let (provider, dir) = provider();
    let dest = vp("/replace.bin");
    let original: Vec<u8> = (0..=255).collect();
    write_file(&provider, &dest, &original);

    provider
        .stash_undo_backup(&dest, &tag("journal-one"))
        .expect("stash backup");
    assert!(listed_names(&provider).is_empty());
    let names = real_names(&dir);
    assert_eq!(names.len(), 2, "backup and ownership marker must exist");
    for name in &names {
        let internal = VPath::from_segments(vec![VfsName::from(name.clone())]);
        assert!(matches!(
            provider.metadata(&internal),
            Err(VfsError::NotFound { .. })
        ));
        assert!(matches!(
            provider.read(&internal),
            Err(VfsError::NotFound { .. })
        ));
        assert!(matches!(
            provider.write(&internal, WriteOptions::default()),
            Err(VfsError::NotFound { .. })
        ));
        assert!(matches!(
            provider.delete(&internal, DeleteMode::Recursive),
            Err(VfsError::NotFound { .. })
        ));
        assert!(matches!(
            provider.rename(&internal, &vp("/escape"), RenameOptions::default()),
            Err(VfsError::NotFound { .. })
        ));
        assert!(matches!(
            provider.rename(&vp("/escape"), &internal, RenameOptions::default()),
            Err(VfsError::NotFound { .. })
        ));
        assert!(matches!(
            provider.to_os_path(&internal),
            Err(VfsError::NotFound { .. })
        ));
    }
    assert_eq!(real_names(&dir), names, "refusals must keep the backup");

    provider
        .restore_undo_backup(&dest, &tag("journal-one"))
        .expect("restore backup");
    assert_eq!(read_file(&provider, &dest), original);
}

#[cfg(debug_assertions)]
#[test]
fn repeated_listing_reads_no_owned_backup_content() {
    let (provider, dir) = provider();
    let dest = vp("/listing-work.bin");
    write_file(&provider, &dest, &vec![b'x'; 128 * 1024]);
    provider
        .stash_undo_backup(&dest, &tag("listing-work"))
        .expect("stash listing fixture");
    fs::create_dir_all(dir.path().join("listing-tree/deep")).expect("listing tree");
    fs::write(
        dir.path().join("listing-tree/deep/child"),
        b"recursive bytes",
    )
    .expect("recursive listing fixture");
    provider
        .stash_undo_backup(&vp("/listing-tree"), &tag("listing-tree-work"))
        .expect("stash recursive listing fixture");

    LocalProvider::reset_proof_io_test_counts();
    LocalProvider::reset_backup_fingerprint_test_count();
    for _ in 0..3 {
        assert!(listed_names(&provider).is_empty());
    }
    assert_eq!(
        LocalProvider::proof_io_test_counts(),
        (0, 0),
        "listing may inspect marker and metadata but must not open or read backup content"
    );
    assert_eq!(
        LocalProvider::backup_fingerprint_test_count(),
        0,
        "listing must not compute file or recursive backup fingerprints"
    );
}

#[test]
fn exact_tags_and_destination_names_isolate_backups_and_discard_is_idempotent() {
    let (provider, dir) = provider();
    let first_dest = vp("/first.txt");
    let second_dest = vp("/second.txt");
    let shared = tag("shared-tag");
    write_file(&provider, &first_dest, b"first destination");
    write_file(&provider, &second_dest, b"second destination");
    provider
        .stash_undo_backup(&first_dest, &shared)
        .expect("stash first destination");
    provider
        .stash_undo_backup(&second_dest, &shared)
        .expect("stash second destination");
    assert_eq!(
        real_names(&dir).len(),
        4,
        "each destination has a distinct backup and marker"
    );
    provider
        .restore_undo_backup(&first_dest, &shared)
        .expect("restore first destination");
    assert_eq!(read_file(&provider, &first_dest), b"first destination");

    let old = tag("old-slot");
    let current = tag("current-slot");
    write_file(&provider, &first_dest, b"old slot");
    provider
        .stash_undo_backup(&first_dest, &old)
        .expect("stash old tag");
    write_file(&provider, &first_dest, b"current slot");
    provider
        .stash_undo_backup(&first_dest, &current)
        .expect("stash current tag");
    provider
        .discard_undo_backup(&first_dest, &old)
        .expect("discard exact old tag");
    provider
        .discard_undo_backup(&first_dest, &old)
        .expect("repeat discard is harmless");
    provider
        .restore_undo_backup(&first_dest, &current)
        .expect("restore untouched current tag");
    assert_eq!(read_file(&provider, &first_dest), b"current slot");
    provider
        .restore_undo_backup(&second_dest, &shared)
        .expect("restore second destination");
    assert_eq!(read_file(&provider, &second_dest), b"second destination");
}

#[test]
fn occupied_restore_and_stash_keep_both_entries_for_retry() {
    let (provider, _dir) = provider();
    let dest = vp("/occupied.txt");
    let backup_tag = tag("occupied");
    write_file(&provider, &dest, b"original");
    provider
        .stash_undo_backup(&dest, &backup_tag)
        .expect("stash original");
    write_file(&provider, &dest, b"occupant");

    assert!(matches!(
        provider.restore_undo_backup(&dest, &backup_tag),
        Err(VfsError::AlreadyExists { .. })
    ));
    assert_eq!(read_file(&provider, &dest), b"occupant");
    assert!(matches!(
        provider.stash_undo_backup(&dest, &backup_tag),
        Err(VfsError::AlreadyExists { .. })
    ));
    assert_eq!(read_file(&provider, &dest), b"occupant");

    provider
        .delete(&dest, DeleteMode::Single)
        .expect("remove occupant");
    provider
        .restore_undo_backup(&dest, &backup_tag)
        .expect("retry retained backup");
    assert_eq!(read_file(&provider, &dest), b"original");
}

#[test]
fn malformed_lookalike_remains_public_and_untouched() {
    let (provider, _dir) = provider();
    let dest = vp("/data.txt");
    let lookalike = vp("/.quickthorn-undo-v1.not-a-complete-backup");
    write_file(&provider, &lookalike, b"user bytes");
    write_file(&provider, &dest, b"backup bytes");
    let backup_tag = tag("lookalike-check");
    provider
        .stash_undo_backup(&dest, &backup_tag)
        .expect("stash backup");
    provider
        .discard_undo_backup(&dest, &backup_tag)
        .expect("discard exact backup");

    assert_eq!(
        listed_names(&provider),
        vec![OsString::from(".quickthorn-undo-v1.not-a-complete-backup")]
    );
    assert_eq!(read_file(&provider, &lookalike), b"user bytes");
}

#[test]
fn directory_backup_restores_its_shape_and_children() {
    let (provider, dir) = provider();
    let dest = vp("/tree");
    fs::create_dir(dir.path().join("tree")).expect("create destination directory");
    fs::create_dir(dir.path().join("tree/nested")).expect("create nested directory");
    fs::write(dir.path().join("tree/nested/data.bin"), b"nested bytes").expect("write nested file");
    let backup_tag = tag("directory-shape");

    provider
        .stash_undo_backup(&dest, &backup_tag)
        .expect("stash directory tree");
    assert!(listed_names(&provider).is_empty());
    provider
        .restore_undo_backup(&dest, &backup_tag)
        .expect("restore directory tree");

    assert_eq!(
        provider
            .metadata(&dest)
            .expect("directory metadata")
            .file_type,
        FileType::Dir
    );
    assert_eq!(
        fs::read(dir.path().join("tree/nested/data.bin")).expect("read nested file"),
        b"nested bytes"
    );
}

#[cfg(unix)]
#[test]
fn symlink_proof_describes_the_link_target_not_target_file_bytes() {
    use std::os::unix::fs::symlink;

    let (provider, dir) = provider();
    fs::write(dir.path().join("target-a"), b"same target bytes").expect("write target a");
    fs::write(dir.path().join("target-b"), b"same target bytes").expect("write target b");
    symlink("target-a", dir.path().join("link")).expect("create symlink");
    let link = vp("/link");
    let proof = provider
        .capture_mutation_proof(&link)
        .expect("capture symlink proof");

    fs::remove_file(dir.path().join("link")).expect("remove old symlink");
    symlink("target-b", dir.path().join("link")).expect("replace symlink target");

    assert!(!provider
        .mutation_proof_matches(&link, &proof)
        .expect("compare changed symlink"));
    assert_eq!(
        fs::read(dir.path().join("link")).expect("follow new link"),
        b"same target bytes"
    );
}

// macOS refuses to create a name that is not UTF-8.
#[cfg(target_os = "linux")]
#[test]
fn non_utf8_destination_round_trips_through_an_exact_backup() {
    use std::os::unix::ffi::OsStringExt;

    let (provider, _dir) = provider();
    let name = VfsName::from(OsString::from_vec(b"non-utf8-\xff.bin".to_vec()));
    let dest = VPath::from_segments(vec![name]);
    let bytes = b"exact non-utf8 destination bytes";
    write_file(&provider, &dest, bytes);
    let backup_tag = tag("non-utf8");

    provider
        .stash_undo_backup(&dest, &backup_tag)
        .expect("stash non-UTF-8 destination");
    assert!(listed_names(&provider).is_empty());
    provider
        .restore_undo_backup(&dest, &backup_tag)
        .expect("restore non-UTF-8 destination");
    assert_eq!(read_file(&provider, &dest), bytes);
}

#[test]
fn complete_but_unowned_internal_lookalikes_stay_public() {
    let (provider, dir) = provider();
    let suffix = "user.0123456789abcdef0123456789abcdef";
    let backup_name = format!(".quickthorn-undo-v1.{suffix}");
    let marker_name = format!(".quickthorn-undo-owner-v1.{suffix}");
    fs::write(dir.path().join(&backup_name), b"user backup lookalike")
        .expect("write backup lookalike");
    fs::write(dir.path().join(&marker_name), b"user marker lookalike")
        .expect("write marker lookalike");
    let backup = vp(&format!("/{backup_name}"));
    let marker = vp(&format!("/{marker_name}"));

    assert_eq!(
        listed_names(&provider),
        vec![OsString::from(&marker_name), OsString::from(&backup_name)]
    );
    assert_eq!(read_file(&provider, &backup), b"user backup lookalike");
    assert_eq!(read_file(&provider, &marker), b"user marker lookalike");
    provider
        .delete(&backup, DeleteMode::Single)
        .expect("delete public backup lookalike");
    provider
        .delete(&marker, DeleteMode::Single)
        .expect("delete public marker lookalike");
    assert!(listed_names(&provider).is_empty());
}

#[test]
fn owned_backup_remains_private_after_provider_restart() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let dest = vp("/restart.txt");
    let backup_tag = tag("restart-owner");
    let first = LocalProvider::new(dir.path().to_path_buf());
    write_file(&first, &dest, b"persisted private bytes");
    first
        .stash_undo_backup(&dest, &backup_tag)
        .expect("stash before restart");
    drop(first);

    assert_eq!(
        fs::read_dir(dir.path()).expect("read root").count(),
        2,
        "an owned backup needs its persisted ownership marker"
    );
    let restarted = LocalProvider::new(dir.path().to_path_buf());
    assert!(listed_names(&restarted).is_empty());
    restarted
        .restore_undo_backup(&dest, &backup_tag)
        .expect("restore after restart");
    assert_eq!(read_file(&restarted, &dest), b"persisted private bytes");
}

#[test]
fn guarded_recursive_directory_delete_is_refused() {
    let (provider, dir) = provider();
    let tree = vp("/guarded-tree");
    fs::create_dir(dir.path().join("guarded-tree")).expect("create guarded tree");
    let proof = provider
        .capture_mutation_proof(&tree)
        .expect("capture tree proof");
    let guarded_tag = tag("recursive-refusal");

    assert!(provider
        .delete_if_proof_matches(&tree, DeleteMode::Recursive, &proof, &guarded_tag)
        .is_err());
    assert!(dir.path().join("guarded-tree").is_dir());
}

#[test]
fn ancestor_delete_and_rename_preserve_nested_owned_backups() {
    let (provider, dir) = provider();
    let parent = vp("/delete-parent");
    let nested = vp("/delete-parent/nested.txt");
    fs::create_dir(dir.path().join("delete-parent")).expect("create delete parent");
    write_file(&provider, &nested, b"nested delete bytes");
    provider
        .stash_undo_backup(&nested, &tag("nested-delete"))
        .expect("stash nested delete backup");
    let nested_backup = fs::read_dir(dir.path().join("delete-parent"))
        .expect("read delete parent")
        .map(|entry| entry.expect("nested entry").path())
        .find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(".quickthorn-undo-v1."))
        })
        .expect("nested backup path");

    assert!(provider
        .stash_undo_backup(&parent, &tag("parent-stash"))
        .is_err());
    assert!(provider.delete(&parent, DeleteMode::Recursive).is_err());
    assert_eq!(
        fs::read(&nested_backup).expect("read preserved nested delete backup"),
        b"nested delete bytes"
    );

    let rename_parent = vp("/rename-parent");
    let rename_nested = vp("/rename-parent/nested.txt");
    let rename_tag = tag("nested-rename");
    fs::create_dir(dir.path().join("rename-parent")).expect("create rename parent");
    write_file(&provider, &rename_nested, b"nested rename bytes");
    provider
        .stash_undo_backup(&rename_nested, &rename_tag)
        .expect("stash nested rename backup");
    let rename_backup = fs::read_dir(dir.path().join("rename-parent"))
        .expect("read rename parent")
        .map(|entry| entry.expect("nested entry").path())
        .find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(".quickthorn-undo-v1."))
        })
        .expect("nested rename backup path");

    provider
        .rename(
            &rename_parent,
            &vp("/moved-parent"),
            RenameOptions::default(),
        )
        .expect("ancestor rename carries private backup in O(1)");
    assert!(listed_names_at(&provider, &vp("/moved-parent")).is_empty());
    assert_eq!(
        fs::read(
            dir.path()
                .join("moved-parent")
                .join(rename_backup.file_name().expect("backup basename"))
        )
        .expect("read carried nested rename backup"),
        b"nested rename bytes"
    );
    provider
        .rename(
            &vp("/moved-parent"),
            &rename_parent,
            RenameOptions::default(),
        )
        .expect("restore ancestor address before backup restore");
    provider
        .restore_undo_backup(&rename_nested, &rename_tag)
        .expect("restore exact nested bytes by recorded path and tag");
    assert_eq!(read_file(&provider, &rename_nested), b"nested rename bytes");
}

#[test]
fn replacement_injected_after_quarantine_is_never_deleted() {
    const SPARSE_LEN: u64 = 128 * 1024 * 1024;

    let (provider, dir) = provider();
    let path = vp("/racing.bin");
    fs::File::create(dir.path().join("racing.bin"))
        .expect("create sparse file")
        .set_len(SPARSE_LEN)
        .expect("size sparse file");
    let proof = provider
        .capture_mutation_proof(&path)
        .expect("capture sparse proof");
    let public_path = dir.path().join("racing.bin");
    let barrier = Arc::new(Barrier::new(2));
    let thread_barrier = Arc::clone(&barrier);
    let (injected_tx, injected_rx) = mpsc::channel();
    let injector = thread::spawn(move || {
        thread_barrier.wait();
        while public_path.exists() {
            thread::yield_now();
        }
        fs::write(&public_path, b"new occupant").expect("inject replacement");
        injected_tx.send(()).expect("report injection");
    });
    barrier.wait();

    let outcome = provider
        .delete_if_proof_matches(&path, DeleteMode::Single, &proof, &tag("racing-match"))
        .expect("guarded delete original");
    injected_rx.recv().expect("replacement was injected");
    injector.join().expect("injector thread");

    assert_eq!(outcome, GuardedDeleteOutcome::Deleted);
    assert_eq!(
        fs::read(dir.path().join("racing.bin")).expect("read occupant"),
        b"new occupant"
    );
}

#[test]
fn stale_guarded_delete_refuses_before_namespace_mutation() {
    const SPARSE_LEN: u64 = 128 * 1024 * 1024;

    let (provider, dir) = provider();
    let path = vp("/stale-race.bin");
    let real = dir.path().join("stale-race.bin");
    fs::File::create(&real)
        .expect("create sparse file")
        .set_len(SPARSE_LEN)
        .expect("size sparse file");
    let proof = provider
        .capture_mutation_proof(&path)
        .expect("capture sparse proof");
    let mut changed = fs::OpenOptions::new()
        .write(true)
        .open(&real)
        .expect("open sparse file for change");
    changed.write_all(b"changed").expect("change sparse prefix");
    changed.sync_all().expect("publish sparse change");
    drop(changed);

    assert_eq!(
        provider
            .delete_if_proof_matches(&path, DeleteMode::Single, &proof, &tag("racing-stale"))
            .expect("stale proof check"),
        GuardedDeleteOutcome::Stale
    );
    assert_eq!(
        &fs::read(&real).expect("read changed public entry")[..7],
        b"changed"
    );
    assert_eq!(
        listed_names(&provider),
        vec![OsString::from("stale-race.bin")],
        "stale refusal creates no private recovery pair"
    );
    assert_eq!(real_names(&dir).len(), 1);

    let mut restored = fs::File::open(&real).expect("open preserved sparse file");
    let mut prefix = [0_u8; 7];
    restored
        .read_exact(&mut prefix)
        .expect("read changed prefix");
    restored
        .seek(SeekFrom::End(0))
        .expect("measure restored file");
    assert_eq!(&prefix, b"changed");
    assert_eq!(
        restored.stream_position().expect("restored length"),
        SPARSE_LEN
    );
}

#[test]
fn mounted_provider_forwards_the_exact_guarded_delete_tag() {
    let dir = tempfile::tempdir().expect("temporary directory");
    fs::write(dir.path().join("mounted.txt"), b"mounted bytes").expect("write mounted file");
    let mut table = MountTable::new();
    table.mount(
        vp("/mount"),
        Arc::new(LocalProvider::new(dir.path().to_path_buf())),
    );
    let mounted = MountedProvider::new(table);
    let path = vp("/mount/mounted.txt");
    let proof = mounted
        .capture_mutation_proof(&path)
        .expect("capture routed proof");

    assert_eq!(
        mounted
            .delete_if_proof_matches(&path, DeleteMode::Single, &proof, &tag("mounted-exact"),)
            .expect("routed guarded delete"),
        GuardedDeleteOutcome::Deleted
    );
    assert!(real_names(&dir).is_empty());
}

#[test]
fn mounted_provider_delegates_exact_discard_after_an_ancestor_moves() {
    let dir = tempfile::tempdir().expect("temporary directory");
    fs::create_dir(dir.path().join("parent")).expect("parent directory");
    fs::write(dir.path().join("parent/value"), b"owned bytes").expect("owned value");
    let mut table = MountTable::new();
    table.mount(
        vp("/mount"),
        Arc::new(LocalProvider::new(dir.path().to_path_buf())),
    );
    let mounted = MountedProvider::new(table);
    let dest = vp("/mount/parent/value");
    let backup_tag = tag("mounted-moved-discard");
    mounted
        .stash_undo_backup(&dest, &backup_tag)
        .expect("stash through mount");
    mounted
        .rename(
            &vp("/mount/parent"),
            &vp("/mount/moved"),
            RenameOptions::default(),
        )
        .expect("move backup ancestor through mount");
    assert!(
        !mounted
            .capabilities_at(&dest)
            .expect("missing ancestor capabilities")
            .undo_backup,
        "path reporting stays fail-closed after the ancestor moves"
    );

    mounted
        .discard_undo_backup(&dest, &backup_tag)
        .expect("provider recovers and discards the exact moved pair");
    assert!(
        fs::read_dir(dir.path().join("moved"))
            .expect("moved directory")
            .next()
            .is_none(),
        "exact backup and marker are removed"
    );
}

#[test]
fn mounted_provider_delegates_exact_restore_after_an_ancestor_moves() {
    let dir = tempfile::tempdir().expect("temporary directory");
    fs::create_dir(dir.path().join("parent")).expect("parent directory");
    fs::write(dir.path().join("parent/value"), b"owned bytes").expect("owned value");
    let mut table = MountTable::new();
    table.mount(
        vp("/mount"),
        Arc::new(LocalProvider::new(dir.path().to_path_buf())),
    );
    let mounted = MountedProvider::new(table);
    let dest = vp("/mount/parent/value");
    let backup_tag = tag("mounted-moved-restore");
    mounted
        .stash_undo_backup(&dest, &backup_tag)
        .expect("stash through mount");
    mounted
        .rename(
            &vp("/mount/parent"),
            &vp("/mount/moved"),
            RenameOptions::default(),
        )
        .expect("move backup ancestor through mount");

    assert!(matches!(
        mounted.restore_undo_backup(&dest, &backup_tag),
        Err(VfsError::NotFound { .. })
    ));
    assert_eq!(
        fs::read_dir(dir.path().join("moved"))
            .expect("preserved moved pair")
            .count(),
        2,
        "the local provider's restore refusal preserves its exact pair"
    );
    mounted
        .discard_undo_backup(&dest, &backup_tag)
        .expect("delegated cleanup remains available");
}

#[test]
fn exact_unmarked_backup_lookalike_is_never_adopted_restored_or_discarded() {
    let (provider, dir) = provider();
    let dest = vp("/unmarked.txt");
    let backup_tag = tag("unmarked-exact");
    write_file(&provider, &dest, b"name discovery bytes");
    provider
        .stash_undo_backup(&dest, &backup_tag)
        .expect("create one legitimate pair to discover its exact names");
    let names = real_names(&dir);
    let backup_name = names
        .iter()
        .find(|name| name.to_string_lossy().starts_with(".quickthorn-undo-v1."))
        .expect("exact backup name")
        .clone();
    provider
        .restore_undo_backup(&dest, &backup_tag)
        .expect("remove the legitimate pair");
    provider
        .delete(&dest, DeleteMode::Single)
        .expect("vacate public destination");

    let backup_real = dir.path().join(&backup_name);
    fs::write(&backup_real, b"unowned user bytes").expect("write exact unmarked lookalike");
    let backup_vpath = VPath::from_segments(vec![VfsName::from(backup_name.clone())]);
    let before = real_names(&dir);

    assert!(matches!(
        provider.stash_undo_backup(&dest, &backup_tag),
        Err(VfsError::AlreadyExists { .. })
    ));
    assert_eq!(real_names(&dir), before, "stash collision changes nothing");
    assert_eq!(listed_names(&provider), vec![backup_name.clone()]);
    assert_eq!(read_file(&provider, &backup_vpath), b"unowned user bytes");
    assert!(matches!(
        provider.restore_undo_backup(&dest, &backup_tag),
        Err(VfsError::NotFound { .. })
    ));
    provider
        .discard_undo_backup(&dest, &backup_tag)
        .expect("discard ignores an unowned lookalike");
    assert_eq!(
        fs::read(&backup_real).expect("lookalike survives"),
        b"unowned user bytes"
    );
    provider
        .delete(&backup_vpath, DeleteMode::Single)
        .expect("lookalike stays ordinary public data");
}

#[test]
fn fully_marked_backup_is_idempotently_recoverable_after_restart() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let dest = vp("/marked-restart.txt");
    let backup_tag = tag("marked-restart");
    let first = LocalProvider::new(dir.path().to_path_buf());
    write_file(&first, &dest, b"marked restart bytes");
    first
        .stash_undo_backup(&dest, &backup_tag)
        .expect("stash before restart");
    drop(first);

    let restarted = LocalProvider::new(dir.path().to_path_buf());
    restarted
        .stash_undo_backup(&dest, &backup_tag)
        .expect("exact marked stash retry is idempotent");
    assert!(listed_names(&restarted).is_empty());
    restarted
        .restore_undo_backup(&dest, &backup_tag)
        .expect("restore marked retry");
    assert_eq!(read_file(&restarted, &dest), b"marked restart bytes");
}

#[test]
fn marker_published_before_move_completes_safely_after_restart() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let dest = vp("/marker-first.txt");
    let backup_tag = tag("marker-first");
    let first = LocalProvider::new(dir.path().to_path_buf());
    write_file(&first, &dest, b"marker-first bytes");
    first
        .stash_undo_backup(&dest, &backup_tag)
        .expect("create legitimate pair to capture marker");
    let marker = fs::read_dir(dir.path())
        .expect("read root")
        .map(|entry| entry.expect("internal entry").path())
        .find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(".quickthorn-undo-owner-v1."))
        })
        .expect("ownership marker");
    let marker_bytes = fs::read(&marker).expect("read ownership marker");
    first
        .restore_undo_backup(&dest, &backup_tag)
        .expect("restore destination before crash fixture");
    fs::write(&marker, marker_bytes).expect("publish marker before simulated crash");
    drop(first);

    let restarted = LocalProvider::new(dir.path().to_path_buf());
    restarted
        .stash_undo_backup(&dest, &backup_tag)
        .expect("complete marker-first stash after restart");
    assert!(listed_names(&restarted).is_empty());
    restarted
        .restore_undo_backup(&dest, &backup_tag)
        .expect("restore completed marker-first stash");
    assert_eq!(read_file(&restarted, &dest), b"marker-first bytes");
}

#[cfg(debug_assertions)]
#[test]
fn changed_stash_is_rolled_back_to_its_public_destination() {
    let (provider, dir) = provider();
    let dest = vp("/changed-during-stash.bin");
    let real = dir.path().join("changed-during-stash.bin");
    fs::write(&real, b"before").expect("seed destination");
    // Both writes can fall into one tick of the Windows clock, and the size is
    // the same, so an unaged file would sometimes look unchanged. Through its
    // own handle: Windows stops updating the time for writes of the one used.
    fs::OpenOptions::new()
        .write(true)
        .open(&real)
        .and_then(|file| {
            file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000))
        })
        .expect("age destination");
    let mut external = fs::OpenOptions::new()
        .write(true)
        .open(&real)
        .expect("keep destination inode open across quarantine");
    let mut change_quarantined_inode = || {
        external
            .seek(SeekFrom::Start(0))
            .expect("seek quarantined inode");
        external
            .write_all(b"after!")
            .expect("change quarantined inode");
        external.sync_all().expect("publish external change");
    };

    let error = provider
        .stash_undo_backup_with_test_hook(
            &dest,
            &tag("changed-during-stash"),
            &mut change_quarantined_inode,
        )
        .expect_err("changed stash must fail");

    assert!(matches!(error, VfsError::InvalidInput { .. }));
    assert_eq!(read_file(&provider, &dest), b"after!");
    assert_eq!(
        provider
            .metadata(&dest)
            .expect("rolled-back metadata")
            .file_type,
        FileType::File
    );
    assert_eq!(
        listed_names(&provider),
        vec![OsString::from("changed-during-stash.bin")]
    );
    assert_eq!(real_names(&dir), listed_names(&provider));

    let renamed = vp("/ordinary-rename.bin");
    provider
        .rename(&dest, &renamed, RenameOptions::default())
        .expect("ordinary operation after rollback");
    assert_eq!(read_file(&provider, &renamed), b"after!");
}

#[cfg(debug_assertions)]
#[test]
fn changed_stash_collision_preserves_a_public_recovery_entry() {
    let (provider, dir) = provider();
    let dest = vp("/stash-collision.bin");
    let real = dir.path().join("stash-collision.bin");
    fs::write(&real, b"before").expect("seed destination");
    // Aged for the same reason as in the test above.
    fs::OpenOptions::new()
        .write(true)
        .open(&real)
        .and_then(|file| {
            file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000))
        })
        .expect("age destination");
    let mut external = fs::OpenOptions::new()
        .write(true)
        .open(&real)
        .expect("keep destination inode open across quarantine");
    let collision_path = real.clone();
    let mut change_and_occupy_destination = || {
        external
            .seek(SeekFrom::Start(0))
            .expect("seek quarantined inode");
        external
            .write_all(b"after!")
            .expect("change quarantined inode");
        external.sync_all().expect("publish external change");
        fs::write(&collision_path, b"collision occupant").expect("create public occupant");
    };

    let error = provider
        .stash_undo_backup_with_test_hook(
            &dest,
            &tag("stash-collision"),
            &mut change_and_occupy_destination,
        )
        .expect_err("changed stash with an occupant must fail");

    let VfsError::Other { message } = error else {
        panic!("collision must return a recovery error, got {error:?}");
    };
    assert!(message.contains(&dest.display()));
    assert!(message.contains("recovery"));
    assert_eq!(read_file(&provider, &dest), b"collision occupant");

    let names = listed_names(&provider);
    assert_eq!(names, real_names(&dir), "invalid marker must be removed");
    let recovery_name = names
        .into_iter()
        .find(|name| name.to_string_lossy().starts_with(".quickthorn-undo-v1."))
        .expect("public recovery entry");
    assert!(message.contains(recovery_name.to_string_lossy().as_ref()));
    let recovery = vp(&format!("/{}", recovery_name.to_string_lossy()));
    assert_eq!(read_file(&provider, &recovery), b"after!");
    assert_eq!(
        provider
            .metadata(&recovery)
            .expect("public recovery metadata")
            .file_type,
        FileType::File
    );

    provider
        .delete(&dest, DeleteMode::Single)
        .expect("remove collision occupant");
    provider
        .rename(&recovery, &dest, RenameOptions::default())
        .expect("recover quarantined entry through ordinary VFS rename");
    assert_eq!(read_file(&provider, &dest), b"after!");
}

#[test]
fn streamed_write_opened_before_backup_ownership_cannot_publish_over_it() {
    let (provider, dir) = provider();
    let dest = vp("/stream-publication.txt");
    let backup_tag = tag("stream-publication");
    write_file(&provider, &dest, b"original public bytes");

    provider
        .stash_undo_backup(&dest, &backup_tag)
        .expect("discover deterministic backup name");
    let backup_name = real_names(&dir)
        .into_iter()
        .find(|name| name.to_string_lossy().starts_with(".quickthorn-undo-v1."))
        .expect("backup name");
    let marker_name = real_names(&dir)
        .into_iter()
        .find(|name| {
            name.to_string_lossy()
                .starts_with(".quickthorn-undo-owner-v1.")
        })
        .expect("marker name");
    provider
        .restore_undo_backup(&dest, &backup_tag)
        .expect("restore after name discovery");

    let backup_vpath = VPath::from_segments(vec![VfsName::from(backup_name.clone())]);
    let mut stale_write = provider
        .write(&backup_vpath, WriteOptions::default())
        .expect("open write while exact backup name is unowned");
    stale_write
        .write_all(b"later streamed bytes")
        .expect("stage streamed bytes");
    provider
        .stash_undo_backup(&dest, &backup_tag)
        .expect("make exact destination an owned backup");
    let backup_real = dir.path().join(&backup_name);
    let marker_real = dir.path().join(&marker_name);
    let marker_before = fs::read(&marker_real).expect("read marker before publication");

    assert!(matches!(
        stale_write.finish(),
        Err(VfsError::InvalidInput { .. })
    ));
    assert_eq!(
        fs::read(&backup_real).expect("owned backup survives refused publication"),
        b"original public bytes"
    );
    assert_eq!(
        fs::read(&marker_real).expect("ownership marker survives refused publication"),
        marker_before
    );
    assert!(
        real_names(&dir)
            .iter()
            .all(|name| !name.to_string_lossy().starts_with(".quickthorn-staging.")),
        "refused publication removes only its staging file"
    );

    provider
        .restore_undo_backup(&dest, &backup_tag)
        .expect("restore preserved backup");
    assert_eq!(read_file(&provider, &dest), b"original public bytes");
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn direct_root_streamed_publication_waits_for_root_alias_stash() {
    assert_same_physical_root_streamed_publication_waits(true, false);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn root_alias_streamed_publication_waits_for_direct_root_stash() {
    assert_same_physical_root_streamed_publication_waits(false, false);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn same_root_streamed_publication_waits_for_stash() {
    assert_same_physical_root_streamed_publication_waits(true, true);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn assert_same_physical_root_streamed_publication_waits(
    writer_is_direct: bool,
    same_textual_root: bool,
) {
    let dir = tempfile::tempdir().expect("temporary directory");
    let root = dir.path().to_path_buf();
    let alias_parent = tempfile::tempdir().expect("alias parent");
    let alias = if same_textual_root {
        root.clone()
    } else {
        let alias = alias_parent.path().join("same-root-alias");
        std::os::unix::fs::symlink(&root, &alias).expect("create root alias");
        alias
    };
    let (provider_a, provider_b) = if writer_is_direct {
        (LocalProvider::new(root.clone()), LocalProvider::new(alias))
    } else {
        (LocalProvider::new(alias), LocalProvider::new(root.clone()))
    };
    let dest = vp("/cross-provider-stream.txt");
    let backup_tag = tag(if same_textual_root {
        "same-root-stream"
    } else if writer_is_direct {
        "direct-writer-stream"
    } else {
        "alias-writer-stream"
    });
    write_file(&provider_a, &dest, b"original public bytes");

    provider_b
        .stash_undo_backup(&dest, &backup_tag)
        .expect("discover backup name");
    let backup_name = real_names(&dir)
        .into_iter()
        .find(|name| name.to_string_lossy().starts_with(".quickthorn-undo-v1."))
        .expect("backup name");
    provider_b
        .restore_undo_backup(&dest, &backup_tag)
        .expect("restore after name discovery");

    let backup_vpath = VPath::from_segments(vec![VfsName::from(backup_name.clone())]);
    let mut staged = provider_a
        .write(&backup_vpath, WriteOptions::default())
        .expect("open staged publication");
    staged
        .write_all(b"later streamed bytes")
        .expect("write staged bytes");

    let (locked_tx, locked_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let dest_for_stash = dest.clone();
    let tag_for_stash = backup_tag.clone();
    let stash_thread = thread::spawn(move || {
        let mut while_root_lock_is_held = || {
            locked_tx.send(()).expect("report held root lock");
            release_rx.recv().expect("release root lock");
        };
        provider_b.stash_undo_backup_with_lock_test_hook(
            &dest_for_stash,
            &tag_for_stash,
            &mut while_root_lock_is_held,
        )
    });
    locked_rx.recv().expect("provider B holds root lock");

    let (contended_tx, contended_rx) = mpsc::channel();
    provider_a.set_mutation_lock_contention_hook(Some(Box::new(move || {
        contended_tx.send(()).expect("report root lock contention");
    })));
    let finish_thread = thread::spawn(move || staged.finish());
    contended_rx
        .recv()
        .expect("provider A must contend before provider B is released");
    release_tx.send(()).expect("release provider B");

    stash_thread
        .join()
        .expect("stash thread")
        .expect("provider B owns backup");
    assert!(matches!(
        finish_thread.join().expect("finish thread"),
        Err(VfsError::InvalidInput { .. })
    ));
    assert_eq!(
        fs::read(dir.path().join(&backup_name)).expect("owned backup survives"),
        b"original public bytes"
    );
    assert!(
        real_names(&dir)
            .iter()
            .all(|name| !name.to_string_lossy().starts_with(".quickthorn-staging.")),
        "refused publication removes staging residue"
    );
    provider_a
        .restore_undo_backup(&dest, &backup_tag)
        .expect("restore exact original bytes");
    assert_eq!(read_file(&provider_a, &dest), b"original public bytes");
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn parent_root_streamed_publication_waits_for_child_root_stash() {
    assert_overlapping_streamed_publication_waits(true, false);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn child_root_streamed_publication_waits_for_parent_root_stash() {
    assert_overlapping_streamed_publication_waits(false, false);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn sibling_symlink_view_streamed_publication_waits_for_direct_root_stash() {
    assert_overlapping_streamed_publication_waits(true, true);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn assert_overlapping_streamed_publication_waits(
    writer_is_parent: bool,
    via_sibling_symlink: bool,
) {
    #[derive(Debug, PartialEq, Eq)]
    enum PublicationEvent {
        Contended,
        Finished,
    }

    let dir = tempfile::tempdir().expect("temporary directory");
    let (parent_root, child_root, parent_segment) = if via_sibling_symlink {
        let first_root = dir.path().join("first");
        let second_root = dir.path().join("second");
        fs::create_dir(&first_root).expect("first sibling root");
        fs::create_dir(&second_root).expect("second sibling root");
        std::os::unix::fs::symlink(&second_root, first_root.join("into-second"))
            .expect("descendant symlink into sibling root");
        (first_root, second_root, "into-second")
    } else {
        let child_root = dir.path().join("child");
        fs::create_dir(&child_root).expect("child root");
        (dir.path().to_path_buf(), child_root, "child")
    };
    let parent_dest = vp(&format!("/{parent_segment}/nested-stream.txt"));
    let child_dest = vp("/nested-stream.txt");
    let backup_tag = tag(if writer_is_parent && via_sibling_symlink {
        "sibling-symlink-stream"
    } else if via_sibling_symlink {
        "sibling-direct-stream"
    } else if writer_is_parent {
        "nested-parent-stream"
    } else {
        "nested-child-stream"
    });
    let observer = LocalProvider::new(parent_root.clone());
    write_file(&observer, &parent_dest, b"original nested bytes");
    let (writer_root, stasher_root, stasher_dest) = if writer_is_parent {
        (parent_root.clone(), child_root.clone(), child_dest.clone())
    } else {
        (child_root.clone(), parent_root, parent_dest.clone())
    };
    let writer = Arc::new(LocalProvider::new(writer_root));
    let stasher = LocalProvider::new(stasher_root.clone());

    stasher
        .stash_undo_backup(&stasher_dest, &backup_tag)
        .expect("discover nested backup name");
    let backup_name = fs::read_dir(&child_root)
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
    let mut staged = writer
        .write(&writer_backup, WriteOptions::default())
        .expect("open nested-root staged publication");
    staged
        .write_all(b"later streamed bytes")
        .expect("write staged bytes");

    let (locked_tx, locked_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let stash_tag = backup_tag.clone();
    let dest_for_stash = stasher_dest.clone();
    let stash_thread = thread::spawn(move || {
        let mut while_stasher_root_lock_is_held = || {
            locked_tx.send(()).expect("report stasher root lock");
            release_rx.recv().expect("release stasher root lock");
        };
        stasher.stash_undo_backup_with_lock_test_hook(
            &dest_for_stash,
            &stash_tag,
            &mut while_stasher_root_lock_is_held,
        )
    });
    locked_rx.recv().expect("stasher provider holds its lock");

    let (event_tx, event_rx) = mpsc::channel();
    let contention_tx = event_tx.clone();
    writer.set_mutation_lock_contention_hook(Some(Box::new(move || {
        contention_tx
            .send(PublicationEvent::Contended)
            .expect("report nested-root contention");
    })));
    let (result_tx, result_rx) = mpsc::channel();
    let finish_thread = thread::spawn(move || {
        result_tx
            .send(staged.finish())
            .expect("report finish result");
        event_tx
            .send(PublicationEvent::Finished)
            .expect("report finished publication");
    });
    let first_event = event_rx.recv().expect("publication event");
    release_tx.send(()).expect("release child provider");

    stash_thread
        .join()
        .expect("stash thread")
        .expect("child provider owns backup");
    finish_thread.join().expect("finish thread");
    assert_eq!(
        first_event,
        PublicationEvent::Contended,
        "overlapping parent and child roots must contend"
    );
    assert!(matches!(
        result_rx.recv().expect("streamed finish result"),
        Err(VfsError::InvalidInput { .. })
    ));
    assert_eq!(
        fs::read(child_root.join(&backup_name)).expect("owned nested backup survives"),
        b"original nested bytes"
    );
    assert!(
        fs::read_dir(&child_root)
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
    assert_eq!(read_file(&observer, &parent_dest), b"original nested bytes");
}

#[cfg(target_os = "linux")]
#[test]
fn external_root_replacement_at_post_lock_hook_never_changes_replacement_tree() {
    let parent = tempfile::tempdir().expect("temporary parent");
    let root = parent.path().join("provider-root");
    let accepted_root = parent.path().join("accepted-root");
    fs::create_dir(&root).expect("provider root");
    fs::write(root.join("entry"), b"accepted root bytes").expect("accepted entry");
    let provider = LocalProvider::new(root.clone());
    let entry = vp("/entry");
    let backup_tag = tag("replace-root-after-lock");
    let root_for_hook = root.clone();
    let accepted_for_hook = accepted_root.clone();
    let mut replace_textual_root = || {
        fs::rename(&root_for_hook, &accepted_for_hook).expect("relocate accepted root");
        fs::create_dir(&root_for_hook).expect("install replacement root");
        fs::write(root_for_hook.join("entry"), b"replacement tree bytes")
            .expect("replacement entry");
    };

    let result = provider.stash_undo_backup_with_lock_test_hook(
        &entry,
        &backup_tag,
        &mut replace_textual_root,
    );

    assert_eq!(
        fs::read(root.join("entry")).expect("replacement entry remains"),
        b"replacement tree bytes",
        "a locked mutation must never re-resolve into a replacement root"
    );
    match result {
        Ok(()) => {
            assert!(!accepted_root.join("entry").exists());
            let backup = fs::read_dir(&accepted_root)
                .expect("accepted root entries")
                .map(|entry| entry.expect("accepted root entry").path())
                .find(|path| {
                    path.file_name().is_some_and(|name| {
                        name.to_string_lossy().starts_with(".quickthorn-undo-v1.")
                    })
                })
                .expect("backup remains under accepted root");
            assert_eq!(
                fs::read(backup).expect("accepted backup bytes"),
                b"accepted root bytes"
            );
        }
        Err(_) => assert_eq!(
            fs::read(accepted_root.join("entry")).expect("refused accepted entry"),
            b"accepted root bytes"
        ),
    }
}

#[cfg(target_os = "linux")]
#[test]
fn another_provider_cannot_relocate_a_root_during_its_mutation_section() {
    #[derive(Debug, PartialEq, Eq)]
    enum RelocationEvent {
        Contended,
        Finished,
    }

    let dir = tempfile::tempdir().expect("temporary directory");
    let child_root = dir.path().join("child");
    fs::create_dir(&child_root).expect("child root");
    fs::write(child_root.join("entry"), b"root relocation bytes").expect("child entry");
    let child = LocalProvider::new(child_root.clone());
    let parent = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
    let entry = vp("/entry");
    let backup_tag = tag("root-relocation");
    let (held_tx, held_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let entry_for_child = entry.clone();
    let tag_for_child = backup_tag.clone();
    let child_thread = thread::spawn(move || {
        let mut hold_child_mutation = || {
            held_tx.send(()).expect("report held child mutation");
            release_rx.recv().expect("release child mutation");
        };
        child.stash_undo_backup_with_lock_test_hook(
            &entry_for_child,
            &tag_for_child,
            &mut hold_child_mutation,
        )
    });
    held_rx.recv().expect("child mutation holds global lock");

    let (event_tx, event_rx) = mpsc::channel();
    let contention_tx = event_tx.clone();
    parent.set_mutation_lock_contention_hook(Some(Box::new(move || {
        contention_tx
            .send(RelocationEvent::Contended)
            .expect("report root relocation contention");
    })));
    let parent_for_thread = Arc::clone(&parent);
    let relocation_thread = thread::spawn(move || {
        let result =
            parent_for_thread.rename(&vp("/child"), &vp("/relocated"), RenameOptions::default());
        event_tx
            .send(RelocationEvent::Finished)
            .expect("report relocation finish");
        result
    });
    let first_event = event_rx.recv().expect("root relocation event");
    release_tx.send(()).expect("release child mutation");

    child_thread
        .join()
        .expect("child thread")
        .expect("child stash");
    relocation_thread
        .join()
        .expect("relocation thread")
        .expect("later ancestor rename carries the completed backup");
    assert_eq!(first_event, RelocationEvent::Contended);
    assert!(!child_root.exists());
    parent
        .rename(&vp("/relocated"), &vp("/child"), RenameOptions::default())
        .expect("undo later ancestor rename before earlier backup");
    LocalProvider::new(child_root.clone())
        .restore_undo_backup(&entry, &backup_tag)
        .expect("restore child backup");
    assert_eq!(
        fs::read(child_root.join("entry")).expect("restored child bytes"),
        b"root relocation bytes"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn child_stash_refuses_when_parent_relocates_its_bound_root_before_lock_acquisition() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let child_root = dir.path().join("child");
    let relocated_root = dir.path().join("relocated");
    fs::create_dir(&child_root).expect("child root");
    fs::write(child_root.join("entry"), b"accepted child bytes").expect("child entry");
    fs::write(dir.path().join("holder"), b"parent lock holder").expect("holder entry");
    let child = Arc::new(LocalProvider::new(child_root.clone()));
    let parent = LocalProvider::new(dir.path().to_path_buf());
    let entry = vp("/entry");
    let backup_tag = tag("parent-first-stash");
    let (contended_tx, contended_rx) = mpsc::channel();
    child.set_mutation_lock_contention_hook(Some(Box::new(move || {
        contended_tx
            .send(())
            .expect("report child waiting for parent lock");
    })));
    let (result_tx, result_rx) = mpsc::channel();
    let mut child_thread = None;
    let child_root_for_hook = child_root.clone();
    let relocated_for_hook = relocated_root.clone();
    let mut relocate_while_parent_lock_is_held = || {
        let child_for_thread = Arc::clone(&child);
        let entry_for_thread = entry.clone();
        let tag_for_thread = backup_tag.clone();
        let result_tx = result_tx.clone();
        child_thread = Some(thread::spawn(move || {
            result_tx
                .send(child_for_thread.stash_undo_backup(&entry_for_thread, &tag_for_thread))
                .expect("report child stash result");
        }));
        contended_rx.recv().expect("child bound and waiting");
        fs::rename(&child_root_for_hook, &relocated_for_hook).expect("relocate child root");
        fs::create_dir(&child_root_for_hook).expect("install replacement child root");
        fs::write(
            child_root_for_hook.join("entry"),
            b"replacement child bytes",
        )
        .expect("replacement child entry");
    };

    parent
        .stash_undo_backup_with_lock_test_hook(
            &vp("/holder"),
            &tag("parent-first-holder"),
            &mut relocate_while_parent_lock_is_held,
        )
        .expect("parent completes its held mutation");
    child_thread
        .take()
        .expect("child thread started")
        .join()
        .expect("child thread");

    assert!(matches!(
        result_rx.recv().expect("child stash result"),
        Err(VfsError::InvalidInput { .. } | VfsError::NotFound { .. })
    ));
    assert_eq!(
        fs::read(child_root.join("entry")).expect("replacement entry survives"),
        b"replacement child bytes"
    );
    assert_eq!(
        fs::read(relocated_root.join("entry")).expect("relocated entry survives"),
        b"accepted child bytes"
    );
    assert!(
        fs::read_dir(&relocated_root)
            .expect("relocated entries")
            .all(|entry| {
                let name = entry.expect("relocated entry").file_name();
                !name.to_string_lossy().starts_with(".quickthorn-")
            }),
        "the refused child stash creates no backup, marker, or staging residue"
    );
    parent
        .restore_undo_backup(&vp("/holder"), &tag("parent-first-holder"))
        .expect("restore parent holder");
}

#[cfg(target_os = "linux")]
#[test]
fn child_streamed_publication_refuses_when_parent_relocates_its_bound_root_first() {
    let dir = tempfile::tempdir().expect("temporary directory");
    let child_root = dir.path().join("child");
    let relocated_root = dir.path().join("relocated");
    fs::create_dir(&child_root).expect("child root");
    fs::write(dir.path().join("holder"), b"parent lock holder").expect("holder entry");
    let child = Arc::new(LocalProvider::new(child_root.clone()));
    let parent = LocalProvider::new(dir.path().to_path_buf());
    let (contended_tx, contended_rx) = mpsc::channel();
    child.set_mutation_lock_contention_hook(Some(Box::new(move || {
        contended_tx
            .send(())
            .expect("report streamed publication waiting");
    })));
    let (result_tx, result_rx) = mpsc::channel();
    let mut child_thread = None;
    let child_root_for_hook = child_root.clone();
    let relocated_for_hook = relocated_root.clone();
    let mut relocate_while_parent_lock_is_held = || {
        let child_for_thread = Arc::clone(&child);
        let result_tx = result_tx.clone();
        child_thread = Some(thread::spawn(move || {
            let result = (|| {
                let mut staged =
                    child_for_thread.write(&vp("/published"), WriteOptions::default())?;
                staged.write_all(b"accepted streamed bytes")?;
                staged.finish()
            })();
            result_tx
                .send(result)
                .expect("report streamed publication result");
        }));
        contended_rx
            .recv()
            .expect("streamed publication bound and waiting");
        fs::rename(&child_root_for_hook, &relocated_for_hook).expect("relocate child root");
        fs::create_dir(&child_root_for_hook).expect("install replacement child root");
        fs::write(child_root_for_hook.join("published"), b"replacement bytes")
            .expect("replacement publication path");
    };

    parent
        .stash_undo_backup_with_lock_test_hook(
            &vp("/holder"),
            &tag("parent-first-stream-holder"),
            &mut relocate_while_parent_lock_is_held,
        )
        .expect("parent completes its held mutation");
    child_thread
        .take()
        .expect("stream thread started")
        .join()
        .expect("stream thread");

    assert!(matches!(
        result_rx.recv().expect("streamed publication result"),
        Err(VfsError::InvalidInput { .. })
    ));
    assert_eq!(
        fs::read(child_root.join("published")).expect("replacement survives"),
        b"replacement bytes"
    );
    assert!(
        fs::read_dir(&relocated_root)
            .expect("relocated entries")
            .all(|entry| {
                let name = entry.expect("relocated entry").file_name();
                name != "published" && !name.to_string_lossy().starts_with(".quickthorn-")
            }),
        "refused publication leaves no output or staging residue in the relocated root"
    );
    parent
        .restore_undo_backup(&vp("/holder"), &tag("parent-first-stream-holder"))
        .expect("restore parent holder");
}

#[cfg(target_os = "linux")]
#[test]
fn streamed_publication_refuses_when_bound_root_is_replaced_before_lock() {
    let parent = tempfile::tempdir().expect("temporary parent");
    let root = parent.path().join("provider-root");
    let accepted_root = parent.path().join("accepted-root");
    fs::create_dir(&root).expect("provider root");
    let provider = LocalProvider::new(root.clone());
    let mut staged = provider
        .write(&vp("/published"), WriteOptions::default())
        .expect("open descriptor-bound write");
    staged
        .write_all(b"descriptor-bound streamed bytes")
        .expect("stage streamed bytes");

    fs::rename(&root, &accepted_root).expect("relocate accepted root");
    fs::create_dir(&root).expect("install replacement root");
    fs::write(root.join("published"), b"replacement bytes").expect("replacement entry");
    assert!(matches!(
        staged.finish(),
        Err(VfsError::InvalidInput { .. })
    ));

    assert_eq!(
        fs::read(root.join("published")).expect("replacement survives"),
        b"replacement bytes"
    );
    assert!(!accepted_root.join("published").exists());
    assert!(
        fs::read_dir(&accepted_root)
            .expect("accepted entries")
            .all(|entry| !entry
                .expect("accepted entry")
                .file_name()
                .to_string_lossy()
                .starts_with(".quickthorn-staging.")),
        "publication removes descriptor-bound staging residue"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn bind_mount_aliases_contend_when_unprivileged_mounting_is_available() {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;

    struct BindMountGuard(std::path::PathBuf);

    impl Drop for BindMountGuard {
        fn drop(&mut self) {
            if let Ok(target) = CString::new(self.0.as_os_str().as_bytes()) {
                // SAFETY: `target` is a live NUL-terminated path owned here.
                let _ = unsafe { libc::umount2(target.as_ptr(), libc::MNT_DETACH) };
            }
        }
    }

    #[derive(Debug, PartialEq, Eq)]
    enum AliasEvent {
        Contended,
        Finished,
    }

    let dir = tempfile::tempdir().expect("temporary directory");
    let source = dir.path().join("source");
    let alias = dir.path().join("alias");
    fs::create_dir(&source).expect("bind source");
    fs::create_dir(&alias).expect("bind target");
    fs::write(source.join("entry"), b"bind-mounted bytes").expect("bind entry");
    let source_c = CString::new(source.as_os_str().as_bytes()).expect("source path");
    let alias_c = CString::new(alias.as_os_str().as_bytes()).expect("alias path");
    // SAFETY: both paths are live NUL-terminated directory paths. Null fstype
    // and data are the Linux `MS_BIND` contract.
    let mounted = unsafe {
        libc::mount(
            source_c.as_ptr(),
            alias_c.as_ptr(),
            std::ptr::null(),
            libc::MS_BIND,
            std::ptr::null(),
        )
    };
    if mounted != 0 {
        let error = std::io::Error::last_os_error();
        eprintln!(
            "bind-mount test unavailable: {error}; every Quickthorn local mutation takes the same exclusive filesystem-namespace-root lock"
        );
        assert_eq!(
            error.kind(),
            std::io::ErrorKind::PermissionDenied,
            "bind-mount coverage is unavailable only when the host denies mount permission; the global namespace-root lock is independent of provider path aliases: {error}"
        );
        return;
    }
    let _mount = BindMountGuard(alias.clone());
    let source_metadata = fs::metadata(&source).expect("source metadata");
    let alias_metadata = fs::metadata(&alias).expect("alias metadata");
    assert_eq!(
        (source_metadata.dev(), source_metadata.ino()),
        (alias_metadata.dev(), alias_metadata.ino()),
        "bind alias must expose the same root inode"
    );

    let holder = LocalProvider::new(source.clone());
    let waiter = LocalProvider::new(alias);
    let entry = vp("/entry");
    let backup_tag = tag("bind-alias");
    let (held_tx, held_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let holder_entry = entry.clone();
    let holder_tag = backup_tag.clone();
    let holder_thread = thread::spawn(move || {
        let mut hold_source_lock = || {
            held_tx.send(()).expect("report bind source lock");
            release_rx.recv().expect("release bind source lock");
        };
        holder.stash_undo_backup_with_lock_test_hook(
            &holder_entry,
            &holder_tag,
            &mut hold_source_lock,
        )
    });
    held_rx.recv().expect("source provider holds lock");

    let (event_tx, event_rx) = mpsc::channel();
    let contention_tx = event_tx.clone();
    waiter.set_mutation_lock_contention_hook(Some(Box::new(move || {
        contention_tx
            .send(AliasEvent::Contended)
            .expect("report bind alias contention");
    })));
    let waiter_entry = entry.clone();
    let waiter_tag = backup_tag.clone();
    let waiter_thread = thread::spawn(move || {
        let result = waiter.stash_undo_backup(&waiter_entry, &waiter_tag);
        event_tx
            .send(AliasEvent::Finished)
            .expect("report bind alias finish");
        result
    });
    let first_event = event_rx.recv().expect("bind alias event");
    release_tx.send(()).expect("release bind source");

    holder_thread
        .join()
        .expect("bind holder thread")
        .expect("bind source stash");
    waiter_thread
        .join()
        .expect("bind waiter thread")
        .expect("bind alias observes completed stash");
    assert_eq!(first_event, AliasEvent::Contended);
    LocalProvider::new(source.clone())
        .restore_undo_backup(&entry, &backup_tag)
        .expect("restore through bind source");
    assert_eq!(
        fs::read(source.join("entry")).expect("restored bind bytes"),
        b"bind-mounted bytes"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn root_mutation_lock_is_released_when_the_holder_process_exits() {
    const CHILD_ENV: &str = "QUICKTHORN_TEST_ROOT_LOCK_CHILD";
    const HELD_LINE: &str = "QUICKTHORN_ROOT_LOCK_HELD";
    let dest = vp("/process-lock.txt");
    let backup_tag = tag("process-lock");

    if let Some(root) = std::env::var_os(CHILD_ENV) {
        let child_provider = LocalProvider::new(root.into());
        let mut hold_until_parent_kills_process = || {
            println!("{HELD_LINE}");
            std::io::stdout().flush().expect("flush held marker");
            let mut byte = [0_u8; 1];
            std::io::stdin()
                .read_exact(&mut byte)
                .expect("parent keeps stdin open until kill");
        };
        child_provider
            .stash_undo_backup_with_lock_test_hook(
                &dest,
                &backup_tag,
                &mut hold_until_parent_kills_process,
            )
            .expect("child lock holder must be killed inside the hook");
        return;
    }

    let dir = tempfile::tempdir().expect("temporary directory");
    fs::write(
        dir.path().join("process-lock.txt"),
        b"original process bytes",
    )
    .expect("seed public file");
    let mut child = Command::new(std::env::current_exe().expect("current test executable"))
        .arg("--exact")
        .arg("local_undo::root_mutation_lock_is_released_when_the_holder_process_exits")
        .arg("--nocapture")
        .env(CHILD_ENV, dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn lock-holder child");
    let _child_stdin = child.stdin.take().expect("child stdin");
    let mut child_stdout = std::io::BufReader::new(child.stdout.take().expect("child stdout"));
    loop {
        let mut line = String::new();
        let read = child_stdout
            .read_line(&mut line)
            .expect("read child output");
        assert_ne!(read, 0, "child exited before holding the root lock");
        if line.contains(HELD_LINE) {
            break;
        }
    }

    let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
    let (contended_tx, contended_rx) = mpsc::channel();
    provider.set_mutation_lock_contention_hook(Some(Box::new(move || {
        contended_tx.send(()).expect("report process contention");
    })));
    let waiting_provider = Arc::clone(&provider);
    let waiting_dest = dest.clone();
    let waiting_tag = backup_tag.clone();
    let waiting =
        thread::spawn(move || waiting_provider.stash_undo_backup(&waiting_dest, &waiting_tag));
    contended_rx
        .recv()
        .expect("parent provider must contend with child process");

    child.kill().expect("kill lock-holder child");
    child.wait().expect("reap lock-holder child");
    waiting
        .join()
        .expect("waiting mutation thread")
        .expect("descriptor close releases root lock");
    provider
        .restore_undo_backup(&dest, &backup_tag)
        .expect("restore after child crash");
    assert_eq!(read_file(&provider, &dest), b"original process bytes");
    assert_eq!(
        real_names(&dir),
        vec![OsString::from("process-lock.txt")],
        "directory descriptor locking creates no visible lock artefact"
    );
}

#[test]
fn unowned_deterministic_backup_lookalike_still_publishes_normally() {
    let (provider, dir) = provider();
    let dest = vp("/unowned-publication.txt");
    let backup_tag = tag("unowned-publication");
    write_file(&provider, &dest, b"name discovery bytes");
    provider
        .stash_undo_backup(&dest, &backup_tag)
        .expect("discover deterministic backup name");
    let backup_name = real_names(&dir)
        .into_iter()
        .find(|name| name.to_string_lossy().starts_with(".quickthorn-undo-v1."))
        .expect("backup name");
    provider
        .restore_undo_backup(&dest, &backup_tag)
        .expect("remove legitimate ownership pair");

    let backup_real = dir.path().join(&backup_name);
    fs::write(&backup_real, b"ordinary lookalike bytes").expect("seed unowned lookalike");
    let backup_vpath = VPath::from_segments(vec![VfsName::from(backup_name)]);
    write_file(&provider, &backup_vpath, b"normal replacement bytes");

    assert_eq!(
        read_file(&provider, &backup_vpath),
        b"normal replacement bytes"
    );
}

#[test]
fn relocated_marker_backup_pair_is_public_and_bound_to_original_destination() {
    let (provider, dir) = provider();
    fs::create_dir(dir.path().join("original")).expect("create original parent");
    fs::create_dir(dir.path().join("relocated")).expect("create relocated parent");
    let original_dest = vp("/original/same-name.txt");
    let relocated_dest = vp("/relocated/same-name.txt");
    let backup_tag = tag("relocated-pair");
    write_file(&provider, &original_dest, b"original pair bytes");
    provider
        .stash_undo_backup(&original_dest, &backup_tag)
        .expect("stash original pair");
    let original_parent = dir.path().join("original");
    let pair_names: Vec<OsString> = fs::read_dir(&original_parent)
        .expect("read original pair")
        .map(|entry| entry.expect("pair entry").file_name())
        .collect();
    assert_eq!(pair_names.len(), 2, "backup plus ownership marker");
    for name in &pair_names {
        fs::copy(
            original_parent.join(name),
            dir.path().join("relocated").join(name),
        )
        .expect("copy pair entry to another destination parent");
    }

    let mut relocated_names = pair_names.clone();
    relocated_names.sort();
    assert_eq!(
        listed_names_at(&provider, &vp("/relocated")),
        relocated_names,
        "a relocated pair is ordinary visible data"
    );
    assert!(matches!(
        provider.restore_undo_backup(&relocated_dest, &backup_tag),
        Err(VfsError::NotFound { .. })
    ));
    provider
        .discard_undo_backup(&relocated_dest, &backup_tag)
        .expect("discard ignores relocated pair");
    assert_eq!(
        fs::read_dir(dir.path().join("relocated"))
            .expect("relocated pair remains")
            .count(),
        2
    );
    for name in &pair_names {
        fs::remove_file(dir.path().join("relocated").join(name))
            .expect("remove copied pair fixture");
        fs::rename(
            original_parent.join(name),
            dir.path().join("relocated").join(name),
        )
        .expect("relocate original pair without changing backup identity");
    }
    assert_eq!(
        listed_names_at(&provider, &vp("/relocated")),
        relocated_names,
        "even the same inode pair is invalid away from its bound destination"
    );
    assert!(matches!(
        provider.restore_undo_backup(&relocated_dest, &backup_tag),
        Err(VfsError::NotFound { .. })
    ));
    for name in &pair_names {
        fs::rename(
            dir.path().join("relocated").join(name),
            original_parent.join(name),
        )
        .expect("return pair to its bound destination");
    }

    provider
        .restore_undo_backup(&original_dest, &backup_tag)
        .expect("original destination-bound pair remains valid");
    assert_eq!(read_file(&provider, &original_dest), b"original pair bytes");
}

/// Listings compare file times, not contents, and Linux stamps those once per
/// clock tick (up to 10 ms): a change in the same tick looks like none.
fn pass_a_file_time_tick() {
    std::thread::sleep(std::time::Duration::from_millis(25));
}

#[test]
fn changed_backup_bytes_are_public_and_never_restored_or_discarded() {
    let (provider, dir) = provider();
    let dest = vp("/changed-backup.txt");
    let backup_tag = tag("changed-backup");
    write_file(&provider, &dest, b"original backup bytes");
    provider
        .stash_undo_backup(&dest, &backup_tag)
        .expect("stash owned backup");
    let pair_names = real_names(&dir);
    let backup_name = pair_names
        .iter()
        .find(|name| name.to_string_lossy().starts_with(".quickthorn-undo-v1."))
        .expect("backup name")
        .clone();
    pass_a_file_time_tick();
    fs::write(dir.path().join(&backup_name), b"modified backup bytes")
        .expect("modify backup outside Quickthorn");

    assert_eq!(listed_names(&provider), pair_names);
    assert!(matches!(
        provider.restore_undo_backup(&dest, &backup_tag),
        Err(VfsError::NotFound { .. })
    ));
    provider
        .discard_undo_backup(&dest, &backup_tag)
        .expect("discard ignores changed backup");
    assert_eq!(real_names(&dir).len(), 2, "changed pair is preserved");
    let backup_vpath = VPath::from_segments(vec![VfsName::from(backup_name)]);
    assert_eq!(
        read_file(&provider, &backup_vpath),
        b"modified backup bytes"
    );
}

#[test]
fn changed_backup_directory_shape_is_public_and_never_restored() {
    let (provider, dir) = provider();
    let dest = vp("/changed-directory");
    let backup_tag = tag("changed-directory");
    fs::create_dir(dir.path().join("changed-directory")).expect("create directory");
    fs::write(dir.path().join("changed-directory/original"), b"original").expect("seed child");
    provider
        .stash_undo_backup(&dest, &backup_tag)
        .expect("stash directory backup");
    let pair_names = real_names(&dir);
    let backup_name = pair_names
        .iter()
        .find(|name| name.to_string_lossy().starts_with(".quickthorn-undo-v1."))
        .expect("backup name")
        .clone();
    pass_a_file_time_tick();
    fs::write(
        dir.path().join(&backup_name).join("added"),
        b"changed shape",
    )
    .expect("add child outside Quickthorn");

    assert_eq!(listed_names(&provider), pair_names);
    assert!(matches!(
        provider.restore_undo_backup(&dest, &backup_tag),
        Err(VfsError::NotFound { .. })
    ));
    assert!(dir.path().join(&backup_name).join("added").exists());
}

#[test]
fn local_capabilities_match_the_stable_identity_platform_contract() {
    let provider = LocalProvider::new(std::path::PathBuf::from("unused-capability-root"));
    let expected = cfg!(any(target_os = "linux", windows));

    assert_eq!(provider.capabilities().strong_mutation_proof, expected);
    assert_eq!(provider.capabilities().undo_backup, expected);
}

/// UX-03: Windows NTFS identity is volume serial + file ID (ADR-0150). The
/// provider names its namespace by the root's identity, a rename keeps a
/// file's relocation token and proof-relevant identity, and the ARCHIVE bit
/// NTFS sets on rename does not make a quarantined entry look changed.
#[cfg(windows)]
#[test]
fn windows_ntfs_identity_backs_undo_proofs_and_relocation_tokens() {
    let (provider, dir) = provider();
    let namespace = provider
        .stable_undo_identity()
        .expect("a bound NTFS root names its namespace");
    assert!(namespace.starts_with("local-windows-v1:"), "{namespace}");

    let path = vp("/moved.txt");
    write_file(&provider, &path, b"bytes");
    let token = provider
        .capture_relocation_identity(&path)
        .expect("NTFS relocation token");
    assert!(token.starts_with("local-windows-fileid-v1:"), "{token}");
    fs::rename(dir.path().join("moved.txt"), dir.path().join("renamed.txt")).expect("rename");
    assert_eq!(
        provider
            .capture_relocation_identity(&vp("/renamed.txt"))
            .expect("token after rename"),
        token
    );

    let created = vp("/created.txt");
    write_file(&provider, &created, b"new");
    let proof = provider.capture_mutation_proof(&created).expect("proof");
    assert_eq!(
        provider
            .delete_if_proof_matches(&created, DeleteMode::Single, &proof, &tag("ntfs-delete"))
            .expect("guarded delete through an NTFS quarantine rename"),
        GuardedDeleteOutcome::Deleted
    );
    assert!(!dir.path().join("created.txt").exists());
}

#[test]
fn local_capabilities_undo_backup_matches_strong_proof() {
    let provider = LocalProvider::new(std::path::PathBuf::from("unused-capability-root"));
    let expected = cfg!(any(target_os = "linux", windows));
    assert_eq!(provider.capabilities().undo_backup, expected);
}

#[test]
fn global_namespace_lock_creates_no_provider_visible_or_real_artifact() {
    let (provider, dir) = provider();
    provider.mkdir(&vp("/short-mutation")).expect("mkdir");
    provider
        .delete(&vp("/short-mutation"), DeleteMode::Single)
        .expect("delete directory");
    assert!(listed_names(&provider).is_empty());
    assert!(real_names(&dir).is_empty());
}

#[cfg(unix)]
#[derive(Debug, PartialEq, Eq)]
enum DestructiveAliasEvent {
    Contended,
    Finished,
}

#[cfg(debug_assertions)]
#[test]
#[cfg(unix)]
fn restore_holds_global_lock_during_deep_backup_validation() {
    let (provider, dir) = provider();
    let deep = dir.path().join("tree/deep");
    fs::create_dir_all(&deep).expect("deep fixture directory");
    fs::write(deep.join("value.bin"), b"original").expect("original bytes");
    fs::write(deep.join("replacement.bin"), b"changed!").expect("same-size replacement");
    let persistent_alias = fs::File::open(&deep).expect("persistent descendant descriptor");
    let alias = LocalProvider::new(PathBuf::from(format!(
        "/proc/self/fd/{}",
        persistent_alias.as_raw_fd()
    )));
    let dest = vp("/tree");
    let backup_tag = tag("alias-restore");
    provider
        .stash_undo_backup(&dest, &backup_tag)
        .expect("stash nested directory");

    let (held_tx, held_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let restore_thread = thread::spawn(move || {
        let mut hold_after_preparation = || {
            held_tx
                .send(())
                .expect("report restore validation boundary");
            release_rx
                .recv()
                .expect("release restore validation boundary");
        };
        provider.restore_undo_backup_with_validation_test_hook(
            &dest,
            &backup_tag,
            &mut hold_after_preparation,
        )
    });
    held_rx.recv().expect("restore reached validation boundary");

    let (event_tx, event_rx) = mpsc::channel();
    let contention_tx = event_tx.clone();
    alias.set_mutation_lock_contention_hook(Some(Box::new(move || {
        contention_tx
            .send(DestructiveAliasEvent::Contended)
            .expect("report alias contention");
    })));
    let alias_thread = thread::spawn(move || {
        let result = alias.rename(
            &vp("/replacement.bin"),
            &vp("/value.bin"),
            RenameOptions { overwrite: true },
        );
        event_tx
            .send(DestructiveAliasEvent::Finished)
            .expect("report alias finish");
        result
    });
    let first_event = event_rx.recv().expect("alias restore event");
    release_tx.send(()).expect("release restore");
    restore_thread
        .join()
        .expect("restore thread")
        .expect("restore exact directory");
    alias_thread
        .join()
        .expect("alias thread")
        .expect("alias edit runs after restore settles");
    assert_eq!(first_event, DestructiveAliasEvent::Contended);
}

#[cfg(debug_assertions)]
#[test]
#[cfg(unix)]
fn discard_holds_global_lock_through_deep_backup_removal() {
    let (provider, dir) = provider();
    let deep = dir.path().join("tree/deep");
    fs::create_dir_all(&deep).expect("deep fixture directory");
    fs::write(deep.join("value.bin"), b"original").expect("original bytes");
    fs::write(deep.join("replacement.bin"), b"changed!").expect("same-size replacement");
    let persistent_alias = fs::File::open(&deep).expect("persistent descendant descriptor");
    let alias = LocalProvider::new(PathBuf::from(format!(
        "/proc/self/fd/{}",
        persistent_alias.as_raw_fd()
    )));
    let dest = vp("/tree");
    let backup_tag = tag("alias-discard");
    provider
        .stash_undo_backup(&dest, &backup_tag)
        .expect("stash nested directory");

    let (held_tx, held_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let discard_thread = thread::spawn(move || {
        let mut hold_after_preparation = || {
            held_tx
                .send(())
                .expect("report discard validation boundary");
            release_rx
                .recv()
                .expect("release discard validation boundary");
        };
        provider.discard_undo_backup_with_validation_test_hook(
            &dest,
            &backup_tag,
            &mut hold_after_preparation,
        )
    });
    held_rx.recv().expect("discard reached validation boundary");

    let (event_tx, event_rx) = mpsc::channel();
    let contention_tx = event_tx.clone();
    alias.set_mutation_lock_contention_hook(Some(Box::new(move || {
        contention_tx
            .send(DestructiveAliasEvent::Contended)
            .expect("report alias contention");
    })));
    let alias_thread = thread::spawn(move || {
        let result = alias.rename(
            &vp("/replacement.bin"),
            &vp("/value.bin"),
            RenameOptions { overwrite: true },
        );
        event_tx
            .send(DestructiveAliasEvent::Finished)
            .expect("report alias finish");
        result
    });
    let first_event = event_rx.recv().expect("alias discard event");
    release_tx.send(()).expect("release discard");
    discard_thread
        .join()
        .expect("discard thread")
        .expect("discard exact directory");
    let alias_result = alias_thread.join().expect("alias thread");
    assert!(
        alias_result.is_err(),
        "removed directory refuses the late alias edit"
    );
    assert_eq!(first_event, DestructiveAliasEvent::Contended);
}

#[cfg(debug_assertions)]
#[test]
fn stash_does_no_content_or_recursive_work_while_global_lock_is_held() {
    let (provider, _dir) = provider();
    let dest = vp("/bounded-stash-work.bin");
    write_file(&provider, &dest, b"content hashed before the global lock");

    LocalProvider::reset_lock_held_work_test_counts();
    provider
        .stash_undo_backup(&dest, &tag("bounded-stash-work"))
        .expect("stash exact backup");

    assert_eq!(
        LocalProvider::lock_held_work_test_counts(),
        (0, 0, 0),
        "the global lock may cover metadata and namespace changes, not content or tree work"
    );
}

#[cfg(debug_assertions)]
#[test]
fn interrupted_discard_quarantine_is_hidden_and_retryable() {
    let (provider, dir) = provider();
    let dest = vp("/discard-crash-tree");
    let backup_tag = tag("discard-crash");
    fs::create_dir(dir.path().join("discard-crash-tree")).expect("fixture directory");
    fs::write(
        dir.path().join("discard-crash-tree/child"),
        b"content removed after the global lock",
    )
    .expect("fixture child");
    provider
        .stash_undo_backup(&dest, &backup_tag)
        .expect("stash fixture");

    let mut interrupt_after_quarantine = || {
        Err(VfsError::InvalidInput {
            message: "simulated process interruption between quarantine renames".to_owned(),
        })
    };
    let interrupted = provider.discard_undo_backup_with_quarantine_test_hook(
        &dest,
        &backup_tag,
        &mut interrupt_after_quarantine,
    );
    assert!(matches!(interrupted, Err(VfsError::InvalidInput { .. })));
    assert!(
        listed_names(&provider).is_empty(),
        "quarantine stays private"
    );
    let quarantined_names = real_names(&dir);
    assert_eq!(quarantined_names.len(), 2, "backup and marker both remain");
    assert!(quarantined_names.iter().any(|name| name
        .to_string_lossy()
        .starts_with(".quickthorn-staging.undo-discard.")));
    assert!(quarantined_names.iter().any(|name| name
        .to_string_lossy()
        .starts_with(".quickthorn-undo-owner-v1.")));

    LocalProvider::reset_lock_held_work_test_counts();
    provider
        .discard_undo_backup(&dest, &backup_tag)
        .expect("retry resumes the deterministic quarantine pair");
    assert!(listed_names(&provider).is_empty());
    assert!(real_names(&dir).is_empty());
    let retry_work = LocalProvider::lock_held_work_test_counts();
    assert!(
        retry_work.0 > 0 && retry_work.1 > 0 && retry_work.2 > 0,
        "destructive retry validates and removes its tree under the global lock"
    );
}

#[cfg(debug_assertions)]
#[test]
fn partial_recursive_discard_is_durably_retryable() {
    let (provider, dir) = provider();
    let dest = vp("/partial-tree");
    let backup_tag = tag("partial-cleanup");
    fs::create_dir_all(dir.path().join("partial-tree/deep")).expect("deep fixture");
    fs::write(dir.path().join("partial-tree/deep/first"), b"first").expect("first child");
    fs::write(dir.path().join("partial-tree/deep/second"), b"second").expect("second child");
    fs::write(
        dir.path().join(".quickthorn-undo-v1.user-lookalike"),
        b"keep",
    )
    .expect("unrelated lookalike");
    provider
        .stash_undo_backup(&dest, &backup_tag)
        .expect("stash recursive fixture");

    let mut interrupt_after_descendant = |checkpoint| {
        if checkpoint == 4 {
            Err(VfsError::InvalidInput {
                message: "simulated crash after descendant removal".to_owned(),
            })
        } else {
            Ok(())
        }
    };
    assert!(provider
        .discard_undo_backup_with_checkpoint_test_hook(
            &dest,
            &backup_tag,
            &mut interrupt_after_descendant,
        )
        .is_err());
    assert_eq!(
        listed_names(&provider),
        vec![OsString::from(".quickthorn-undo-v1.user-lookalike")],
        "only the exact interrupted cleanup state stays private"
    );

    provider
        .discard_undo_backup(&dest, &backup_tag)
        .expect("retry resumes the partial exact quarantine");
    assert_eq!(
        real_names(&dir),
        vec![OsString::from(".quickthorn-undo-v1.user-lookalike")],
        "successful retry removes all exact cleanup residue and preserves the lookalike"
    );
}

#[cfg(debug_assertions)]
#[test]
#[cfg(unix)]
fn cleanup_retry_refuses_and_preserves_a_post_crash_new_file() {
    let (provider, dir) = provider();
    let dest = vp("/manifest-tree");
    let backup_tag = tag("manifest-new-file");
    let deep = dir.path().join("manifest-tree/deep");
    fs::create_dir_all(&deep).expect("deep fixture");
    fs::write(deep.join("owned"), b"owned bytes").expect("owned child");
    let persistent_alias = fs::File::open(&deep).expect("persistent descendant alias");
    let alias_path = PathBuf::from(format!("/proc/self/fd/{}", persistent_alias.as_raw_fd()));
    provider
        .stash_undo_backup(&dest, &backup_tag)
        .expect("stash manifest fixture");

    let mut interrupt_after_manifest = |checkpoint| {
        if checkpoint == 3 {
            Err(VfsError::InvalidInput {
                message: "simulated crash after durable cleanup state".to_owned(),
            })
        } else {
            Ok(())
        }
    };
    assert!(provider
        .discard_undo_backup_with_checkpoint_test_hook(
            &dest,
            &backup_tag,
            &mut interrupt_after_manifest,
        )
        .is_err());
    fs::write(alias_path.join("post-crash"), b"new bytes must survive")
        .expect("add data through persistent alias");

    assert!(matches!(
        provider.discard_undo_backup(&dest, &backup_tag),
        Err(VfsError::InvalidInput { .. })
    ));
    assert_eq!(
        fs::read(alias_path.join("post-crash")).expect("new bytes remain"),
        b"new bytes must survive"
    );
    assert_eq!(
        fs::read(alias_path.join("owned")).expect("owned remainder remains"),
        b"owned bytes"
    );
    assert!(
        listed_names(&provider).is_empty(),
        "exact cleanup stays private"
    );
}

#[cfg(debug_assertions)]
#[cfg(unix)]
fn cleanup_manifest_crash_fixture(
    tag_text: &str,
) -> (
    LocalProvider,
    TempDir,
    VPath,
    UndoBackupTag,
    fs::File,
    PathBuf,
) {
    let (provider, dir) = provider();
    let dest = vp("/manifest-tree");
    let backup_tag = tag(tag_text);
    let deep = dir.path().join("manifest-tree/deep");
    fs::create_dir_all(&deep).expect("deep fixture");
    fs::write(deep.join("owned"), b"original").expect("owned child");
    std::os::unix::fs::symlink("owned", deep.join("link")).expect("owned symlink");
    let persistent_alias = fs::File::open(&deep).expect("persistent descendant alias");
    let alias_path = PathBuf::from(format!("/proc/self/fd/{}", persistent_alias.as_raw_fd()));
    provider
        .stash_undo_backup(&dest, &backup_tag)
        .expect("stash manifest fixture");
    let mut interrupt_after_manifest = |checkpoint| {
        if checkpoint == 3 {
            Err(VfsError::InvalidInput {
                message: "simulated crash after durable cleanup manifest".to_owned(),
            })
        } else {
            Ok(())
        }
    };
    assert!(provider
        .discard_undo_backup_with_checkpoint_test_hook(
            &dest,
            &backup_tag,
            &mut interrupt_after_manifest,
        )
        .is_err());
    (
        provider,
        dir,
        dest,
        backup_tag,
        persistent_alias,
        alias_path,
    )
}

#[cfg(debug_assertions)]
#[test]
#[cfg(unix)]
fn cleanup_retry_refuses_and_preserves_a_staged_same_name_replacement() {
    let (provider, _dir, dest, backup_tag, _alias, alias_path) =
        cleanup_manifest_crash_fixture("manifest-replacement");
    let alias_provider = LocalProvider::new(alias_path.clone());
    write_file(&alias_provider, &vp("/owned"), b"replaced");

    assert!(matches!(
        provider.discard_undo_backup(&dest, &backup_tag),
        Err(VfsError::InvalidInput { .. })
    ));
    assert_eq!(
        fs::read(alias_path.join("owned")).expect("replacement remains"),
        b"replaced"
    );
    assert_eq!(
        fs::read_link(alias_path.join("link")).expect("recorded symlink remains"),
        PathBuf::from("owned")
    );
}

#[cfg(debug_assertions)]
#[test]
#[cfg(unix)]
fn cleanup_retry_refuses_and_preserves_a_new_nested_tree() {
    let (provider, _dir, dest, backup_tag, _alias, alias_path) =
        cleanup_manifest_crash_fixture("manifest-new-tree");
    fs::create_dir(alias_path.join("new-tree")).expect("new nested directory");
    fs::write(alias_path.join("new-tree/new-bytes"), b"nested bytes").expect("new nested bytes");

    assert!(matches!(
        provider.discard_undo_backup(&dest, &backup_tag),
        Err(VfsError::InvalidInput { .. })
    ));
    assert_eq!(
        fs::read(alias_path.join("new-tree/new-bytes")).expect("nested bytes remain"),
        b"nested bytes"
    );
    assert_eq!(
        fs::read(alias_path.join("owned")).expect("owned remains"),
        b"original"
    );
}

#[cfg(debug_assertions)]
#[test]
#[cfg(unix)]
fn cleanup_retry_refuses_and_preserves_a_symlink_replacement() {
    let (provider, _dir, dest, backup_tag, _alias, alias_path) =
        cleanup_manifest_crash_fixture("manifest-symlink");
    fs::remove_file(alias_path.join("link")).expect("remove recorded symlink");
    std::os::unix::fs::symlink("new-target", alias_path.join("link")).expect("replace symlink");

    assert!(matches!(
        provider.discard_undo_backup(&dest, &backup_tag),
        Err(VfsError::InvalidInput { .. })
    ));
    assert_eq!(
        fs::read_link(alias_path.join("link")).expect("replacement symlink remains"),
        PathBuf::from("new-target")
    );
    assert_eq!(
        fs::read(alias_path.join("owned")).expect("owned remains"),
        b"original"
    );
}

#[cfg(debug_assertions)]
#[test]
#[cfg(unix)]
fn cleanup_retry_refuses_a_recreated_directory_even_after_inode_reuse() {
    use std::os::unix::fs::MetadataExt;

    let (provider, _dir) = provider();
    let dest = vp("/phase-tree");
    let backup_tag = tag("phase-inode-reuse");
    let root = provider.to_os_path(&dest).expect("real phase tree path");
    fs::create_dir(&root).expect("phase tree");
    fs::create_dir(root.join("empty")).expect("empty child");
    let original = fs::symlink_metadata(root.join("empty")).expect("original child identity");
    let persistent_alias = fs::File::open(&root).expect("persistent cleanup-root alias");
    let alias_path = PathBuf::from(format!("/proc/self/fd/{}", persistent_alias.as_raw_fd()));
    provider
        .stash_undo_backup(&dest, &backup_tag)
        .expect("stash phase fixture");

    let mut stop_after_first_removal = |checkpoint| {
        if checkpoint == 4 {
            Err(VfsError::InvalidInput {
                message: "simulated crash after ready directory removal".to_owned(),
            })
        } else {
            Ok(())
        }
    };
    assert!(provider
        .discard_undo_backup_with_checkpoint_test_hook(
            &dest,
            &backup_tag,
            &mut stop_after_first_removal,
        )
        .is_err());

    let replacement = alias_path.join("empty");
    let mut reused = false;
    for _ in 0..10_000 {
        fs::create_dir(&replacement).expect("recreate empty child");
        let current = fs::symlink_metadata(&replacement).expect("replacement identity");
        if (current.dev(), current.ino(), current.mode())
            == (original.dev(), original.ino(), original.mode())
        {
            reused = true;
            fs::write(replacement.join("touch-identity"), b"temporary")
                .expect("change replacement directory identity");
            fs::remove_file(replacement.join("touch-identity")).expect("empty replacement again");
            break;
        }
        fs::remove_dir(&replacement).expect("retry replacement allocation");
    }
    if !reused {
        fs::create_dir(&replacement).expect("leave a different replacement for refusal");
        eprintln!("filesystem did not reuse the directory inode within the bounded attempt count");
    }

    assert!(matches!(
        provider.discard_undo_backup(&dest, &backup_tag),
        Err(VfsError::InvalidInput { .. })
    ));
    assert!(
        replacement.is_dir(),
        "replacement directory must survive refusal"
    );
}

#[cfg(debug_assertions)]
#[test]
#[cfg(unix)]
fn cleanup_ready_directory_refuses_every_replacement_kind_and_preserves_bytes() {
    for replacement_kind in ["directory", "file", "symlink"] {
        let (provider, _dir) = provider();
        let dest = vp("/ready-kind-tree");
        let backup_tag = tag(&format!("ready-{replacement_kind}"));
        let root = provider.to_os_path(&dest).expect("real cleanup tree");
        fs::create_dir(&root).expect("cleanup tree");
        fs::create_dir(root.join("empty")).expect("recorded empty directory");
        let persistent_alias = fs::File::open(&root).expect("persistent cleanup-root alias");
        let alias_path = PathBuf::from(format!("/proc/self/fd/{}", persistent_alias.as_raw_fd()));
        provider
            .stash_undo_backup(&dest, &backup_tag)
            .expect("stash replacement-kind fixture");
        let mut stop_after_first_removal = |checkpoint| {
            if checkpoint == 4 {
                Err(VfsError::InvalidInput {
                    message: "simulated crash after ready directory removal".to_owned(),
                })
            } else {
                Ok(())
            }
        };
        assert!(provider
            .discard_undo_backup_with_checkpoint_test_hook(
                &dest,
                &backup_tag,
                &mut stop_after_first_removal,
            )
            .is_err());

        let replacement = alias_path.join("empty");
        match replacement_kind {
            "directory" => {
                fs::create_dir(&replacement).expect("replacement directory");
                fs::write(replacement.join("new"), b"new directory bytes")
                    .expect("replacement child");
            }
            "file" => fs::write(&replacement, b"new file bytes").expect("replacement file"),
            "symlink" => {
                std::os::unix::fs::symlink("new-target", &replacement).expect("replacement symlink")
            }
            _ => unreachable!(),
        }

        assert!(matches!(
            provider.discard_undo_backup(&dest, &backup_tag),
            Err(VfsError::InvalidInput { .. })
        ));
        match replacement_kind {
            "directory" => assert_eq!(
                fs::read(replacement.join("new")).expect("directory bytes survive"),
                b"new directory bytes"
            ),
            "file" => assert_eq!(
                fs::read(&replacement).expect("file bytes survive"),
                b"new file bytes"
            ),
            "symlink" => assert_eq!(
                fs::read_link(&replacement).expect("symlink survives"),
                PathBuf::from("new-target")
            ),
            _ => unreachable!(),
        }
    }
}

#[test]
#[cfg(unix)]
fn descendant_symlink_path_reports_no_strong_local_safety_and_methods_refuse() {
    let (provider, dir) = provider();
    fs::create_dir(dir.path().join("real-parent")).expect("real parent");
    fs::write(dir.path().join("real-parent/value"), b"must remain").expect("fixture value");
    std::os::unix::fs::symlink("real-parent", dir.path().join("alias-parent"))
        .expect("descendant directory alias");
    let path = vp("/alias-parent/value");
    let caps = provider.capabilities_at(&path).expect("path capabilities");
    assert!(!caps.strong_mutation_proof);
    assert!(!caps.undo_backup);

    let proof = MutationProof::new(0, [0; MutationProof::TOKEN_LEN]);
    let backup_tag = tag("unsupported-alias");
    assert!(matches!(
        provider.capture_mutation_proof(&path),
        Err(VfsError::Unsupported {
            op: "capture_mutation_proof"
        })
    ));
    assert!(matches!(
        provider.mutation_proof_matches(&path, &proof),
        Err(VfsError::Unsupported {
            op: "mutation_proof_matches"
        })
    ));
    assert!(matches!(
        provider.stash_undo_backup(&path, &backup_tag),
        Err(VfsError::Unsupported {
            op: "stash_undo_backup"
        })
    ));
    assert_eq!(
        fs::read(dir.path().join("real-parent/value")).expect("value survives refusal"),
        b"must remain"
    );

    let missing = vp("/missing-parent/value");
    let missing_caps = provider
        .capabilities_at(&missing)
        .expect("missing-ancestor capabilities");
    assert!(!missing_caps.strong_mutation_proof);
    assert!(!missing_caps.undo_backup);
    assert!(matches!(
        provider.capture_mutation_proof(&missing),
        Err(VfsError::Unsupported { .. })
    ));
}

#[test]
#[cfg(unix)]
fn ordinary_parent_provider_root_alias_and_target_symlink_keep_strong_safety() {
    let real_root = tempfile::tempdir().expect("real root");
    let alias_parent = tempfile::tempdir().expect("root alias parent");
    let root_alias = alias_parent.path().join("provider-root-alias");
    std::os::unix::fs::symlink(real_root.path(), &root_alias).expect("provider-root alias");
    fs::create_dir(real_root.path().join("ordinary")).expect("ordinary parent");
    fs::write(real_root.path().join("ordinary/value"), b"ordinary bytes").expect("ordinary file");
    std::os::unix::fs::symlink("value", real_root.path().join("ordinary/link"))
        .expect("target symlink entry");
    let provider = LocalProvider::new(root_alias);

    for path in [vp("/ordinary/value"), vp("/ordinary/link")] {
        let caps = provider
            .capabilities_at(&path)
            .expect("safe path capabilities");
        assert!(caps.strong_mutation_proof);
        assert!(caps.undo_backup);
        provider
            .capture_mutation_proof(&path)
            .expect("safe target proof");
    }

    let backup_tag = tag("root-alias-target-link");
    provider
        .stash_undo_backup(&vp("/ordinary/link"), &backup_tag)
        .expect("stash target symlink through provider-root alias");
    provider
        .restore_undo_backup(&vp("/ordinary/link"), &backup_tag)
        .expect("restore target symlink through provider-root alias");
    assert_eq!(
        fs::read_link(real_root.path().join("ordinary/link")).expect("restored target symlink"),
        PathBuf::from("value")
    );
}

#[test]
#[cfg(unix)]
fn retargeted_ancestor_after_capability_query_refuses_every_strong_mutation() {
    let (provider, dir) = provider();
    fs::create_dir(dir.path().join("parent")).expect("original parent");
    fs::write(dir.path().join("parent/value"), b"backed bytes").expect("backed value");
    fs::write(dir.path().join("parent/fresh"), b"fresh bytes").expect("fresh value");
    fs::create_dir(dir.path().join("other")).expect("retarget directory");
    fs::write(dir.path().join("other/value"), b"other bytes").expect("other value");
    fs::write(dir.path().join("other/fresh"), b"other fresh").expect("other fresh value");
    let path = vp("/parent/value");
    let proof = provider
        .capture_mutation_proof(&path)
        .expect("proof before retarget");
    let backup_tag = tag("ancestor-retarget");
    provider
        .stash_undo_backup(&path, &backup_tag)
        .expect("backup before retarget");
    assert!(
        provider
            .capabilities_at(&vp("/parent/fresh"))
            .expect("capabilities before retarget")
            .undo_backup
    );

    fs::rename(dir.path().join("parent"), dir.path().join("saved-parent"))
        .expect("move original parent");
    std::os::unix::fs::symlink("other", dir.path().join("parent"))
        .expect("retarget parent through symlink");
    let dummy_tag = tag("retarget-refusal");
    assert!(matches!(
        provider.capture_mutation_proof(&path),
        Err(VfsError::Unsupported { .. })
    ));
    assert!(matches!(
        provider.mutation_proof_matches(&path, &proof),
        Err(VfsError::Unsupported { .. })
    ));
    assert!(matches!(
        provider.delete_if_proof_matches(&path, DeleteMode::Single, &proof, &dummy_tag),
        Err(VfsError::Unsupported { .. })
    ));
    assert!(matches!(
        provider.stash_undo_backup(&vp("/parent/fresh"), &dummy_tag),
        Err(VfsError::Unsupported { .. })
    ));
    assert!(matches!(
        provider.restore_undo_backup(&path, &backup_tag),
        Err(VfsError::Unsupported { .. })
    ));
    assert!(matches!(
        provider.discard_undo_backup(&path, &backup_tag),
        Err(VfsError::Unsupported { .. })
    ));
    assert_eq!(
        fs::read(dir.path().join("other/value")).expect("retarget value untouched"),
        b"other bytes"
    );
    assert_eq!(
        fs::read(dir.path().join("saved-parent/fresh")).expect("original fresh untouched"),
        b"fresh bytes"
    );
}

#[test]
#[cfg(unix)]
fn descendant_symlink_to_another_device_reports_unsupported_when_available() {
    use std::os::unix::fs::MetadataExt;

    let (provider, dir) = provider();
    let outside = match tempfile::Builder::new()
        .prefix("quickthorn-other-device-")
        .tempdir_in("/dev/shm")
    {
        Ok(outside) => outside,
        Err(err) => {
            eprintln!("other-device symlink test unavailable: {err}");
            return;
        }
    };
    if fs::metadata(dir.path())
        .expect("provider root metadata")
        .dev()
        == fs::metadata(outside.path())
            .expect("outside metadata")
            .dev()
    {
        eprintln!("other-device symlink test unavailable: /dev/shm shares the root device");
        return;
    }
    fs::write(outside.path().join("value"), b"foreign bytes").expect("foreign value");
    std::os::unix::fs::symlink(outside.path(), dir.path().join("foreign"))
        .expect("foreign-device descendant symlink");
    let path = vp("/foreign/value");
    let caps = provider
        .capabilities_at(&path)
        .expect("foreign capabilities");
    assert!(!caps.strong_mutation_proof);
    assert!(!caps.undo_backup);
    assert!(matches!(
        provider.stash_undo_backup(&path, &tag("foreign-device")),
        Err(VfsError::Unsupported { .. })
    ));
    assert_eq!(
        fs::read(outside.path().join("value")).expect("foreign bytes survive"),
        b"foreign bytes"
    );
}

#[test]
#[cfg(unix)]
fn mounted_provider_forwards_local_path_aware_capabilities_and_refusal() {
    let (local, dir) = provider();
    fs::create_dir(dir.path().join("real")).expect("real directory");
    fs::write(dir.path().join("real/value"), b"mounted bytes").expect("mounted value");
    std::os::unix::fs::symlink("real", dir.path().join("alias")).expect("mounted descendant alias");
    let mut table = MountTable::new();
    table.mount(vp("/local"), Arc::new(local));
    let mounted = MountedProvider::new(table);
    let path = vp("/local/alias/value");
    let caps = mounted.capabilities_at(&path).expect("routed capabilities");
    assert!(!caps.strong_mutation_proof);
    assert!(!caps.undo_backup);
    assert!(matches!(
        mounted.capture_mutation_proof(&path),
        Err(VfsError::Unsupported {
            op: "capture_mutation_proof"
        })
    ));
    assert!(matches!(
        mounted.stash_undo_backup(&path, &tag("mounted-alias")),
        Err(VfsError::Unsupported {
            op: "stash_undo_backup"
        })
    ));
    assert_eq!(
        fs::read(dir.path().join("real/value")).expect("mounted bytes survive"),
        b"mounted bytes"
    );
}

#[test]
#[cfg(unix)]
fn descendant_symlink_to_an_outside_target_is_unsupported_for_strong_undo() {
    let root = tempfile::tempdir().expect("provider root");
    let outside = tempfile::tempdir().expect("outside target");
    fs::create_dir(outside.path().join("parent")).expect("outside parent");
    fs::write(outside.path().join("parent/value"), b"outside bytes").expect("outside value");
    std::os::unix::fs::symlink(outside.path(), root.path().join("outside"))
        .expect("recorded symlink prefix");
    let provider = LocalProvider::new(root.path().to_path_buf());
    let dest = vp("/outside/parent/value");
    let backup_tag = tag("outside-moved");
    let caps = provider
        .capabilities_at(&dest)
        .expect("outside alias capabilities");
    assert!(!caps.strong_mutation_proof);
    assert!(!caps.undo_backup);
    assert!(matches!(
        provider.stash_undo_backup(&dest, &backup_tag),
        Err(VfsError::Unsupported {
            op: "stash_undo_backup"
        })
    ));
    assert_eq!(
        fs::read(outside.path().join("parent/value")).expect("outside value remains"),
        b"outside bytes"
    );
}

#[test]
#[cfg(unix)]
fn streamed_and_fast_copy_publish_through_descendant_alias_without_strong_proof() {
    let (provider, dir) = provider();
    fs::create_dir(dir.path().join("real")).expect("real directory");
    std::os::unix::fs::symlink("real", dir.path().join("alias")).expect("directory alias");
    let mut streamed = provider
        .write(
            &vp("/alias/streamed"),
            WriteOptions {
                require_proof: true,
                ..WriteOptions::default()
            },
        )
        .expect("ordinary streamed write through alias");
    streamed.write_all(b"streamed bytes").expect("stream bytes");
    let publication = streamed
        .finish_with_proof()
        .expect("publish streamed write through alias");
    assert_eq!(publication.proof, None);
    assert_eq!(
        fs::read(dir.path().join("real/streamed")).expect("streamed publication"),
        b"streamed bytes"
    );

    fs::write(dir.path().join("real/source"), b"fast bytes").expect("fast-copy source");
    let report = provider
        .fast_copy(
            &vp("/real/source"),
            &vp("/alias/copied"),
            quickthorn_vfs::FastCopyOptions::default(),
            &mut |_| true,
        )
        .expect("ordinary fast-copy through alias");
    assert_eq!(report.proof, None);
    assert_eq!(
        fs::read(dir.path().join("real/copied")).expect("fast-copy publication"),
        b"fast bytes"
    );
}

#[cfg(debug_assertions)]
#[test]
fn direct_restore_and_discard_do_zero_recovery_directory_visits() {
    let (provider, dir) = provider();
    for index in 0..64 {
        fs::create_dir_all(dir.path().join(format!("unrelated/{index:03}/nested")))
            .expect("large unrelated tree");
    }
    let dest = vp("/direct-value");
    let backup_tag = tag("direct-no-scan");
    fs::write(dir.path().join("direct-value"), b"direct bytes").expect("direct fixture");
    provider
        .stash_undo_backup(&dest, &backup_tag)
        .expect("stash direct fixture");

    LocalProvider::reset_recovery_directory_visits();
    provider
        .restore_undo_backup(&dest, &backup_tag)
        .expect("restore direct pair");
    assert_eq!(
        LocalProvider::recovery_directory_visits(),
        0,
        "direct restore must return before recovery collection"
    );

    provider
        .stash_undo_backup(&dest, &backup_tag)
        .expect("stash direct fixture again");
    LocalProvider::reset_recovery_directory_visits();
    provider
        .discard_undo_backup(&dest, &backup_tag)
        .expect("discard direct pair");
    assert_eq!(
        LocalProvider::recovery_directory_visits(),
        0,
        "direct discard must return before recovery collection"
    );
}

#[cfg(debug_assertions)]
#[test]
#[cfg(unix)]
fn direct_pair_ignores_an_unreadable_unrelated_recovery_branch() {
    use std::os::unix::fs::PermissionsExt;

    let (provider, dir) = provider();
    fs::create_dir(dir.path().join("unreadable")).expect("unrelated branch");
    fs::write(dir.path().join("direct"), b"direct bytes").expect("direct fixture");
    let dest = vp("/direct");
    let backup_tag = tag("direct-unreadable");
    provider
        .stash_undo_backup(&dest, &backup_tag)
        .expect("stash direct fixture");
    fs::set_permissions(
        dir.path().join("unreadable"),
        fs::Permissions::from_mode(0o0),
    )
    .expect("deny unrelated branch");

    LocalProvider::reset_recovery_directory_visits();
    provider
        .restore_undo_backup(&dest, &backup_tag)
        .expect("direct restore never reads unrelated branch");
    assert_eq!(LocalProvider::recovery_directory_visits(), 0);
    provider
        .stash_undo_backup(&dest, &backup_tag)
        .expect("stash direct fixture again");
    LocalProvider::reset_recovery_directory_visits();
    provider
        .discard_undo_backup(&dest, &backup_tag)
        .expect("direct discard never reads unrelated branch");
    assert_eq!(LocalProvider::recovery_directory_visits(), 0);

    fs::set_permissions(
        dir.path().join("unreadable"),
        fs::Permissions::from_mode(0o700),
    )
    .expect("restore fixture permissions");
}

#[cfg(debug_assertions)]
#[test]
fn bounded_recovery_refuses_budget_exhaustion_and_preserves_the_pair() {
    let (provider, dir) = provider();
    fs::create_dir(dir.path().join("parent")).expect("parent fixture");
    fs::write(dir.path().join("parent/value"), b"budget bytes").expect("value fixture");
    let dest = vp("/parent/value");
    let backup_tag = tag("budget-limit");
    provider
        .stash_undo_backup(&dest, &backup_tag)
        .expect("stash fixture");
    provider
        .rename(&vp("/parent"), &vp("/moved"), RenameOptions::default())
        .expect("move backup ancestor");

    LocalProvider::set_recovery_budget_for_test(Some(1));
    let refused = provider.discard_undo_backup(&dest, &backup_tag);
    LocalProvider::set_recovery_budget_for_test(None);
    assert!(matches!(refused, Err(VfsError::InvalidInput { .. })));
    assert_eq!(
        fs::read_dir(dir.path().join("moved"))
            .expect("preserved moved directory")
            .count(),
        2,
        "budget refusal preserves the exact backup and marker"
    );
    provider
        .discard_undo_backup(&dest, &backup_tag)
        .expect("unbounded retry finds and removes the pair");
    assert!(fs::read_dir(dir.path().join("moved"))
        .expect("moved directory")
        .next()
        .is_none());
}

#[cfg(debug_assertions)]
#[test]
#[cfg(unix)]
fn descendant_symlink_cycle_is_unsupported_without_recovery_scanning() {
    let (provider, dir) = provider();
    std::os::unix::fs::symlink(".", dir.path().join("loop")).expect("root cycle");
    fs::create_dir(dir.path().join("parent")).expect("parent fixture");
    fs::write(dir.path().join("parent/value"), b"cycle bytes").expect("value fixture");
    let dest = vp("/loop/parent/value");
    let backup_tag = tag("cycle-dedupe");
    LocalProvider::reset_recovery_directory_visits();
    assert!(matches!(
        provider.stash_undo_backup(&dest, &backup_tag),
        Err(VfsError::Unsupported { .. })
    ));
    assert_eq!(LocalProvider::recovery_directory_visits(), 0);
    assert_eq!(
        fs::read(dir.path().join("parent/value")).expect("cycle value survives"),
        b"cycle bytes"
    );
}

#[cfg(debug_assertions)]
#[test]
#[cfg(unix)]
fn scoped_recovery_permission_error_is_typed_and_preserves_everything() {
    use std::os::unix::fs::PermissionsExt;

    let (provider, dir) = provider();
    fs::create_dir(dir.path().join("parent")).expect("parent fixture");
    fs::write(dir.path().join("parent/value"), b"permission bytes").expect("value fixture");
    fs::create_dir(dir.path().join("unreadable")).expect("unreadable branch");
    let dest = vp("/parent/value");
    let backup_tag = tag("permission-scope");
    provider
        .stash_undo_backup(&dest, &backup_tag)
        .expect("stash fixture");
    provider
        .rename(&vp("/parent"), &vp("/moved"), RenameOptions::default())
        .expect("move backup ancestor");
    fs::set_permissions(
        dir.path().join("unreadable"),
        fs::Permissions::from_mode(0o0),
    )
    .expect("deny recovery scope");
    if fs::read_dir(dir.path().join("unreadable")).is_ok() {
        fs::set_permissions(
            dir.path().join("unreadable"),
            fs::Permissions::from_mode(0o700),
        )
        .expect("restore permissions after privileged skip");
        eprintln!("permission regression unavailable to a privileged test process");
        return;
    }

    assert!(matches!(
        provider.discard_undo_backup(&dest, &backup_tag),
        Err(VfsError::AccessDenied { .. })
    ));
    assert_eq!(
        fs::read_dir(dir.path().join("moved"))
            .expect("preserved pair")
            .count(),
        2
    );
    fs::set_permissions(
        dir.path().join("unreadable"),
        fs::Permissions::from_mode(0o700),
    )
    .expect("restore permissions");
    provider
        .discard_undo_backup(&dest, &backup_tag)
        .expect("retry after permission repair");
}

#[cfg(debug_assertions)]
#[test]
#[cfg(unix)]
fn direct_mountpoint_device_transition_reports_unsupported_and_preserves_data() {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;

    struct MountGuard(PathBuf);
    impl Drop for MountGuard {
        fn drop(&mut self) {
            if let Ok(target) = CString::new(self.0.as_os_str().as_bytes()) {
                // SAFETY: `target` is a live NUL-terminated mount path.
                let _ = unsafe { libc::umount2(target.as_ptr(), libc::MNT_DETACH) };
            }
        }
    }

    let (provider, dir) = provider();
    let foreign = dir.path().join("foreign-device");
    fs::create_dir(&foreign).expect("mountpoint");
    let target = CString::new(foreign.as_os_str().as_bytes()).expect("mountpoint path");
    let filesystem = CString::new("tmpfs").expect("filesystem name");
    // SAFETY: target and filesystem are live NUL-terminated strings; tmpfs
    // accepts a null source and data pointer.
    let mounted = unsafe {
        libc::mount(
            std::ptr::null(),
            target.as_ptr(),
            filesystem.as_ptr(),
            0,
            std::ptr::null(),
        )
    };
    if mounted != 0 {
        let error = std::io::Error::last_os_error();
        eprintln!("device-boundary recovery test unavailable: {error}");
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        return;
    }
    let _mount = MountGuard(foreign.clone());
    assert_ne!(
        fs::metadata(dir.path()).expect("root metadata").dev(),
        fs::metadata(&foreign).expect("foreign metadata").dev(),
        "tmpfs fixture must create a device boundary"
    );
    fs::create_dir(foreign.join("parent")).expect("foreign parent");
    fs::write(foreign.join("parent/value"), b"foreign bytes").expect("foreign value");
    let dest = vp("/foreign-device/parent/value");
    let backup_tag = tag("explicit-device");
    let caps = provider
        .capabilities_at(&dest)
        .expect("mounted path capabilities");
    assert!(!caps.strong_mutation_proof);
    assert!(!caps.undo_backup);
    assert!(matches!(
        provider.stash_undo_backup(&dest, &backup_tag),
        Err(VfsError::Unsupported { .. })
    ));
    assert_eq!(
        fs::read(foreign.join("parent/value")).expect("mounted value survives"),
        b"foreign bytes"
    );
}

#[cfg(debug_assertions)]
#[test]
#[cfg(unix)]
fn descendant_same_device_bind_mount_reports_unsupported_when_available() {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;

    struct MountGuard(PathBuf);
    impl Drop for MountGuard {
        fn drop(&mut self) {
            if let Ok(target) = CString::new(self.0.as_os_str().as_bytes()) {
                // SAFETY: `target` is a live NUL-terminated mount path.
                let _ = unsafe { libc::umount2(target.as_ptr(), libc::MNT_DETACH) };
            }
        }
    }

    let (provider, dir) = provider();
    let source = dir.path().join("bind-source");
    let mounted = dir.path().join("bind-mounted");
    fs::create_dir(&source).expect("bind source");
    fs::create_dir(&mounted).expect("bind mountpoint");
    fs::write(source.join("value"), b"bind bytes").expect("bind value");
    let source_c = CString::new(source.as_os_str().as_bytes()).expect("source path");
    let mounted_c = CString::new(mounted.as_os_str().as_bytes()).expect("mountpoint path");
    // SAFETY: both arguments are live NUL-terminated directory paths.
    let result = unsafe {
        libc::mount(
            source_c.as_ptr(),
            mounted_c.as_ptr(),
            std::ptr::null(),
            libc::MS_BIND,
            std::ptr::null(),
        )
    };
    if result != 0 {
        let error = std::io::Error::last_os_error();
        eprintln!("same-device bind-mount capability test unavailable: {error}");
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        return;
    }
    let _mount = MountGuard(mounted.clone());
    assert_eq!(
        fs::metadata(dir.path()).expect("root metadata").dev(),
        fs::metadata(&mounted).expect("mounted metadata").dev(),
        "bind fixture must remain on the same device"
    );
    let path = vp("/bind-mounted/value");
    let caps = provider
        .capabilities_at(&path)
        .expect("bind path capabilities");
    assert!(!caps.strong_mutation_proof);
    assert!(!caps.undo_backup);
    assert!(matches!(
        provider.stash_undo_backup(&path, &tag("bind-transition")),
        Err(VfsError::Unsupported { .. })
    ));
    assert_eq!(
        fs::read(source.join("value")).expect("bind bytes survive"),
        b"bind bytes"
    );
}

#[cfg(debug_assertions)]
#[test]
fn every_recursive_discard_crash_boundary_retries_exact_cleanup() {
    for interrupted_checkpoint in 0_u8..=5 {
        let (provider, dir) = provider();
        let dest = vp("/crash-tree");
        let backup_tag = tag(&format!("crash-{interrupted_checkpoint}"));
        fs::create_dir_all(dir.path().join("crash-tree/a/b")).expect("deep fixture");
        fs::write(dir.path().join("crash-tree/a/first"), b"first").expect("first child");
        fs::write(dir.path().join("crash-tree/a/b/second"), b"second").expect("second child");
        fs::write(
            dir.path().join(".quickthorn-undo-v1.user-lookalike"),
            b"keep",
        )
        .expect("unrelated lookalike");
        provider
            .stash_undo_backup(&dest, &backup_tag)
            .expect("stash recursive fixture");

        let mut interrupt = |checkpoint| {
            if checkpoint == interrupted_checkpoint {
                Err(VfsError::InvalidInput {
                    message: format!("simulated crash at checkpoint {checkpoint}"),
                })
            } else {
                Ok(())
            }
        };
        assert!(
            provider
                .discard_undo_backup_with_checkpoint_test_hook(&dest, &backup_tag, &mut interrupt,)
                .is_err(),
            "checkpoint {interrupted_checkpoint} must interrupt cleanup"
        );
        assert_eq!(
            listed_names(&provider),
            vec![OsString::from(".quickthorn-undo-v1.user-lookalike")],
            "only the unrelated lookalike is public at checkpoint {interrupted_checkpoint}"
        );

        provider
            .discard_undo_backup(&dest, &backup_tag)
            .unwrap_or_else(|err| panic!("checkpoint {interrupted_checkpoint} retry: {err}"));
        assert_eq!(
            real_names(&dir),
            vec![OsString::from(".quickthorn-undo-v1.user-lookalike")],
            "checkpoint {interrupted_checkpoint} retry removes only exact cleanup state"
        );
    }
}

#[cfg(debug_assertions)]
#[test]
fn ordinary_directory_rename_does_zero_descendant_work_regardless_of_tree_size() {
    let (provider, dir) = provider();
    let source = dir.path().join("large-tree");
    fs::create_dir(&source).expect("source directory");
    for index in 0..128 {
        let branch = source.join(format!("branch-{index:03}"));
        fs::create_dir(&branch).expect("branch directory");
        fs::write(branch.join("entry"), b"tree data").expect("branch entry");
    }

    LocalProvider::reset_recursive_work_test_count();
    provider
        .rename(
            &vp("/large-tree"),
            &vp("/moved-tree"),
            RenameOptions::default(),
        )
        .expect("rename directory in one namespace operation");

    assert_eq!(
        LocalProvider::recursive_work_test_count(),
        0,
        "ordinary directory rename must not inspect descendants"
    );
    assert!(dir.path().join("moved-tree/branch-127/entry").is_file());
}

#[cfg(debug_assertions)]
#[test]
fn short_mutation_sections_are_bounded_except_destructive_validation() {
    fn assert_zero(operation: &str) {
        assert_eq!(
            LocalProvider::lock_held_work_test_counts(),
            (0, 0, 0),
            "{operation} must keep content and tree work outside the global lock"
        );
    }

    let (provider, dir) = provider();

    let restore = vp("/restore-work.bin");
    let restore_tag = tag("restore-work");
    write_file(&provider, &restore, b"restore content");
    provider
        .stash_undo_backup(&restore, &restore_tag)
        .expect("stash restore fixture");
    LocalProvider::reset_lock_held_work_test_counts();
    provider
        .restore_undo_backup(&restore, &restore_tag)
        .expect("restore exact fixture");
    assert_zero("restore");

    let discard = vp("/discard-tree");
    let discard_tag = tag("discard-work");
    fs::create_dir(dir.path().join("discard-tree")).expect("discard directory");
    fs::write(dir.path().join("discard-tree/child"), b"discard content").expect("discard child");
    provider
        .stash_undo_backup(&discard, &discard_tag)
        .expect("stash discard fixture");
    LocalProvider::reset_lock_held_work_test_counts();
    provider
        .discard_undo_backup(&discard, &discard_tag)
        .expect("discard exact fixture");
    let discard_work = LocalProvider::lock_held_work_test_counts();
    assert!(
        discard_work.0 > 0 && discard_work.1 > 0 && discard_work.2 > 0,
        "recursive discard deliberately validates and removes under the global lock"
    );

    let guarded = vp("/guarded-work.bin");
    fs::write(dir.path().join("guarded-work.bin"), b"guarded content").expect("guarded entry");
    let proof = provider
        .capture_mutation_proof(&guarded)
        .expect("capture guarded proof");
    LocalProvider::reset_lock_held_work_test_counts();
    assert_eq!(
        provider
            .delete_if_proof_matches(&guarded, DeleteMode::Single, &proof, &tag("guarded-work"),)
            .expect("guarded delete"),
        GuardedDeleteOutcome::Deleted
    );
    // The proof is read before and after the entry is set aside, both outside
    // the global lock. Under it, a file is known by its identity and change time.
    assert_zero("guarded delete");

    let mut staged = provider
        .write(&vp("/stream-work.bin"), WriteOptions::default())
        .expect("open streamed write");
    staged.write_all(b"streamed content").expect("stage bytes");
    LocalProvider::reset_lock_held_work_test_counts();
    staged.finish().expect("publish streamed bytes");
    assert_zero("streamed publication");

    fs::write(dir.path().join("fast-source"), b"fast-copy content").expect("fast source");
    LocalProvider::reset_lock_held_work_test_counts();
    provider
        .fast_copy(
            &vp("/fast-source"),
            &vp("/fast-dest"),
            quickthorn_vfs::FastCopyOptions::default(),
            &mut |_| true,
        )
        .expect("publish fast copy");
    assert_zero("fast-copy publication");

    fs::create_dir(dir.path().join("rename-work")).expect("rename directory");
    fs::write(dir.path().join("rename-work/child"), b"rename content").expect("rename child");
    LocalProvider::reset_lock_held_work_test_counts();
    provider
        .rename(
            &vp("/rename-work"),
            &vp("/renamed-work"),
            RenameOptions::default(),
        )
        .expect("ordinary rename");
    assert_zero("ordinary rename");
}

#[test]
fn same_size_nested_change_stays_hidden_and_fails_destructive_validation() {
    let (provider, dir) = provider();
    let dest = vp("/recursive-file-tree");
    let backup_tag = tag("recursive-file");
    fs::create_dir_all(dir.path().join("recursive-file-tree/level")).expect("create nested tree");
    fs::write(
        dir.path().join("recursive-file-tree/level/file.bin"),
        b"first bytes",
    )
    .expect("seed nested file");
    provider
        .stash_undo_backup(&dest, &backup_tag)
        .expect("stash recursive tree");
    let pair_names = real_names(&dir);
    let backup_name = pair_names
        .iter()
        .find(|name| name.to_string_lossy().starts_with(".quickthorn-undo-v1."))
        .expect("backup name");
    fs::write(
        dir.path().join(backup_name).join("level/file.bin"),
        b"other bytes",
    )
    .expect("same-size nested edit");

    assert!(listed_names(&provider).is_empty());
    assert!(matches!(
        provider.restore_undo_backup(&dest, &backup_tag),
        Err(VfsError::NotFound { .. })
    ));
    provider
        .discard_undo_backup(&dest, &backup_tag)
        .expect("discard ignores changed recursive tree");
    assert_eq!(real_names(&dir).len(), 2);
}

#[test]
fn deep_descendant_shape_change_stays_hidden_and_fails_destructive_validation() {
    let (provider, dir) = provider();
    let dest = vp("/recursive-shape-tree");
    let backup_tag = tag("recursive-shape");
    fs::create_dir_all(dir.path().join("recursive-shape-tree/a/b/c")).expect("create deep tree");
    provider
        .stash_undo_backup(&dest, &backup_tag)
        .expect("stash recursive tree");
    let pair_names = real_names(&dir);
    let backup_name = pair_names
        .iter()
        .find(|name| name.to_string_lossy().starts_with(".quickthorn-undo-v1."))
        .expect("backup name");
    fs::write(
        dir.path().join(backup_name).join("a/b/c/added.txt"),
        b"deep shape change",
    )
    .expect("add deep descendant");

    assert!(listed_names(&provider).is_empty());
    assert!(matches!(
        provider.restore_undo_backup(&dest, &backup_tag),
        Err(VfsError::NotFound { .. })
    ));
}

#[cfg(unix)]
#[test]
fn nested_symlink_change_stays_hidden_and_fails_destructive_validation() {
    use std::os::unix::fs::symlink;

    let (provider, dir) = provider();
    let dest = vp("/recursive-link-tree");
    let backup_tag = tag("recursive-link");
    fs::create_dir_all(dir.path().join("recursive-link-tree/level")).expect("create nested tree");
    symlink(
        "target-one",
        dir.path().join("recursive-link-tree/level/link"),
    )
    .expect("create nested symlink");
    provider
        .stash_undo_backup(&dest, &backup_tag)
        .expect("stash recursive tree");
    let pair_names = real_names(&dir);
    let backup_name = pair_names
        .iter()
        .find(|name| name.to_string_lossy().starts_with(".quickthorn-undo-v1."))
        .expect("backup name");
    let link = dir.path().join(backup_name).join("level/link");
    fs::remove_file(&link).expect("remove original nested symlink");
    symlink("target-two", &link).expect("replace nested symlink target");

    assert!(listed_names(&provider).is_empty());
    assert!(matches!(
        provider.restore_undo_backup(&dest, &backup_tag),
        Err(VfsError::NotFound { .. })
    ));
}

#[cfg(unix)]
#[test]
fn non_utf8_descendant_change_stays_hidden_and_fails_destructive_validation() {
    use std::os::unix::ffi::OsStringExt;

    let (provider, dir) = provider();
    let dest = vp("/recursive-non-utf8-tree");
    let backup_tag = tag("recursive-non-utf8");
    fs::create_dir_all(dir.path().join("recursive-non-utf8-tree/level"))
        .expect("create nested tree");
    let name = OsString::from_vec(b"child-\xff.bin".to_vec());
    fs::write(
        dir.path().join("recursive-non-utf8-tree/level").join(&name),
        b"first bytes",
    )
    .expect("seed non-UTF-8 descendant");
    provider
        .stash_undo_backup(&dest, &backup_tag)
        .expect("stash recursive tree");
    let pair_names = real_names(&dir);
    let backup_name = pair_names
        .iter()
        .find(|entry| entry.to_string_lossy().starts_with(".quickthorn-undo-v1."))
        .expect("backup name");
    fs::write(
        dir.path().join(backup_name).join("level").join(&name),
        b"other bytes",
    )
    .expect("change non-UTF-8 descendant");

    assert!(listed_names(&provider).is_empty());
    assert!(matches!(
        provider.restore_undo_backup(&dest, &backup_tag),
        Err(VfsError::NotFound { .. })
    ));
}

#[test]
fn unchanged_recursive_directory_backup_can_be_discarded() {
    let (provider, dir) = provider();
    let dest = vp("/recursive-discard-tree");
    let backup_tag = tag("recursive-discard");
    fs::create_dir_all(dir.path().join("recursive-discard-tree/a/b"))
        .expect("create recursive tree");
    fs::write(
        dir.path().join("recursive-discard-tree/a/b/file"),
        b"unchanged bytes",
    )
    .expect("seed recursive file");
    provider
        .stash_undo_backup(&dest, &backup_tag)
        .expect("stash recursive tree");

    provider
        .discard_undo_backup(&dest, &backup_tag)
        .expect("discard unchanged recursive backup");

    assert!(real_names(&dir).is_empty());
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
#[test]
fn unsupported_local_safety_methods_fail_before_paths_locks_or_recursive_checks() {
    let provider = LocalProvider::new(std::path::PathBuf::from(
        "this-root-must-not-be-resolved-for-unsupported-operations",
    ));
    let path = vp("/missing");
    let proof = MutationProof::new(0, [0; MutationProof::TOKEN_LEN]);
    let backup_tag = tag("unsupported-platform");

    assert!(matches!(
        provider.capture_mutation_proof(&path),
        Err(VfsError::Unsupported {
            op: "capture_mutation_proof"
        })
    ));
    assert!(matches!(
        provider.mutation_proof_matches(&path, &proof),
        Err(VfsError::Unsupported {
            op: "mutation_proof_matches"
        })
    ));
    assert!(matches!(
        provider.delete_if_proof_matches(&path, DeleteMode::Recursive, &proof, &backup_tag,),
        Err(VfsError::Unsupported {
            op: "delete_if_proof_matches"
        })
    ));
    assert!(matches!(
        provider.stash_undo_backup(&path, &backup_tag),
        Err(VfsError::Unsupported {
            op: "stash_undo_backup"
        })
    ));
    assert!(matches!(
        provider.restore_undo_backup(&path, &backup_tag),
        Err(VfsError::Unsupported {
            op: "restore_undo_backup"
        })
    ));
    assert!(matches!(
        provider.discard_undo_backup(&path, &backup_tag),
        Err(VfsError::Unsupported {
            op: "discard_undo_backup"
        })
    ));
}

/// Files set aside together do not wait for the disk one by one, so a power cut
/// may keep the name of a marker without its content.
#[test]
fn files_set_aside_together_come_back_even_when_a_power_cut_emptied_their_markers() {
    let (provider, dir) = provider();
    let names = [
        "/plain.txt",
        "/empty-marker.txt",
        "/zero-marker.txt",
        "/torn-marker.txt",
    ]
    .map(vp);
    let missing = vp("/missing.txt");
    let tags = ["j1-i0", "j1-i1", "j1-i2", "j1-i3"].map(tag);
    let unused = tag("j1-i4");
    for name in &names {
        write_file(&provider, name, name.display().as_bytes());
    }
    let entries: Vec<_> = names
        .iter()
        .chain([&missing])
        .zip(tags.iter().chain([&unused]))
        .collect();
    let results = provider.stash_undo_backups(&entries);
    assert!(results[..4].iter().all(Result::is_ok), "{results:?}");
    assert!(matches!(results[4], Err(VfsError::NotFound { .. })));
    assert!(listed_names(&provider).is_empty());

    let marker = |tag: &str| {
        let prefix = format!(".quickthorn-undo-owner-v1.{tag}.");
        real_names(&dir)
            .into_iter()
            .find(|name| name.to_string_lossy().starts_with(&prefix))
            .map(|name| dir.path().join(name))
            .unwrap_or_else(|| panic!("marker of {tag} in {:?}", real_names(&dir)))
    };
    fs::write(marker("j1-i1"), b"").expect("empty marker");
    let zeros = vec![0; fs::metadata(marker("j1-i2")).expect("marker").len() as usize];
    fs::write(marker("j1-i2"), zeros).expect("zero marker");
    let mut torn = fs::read(marker("j1-i3")).expect("marker");
    let half = torn.len() / 2;
    torn[half..].fill(0);
    fs::write(marker("j1-i3"), torn).expect("torn marker");

    for (name, tag) in names.iter().zip(&tags) {
        assert!(provider.undo_backup_exists(name, tag).expect("look"));
        provider.restore_undo_backup(name, tag).expect("restore");
        assert_eq!(read_file(&provider, name), name.display().as_bytes());
    }
    assert_eq!(real_names(&dir).len(), 4, "nothing private is left behind");
}

/// A backup and its marker go one after the other. A crash in between leaves the
/// marker, and finishing the cleanup must not search the drive for the backup.
#[cfg(windows)]
#[test]
fn a_marker_whose_backup_is_gone_is_cleared_without_a_search() {
    let (provider, dir) = provider();
    let (name, tag) = (vp("/plain.txt"), tag("j1-i0"));
    write_file(&provider, &name, b"old");
    provider.stash_undo_backup(&name, &tag).expect("stash");
    let backup = real_names(&dir)
        .into_iter()
        .find(|name| name.to_string_lossy().starts_with(".quickthorn-undo-v1."))
        .expect("backup");
    fs::remove_file(dir.path().join(backup)).expect("as a crash leaves it");
    LocalProvider::reset_recursive_work_test_count();
    provider.discard_undo_backup(&name, &tag).expect("discard");
    assert_eq!(LocalProvider::recursive_work_test_count(), 0);
    assert!(real_names(&dir).is_empty());
}
