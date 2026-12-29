#![cfg(windows)]

use std::ffi::OsString;
use std::fs;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::time::Duration;

use quickthorn_platform::folder_identity::{
    FolderIdentity, FolderIdentityPort, IdentityBudget, IdentityCancelToken, IdentityCapture,
    IdentityPlatform, IdentityResolution, IdentityUnsupported, OsFolderIdentity,
};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{FileIdInfo, GetFileInformationByHandleEx, FILE_ID_INFO};

#[allow(clippy::unwrap_used, clippy::panic)]
fn capture(path: &Path) -> FolderIdentity {
    match OsFolderIdentity
        .capture(path, &IdentityCancelToken::new())
        .unwrap()
    {
        IdentityCapture::Captured(identity) => identity,
        other => panic!("NTFS fixture did not capture: {other:?}"),
    }
}

#[allow(clippy::unwrap_used)]
fn resolve(path: &Path, identity: &FolderIdentity) -> IdentityResolution {
    OsFolderIdentity
        .resolve(
            path,
            identity,
            &IdentityBudget::for_platform(IdentityPlatform::Windows),
            &IdentityCancelToken::new(),
        )
        .unwrap()
}

#[test]
fn folder_identity_windows_captures_exact_file_id_info() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = tempfile::tempdir().unwrap();
    let identity = capture(dir.path());
    let handle = fs::OpenOptions::new()
        .access_mode(0x80)
        .share_mode(7)
        .custom_flags(0x02000000)
        .open(dir.path())
        .unwrap();
    let mut native = FILE_ID_INFO::default();
    // SAFETY: a live directory handle and a correctly sized initialized output buffer.
    unsafe {
        GetFileInformationByHandleEx(
            HANDLE(handle.as_raw_handle()),
            FileIdInfo,
            (&mut native as *mut FILE_ID_INFO).cast(),
            std::mem::size_of_val(&native) as u32,
        )
    }
    .unwrap();
    assert_eq!(identity.platform(), IdentityPlatform::Windows);
    assert_eq!(identity.volume(), native.VolumeSerialNumber.to_le_bytes());
    assert_eq!(identity.object(), native.FileId.Identifier);
    assert_eq!(identity.birth_time(), None);
}

#[test]
fn folder_identity_windows_rename_and_unrelated_subtree_move() {
    let dir = tempfile::tempdir().unwrap();
    let left = dir.path().join("left");
    let right = dir.path().join("unrelated").join("deep");
    fs::create_dir_all(&left).unwrap();
    fs::create_dir_all(&right).unwrap();
    let original = left.join("original");
    fs::create_dir(&original).unwrap();
    fs::write(original.join("witness"), b"original identity").unwrap();
    fs::create_dir(right.join("different-folder")).unwrap();
    let identity = capture(&original);
    let renamed = left.join("renamed");
    fs::rename(&original, &renamed).unwrap();
    assert_eq!(
        resolve(&original, &identity),
        IdentityResolution::Found {
            path: renamed.clone()
        }
    );
    let moved = right.join("moved");
    fs::rename(&renamed, &moved).unwrap();
    fs::create_dir(&original).unwrap();
    fs::write(original.join("witness"), b"replacement").unwrap();
    assert_ne!(capture(&original), identity);
    assert_eq!(
        resolve(&original, &identity),
        IdentityResolution::Found {
            path: moved.clone()
        }
    );
    assert_eq!(
        fs::read(moved.join("witness")).unwrap(),
        b"original identity"
    );
    assert_eq!(fs::read(original.join("witness")).unwrap(), b"replacement");
}

#[test]
fn folder_identity_windows_native_utf16_and_recorded_drive_spelling() {
    let dir = tempfile::tempdir().unwrap();
    let name = OsString::from_wide(&[b'n' as u16, 0xd800, b'x' as u16]);
    let original = dir.path().join(&name);
    fs::create_dir(&original).unwrap();
    let identity = capture(&original);
    let moved = dir.path().join(OsString::from_wide(&[b'm' as u16, 0xd801]));
    fs::rename(&original, &moved).unwrap();
    let mut recorded: Vec<u16> = original.as_os_str().encode_wide().collect();
    recorded[0] = (recorded[0] as u8).to_ascii_lowercase() as u16;
    let recorded = PathBuf::from(OsString::from_wide(&recorded));
    let IdentityResolution::Found { path } = resolve(&recorded, &identity) else {
        panic!("native path lost")
    };
    let mut expected: Vec<u16> = moved.as_os_str().encode_wide().collect();
    expected[0] = (expected[0] as u8).to_ascii_lowercase() as u16;
    assert_eq!(path.as_os_str().encode_wide().collect::<Vec<_>>(), expected);
    assert_eq!(capture(&path), identity);
}

#[test]
fn folder_identity_windows_rejects_full_width_volume_mismatch() {
    let dir = tempfile::tempdir().unwrap();
    let identity = capture(dir.path());
    let mut volume = identity.volume().to_vec();
    volume[7] ^= 0x80;
    let mismatch =
        FolderIdentity::new(IdentityPlatform::Windows, &volume, identity.object(), None).unwrap();
    assert_eq!(
        resolve(&dir.path().join("missing"), &mismatch),
        IdentityResolution::VolumeMismatch
    );
}

#[test]
fn folder_identity_windows_excludes_internal_components_but_not_substrings() {
    let dir = tempfile::tempdir().unwrap();
    let original = dir.path().join("original");
    fs::create_dir(&original).unwrap();
    let identity = capture(&original);
    let ordinary = dir.path().join("report-.quickthorn-staging.keep");
    fs::rename(&original, &ordinary).unwrap();
    assert_eq!(
        resolve(&original, &identity),
        IdentityResolution::Found {
            path: ordinary.clone()
        }
    );
    let internal = dir.path().join(".quickthorn-staging.relocation.fixture");
    fs::rename(&ordinary, &internal).unwrap();
    assert_eq!(resolve(&original, &identity), IdentityResolution::InTrash);
    let backup = dir.path().join(".quickthorn-undo-v1.fixture");
    fs::rename(&internal, &backup).unwrap();
    assert_eq!(resolve(&original, &identity), IdentityResolution::InTrash);
}

#[test]
fn folder_identity_windows_rejects_network_paths_and_files() {
    for path in [r"\\host\share\folder", r"\\?\UNC\host\share\folder"] {
        assert_eq!(
            OsFolderIdentity
                .capture(Path::new(path), &IdentityCancelToken::new())
                .unwrap(),
            IdentityCapture::Unsupported(IdentityUnsupported::NetworkVolume)
        );
    }
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("file");
    fs::write(&file, b"file").unwrap();
    assert_eq!(
        OsFolderIdentity
            .capture(&file, &IdentityCancelToken::new())
            .unwrap(),
        IdentityCapture::Unsupported(IdentityUnsupported::NotAFolder)
    );
    assert_eq!(
        OsFolderIdentity
            .capture(Path::new("relative"), &IdentityCancelToken::new())
            .unwrap(),
        IdentityCapture::Unsupported(IdentityUnsupported::NonLocalRoute)
    );
}

#[test]
fn folder_identity_windows_deadline_and_cancellation() {
    let dir = tempfile::tempdir().unwrap();
    let identity = capture(dir.path());
    let token = IdentityCancelToken::new();
    token.cancel();
    assert_eq!(
        OsFolderIdentity.capture(dir.path(), &token),
        Err(quickthorn_platform::folder_identity::IdentityError::Cancelled)
    );
    assert_eq!(
        OsFolderIdentity
            .resolve(
                dir.path(),
                &identity,
                &IdentityBudget::for_platform(IdentityPlatform::Windows),
                &token
            )
            .unwrap(),
        IdentityResolution::Cancelled
    );
    assert_eq!(
        OsFolderIdentity
            .resolve(
                dir.path(),
                &identity,
                &IdentityBudget::with_timeout(IdentityPlatform::Windows, Duration::ZERO),
                &IdentityCancelToken::new()
            )
            .unwrap(),
        IdentityResolution::TimedOut
    );
}

#[test]
fn folder_identity_windows_deleted_id_is_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let original = dir.path().join("deleted");
    fs::create_dir(&original).unwrap();
    let identity = capture(&original);
    fs::remove_dir(&original).unwrap();
    assert_eq!(
        resolve(&original, &identity),
        IdentityResolution::NotFound {
            limited_coverage: false
        }
    );
}

#[test]
fn folder_identity_windows_verbatim_root_is_preserved() {
    let dir = tempfile::tempdir().unwrap();
    let original = dir.path().join("original");
    let moved = dir.path().join("moved");
    fs::create_dir(&original).unwrap();
    let identity = capture(&original);
    fs::rename(&original, &moved).unwrap();
    let recorded = PathBuf::from(OsString::from_wide(
        &r"\\?\"
            .encode_utf16()
            .chain(original.as_os_str().encode_wide())
            .collect::<Vec<_>>(),
    ));
    let expected = PathBuf::from(OsString::from_wide(
        &r"\\?\"
            .encode_utf16()
            .chain(moved.as_os_str().encode_wide())
            .collect::<Vec<_>>(),
    ));
    assert_eq!(
        resolve(&recorded, &identity),
        IdentityResolution::Found { path: expected }
    );
}
