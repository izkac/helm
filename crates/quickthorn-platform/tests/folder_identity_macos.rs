#![cfg(target_os = "macos")]

//! Real APFS integration tests. Cross-checking these is not execution evidence.
use std::ffi::{CString, OsStr};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use quickthorn_platform::folder_identity::*;

#[allow(clippy::unwrap_used)]
fn fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let path = CString::new(dir.path().as_os_str().as_bytes()).unwrap();
    // SAFETY: initialized statfs output and a live terminated fixture path.
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    assert_eq!(unsafe { libc::statfs(path.as_ptr(), &mut stat) }, 0);
    let name: Vec<_> = stat
        .f_fstypename
        .iter()
        .map(|byte| *byte as u8)
        .take_while(|byte| *byte != 0)
        .collect();
    assert_eq!(name, b"apfs", "these native integration tests require APFS");
    dir
}

#[allow(clippy::unwrap_used, clippy::panic)]
fn captured(path: &Path) -> FolderIdentity {
    match OsFolderIdentity
        .capture(path, &IdentityCancelToken::new())
        .unwrap()
    {
        IdentityCapture::Captured(identity) => identity,
        other => panic!("APFS identity required: {other:?}"),
    }
}

#[allow(clippy::unwrap_used)]
fn resolve(path: &Path, identity: &FolderIdentity) -> IdentityResolution {
    OsFolderIdentity
        .resolve(
            path,
            identity,
            &IdentityBudget::for_platform(IdentityPlatform::MacOs),
            &IdentityCancelToken::new(),
        )
        .unwrap()
}

#[test]
fn folder_identity_macos_apfs_rename_and_cross_subtree_move_keep_witness_and_native_bytes() {
    let dir = fixture();
    let root = fs::canonicalize(dir.path()).unwrap();
    let original = root.join(OsStr::from_bytes(b"original-\xff"));
    let renamed = root.join("renamed");
    let moved = root.join("unrelated/subtree/moved");
    fs::create_dir(&original).unwrap();
    let witness = b"original APFS folder witness";
    fs::write(original.join("witness"), witness).unwrap();
    let identity = captured(&original);
    assert_eq!(identity.platform(), IdentityPlatform::MacOs);
    fs::rename(&original, &renamed).unwrap();
    assert_eq!(
        resolve(&original, &identity),
        IdentityResolution::Found {
            path: renamed.clone()
        }
    );
    fs::create_dir_all(moved.parent().unwrap()).unwrap();
    fs::rename(&renamed, &moved).unwrap();
    fs::create_dir(&original).unwrap();
    fs::write(original.join("witness"), b"replacement at old spelling").unwrap();
    assert_eq!(
        resolve(&original, &identity),
        IdentityResolution::Found {
            path: moved.clone()
        }
    );
    assert_eq!(captured(&moved), identity);
    assert_ne!(captured(&original), identity);
    assert_eq!(fs::read(moved.join("witness")).unwrap(), witness);
    assert_eq!(
        fs::read(original.join("witness")).unwrap(),
        b"replacement at old spelling"
    );
    let native_moved = root.join(OsStr::from_bytes(b"moved-\xff"));
    fs::rename(&moved, &native_moved).unwrap();
    assert_eq!(
        resolve(&original, &identity),
        IdentityResolution::Found { path: native_moved }
    );
}

#[test]
fn folder_identity_macos_apfs_uuid_and_creation_guard_must_both_match() {
    let dir = fixture();
    let original = fs::canonicalize(dir.path()).unwrap();
    let identity = captured(&original);
    let mut uuid = identity.volume().to_vec();
    uuid[0] ^= 0x80;
    let foreign_volume = FolderIdentity::new(
        IdentityPlatform::MacOs,
        &uuid,
        identity.object(),
        identity.birth_time(),
    )
    .unwrap();
    assert_eq!(
        resolve(&original, &foreign_volume),
        IdentityResolution::VolumeMismatch
    );
    let birth = identity.birth_time().unwrap();
    let wrong_birth =
        IdentityBirthTime::new(birth.seconds(), (birth.nanos() + 1) % 1_000_000_000).unwrap();
    let reused = FolderIdentity::new(
        IdentityPlatform::MacOs,
        identity.volume(),
        identity.object(),
        Some(wrong_birth),
    )
    .unwrap();
    assert_eq!(
        resolve(&original, &reused),
        IdentityResolution::VerificationFailed
    );
    assert_eq!(captured(&original), identity);
}

#[test]
fn folder_identity_macos_apfs_user_trash_contains_only_owned_fixture() {
    let dir = fixture();
    let original = dir.path().join("original");
    fs::create_dir(&original).unwrap();
    let witness = b"isolated user Trash fixture";
    fs::write(original.join("witness"), witness).unwrap();
    let identity = captured(&original);
    let home = PathBuf::from(std::env::var_os("HOME").expect("native user HOME"));
    let trash_fixture = tempfile::Builder::new()
        .prefix("quickthorn-folder-identity-")
        .tempdir_in(home.join(".Trash"))
        .unwrap();
    let trashed = trash_fixture.path().join("only-this-test-folder");
    fs::rename(&original, &trashed).unwrap();
    assert_eq!(captured(&trashed), identity);
    assert_eq!(resolve(&original, &identity), IdentityResolution::InTrash);
    assert_eq!(fs::read(trashed.join("witness")).unwrap(), witness);
    // TempDir removes only this random, owned subdirectory, never the user's Trash.
}

#[test]
fn folder_identity_macos_apfs_internal_areas_excluded_but_ordinary_trash_names_valid() {
    let dir = fixture();
    let root = fs::canonicalize(dir.path()).unwrap();
    for (name, excluded) in [
        (".quickthorn-staging.fixture", true),
        (".quickthorn-undo-v1.fixture", true),
        (".quickthorn-undo-owner-v1.fixture", true),
        ("Trash reports", false),
        (".Trash-other", false),
        (".Trashes", false),
    ] {
        let original = root.join("original");
        let moved = root.join(name).join("moved");
        fs::create_dir(&original).unwrap();
        fs::write(original.join("witness"), name.as_bytes()).unwrap();
        let identity = captured(&original);
        fs::create_dir_all(moved.parent().unwrap()).unwrap();
        fs::rename(&original, &moved).unwrap();
        let expected = if excluded {
            IdentityResolution::InTrash
        } else {
            IdentityResolution::Found {
                path: moved.clone(),
            }
        };
        assert_eq!(resolve(&original, &identity), expected);
        assert_eq!(fs::read(moved.join("witness")).unwrap(), name.as_bytes());
    }
}

#[test]
fn folder_identity_macos_apfs_cancellation_and_expired_deadline_return_no_candidate() {
    let dir = fixture();
    let identity = captured(dir.path());
    let cancel = IdentityCancelToken::new();
    cancel.cancel();
    assert_eq!(
        OsFolderIdentity.capture(dir.path(), &cancel),
        Err(IdentityError::Cancelled)
    );
    assert_eq!(
        OsFolderIdentity
            .resolve(
                dir.path(),
                &identity,
                &IdentityBudget::for_platform(IdentityPlatform::MacOs),
                &cancel
            )
            .unwrap(),
        IdentityResolution::Cancelled
    );
    assert_eq!(
        OsFolderIdentity
            .resolve(
                dir.path(),
                &identity,
                &IdentityBudget::with_timeout(IdentityPlatform::MacOs, Duration::ZERO),
                &IdentityCancelToken::new()
            )
            .unwrap(),
        IdentityResolution::TimedOut
    );
}

#[test]
fn folder_identity_macos_invalid_routes_and_foreign_keys_never_start_lookup() {
    let dir = fixture();
    let file = dir.path().join("ordinary-file");
    fs::write(&file, b"not a directory").unwrap();
    assert_eq!(
        OsFolderIdentity
            .capture(&file, &IdentityCancelToken::new())
            .unwrap(),
        IdentityCapture::Unsupported(IdentityUnsupported::NotAFolder)
    );
    for path in [
        Path::new("relative"),
        Path::new("/Users/../other"),
        Path::new(OsStr::from_bytes(b"/Users/nu\0l")),
    ] {
        assert_eq!(
            OsFolderIdentity
                .capture(path, &IdentityCancelToken::new())
                .unwrap(),
            IdentityCapture::Unsupported(IdentityUnsupported::NonLocalRoute)
        );
    }
    let foreign = FolderIdentity::new(IdentityPlatform::Windows, &[1; 8], &[2; 16], None).unwrap();
    assert_eq!(
        resolve(dir.path(), &foreign),
        IdentityResolution::Unsupported(IdentityUnsupported::ForeignPlatform)
    );
    assert_eq!(fs::read(&file).unwrap(), b"not a directory");
}
