//! Native spelling used by relocation confirmation must round-trip exactly.
// Native macOS acceptance is explicitly waived, never executed or passed.
#![cfg(any(windows, target_os = "linux"))]
#![allow(clippy::unwrap_used, clippy::panic)]

use quickthorn_platform::folder_identity::{
    FolderIdentityPort, IdentityBudget, IdentityCancelToken, IdentityCapture, IdentityPlatform,
    IdentityResolution, OsFolderIdentity,
};
use std::fs;

#[test]
fn relocation_confirmation_resolves_existing_candidate_with_exact_native_spelling() {
    let fixture = tempfile::tempdir().unwrap();
    let original = fixture.path().join("original");
    let candidate = fixture.path().join("candidate");
    fs::create_dir(&original).unwrap();
    fs::write(original.join("witness"), b"same physical folder").unwrap();
    let identity = match OsFolderIdentity
        .capture(&original, &IdentityCancelToken::new())
        .unwrap()
    {
        IdentityCapture::Captured(identity) => identity,
        other => panic!("supported native fixture required: {other:?}"),
    };
    fs::rename(&original, &candidate).unwrap();
    let platform = if cfg!(windows) {
        IdentityPlatform::Windows
    } else {
        IdentityPlatform::Linux
    };
    // Lookup starts at the missing original; confirmation starts at the
    // already existing candidate. Both must preserve exact native spelling.
    for recorded in [&original, &candidate] {
        let result = OsFolderIdentity
            .resolve(
                recorded,
                &identity,
                &IdentityBudget::for_platform(platform),
                &IdentityCancelToken::new(),
            )
            .unwrap();
        let IdentityResolution::Found { path } = result else {
            panic!("native identity should still resolve: {result:?}")
        };
        // Path equality normalizes a trailing separator and would hide the
        // raw-spelling mismatch rejected by core confirmation's safety check.
        assert_eq!(path.as_os_str(), candidate.as_os_str());
    }
    assert!(matches!(
        OsFolderIdentity.capture(&candidate, &IdentityCancelToken::new()).unwrap(),
        IdentityCapture::Captured(current) if current == identity
    ));
    assert_eq!(
        fs::read(candidate.join("witness")).unwrap(),
        b"same physical folder"
    );
}
