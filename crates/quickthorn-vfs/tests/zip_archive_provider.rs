//! `ZipArchiveProvider` against a FakeVfs parent (rewrite-on-commit).

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::io::{Cursor, Write};
use std::sync::{Arc, Mutex};

use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{
    ArchiveEncryptionMethod, ArchiveKey, ArchivePassword, ArchivePasswordScope,
    ArchivePasswordSource, DeleteMode, FileType, ListOptions, RenameOptions, VPath, VfsError,
    VfsProvider, WriteOptions, ZipArchiveProvider,
};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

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

/// Build a stored zip containing `photos/a.jpg` with fixture bytes.
fn fixture_zip_bytes() -> (Vec<u8>, Vec<u8>) {
    let photo = b"JPEG-FIXTURE-BYTES".to_vec();
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.add_directory("photos/", opts).expect("dir");
        zip.start_file("photos/a.jpg", opts).expect("start");
        zip.write_all(&photo).expect("write member");
        zip.finish().expect("finish zip");
    }
    (cursor.into_inner(), photo)
}

fn open_zip_on_fake() -> (Arc<FakeVfs>, ZipArchiveProvider, Vec<u8>, Vec<u8>) {
    let (zip_bytes, photo) = fixture_zip_bytes();
    let original = zip_bytes.clone();
    let parent = Arc::new(
        FakeVfs::builder()
            .dir("/data")
            .file_with_content("/data/backup.zip", zip_bytes)
            .build(),
    );
    let zip = ZipArchiveProvider::new(
        Arc::clone(&parent) as Arc<dyn VfsProvider + Send + Sync>,
        vp("/data/backup.zip"),
    );
    (parent, zip, photo, original)
}

#[test]
fn list_and_read_a_zip_member() {
    let (_parent, zip, photo, _original) = open_zip_on_fake();

    let root = list_names(&zip, &vp("/"));
    assert_eq!(root, vec!["photos".to_string()], "fixture root children");

    let photos = list_names(&zip, &vp("/photos"));
    assert_eq!(
        photos,
        vec!["a.jpg".to_string()],
        "photos/ children from fixture"
    );

    let meta = zip.metadata(&vp("/photos/a.jpg")).expect("meta");
    assert_eq!(meta.file_type, FileType::File);
    assert_eq!(meta.size, photo.len() as u64);

    let got = read_all(&zip, &vp("/photos/a.jpg"));
    assert_eq!(got, photo, "member bytes must match fixture");
}

#[test]
fn archive_listing_and_metadata_report_unknown_attributes() {
    let (_parent, zip, _, _) = open_zip_on_fake();
    for dir in [vp("/"), vp("/photos")] {
        let mut entries = zip.list(&dir, ListOptions::default()).expect("zip listing");
        let entry = entries.next().expect("fixture entry").expect("zip entry");
        assert!(entries.next().is_none());
        let mut path = dir;
        path.push(entry.name);

        let expected = quickthorn_vfs::EntryAttributes::default();
        assert_eq!(entry.metadata.attributes, expected);
        assert_eq!(
            zip.metadata(&path).expect("zip metadata").attributes,
            expected
        );
    }
}

#[test]
fn watch_is_unsupported_and_caps_report_watch_false() {
    let (_parent, zip, _photo, _original) = open_zip_on_fake();
    let caps = zip.capabilities();
    assert!(!caps.watch, "archive providers must not claim watch");
    assert!(caps.list && caps.read && caps.write && caps.atomic_publish);

    let err = zip.watch(&vp("/")).expect_err("watch must refuse");
    assert!(
        matches!(err, VfsError::Unsupported { op: "watch" }),
        "expected Unsupported(watch), got {err:?}"
    );
}

#[test]
fn write_new_member_is_visible_after_finish() {
    let (parent, zip, _photo, original) = open_zip_on_fake();
    let dest = vp("/photos/readme.txt");
    let payload = b"hello from rewrite".to_vec();

    {
        let mut handle = zip
            .write(&dest, WriteOptions::default())
            .expect("open write");
        handle.write_all(&payload).expect("write bytes");
        handle.finish().expect("publish rewrite");
    }

    let names = list_names(&zip, &vp("/photos"));
    assert!(
        names.iter().any(|n| n == "readme.txt"),
        "finished write must appear in list, got {names:?}"
    );
    assert_eq!(read_all(&zip, &dest), payload);

    let after = read_all(parent.as_ref(), &vp("/data/backup.zip"));
    assert_ne!(after, original, "parent archive blob must be replaced");
}

#[test]
fn abandoned_member_write_leaves_original_archive_intact() {
    let (parent, zip, photo, original) = open_zip_on_fake();
    let dest = vp("/photos/doomed.txt");

    {
        let mut handle = zip
            .write(&dest, WriteOptions::default())
            .expect("open write");
        handle.write_all(b"should never publish").expect("stage");
        handle.abandon();
    }

    assert_eq!(
        read_all(parent.as_ref(), &vp("/data/backup.zip")),
        original,
        "abandoned write must not replace the parent archive blob"
    );
    assert_eq!(
        list_names(&zip, &vp("/photos")),
        vec!["a.jpg".to_string()],
        "member list must be unchanged after abandon"
    );
    assert_eq!(read_all(&zip, &vp("/photos/a.jpg")), photo);
    assert!(
        matches!(zip.metadata(&dest), Err(VfsError::NotFound { .. })),
        "abandoned destination must not exist"
    );
}

#[test]
fn mkdir_is_visible_after_publish() {
    let (parent, zip, _photo, original) = open_zip_on_fake();

    zip.mkdir(&vp("/albums")).expect("mkdir");

    let root = list_names(&zip, &vp("/"));
    assert!(
        root.iter().any(|n| n == "albums"),
        "mkdir must show in root list, got {root:?}"
    );
    let meta = zip.metadata(&vp("/albums")).expect("meta");
    assert_eq!(meta.file_type, FileType::Dir);

    let after = read_all(parent.as_ref(), &vp("/data/backup.zip"));
    assert_ne!(after, original, "mkdir must rewrite the parent archive");
}

#[test]
fn delete_member_removes_it_without_os_path() {
    let (_parent, zip, _photo, _original) = open_zip_on_fake();

    // Archive providers have no OS path — trash-in-archive is member delete.
    assert!(
        matches!(
            zip.to_os_path(&vp("/photos/a.jpg")),
            Err(VfsError::Unsupported { op: "to_os_path" })
        ),
        "to_os_path must stay unsupported"
    );

    zip.delete(&vp("/photos/a.jpg"), DeleteMode::Single)
        .expect("delete member");

    assert!(matches!(
        zip.metadata(&vp("/photos/a.jpg")),
        Err(VfsError::NotFound { .. })
    ));
    assert_eq!(list_names(&zip, &vp("/photos")), Vec::<String>::new());
}

#[test]
fn rename_member_moves_within_archive() {
    let (_parent, zip, photo, _original) = open_zip_on_fake();

    zip.rename(
        &vp("/photos/a.jpg"),
        &vp("/photos/b.jpg"),
        RenameOptions::default(),
    )
    .expect("rename");

    assert!(matches!(
        zip.metadata(&vp("/photos/a.jpg")),
        Err(VfsError::NotFound { .. })
    ));
    assert_eq!(read_all(&zip, &vp("/photos/b.jpg")), photo);
}

#[test]
fn truncated_zip_list_returns_typed_error() {
    // Truncated after a partial local-file header — must not panic.
    let truncated = {
        let (full, _) = fixture_zip_bytes();
        assert!(full.len() > 40, "fixture must be large enough to truncate");
        full[..40].to_vec()
    };
    let parent = Arc::new(
        FakeVfs::builder()
            .dir("/data")
            .file_with_content("/data/broken.zip", truncated)
            .build(),
    );
    let zip = ZipArchiveProvider::new(
        Arc::clone(&parent) as Arc<dyn VfsProvider + Send + Sync>,
        vp("/data/broken.zip"),
    );

    let err = zip
        .list(&vp("/"), ListOptions::default())
        .expect_err("truncated zip must fail typed");
    assert!(
        matches!(
            err,
            VfsError::InvalidInput { .. } | VfsError::Io { .. } | VfsError::Other { .. }
        ),
        "truncated zip must be a typed error, got {err:?}"
    );
}

#[test]
fn encrypted_zip_read_requires_a_password() {
    let photo = b"secret-bytes";
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zw = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            .with_aes_encryption(zip::AesMode::Aes128, "password");
        zw.start_file("secret.txt", opts).expect("start");
        zw.write_all(photo).expect("write");
        zw.finish().expect("finish");
    }
    let zip_bytes = cursor.into_inner();
    let parent = Arc::new(
        FakeVfs::builder()
            .dir("/data")
            .file_with_content("/data/enc.zip", zip_bytes)
            .build(),
    );
    let zip = ZipArchiveProvider::new(
        Arc::clone(&parent) as Arc<dyn VfsProvider + Send + Sync>,
        vp("/data/enc.zip"),
    );

    let err = zip.read(&vp("/secret.txt")).expect_err("encrypted read");
    assert_eq!(list_names(&zip, &vp("/")), ["secret.txt"]);
    assert_eq!(
        zip.metadata(&vp("/secret.txt")).unwrap().size,
        photo.len() as u64
    );
    assert_eq!(
        err,
        VfsError::ArchivePasswordRequired {
            archive: vp("/data/enc.zip"),
            scope: ArchivePasswordScope::Members,
            method: ArchiveEncryptionMethod::ZipAes,
        },
    );
}

const ZIP_CRYPTO: &[u8] = include_bytes!("fixtures/zip-zipcrypto.zip");
const AES_128: &[u8] = include_bytes!("fixtures/zip-aes128.zip");
const AES_192: &[u8] = include_bytes!("fixtures/zip-aes192.zip");
const AES_256: &[u8] = include_bytes!("fixtures/zip-aes256.zip");
const FIXTURE_PASSWORD: &str = "quickthorn-fixture";
const FIXTURE_PAYLOAD: &[u8] = b"Quickthorn ZIP interoperability fixture.\n";

struct FixturePasswordSource {
    password: Option<&'static str>,
    lookups: Mutex<Vec<ArchiveKey>>,
    rejections: Mutex<Vec<ArchiveKey>>,
}

impl ArchivePasswordSource for FixturePasswordSource {
    fn password_for(&self, key: &ArchiveKey) -> Option<ArchivePassword> {
        self.lookups.lock().unwrap().push(key.clone());
        self.password
            .map(|password| ArchivePassword::new(password.to_owned()))
    }

    fn rejected(&self, key: &ArchiveKey) {
        self.rejections.lock().unwrap().push(key.clone());
    }
}

fn sourced_zip(
    bytes: &[u8],
    password: Option<&'static str>,
) -> (ZipArchiveProvider, Arc<FixturePasswordSource>, ArchiveKey) {
    let relative = vp("/archive.zip");
    let archive_path = vp("/outer.zip/archive.zip");
    let parent = Arc::new(
        FakeVfs::builder()
            .file_with_content("/archive.zip", bytes.to_vec())
            .build(),
    );
    let meta = parent.metadata(&relative).unwrap();
    let key = ArchiveKey {
        path: archive_path.clone(),
        size: meta.size,
        mtime: meta.mtime,
    };
    let source = Arc::new(FixturePasswordSource {
        password,
        lookups: Mutex::default(),
        rejections: Mutex::default(),
    });
    let provider = ZipArchiveProvider::new(parent, relative)
        .with_password_source(archive_path, source.clone());
    (provider, source, key)
}

#[test]
fn reads_all_supported_encryption_methods_from_reference_zips() {
    for (fixture, method) in [
        (ZIP_CRYPTO, ArchiveEncryptionMethod::ZipCrypto),
        (AES_128, ArchiveEncryptionMethod::ZipAes),
        (AES_192, ArchiveEncryptionMethod::ZipAes),
        (AES_256, ArchiveEncryptionMethod::ZipAes),
    ] {
        let member = vp("/member.txt");
        let (locked, source, key) = sourced_zip(fixture, None);
        assert_eq!(list_names(&locked, &vp("/")), ["member.txt"]);
        assert_eq!(
            locked.metadata(&member).unwrap().size,
            FIXTURE_PAYLOAD.len() as u64
        );
        assert!(source.lookups.lock().unwrap().is_empty());
        assert_eq!(
            locked.read(&member).expect_err("password needed"),
            VfsError::ArchivePasswordRequired {
                archive: key.path,
                scope: ArchivePasswordScope::Members,
                method
            },
        );

        let (unlocked, source, key) = sourced_zip(fixture, Some(FIXTURE_PASSWORD));
        assert_eq!(read_all(&unlocked, &member), FIXTURE_PAYLOAD);
        assert_eq!(*source.lookups.lock().unwrap(), [key]);
        assert!(source.rejections.lock().unwrap().is_empty());
    }
}

#[test]
fn rejects_wrong_passwords_before_returning_a_read_handle() {
    let member = vp("/member.txt");
    for fixture in [ZIP_CRYPTO, AES_128, AES_192, AES_256] {
        assert_rejected(fixture, "wrong synthetic password", &member);
    }
}

fn assert_rejected(fixture: &[u8], password: &'static str, member: &VPath) {
    let (provider, source, key) = sourced_zip(fixture, Some(password));
    let err = provider
        .read(member)
        .expect_err("unverified member must not yield a read handle");
    assert!(!format!("{err} {err:?}").contains(password));
    assert!(
        matches!(err, VfsError::ArchivePasswordRejected { archive, .. } if archive == key.path)
    );
    assert_eq!(*source.rejections.lock().unwrap(), [key]);
}

#[test]
fn rejects_zipcrypto_header_collision_at_crc() {
    const COLLISION_PASSWORD: &str = "wrong-fixture-797";
    let mut archive = zip::ZipArchive::new(Cursor::new(ZIP_CRYPTO)).unwrap();
    let mut entry = archive
        .by_index_decrypt(0, COLLISION_PASSWORD.as_bytes())
        .expect("1-byte check passes");
    let error = std::io::Read::read_to_end(&mut entry, &mut Vec::new()).expect_err("CRC must fail");
    assert_eq!(error.to_string(), "Invalid checksum");
    assert_rejected(ZIP_CRYPTO, COLLISION_PASSWORD, &vp("/member.txt"));
}

#[test]
fn refuses_unsupported_zip_encryption_without_looking_up_passwords() {
    let mut fixture = ZIP_CRYPTO.to_vec();
    let (header, central) = {
        let mut archive = zip::ZipArchive::new(Cursor::new(&fixture)).unwrap();
        let entry = archive.by_index_raw(0).unwrap();
        (
            entry.header_start() as usize,
            entry.central_header_start() as usize,
        )
    };
    // PKWARE strong-encryption flag in both headers.
    fixture[header + 6] |= 1 << 6;
    fixture[central + 8] |= 1 << 6;
    let (zip, source, _) = sourced_zip(&fixture, Some(FIXTURE_PASSWORD));
    assert_eq!(list_names(&zip, &vp("/")), ["member.txt"]);
    assert!(matches!(
        zip.read(&vp("/member.txt")),
        Err(VfsError::ArchiveEncryptionUnsupported { .. })
    ));
    assert!(source.lookups.lock().unwrap().is_empty());
}

#[test]
fn rejects_undersized_zip_aes_payload_before_password_lookup() {
    let mut fixture = AES_256.to_vec();
    let central = {
        let mut archive = zip::ZipArchive::new(Cursor::new(&fixture)).unwrap();
        let entry = archive.by_index_raw(0).unwrap();
        entry.central_header_start() as usize
    };
    fixture[central + 20..central + 24].copy_from_slice(&1u32.to_le_bytes());
    let (zip, source, _) = sourced_zip(&fixture, Some(FIXTURE_PASSWORD));
    assert!(matches!(
        zip.read(&vp("/member.txt")),
        Err(VfsError::InvalidInput { .. })
    ));
    assert!(source.lookups.lock().unwrap().is_empty());
}

#[test]
fn refuses_zipcrypto_rewrite_that_would_drop_encryption_metadata() {
    let (zip, source, _) = sourced_zip(ZIP_CRYPTO, Some(FIXTURE_PASSWORD));
    let mut write = zip.write(&vp("/new.txt"), WriteOptions::default()).unwrap();
    write.write_all(b"added member").unwrap();
    assert_eq!(
        write.finish(),
        Err(VfsError::Unsupported {
            op: "rewrite encrypted zip"
        })
    );
    assert!(source.lookups.lock().unwrap().is_empty());
    assert_eq!(list_names(&zip, &vp("/")), ["member.txt"]);
    assert_eq!(read_all(&zip, &vp("/member.txt")), FIXTURE_PAYLOAD);
}

#[test]
fn deleting_the_last_zipcrypto_member_needs_no_password() {
    let (zip, source, _) = sourced_zip(ZIP_CRYPTO, None);
    zip.delete(&vp("/member.txt"), DeleteMode::Single).unwrap();
    assert!(list_names(&zip, &vp("/")).is_empty());
    assert!(source.lookups.lock().unwrap().is_empty());
}

#[test]
fn authenticates_zip_aes_even_when_the_payload_is_empty() {
    const PASSWORD: &str = "fixture-??";
    for (compression, payload) in [
        (CompressionMethod::Stored, Vec::new()),
        (CompressionMethod::Deflated, FIXTURE_PAYLOAD.repeat(100)),
    ] {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default()
            .compression_method(compression)
            .with_aes_encryption(zip::AesMode::Aes256, PASSWORD);
        writer.start_file(r"docs\member.txt", options).unwrap();
        writer.write_all(&payload).unwrap();
        let mut fixture = writer.finish().unwrap().into_inner();
        let member = vp("/docs/member.txt");
        let (zip, _, _) = sourced_zip(&fixture, Some(PASSWORD));
        assert_eq!(read_all(&zip, &member), payload);

        let last = {
            let mut archive = zip::ZipArchive::new(Cursor::new(&fixture)).unwrap();
            let entry = archive.by_index_raw(0).unwrap();
            (entry.data_start().unwrap() + entry.compressed_size() - 1) as usize
        };
        fixture[last] ^= 0x80;
        assert_rejected(&fixture, PASSWORD, &member);
    }
}

#[test]
fn invalid_paths_and_conflicts_return_precise_errors_without_mutation() {
    let (_parent, zip, photo, _original) = open_zip_on_fake();
    assert_eq!(zip.archive_path(), &vp("/data/backup.zip"));

    assert!(matches!(
        zip.read(&vp("/")),
        Err(VfsError::IsADirectory { .. })
    ));
    assert!(matches!(
        zip.read(&vp("/photos")),
        Err(VfsError::IsADirectory { .. })
    ));
    assert!(matches!(
        zip.read(&vp("/missing")),
        Err(VfsError::NotFound { .. })
    ));
    assert!(matches!(
        zip.list(&vp("/photos/a.jpg"), ListOptions::default()),
        Err(VfsError::NotADirectory { .. })
    ));
    assert!(matches!(
        zip.list(&vp("/missing"), ListOptions::default()),
        Err(VfsError::NotFound { .. })
    ));
    assert!(matches!(
        zip.metadata(&vp("/missing")),
        Err(VfsError::NotFound { .. })
    ));

    assert!(matches!(
        zip.write(&vp("/"), WriteOptions::default()),
        Err(VfsError::InvalidInput { .. })
    ));
    assert!(matches!(
        zip.write(&vp("/missing/file"), WriteOptions::default()),
        Err(VfsError::NotFound { .. })
    ));
    assert!(matches!(
        zip.write(&vp("/photos/a.jpg/file"), WriteOptions::default()),
        Err(VfsError::NotADirectory { .. })
    ));
    assert!(matches!(
        zip.write(&vp("/photos"), WriteOptions::default()),
        Err(VfsError::IsADirectory { .. })
    ));

    assert!(matches!(
        zip.mkdir(&vp("/")),
        Err(VfsError::AlreadyExists { .. })
    ));
    assert!(matches!(
        zip.mkdir(&vp("/photos")),
        Err(VfsError::AlreadyExists { .. })
    ));
    assert!(matches!(
        zip.mkdir(&vp("/missing/dir")),
        Err(VfsError::NotFound { .. })
    ));
    assert!(matches!(
        zip.mkdir(&vp("/photos/a.jpg/dir")),
        Err(VfsError::NotADirectory { .. })
    ));

    assert!(matches!(
        zip.delete(&vp("/"), DeleteMode::Single),
        Err(VfsError::InvalidInput { .. })
    ));
    assert!(matches!(
        zip.delete(&vp("/missing"), DeleteMode::Single),
        Err(VfsError::NotFound { .. })
    ));
    assert!(matches!(
        zip.delete(&vp("/photos"), DeleteMode::Single),
        Err(VfsError::DirectoryNotEmpty { .. })
    ));

    assert!(matches!(
        zip.rename(&vp("/"), &vp("/elsewhere"), RenameOptions::default()),
        Err(VfsError::InvalidInput { .. })
    ));
    assert!(matches!(
        zip.rename(
            &vp("/photos"),
            &vp("/photos/nested"),
            RenameOptions::default()
        ),
        Err(VfsError::InvalidInput { .. })
    ));
    assert!(matches!(
        zip.rename(&vp("/missing"), &vp("/renamed"), RenameOptions::default()),
        Err(VfsError::NotFound { .. })
    ));
    assert!(matches!(
        zip.rename(
            &vp("/photos/a.jpg"),
            &vp("/missing/a.jpg"),
            RenameOptions::default()
        ),
        Err(VfsError::NotFound { .. })
    ));
    assert_eq!(read_all(&zip, &vp("/photos/a.jpg")), photo);
}

#[test]
fn overwrite_directory_rename_and_recursive_delete_keep_archive_semantics() {
    let (_parent, zip, photo, _original) = open_zip_on_fake();
    {
        let mut handle = zip
            .write(&vp("/photos/b.jpg"), WriteOptions::default())
            .expect("destination write");
        handle.write_all(b"old destination").expect("write");
        handle.finish().expect("finish");
    }
    assert!(matches!(
        zip.rename(
            &vp("/photos/a.jpg"),
            &vp("/photos/b.jpg"),
            RenameOptions::default()
        ),
        Err(VfsError::AlreadyExists { .. })
    ));
    zip.rename(
        &vp("/photos/a.jpg"),
        &vp("/photos/b.jpg"),
        RenameOptions { overwrite: true },
    )
    .expect("overwrite file");
    assert_eq!(read_all(&zip, &vp("/photos/b.jpg")), photo);

    let (_parent, zip, photo, _original) = open_zip_on_fake();
    zip.rename(&vp("/photos"), &vp("/gallery"), RenameOptions::default())
        .expect("rename directory");
    assert_eq!(read_all(&zip, &vp("/gallery/a.jpg")), photo);
    zip.delete(&vp("/gallery"), DeleteMode::Recursive)
        .expect("recursive delete");
    assert!(matches!(
        zip.metadata(&vp("/gallery")),
        Err(VfsError::NotFound { .. })
    ));
}

#[test]
fn implicit_entries_are_normalized_to_one_directory_child() {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut cursor);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        writer.start_file("node", options).expect("node file");
        writer.write_all(b"shadowed file").expect("node bytes");
        writer
            .start_file("node/child.txt", options)
            .expect("implicit child");
        writer.write_all(b"child").expect("child bytes");
        writer
            .add_directory(".hidden/", options)
            .expect("hidden directory");
        writer
            .start_file("/ignored.txt", options)
            .expect("root-prefixed entry");
        writer.write_all(b"ignored").expect("ignored bytes");
        writer.finish().expect("finish zip");
    }
    let parent = Arc::new(
        FakeVfs::builder()
            .dir("/data")
            .file_with_content("/data/edges.zip", cursor.into_inner())
            .build(),
    );
    let zip = ZipArchiveProvider::new(
        Arc::clone(&parent) as Arc<dyn VfsProvider + Send + Sync>,
        vp("/data/edges.zip"),
    );

    let root = zip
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
    assert_eq!(list_names(&zip, &vp("/node")), vec!["child.txt"]);
    assert_eq!(read_all(&zip, &vp("/node/child.txt")), b"child");
}

/// UX-06: PowerShell `Compress-Archive` writes `\` separators. Those members
/// must surface as a navigable hierarchy with modification times, and `..` /
/// absolute names must stay neutralized exactly as with `/`.
#[test]
fn backslash_member_names_form_a_hierarchy_with_mtimes() {
    // 2024-03-05 14:30:20 (DOS time has 2-second resolution).
    let stamp = zip::DateTime::from_date_and_time(2024, 3, 5, 14, 30, 20).expect("dos time");
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut cursor);
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            .last_modified_time(stamp);
        for (name, bytes) in [
            ("readme.txt", &b"top"[..]),
            (r"docs\guide.md", b"guide"),
            (r"docs\deep\note.txt", b"note"),
            (r"..\escape.txt", b"evil"),
            (r"docs\..\..\escape2.txt", b"evil"),
            (r"\absolute.txt", b"evil"),
        ] {
            writer.start_file(name, options).expect("start member");
            writer.write_all(bytes).expect("member bytes");
        }
        writer.finish().expect("finish zip");
    }
    let parent = Arc::new(
        FakeVfs::builder()
            .dir("/data")
            .file_with_content("/data/win.zip", cursor.into_inner())
            .build(),
    );
    let zip = ZipArchiveProvider::new(
        Arc::clone(&parent) as Arc<dyn VfsProvider + Send + Sync>,
        vp("/data/win.zip"),
    );
    let expected_mtime = 1_709_649_020; // 2024-03-05T14:30:20Z

    let root = zip
        .list(&vp("/"), ListOptions::default())
        .expect("root list")
        .map(|entry| entry.expect("entry"))
        .collect::<Vec<_>>();
    assert_eq!(
        root.iter()
            .map(|entry| entry.name.display())
            .collect::<Vec<_>>(),
        vec!["docs", "readme.txt"],
        r"`\` names nest; `..` and absolute names are dropped"
    );
    assert_eq!(root[0].metadata.file_type, FileType::Dir);
    assert_eq!(root[1].metadata.mtime, Some(expected_mtime));

    let docs = zip
        .list(&vp("/docs"), ListOptions::default())
        .expect("docs list")
        .map(|entry| entry.expect("entry"))
        .collect::<Vec<_>>();
    assert_eq!(
        docs.iter()
            .map(|entry| entry.name.display())
            .collect::<Vec<_>>(),
        vec!["deep", "guide.md"]
    );
    assert_eq!(docs[0].metadata.file_type, FileType::Dir);
    assert_eq!(docs[1].metadata.file_type, FileType::File);
    assert_eq!(docs[1].metadata.mtime, Some(expected_mtime));
    assert_eq!(list_names(&zip, &vp("/docs/deep")), vec!["note.txt"]);

    assert_eq!(read_all(&zip, &vp("/docs/guide.md")), b"guide");
    let meta = zip
        .metadata(&vp("/docs/guide.md"))
        .expect("member metadata");
    assert_eq!(meta.file_type, FileType::File);
    assert_eq!(meta.mtime, Some(expected_mtime));
    assert_eq!(
        zip.metadata(&vp("/docs")).expect("implied dir").file_type,
        FileType::Dir
    );

    // Mutations address the normalized name too.
    zip.rename(
        &vp("/docs/guide.md"),
        &vp("/docs/manual.md"),
        RenameOptions::default(),
    )
    .expect("rename backslash member");
    assert_eq!(list_names(&zip, &vp("/docs")), vec!["deep", "manual.md"]);
    zip.delete(&vp("/docs/deep"), DeleteMode::Recursive)
        .expect("delete backslash dir");
    assert_eq!(list_names(&zip, &vp("/docs")), vec!["manual.md"]);
}
