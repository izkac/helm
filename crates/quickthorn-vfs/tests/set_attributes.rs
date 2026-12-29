//! Tests for `VfsProvider::set_attributes` across LocalProvider, SftpProvider,
//! archive providers, FakeVfs, and MountedProvider.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::io::Cursor;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use quickthorn_testkit::{FakeVfs, FaultRule, NodeAttributes, OpKind};
use quickthorn_vfs::sftp_fixture::{FixtureNode, FixtureServer};
use quickthorn_vfs::{
    ArchiveKind, LocalProvider, MountTable, MountedProvider, SetAttributesRequest,
    SevenZArchiveProvider, TarArchiveProvider, VPath, VfsError, VfsProvider, ZipArchiveProvider,
};

fn vp(s: &str) -> VPath {
    VPath::parse(s).expect("valid VPath")
}

fn epoch_secs(time: std::time::SystemTime) -> i64 {
    i64::try_from(
        time.duration_since(UNIX_EPOCH)
            .expect("after unix epoch")
            .as_secs(),
    )
    .expect("fits in i64")
}

fn empty_zip_with_file() -> Vec<u8> {
    use std::io::Write;
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut cursor);
        writer
            .start_file("hello.txt", zip::write::SimpleFileOptions::default())
            .expect("start file");
        writer.write_all(b"zip-body").expect("write");
        writer.finish().expect("finish zip");
    }
    cursor.into_inner()
}

fn tar_with_file() -> Vec<u8> {
    let mut buf = Vec::new();
    {
        let mut builder = tar::Builder::new(&mut buf);
        let data = b"tar-body";
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, "hello.txt", &data[..])
            .expect("append tar entry");
        builder.finish().expect("finish tar");
    }
    buf
}

fn sevenz_with_file() -> Vec<u8> {
    let dir = tempfile::tempdir().expect("7z tempdir");
    let src_dir = dir.path().join("src");
    std::fs::create_dir(&src_dir).expect("mkdir");
    std::fs::write(src_dir.join("hello.txt"), b"7z-body").expect("write");
    let out_path = dir.path().join("sample.7z");
    sevenz_rust::compress_to_path(&src_dir, &out_path).expect("compress 7z");
    std::fs::read(&out_path).expect("read 7z")
}

#[test]
fn local_provider_advertises_platform_attribute_capabilities() {
    let dir = tempfile::tempdir().expect("tempdir");
    let provider = LocalProvider::new(dir.path().to_path_buf());
    let caps = provider.capabilities();

    assert!(caps.set_mtime, "LocalProvider must advertise set_mtime");
    assert_eq!(caps.set_windows_attrs, cfg!(windows));
    assert_eq!(caps.set_posix_mode, cfg!(unix));
}

#[test]
fn local_provider_updates_mtime_and_atime_independently_on_file_and_dir() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file_os = dir.path().join("note.txt");
    let sub_os = dir.path().join("sub");
    std::fs::write(&file_os, b"preserve-me").expect("write");
    std::fs::create_dir(&sub_os).expect("mkdir");

    let provider = LocalProvider::new(dir.path().to_path_buf());
    let file = vp("/note.txt");
    let sub = vp("/sub");

    // Set both atime and mtime on the file.
    provider
        .set_attributes(
            &file,
            &SetAttributesRequest {
                atime: Some(1_650_000_000),
                mtime: Some(1_700_000_000),
                ..Default::default()
            },
        )
        .expect("set both times");
    assert_eq!(
        provider.metadata(&file).expect("meta").mtime,
        Some(1_700_000_000)
    );
    let fs_meta = std::fs::metadata(&file_os).expect("fs meta");
    assert_eq!(
        epoch_secs(fs_meta.accessed().expect("atime")),
        1_650_000_000
    );
    assert_eq!(
        epoch_secs(fs_meta.modified().expect("mtime")),
        1_700_000_000
    );

    // Update only mtime; atime must remain untouched.
    provider
        .set_attributes(
            &file,
            &SetAttributesRequest {
                mtime: Some(1_710_000_000),
                ..Default::default()
            },
        )
        .expect("set mtime only");
    let fs_meta = std::fs::metadata(&file_os).expect("fs meta");
    assert_eq!(
        epoch_secs(fs_meta.modified().expect("mtime")),
        1_710_000_000
    );
    assert_eq!(
        epoch_secs(fs_meta.accessed().expect("atime")),
        1_650_000_000
    );

    // Update only atime; mtime must remain untouched.
    provider
        .set_attributes(
            &file,
            &SetAttributesRequest {
                atime: Some(1_660_000_000),
                ..Default::default()
            },
        )
        .expect("set atime only");
    let fs_meta = std::fs::metadata(&file_os).expect("fs meta");
    assert_eq!(
        epoch_secs(fs_meta.accessed().expect("atime")),
        1_660_000_000
    );
    assert_eq!(
        epoch_secs(fs_meta.modified().expect("mtime")),
        1_710_000_000
    );

    // File contents must be unchanged.
    assert_eq!(std::fs::read(&file_os).expect("read"), b"preserve-me");

    // Directory mtime update must also work.
    provider
        .set_attributes(
            &sub,
            &SetAttributesRequest {
                mtime: Some(1_705_000_000),
                ..Default::default()
            },
        )
        .expect("set dir mtime");
    assert_eq!(
        provider.metadata(&sub).expect("dir meta").mtime,
        Some(1_705_000_000)
    );
}

#[test]
fn local_provider_empty_patch_and_missing_and_staging_paths() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file_os = dir.path().join("exists.txt");
    std::fs::write(&file_os, b"ok").expect("write");

    let provider = LocalProvider::new(dir.path().to_path_buf());
    let file = vp("/exists.txt");
    let before = provider.metadata(&file).expect("meta").mtime;

    provider
        .set_attributes(&file, &SetAttributesRequest::default())
        .expect("empty patch on existing file must succeed");
    assert_eq!(provider.metadata(&file).expect("meta").mtime, before);

    assert!(matches!(
        provider.set_attributes(&vp("/missing.txt"), &SetAttributesRequest::default()),
        Err(VfsError::NotFound { .. })
    ));
    assert!(matches!(
        provider.set_attributes(
            &vp("/.quickthorn-staging.fake"),
            &SetAttributesRequest {
                mtime: Some(1_700_000_000),
                ..Default::default()
            }
        ),
        Err(VfsError::NotFound { .. })
    ));
}

#[cfg(windows)]
#[test]
fn local_provider_windows_toggles_flags_independently_and_orders_read_only() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file_os = dir.path().join("win.txt");
    let sub_os = dir.path().join("windir");
    std::fs::write(&file_os, b"windows-data").expect("write");
    std::fs::create_dir(&sub_os).expect("mkdir");

    let provider = LocalProvider::new(dir.path().to_path_buf());
    let file = vp("/win.txt");
    let sub = vp("/windir");

    // Set hidden=true, archive=true, read_only=false.
    provider
        .set_attributes(
            &file,
            &SetAttributesRequest {
                hidden: Some(true),
                archive: Some(true),
                read_only: Some(false),
                ..Default::default()
            },
        )
        .expect("set initial win flags");
    assert!(provider.metadata(&file).expect("meta").is_hidden);
    let attrs = quickthorn_platform::file_attrs::read_windows_attrs(&file_os).expect("read attrs");
    assert!(attrs.hidden);
    assert!(attrs.archive);
    assert!(!attrs.read_only);

    // Clear only archive; hidden must remain true.
    provider
        .set_attributes(
            &file,
            &SetAttributesRequest {
                archive: Some(false),
                ..Default::default()
            },
        )
        .expect("clear archive");
    let attrs = quickthorn_platform::file_attrs::read_windows_attrs(&file_os).expect("read attrs");
    assert!(attrs.hidden, "untouched hidden flag must stay true");
    assert!(!attrs.archive, "archive flag must be cleared");

    // Set read_only=true AND mtime in one call (timestamps first, then read_only).
    provider
        .set_attributes(
            &file,
            &SetAttributesRequest {
                mtime: Some(1_705_000_000),
                read_only: Some(true),
                ..Default::default()
            },
        )
        .expect("set mtime + read_only=true");
    let attrs = quickthorn_platform::file_attrs::read_windows_attrs(&file_os).expect("read attrs");
    assert!(attrs.read_only);
    assert!(attrs.hidden);
    assert_eq!(
        provider.metadata(&file).expect("meta").mtime,
        Some(1_705_000_000)
    );

    // Clear read_only=false AND update mtime in one call (clear read_only first, then timestamps).
    provider
        .set_attributes(
            &file,
            &SetAttributesRequest {
                mtime: Some(1_706_000_000),
                read_only: Some(false),
                ..Default::default()
            },
        )
        .expect("clear read_only + update mtime");
    let attrs = quickthorn_platform::file_attrs::read_windows_attrs(&file_os).expect("read attrs");
    assert!(!attrs.read_only);
    assert!(attrs.hidden);
    assert_eq!(
        provider.metadata(&file).expect("meta").mtime,
        Some(1_706_000_000)
    );

    // Toggle hidden on a directory (must preserve FILE_ATTRIBUTE_DIRECTORY).
    provider
        .set_attributes(
            &sub,
            &SetAttributesRequest {
                hidden: Some(true),
                ..Default::default()
            },
        )
        .expect("hide directory");
    let sub_meta = provider.metadata(&sub).expect("dir meta");
    assert!(sub_meta.is_dir());
    assert!(sub_meta.is_hidden);
}

#[cfg(windows)]
#[test]
fn local_provider_windows_refuses_posix_mode_without_mutating_other_fields() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file_os = dir.path().join("honest.txt");
    std::fs::write(&file_os, b"data").expect("write");
    let provider = LocalProvider::new(dir.path().to_path_buf());
    let file = vp("/honest.txt");

    provider
        .set_attributes(
            &file,
            &SetAttributesRequest {
                mtime: Some(1_700_000_000),
                hidden: Some(false),
                ..Default::default()
            },
        )
        .expect("seed");

    let err = provider
        .set_attributes(
            &file,
            &SetAttributesRequest {
                mtime: Some(1_720_000_000),
                hidden: Some(true),
                posix_mode: Some(0o644),
                ..Default::default()
            },
        )
        .expect_err("posix_mode must fail on Windows");
    assert_eq!(
        err,
        VfsError::Unsupported {
            op: "set_attributes"
        }
    );

    let meta = provider.metadata(&file).expect("meta");
    assert_eq!(
        meta.mtime,
        Some(1_700_000_000),
        "mtime must not change on refusal"
    );
    assert!(!meta.is_hidden, "hidden must not change on refusal");
}

#[cfg(unix)]
#[test]
fn local_provider_unix_sets_posix_mode_and_enforces_capability_honesty() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().expect("tempdir");
    let file_os = dir.path().join("unix.txt");
    std::fs::write(&file_os, b"unix-data").expect("write");
    let provider = LocalProvider::new(dir.path().to_path_buf());
    let file = vp("/unix.txt");

    provider
        .set_attributes(
            &file,
            &SetAttributesRequest {
                mtime: Some(1_700_000_000),
                posix_mode: Some(0o640),
                ..Default::default()
            },
        )
        .expect("set mtime and mode");
    let mode = std::fs::metadata(&file_os)
        .expect("fs meta")
        .permissions()
        .mode()
        & 0o7777;
    assert_eq!(mode, 0o640);

    // Windows flags must fail with Unsupported without mutating mtime.
    let err = provider
        .set_attributes(
            &file,
            &SetAttributesRequest {
                mtime: Some(1_720_000_000),
                hidden: Some(true),
                ..Default::default()
            },
        )
        .expect_err("windows attrs unsupported on unix");
    assert_eq!(
        err,
        VfsError::Unsupported {
            op: "set_attributes"
        }
    );
    assert_eq!(
        provider.metadata(&file).expect("meta").mtime,
        Some(1_700_000_000)
    );

    // Mode > 0o7777 must fail with InvalidInput without mutating mtime.
    let err = provider
        .set_attributes(
            &file,
            &SetAttributesRequest {
                mtime: Some(1_720_000_000),
                posix_mode: Some(0o10000),
                ..Default::default()
            },
        )
        .expect_err("invalid mode");
    assert!(matches!(err, VfsError::InvalidInput { .. }));
    assert_eq!(
        provider.metadata(&file).expect("meta").mtime,
        Some(1_700_000_000)
    );
}

#[test]
fn sftp_provider_sets_times_and_posix_mode_and_enforces_honesty() {
    let server = FixtureServer::start(&[("hello.txt", FixtureNode::File(b"remote-body"))]);
    let provider = server.connect_provider();
    let caps = provider.capabilities();
    assert!(caps.set_mtime);
    assert!(!caps.set_windows_attrs);
    assert!(caps.set_posix_mode);

    let file = vp("/hello.txt");
    let disk_file = server.root_path().join("hello.txt");

    // Set both atime and mtime.
    provider
        .set_attributes(
            &file,
            &SetAttributesRequest {
                atime: Some(1_650_000_000),
                mtime: Some(1_700_000_000),
                ..Default::default()
            },
        )
        .expect("sftp set both times");
    assert_eq!(
        provider.metadata(&file).expect("meta").mtime,
        Some(1_700_000_000)
    );
    let fs_meta = std::fs::metadata(&disk_file).expect("disk meta");
    assert_eq!(
        epoch_secs(fs_meta.accessed().expect("atime")),
        1_650_000_000
    );
    assert_eq!(
        epoch_secs(fs_meta.modified().expect("mtime")),
        1_700_000_000
    );

    // Update only mtime; atime must be preserved via stat.
    provider
        .set_attributes(
            &file,
            &SetAttributesRequest {
                mtime: Some(1_710_000_000),
                ..Default::default()
            },
        )
        .expect("sftp set mtime only");
    let fs_meta = std::fs::metadata(&disk_file).expect("disk meta");
    assert_eq!(
        epoch_secs(fs_meta.modified().expect("mtime")),
        1_710_000_000
    );
    assert_eq!(
        epoch_secs(fs_meta.accessed().expect("atime")),
        1_650_000_000
    );

    // Update only atime; mtime must be preserved via stat.
    provider
        .set_attributes(
            &file,
            &SetAttributesRequest {
                atime: Some(1_660_000_000),
                ..Default::default()
            },
        )
        .expect("sftp set atime only");
    let fs_meta = std::fs::metadata(&disk_file).expect("disk meta");
    assert_eq!(
        epoch_secs(fs_meta.accessed().expect("atime")),
        1_660_000_000
    );
    assert_eq!(
        epoch_secs(fs_meta.modified().expect("mtime")),
        1_710_000_000
    );

    // Set POSIX mode.
    provider
        .set_attributes(
            &file,
            &SetAttributesRequest {
                posix_mode: Some(0o750),
                ..Default::default()
            },
        )
        .expect("sftp set posix_mode");
    assert_eq!(server.posix_mode_of("hello.txt"), Some(0o750));

    // Windows attrs refused with Unsupported before mutating mtime.
    let err = provider
        .set_attributes(
            &file,
            &SetAttributesRequest {
                mtime: Some(1_720_000_000),
                hidden: Some(true),
                ..Default::default()
            },
        )
        .expect_err("windows attrs unsupported on SFTP");
    assert_eq!(
        err,
        VfsError::Unsupported {
            op: "set_attributes"
        }
    );
    assert_eq!(
        provider.metadata(&file).expect("meta").mtime,
        Some(1_710_000_000)
    );

    // Out-of-u32 timestamps and invalid modes > 0o7777 rejected with InvalidInput.
    for bad_req in [
        SetAttributesRequest {
            mtime: Some(-1),
            ..Default::default()
        },
        SetAttributesRequest {
            mtime: Some(i64::from(u32::MAX) + 1),
            ..Default::default()
        },
        SetAttributesRequest {
            atime: Some(-10),
            ..Default::default()
        },
        SetAttributesRequest {
            mtime: Some(1_720_000_000),
            posix_mode: Some(0o10000),
            ..Default::default()
        },
    ] {
        let err = provider
            .set_attributes(&file, &bad_req)
            .expect_err("invalid input must fail");
        assert!(
            matches!(err, VfsError::InvalidInput { .. }),
            "expected InvalidInput for {bad_req:?}, got {err:?}"
        );
    }
    assert_eq!(
        provider.metadata(&file).expect("meta").mtime,
        Some(1_710_000_000)
    );

    // Missing path returns NotFound even for empty patch.
    assert!(matches!(
        provider.set_attributes(&vp("/nope.txt"), &SetAttributesRequest::default()),
        Err(VfsError::NotFound { .. })
    ));
}

#[test]
fn archive_providers_advertise_false_and_return_unsupported() {
    let parent = Arc::new(
        FakeVfs::builder()
            .dir("/")
            .file_with_content("/sample.zip", empty_zip_with_file())
            .file_with_content("/sample.tar", tar_with_file())
            .file_with_content("/sample.7z", sevenz_with_file())
            .build(),
    );
    let parent_dyn: Arc<dyn VfsProvider + Send + Sync> = parent;

    #[allow(unused_mut)]
    let mut providers: Vec<(&str, Box<dyn VfsProvider>)> = vec![
        (
            "zip",
            Box::new(ZipArchiveProvider::new(
                Arc::clone(&parent_dyn),
                vp("/sample.zip"),
            )),
        ),
        (
            "tar",
            Box::new(TarArchiveProvider::new(
                Arc::clone(&parent_dyn),
                vp("/sample.tar"),
                ArchiveKind::Tar,
            )),
        ),
        (
            "7z",
            Box::new(SevenZArchiveProvider::new(
                Arc::clone(&parent_dyn),
                vp("/sample.7z"),
            )),
        ),
    ];
    #[cfg(feature = "unrar")]
    providers.push((
        "rar",
        Box::new(quickthorn_vfs::RarArchiveProvider::new(
            Arc::clone(&parent_dyn),
            vp("/sample.rar"),
        )),
    ));

    for (name, provider) in providers {
        let caps = provider.capabilities();
        assert!(!caps.set_mtime, "{name} must not advertise set_mtime");
        assert!(
            !caps.set_windows_attrs,
            "{name} must not advertise set_windows_attrs"
        );
        assert!(
            !caps.set_posix_mode,
            "{name} must not advertise set_posix_mode"
        );
        let err = provider
            .set_attributes(
                &vp("/hello.txt"),
                &SetAttributesRequest {
                    mtime: Some(1_700_000_000),
                    ..Default::default()
                },
            )
            .expect_err("archive set_attributes must refuse");
        assert_eq!(
            err,
            VfsError::Unsupported {
                op: "set_attributes"
            }
        );
    }
}

#[test]
fn fake_vfs_supports_tri_state_opt_outs_and_fault_injection() {
    let vfs = FakeVfs::builder()
        .dir("/")
        .file_with_content("/item.txt", b"hello")
        .build();
    let file = vp("/item.txt");

    let caps = vfs.capabilities();
    assert!(caps.set_mtime && caps.set_windows_attrs && caps.set_posix_mode);

    vfs.set_attributes(
        &file,
        &SetAttributesRequest {
            mtime: Some(1_700_000_000),
            atime: Some(1_690_000_000),
            read_only: Some(true),
            hidden: Some(true),
            archive: Some(true),
            posix_mode: Some(0o644),
        },
    )
    .expect("set all attrs");

    assert_eq!(
        vfs.attributes_of(&file).expect("attrs"),
        NodeAttributes {
            mtime: Some(1_700_000_000),
            atime: Some(1_690_000_000),
            read_only: true,
            hidden: true,
            archive: true,
            posix_mode: Some(0o644),
        }
    );
    let meta = vfs.metadata(&file).expect("meta");
    assert_eq!(meta.mtime, Some(1_700_000_000));
    assert!(meta.is_hidden);

    // Partial update preserves untouched fields.
    vfs.set_attributes(
        &file,
        &SetAttributesRequest {
            mtime: Some(1_705_000_000),
            ..Default::default()
        },
    )
    .expect("partial update");
    assert_eq!(
        vfs.attributes_of(&file).expect("attrs"),
        NodeAttributes {
            mtime: Some(1_705_000_000),
            atime: Some(1_690_000_000),
            read_only: true,
            hidden: true,
            archive: true,
            posix_mode: Some(0o644),
        }
    );

    // Opt-out toggles enforce capability honesty without partial mutation.
    let no_win = FakeVfs::builder()
        .dir("/")
        .file_with_content("/f.txt", b"a")
        .with_set_windows_attrs(false)
        .build();
    assert!(!no_win.capabilities().set_windows_attrs);
    assert_eq!(
        no_win.set_attributes(
            &vp("/f.txt"),
            &SetAttributesRequest {
                mtime: Some(1_700_000_000),
                hidden: Some(true),
                ..Default::default()
            }
        ),
        Err(VfsError::Unsupported {
            op: "set_attributes"
        })
    );
    assert_eq!(no_win.metadata(&vp("/f.txt")).expect("meta").mtime, None);

    // Fault injection via OpKind::SetAttributes.
    vfs.schedule(
        FaultRule::fail(
            OpKind::SetAttributes,
            VfsError::AccessDenied {
                path: "/item.txt".to_owned(),
            },
        )
        .on_path(&file),
    );
    assert!(matches!(
        vfs.set_attributes(
            &file,
            &SetAttributesRequest {
                mtime: Some(1_800_000_000),
                ..Default::default()
            }
        ),
        Err(VfsError::AccessDenied { .. })
    ));
    assert!(vfs.unfired_faults().is_empty());
    assert_eq!(
        vfs.metadata(&file).expect("meta").mtime,
        Some(1_705_000_000)
    );
}

#[test]
fn mounted_provider_routes_set_attributes_and_intersects_capabilities() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("local.txt"), b"local").expect("write");

    let archive_parent = Arc::new(
        FakeVfs::builder()
            .dir("/")
            .file_with_content("/sample.zip", empty_zip_with_file())
            .build(),
    );
    let zip = Arc::new(ZipArchiveProvider::new(
        archive_parent as Arc<dyn VfsProvider + Send + Sync>,
        vp("/sample.zip"),
    ));
    let local = Arc::new(LocalProvider::new(dir.path().to_path_buf()));

    let mut table = MountTable::new();
    table.mount(vp("/local"), local);
    table.mount(vp("/archive"), zip);
    let mounted = MountedProvider::new(table);

    // Pathless capabilities intersect to false (zip lacks attribute mutation).
    let pathless = mounted.capabilities();
    assert!(!pathless.set_mtime);
    assert!(!pathless.set_windows_attrs);
    assert!(!pathless.set_posix_mode);

    // Path-scoped capabilities reflect each mount honestly.
    assert!(
        mounted
            .capabilities_at(&vp("/local/local.txt"))
            .expect("local caps")
            .set_mtime
    );
    assert!(
        !mounted
            .capabilities_at(&vp("/archive/hello.txt"))
            .expect("zip caps")
            .set_mtime
    );

    // Routing forwards to LocalProvider.
    mounted
        .set_attributes(
            &vp("/local/local.txt"),
            &SetAttributesRequest {
                mtime: Some(1_700_000_555),
                ..Default::default()
            },
        )
        .expect("mounted set_attributes on local");
    assert_eq!(
        mounted
            .metadata(&vp("/local/local.txt"))
            .expect("meta")
            .mtime,
        Some(1_700_000_555)
    );

    // Routing forwards to ZipArchiveProvider (Unsupported).
    assert_eq!(
        mounted.set_attributes(
            &vp("/archive/hello.txt"),
            &SetAttributesRequest {
                mtime: Some(1_700_000_555),
                ..Default::default()
            },
        ),
        Err(VfsError::Unsupported {
            op: "set_attributes"
        })
    );

    // Unmounted path returns NoMount.
    assert!(matches!(
        mounted.set_attributes(
            &vp("/unmounted/x.txt"),
            &SetAttributesRequest {
                mtime: Some(1_700_000_555),
                ..Default::default()
            },
        ),
        Err(VfsError::NoMount { .. })
    ));
}

#[cfg(any(unix, windows))]
#[test]
fn local_provider_symlink_set_attributes_updates_link_without_mutating_target() {
    let dir = tempfile::tempdir().expect("tempdir");
    let target_os = dir.path().join("target.txt");
    std::fs::write(&target_os, b"target-bytes").expect("write target");
    let link_os = dir.path().join("link.txt");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target_os, &link_os).expect("create symlink");
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(&target_os, &link_os).expect("create symlink");

    let provider = LocalProvider::new(dir.path().to_path_buf());
    let target = vp("/target.txt");
    let link = vp("/link.txt");

    let target_mtime = 1_680_000_000;
    let link_mtime = 1_720_000_000;
    provider
        .set_attributes(
            &target,
            &SetAttributesRequest {
                mtime: Some(target_mtime),
                ..Default::default()
            },
        )
        .expect("set target mtime");

    provider
        .set_attributes(
            &link,
            &SetAttributesRequest {
                mtime: Some(link_mtime),
                ..Default::default()
            },
        )
        .expect("set symlink mtime");

    assert_eq!(
        provider.metadata(&link).expect("link meta").mtime,
        Some(link_mtime),
        "metadata() on a symlink must reflect the mtime written by set_attributes()"
    );
    assert_eq!(
        provider.metadata(&target).expect("target meta").mtime,
        Some(target_mtime),
        "updating a symlink's attributes must not follow and mutate the target"
    );

    #[cfg(unix)]
    {
        let err = provider
            .set_attributes(
                &link,
                &SetAttributesRequest {
                    mtime: Some(1_730_000_000),
                    posix_mode: Some(0o600),
                    ..Default::default()
                },
            )
            .expect_err("POSIX mode on symlink must fail closed without following");
        assert!(matches!(err, VfsError::Unsupported { .. }));
        assert_eq!(
            provider.metadata(&link).expect("link meta").mtime,
            Some(link_mtime),
            "rejected symlink chmod must not partially mutate link mtime"
        );
    }
}

#[cfg(any(unix, windows))]
#[test]
fn sftp_provider_symlink_set_attributes_refuses_without_mutating_target() {
    let server = FixtureServer::start(&[("target.txt", FixtureNode::File(b"remote-target"))]);
    let target_os = server.root_path().join("target.txt");
    let link_os = server.root_path().join("link.txt");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target_os, &link_os).expect("create symlink");
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(&target_os, &link_os).expect("create symlink");

    let provider = server.connect_provider();
    let target = vp("/target.txt");
    let link = vp("/link.txt");

    let target_mtime = 1_685_000_000;
    let target_atime = 1_680_000_000;
    provider
        .set_attributes(
            &target,
            &SetAttributesRequest {
                atime: Some(target_atime),
                mtime: Some(target_mtime),
                ..Default::default()
            },
        )
        .expect("seed target times");

    let err = provider
        .set_attributes(
            &link,
            &SetAttributesRequest {
                mtime: Some(1_725_000_000),
                ..Default::default()
            },
        )
        .expect_err("SFTP v3 setstat follows symlinks and must fail closed on a symlink");
    assert!(
        matches!(err, VfsError::Unsupported { .. }),
        "expected Unsupported for symlink on SFTP, got {err:?}"
    );
    assert_eq!(
        provider.metadata(&target).expect("target meta").mtime,
        Some(target_mtime),
        "refused SFTP symlink set_attributes must leave target untouched"
    );
}
