//! Project-places task 2.2: bounded fake reads, opaque link fixtures and I/O counts.
#![allow(clippy::expect_used)]

use std::sync::mpsc;
use std::time::Duration;

use quickthorn_core::Clock;
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{FileType, ListOptions, TargetKind, VPath, VfsError, VfsName, VfsProvider};

fn path(text: &str) -> VPath {
    VPath::parse(text).expect("fixture VFS path")
}

#[test]
fn project_places_fake_bounded_read_returns_configured_bytes_and_one_size_sentinel() {
    let bytes: Vec<_> = (0..1024 * 1024).map(|index| (index % 251) as u8).collect();
    let vfs = FakeVfs::builder()
        .file_with_content("/places.toml", bytes.clone())
        .build();
    let limit = 64 * 1024;

    assert!(vfs.capabilities().read_bounded_no_follow);
    assert_eq!(
        vfs.read_bounded_no_follow(&path("/places.toml"), limit)
            .expect("bounded configuration bytes"),
        bytes[..limit + 1],
    );
    assert_eq!(vfs.call_count(OpKind::ReadBoundedNoFollow), 1);
    assert_eq!(vfs.call_count(OpKind::Read), 0);
    assert_eq!(vfs.call_count(OpKind::Metadata), 0);
    assert_eq!(vfs.call_count(OpKind::List), 0);
}

#[test]
fn project_places_fake_bounded_read_handles_empty_zero_exact_and_short_limits() {
    let bytes = b"version = 1\n".to_vec();
    let vfs = FakeVfs::builder()
        .file_with_content("/places.toml", bytes.clone())
        .file_with_content("/empty.toml", Vec::<u8>::new())
        .build();

    for limit in [0, bytes.len() - 1, bytes.len(), bytes.len() + 4] {
        let expected_length = bytes.len().min(limit + 1);
        assert_eq!(
            vfs.read_bounded_no_follow(&path("/places.toml"), limit)
                .expect("nonempty file"),
            bytes[..expected_length],
            "limit {limit}",
        );
        assert_eq!(
            vfs.read_bounded_no_follow(&path("/empty.toml"), limit)
                .expect("empty file"),
            Vec::<u8>::new(),
            "empty file with limit {limit}",
        );
    }
}

#[test]
fn project_places_fake_bounded_read_does_not_materialize_a_huge_declared_file() {
    let declared_size = u64::MAX;
    let limit = 7;
    let vfs = FakeVfs::builder().file("/huge.toml", declared_size).build();

    assert_eq!(
        vfs.read_bounded_no_follow(&path("/huge.toml"), limit)
            .expect("only the bounded zero-byte prefix is materialized"),
        vec![0; limit + 1],
    );
    assert_eq!(
        vfs.metadata(&path("/huge.toml"))
            .expect("declared metadata")
            .size,
        declared_size,
    );
}

#[test]
fn project_places_fake_bounded_read_refuses_overflow_without_following_read() {
    let vfs = FakeVfs::builder().file("/places.toml", 1).build();

    assert!(matches!(
        vfs.read_bounded_no_follow(&path("/places.toml"), usize::MAX),
        Err(VfsError::InvalidInput { .. }),
    ));
    assert_eq!(vfs.call_count(OpKind::ReadBoundedNoFollow), 1);
    assert_eq!(vfs.call_count(OpKind::Read), 0);
    assert_eq!(vfs.call_count(OpKind::Metadata), 0);
}

#[test]
fn project_places_fake_link_metadata_preserves_target_kind_without_following() {
    let cases = [
        ("/project/.quickthorn", Some(TargetKind::Dir)),
        ("/project/config-link", Some(TargetKind::File)),
        ("/project/broken", None),
    ];
    let mut builder = FakeVfs::builder().dir("/project");
    for (text, target) in cases {
        builder = builder.symlink(text, target);
    }
    let vfs = builder.build();

    for (text, target) in cases {
        let metadata = vfs
            .metadata(&path(text))
            .expect("metadata of the link itself");
        assert_eq!(metadata.file_type, FileType::Symlink { target });
        assert!(metadata.is_symlink());
        assert!(!metadata.is_dir(), "a directory target is still a link");
        assert_eq!(
            metadata.size, 0,
            "opaque link fixtures have no target bytes"
        );
        assert!(metadata.object_identity.is_some());
    }
    assert_eq!(vfs.call_count(OpKind::Metadata), cases.len() as u64);
    assert_eq!(vfs.call_count(OpKind::Read), 0);
    assert_eq!(vfs.call_count(OpKind::ReadBoundedNoFollow), 0);
}

#[test]
fn project_places_fake_strict_metadata_samples_links_without_target_hints() {
    let cases = [
        ("/project/.quickthorn", Some(TargetKind::Dir)),
        ("/project/config-link", Some(TargetKind::File)),
        ("/project/broken", None),
    ];
    let mut builder = FakeVfs::builder()
        .dir("/project")
        .file("/project/config", 7);
    for (text, target) in cases {
        builder = builder.symlink(text, target);
    }
    let vfs = builder.build();

    assert!(vfs.capabilities().metadata_no_follow);
    for (text, target) in cases {
        let ordinary = vfs.metadata(&path(text)).expect("ordinary link metadata");
        let strict = vfs
            .metadata_no_follow(&path(text))
            .expect("strict link metadata");
        assert_eq!(ordinary.file_type, FileType::Symlink { target });
        assert_eq!(strict.file_type, FileType::Symlink { target: None });
        assert_eq!(strict.object_identity, ordinary.object_identity);
        assert_eq!(strict.size, ordinary.size);
        assert_eq!(strict.mtime, ordinary.mtime);
        assert_eq!(strict.is_hidden, ordinary.is_hidden);
    }
    for text in ["/project", "/project/config"] {
        assert_eq!(
            vfs.metadata_no_follow(&path(text)),
            vfs.metadata(&path(text))
        );
    }
    assert_eq!(
        vfs.metadata_no_follow(&path("/missing")),
        Err(VfsError::NotFound {
            path: "/missing".into()
        }),
    );
    assert_eq!(vfs.call_count(OpKind::Metadata), (cases.len() + 2) as u64);
    assert_eq!(
        vfs.call_count(OpKind::MetadataNoFollow),
        (cases.len() + 3) as u64
    );
    assert_eq!(vfs.call_count(OpKind::Read), 0);
    assert_eq!(vfs.call_count(OpKind::ReadBoundedNoFollow), 0);
    assert_eq!(vfs.call_count(OpKind::List), 0);
}

#[test]
fn project_places_fake_strict_metadata_has_independent_faults_and_attempt_counts() {
    let denied = VfsError::Io {
        message: "strict metadata denied".into(),
    };
    let target = path("/places.toml");
    let vfs = FakeVfs::builder()
        .file("/places.toml", 3)
        .file("/other", 2)
        .build();
    vfs.schedule(
        FaultRule::fail(OpKind::MetadataNoFollow, denied.clone())
            .on_path(&target)
            .after_calls(1),
    );

    assert_eq!(
        vfs.metadata_no_follow(&target)
            .expect("first strict probe")
            .size,
        3
    );
    assert_eq!(vfs.metadata_no_follow(&target), Err(denied.clone()));
    assert_eq!(
        vfs.metadata_no_follow(&path("/other"))
            .expect("other path")
            .size,
        2
    );
    assert_eq!(vfs.metadata_no_follow(&target), Err(denied));
    assert_eq!(
        vfs.metadata(&target)
            .expect("ordinary metadata is independent")
            .size,
        3
    );
    assert_eq!(vfs.call_count(OpKind::MetadataNoFollow), 4);
    assert_eq!(vfs.call_count(OpKind::Metadata), 1);
    let reports = vfs.fault_reports();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].calls_seen, 3);
    assert_eq!(reports[0].fired, 2);
    assert_eq!(reports[0].bytes_seen, 0);
    assert!(vfs.unfired_faults().is_empty());
}

#[test]
fn project_places_fake_strict_metadata_never_calls_ordinary_metadata_or_read() {
    let denied = VfsError::Io {
        message: "ordinary metadata must not run".into(),
    };
    let target = path("/link");
    let vfs = FakeVfs::builder()
        .symlink("/link", Some(TargetKind::Dir))
        .build();
    for op in [OpKind::Metadata, OpKind::Read, OpKind::ReadBoundedNoFollow] {
        vfs.schedule(FaultRule::fail(op, denied.clone()).on_path(&target));
    }

    assert_eq!(
        vfs.metadata_no_follow(&target)
            .expect("strict probe")
            .file_type,
        FileType::Symlink { target: None }
    );
    assert_eq!(vfs.call_count(OpKind::MetadataNoFollow), 1);
    for op in [OpKind::Metadata, OpKind::Read, OpKind::ReadBoundedNoFollow] {
        assert_eq!(vfs.call_count(op), 0);
    }
    for report in vfs.fault_reports() {
        assert_eq!(report.calls_seen, 0);
        assert_eq!(report.fired, 0);
    }
}

#[test]
fn project_places_fake_strict_metadata_delay_charges_the_shared_clock() {
    let vfs = FakeVfs::builder().file("/places.toml", 3).build();
    let charge = Duration::from_secs(24 * 60 * 60);
    vfs.schedule(FaultRule::delay(OpKind::MetadataNoFollow, charge));
    let clock = vfs.clock();
    let before = clock.now();

    assert_eq!(
        vfs.metadata_no_follow(&path("/places.toml"))
            .expect("strict metadata")
            .size,
        3
    );
    assert_eq!(clock.now() - before, charge);
    assert_eq!(vfs.call_count(OpKind::MetadataNoFollow), 1);
    let reports = vfs.fault_reports();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].calls_seen, 1);
    assert_eq!(reports[0].fired, 1);
    assert!(vfs.unfired_faults().is_empty());
}

fn assert_held_strict_operation_leaves_other_operations_free(op: OpKind) {
    let vfs = FakeVfs::builder()
        .file_with_content("/places.toml", b"config".to_vec())
        .build();
    let target = path("/places.toml");
    let (rule, gate) = FaultRule::hang(op);
    vfs.schedule(rule.on_path(&target));

    // Scoped joins plus release before assertions ensure even a failed progress
    // observation leaves no worker held in the provider.
    std::thread::scope(|scope| {
        let held = scope.spawn(|| match op {
            OpKind::MetadataNoFollow => vfs.metadata_no_follow(&target).map(|_| ()),
            OpKind::ReadBoundedNoFollow => vfs.read_bounded_no_follow(&target, 64).map(|_| ()),
            _ => unreachable!("strict operation only"),
        });
        let entered = gate.wait_until_waiting(1, Duration::from_secs(5));
        let (tx, rx) = mpsc::channel();
        let vfs_ref = &vfs;
        let target_ref = &target;
        let progress = scope.spawn(move || {
            let attempts = vfs_ref.call_count(op);
            let metadata = vfs_ref.metadata(target_ref);
            let entries = vfs_ref
                .list(&path("/"), ListOptions::default())
                .map(|listing| listing.collect::<Vec<_>>());
            let _ = tx.send((attempts, metadata, entries));
        });
        let observation = rx.recv_timeout(Duration::from_secs(5));
        gate.release();
        let held_result = held.join();
        let progress_result = progress.join();

        assert!(
            entered,
            "the strict operation entered the existing hang gate"
        );
        assert_eq!(held_result.expect("held worker joined"), Ok(()));
        progress_result.expect("ordinary worker joined");
        let (attempts, metadata, entries) =
            observation.expect("ordinary operations progress while strict call is held");
        assert_eq!(attempts, 1, "attempt counted before the call completes");
        assert_eq!(metadata.expect("ordinary metadata").size, 6);
        let entries = entries.expect("ordinary list");
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].as_ref().expect("entry").name,
            VfsName::from("places.toml")
        );
    });
    assert_eq!(gate.waiting(), 0);
    assert_eq!(vfs.call_count(op), 1);
    assert_eq!(vfs.call_count(OpKind::Metadata), 1);
    assert_eq!(vfs.call_count(OpKind::List), 1);
    let reports = vfs.fault_reports();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].calls_seen, 1);
    assert_eq!(reports[0].fired, 1);
    assert!(vfs.unfired_faults().is_empty());
}

#[test]
fn project_places_fake_held_strict_metadata_leaves_other_operations_free() {
    assert_held_strict_operation_leaves_other_operations_free(OpKind::MetadataNoFollow);
}

#[test]
fn project_places_fake_held_bounded_read_leaves_other_operations_free() {
    assert_held_strict_operation_leaves_other_operations_free(OpKind::ReadBoundedNoFollow);
}

#[test]
fn project_places_fake_listing_exposes_the_same_link_metadata_as_lookup() {
    let vfs = FakeVfs::builder()
        .dir("/project")
        .symlink("/project/.quickthorn", Some(TargetKind::Dir))
        .symlink("/project/broken", None)
        .build();
    let entries: Vec<_> = vfs
        .list(&path("/project"), ListOptions::default())
        .expect("project listing")
        .map(|entry| entry.expect("listing entry"))
        .collect();

    assert_eq!(entries.len(), 2);
    for entry in entries {
        let mut link_path = path("/project");
        link_path.push(entry.name.clone());
        assert_eq!(
            entry.metadata,
            vfs.metadata(&link_path).expect("link lookup")
        );
        assert!(entry.metadata.is_symlink());
        assert!(!entry.metadata.is_dir());
    }
    assert_eq!(vfs.call_count(OpKind::List), 1);
    assert_eq!(vfs.call_count(OpKind::Metadata), 2);
    assert_eq!(vfs.call_count(OpKind::Read), 0);
    assert_eq!(vfs.call_count(OpKind::ReadBoundedNoFollow), 0);
}

#[test]
fn project_places_fake_bounded_read_refuses_file_directory_and_broken_links_exactly() {
    let cases = [
        ("/file-link", Some(TargetKind::File)),
        ("/dir-link", Some(TargetKind::Dir)),
        ("/broken-link", None),
    ];
    let mut builder = FakeVfs::builder();
    for (text, target) in cases {
        builder = builder.symlink(text, target);
    }
    let vfs = builder.build();

    for (text, _) in cases {
        assert_eq!(
            vfs.read_bounded_no_follow(&path(text), 64),
            Err(VfsError::LinkRefused { path: text.into() }),
        );
    }
    assert_eq!(
        vfs.call_count(OpKind::ReadBoundedNoFollow),
        cases.len() as u64
    );
    assert_eq!(vfs.call_count(OpKind::Read), 0);
    assert_eq!(vfs.call_count(OpKind::Metadata), 0);
}

#[test]
fn project_places_fake_bounded_read_counts_directory_and_missing_path_refusals() {
    let vfs = FakeVfs::builder().dir("/project").build();
    let cases = [
        (
            "/project",
            VfsError::IsADirectory {
                path: "/project".into(),
            },
        ),
        (
            "/missing",
            VfsError::NotFound {
                path: "/missing".into(),
            },
        ),
    ];

    for (text, expected) in &cases {
        assert_eq!(
            vfs.read_bounded_no_follow(&path(text), 64),
            Err(expected.clone())
        );
    }
    assert_eq!(
        vfs.call_count(OpKind::ReadBoundedNoFollow),
        cases.len() as u64
    );
    assert_eq!(vfs.call_count(OpKind::Read), 0);
    assert_eq!(vfs.call_count(OpKind::Metadata), 0);
}

#[test]
fn project_places_fake_bounded_read_uses_its_own_path_scoped_fault_schedule() {
    let bytes = b"version = 1\n".to_vec();
    let denied = VfsError::Io {
        message: "bounded configuration read denied".into(),
    };
    let vfs = FakeVfs::builder()
        .file_with_content("/places.toml", bytes.clone())
        .file_with_content("/other.toml", b"other bytes".to_vec())
        .build();
    let target = path("/places.toml");
    vfs.schedule(
        FaultRule::fail(OpKind::ReadBoundedNoFollow, denied.clone())
            .on_path(&target)
            .after_calls(1),
    );

    assert_eq!(
        vfs.read_bounded_no_follow(&target, bytes.len())
            .expect("first call"),
        bytes
    );
    assert_eq!(
        vfs.read_bounded_no_follow(&target, bytes.len()),
        Err(denied.clone())
    );
    assert_eq!(
        vfs.read_bounded_no_follow(&path("/other.toml"), 64)
            .expect("other path is unaffected"),
        b"other bytes",
    );
    assert_eq!(
        vfs.read_bounded_no_follow(&target, bytes.len()),
        Err(denied)
    );
    assert_eq!(vfs.call_count(OpKind::ReadBoundedNoFollow), 4);
    assert_eq!(vfs.call_count(OpKind::Read), 0);
    assert_eq!(vfs.call_count(OpKind::Metadata), 0);
    let reports = vfs.fault_reports();
    assert_eq!(reports.len(), 1);
    assert_eq!(
        reports[0].calls_seen, 3,
        "the other path does not spend the rule's call budget"
    );
    assert_eq!(
        reports[0].fired, 2,
        "a call fault remains active on retries"
    );
    assert_eq!(
        reports[0].bytes_seen, 0,
        "only write chunks spend byte budgets"
    );
    assert!(vfs.unfired_faults().is_empty());
}

#[test]
fn project_places_fake_bounded_read_does_not_invoke_ordinary_read_or_metadata() {
    let bytes = b"version = 1\n".to_vec();
    let denied = VfsError::Io {
        message: "ordinary operation must stay separate".into(),
    };
    let vfs = FakeVfs::builder()
        .file_with_content("/places.toml", bytes.clone())
        .build();
    let target = path("/places.toml");
    vfs.schedule(FaultRule::fail(OpKind::Read, denied.clone()).on_path(&target));
    vfs.schedule(FaultRule::fail(OpKind::Metadata, denied.clone()).on_path(&target));

    assert_eq!(
        vfs.read_bounded_no_follow(&target, bytes.len())
            .expect("independent bounded read"),
        bytes
    );
    for report in vfs.fault_reports() {
        assert_eq!(report.calls_seen, 0);
        assert_eq!(report.fired, 0);
    }
    assert_eq!(vfs.call_count(OpKind::ReadBoundedNoFollow), 1);
    assert_eq!(vfs.call_count(OpKind::Read), 0);
    assert_eq!(vfs.call_count(OpKind::Metadata), 0);

    assert_eq!(vfs.read(&target).expect_err("ordinary read fault"), denied);
    assert_eq!(vfs.metadata(&target), Err(denied));
    assert_eq!(vfs.call_count(OpKind::ReadBoundedNoFollow), 1);
    assert_eq!(vfs.call_count(OpKind::Read), 1);
    assert_eq!(vfs.call_count(OpKind::Metadata), 1);
    let reports = vfs.fault_reports();
    assert_eq!(reports.len(), 2);
    for report in reports {
        assert_eq!(report.calls_seen, 1);
        assert_eq!(report.fired, 1);
    }
    assert!(vfs.unfired_faults().is_empty());
}

#[test]
fn project_places_fake_bounded_read_delay_charges_only_the_shared_test_clock() {
    let bytes = b"version = 1\n".to_vec();
    let vfs = FakeVfs::builder()
        .file_with_content("/places.toml", bytes.clone())
        .build();
    let charge = Duration::from_secs(24 * 60 * 60);
    let clock = vfs.clock();
    vfs.schedule(FaultRule::delay(OpKind::ReadBoundedNoFollow, charge));
    let before = clock.now();

    assert_eq!(
        vfs.read_bounded_no_follow(&path("/places.toml"), bytes.len())
            .expect("delayed bounded read"),
        bytes,
    );
    assert_eq!(clock.now() - before, charge);
    assert_eq!(vfs.call_count(OpKind::ReadBoundedNoFollow), 1);
    let reports = vfs.fault_reports();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].calls_seen, 1);
    assert_eq!(reports[0].fired, 1);
    assert!(vfs.unfired_faults().is_empty());
}

#[test]
fn project_places_fake_toml_link_fixtures_keep_hidden_and_broken_link_metadata() {
    let vfs = FakeVfs::from_toml(
        r#"
[entry."/project"]
kind = "dir"

[entry."/project/.quickthorn"]
kind = "symlink"
target_kind = "dir"
hidden = true

[entry."/project/config-link"]
kind = "symlink"
target_kind = "file"

[entry."/project/broken"]
kind = "symlink"
"#,
    )
    .expect("link fixture schema");

    for (text, target, hidden) in [
        ("/project/.quickthorn", Some(TargetKind::Dir), true),
        ("/project/config-link", Some(TargetKind::File), false),
        ("/project/broken", None, false),
    ] {
        let metadata = vfs.metadata(&path(text)).expect("fixture link metadata");
        assert_eq!(metadata.file_type, FileType::Symlink { target });
        assert_eq!(metadata.is_hidden, hidden);
        assert_eq!(
            vfs.read_bounded_no_follow(&path(text), 64),
            Err(VfsError::LinkRefused { path: text.into() }),
        );
    }
}

fn assert_lossless_link_key(link_name: VfsName, file_name: VfsName) {
    assert_ne!(link_name, file_name);
    assert_eq!(
        link_name.display(),
        file_name.display(),
        "display paths cannot identify these keys"
    );
    let vfs = FakeVfs::builder()
        .symlink_named("/", link_name.clone(), Some(TargetKind::File))
        .file_named("/", file_name.clone(), 3)
        .build();
    let link_path = VPath::from_segments(vec![link_name.clone()]);
    let file_path = VPath::from_segments(vec![file_name.clone()]);
    let entries: Vec<_> = vfs
        .list(&path("/"), ListOptions::default())
        .expect("lossless listing")
        .map(|entry| entry.expect("entry"))
        .collect();

    assert_eq!(entries.len(), 2);
    assert!(entries
        .iter()
        .any(|entry| entry.name == link_name && entry.metadata.is_symlink()));
    assert!(entries
        .iter()
        .any(|entry| entry.name == file_name && entry.metadata.file_type == FileType::File));
    assert!(vfs
        .metadata(&link_path)
        .expect("lossless link lookup")
        .is_symlink());
    assert_eq!(
        vfs.metadata(&file_path)
            .expect("lossless file lookup")
            .file_type,
        FileType::File
    );
    assert_eq!(
        vfs.read_bounded_no_follow(&link_path, 64),
        Err(VfsError::LinkRefused {
            path: link_path.display()
        }),
    );
    assert_eq!(
        vfs.read_bounded_no_follow(&file_path, 64)
            .expect("distinct file bytes"),
        vec![0; 3]
    );
    assert_eq!(vfs.call_count(OpKind::ReadBoundedNoFollow), 2);
    assert_eq!(vfs.call_count(OpKind::Read), 0);
}

#[cfg(windows)]
#[test]
fn project_places_fake_link_keys_preserve_distinct_unpaired_surrogates() {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    assert_lossless_link_key(
        VfsName::from(OsString::from_wide(&[0x0061, 0xD800])),
        VfsName::from(OsString::from_wide(&[0x0061, 0xD801])),
    );
}

#[cfg(unix)]
#[test]
fn project_places_fake_link_keys_preserve_distinct_non_utf8_names() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    assert_lossless_link_key(
        VfsName::from(OsStr::from_bytes(&[b'a', 0xFE])),
        VfsName::from(OsStr::from_bytes(&[b'a', 0xFF])),
    );
}
