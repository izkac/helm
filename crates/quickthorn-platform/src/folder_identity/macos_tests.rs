//! Native-only checks; must actually run on macOS to establish OS behavior.
use super::*;
use std::fs;

fn captured(path: &Path) -> FolderIdentity {
    match OsFolderIdentity
        .capture(path, &IdentityCancelToken::new())
        .unwrap()
    {
        IdentityCapture::Captured(identity) => identity,
        other => panic!("persistent local identity required: {other:?}"),
    }
}

#[test]
fn folder_identity_macos_locked_attribute_layout_matches_apple_parser() {
    assert_eq!(
        std::mem::size_of::<libc::fsid_t>(),
        std::mem::size_of::<[i32; 2]>()
    );
    assert_eq!(std::mem::size_of::<libc::timespec>(), 16);
    assert_eq!(std::mem::size_of::<libc::attribute_set_t>(), 20);
    assert_eq!(std::mem::size_of::<libc::vol_capabilities_attr_t>(), 32);
    assert_eq!(
        libc::ATTR_CMN_OBJTYPE | libc::ATTR_CMN_CRTIME | libc::ATTR_CMN_FILEID,
        0x0200_0208
    );
    assert_eq!(
        libc::ATTR_VOL_UUID | libc::ATTR_VOL_CAPABILITIES,
        0x0006_0000
    );
    assert_eq!(libc::VOL_CAP_FMT_PERSISTENTOBJECTIDS, 1);
}

#[test]
fn folder_identity_macos_replacement_between_lookup_and_path_open_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let original = root.join("original");
    let candidate = root.join("candidate");
    let held = root.join("held");
    fs::create_dir(&original).unwrap();
    fs::write(original.join("witness"), b"original").unwrap();
    let identity = captured(&original);
    fs::rename(&original, &candidate).unwrap();
    let cancel = IdentityCancelToken::new();
    let budget = IdentityBudget::for_platform(IdentityPlatform::MacOs);
    let control = Control {
        cancel: &cancel,
        budget: &budget,
    };
    let outcome = resolve_native(&original, &identity, &control, |path| {
        assert_eq!(path, candidate);
        fs::rename(path, &held).unwrap();
        fs::create_dir(path).unwrap();
        fs::write(path.join("witness"), b"replacement").unwrap();
    });
    assert!(matches!(
        outcome,
        Ok(IdentityResolution::VerificationFailed)
    ));
    assert_eq!(captured(&held), identity);
    assert_ne!(captured(&candidate), identity);
    assert_eq!(fs::read(held.join("witness")).unwrap(), b"original");
    assert_eq!(fs::read(candidate.join("witness")).unwrap(), b"replacement");
}

#[test]
fn folder_identity_macos_post_call_cancellation_closes_the_new_descriptor() {
    let dir = tempfile::tempdir().unwrap();
    let lock_path = dir.path().join("exclusive-fixture-lock");
    fs::write(&lock_path, b"only this test owns this lock").unwrap();
    let cancel = IdentityCancelToken::new();
    let budget = IdentityBudget::for_platform(IdentityPlatform::MacOs);
    let control = Control {
        cancel: &cancel,
        budget: &budget,
    };
    let result = control.call(|| {
        let fd: OwnedFd = fs::File::open(&lock_path)?.into();
        // SAFETY: live descriptor for this test's unique fixture. The lock is
        // associated with this open file description and released by close.
        if unsafe { libc::flock(fd.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(io::Error::last_os_error());
        }
        cancel.cancel();
        Ok(fd)
    });
    assert!(matches!(
        result,
        Err(Failure::Stop(IdentityResolution::Cancelled))
    ));
    let fresh = fs::File::open(&lock_path).unwrap();
    // SAFETY: a separate open of the same unique fixture. Taking its exclusive
    // lock proves the cancelled call dropped the original owning descriptor;
    // this does not depend on process-wide descriptor-number reuse timing.
    assert_eq!(
        unsafe { libc::flock(fresh.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
}

#[test]
fn folder_identity_macos_firmlink_normalization_comes_from_the_verified_handle() {
    let dir = tempfile::tempdir().unwrap();
    let canonical = fs::canonicalize(dir.path()).unwrap();
    let cancel = IdentityCancelToken::new();
    let budget = IdentityBudget::for_platform(IdentityPlatform::MacOs);
    let control = Control {
        cancel: &cancel,
        budget: &budget,
    };
    let fd = open_path(&canonical, &control).unwrap();
    let (identity, volume) = inspect(&fd, &control).unwrap();
    let physical = fd_path(&fd, true, &control).unwrap();
    let logical = fd_path(&fd, false, &control).unwrap();
    assert!(physical.starts_with(&volume.physical_root));
    assert_eq!(captured(&logical), identity);
    assert_eq!(captured(&physical), identity);
    // On a modern split system volume, the kernel must translate the Data
    // firmlink spelling; on older unsplit systems the paths may be identical.
    if volume.physical_root == Path::new("/System/Volumes/Data") {
        assert_ne!(logical, physical);
        assert!(!logical.starts_with("/System/Volumes/Data"));
    }
}

#[test]
fn folder_identity_macos_volfs_fallback_uses_live_fsid_and_rechecks_uuid() {
    let dir = tempfile::tempdir().unwrap();
    let original = fs::canonicalize(dir.path()).unwrap();
    fs::write(original.join("witness"), b"VolFS isolated witness").unwrap();
    let cancel = IdentityCancelToken::new();
    let budget = IdentityBudget::for_platform(IdentityPlatform::MacOs);
    let control = Control {
        cancel: &cancel,
        budget: &budget,
    };
    let fd = open_path(&original, &control).unwrap();
    let (identity, volume) = inspect(&fd, &control).unwrap();
    // Exercise production's unavailable-symbol branch while still doing actual
    // native VolFS lookup and complete identity verification on the fixture.
    let found = lookup_path_with_api(&volume, &identity, &control, None).unwrap();
    assert_eq!(captured(&found), identity);
    assert_eq!(
        fs::read(found.join("witness")).unwrap(),
        b"VolFS isolated witness"
    );
    let mut uuid = identity.volume().to_vec();
    uuid[0] ^= 0x40;
    let changed = FolderIdentity::new(
        IdentityPlatform::MacOs,
        &uuid,
        identity.object(),
        identity.birth_time(),
    )
    .unwrap();
    assert!(matches!(
        lookup_path_with_api(&volume, &changed, &control, None),
        Err(Failure::Stop(IdentityResolution::VolumeMismatch))
    ));
}
