//! `SevenZArchiveProvider` against a FakeVfs parent (read-only).

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::io::Cursor;
use std::sync::Arc;

use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{
    open_archive_provider_with_password_source, sniff_archive, ArchiveEncryptionMethod, ArchiveKey,
    ArchivePassword, ArchivePasswordScope, ArchivePasswordSource, DeleteMode, FileType,
    ListOptions, MountTable, MountedProvider, RenameOptions, SevenZArchiveProvider, VPath,
    VfsError, VfsProvider, WriteOptions,
};
use sevenz_rust::{SevenZArchiveEntry, SevenZWriter};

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

/// Build a 7z containing `docs/readme.txt` with fixture bytes.
fn fixture_sevenz_bytes() -> (Vec<u8>, Vec<u8>) {
    let readme = b"hello-from-7z-fixture".to_vec();
    let mut sz = SevenZWriter::new(Cursor::new(Vec::new())).expect("sevenz writer");
    sz.set_encrypt_header(false);
    let mut first = SevenZArchiveEntry::new();
    first.name = "first.bin".to_owned();
    first.has_stream = true;
    sz.push_archive_entry(first, Some(Cursor::new(b"first-stream")))
        .expect("push preceding member");
    let mut hidden = SevenZArchiveEntry::new();
    hidden.name = ".hidden/".to_owned();
    hidden.is_directory = true;
    sz.push_archive_entry(hidden, None::<Cursor<&[u8]>>)
        .expect("push explicit directory");
    let mut entry = SevenZArchiveEntry::new();
    entry.name = "docs/readme.txt".to_owned();
    entry.has_stream = true;
    sz.push_archive_entry(entry, Some(Cursor::new(readme.as_slice())))
        .expect("push member");
    let cursor = sz.finish().expect("finish 7z");
    let bytes = cursor.into_inner();
    assert_eq!(
        &bytes[..6],
        &[b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C],
        "fixture must start with 7z magic"
    );
    (bytes, readme)
}

fn open_sevenz_on_fake() -> (Arc<FakeVfs>, SevenZArchiveProvider, Vec<u8>) {
    let (sevenz_bytes, readme) = fixture_sevenz_bytes();
    let parent = Arc::new(
        FakeVfs::builder()
            .dir("/data")
            .file_with_content("/data/bundle.7z", sevenz_bytes)
            .build(),
    );
    let sevenz = SevenZArchiveProvider::new(
        Arc::clone(&parent) as Arc<dyn VfsProvider + Send + Sync>,
        vp("/data/bundle.7z"),
    );
    (parent, sevenz, readme)
}

#[test]
fn list_and_read_a_sevenz_member() {
    let (_parent, sevenz, readme) = open_sevenz_on_fake();

    let root = list_names(&sevenz, &vp("/"));
    assert_eq!(
        root,
        vec![
            ".hidden".to_string(),
            "docs".to_string(),
            "first.bin".to_string()
        ],
        "fixture root children"
    );

    let docs = list_names(&sevenz, &vp("/docs"));
    assert_eq!(
        docs,
        vec!["readme.txt".to_string()],
        "docs/ children from fixture"
    );

    let meta = sevenz.metadata(&vp("/docs/readme.txt")).expect("meta");
    assert_eq!(meta.file_type, FileType::File);
    assert_eq!(meta.size, readme.len() as u64);

    let got = read_all(&sevenz, &vp("/docs/readme.txt"));
    assert_eq!(got, readme, "member bytes must match fixture");
}

#[test]
fn watch_is_unsupported_and_caps_report_watch_false() {
    let (_parent, sevenz, _readme) = open_sevenz_on_fake();
    let caps = sevenz.capabilities();
    assert!(!caps.watch, "archive providers must not claim watch");
    assert!(caps.list && caps.read && caps.metadata);
    assert!(
        !caps.write && !caps.mkdir && !caps.delete && !caps.rename,
        "7z is read-only"
    );

    let err = sevenz.watch(&vp("/")).expect_err("watch must refuse");
    assert!(
        matches!(err, VfsError::Unsupported { op: "watch" }),
        "expected Unsupported(watch), got {err:?}"
    );
}

#[test]
fn write_into_sevenz_is_unsupported() {
    let (_parent, sevenz, _readme) = open_sevenz_on_fake();
    let err = sevenz
        .write(&vp("/docs/new.txt"), WriteOptions::default())
        .expect_err("write must refuse");
    assert!(
        matches!(err, VfsError::Unsupported { op: "write" }),
        "expected Unsupported(write), got {err:?}"
    );
}

#[test]
fn mutations_into_sevenz_are_unsupported() {
    let (_parent, sevenz, _readme) = open_sevenz_on_fake();

    let err = sevenz.mkdir(&vp("/docs/extra")).expect_err("mkdir");
    assert!(
        matches!(err, VfsError::Unsupported { op: "mkdir" }),
        "{err:?}"
    );

    let err = sevenz
        .delete(&vp("/docs/readme.txt"), DeleteMode::Single)
        .expect_err("delete");
    assert!(
        matches!(err, VfsError::Unsupported { op: "delete" }),
        "{err:?}"
    );

    let err = sevenz
        .rename(
            &vp("/docs/readme.txt"),
            &vp("/docs/renamed.txt"),
            RenameOptions::default(),
        )
        .expect_err("rename");
    assert!(
        matches!(err, VfsError::Unsupported { op: "rename" }),
        "{err:?}"
    );
}

#[test]
fn metadata_listing_and_reads_distinguish_roots_directories_files_and_missing_paths() {
    let (_parent, sevenz, readme) = open_sevenz_on_fake();
    assert_eq!(sevenz.archive_path(), &vp("/data/bundle.7z"));

    let root = sevenz.metadata(&vp("/")).expect("root metadata");
    assert_eq!(root.file_type, FileType::Dir);
    let docs = sevenz.metadata(&vp("/docs")).expect("directory metadata");
    assert_eq!(docs.file_type, FileType::Dir);
    let hidden = sevenz
        .metadata(&vp("/.hidden"))
        .expect("hidden directory metadata");
    assert_eq!(hidden.file_type, FileType::Dir);
    assert!(hidden.is_hidden);
    assert!(matches!(
        sevenz.metadata(&vp("/missing")),
        Err(VfsError::NotFound { .. })
    ));

    assert!(matches!(
        sevenz.read(&vp("/")),
        Err(VfsError::IsADirectory { .. })
    ));
    assert!(matches!(
        sevenz.read(&vp("/docs")),
        Err(VfsError::IsADirectory { .. })
    ));
    assert!(matches!(
        sevenz.read(&vp("/missing")),
        Err(VfsError::NotFound { .. })
    ));
    assert_eq!(read_all(&sevenz, &vp("/docs/readme.txt")), readme);

    assert!(matches!(
        sevenz.list(&vp("/docs/readme.txt"), ListOptions::default()),
        Err(VfsError::NotADirectory { .. })
    ));
    assert!(matches!(
        sevenz.list(&vp("/missing"), ListOptions::default()),
        Err(VfsError::NotFound { .. })
    ));
}

const ENCRYPTED_MEMBERS: &[u8] = include_bytes!("fixtures/7z-encrypted-members.7z");
const ENCRYPTED_HEADERS: &[u8] = include_bytes!("fixtures/7z-encrypted-headers.7z");
const MIXED: &[u8] = include_bytes!("fixtures/7z-mixed.7z");
const FIXTURE_PASSWORD: &str = "quickthorn-fixtur\u{e9}";
const WRONG_PASSWORD: &str = "wrong-7z-fixture";
const FIRST_MEMBER: &[u8] = b"Quickthorn 7z reference member.\n";
const SECOND_MEMBER: &[u8] = b"Second file in the solid block.\n";

struct PasswordSource {
    password: std::sync::Mutex<Option<&'static str>>,
    lookups: std::sync::Mutex<Vec<ArchiveKey>>,
    rejections: std::sync::Mutex<Vec<ArchiveKey>>,
}

impl ArchivePasswordSource for PasswordSource {
    fn password_for(&self, key: &ArchiveKey) -> Option<ArchivePassword> {
        self.lookups.lock().unwrap().push(key.clone());
        self.password
            .lock()
            .unwrap()
            .map(|password| ArchivePassword::new(password.to_owned()))
    }

    fn rejected(&self, key: &ArchiveKey) {
        self.rejections.lock().unwrap().push(key.clone());
        *self.password.lock().unwrap() = None;
    }
}

fn mount_fixture(fixture: &[u8]) -> (MountedProvider, Arc<PasswordSource>, ArchiveKey) {
    let relative = vp("/sample.7z");
    let mount = vp("/data/sample.7z");
    let parent = Arc::new(
        FakeVfs::builder()
            .file_with_content("/sample.7z", fixture.to_vec())
            .build(),
    );
    let meta = parent.metadata(&relative).unwrap();
    let key = ArchiveKey {
        path: mount.clone(),
        size: meta.size,
        mtime: meta.mtime,
    };
    let passwords = Arc::new(PasswordSource {
        password: Default::default(),
        lookups: Default::default(),
        rejections: Default::default(),
    });
    let kind = sniff_archive(parent.as_ref(), &relative).unwrap();
    let archive = open_archive_provider_with_password_source(
        parent,
        relative,
        kind,
        mount.clone(),
        passwords.clone(),
    )
    .unwrap();
    let provider = MountedProvider::new(MountTable::new());
    provider.mount(mount, archive);
    (provider, passwords, key)
}

fn required(key: &ArchiveKey, scope: ArchivePasswordScope) -> VfsError {
    VfsError::ArchivePasswordRequired {
        archive: key.path.clone(),
        scope,
        method: ArchiveEncryptionMethod::SevenZAes,
    }
}

fn assert_rejected(err: VfsError, key: &ArchiveKey, source: &PasswordSource) {
    assert!(!format!("{err} {err:?}").contains(WRONG_PASSWORD));
    assert_eq!(
        err,
        VfsError::ArchivePasswordRejected {
            archive: key.path.clone(),
            method: ArchiveEncryptionMethod::SevenZAes,
        }
    );
    assert_eq!(
        source.rejections.lock().unwrap().as_slice(),
        std::slice::from_ref(key)
    );
}

#[test]
fn encrypted_sevenz_members_keep_headers_readable_without_a_password() {
    let (mounted, source, key) = mount_fixture(ENCRYPTED_MEMBERS);
    let member = vp("/data/sample.7z/b-secret.txt");
    assert_eq!(
        list_names(&mounted, &key.path),
        ["a-secret.txt", "b-secret.txt"],
    );
    assert_eq!(
        mounted.metadata(&member).unwrap().size,
        SECOND_MEMBER.len() as u64
    );
    assert!(source.lookups.lock().unwrap().is_empty());
    assert_eq!(
        mounted.read(&member).expect_err("password needed"),
        required(&key, ArchivePasswordScope::Members),
    );

    *source.password.lock().unwrap() = Some(WRONG_PASSWORD);
    assert_rejected(
        mounted.read(&member).expect_err("unverified bytes"),
        &key,
        &source,
    );
    assert_eq!(
        mounted
            .read(&member)
            .expect_err("rejected password removed"),
        required(&key, ArchivePasswordScope::Members),
    );

    *source.password.lock().unwrap() = Some(FIXTURE_PASSWORD);
    assert_eq!(read_all(&mounted, &member), SECOND_MEMBER);
    assert_eq!(*source.lookups.lock().unwrap(), vec![key; 4]);
}

#[test]
fn encrypted_sevenz_headers_need_a_password_before_listing() {
    let (mounted, source, key) = mount_fixture(ENCRYPTED_HEADERS);
    let list_error = || match mounted.list(&key.path, ListOptions::default()) {
        Err(err) => err,
        Ok(_) => panic!("encrypted names must stay hidden"),
    };
    let member = vp("/data/sample.7z/a-secret.txt");
    assert_eq!(list_error(), required(&key, ArchivePasswordScope::Headers));
    assert_eq!(
        mounted
            .read(&member)
            .expect_err("headers must unlock first"),
        required(&key, ArchivePasswordScope::Headers),
    );
    *source.password.lock().unwrap() = Some(WRONG_PASSWORD);
    assert_rejected(list_error(), &key, &source);
    assert_eq!(list_error(), required(&key, ArchivePasswordScope::Headers));

    *source.password.lock().unwrap() = Some(FIXTURE_PASSWORD);
    assert_eq!(
        list_names(&mounted, &key.path),
        ["a-secret.txt", "b-secret.txt"],
    );
    assert_eq!(read_all(&mounted, &member), FIRST_MEMBER);
    assert_eq!(*source.lookups.lock().unwrap(), vec![key; 6]);
}

#[test]
fn mixed_sevenz_only_requires_a_password_for_the_encrypted_block() {
    let (mounted, source, key) = mount_fixture(MIXED);
    assert_eq!(
        list_names(&mounted, &key.path),
        ["a-secret.txt", "plain.txt"]
    );
    let plain = vp("/data/sample.7z/plain.txt");
    assert_eq!(read_all(&mounted, &plain), b"Unencrypted member.\n");
    assert!(source.lookups.lock().unwrap().is_empty());

    let secret = vp("/data/sample.7z/a-secret.txt");
    assert_eq!(
        mounted.read(&secret).expect_err("password needed"),
        required(&key, ArchivePasswordScope::Members),
    );
    *source.password.lock().unwrap() = Some(FIXTURE_PASSWORD);
    assert_eq!(read_all(&mounted, &secret), FIRST_MEMBER);
}

#[test]
fn unsupported_sevenz_cipher_does_not_prompt_for_a_password() {
    let fixture = change_aes_descriptor(ENCRYPTED_MEMBERS, |coder| coder[3] = 0xff);
    let (mounted, source, key) = mount_fixture(&fixture);
    assert_eq!(
        list_names(&mounted, &key.path),
        ["a-secret.txt", "b-secret.txt"]
    );
    assert!(matches!(
        mounted.read(&vp("/data/sample.7z/a-secret.txt")),
        Err(VfsError::ArchiveEncryptionUnsupported { .. })
    ));
    assert!(source.lookups.lock().unwrap().is_empty());

    let fixture = change_aes_descriptor(ENCRYPTED_HEADERS, |coder| coder[3] = 0xff);
    let (mounted, source, key) = mount_fixture(&fixture);
    assert!(matches!(
        mounted.list(&key.path, ListOptions::default()),
        Err(VfsError::ArchiveEncryptionUnsupported { .. })
    ));
    assert!(source.lookups.lock().unwrap().is_empty());
}

#[test]
fn unsupported_sevenz_aes_work_factor_is_refused_before_password_lookup() {
    // The codec panics in direct-key mode, whose low six property bits are all set.
    let change = |coder: &mut [u8]| coder[5] |= 0x3f;
    let fixture = change_aes_descriptor(ENCRYPTED_HEADERS, change);
    let (mounted, source, key) = mount_fixture(&fixture);
    assert!(matches!(
        mounted.list(&key.path, ListOptions::default()),
        Err(VfsError::ArchiveEncryptionUnsupported { .. })
    ));
    assert!(source.lookups.lock().unwrap().is_empty());

    let fixture = change_aes_descriptor(ENCRYPTED_MEMBERS, change);
    let (mounted, source, _) = mount_fixture(&fixture);
    assert!(matches!(
        mounted.read(&vp("/data/sample.7z/a-secret.txt")),
        Err(VfsError::ArchiveEncryptionUnsupported { .. })
    ));
    assert!(source.lookups.lock().unwrap().is_empty());
}

fn change_aes_descriptor(bytes: &[u8], change: impl FnOnce(&mut [u8])) -> Vec<u8> {
    let mut fixture = bytes.to_vec();
    let next_header = 32 + u64::from_le_bytes(fixture[12..20].try_into().unwrap()) as usize;
    let method = fixture[next_header..]
        .windows(4)
        .position(|id| id == [0x06, 0xf1, 0x07, 0x01])
        .unwrap()
        + next_header;
    change(&mut fixture[method..]);
    refresh_sevenz_header_crc(&mut fixture, next_header);
    fixture
}

fn refresh_sevenz_header_crc(bytes: &mut [u8], start: usize) {
    let next_crc = crc32(&bytes[start..]).to_le_bytes();
    bytes[28..32].copy_from_slice(&next_crc);
    let start_crc = crc32(&bytes[12..32]).to_le_bytes();
    bytes[8..12].copy_from_slice(&start_crc);
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let polynomial = if crc & 1 == 1 { 0xedb8_8320 } else { 0 };
            crc = (crc >> 1) ^ polynomial;
        }
    }
    !crc
}
