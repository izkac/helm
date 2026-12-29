#![cfg(all(target_os = "linux", target_env = "gnu"))]
#![allow(clippy::unwrap_used, clippy::panic)]

use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::Duration;

use quickthorn_platform::folder_identity::{
    FolderIdentity, FolderIdentityPort, IdentityBudget, IdentityCancelToken, IdentityCapture,
    IdentityError, IdentityPlatform, IdentityResolution, IdentityUnsupported, OsFolderIdentity,
};

fn capture(path: &Path) -> FolderIdentity {
    match OsFolderIdentity
        .capture(path, &IdentityCancelToken::new())
        .unwrap()
    {
        IdentityCapture::Captured(identity) => identity,
        other => panic!("ext4 fixture must support identity: {other:?}"),
    }
}

fn resolve(path: &Path, identity: &FolderIdentity) -> IdentityResolution {
    OsFolderIdentity
        .resolve(
            path,
            identity,
            &IdentityBudget::for_platform(IdentityPlatform::Linux),
            &IdentityCancelToken::new(),
        )
        .unwrap()
}

#[test]
fn folder_identity_linux_ext4_capture_rename_and_ancestor_move() {
    let fixture = tempfile::tempdir().unwrap();
    let original = fixture.path().join("parent/original");
    fs::create_dir_all(&original).unwrap();
    fs::write(original.join("witness"), b"saved object").unwrap();
    let identity = capture(&original);
    assert_eq!(identity.platform(), IdentityPlatform::Linux);
    assert!(identity.birth_time().is_some());
    assert!(identity.volume().iter().any(|byte| *byte != 0));
    let metadata = fs::metadata(&original).unwrap();
    assert_eq!(identity.object(), metadata.ino().to_le_bytes());
    let created = metadata
        .created()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let guard = identity.birth_time().unwrap();
    assert_eq!(guard.seconds(), created.as_secs() as i64);
    assert_eq!(guard.nanos(), created.subsec_nanos());
    let renamed = fixture.path().join("parent/renamed");
    fs::rename(&original, &renamed).unwrap();
    assert_eq!(
        resolve(&original, &identity),
        IdentityResolution::Found { path: renamed }
    );
    let ancestor = fixture.path().join("renamed-parent");
    fs::rename(fixture.path().join("parent"), &ancestor).unwrap();
    fs::create_dir(fixture.path().join("different")).unwrap();
    let moved = ancestor.join("renamed");
    assert_ne!(capture(&fixture.path().join("different")), identity);
    assert_eq!(
        resolve(&original, &identity),
        IdentityResolution::Found {
            path: moved.clone()
        }
    );
    assert_eq!(fs::read(moved.join("witness")).unwrap(), b"saved object");
}

#[test]
fn folder_identity_linux_exact_native_names_and_symlink_refusal() {
    let fixture = tempfile::tempdir().unwrap();
    let original = fixture.path().join("original");
    fs::create_dir(&original).unwrap();
    fs::write(original.join("witness"), b"raw bytes").unwrap();
    let identity = capture(&original);
    let moved = fixture
        .path()
        .join(OsString::from_vec(b"raw-\xff".to_vec()));
    fs::rename(&original, &moved).unwrap();
    let display_sibling = fixture.path().join("raw-\u{fffd}");
    fs::create_dir(&display_sibling).unwrap();
    fs::write(display_sibling.join("witness"), b"display sibling").unwrap();
    assert_eq!(
        resolve(&original, &identity),
        IdentityResolution::Found {
            path: moved.clone()
        }
    );
    assert_eq!(capture(&moved), identity);
    assert_eq!(fs::read(moved.join("witness")).unwrap(), b"raw bytes");
    let outside = tempfile::tempdir().unwrap();
    let distant = outside.path().join("distant");
    fs::rename(&moved, &distant).unwrap();
    std::os::unix::fs::symlink(outside.path(), fixture.path().join("link")).unwrap();
    assert_eq!(
        resolve(&original, &identity),
        IdentityResolution::NotFound {
            limited_coverage: true
        }
    );
    assert!(matches!(
        OsFolderIdentity.capture(
            &fixture.path().join("link/distant"),
            &IdentityCancelToken::new()
        ),
        Ok(IdentityCapture::Unsupported(_))
    ));
}

#[test]
fn folder_identity_linux_distant_depth_and_ascent_bounds_report_limited() {
    let fixture = tempfile::tempdir().unwrap();
    let original = fixture.path().join("original");
    fs::create_dir(&original).unwrap();
    let identity = capture(&original);
    let deep = fixture.path().join("a/b/c/d");
    fs::create_dir_all(deep.parent().unwrap()).unwrap();
    fs::rename(&original, &deep).unwrap();
    assert_eq!(
        resolve(&original, &identity),
        IdentityResolution::NotFound {
            limited_coverage: true
        }
    );
    assert_eq!(
        resolve(&fixture.path().join("missing/a/b/c/d"), &identity),
        IdentityResolution::NotFound {
            limited_coverage: true
        }
    );
}

#[test]
fn folder_identity_linux_checks_volume_birth_and_platform() {
    let fixture = tempfile::tempdir().unwrap();
    let identity = capture(fixture.path());
    let mut volume = identity.volume().to_vec();
    volume[0] ^= 0x80;
    let wrong_volume = FolderIdentity::new(
        IdentityPlatform::Linux,
        &volume,
        identity.object(),
        identity.birth_time(),
    )
    .unwrap();
    assert_eq!(
        resolve(&fixture.path().join("missing"), &wrong_volume),
        IdentityResolution::VolumeMismatch
    );
    let guard = identity.birth_time().unwrap();
    let wrong_birth = FolderIdentity::new(
        IdentityPlatform::Linux,
        identity.volume(),
        identity.object(),
        Some(
            quickthorn_platform::folder_identity::IdentityBirthTime::new(
                guard.seconds() + 1,
                guard.nanos(),
            )
            .unwrap(),
        ),
    )
    .unwrap();
    assert_eq!(
        resolve(fixture.path(), &wrong_birth),
        IdentityResolution::NotFound {
            limited_coverage: true
        }
    );
    let foreign = FolderIdentity::new(IdentityPlatform::Windows, &[1; 8], &[2; 16], None).unwrap();
    assert_eq!(
        resolve(fixture.path(), &foreign),
        IdentityResolution::Unsupported(IdentityUnsupported::ForeignPlatform)
    );
}

#[test]
fn folder_identity_linux_internal_components_are_excluded_without_substring_matches() {
    let fixture = tempfile::tempdir().unwrap();
    let original = fixture.path().join("original");
    fs::create_dir(&original).unwrap();
    let identity = capture(&original);
    let ordinary = fixture.path().join("report-.quickthorn-staging.keep");
    fs::rename(&original, &ordinary).unwrap();
    assert_eq!(
        resolve(&original, &identity),
        IdentityResolution::Found {
            path: ordinary.clone()
        }
    );
    for name in [
        ".quickthorn-staging.relocation.fixture",
        ".quickthorn-undo-v1.fixture",
        ".quickthorn-undo-owner-v1.fixture",
    ] {
        let internal = fixture.path().join(name);
        fs::rename(&ordinary, &internal).unwrap();
        assert_eq!(resolve(&original, &identity), IdentityResolution::InTrash);
        fs::rename(&internal, &ordinary).unwrap();
    }
    // An arbitrary similarly named folder is not the user's actual Trash.
    let ordinary_trash = fixture.path().join("Trash");
    fs::rename(&ordinary, &ordinary_trash).unwrap();
    assert_eq!(
        resolve(&original, &identity),
        IdentityResolution::Found {
            path: ordinary_trash
        }
    );
}

#[test]
fn folder_identity_linux_typed_inputs_and_pre_cancelled_work() {
    let fixture = tempfile::tempdir().unwrap();
    let file = fixture.path().join("file");
    fs::write(&file, b"file").unwrap();
    assert_eq!(
        OsFolderIdentity
            .capture(&file, &IdentityCancelToken::new())
            .unwrap(),
        IdentityCapture::Unsupported(IdentityUnsupported::NotAFolder)
    );
    for path in [Path::new("relative"), Path::new("/tmp/../escape")] {
        assert_eq!(
            OsFolderIdentity
                .capture(path, &IdentityCancelToken::new())
                .unwrap(),
            IdentityCapture::Unsupported(IdentityUnsupported::NonLocalRoute)
        );
    }
    let nul = std::path::PathBuf::from(OsString::from_vec(b"/tmp/nul\0name".to_vec()));
    assert_eq!(
        OsFolderIdentity.capture(&nul, &IdentityCancelToken::new()),
        Err(IdentityError::Io(std::io::ErrorKind::InvalidInput))
    );
    let identity = capture(fixture.path());
    let cancel = IdentityCancelToken::new();
    cancel.cancel();
    assert_eq!(
        OsFolderIdentity.capture(fixture.path(), &cancel),
        Err(IdentityError::Cancelled)
    );
    assert_eq!(
        OsFolderIdentity
            .resolve(
                fixture.path(),
                &identity,
                &IdentityBudget::for_platform(IdentityPlatform::Linux),
                &cancel
            )
            .unwrap(),
        IdentityResolution::Cancelled
    );
    assert_eq!(
        OsFolderIdentity
            .resolve(
                fixture.path(),
                &identity,
                &IdentityBudget::with_timeout(IdentityPlatform::Linux, Duration::ZERO),
                &IdentityCancelToken::new()
            )
            .unwrap(),
        IdentityResolution::TimedOut
    );
}

#[test]
fn folder_identity_linux_actual_user_trash_uses_isolated_xdg_root() {
    // A subprocess gives this fixture its own XDG_DATA_HOME without mutating
    // process-wide environment underneath the other integration tests.
    if std::env::var_os("QUICKTHORN_IDENTITY_TRASH_CHILD").is_none() {
        let fixture = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "folder_identity_linux::folder_identity_linux_actual_user_trash_uses_isolated_xdg_root",
                "--nocapture",
            ])
            .env("QUICKTHORN_IDENTITY_TRASH_CHILD", "1")
            .env("XDG_DATA_HOME", fixture.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let root = std::path::PathBuf::from(std::env::var_os("XDG_DATA_HOME").unwrap());
    let original = root.join("original");
    fs::create_dir(&original).unwrap();
    fs::write(original.join("witness"), b"trashed object").unwrap();
    let identity = capture(&original);
    let files = root.join("Trash/files");
    fs::create_dir_all(&files).unwrap();
    let trashed = files.join("isolated-item");
    fs::rename(&original, &trashed).unwrap();
    assert_eq!(resolve(&original, &identity), IdentityResolution::InTrash);
    assert_eq!(
        fs::read(trashed.join("witness")).unwrap(),
        b"trashed object"
    );
}

#[test]
fn folder_identity_linux_refuses_native_checkout_v9fs_when_present() {
    use std::os::fd::AsRawFd;
    let path = Path::new(env!("CARGO_MANIFEST_DIR"));
    let directory = fs::File::open(path).unwrap();
    // SAFETY: statfs is a zero-initialized C output buffer of the exact type.
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: live descriptor and writable statfs output.
    assert_eq!(
        unsafe { libc::fstatfs(directory.as_raw_fd(), &mut stat) },
        0
    );
    if stat.f_type as u32 == 0x01021997 {
        assert_eq!(
            OsFolderIdentity
                .capture(path, &IdentityCancelToken::new())
                .unwrap(),
            IdentityCapture::Unsupported(IdentityUnsupported::NetworkVolume)
        );
        eprintln!("native checkout 9p fixture: capture refused as NetworkVolume");
    } else {
        eprintln!(
            "no native checkout 9p fixture; observed filesystem magic {:#x}",
            stat.f_type as u32
        );
    }
}

#[test]
fn folder_identity_linux_actual_trash_excludes_symlink_and_parent_spelled_xdg() {
    if std::env::var_os("QUICKTHORN_IDENTITY_TRASH_ALIAS_CHILD").is_none() {
        let mut failures = vec![];
        for alias in ["symlink", "parent"] {
            let fixture = tempfile::tempdir().unwrap();
            let physical = fixture.path().join("physical-data");
            fs::create_dir(&physical).unwrap();
            let configured = if alias == "symlink" {
                let link = fixture.path().join("data-alias");
                std::os::unix::fs::symlink(&physical, &link).unwrap();
                link
            } else {
                fs::create_dir(fixture.path().join("plain")).unwrap();
                fixture.path().join("plain/../physical-data")
            };
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "folder_identity_linux::folder_identity_linux_actual_trash_excludes_symlink_and_parent_spelled_xdg",
                    "--nocapture",
                ])
                .env("QUICKTHORN_IDENTITY_TRASH_ALIAS_CHILD", "1")
                .env("QUICKTHORN_IDENTITY_TRASH_ALIAS_ROOT", fixture.path())
                .env("XDG_DATA_HOME", configured)
                .output()
                .unwrap();
            if !output.status.success() {
                failures.push(format!(
                    "{alias}: {}\n{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                ));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
        return;
    }
    let physical =
        std::path::PathBuf::from(std::env::var_os("QUICKTHORN_IDENTITY_TRASH_ALIAS_ROOT").unwrap())
            .join("physical-data");
    let original = physical.join("original");
    fs::create_dir(&original).unwrap();
    fs::write(original.join("witness"), b"physical Trash object").unwrap();
    let identity = capture(&original);
    let files = physical.join("Trash/files");
    fs::create_dir_all(&files).unwrap();
    let trashed = files.join("isolated-item");
    fs::rename(&original, &trashed).unwrap();
    assert_eq!(resolve(&original, &identity), IdentityResolution::InTrash);
    assert_eq!(
        fs::read(trashed.join("witness")).unwrap(),
        b"physical Trash object"
    );
}
