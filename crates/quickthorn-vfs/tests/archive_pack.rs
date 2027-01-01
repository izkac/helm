//! Public pack-and-publish behavior across every writable archive format.

#![allow(clippy::expect_used)]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use quickthorn_vfs::{
    member_names_for_sources, pack_and_publish, pack_and_publish_with_options, pack_kind_from_name,
    sniff_archive, ArchiveKey, ArchiveKind, ArchivePassword, ArchivePasswordScope,
    ArchivePasswordSource, Capabilities, ListOptions, LocalProvider, PackEncryption, PackInput,
    PackOptions, ReadHandle, Result as VfsResult, SevenZArchiveProvider, TarArchiveProvider, VPath,
    VfsError, VfsProvider, WriteHandle, WriteOptions, WriteSink, ZipArchiveProvider,
};

#[derive(Clone, Copy)]
enum PublishFault {
    Write,
    Finish,
}

struct FaultingPublishProvider {
    local: LocalProvider,
    fault: PublishFault,
}

impl VfsProvider for FaultingPublishProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            read: true,
            write: true,
            ..Capabilities::default()
        }
    }

    fn read(&self, path: &VPath) -> VfsResult<ReadHandle> {
        self.local.read(path)
    }

    fn write(&self, _path: &VPath, _opts: WriteOptions) -> VfsResult<WriteHandle> {
        Ok(WriteHandle::new(Box::new(FaultingSink {
            fault: self.fault,
        })))
    }
}

struct FaultingSink {
    fault: PublishFault,
}

impl WriteSink for FaultingSink {
    fn write_chunk(&mut self, buf: &[u8]) -> VfsResult<usize> {
        match self.fault {
            PublishFault::Write => Err(VfsError::Io {
                message: "injected archive publish write failure".to_owned(),
            }),
            PublishFault::Finish => Ok(buf.len()),
        }
    }

    fn finish(&mut self) -> VfsResult<()> {
        match self.fault {
            PublishFault::Write => Ok(()),
            PublishFault::Finish => Err(VfsError::Io {
                message: "injected archive publish finish failure".to_owned(),
            }),
        }
    }

    fn abandon(&mut self) {}
}

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid path")
}

fn read_all(provider: &dyn VfsProvider, path: &VPath) -> Vec<u8> {
    let mut handle = provider.read(path).expect("open read");
    let mut bytes = Vec::new();
    let mut buffer = [0; 64];
    loop {
        let count = handle.read(&mut buffer).expect("read");
        if count == 0 {
            return bytes;
        }
        bytes.extend_from_slice(&buffer[..count]);
    }
}

const TAR_FORMATS: [(&str, ArchiveKind); 9] = [
    ("out.tar", ArchiveKind::Tar),
    ("out.tar.gz", ArchiveKind::TarGz),
    ("out.tgz", ArchiveKind::TarGz),
    ("out.tar.xz", ArchiveKind::TarXz),
    ("out.txz", ArchiveKind::TarXz),
    ("out.tar.zst", ArchiveKind::TarZstd),
    ("out.tzst", ArchiveKind::TarZstd),
    ("out.tar.bz2", ArchiveKind::TarBzip2),
    ("out.tbz2", ArchiveKind::TarBzip2),
];

#[test]
fn supported_formats_round_trip_nested_members_and_report_progress() {
    let dir = tempfile::tempdir().expect("tempdir");
    let a_bytes = b"alpha";
    let b_bytes = b"bravo!";
    std::fs::create_dir(dir.path().join("nested")).expect("source directory");
    std::fs::write(dir.path().join("nested/a.txt"), a_bytes).expect("source a");
    std::fs::write(dir.path().join("b.txt"), b_bytes).expect("source b");
    let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
    let a = vp("/nested/a.txt");
    let b = vp("/b.txt");
    let inputs = [
        PackInput {
            member_name: "nested/a.txt",
            source: &a,
        },
        PackInput {
            member_name: "b.txt",
            source: &b,
        },
    ];

    for (name, kind) in TAR_FORMATS.into_iter().chain([
        ("out.zip", ArchiveKind::Zip),
        ("out.7z", ArchiveKind::SevenZ),
    ]) {
        let progress = Mutex::new(Vec::new());
        let destination = vp(&format!("/{name}"));
        let total = pack_and_publish(
            provider.as_ref(),
            &inputs,
            &destination,
            kind,
            &|| false,
            Some(&|bytes| progress.lock().expect("progress lock").push(bytes)),
            WriteOptions::default(),
        )
        .expect("pack");
        let expected_total = (a_bytes.len() + b_bytes.len()) as u64;
        assert_eq!(total, expected_total);
        assert_eq!(pack_kind_from_name(name), Some(kind));
        assert_eq!(
            *progress.lock().expect("progress lock"),
            vec![a_bytes.len() as u64, expected_total]
        );

        let parent = Arc::clone(&provider) as Arc<dyn VfsProvider + Send + Sync>;
        let archive = mount_packed_archive(kind, parent, destination);
        let root: Vec<_> = archive
            .list(&vp("/"), ListOptions::default())
            .expect("list root")
            .map(|entry| entry.expect("entry").name.display())
            .collect();
        assert_eq!(root, vec!["b.txt", "nested"]);
        assert_eq!(read_all(archive.as_ref(), &vp("/nested/a.txt")), a_bytes);
        assert_eq!(read_all(archive.as_ref(), &vp("/b.txt")), b_bytes);
    }
}

fn mount_packed_archive(
    kind: ArchiveKind,
    parent: Arc<dyn VfsProvider + Send + Sync>,
    destination: VPath,
) -> Box<dyn VfsProvider> {
    match kind {
        ArchiveKind::Zip => Box::new(ZipArchiveProvider::new(parent, destination)),
        ArchiveKind::Tar
        | ArchiveKind::TarGz
        | ArchiveKind::TarXz
        | ArchiveKind::TarZstd
        | ArchiveKind::TarBzip2 => Box::new(TarArchiveProvider::new(parent, destination, kind)),
        ArchiveKind::SevenZ => Box::new(SevenZArchiveProvider::new(parent, destination)),
        _ => unreachable!("supported matrix"),
    }
}

#[test]
fn invalid_inputs_and_unsupported_formats_fail_before_publish() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("a.txt"), b"alpha").expect("source");
    let provider = LocalProvider::new(dir.path().to_path_buf());
    let source = vp("/a.txt");
    let destination = vp("/out.zip");

    assert!(matches!(
        pack_and_publish(
            &provider,
            &[],
            &destination,
            ArchiveKind::Zip,
            &|| false,
            None,
            WriteOptions::default(),
        ),
        Err(VfsError::InvalidInput { .. })
    ));

    let unnamed = [PackInput {
        member_name: "",
        source: &source,
    }];
    assert!(matches!(
        pack_and_publish(
            &provider,
            &unnamed,
            &destination,
            ArchiveKind::Zip,
            &|| false,
            None,
            WriteOptions::default(),
        ),
        Err(VfsError::InvalidInput { .. })
    ));

    let input = [PackInput {
        member_name: "a.txt",
        source: &source,
    }];
    assert!(matches!(
        pack_and_publish(
            &provider,
            &input,
            &destination,
            ArchiveKind::Rar,
            &|| false,
            None,
            WriteOptions::default(),
        ),
        Err(VfsError::InvalidInput { .. })
    ));
    assert!(!dir.path().join("out.zip").exists());
}

#[test]
fn zip_preserves_order_headers_and_bytes_with_mixed_parallel_members() {
    use std::io::Read;
    use zip::CompressionMethod::{Deflated, Stored};

    let dir = tempfile::tempdir().expect("tempdir");
    let provider = LocalProvider::new(dir.path().to_path_buf());
    let files = [
        ("folder/text.txt", b"sample line\n".repeat(8192), Deflated),
        ("photo.JPG", vec![3; 4096], Stored),
        ("empty", vec![], Stored),
        ("zeros", vec![0; 2 * 1024 * 1024], Stored),
    ];
    let paths: Vec<_> = files
        .iter()
        .enumerate()
        .map(|(i, (_, bytes, _))| {
            std::fs::write(dir.path().join(i.to_string()), bytes).expect("source");
            vp(&format!("/{i}"))
        })
        .collect();
    let inputs: Vec<_> = files
        .iter()
        .zip(&paths)
        .map(|((name, _, _), source)| PackInput {
            member_name: name,
            source,
        })
        .collect();
    let seen = AtomicU64::new(0);
    let total = pack_and_publish(
        &provider,
        &inputs,
        &vp("/out.zip"),
        ArchiveKind::Zip,
        &|| false,
        Some(&|n| assert!(seen.swap(n, Ordering::Relaxed) <= n)),
        WriteOptions::default(),
    )
    .expect("pack");
    assert_eq!(
        total,
        files.iter().map(|(_, b, _)| b.len() as u64).sum::<u64>()
    );
    assert_eq!(seen.load(Ordering::Relaxed), total);
    let data = std::fs::read(dir.path().join("out.zip")).expect("read zip");
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(&data)).expect("zip");
    assert_eq!(archive.len(), files.len());
    for (index, (name, bytes, method)) in files.iter().enumerate() {
        let mut file = archive.by_index(index).expect("member");
        assert_eq!(file.name(), *name);
        assert_eq!(file.compression(), *method);
        assert_eq!(data[file.header_start() as usize + 6] & 8, 0);
        let mut decoded = Vec::new();
        file.read_to_end(&mut decoded)
            .expect("decode and check CRC");
        assert_eq!(&decoded, bytes);
    }
}

#[test]
fn parallel_zip_drains_multiple_windows_in_input_order() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = LocalProvider::new(dir.path().to_path_buf());
    std::fs::write(dir.path().join("input"), vec![1; 1024]).expect("source");
    let source = vp("/input");
    let names: Vec<_> = (0..256).map(|i| format!("item-{i}.jpg")).collect();
    let inputs: Vec<_> = names
        .iter()
        .map(|name| PackInput {
            member_name: name,
            source: &source,
        })
        .collect();
    let total = pack_and_publish(
        &provider,
        &inputs,
        &vp("/out.zip"),
        ArchiveKind::Zip,
        &|| false,
        None,
        WriteOptions::default(),
    )
    .expect("pack");
    assert_eq!(total, 256 * 1024);
    let output = std::fs::File::open(dir.path().join("out.zip")).expect("file");
    let archive = zip::ZipArchive::new(output).expect("zip");
    assert!(archive.file_names().eq(names.iter().map(String::as_str)));
}

#[test]
fn parallel_zip_rejects_duplicate_names_and_never_publishes_partial_work() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("src"), vec![1; 8192]).expect("source");
    let path = dir.path().join("out.zip");
    std::fs::write(&path, b"old").expect("old");
    let provider = LocalProvider::new(dir.path().to_path_buf());
    let src = vp("/src");
    let missing = vp("/missing");
    for (name, source, cancel) in [
        ("a", &src, false),
        ("b", &missing, false),
        ("b", &src, true),
    ] {
        let seen = AtomicU64::new(0);
        let result = pack_and_publish(
            &provider,
            &[
                PackInput {
                    member_name: "a",
                    source: &src,
                },
                PackInput {
                    member_name: name,
                    source,
                },
                PackInput {
                    member_name: "c",
                    source: &src,
                },
            ],
            &vp("/out.zip"),
            ArchiveKind::Zip,
            &|| cancel && seen.load(Ordering::Relaxed) > 0,
            Some(&|n| seen.store(n, Ordering::Relaxed)),
            WriteOptions::default(),
        );
        let error = result.expect_err("the invalid selection must fail");
        if name == "a" {
            assert!(
                matches!(&error, VfsError::Io { message } if message.contains("duplicate member a")),
                "{error:?}"
            );
        } else if cancel {
            assert!(
                matches!(&error, VfsError::Other { message } if message.is_empty()),
                "{error:?}"
            );
        } else {
            assert!(matches!(error, VfsError::NotFound { .. }), "{error:?}");
        }
        assert_eq!(std::fs::read(&path).expect("existing archive"), b"old");
        assert_eq!(std::fs::read_dir(dir.path()).expect("tempdir").count(), 2);
    }
}

#[test]
fn a_failed_source_never_opens_the_destination_on_drop() {
    // Every call to write fails with a distinct error. A late flush would
    // replace the missing-source error with the injected write failure.
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("src"), b"small").expect("source");
    let provider = FaultingPublishProvider {
        local: LocalProvider::new(dir.path().to_path_buf()),
        fault: PublishFault::Write,
    };
    let result = pack_and_publish(
        &provider,
        &[
            PackInput {
                member_name: "first",
                source: &vp("/src"),
            },
            PackInput {
                member_name: "missing",
                source: &vp("/missing"),
            },
        ],
        &vp("/out.zip"),
        ArchiveKind::Zip,
        &|| false,
        None,
        WriteOptions::default(),
    );
    assert!(
        matches!(result, Err(VfsError::NotFound { .. })),
        "{result:?}"
    );
}

#[test]
fn interruption_never_replaces_the_destination() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("a.txt"), b"alpha").expect("source");
    std::fs::write(dir.path().join("out.zip"), b"original").expect("destination");
    let provider = LocalProvider::new(dir.path().to_path_buf());
    let source = vp("/a.txt");
    let input = [PackInput {
        member_name: "a.txt",
        source: &source,
    }];

    for stop_at_poll in 1..=3 {
        let polls = std::cell::Cell::new(0);
        let result = pack_and_publish(
            &provider,
            &input,
            &vp("/out.zip"),
            ArchiveKind::Zip,
            &|| {
                polls.set(polls.get() + 1);
                polls.get() == stop_at_poll
            },
            None,
            WriteOptions::default(),
        );
        assert!(matches!(result, Err(VfsError::Other { message }) if message.is_empty()));
        assert_eq!(
            std::fs::read(dir.path().join("out.zip")).expect("destination"),
            b"original"
        );
    }
}

#[test]
fn source_and_publish_failures_are_typed_and_preserve_existing_data() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("a.txt"), b"alpha").expect("source");
    std::fs::write(dir.path().join("out.zip"), b"original").expect("destination");
    let provider = LocalProvider::new(dir.path().to_path_buf());
    let missing = vp("/missing.txt");
    let missing_input = [PackInput {
        member_name: "missing.txt",
        source: &missing,
    }];
    assert!(matches!(
        pack_and_publish(
            &provider,
            &missing_input,
            &vp("/out.zip"),
            ArchiveKind::Zip,
            &|| false,
            None,
            WriteOptions::default(),
        ),
        Err(VfsError::NotFound { .. })
    ));

    let source = vp("/a.txt");
    let input = [PackInput {
        member_name: "a.txt",
        source: &source,
    }];
    assert!(matches!(
        pack_and_publish(
            &provider,
            &input,
            &vp("/missing/out.zip"),
            ArchiveKind::Zip,
            &|| false,
            None,
            WriteOptions::default(),
        ),
        Err(VfsError::NotFound { .. })
    ));
    assert_eq!(
        std::fs::read(dir.path().join("out.zip")).expect("destination"),
        b"original"
    );
}

#[test]
fn sevenz_cancel_during_one_member_stops_before_full_progress() {
    let dir = tempfile::tempdir().expect("tempdir");
    let data = vec![42; 256 * 1024];
    std::fs::write(dir.path().join("source"), &data).expect("source");
    let dest = dir.path().join("out.7z");
    std::fs::write(&dest, b"original").expect("existing archive");
    let seen = AtomicU64::new(0);
    let result = pack_and_publish(
        &LocalProvider::new(dir.path().to_path_buf()),
        &[PackInput {
            member_name: "source",
            source: &vp("/source"),
        }],
        &vp("/out.7z"),
        ArchiveKind::SevenZ,
        &|| seen.load(Ordering::Relaxed) > 0,
        Some(&|n| seen.store(n, Ordering::Relaxed)),
        WriteOptions::default(),
    );
    assert!(matches!(result, Err(VfsError::Other { message }) if message.is_empty()));
    assert!((1..data.len() as u64).contains(&seen.load(Ordering::Relaxed)));
    assert_eq!(std::fs::read(dest).expect("original archive"), b"original");
}

#[test]
fn sevenz_small_members_share_a_compression_block() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("source"), b"small file").expect("source");
    let source = vp("/source");
    let names: Vec<_> = (0..8).map(|i| format!("file-{i}")).collect();
    let inputs: Vec<_> = names
        .iter()
        .map(|name| PackInput {
            member_name: name,
            source: &source,
        })
        .collect();
    pack_and_publish(
        &LocalProvider::new(dir.path().to_path_buf()),
        &inputs,
        &vp("/out.7z"),
        ArchiveKind::SevenZ,
        &|| false,
        None,
        WriteOptions::default(),
    )
    .expect("pack");
    let archive = sevenz_rust::Archive::open(dir.path().join("out.7z")).expect("read archive");
    assert_eq!(archive.files.len(), inputs.len());
    assert_eq!(archive.folders.len(), 1);
}

#[test]
fn sevenz_round_trips_block_boundaries_empty_files_and_streamed_tails() {
    let dir = tempfile::tempdir().expect("tempdir");
    let large = vec![37; 128 * 1024 + 17];
    std::fs::write(dir.path().join("small"), b"small").expect("small source");
    std::fs::write(dir.path().join("empty"), b"").expect("empty source");
    std::fs::write(dir.path().join("large"), &large).expect("large source");
    let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
    let small = vp("/small");
    let empty = vp("/empty");
    let big = vp("/large");
    let names: Vec<_> = (0..513).map(|i| format!("small-{i}")).collect();
    let mut inputs: Vec<_> = names
        .iter()
        .map(|name| PackInput {
            member_name: name,
            source: &small,
        })
        .collect();
    inputs.extend([
        PackInput {
            member_name: "empty",
            source: &empty,
        },
        PackInput {
            member_name: "large",
            source: &big,
        },
        PackInput {
            member_name: "last",
            source: &small,
        },
    ]);
    let dest = vp("/out.7z");
    let total = pack_and_publish(
        provider.as_ref(),
        &inputs,
        &dest,
        ArchiveKind::SevenZ,
        &|| false,
        None,
        WriteOptions::default(),
    )
    .expect("pack mixed members");
    assert_eq!(total, (514 * 5 + large.len()) as u64);
    let archive = SevenZArchiveProvider::new(provider, dest);
    for path in ["/small-511", "/small-512", "/last"] {
        assert_eq!(read_all(&archive, &vp(path)), b"small");
    }
    assert!(read_all(&archive, &vp("/empty")).is_empty());
    assert_eq!(read_all(&archive, &vp("/large")), large);
}

#[test]
fn sevenz_cancellation_at_publish_leaves_destination_untouched() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("source.txt"), b"source").expect("source");
    let provider = LocalProvider::new(dir.path().to_path_buf());
    let source = vp("/source.txt");
    let input = [PackInput {
        member_name: "source.txt",
        source: &source,
    }];
    let destination = vp("/out.7z");
    let disk_path = dir.path().join("out.7z");

    for existing in [None, Some(b"original")] {
        if let Some(bytes) = existing {
            std::fs::write(&disk_path, bytes).expect("destination");
        }
        // Wait until the local provider actually creates the staged archive.
        // The number of interruption checks during compression is variable.
        let file_count = || std::fs::read_dir(dir.path()).expect("read tempdir").count();
        let before = file_count();
        let result = pack_and_publish(
            &provider,
            &input,
            &destination,
            ArchiveKind::SevenZ,
            &|| file_count() > before,
            None,
            WriteOptions::default(),
        );
        assert!(matches!(result, Err(VfsError::Other { message }) if message.is_empty()));
        assert_eq!(file_count(), before, "staged archive should be discarded");
        assert_eq!(
            std::fs::read(&disk_path).ok().as_deref(),
            existing.map(|b| b.as_slice())
        );
    }
}

#[test]
fn empty_selection_and_truncated_magic_are_rejected_without_guessing() {
    assert!(member_names_for_sources(&[]).is_empty());

    let dir = tempfile::tempdir().expect("tempdir");
    let provider = LocalProvider::new(dir.path().to_path_buf());
    for (name, bytes) in [
        ("tiny.zip", vec![b'P', b'K']),
        ("tiny.7z", vec![b'7', b'z', 0xBC, 0xAF, 0x27]),
        ("tiny.tar", vec![0; 261]),
        ("tiny.tar.gz", vec![0x1f]),
    ] {
        std::fs::write(dir.path().join(name), bytes).expect("truncated archive");
        assert!(matches!(
            sniff_archive(&provider, &vp(&format!("/{name}"))),
            Err(VfsError::InvalidInput { .. })
        ));
    }
}

#[test]
fn destination_write_and_finish_failures_propagate_without_success() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("source.txt"), b"source").expect("source");
    let source = vp("/source.txt");
    let input = [PackInput {
        member_name: "source.txt",
        source: &source,
    }];

    for (name, kind) in TAR_FORMATS
        .into_iter()
        .chain([("out.zip", ArchiveKind::Zip)])
    {
        for fault in [PublishFault::Write, PublishFault::Finish] {
            let provider = FaultingPublishProvider {
                local: LocalProvider::new(dir.path().to_path_buf()),
                fault,
            };
            let result = pack_and_publish(
                &provider,
                &input,
                &vp(&format!("/{name}")),
                kind,
                &|| false,
                None,
                WriteOptions::default(),
            );
            let expected = match fault {
                PublishFault::Write => "injected archive publish write failure",
                PublishFault::Finish => "injected archive publish finish failure",
            };
            assert!(matches!(result, Err(VfsError::Io { message }) if message == expected));
        }
        assert!(!dir.path().join(name).exists());
    }
}

#[test]
fn tar_streams_progress_and_abandons_the_staged_file_on_cancel() {
    let dir = tempfile::tempdir().expect("tempdir");
    let source_bytes = 256 * 1024;
    std::fs::write(dir.path().join("a.txt"), vec![b'a'; source_bytes]).expect("source");
    let provider = LocalProvider::new(dir.path().to_path_buf());
    let source = vp("/a.txt");
    let input = [PackInput {
        member_name: "a.txt",
        source: &source,
    }];

    for (name, kind) in TAR_FORMATS {
        let path = dir.path().join(name);
        std::fs::write(&path, b"original").expect("destination");
        let consumed = AtomicU64::new(0);
        let result = pack_and_publish(
            &provider,
            &input,
            &vp(&format!("/{name}")),
            kind,
            &|| consumed.load(Ordering::Relaxed) != 0,
            Some(&|bytes| consumed.store(bytes, Ordering::Relaxed)),
            WriteOptions::default(),
        );
        assert!(matches!(result, Err(VfsError::Other { message }) if message.is_empty()));
        assert!((1..=64 * 1024).contains(&consumed.load(Ordering::Relaxed)));
        assert_eq!(std::fs::read(path).expect("destination"), b"original");
    }
    assert_eq!(
        std::fs::read_dir(dir.path()).expect("entries").count(),
        TAR_FORMATS.len() + 1
    );
}

const FIXTURE_PASSWORD: &str = "helm-fixture";

struct FixturePasswordSource;

impl ArchivePasswordSource for FixturePasswordSource {
    fn password_for(&self, _: &ArchiveKey) -> Option<ArchivePassword> {
        Some(ArchivePassword::new(FIXTURE_PASSWORD.to_owned()))
    }

    fn rejected(&self, _: &ArchiveKey) {}
}

#[test]
fn aes_zip_encrypts_every_file_including_empty_members() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("a.txt"), b"alpha").expect("source");
    std::fs::write(dir.path().join("empty.txt"), b"").expect("empty source");
    let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
    let source = vp("/a.txt");
    let empty = vp("/empty.txt");
    let inputs = [
        PackInput {
            member_name: "docs/a.txt",
            source: &source,
        },
        PackInput {
            member_name: "empty.txt",
            source: &empty,
        },
    ];
    let password = ArchivePassword::new(FIXTURE_PASSWORD.to_owned());
    let destination = vp("/out.zip");
    let publication = pack_and_publish_with_options(
        provider.as_ref(),
        &inputs,
        &destination,
        ArchiveKind::Zip,
        &|| false,
        None,
        PackOptions {
            encryption: Some(PackEncryption {
                password: &password,
                encrypt_names: false,
            }),
            ..PackOptions::default()
        },
    )
    .expect("AES ZIP");
    assert_eq!(publication.source_bytes, 5);
    let archive = ZipArchiveProvider::new(provider, destination.clone());
    assert_eq!(
        archive
            .list(&vp("/"), ListOptions::default())
            .expect("password-free list")
            .count(),
        2
    );
    for member in ["/docs/a.txt", "/empty.txt"] {
        assert!(matches!(
            archive.read(&vp(member)),
            Err(VfsError::ArchivePasswordRequired {
                scope: ArchivePasswordScope::Members,
                ..
            })
        ));
    }
    let archive = archive.with_password_source(destination, Arc::new(FixturePasswordSource));
    assert_eq!(read_all(&archive, &vp("/docs/a.txt")), b"alpha");
    assert_eq!(read_all(&archive, &vp("/empty.txt")), b"");
}

struct NoPackIo(AtomicU64);

impl VfsProvider for NoPackIo {
    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }

    fn read(&self, _: &VPath) -> VfsResult<ReadHandle> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Err(VfsError::Unsupported { op: "read" })
    }

    fn write(&self, _: &VPath, _: WriteOptions) -> VfsResult<WriteHandle> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Err(VfsError::Unsupported { op: "write" })
    }
}

#[test]
fn invalid_encryption_and_unsupported_formats_are_refused_before_io() {
    let path = vp("/file");
    let inputs = [PackInput {
        member_name: "file",
        source: &path,
    }];
    let password = ArchivePassword::new(FIXTURE_PASSWORD.to_owned());
    let empty = ArchivePassword::new(String::new());
    let provider = NoPackIo(AtomicU64::new(0));
    let pack = |kind, password, encrypt_names| {
        pack_and_publish_with_options(
            &provider,
            &inputs,
            &path,
            kind,
            &|| false,
            None,
            PackOptions {
                encryption: Some(PackEncryption {
                    password,
                    encrypt_names,
                }),
                ..PackOptions::default()
            },
        )
    };
    for kind in [ArchiveKind::Iso, ArchiveKind::Rar] {
        assert!(matches!(
            pack(kind, &password, false),
            Err(VfsError::InvalidInput { .. })
        ));
    }
    assert_eq!(pack_kind_from_name("out.iso"), None);
    assert_eq!(pack_kind_from_name("out.rar"), None);
    assert!(matches!(
        pack(ArchiveKind::Zip, &empty, false),
        Err(VfsError::InvalidInput { .. })
    ));
    assert!(matches!(
        pack(ArchiveKind::Zip, &password, true),
        Err(VfsError::ArchiveEncryptionUnsupported { .. })
    ));
    for (_, kind) in TAR_FORMATS {
        assert!(matches!(
            pack(kind, &password, false),
            Err(VfsError::ArchiveEncryptionUnsupported { .. })
        ));
    }
    for encrypt_names in [false, true] {
        assert!(matches!(
            pack(ArchiveKind::SevenZ, &password, encrypt_names),
            Err(VfsError::ArchiveEncryptionUnsupported { .. })
        ));
    }
    assert_eq!(provider.0.load(Ordering::Relaxed), 0);
}

#[test]
fn no_compression_stores_every_member_in_parallel_and_alone() {
    use std::io::Read;

    let dir = tempfile::tempdir().expect("tempdir");
    let provider = LocalProvider::new(dir.path().to_path_buf());
    let files = [
        ("folder/text.txt", b"sample line\n".repeat(8192)),
        ("empty", vec![]),
        ("zeros", vec![0; 2 * 1024 * 1024]),
        ("short", b"x".to_vec()),
    ];
    let paths: Vec<_> = files
        .iter()
        .enumerate()
        .map(|(i, (_, bytes))| {
            std::fs::write(dir.path().join(i.to_string()), bytes).expect("source");
            vp(&format!("/{i}"))
        })
        .collect();
    let inputs: Vec<_> = files
        .iter()
        .zip(&paths)
        .map(|((name, _), source)| PackInput {
            member_name: name,
            source,
        })
        .collect();
    // One member takes the single-threaded path, all of them the parallel one.
    for count in [1, files.len()] {
        let name = format!("out-{count}.zip");
        pack_and_publish_with_options(
            &provider,
            &inputs[..count],
            &vp(&format!("/{name}")),
            ArchiveKind::Zip,
            &|| false,
            None,
            PackOptions {
                no_compression: true,
                ..PackOptions::default()
            },
        )
        .expect("pack");
        let output = std::fs::File::open(dir.path().join(name)).expect("file");
        let mut archive = zip::ZipArchive::new(output).expect("zip");
        assert_eq!(archive.len(), count);
        for (index, (name, bytes)) in files[..count].iter().enumerate() {
            let mut file = archive.by_index(index).expect("member");
            assert_eq!(file.name(), *name);
            assert_eq!(file.compression(), zip::CompressionMethod::Stored);
            let mut stored = Vec::new();
            file.read_to_end(&mut stored).expect("read and check CRC");
            assert_eq!(&stored, bytes);
        }
    }
}

#[test]
fn no_compression_is_refused_before_io_by_formats_that_always_compress() {
    let path = vp("/file");
    let inputs = [PackInput {
        member_name: "file",
        source: &path,
    }];
    for (_, kind) in TAR_FORMATS
        .into_iter()
        .filter(|(_, kind)| *kind != ArchiveKind::Tar)
        .chain([("out.7z", ArchiveKind::SevenZ)])
    {
        let provider = NoPackIo(AtomicU64::new(0));
        let error = pack_and_publish_with_options(
            &provider,
            &inputs,
            &path,
            kind,
            &|| false,
            None,
            PackOptions {
                no_compression: true,
                ..PackOptions::default()
            },
        )
        .map(|_| ())
        .expect_err("a compressing format must refuse");
        assert!(error.to_string().contains("always compresses"), "{error}");
        assert_eq!(provider.0.load(Ordering::Relaxed), 0);
    }
}
