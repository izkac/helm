//! `TarArchiveProvider` against a FakeVfs parent (rewrite-on-commit).

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::io::Write;
use std::sync::Arc;

use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{
    ArchiveKind, DeleteMode, FileType, ListOptions, RenameOptions, TarArchiveProvider, VPath,
    VfsError, VfsProvider, WriteOptions,
};

fn vp(s: &str) -> VPath {
    VPath::parse(s).expect("valid path")
}

fn read_all(provider: &dyn VfsProvider, path: &VPath) -> Vec<u8> {
    let mut handle = provider.read(path).expect("open read");
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = handle.read(&mut buf).expect("read chunk");
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
    }
    out
}

fn list_names(provider: &dyn VfsProvider, path: &VPath) -> Vec<String> {
    provider
        .list(path, ListOptions::default())
        .expect("list")
        .map(|e| e.expect("entry").name.display())
        .collect()
}

/// Build an uncompressed ustar containing `photos/a.jpg` with fixture bytes.
fn fixture_tar_bytes() -> (Vec<u8>, Vec<u8>) {
    let photo = b"JPEG-FIXTURE-BYTES".to_vec();
    let mut tar_buf = Vec::new();
    {
        let mut builder = tar::Builder::new(&mut tar_buf);
        let mut dir = tar::Header::new_gnu();
        dir.set_path("photos/").expect("dir path");
        dir.set_entry_type(tar::EntryType::Directory);
        dir.set_size(0);
        dir.set_mode(0o755);
        dir.set_cksum();
        builder.append(&dir, std::io::empty()).expect("append dir");

        let mut file = tar::Header::new_gnu();
        file.set_path("photos/a.jpg").expect("file path");
        file.set_size(photo.len() as u64);
        file.set_mode(0o644);
        file.set_cksum();
        builder
            .append(&file, photo.as_slice())
            .expect("append file");
        builder.finish().expect("finish tar");
    }
    (tar_buf, photo)
}

fn gzip_wrap(tar_bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut encoder = flate2::write::GzEncoder::new(&mut out, flate2::Compression::default());
        encoder.write_all(tar_bytes).expect("gzip write");
        encoder.finish().expect("gzip finish");
    }
    out
}

fn open_tar_on_fake() -> (Arc<FakeVfs>, TarArchiveProvider, Vec<u8>, Vec<u8>) {
    let (tar_bytes, photo) = fixture_tar_bytes();
    let original = tar_bytes.clone();
    let parent = Arc::new(
        FakeVfs::builder()
            .dir("/data")
            .file_with_content("/data/backup.tar", tar_bytes)
            .build(),
    );
    let tar = TarArchiveProvider::new(
        Arc::clone(&parent) as Arc<dyn VfsProvider + Send + Sync>,
        vp("/data/backup.tar"),
        ArchiveKind::Tar,
    );
    (parent, tar, photo, original)
}

fn open_tar_gz_on_fake() -> (Arc<FakeVfs>, TarArchiveProvider, Vec<u8>, Vec<u8>) {
    let (tar_bytes, photo) = fixture_tar_bytes();
    let gz_bytes = gzip_wrap(&tar_bytes);
    let original = gz_bytes.clone();
    let parent = Arc::new(
        FakeVfs::builder()
            .dir("/data")
            .file_with_content("/data/backup.tar.gz", gz_bytes)
            .build(),
    );
    let tar = TarArchiveProvider::new(
        Arc::clone(&parent) as Arc<dyn VfsProvider + Send + Sync>,
        vp("/data/backup.tar.gz"),
        ArchiveKind::TarGz,
    );
    (parent, tar, photo, original)
}

#[test]
fn list_and_read_a_plain_tar_member() {
    let (_parent, tar, photo, _original) = open_tar_on_fake();

    let root = list_names(&tar, &vp("/"));
    assert_eq!(root, vec!["photos".to_string()], "fixture root children");

    let photos = list_names(&tar, &vp("/photos"));
    assert_eq!(
        photos,
        vec!["a.jpg".to_string()],
        "photos/ children from fixture"
    );

    let meta = tar.metadata(&vp("/photos/a.jpg")).expect("meta");
    assert_eq!(meta.file_type, FileType::File);
    assert_eq!(meta.size, photo.len() as u64);

    let got = read_all(&tar, &vp("/photos/a.jpg"));
    assert_eq!(got, photo, "member bytes must match fixture");
}

#[test]
fn list_and_read_a_tar_gz_member() {
    let (_parent, tar, photo, _original) = open_tar_gz_on_fake();

    let root = list_names(&tar, &vp("/"));
    assert_eq!(root, vec!["photos".to_string()], "tar.gz root children");

    let got = read_all(&tar, &vp("/photos/a.jpg"));
    assert_eq!(got, photo, "tar.gz member bytes must match fixture");
}

#[test]
fn watch_is_unsupported_and_caps_report_watch_false() {
    let (_parent, tar, _photo, _original) = open_tar_on_fake();
    let caps = tar.capabilities();
    assert!(!caps.watch, "archive providers must not claim watch");
    assert!(caps.list && caps.read && caps.write && caps.atomic_publish);

    let err = tar.watch(&vp("/")).expect_err("watch must refuse");
    assert!(
        matches!(err, VfsError::Unsupported { op: "watch" }),
        "expected Unsupported(watch), got {err:?}"
    );
}

#[test]
fn write_new_member_is_visible_after_finish() {
    let (parent, tar, _photo, original) = open_tar_on_fake();
    let dest = vp("/photos/readme.txt");
    let payload = b"hello from rewrite".to_vec();

    {
        let mut handle = tar
            .write(&dest, WriteOptions::default())
            .expect("open write");
        handle.write_all(&payload).expect("write bytes");
        handle.finish().expect("publish rewrite");
    }

    let names = list_names(&tar, &vp("/photos"));
    assert!(
        names.iter().any(|n| n == "readme.txt"),
        "finished write must appear in list, got {names:?}"
    );
    assert_eq!(read_all(&tar, &dest), payload);

    let after = read_all(parent.as_ref(), &vp("/data/backup.tar"));
    assert_ne!(after, original, "parent archive blob must be replaced");
}

#[test]
fn abandoned_member_write_leaves_original_archive_intact() {
    let (parent, tar, photo, original) = open_tar_on_fake();
    let dest = vp("/photos/doomed.txt");

    {
        let mut handle = tar
            .write(&dest, WriteOptions::default())
            .expect("open write");
        handle.write_all(b"should never publish").expect("stage");
        handle.abandon();
    }

    assert_eq!(
        read_all(parent.as_ref(), &vp("/data/backup.tar")),
        original,
        "abandoned write must not replace the parent archive blob"
    );
    assert_eq!(
        list_names(&tar, &vp("/photos")),
        vec!["a.jpg".to_string()],
        "member list must be unchanged after abandon"
    );
    assert_eq!(read_all(&tar, &vp("/photos/a.jpg")), photo);
    assert!(
        matches!(tar.metadata(&dest), Err(VfsError::NotFound { .. })),
        "abandoned destination must not exist"
    );
}

#[test]
fn mkdir_is_visible_after_publish() {
    let (parent, tar, _photo, original) = open_tar_on_fake();

    tar.mkdir(&vp("/albums")).expect("mkdir");

    let root = list_names(&tar, &vp("/"));
    assert!(
        root.iter().any(|n| n == "albums"),
        "mkdir must show in root list, got {root:?}"
    );
    let meta = tar.metadata(&vp("/albums")).expect("meta");
    assert_eq!(meta.file_type, FileType::Dir);

    let after = read_all(parent.as_ref(), &vp("/data/backup.tar"));
    assert_ne!(after, original, "mkdir must rewrite the parent archive");
}

#[test]
fn delete_member_removes_it_without_os_path() {
    let (_parent, tar, _photo, _original) = open_tar_on_fake();

    assert!(
        matches!(
            tar.to_os_path(&vp("/photos/a.jpg")),
            Err(VfsError::Unsupported { op: "to_os_path" })
        ),
        "to_os_path must stay unsupported"
    );

    tar.delete(&vp("/photos/a.jpg"), DeleteMode::Single)
        .expect("delete member");

    assert!(matches!(
        tar.metadata(&vp("/photos/a.jpg")),
        Err(VfsError::NotFound { .. })
    ));
    assert_eq!(list_names(&tar, &vp("/photos")), Vec::<String>::new());
}

#[test]
fn rename_member_moves_within_archive() {
    let (_parent, tar, photo, _original) = open_tar_on_fake();

    tar.rename(
        &vp("/photos/a.jpg"),
        &vp("/photos/b.jpg"),
        RenameOptions::default(),
    )
    .expect("rename");

    assert!(matches!(
        tar.metadata(&vp("/photos/a.jpg")),
        Err(VfsError::NotFound { .. })
    ));
    assert_eq!(read_all(&tar, &vp("/photos/b.jpg")), photo);
}

#[test]
fn invalid_paths_limits_and_conflicts_return_precise_errors_without_mutation() {
    let (_parent, tar, photo, _original) = open_tar_on_fake();
    assert_eq!(tar.archive_path(), &vp("/data/backup.tar"));

    assert!(matches!(
        tar.read(&vp("/")),
        Err(VfsError::IsADirectory { .. })
    ));
    assert!(matches!(
        tar.read(&vp("/photos")),
        Err(VfsError::IsADirectory { .. })
    ));
    assert!(matches!(
        tar.read(&vp("/missing")),
        Err(VfsError::NotFound { .. })
    ));
    assert!(matches!(
        tar.list(&vp("/photos/a.jpg"), ListOptions::default()),
        Err(VfsError::NotADirectory { .. })
    ));
    assert!(matches!(
        tar.list(&vp("/missing"), ListOptions::default()),
        Err(VfsError::NotFound { .. })
    ));

    assert!(matches!(
        tar.write(&vp("/"), WriteOptions::default()),
        Err(VfsError::InvalidInput { .. })
    ));
    assert!(matches!(
        tar.write(&vp("/missing/file"), WriteOptions::default()),
        Err(VfsError::NotFound { .. })
    ));
    assert!(matches!(
        tar.write(&vp("/photos/a.jpg/file"), WriteOptions::default()),
        Err(VfsError::NotADirectory { .. })
    ));
    assert!(matches!(
        tar.write(&vp("/photos"), WriteOptions::default()),
        Err(VfsError::IsADirectory { .. })
    ));

    assert!(matches!(
        tar.mkdir(&vp("/")),
        Err(VfsError::AlreadyExists { .. })
    ));
    assert!(matches!(
        tar.mkdir(&vp("/photos")),
        Err(VfsError::AlreadyExists { .. })
    ));
    assert!(matches!(
        tar.mkdir(&vp("/missing/dir")),
        Err(VfsError::NotFound { .. })
    ));
    assert!(matches!(
        tar.mkdir(&vp("/photos/a.jpg/dir")),
        Err(VfsError::NotADirectory { .. })
    ));
    let max_file = format!("/{}", "f".repeat(100));
    assert!(tar.write(&vp(&max_file), WriteOptions::default()).is_ok());
    assert!(matches!(
        tar.mkdir(&vp(&max_file)),
        Err(VfsError::InvalidInput { .. })
    ));
    let too_long = format!("/{}", "x".repeat(101));
    assert!(matches!(
        tar.write(&vp(&too_long), WriteOptions::default()),
        Err(VfsError::InvalidInput { .. })
    ));

    assert!(matches!(
        tar.delete(&vp("/"), DeleteMode::Single),
        Err(VfsError::InvalidInput { .. })
    ));
    assert!(matches!(
        tar.delete(&vp("/missing"), DeleteMode::Single),
        Err(VfsError::NotFound { .. })
    ));
    assert!(matches!(
        tar.delete(&vp("/photos"), DeleteMode::Single),
        Err(VfsError::DirectoryNotEmpty { .. })
    ));

    assert!(matches!(
        tar.rename(&vp("/"), &vp("/elsewhere"), RenameOptions::default()),
        Err(VfsError::InvalidInput { .. })
    ));
    assert!(matches!(
        tar.rename(
            &vp("/photos"),
            &vp("/photos/nested"),
            RenameOptions::default()
        ),
        Err(VfsError::InvalidInput { .. })
    ));
    assert!(matches!(
        tar.rename(&vp("/missing"), &vp("/renamed"), RenameOptions::default()),
        Err(VfsError::NotFound { .. })
    ));
    assert!(matches!(
        tar.rename(
            &vp("/photos/a.jpg"),
            &vp("/missing/a.jpg"),
            RenameOptions::default()
        ),
        Err(VfsError::NotFound { .. })
    ));
    assert_eq!(read_all(&tar, &vp("/photos/a.jpg")), photo);
}

#[test]
fn overwrite_directory_rename_and_recursive_delete_keep_archive_semantics() {
    let (_parent, tar, photo, _original) = open_tar_on_fake();
    {
        let mut handle = tar
            .write(&vp("/photos/b.jpg"), WriteOptions::default())
            .expect("destination write");
        handle.write_all(b"old destination").expect("write");
        handle.finish().expect("finish");
    }
    assert!(matches!(
        tar.rename(
            &vp("/photos/a.jpg"),
            &vp("/photos/b.jpg"),
            RenameOptions::default()
        ),
        Err(VfsError::AlreadyExists { .. })
    ));
    tar.rename(
        &vp("/photos/a.jpg"),
        &vp("/photos/b.jpg"),
        RenameOptions { overwrite: true },
    )
    .expect("overwrite file");
    assert_eq!(read_all(&tar, &vp("/photos/b.jpg")), photo);

    let (_parent, tar, photo, _original) = open_tar_on_fake();
    tar.rename(&vp("/photos"), &vp("/gallery"), RenameOptions::default())
        .expect("rename directory");
    assert_eq!(read_all(&tar, &vp("/gallery/a.jpg")), photo);
    tar.delete(&vp("/gallery"), DeleteMode::Recursive)
        .expect("recursive delete");
    assert!(matches!(
        tar.metadata(&vp("/gallery")),
        Err(VfsError::NotFound { .. })
    ));
}

#[test]
fn duplicate_and_implicit_entries_are_normalized_to_one_directory_child() {
    let mut bytes = Vec::new();
    {
        let mut builder = tar::Builder::new(&mut bytes);
        let mut root = tar::Header::new_gnu();
        root.set_path(".").expect("root marker path");
        root.set_entry_type(tar::EntryType::Directory);
        root.set_size(0);
        root.set_mode(0o755);
        root.set_cksum();
        builder
            .append(&root, std::io::empty())
            .expect("root marker");
        for payload in [b"shadowed".as_slice(), b"duplicate".as_slice()] {
            let mut header = tar::Header::new_gnu();
            header.set_path("node").expect("node path");
            header.set_size(payload.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder.append(&header, payload).expect("node entry");
        }
        let mut child = tar::Header::new_gnu();
        child.set_path("node/child.txt").expect("child path");
        child.set_size(5);
        child.set_mode(0o644);
        child.set_cksum();
        builder.append(&child, b"child".as_slice()).expect("child");
        let mut hidden = tar::Header::new_gnu();
        hidden.set_path(".hidden/").expect("hidden path");
        hidden.set_entry_type(tar::EntryType::Directory);
        hidden.set_size(0);
        hidden.set_mode(0o755);
        hidden.set_cksum();
        builder
            .append(&hidden, std::io::empty())
            .expect("hidden directory");
        builder.finish().expect("finish tar");
    }
    let parent = Arc::new(
        FakeVfs::builder()
            .dir("/data")
            .file_with_content("/data/edges.tar", bytes)
            .build(),
    );
    let tar = TarArchiveProvider::new(
        Arc::clone(&parent) as Arc<dyn VfsProvider + Send + Sync>,
        vp("/data/edges.tar"),
        ArchiveKind::Tar,
    );

    let root = tar
        .list(&vp("/"), ListOptions::default())
        .expect("root list")
        .map(|entry| entry.expect("entry"))
        .collect::<Vec<_>>();
    assert_eq!(
        root.iter()
            .map(|entry| entry.name.display())
            .collect::<Vec<_>>(),
        vec![".hidden", "node"]
    );
    assert_eq!(root[0].metadata.file_type, FileType::Dir);
    assert!(root[0].metadata.is_hidden);
    assert_eq!(root[1].metadata.file_type, FileType::Dir);
    assert_eq!(list_names(&tar, &vp("/node")), vec!["child.txt"]);
    assert_eq!(read_all(&tar, &vp("/node/child.txt")), b"child");
}

#[test]
fn truncated_tar_list_returns_typed_error() {
    // Truncated after a partial header — must not panic.
    let truncated = {
        let (full, _) = fixture_tar_bytes();
        assert!(full.len() > 100, "fixture must be large enough to truncate");
        full[..100].to_vec()
    };
    let parent = Arc::new(
        FakeVfs::builder()
            .dir("/data")
            .file_with_content("/data/broken.tar", truncated)
            .build(),
    );
    let tar = TarArchiveProvider::new(
        Arc::clone(&parent) as Arc<dyn VfsProvider + Send + Sync>,
        vp("/data/broken.tar"),
        ArchiveKind::Tar,
    );

    let err = tar
        .list(&vp("/"), ListOptions::default())
        .expect_err("truncated tar must fail typed");
    assert!(
        matches!(
            err,
            VfsError::InvalidInput { .. } | VfsError::Io { .. } | VfsError::Other { .. }
        ),
        "truncated tar must be a typed error, got {err:?}"
    );
}

struct CountingArchive {
    parent: FakeVfs,
    opens: std::sync::atomic::AtomicUsize,
}

impl VfsProvider for CountingArchive {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        self.parent.capabilities()
    }

    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        self.parent.metadata(path)
    }

    fn list(
        &self,
        path: &VPath,
        opts: ListOptions,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::ListingStream> {
        self.parent.list(path, opts)
    }

    fn read(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::ReadHandle> {
        self.opens
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.parent.read(path)
    }
}

#[test]
fn sniff_listing_archive_candidates_opens_no_files() {
    let source = CountingArchive {
        parent: FakeVfs::builder()
            .file_with_content("/one.tar.xz", vec![0])
            .file_with_content("/two.tar.zst", vec![0])
            .file_with_content("/three.iso", vec![0])
            .build(),
        opens: Default::default(),
    };
    let entries = source.list(&vp("/"), ListOptions::default()).unwrap();
    let candidates: Vec<_> = entries
        .map(|entry| entry.unwrap().name.display())
        .filter(|name| quickthorn_vfs::is_archive_extension(name))
        .collect();
    assert_eq!(candidates.len(), 3);
    assert_eq!(source.opens.load(std::sync::atomic::Ordering::Relaxed), 0);
}

#[test]
fn tar_index_reuses_one_pass_and_rebuilds_after_replacement() {
    use std::sync::atomic::Ordering::Relaxed;

    let (bytes, _) = fixture_tar_bytes();
    let archive_path = vp("/a.tar.gz");
    let source = Arc::new(CountingArchive {
        parent: FakeVfs::builder()
            .file_with_content("/a.tar.gz", gzip_wrap(&bytes))
            .build(),
        opens: Default::default(),
    });
    let tar = TarArchiveProvider::new(source.clone(), archive_path.clone(), ArchiveKind::TarGz);
    assert_eq!(list_names(&tar, &vp("/")), ["photos"]);
    assert_eq!(list_names(&tar, &vp("/photos")), ["a.jpg"]);
    assert!(tar.metadata(&vp("/photos/a.jpg")).is_ok());
    assert_eq!(source.opens.load(Relaxed), 1);

    let replacement = gzip_wrap(&[0; 1024]);
    let mut write = source
        .parent
        .write(&archive_path, WriteOptions::default())
        .unwrap();
    write.write_all(&replacement).unwrap();
    write.finish().unwrap();
    assert!(list_names(&tar, &vp("/")).is_empty());
    assert_eq!(source.opens.load(Relaxed), 2);
}

#[test]
fn compressed_tar_mounts_browse_and_refuse_mutation() {
    for (name, bytes) in [
        (
            "nested.tar.xz",
            include_bytes!("fixtures/compressed-tar/nested.tar.xz").as_slice(),
        ),
        (
            "nested.tar.zst",
            include_bytes!("fixtures/compressed-tar/nested.tar.zst").as_slice(),
        ),
        (
            "nested.tar.bz2",
            include_bytes!("fixtures/compressed-tar/nested.tar.bz2").as_slice(),
        ),
    ] {
        let path = vp(&format!("/{name}"));
        let parent = Arc::new(
            FakeVfs::builder()
                .file_with_content(&path.display(), bytes.to_vec())
                .build(),
        );
        let kind = quickthorn_vfs::sniff_archive(parent.as_ref(), &path).expect("sniff fixture");
        let archive = quickthorn_vfs::open_archive_provider(parent.clone(), path.clone(), kind)
            .expect("mount fixture");
        let member = vp("/nested/inside.txt");
        assert_eq!(list_names(archive.as_ref(), &vp("/")), ["nested"]);
        assert_eq!(list_names(archive.as_ref(), &vp("/nested")), ["inside.txt"]);
        assert_eq!(
            read_all(archive.as_ref(), &member),
            b"archive member payload\n"
        );
        assert_eq!(
            archive.metadata(&member).unwrap().mtime,
            Some(1_700_000_000)
        );
        let caps = archive.capabilities();
        assert!(
            !caps.write
                && !caps.mkdir
                && !caps.delete
                && !caps.rename
                && !caps.watch
                && !caps.atomic_publish
        );
        assert!(matches!(
            archive.write(&member, WriteOptions::default()),
            Err(VfsError::Unsupported { .. })
        ));
        assert!(matches!(
            archive.mkdir(&vp("/new")),
            Err(VfsError::Unsupported { .. })
        ));
        assert!(matches!(
            archive.delete(&member, DeleteMode::Single),
            Err(VfsError::Unsupported { .. })
        ));
        assert!(matches!(
            archive.rename(&member, &vp("/new"), RenameOptions::default()),
            Err(VfsError::Unsupported { .. })
        ));
        assert_eq!(read_all(parent.as_ref(), &path), bytes);
    }
}

#[test]
fn tar_index_cancels_the_only_waiter_and_rebuilds() {
    use quickthorn_vfs::{ReadHandle, ReadSource};
    use std::sync::atomic::{AtomicBool, Ordering};

    struct CancellingParent {
        source: CountingArchive,
        cancel: Arc<AtomicBool>,
    }

    struct CancellingSource {
        source: ReadHandle,
        cancel: Arc<AtomicBool>,
    }

    impl ReadSource for CancellingSource {
        fn read_chunk(&mut self, buf: &mut [u8]) -> quickthorn_vfs::Result<usize> {
            let count = self.source.read(buf)?;
            // The input is plain tar, so these are decoded bytes too.
            self.cancel.store(true, Ordering::Release);
            assert!(count <= 64 * 1024);
            Ok(count)
        }
    }

    impl VfsProvider for CancellingParent {
        fn capabilities(&self) -> quickthorn_vfs::Capabilities {
            self.source.capabilities()
        }

        fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
            self.source.metadata(path)
        }

        fn read(&self, path: &VPath) -> quickthorn_vfs::Result<ReadHandle> {
            Ok(ReadHandle::new(Box::new(CancellingSource {
                source: self.source.read(path)?,
                cancel: self.cancel.clone(),
            })))
        }
    }

    let (bytes, _) = fixture_tar_bytes();
    let cancel = Arc::new(AtomicBool::new(false));
    let parent = Arc::new(CancellingParent {
        source: CountingArchive {
            parent: FakeVfs::builder()
                .file_with_content("/a.tar", bytes)
                .build(),
            opens: Default::default(),
        },
        cancel: cancel.clone(),
    });
    let tar = TarArchiveProvider::new(parent.clone(), vp("/a.tar"), ArchiveKind::Tar);
    let options = ListOptions {
        cancel: Some(cancel),
        ..ListOptions::default()
    };
    assert!(tar.list(&vp("/"), options).is_err());
    let abandoned = tar.archive_index_status().unwrap();
    assert_eq!(abandoned.compressed_bytes, 512);
    assert_eq!(list_names(&tar, &vp("/")), ["photos"]);
    assert_eq!(parent.source.opens.load(Ordering::Acquire), 2);
}

#[test]
fn tar_index_reads_gnu_long_names_and_pax_path_size_and_mtime() {
    let name = format!("nested/{}.txt", "a".repeat(150));
    let mut bytes = Vec::new();
    let mut builder = tar::Builder::new(&mut bytes);
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o644);
    header.set_size(1);
    builder.append_data(&mut header, &name, &b"G"[..]).unwrap();
    builder
        .append_pax_extensions([
            ("path", &b"nested/pax.txt"[..]),
            ("size", &b"3"[..]),
            ("mtime", &b"-1.25"[..]),
        ])
        .unwrap();
    header.set_path("placeholder").unwrap();
    header.set_size(1);
    header.set_cksum();
    builder.append(&header, &b"PAX"[..]).unwrap();
    builder.finish().unwrap();
    drop(builder);
    let parent = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a.tar", bytes)
            .build(),
    );
    let tar = TarArchiveProvider::new(parent, vp("/a.tar"), ArchiveKind::Tar);
    assert_eq!(read_all(&tar, &vp(&format!("/{name}"))), b"G");
    let pax = vp("/nested/pax.txt");
    assert_eq!(read_all(&tar, &pax), b"PAX");
    assert_eq!(tar.metadata(&pax).unwrap().mtime, Some(-2));
}
