use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use quickthorn_platform::folder_identity::{
    FakeFolderIdentity, FakeIdentityPlacement, FakeIdentityStep, FolderIdentity,
    FolderIdentityPort, IdentityBirthTime, IdentityBudget, IdentityCancelToken, IdentityCapture,
    IdentityError, IdentityGate, IdentityPlatform, IdentityResolution, IdentityUnsupported,
};

#[allow(clippy::expect_used)]
fn root() -> PathBuf {
    std::env::current_dir()
        .expect("native absolute fixture root")
        .join("identity-fixture")
}

#[allow(clippy::expect_used, clippy::unwrap_used)]
fn identity(platform: IdentityPlatform, volume: u8, object: u8) -> FolderIdentity {
    let (volume_len, object_len, birth) = match platform {
        IdentityPlatform::Windows => (8, 16, None),
        IdentityPlatform::MacOs => (16, 8, Some(IdentityBirthTime::new(20, 3).unwrap())),
        IdentityPlatform::Linux => (8, 8, Some(IdentityBirthTime::new(30, 4).unwrap())),
    };
    FolderIdentity::new(
        platform,
        &vec![volume; volume_len],
        &vec![object; object_len],
        birth,
    )
    .expect("valid fixture identity")
}

fn fixture() -> (FakeFolderIdentity, FolderIdentity, PathBuf) {
    let fake = FakeFolderIdentity::new();
    let id = identity(IdentityPlatform::Windows, 1, 2);
    let path = root().join("saved");
    fake.set_volume(root(), &id, true);
    fake.insert_folder(path.clone(), id.clone(), FakeIdentityPlacement::Ordinary);
    (fake, id, path)
}

#[allow(clippy::expect_used)]
fn resolve(fake: &FakeFolderIdentity, path: &Path, id: &FolderIdentity) -> IdentityResolution {
    fake.resolve(
        path,
        id,
        &IdentityBudget::for_platform(id.platform()),
        &IdentityCancelToken::new(),
    )
    .expect("configured resolution")
}

#[test]
fn folder_identity_validates_widths_and_reuse_guards() {
    for platform in [
        IdentityPlatform::Windows,
        IdentityPlatform::MacOs,
        IdentityPlatform::Linux,
    ] {
        let valid = identity(platform, 1, 2);
        assert!(FolderIdentity::new(platform, &[], valid.object(), valid.birth_time()).is_err());
        assert!(FolderIdentity::new(platform, valid.volume(), &[], valid.birth_time()).is_err());
        let wrong_guard = if valid.birth_time().is_some() {
            None
        } else {
            Some(IdentityBirthTime::new(1, 0).unwrap())
        };
        assert!(
            FolderIdentity::new(platform, valid.volume(), valid.object(), wrong_guard).is_err()
        );
    }
    assert!(IdentityBirthTime::new(1, 1_000_000_000).is_err());
}

#[test]
fn folder_identity_linux_rejects_zero_fsid_before_lookup() {
    let valid = identity(IdentityPlatform::Linux, 1, 2);
    let zero_volume = vec![0; valid.volume().len()];
    assert!(FolderIdentity::new(
        valid.platform(),
        &zero_volume,
        valid.object(),
        valid.birth_time()
    )
    .is_err());
    let mut wire = serde_json::to_value(&valid).unwrap();
    wire["volume"] = "00".repeat(zero_volume.len()).into();
    assert!(serde_json::from_value::<FolderIdentity>(wire).is_err());
    let fake = FakeFolderIdentity::new();
    assert_eq!((fake.capture_count(), fake.resolve_count()), (0, 0));
}

#[test]
fn folder_identity_serde_is_bounded_and_preserves_exact_keys() {
    for platform in [
        IdentityPlatform::Windows,
        IdentityPlatform::MacOs,
        IdentityPlatform::Linux,
    ] {
        let id = identity(platform, 0xa1, 0xb2);
        let json = serde_json::to_value(&id).unwrap();
        assert_eq!(json["volume"], "a1".repeat(id.volume().len()));
        assert_eq!(json["object"], "b2".repeat(id.object().len()));
        assert_eq!(
            serde_json::from_value::<FolderIdentity>(json.clone()).unwrap(),
            id
        );
        for replacement in ["00".repeat(17), "not hex".to_owned()] {
            let mut invalid = json.clone();
            invalid["volume"] = replacement.into();
            assert!(serde_json::from_value::<FolderIdentity>(invalid).is_err());
        }
        let mut unknown = json;
        unknown["unexpected"] = true.into();
        assert!(serde_json::from_value::<FolderIdentity>(unknown).is_err());
    }
}

#[test]
fn folder_identity_counts_only_explicit_calls_and_fails_closed_without_fixtures() {
    let fake = FakeFolderIdentity::new();
    let clone = fake.clone();
    let path = root().join("absent");
    let id = identity(IdentityPlatform::Windows, 1, 2);
    assert_eq!(fake.capture_count(), 0);
    assert_eq!(clone.resolve_count(), 0);
    let calls = [path.clone(), path.join("other")];
    for path in &calls {
        assert_eq!(
            fake.capture(path, &IdentityCancelToken::new()),
            Err(IdentityError::Unscripted)
        );
    }
    assert_eq!(clone.capture_count(), calls.len());
    assert_eq!(fake.resolve_count(), 0);
    assert_eq!(
        fake.resolve(
            &path,
            &id,
            &IdentityBudget::for_platform(id.platform()),
            &IdentityCancelToken::new()
        ),
        Err(IdentityError::Unscripted)
    );
    assert_eq!(clone.resolve_count(), 1);
}

#[test]
fn folder_identity_fake_resolves_real_rename_and_same_volume_move() {
    let (fake, id, original) = fixture();
    assert_eq!(
        fake.capture(&original, &IdentityCancelToken::new())
            .unwrap(),
        IdentityCapture::Captured(id.clone())
    );
    let destinations = [
        root().join("renamed"),
        root().join("unrelated").join("moved"),
    ];
    let mut current = original.clone();
    for destination in &destinations {
        fake.move_folder(&current, destination.clone()).unwrap();
        assert_eq!(
            resolve(&fake, &original, &id),
            IdentityResolution::Found {
                path: destination.clone()
            }
        );
        assert_eq!(
            fake.capture(&current, &IdentityCancelToken::new()),
            Err(IdentityError::Unscripted)
        );
        current = destination.clone();
    }
    assert_eq!(fake.resolve_count(), destinations.len());
    assert_eq!(fake.capture_count(), destinations.len() + 1);
}

#[test]
fn folder_identity_volume_replacement_and_unavailability_never_offer_another_root() {
    let (fake, id, path) = fixture();
    let other_root = root().with_file_name("other-spelling");
    fake.set_volume(other_root.clone(), &id, true);
    fake.insert_folder(
        other_root.join("saved"),
        id.clone(),
        FakeIdentityPlacement::Ordinary,
    );
    fake.set_volume(root(), &identity(id.platform(), 3, 4), true);
    assert_eq!(
        resolve(&fake, &path, &id),
        IdentityResolution::VolumeMismatch
    );
    fake.set_volume(root(), &id, false);
    assert_eq!(
        resolve(&fake, &path, &id),
        IdentityResolution::VolumeUnavailable
    );
    fake.set_volume(root(), &id, true);
    fake.remove_folder(&path);
    assert_eq!(
        resolve(&fake, &path, &id),
        IdentityResolution::NotFound {
            limited_coverage: false
        }
    );
    let foreign = identity(IdentityPlatform::Linux, 1, 2);
    assert_eq!(
        resolve(&fake, &path, &foreign),
        IdentityResolution::Unsupported(IdentityUnsupported::ForeignPlatform)
    );
}

#[test]
fn folder_identity_trash_internal_and_ambiguous_candidates_are_rejected() {
    let (fake, id, original) = fixture();
    for placement in [
        FakeIdentityPlacement::Trash,
        FakeIdentityPlacement::Internal,
    ] {
        let moved = root().join(format!("{placement:?}"));
        fake.move_folder(&original, moved.clone()).unwrap();
        fake.insert_folder(moved.clone(), id.clone(), placement);
        assert_eq!(resolve(&fake, &original, &id), IdentityResolution::InTrash);
        fake.move_folder(&moved, original.clone()).unwrap();
    }
    fake.insert_folder(
        original.clone(),
        id.clone(),
        FakeIdentityPlacement::Ordinary,
    );
    fake.insert_folder(
        root().join("second"),
        id.clone(),
        FakeIdentityPlacement::Ordinary,
    );
    assert_eq!(
        resolve(&fake, &original, &id),
        IdentityResolution::Ambiguous
    );
}

#[test]
fn folder_identity_lookup_freshly_verifies_candidate_and_confirmation_can_change() {
    let (fake, id, original) = fixture();
    let candidate = root().join("candidate");
    fake.move_folder(&original, candidate.clone()).unwrap();
    let changed = identity(id.platform(), 1, 9);
    fake.script_capture(
        candidate.clone(),
        FakeIdentityStep::immediate(Ok(IdentityCapture::Captured(changed.clone()))),
    );
    assert_eq!(
        resolve(&fake, &original, &id),
        IdentityResolution::Found {
            path: candidate.clone()
        }
    );
    assert_eq!(
        fake.capture(&candidate, &IdentityCancelToken::new())
            .unwrap(),
        IdentityCapture::Captured(changed.clone())
    );
    fake.insert_folder(candidate.clone(), changed, FakeIdentityPlacement::Ordinary);
    fake.script_resolve(
        original.clone(),
        FakeIdentityStep::immediate(Ok(IdentityResolution::Found { path: candidate })),
    );
    assert_eq!(
        resolve(&fake, &original, &id),
        IdentityResolution::VerificationFailed
    );
    let escape = root().join("..").join("escaped");
    fake.insert_folder(escape.clone(), id.clone(), FakeIdentityPlacement::Ordinary);
    fake.script_resolve(
        original.clone(),
        FakeIdentityStep::immediate(Ok(IdentityResolution::Found { path: escape })),
    );
    assert_eq!(
        resolve(&fake, &original, &id),
        IdentityResolution::VerificationFailed
    );
}

#[test]
fn folder_identity_scripts_preserve_typed_capture_failures_and_do_not_repeat() {
    let fake = FakeFolderIdentity::new();
    let path = root().join("scripted");
    let reasons = [
        IdentityUnsupported::FileSystem,
        IdentityUnsupported::NetworkVolume,
        IdentityUnsupported::NoVolumeKey,
        IdentityUnsupported::NoReuseGuard,
        IdentityUnsupported::NotAFolder,
        IdentityUnsupported::AccessDenied,
        IdentityUnsupported::NonLocalRoute,
        IdentityUnsupported::ForeignPlatform,
    ];
    for reason in reasons {
        fake.script_capture(
            path.clone(),
            FakeIdentityStep::immediate(Ok(IdentityCapture::Unsupported(reason))),
        );
        assert_eq!(
            fake.capture(&path, &IdentityCancelToken::new()).unwrap(),
            IdentityCapture::Unsupported(reason)
        );
    }
    let errors = [
        IdentityError::Io(std::io::ErrorKind::PermissionDenied),
        IdentityError::Io(std::io::ErrorKind::Other),
        IdentityError::Cancelled,
    ];
    for error in &errors {
        fake.script_capture(
            path.clone(),
            FakeIdentityStep::immediate(Err(error.clone())),
        );
        assert_eq!(
            fake.capture(&path, &IdentityCancelToken::new()),
            Err(error.clone())
        );
    }
    assert_eq!(
        fake.capture(&path, &IdentityCancelToken::new()),
        Err(IdentityError::Unscripted)
    );
    assert_eq!(fake.capture_count(), reasons.len() + errors.len() + 1);
}

#[test]
fn folder_identity_resolution_scripts_distinguish_all_terminal_outcomes() {
    let fake = FakeFolderIdentity::new();
    let path = root().join("scripted");
    let id = identity(IdentityPlatform::Linux, 1, 2);
    let outcomes = [
        IdentityResolution::NotFound {
            limited_coverage: true,
        },
        IdentityResolution::NotFound {
            limited_coverage: false,
        },
        IdentityResolution::InTrash,
        IdentityResolution::Ambiguous,
        IdentityResolution::VolumeMismatch,
        IdentityResolution::VolumeUnavailable,
        IdentityResolution::TimedOut,
        IdentityResolution::Cancelled,
        IdentityResolution::VerificationFailed,
        IdentityResolution::Unsupported(IdentityUnsupported::NoReuseGuard),
    ];
    for outcome in &outcomes {
        fake.script_resolve(
            path.clone(),
            FakeIdentityStep::immediate(Ok(outcome.clone())),
        );
        assert_eq!(resolve(&fake, &path, &id), *outcome);
    }
    assert_eq!(fake.resolve_count(), outcomes.len());
    assert_eq!(fake.capture_count(), 0);
}

#[test]
fn folder_identity_budget_limits_and_deterministic_timeout_are_explicit() {
    let (fake, id, path) = fixture();
    let linux = IdentityBudget::for_platform(IdentityPlatform::Linux);
    assert_eq!(
        (
            linux.max_missing_ancestors(),
            linux.max_depth(),
            linux.max_entries()
        ),
        (3, 3, 10_000)
    );
    assert_eq!(linux.timeout(), Duration::from_millis(500));
    for platform in [IdentityPlatform::Windows, IdentityPlatform::MacOs] {
        assert_eq!(
            IdentityBudget::for_platform(platform).timeout(),
            Duration::from_secs(2)
        );
    }
    let budget = IdentityBudget::with_timeout(id.platform(), Duration::from_millis(10));
    fake.script_resolve(
        path.clone(),
        FakeIdentityStep::elapsed(Ok(IdentityResolution::InTrash), budget.timeout()),
    );
    assert_eq!(
        fake.resolve(&path, &id, &budget, &IdentityCancelToken::new())
            .unwrap(),
        IdentityResolution::TimedOut
    );
    let cancelled = IdentityCancelToken::new();
    cancelled.cancel();
    assert_eq!(
        fake.resolve(
            &path,
            &id,
            &IdentityBudget::for_platform(id.platform()),
            &cancelled
        )
        .unwrap(),
        IdentityResolution::Cancelled
    );
    assert_eq!(
        fake.capture(&path, &cancelled),
        Err(IdentityError::Cancelled)
    );
}

#[test]
fn folder_identity_cooperative_gate_cancels_without_a_sleep_or_release() {
    let (fake, id, path) = fixture();
    let gate = IdentityGate::new();
    let cancel = IdentityCancelToken::new();
    fake.script_resolve(
        path.clone(),
        FakeIdentityStep::gated(Ok(IdentityResolution::InTrash), gate.clone(), true),
    );
    std::thread::scope(|scope| {
        let handle = scope.spawn(|| {
            fake.resolve(
                &path,
                &id,
                &IdentityBudget::for_platform(id.platform()),
                &cancel,
            )
        });
        gate.wait_until_entered();
        cancel.cancel();
        assert_eq!(
            handle.join().unwrap().unwrap(),
            IdentityResolution::Cancelled
        );
    });
}

#[test]
fn folder_identity_uncooperative_gate_holds_the_call_until_explicit_release() {
    let (fake, id, path) = fixture();
    let gate = IdentityGate::new();
    let cancel = IdentityCancelToken::new();
    let expected = IdentityResolution::InTrash;
    fake.script_resolve(
        path.clone(),
        FakeIdentityStep::gated(Ok(expected.clone()), gate.clone(), false),
    );
    let (tx, rx) = mpsc::channel();
    std::thread::scope(|scope| {
        let handle = scope.spawn(|| {
            let result = fake.resolve(
                &path,
                &id,
                &IdentityBudget::for_platform(id.platform()),
                &cancel,
            );
            tx.send(result).unwrap();
        });
        gate.wait_until_entered();
        cancel.cancel();
        assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
        gate.release();
        assert_eq!(rx.recv().unwrap().unwrap(), expected);
        handle.join().unwrap();
    });
}

#[test]
fn folder_identity_nested_mounts_never_count_as_the_recorded_volume() {
    let (fake, id, original) = fixture();
    let nested = root().join("nested-mount");
    fake.set_volume(nested.clone(), &id, true);
    fake.move_folder(&original, nested.join("same-identity"))
        .unwrap();
    assert_eq!(
        resolve(&fake, &original, &id),
        IdentityResolution::NotFound {
            limited_coverage: false
        }
    );
    fake.set_limited_coverage(&root(), true).unwrap();
    assert_eq!(
        resolve(&fake, &original, &id),
        IdentityResolution::NotFound {
            limited_coverage: true
        }
    );
    assert_eq!(fake.capture_count(), 0);
}

#[test]
fn folder_identity_capture_cannot_return_stale_fixtures_from_a_removed_volume() {
    let (fake, id, path) = fixture();
    fake.set_volume(root(), &id, false);
    assert_eq!(
        fake.capture(&path, &IdentityCancelToken::new()),
        Err(IdentityError::Io(std::io::ErrorKind::NotFound))
    );
    fake.set_volume(root(), &identity(id.platform(), 7, 8), true);
    assert_eq!(
        fake.capture(&path, &IdentityCancelToken::new()),
        Err(IdentityError::Unscripted)
    );
}

#[cfg(windows)]
#[test]
fn folder_identity_keeps_non_unicode_native_paths_losslessly() {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    let (fake, id, original) = fixture();
    let candidate = root().join(OsString::from_wide(&[b'x' as u16, 0xd800, b'y' as u16]));
    assert!(candidate.to_str().is_none());
    fake.move_folder(&original, candidate.clone()).unwrap();
    assert_eq!(
        resolve(&fake, &original, &id),
        IdentityResolution::Found {
            path: candidate.clone()
        }
    );
    assert_eq!(
        fake.capture(&candidate, &IdentityCancelToken::new())
            .unwrap(),
        IdentityCapture::Captured(id)
    );
}
