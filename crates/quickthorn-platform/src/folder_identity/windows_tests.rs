use super::*;
use std::fs;

fn captured(path: &Path) -> FolderIdentity {
    match OsFolderIdentity
        .capture(path, &IdentityCancelToken::new())
        .unwrap()
    {
        IdentityCapture::Captured(identity) => identity,
        other => panic!("NTFS identity required: {other:?}"),
    }
}

#[test]
fn folder_identity_windows_replacement_before_verification_changes_no_objects() {
    let dir = tempfile::tempdir().unwrap();
    let original = dir.path().join("original");
    let candidate = dir.path().join("candidate");
    let held = dir.path().join("held");
    fs::create_dir(&original).unwrap();
    fs::write(original.join("witness"), b"original").unwrap();
    let identity = captured(&original);
    fs::rename(&original, &candidate).unwrap();
    let cancel = IdentityCancelToken::new();
    let budget = IdentityBudget::for_platform(IdentityPlatform::Windows);
    let control = Control {
        cancel: &cancel,
        budget: Some(&budget),
    };
    let result = resolve_native(&original, &identity, &control, |path| {
        assert_eq!(path, candidate);
        fs::rename(path, &held).unwrap();
        fs::create_dir(path).unwrap();
        fs::write(path.join("witness"), b"replacement").unwrap();
    });
    assert!(matches!(result, Ok(IdentityResolution::VerificationFailed)));
    assert_eq!(captured(&held), identity);
    assert_ne!(captured(&candidate), identity);
    assert_eq!(fs::read(held.join("witness")).unwrap(), b"original");
    assert_eq!(fs::read(candidate.join("witness")).unwrap(), b"replacement");
}

#[test]
fn folder_identity_windows_filesystem_support_requires_flag_and_known_fs() {
    for name in ["FAT32", "exFAT", "FAT", "unknown"] {
        assert!(matches!(
            filesystem_support(
                &name.encode_utf16().collect::<Vec<_>>(),
                SUPPORTS_OPEN_BY_FILE_ID
            ),
            Err(Failure::Unsupported(IdentityUnsupported::FileSystem))
        ));
    }
    for name in ["NTFS", "ReFS"] {
        let name: Vec<_> = name.encode_utf16().collect();
        assert!(matches!(
            filesystem_support(&name, 0),
            Err(Failure::Unsupported(IdentityUnsupported::FileSystem))
        ));
        assert!(filesystem_support(&name, SUPPORTS_OPEN_BY_FILE_ID).is_ok());
    }
}

#[test]
fn folder_identity_windows_confinement_uses_native_component_boundaries() {
    let root = Path::new(r"C:\root");
    assert_eq!(
        relative_to(Path::new(r"c:\ROOT\child"), root),
        Some(PathBuf::from("child"))
    );
    assert_eq!(relative_to(Path::new(r"C:\root-other\child"), root), None);
    assert_eq!(relative_to(Path::new(r"D:\root\child"), root), None);
    let volume = Path::new(r"C:\");
    assert!(excluded(Path::new(r"C:\$Recycle.Bin\sid\item"), volume));
    assert!(!excluded(Path::new(r"C:\$Recycle.Bin-other\item"), volume));
    assert!(!excluded(
        Path::new(r"C:\reports\$Recycle.Bin\item"),
        volume
    ));
    assert!(excluded(
        Path::new(r"C:\work\.quickthorn-staging.undo-discard.fixture\child"),
        volume
    ));
    assert!(excluded(
        Path::new(r"C:\work\.QUICKTHORN-UNDO-V1.fixture\child"),
        volume
    ));
    assert!(!excluded(
        Path::new(r"C:\work\report-.quickthorn-staging.fixture\child"),
        volume
    ));
}

#[test]
fn folder_identity_windows_post_call_cancellation_drops_owned_handle() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = tempfile::tempdir().unwrap();
    let input = wide(dir.path()).unwrap_or_else(|_| panic!("wide path"));
    let cancel = IdentityCancelToken::new();
    let control = Control {
        cancel: &cancel,
        budget: None,
    };
    let result = control.call(|| {
        // SAFETY: live terminated path, requesting an exclusive directory handle.
        let handle = unsafe {
            CreateFileW(
                PCWSTR(input.as_ptr()),
                FILE_READ_ATTRIBUTES.0,
                FILE_SHARE_MODE(0),
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                None,
            )
        }
        .map(Handle)?;
        cancel.cancel();
        Ok(handle)
    });
    assert!(matches!(
        result,
        Err(Failure::Stop(IdentityResolution::Cancelled))
    ));
    fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES.0)
        .share_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(dir.path())
        .expect("post-call cancellation closed its exclusive native handle");
}

#[test]
fn folder_identity_windows_subst_root_spelling_and_boundary() {
    struct Mapping {
        device: Vec<u16>,
        target: Vec<u16>,
    }
    impl Drop for Mapping {
        fn drop(&mut self) {
            // SAFETY: remove only this exact random-directory mapping, without
            // broadcasting or disturbing any mapping pushed by another process.
            unsafe {
                DefineDosDeviceW(
                    DEFINE_DOS_DEVICE_FLAGS(
                        DDD_REMOVE_DEFINITION.0
                            | DDD_EXACT_MATCH_ON_REMOVE.0
                            | DDD_RAW_TARGET_PATH.0
                            | DDD_NO_BROADCAST_SYSTEM.0,
                    ),
                    PCWSTR(self.device.as_ptr()),
                    PCWSTR(self.target.as_ptr()),
                )
            }
            .unwrap();
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let device: Vec<_> = "Q:".encode_utf16().chain([0]).collect();
    let mut buffer = vec![0; 32768];
    // SAFETY: terminated device and writable output. This probes one fixture
    // letter only; the adapter itself never queries or enumerates drive names.
    let existing = unsafe { QueryDosDeviceW(PCWSTR(device.as_ptr()), Some(&mut buffer)) };
    assert_eq!(
        existing, 0,
        "Q: must be unused for the isolated subst fixture"
    );
    assert_eq!(WindowsError::from_win32().code().0 as u32 & 0xffff, 2);
    let target: Vec<_> = r"\??\"
        .encode_utf16()
        .chain(dir.path().as_os_str().encode_wide())
        .chain([0])
        .collect();
    // SAFETY: two terminated native strings; this creates an ordinary subst
    // alias to the test directory, never a disk image or new volume.
    unsafe {
        DefineDosDeviceW(
            DEFINE_DOS_DEVICE_FLAGS(DDD_RAW_TARGET_PATH.0 | DDD_NO_BROADCAST_SYSTEM.0),
            PCWSTR(device.as_ptr()),
            PCWSTR(target.as_ptr()),
        )
    }
    .unwrap();
    let _mapping = Mapping { device, target };
    let original = Path::new(r"Q:\original");
    let moved = Path::new(r"Q:\unrelated\moved");
    fs::create_dir(original).unwrap();
    fs::create_dir_all(moved.parent().unwrap()).unwrap();
    let identity = captured(original);
    fs::rename(original, moved).unwrap();
    assert_eq!(
        OsFolderIdentity
            .resolve(
                original,
                &identity,
                &IdentityBudget::for_platform(IdentityPlatform::Windows),
                &IdentityCancelToken::new()
            )
            .unwrap(),
        IdentityResolution::Found {
            path: moved.to_path_buf()
        }
    );
    fs::rename(moved, outside.path().join("outside-subst")).unwrap();
    assert_eq!(
        OsFolderIdentity
            .resolve(
                original,
                &identity,
                &IdentityBudget::for_platform(IdentityPlatform::Windows),
                &IdentityCancelToken::new()
            )
            .unwrap(),
        IdentityResolution::VerificationFailed
    );
    let nested = Path::new(r"Q:\left\original");
    fs::create_dir_all(nested).unwrap();
    let identity = captured(nested);
    fs::rename(nested, moved).unwrap();
    assert_eq!(
        OsFolderIdentity
            .resolve(
                nested,
                &identity,
                &IdentityBudget::for_platform(IdentityPlatform::Windows),
                &IdentityCancelToken::new()
            )
            .unwrap(),
        IdentityResolution::Found {
            path: moved.to_path_buf()
        }
    );
}

#[test]
fn folder_identity_windows_real_recycle_bin_placement_is_never_offered() {
    use crate::trash::{OsTrash, Trash};
    let dir = tempfile::tempdir().unwrap();
    let original = dir
        .path()
        .join("quickthorn-identity-isolated-recycle-fixture");
    fs::create_dir(&original).unwrap();
    fs::write(
        original.join("witness"),
        b"isolated identity recycle fixture",
    )
    .unwrap();
    let identity = captured(&original);
    OsTrash::new().move_to_trash(&original).unwrap();
    assert!(!original.exists());
    let cancel = IdentityCancelToken::new();
    let budget = IdentityBudget::for_platform(IdentityPlatform::Windows);
    let outcome = OsFolderIdentity
        .resolve(&original, &identity, &budget, &cancel)
        .unwrap();

    // Remove only this test's exact, freshly verified ID. Never empty the bin
    // or inspect/remove another user's recycle items.
    let control = Control {
        cancel: &cancel,
        budget: None,
    };
    let hint = open_path(dir.path(), &control).unwrap_or_else(|_| panic!("volume hint"));
    let mut object = [0; 16];
    object.copy_from_slice(identity.object());
    let descriptor = FILE_ID_DESCRIPTOR {
        dwSize: size_of::<FILE_ID_DESCRIPTOR>() as u32,
        Type: ExtendedFileIdType,
        Anonymous: FILE_ID_DESCRIPTOR_0 {
            ExtendedFileId: FILE_ID_128 { Identifier: object },
        },
    };
    // SAFETY: valid hint, exact identity descriptor, ordinary shared directory access.
    let item = Handle(
        unsafe {
            OpenFileById(
                hint.0,
                &descriptor,
                FILE_READ_ATTRIBUTES.0,
                SHARE,
                None,
                FILE_FLAG_BACKUP_SEMANTICS,
            )
        }
        .unwrap(),
    );
    let recycled = final_path(&item, &control).unwrap_or_else(|_| panic!("recycled path"));
    assert_eq!(captured(&recycled), identity);
    assert_eq!(
        fs::read(recycled.join("witness")).unwrap(),
        b"isolated identity recycle fixture"
    );
    fs::remove_file(recycled.join("witness")).unwrap();
    fs::remove_dir(&recycled).unwrap();
    // The shell's paired $I metadata belongs solely to the same random $R item.
    let name: Vec<_> = recycled.file_name().unwrap().encode_wide().collect();
    assert!(name.starts_with(&[b'$' as u16, b'R' as u16]));
    let mut metadata_name = name;
    metadata_name[1] = b'I' as u16;
    fs::remove_file(recycled.with_file_name(OsString::from_wide(&metadata_name))).unwrap();
    assert_eq!(outcome, IdentityResolution::InTrash);
}
