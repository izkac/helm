//! Write-side behaviour of [`FakeVfs`](super::FakeVfs), asserted against the
//! contract documented on [`quickthorn_vfs::VfsProvider`].
//!
//! Every test here asserts **medium state** — what exists, what its bytes
//! are, what a listing shows — never that a method was reached. A no-op
//! implementation must fail these, which is the only reason they are worth
//! running.

use quickthorn_vfs::{
    DeleteMode, ListOptions, RenameOptions, UndoBackupTag, VPath, VfsError, VfsProvider,
    WriteOptions,
};

use super::FakeVfs;

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

/// Names visible in `dir`'s listing, in listing order.
fn listing(vfs: &FakeVfs, dir: &str) -> Vec<String> {
    vfs.list(&vp(dir), ListOptions::default())
        .expect("list must succeed")
        .map(|entry| entry.expect("entry").name.display())
        .collect()
}

fn read_all(vfs: &FakeVfs, path: &str) -> Vec<u8> {
    vfs.read(&vp(path))
        .expect("read must succeed")
        .read_to_end()
        .expect("read to end")
}

fn write_all(vfs: &FakeVfs, path: &str, bytes: &[u8]) {
    let mut handle = vfs
        .write(&vp(path), WriteOptions::default())
        .expect("write must open");
    handle.write_all(bytes).expect("write_all");
    handle.finish().expect("finish must publish");
}

// ---------------------------------------------------------------- mkdir ---

#[test]
fn mkdir_creates_one_directory_that_is_then_listable() {
    let vfs = FakeVfs::builder().dir("/").build();

    vfs.mkdir(&vp("/docs")).expect("mkdir must succeed");

    assert_eq!(listing(&vfs, "/"), vec!["docs".to_owned()]);
    assert!(vfs.metadata(&vp("/docs")).expect("metadata").is_dir());
    assert_eq!(listing(&vfs, "/docs"), Vec::<String>::new());
}

#[test]
fn mkdir_onto_an_existing_directory_is_already_exists() {
    let vfs = FakeVfs::builder().dir("/").dir("/docs").build();

    match vfs.mkdir(&vp("/docs")) {
        Err(VfsError::AlreadyExists { path }) => assert_eq!(path, "/docs"),
        other => panic!("expected AlreadyExists, got {other:?}"),
    }
}

/// The dangerous half of the same rule: `mkdir` onto an existing *file* must
/// not succeed, and must not disturb the file. A provider that returns `Ok`
/// here hands the caller a directory it does not have.
#[test]
fn mkdir_onto_an_existing_file_refuses_and_leaves_the_file_intact() {
    let vfs = FakeVfs::builder().dir("/").build();
    write_all(&vfs, "/notes.txt", b"original");

    match vfs.mkdir(&vp("/notes.txt")) {
        Err(VfsError::AlreadyExists { path }) => assert_eq!(path, "/notes.txt"),
        other => panic!("expected AlreadyExists, got {other:?}"),
    }
    assert_eq!(read_all(&vfs, "/notes.txt"), b"original");
    assert!(!vfs.metadata(&vp("/notes.txt")).expect("metadata").is_dir());
}

#[test]
fn mkdir_is_not_recursive_and_names_the_missing_parent() {
    let vfs = FakeVfs::builder().dir("/").build();

    match vfs.mkdir(&vp("/a/b")) {
        Err(VfsError::NotFound { path }) => assert_eq!(path, "/a"),
        other => panic!("expected NotFound naming the parent, got {other:?}"),
    }
    assert_eq!(listing(&vfs, "/"), Vec::<String>::new());
}

#[test]
fn mkdir_under_a_file_is_not_a_directory() {
    let vfs = FakeVfs::builder().dir("/").file("/a.txt", 3).build();

    match vfs.mkdir(&vp("/a.txt/sub")) {
        Err(VfsError::NotADirectory { path }) => assert_eq!(path, "/a.txt"),
        other => panic!("expected NotADirectory, got {other:?}"),
    }
}

#[test]
fn mkdir_on_the_root_is_already_exists() {
    let vfs = FakeVfs::empty();
    assert!(matches!(
        vfs.mkdir(&vp("/")),
        Err(VfsError::AlreadyExists { .. })
    ));
}

// --------------------------------------------------------------- delete ---

#[test]
fn single_delete_removes_a_file() {
    let vfs = FakeVfs::builder().dir("/").file("/a.txt", 3).build();

    vfs.delete(&vp("/a.txt"), DeleteMode::Single)
        .expect("delete must succeed");

    assert_eq!(listing(&vfs, "/"), Vec::<String>::new());
    assert!(matches!(
        vfs.metadata(&vp("/a.txt")),
        Err(VfsError::NotFound { .. })
    ));
}

#[test]
fn single_delete_removes_an_empty_directory() {
    let vfs = FakeVfs::builder().dir("/").dir("/empty").build();

    vfs.delete(&vp("/empty"), DeleteMode::Single)
        .expect("an empty directory is deletable without Recursive");

    assert_eq!(listing(&vfs, "/"), Vec::<String>::new());
}

#[test]
fn owned_nested_backup_refuses_direct_parent_single_delete_and_remains_restorable() {
    let vfs = FakeVfs::builder()
        .dir("/")
        .dir("/protected")
        .dir("/ordinary-empty")
        .build();
    write_all(&vfs, "/protected/backup.txt", b"backup bytes");
    write_all(&vfs, "/outside.txt", b"outside bytes");
    let tag = UndoBackupTag::new("single-delete").expect("valid undo tag");
    vfs.stash_undo_backup(&vp("/protected/backup.txt"), &tag)
        .expect("stash direct child as nested backup");
    assert_eq!(listing(&vfs, "/protected"), Vec::<String>::new());

    let root_before = listing(&vfs, "/");
    match vfs.delete(&vp("/protected"), DeleteMode::Single) {
        Err(VfsError::InvalidInput { message }) => assert_eq!(
            message,
            "cannot delete /protected while it contains a private undo backup"
        ),
        other => panic!("expected InvalidInput, got {other:?}"),
    }

    assert_eq!(listing(&vfs, "/"), root_before);
    assert_eq!(listing(&vfs, "/protected"), Vec::<String>::new());
    assert_eq!(read_all(&vfs, "/outside.txt"), b"outside bytes");
    vfs.restore_undo_backup(&vp("/protected/backup.txt"), &tag)
        .expect("restore backup after refused single delete");
    assert_eq!(read_all(&vfs, "/protected/backup.txt"), b"backup bytes");

    vfs.delete(&vp("/ordinary-empty"), DeleteMode::Single)
        .expect("an ordinary empty directory must remain single-deletable");
    assert!(matches!(
        vfs.metadata(&vp("/ordinary-empty")),
        Err(VfsError::NotFound { .. })
    ));
}

/// Task 2.2's headline failure mode: non-recursive delete must REFUSE a
/// populated directory, and must remove nothing on the way out.
#[test]
fn single_delete_refuses_a_populated_directory_and_removes_nothing() {
    let vfs = FakeVfs::builder()
        .dir("/")
        .dir("/docs")
        .file("/docs/a.txt", 3)
        .dir("/docs/sub")
        .file("/docs/sub/b.txt", 4)
        .build();

    match vfs.delete(&vp("/docs"), DeleteMode::Single) {
        Err(VfsError::DirectoryNotEmpty { path }) => assert_eq!(path, "/docs"),
        other => panic!("expected DirectoryNotEmpty, got {other:?}"),
    }

    assert_eq!(listing(&vfs, "/"), vec!["docs".to_owned()]);
    assert_eq!(
        listing(&vfs, "/docs"),
        vec!["sub".to_owned(), "a.txt".to_owned()]
    );
    assert_eq!(listing(&vfs, "/docs/sub"), vec!["b.txt".to_owned()]);
}

#[test]
fn recursive_delete_removes_the_whole_tree() {
    let vfs = FakeVfs::builder()
        .dir("/")
        .dir("/docs")
        .file("/docs/a.txt", 3)
        .dir("/docs/sub")
        .file("/docs/sub/b.txt", 4)
        .file("/keep.txt", 1)
        .build();

    vfs.delete(&vp("/docs"), DeleteMode::Recursive)
        .expect("recursive delete must succeed");

    assert_eq!(listing(&vfs, "/"), vec!["keep.txt".to_owned()]);
    for gone in ["/docs", "/docs/a.txt", "/docs/sub", "/docs/sub/b.txt"] {
        assert!(
            matches!(vfs.metadata(&vp(gone)), Err(VfsError::NotFound { .. })),
            "{gone} must be gone after a recursive delete"
        );
    }
}

#[test]
fn recursive_delete_of_a_file_behaves_like_single() {
    let vfs = FakeVfs::builder().dir("/").file("/a.txt", 3).build();

    vfs.delete(&vp("/a.txt"), DeleteMode::Recursive)
        .expect("recursive delete of a file must succeed");

    assert_eq!(listing(&vfs, "/"), Vec::<String>::new());
}

#[test]
fn owned_nested_backup_refuses_recursive_ancestor_delete_and_remains_restorable() {
    let vfs = FakeVfs::builder()
        .dir("/")
        .dir("/protected")
        .dir("/protected/nested")
        .build();
    write_all(&vfs, "/protected/nested/backup.txt", b"backup bytes");
    write_all(&vfs, "/protected/sibling.txt", b"sibling bytes");
    write_all(&vfs, "/outside.txt", b"outside bytes");
    let tag = UndoBackupTag::new("nested-delete").expect("valid undo tag");
    vfs.stash_undo_backup(&vp("/protected/nested/backup.txt"), &tag)
        .expect("stash nested backup");

    let root_before = listing(&vfs, "/");
    let protected_before = listing(&vfs, "/protected");
    let nested_before = listing(&vfs, "/protected/nested");

    match vfs.delete(&vp("/protected"), DeleteMode::Recursive) {
        Err(VfsError::InvalidInput { message }) => assert_eq!(
            message,
            "cannot recursively delete /protected while it contains a private undo backup"
        ),
        other => panic!("expected InvalidInput, got {other:?}"),
    }

    assert_eq!(listing(&vfs, "/"), root_before);
    assert_eq!(listing(&vfs, "/protected"), protected_before);
    assert_eq!(listing(&vfs, "/protected/nested"), nested_before);
    assert_eq!(read_all(&vfs, "/protected/sibling.txt"), b"sibling bytes");

    vfs.delete(&vp("/outside.txt"), DeleteMode::Recursive)
        .expect("a non-ancestor recursive delete must still work");
    vfs.restore_undo_backup(&vp("/protected/nested/backup.txt"), &tag)
        .expect("restore nested backup after refused delete");
    assert_eq!(
        read_all(&vfs, "/protected/nested/backup.txt"),
        b"backup bytes"
    );
}

#[test]
fn owned_nested_backup_refuses_ancestor_stash_and_remains_restorable() {
    let vfs = FakeVfs::builder()
        .dir("/")
        .dir("/protected")
        .dir("/protected/nested")
        .dir("/ordinary")
        .build();
    write_all(&vfs, "/protected/nested/backup.txt", b"backup bytes");
    write_all(&vfs, "/protected/sibling.txt", b"sibling bytes");
    write_all(&vfs, "/ordinary/file.txt", b"ordinary bytes");
    let nested_tag = UndoBackupTag::new("nested-stash").expect("valid undo tag");
    let ancestor_tag = UndoBackupTag::new("ancestor-stash").expect("valid undo tag");
    vfs.stash_undo_backup(&vp("/protected/nested/backup.txt"), &nested_tag)
        .expect("stash nested backup");

    let root_before = listing(&vfs, "/");
    let protected_before = listing(&vfs, "/protected");
    let nested_before = listing(&vfs, "/protected/nested");

    match vfs.stash_undo_backup(&vp("/protected"), &ancestor_tag) {
        Err(VfsError::InvalidInput { message }) => assert_eq!(
            message,
            "cannot stash /protected while it contains a private undo backup"
        ),
        other => panic!("expected InvalidInput, got {other:?}"),
    }

    assert_eq!(listing(&vfs, "/"), root_before);
    assert_eq!(listing(&vfs, "/protected"), protected_before);
    assert_eq!(listing(&vfs, "/protected/nested"), nested_before);
    assert_eq!(read_all(&vfs, "/protected/sibling.txt"), b"sibling bytes");

    vfs.restore_undo_backup(&vp("/protected/nested/backup.txt"), &nested_tag)
        .expect("restore nested backup after refused ancestor stash");
    assert_eq!(
        read_all(&vfs, "/protected/nested/backup.txt"),
        b"backup bytes"
    );

    let ordinary_tag = UndoBackupTag::new("ordinary-stash").expect("valid undo tag");
    vfs.stash_undo_backup(&vp("/ordinary"), &ordinary_tag)
        .expect("an ordinary unrelated directory must remain stashable");
    vfs.restore_undo_backup(&vp("/ordinary"), &ordinary_tag)
        .expect("restore ordinary directory");
    assert_eq!(read_all(&vfs, "/ordinary/file.txt"), b"ordinary bytes");
}

#[test]
fn deleting_a_missing_path_is_not_found_in_either_mode() {
    let vfs = FakeVfs::builder().dir("/").build();

    for mode in [DeleteMode::Single, DeleteMode::Recursive] {
        match vfs.delete(&vp("/ghost"), mode) {
            Err(VfsError::NotFound { path }) => assert_eq!(path, "/ghost"),
            other => panic!("expected NotFound for {mode:?}, got {other:?}"),
        }
    }
}

#[test]
fn deleting_the_provider_root_is_refused() {
    let vfs = FakeVfs::builder().dir("/").file("/a.txt", 1).build();

    for mode in [DeleteMode::Single, DeleteMode::Recursive] {
        assert!(
            matches!(
                vfs.delete(&vp("/"), mode),
                Err(VfsError::InvalidInput { .. })
            ),
            "deleting the root must be refused in {mode:?}"
        );
    }
    assert_eq!(listing(&vfs, "/"), vec!["a.txt".to_owned()]);
}

// --------------------------------------------------------------- rename ---

#[test]
fn rename_moves_a_file_with_its_content() {
    let vfs = FakeVfs::builder().dir("/").dir("/dst").build();
    write_all(&vfs, "/a.txt", b"payload");

    vfs.rename(&vp("/a.txt"), &vp("/dst/b.txt"), RenameOptions::default())
        .expect("rename must succeed");

    assert!(matches!(
        vfs.metadata(&vp("/a.txt")),
        Err(VfsError::NotFound { .. })
    ));
    assert_eq!(read_all(&vfs, "/dst/b.txt"), b"payload");
}

#[test]
fn relocation_identity_follows_a_renamed_entry_across_content_edits() {
    let vfs = FakeVfs::builder()
        .file_with_content("/before.txt", b"before".to_vec())
        .build();
    let before = vfs
        .capture_relocation_identity(&vp("/before.txt"))
        .expect("capture source identity");

    vfs.rename(
        &vp("/before.txt"),
        &vp("/after.txt"),
        RenameOptions::default(),
    )
    .expect("rename entry");
    let mut writer = vfs
        .write(&vp("/after.txt"), WriteOptions::default())
        .expect("open content edit");
    writer.write_all(b"changed content").expect("write edit");
    writer.finish().expect("publish edit");

    assert_eq!(
        vfs.capture_relocation_identity(&vp("/after.txt"))
            .expect("capture moved identity"),
        before
    );
}

#[test]
fn ancestor_rename_carries_owned_backup_until_rename_back_restore() {
    let vfs = FakeVfs::builder()
        .dir("/")
        .dir("/protected")
        .dir("/protected/nested")
        .build();
    write_all(&vfs, "/protected/nested/backup.txt", b"backup bytes");
    write_all(&vfs, "/protected/sibling.txt", b"sibling bytes");
    let tag = UndoBackupTag::new("nested-rename").expect("valid undo tag");
    vfs.stash_undo_backup(&vp("/protected/nested/backup.txt"), &tag)
        .expect("stash nested backup");

    vfs.rename(&vp("/protected"), &vp("/moved"), RenameOptions::default())
        .expect("ancestor rename carries private backup ownership");
    assert_eq!(read_all(&vfs, "/moved/sibling.txt"), b"sibling bytes");
    assert!(matches!(
        vfs.restore_undo_backup(&vp("/protected/nested/backup.txt"), &tag),
        Err(VfsError::NotFound { .. })
    ));
    vfs.rename(&vp("/moved"), &vp("/protected"), RenameOptions::default())
        .expect("rename ancestor back before restoring recorded backup");
    vfs.restore_undo_backup(&vp("/protected/nested/backup.txt"), &tag)
        .expect("restore by recorded original path and tag");
    assert_eq!(
        read_all(&vfs, "/protected/nested/backup.txt"),
        b"backup bytes"
    );
}

#[test]
fn discard_by_recorded_path_succeeds_while_backup_ancestor_is_moved() {
    let vfs = FakeVfs::builder()
        .dir("/")
        .dir("/protected")
        .dir("/protected/nested")
        .build();
    write_all(&vfs, "/protected/nested/backup.txt", b"backup bytes");
    let tag = UndoBackupTag::new("moved-discard").expect("valid undo tag");
    vfs.stash_undo_backup(&vp("/protected/nested/backup.txt"), &tag)
        .expect("stash nested backup");
    vfs.rename(&vp("/protected"), &vp("/moved"), RenameOptions::default())
        .expect("ancestor rename carries private backup ownership");

    vfs.discard_undo_backup(&vp("/protected/nested/backup.txt"), &tag)
        .expect("discard remains keyed by recorded original path and tag");
    vfs.rename(&vp("/moved"), &vp("/protected"), RenameOptions::default())
        .expect("rename ancestor back");
    assert!(matches!(
        vfs.restore_undo_backup(&vp("/protected/nested/backup.txt"), &tag),
        Err(VfsError::NotFound { .. })
    ));
}

#[test]
fn rename_moves_a_directory_with_everything_beneath_it() {
    let vfs = FakeVfs::builder()
        .dir("/")
        .dir("/src")
        .dir("/src/deep")
        .build();
    write_all(&vfs, "/src/deep/leaf.txt", b"leaf");

    vfs.rename(&vp("/src"), &vp("/moved"), RenameOptions::default())
        .expect("rename must succeed");

    assert!(matches!(
        vfs.metadata(&vp("/src")),
        Err(VfsError::NotFound { .. })
    ));
    assert_eq!(read_all(&vfs, "/moved/deep/leaf.txt"), b"leaf");
    assert_eq!(listing(&vfs, "/moved"), vec!["deep".to_owned()]);
}

/// The settled cross-platform semantic: an existing destination is REFUSED,
/// not silently replaced the way POSIX `rename(2)` would.
#[test]
fn rename_over_an_existing_destination_refuses_by_default_and_touches_neither() {
    let vfs = FakeVfs::builder().dir("/").build();
    write_all(&vfs, "/from.txt", b"source");
    write_all(&vfs, "/to.txt", b"destination");

    match vfs.rename(&vp("/from.txt"), &vp("/to.txt"), RenameOptions::default()) {
        Err(VfsError::AlreadyExists { path }) => assert_eq!(path, "/to.txt"),
        other => panic!("expected AlreadyExists, got {other:?}"),
    }

    assert_eq!(read_all(&vfs, "/from.txt"), b"source");
    assert_eq!(read_all(&vfs, "/to.txt"), b"destination");
}

#[test]
fn rename_with_overwrite_replaces_an_existing_file() {
    let vfs = FakeVfs::builder().dir("/").build();
    write_all(&vfs, "/from.txt", b"source");
    write_all(&vfs, "/to.txt", b"destination");

    vfs.rename(
        &vp("/from.txt"),
        &vp("/to.txt"),
        RenameOptions { overwrite: true },
    )
    .expect("overwrite rename must succeed");

    assert_eq!(read_all(&vfs, "/to.txt"), b"source");
    assert!(matches!(
        vfs.metadata(&vp("/from.txt")),
        Err(VfsError::NotFound { .. })
    ));
    assert_eq!(listing(&vfs, "/"), vec!["to.txt".to_owned()]);
}

/// `overwrite` buys replacing a file, never discarding a directory tree.
#[test]
fn rename_with_overwrite_still_refuses_a_directory_destination() {
    let vfs = FakeVfs::builder().dir("/").dir("/to").build();
    write_all(&vfs, "/from.txt", b"source");
    write_all(&vfs, "/to/kept.txt", b"kept");

    match vfs.rename(
        &vp("/from.txt"),
        &vp("/to"),
        RenameOptions { overwrite: true },
    ) {
        Err(VfsError::AlreadyExists { path }) => assert_eq!(path, "/to"),
        other => panic!("expected AlreadyExists, got {other:?}"),
    }
    assert_eq!(read_all(&vfs, "/to/kept.txt"), b"kept");
    assert_eq!(read_all(&vfs, "/from.txt"), b"source");
}

#[test]
fn rename_with_overwrite_refuses_to_put_a_directory_over_an_existing_entry() {
    let vfs = FakeVfs::builder().dir("/").dir("/src").build();
    write_all(&vfs, "/to.txt", b"destination");

    assert!(matches!(
        vfs.rename(
            &vp("/src"),
            &vp("/to.txt"),
            RenameOptions { overwrite: true }
        ),
        Err(VfsError::AlreadyExists { .. })
    ));
    assert_eq!(read_all(&vfs, "/to.txt"), b"destination");
}

#[test]
fn rename_of_a_missing_source_is_not_found() {
    let vfs = FakeVfs::builder().dir("/").build();

    match vfs.rename(&vp("/ghost"), &vp("/x"), RenameOptions::default()) {
        Err(VfsError::NotFound { path }) => assert_eq!(path, "/ghost"),
        other => panic!("expected NotFound, got {other:?}"),
    }
}

#[test]
fn rename_into_a_missing_parent_is_not_found() {
    let vfs = FakeVfs::builder().dir("/").file("/a.txt", 1).build();

    match vfs.rename(&vp("/a.txt"), &vp("/nope/b.txt"), RenameOptions::default()) {
        Err(VfsError::NotFound { path }) => assert_eq!(path, "/nope"),
        other => panic!("expected NotFound naming the parent, got {other:?}"),
    }
    assert!(vfs.metadata(&vp("/a.txt")).is_ok());
}

#[test]
fn rename_into_a_file_is_not_a_directory() {
    let vfs = FakeVfs::builder()
        .dir("/")
        .file("/a.txt", 1)
        .file("/blocker.txt", 1)
        .build();

    match vfs.rename(
        &vp("/a.txt"),
        &vp("/blocker.txt/b.txt"),
        RenameOptions::default(),
    ) {
        Err(VfsError::NotADirectory { path }) => assert_eq!(path, "/blocker.txt"),
        other => panic!("expected NotADirectory, got {other:?}"),
    }
}

#[test]
fn renaming_a_path_onto_itself_succeeds_and_changes_nothing() {
    let vfs = FakeVfs::builder().dir("/").build();
    write_all(&vfs, "/a.txt", b"unchanged");

    vfs.rename(&vp("/a.txt"), &vp("/a.txt"), RenameOptions::default())
        .expect("renaming a path onto itself is a no-op that succeeds");

    assert_eq!(read_all(&vfs, "/a.txt"), b"unchanged");
    assert_eq!(listing(&vfs, "/"), vec!["a.txt".to_owned()]);
}

#[test]
fn renaming_a_missing_path_onto_itself_is_still_not_found() {
    let vfs = FakeVfs::builder().dir("/").build();

    assert!(matches!(
        vfs.rename(&vp("/ghost"), &vp("/ghost"), RenameOptions::default()),
        Err(VfsError::NotFound { .. })
    ));
}

#[test]
fn renaming_a_directory_into_its_own_descendant_is_refused() {
    let vfs = FakeVfs::builder()
        .dir("/")
        .dir("/src")
        .dir("/src/sub")
        .build();
    write_all(&vfs, "/src/sub/leaf.txt", b"leaf");

    assert!(matches!(
        vfs.rename(&vp("/src"), &vp("/src/sub/inner"), RenameOptions::default()),
        Err(VfsError::InvalidInput { .. })
    ));
    assert_eq!(read_all(&vfs, "/src/sub/leaf.txt"), b"leaf");
}

#[test]
fn renaming_the_provider_root_is_refused() {
    let vfs = FakeVfs::builder().dir("/").file("/a.txt", 1).build();

    assert!(matches!(
        vfs.rename(&vp("/"), &vp("/elsewhere"), RenameOptions::default()),
        Err(VfsError::InvalidInput { .. })
    ));
    assert_eq!(listing(&vfs, "/"), vec!["a.txt".to_owned()]);
}

/// A sibling whose name merely starts with the source name must not be
/// dragged along by the move — the prefix test is segment-wise, not textual.
#[test]
fn rename_moves_only_the_named_subtree_not_prefix_siblings() {
    let vfs = FakeVfs::builder().dir("/").dir("/a").dir("/ab").build();
    write_all(&vfs, "/a/inside.txt", b"inside");
    write_all(&vfs, "/ab/sibling.txt", b"sibling");

    vfs.rename(&vp("/a"), &vp("/moved"), RenameOptions::default())
        .expect("rename must succeed");

    assert_eq!(read_all(&vfs, "/moved/inside.txt"), b"inside");
    assert_eq!(read_all(&vfs, "/ab/sibling.txt"), b"sibling");
}

// ----------------------------------------------------------- write/read ---

#[test]
fn a_write_round_trips_through_read_byte_for_byte() {
    let vfs = FakeVfs::builder().dir("/").build();
    write_all(&vfs, "/hello.txt", b"hello world");

    assert_eq!(read_all(&vfs, "/hello.txt"), b"hello world");
    assert_eq!(
        vfs.metadata(&vp("/hello.txt")).expect("metadata").size,
        "hello world".len() as u64
    );
}

/// A payload larger than any single buffer, offered in small pieces: the
/// completed file must contain exactly the bytes offered, in order.
#[test]
fn a_large_write_offered_in_chunks_reassembles_exactly() {
    let vfs = FakeVfs::builder().dir("/").build();
    let payload: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();

    let mut handle = vfs
        .write(&vp("/big.bin"), WriteOptions::default())
        .expect("write must open");
    for chunk in payload.chunks(97) {
        handle.write_all(chunk).expect("chunk accepted");
    }
    handle.finish().expect("finish");

    assert_eq!(read_all(&vfs, "/big.bin"), payload);

    // ...and the read side hands it back incrementally rather than in one go.
    let mut reader = vfs.read(&vp("/big.bin")).expect("read must open");
    let mut buf = [0u8; 1024];
    let mut chunks = 0;
    let mut total = 0;
    loop {
        let read = reader.read(&mut buf).expect("read chunk");
        if read == 0 {
            break;
        }
        assert_eq!(&buf[..read], &payload[total..total + read]);
        total += read;
        chunks += 1;
    }
    assert_eq!(total, payload.len());
    assert!(chunks > 1, "a 100 KB file must not arrive in one chunk");
}

#[test]
fn writing_over_an_existing_file_replaces_its_content_and_size() {
    let vfs = FakeVfs::builder().dir("/").build();
    write_all(&vfs, "/a.txt", b"the original, which is long");
    write_all(&vfs, "/a.txt", b"short");

    assert_eq!(read_all(&vfs, "/a.txt"), b"short");
    assert_eq!(vfs.metadata(&vp("/a.txt")).expect("metadata").size, 5);
    assert_eq!(listing(&vfs, "/"), vec!["a.txt".to_owned()]);
}

#[test]
fn writing_a_directory_is_is_a_directory() {
    let vfs = FakeVfs::builder().dir("/").dir("/docs").build();

    match vfs.write(&vp("/docs"), WriteOptions::default()) {
        Err(VfsError::IsADirectory { path }) => assert_eq!(path, "/docs"),
        other => panic!("expected IsADirectory, got {other:?}"),
    }
}

#[test]
fn writing_into_a_missing_directory_is_not_found_and_creates_nothing() {
    let vfs = FakeVfs::builder().dir("/").build();

    match vfs.write(&vp("/nope/a.txt"), WriteOptions::default()) {
        Err(VfsError::NotFound { path }) => assert_eq!(path, "/nope"),
        other => panic!("expected NotFound naming the parent, got {other:?}"),
    }
    assert_eq!(listing(&vfs, "/"), Vec::<String>::new());
}

#[test]
fn writing_under_a_file_is_not_a_directory() {
    let vfs = FakeVfs::builder().dir("/").file("/blocker.txt", 1).build();

    assert!(matches!(
        vfs.write(&vp("/blocker.txt/a.txt"), WriteOptions::default()),
        Err(VfsError::NotADirectory { .. })
    ));
}

#[test]
fn reading_a_missing_path_is_not_found_and_reading_a_directory_is_is_a_directory() {
    let vfs = FakeVfs::builder().dir("/").dir("/docs").build();

    assert!(matches!(
        vfs.read(&vp("/ghost")),
        Err(VfsError::NotFound { .. })
    ));
    assert!(matches!(
        vfs.read(&vp("/docs")),
        Err(VfsError::IsADirectory { .. })
    ));
    assert!(matches!(
        vfs.read(&vp("/")),
        Err(VfsError::IsADirectory { .. })
    ));
}

/// A fixture that declares only a size has no content to hand back, so the
/// fake yields that many zero bytes — deterministic, identical everywhere,
/// and never a lie about the size it reported through `metadata`.
#[test]
fn a_size_only_fixture_file_reads_as_that_many_zero_bytes() {
    let vfs = FakeVfs::builder().dir("/").file("/declared.bin", 5).build();

    assert_eq!(read_all(&vfs, "/declared.bin"), vec![0u8; 5]);
    assert_eq!(
        vfs.metadata(&vp("/declared.bin")).expect("metadata").size,
        5
    );
}

#[test]
fn a_fixture_can_declare_explicit_content() {
    let vfs = FakeVfs::builder()
        .dir("/")
        .file_with_content("/greeting.txt", "hi there")
        .build();

    assert_eq!(read_all(&vfs, "/greeting.txt"), b"hi there");
    assert_eq!(
        vfs.metadata(&vp("/greeting.txt")).expect("metadata").size,
        8
    );
}

// ------------------------------------------------------- atomic publish ---

/// The core invariant: while a write is in flight, NO operation may reveal
/// the destination — not `list`, not `metadata`, not `read`. "Hidden from the
/// listing" is not enough; this test checks all three deliberately.
#[test]
fn a_destination_is_invisible_to_every_operation_until_the_write_completes() {
    let vfs = FakeVfs::builder().dir("/").build();
    let dest = vp("/pending.txt");

    let mut handle = vfs
        .write(&dest, WriteOptions::default())
        .expect("write must open");
    handle.write_all(b"partial content").expect("write_all");

    assert!(
        matches!(vfs.metadata(&dest), Err(VfsError::NotFound { .. })),
        "metadata must not reveal an in-flight write"
    );
    assert!(
        matches!(vfs.read(&dest), Err(VfsError::NotFound { .. })),
        "read must not reveal an in-flight write"
    );
    assert_eq!(
        listing(&vfs, "/"),
        Vec::<String>::new(),
        "list must not reveal an in-flight write"
    );
    assert_eq!(vfs.in_flight_writes(), 1);

    handle.finish().expect("finish must publish");

    assert_eq!(read_all(&vfs, "/pending.txt"), b"partial content");
    assert_eq!(listing(&vfs, "/"), vec!["pending.txt".to_owned()]);
    assert_eq!(vfs.in_flight_writes(), 0);
}

/// Abandon-and-inspect: dropping a handle mid-write must leave the medium
/// exactly as it was — no destination, and no stray staging slot either.
#[test]
fn an_abandoned_write_leaves_nothing_enumerable_and_no_stray_temporary() {
    let vfs = FakeVfs::builder().dir("/").file("/existing.txt", 2).build();
    let dest = vp("/abandoned.txt");

    {
        let mut handle = vfs
            .write(&dest, WriteOptions::default())
            .expect("write must open");
        handle.write_all(b"never published").expect("write_all");
        // Dropped here without finishing.
    }

    assert!(matches!(
        vfs.metadata(&dest),
        Err(VfsError::NotFound { .. })
    ));
    assert!(matches!(vfs.read(&dest), Err(VfsError::NotFound { .. })));
    assert_eq!(
        listing(&vfs, "/"),
        vec!["existing.txt".to_owned()],
        "the listing must show exactly what was there before"
    );
    assert_eq!(
        vfs.in_flight_writes(),
        0,
        "the staging slot must be released, not merely unreachable"
    );
}

/// The explicit spelling of the same thing, for a caller that means it.
#[test]
fn explicitly_abandoning_a_write_publishes_nothing() {
    let vfs = FakeVfs::builder().dir("/").build();
    let dest = vp("/abandoned.txt");

    let mut handle = vfs
        .write(&dest, WriteOptions::default())
        .expect("write must open");
    handle.write_all(b"discard me").expect("write_all");
    handle.abandon();

    assert!(matches!(
        vfs.metadata(&dest),
        Err(VfsError::NotFound { .. })
    ));
    assert_eq!(vfs.in_flight_writes(), 0);
}

/// An abandoned *overwrite* must leave the previous content readable in
/// full — not truncated, not mixed with the abandoned bytes.
#[test]
fn an_abandoned_overwrite_leaves_the_original_content_complete() {
    let vfs = FakeVfs::builder().dir("/").build();
    let original = b"the original content, which is comfortably longer than the replacement";
    write_all(&vfs, "/a.txt", original);

    {
        let mut handle = vfs
            .write(&vp("/a.txt"), WriteOptions::default())
            .expect("write must open");
        handle.write_all(b"REPLACEMENT").expect("write_all");
    }

    assert_eq!(read_all(&vfs, "/a.txt"), original);
    assert_eq!(
        vfs.metadata(&vp("/a.txt")).expect("metadata").size,
        original.len() as u64
    );
    assert_eq!(vfs.in_flight_writes(), 0);
}

/// A write whose destination turned into a directory while bytes were
/// flowing must fail at publish and leave nothing behind — the re-check at
/// completion is not decoration.
#[test]
fn publishing_over_a_path_that_became_a_directory_fails_and_leaves_no_remnant() {
    let vfs = FakeVfs::builder().dir("/").build();
    let dest = vp("/contested");

    let mut handle = vfs
        .write(&dest, WriteOptions::default())
        .expect("write must open");
    handle.write_all(b"bytes").expect("write_all");
    vfs.mkdir(&dest)
        .expect("the path is free until publication");

    assert!(matches!(
        handle.finish(),
        Err(VfsError::IsADirectory { .. })
    ));
    assert!(vfs.metadata(&dest).expect("metadata").is_dir());
    assert_eq!(vfs.in_flight_writes(), 0);
}

#[test]
fn two_writes_to_the_same_destination_stage_independently() {
    let vfs = FakeVfs::builder().dir("/").build();
    let dest = vp("/race.txt");

    let mut first = vfs
        .write(&dest, WriteOptions::default())
        .expect("first open");
    let mut second = vfs
        .write(&dest, WriteOptions::default())
        .expect("second open");
    first.write_all(b"first").expect("first write");
    second.write_all(b"second").expect("second write");
    assert_eq!(vfs.in_flight_writes(), 2);

    first.finish().expect("first publishes");
    assert_eq!(read_all(&vfs, "/race.txt"), b"first");
    second.finish().expect("second publishes over it");
    assert_eq!(read_all(&vfs, "/race.txt"), b"second");
    assert_eq!(vfs.in_flight_writes(), 0);
}

// --------------------------------------------------------- capabilities ---

/// Task 1.3 / 2.5, the `true` half: `FakeVfs` reports every flag, so every
/// operation must actually work on a valid input — never `Unsupported`.
/// The `false` half runs against the default provider in `quickthorn-vfs`.
#[test]
fn every_reported_capability_is_backed_by_a_working_operation() {
    let caps = FakeVfs::empty().capabilities();
    assert!(caps.list);
    assert!(caps.metadata);
    assert!(caps.metadata_no_follow);
    assert!(caps.read);
    assert!(caps.read_bounded_no_follow);
    assert!(caps.write);
    assert!(caps.mkdir);
    assert!(caps.delete);
    assert!(caps.rename);
    assert!(caps.watch);
    assert!(
        caps.atomic_publish,
        "the fake stages writes outside the node map, so it can promise this"
    );

    let vfs = FakeVfs::builder().dir("/").build();
    let outcomes: Vec<(&str, Result<(), VfsError>)> = vec![
        ("mkdir", vfs.mkdir(&vp("/dir"))),
        (
            "write",
            vfs.write(&vp("/f.txt"), WriteOptions::default())
                .and_then(|h| h.finish()),
        ),
        ("read", vfs.read(&vp("/f.txt")).map(|_| ())),
        ("metadata", vfs.metadata(&vp("/f.txt")).map(|_| ())),
        (
            "metadata_no_follow",
            vfs.metadata_no_follow(&vp("/f.txt")).map(|_| ()),
        ),
        (
            "read_bounded_no_follow",
            vfs.read_bounded_no_follow(&vp("/f.txt"), 0).map(|_| ()),
        ),
        (
            "list",
            vfs.list(&vp("/"), ListOptions::default()).map(|_| ()),
        ),
        (
            "rename",
            vfs.rename(&vp("/f.txt"), &vp("/g.txt"), RenameOptions::default()),
        ),
        ("delete", vfs.delete(&vp("/g.txt"), DeleteMode::Single)),
        ("watch", vfs.watch(&vp("/")).map(|_| ())),
    ];

    for (op, outcome) in outcomes {
        assert!(
            outcome.is_ok(),
            "{op} is reported as supported but failed on a valid input: {outcome:?}"
        );
    }
}

// NOTE: `StagedWriteSink`'s "used after completion" guard has deliberately no
// test here. `WriteHandle::finish`/`abandon` consume the handle, so the sink
// cannot be reached again through the public API — the guard is defensive
// against a future caller holding a `Box<dyn WriteSink>` directly, and a test
// that could only reach it by pretending otherwise would assert the wrong
// subject. It is reachable, and covered, once group 3 can script a sink.
