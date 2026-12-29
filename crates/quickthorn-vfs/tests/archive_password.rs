use std::collections::HashSet;

use quickthorn_vfs::{
    ArchiveEncryptionMethod, ArchiveKey, ArchivePassword, ArchivePasswordScope, VPath, VfsError,
};

#[test]
fn password_formatting_is_redacted() {
    let fixture = "archive-password-fixture-\u{1f512}";
    let password = ArchivePassword::new(fixture.to_owned());

    assert_eq!(password.expose_secret(), fixture);
    assert_eq!(format!("{password}"), "[REDACTED]");
    assert_eq!(format!("{password:?}"), "[REDACTED]");
    assert_eq!(format!("{password:#?}"), "[REDACTED]");
}

#[test]
fn archive_key_distinguishes_outer_paths_and_file_versions() {
    let key = ArchiveKey {
        path: VPath::parse("/work/outer.zip/folder/inner.7z").expect("absolute archive path"),
        size: 2_048,
        mtime: Some(1_700_000_000),
    };
    let other_outer = ArchiveKey {
        path: VPath::parse("/work/other.zip/folder/inner.7z").expect("absolute archive path"),
        ..key.clone()
    };
    let other_size = ArchiveKey {
        size: key.size + 1,
        ..key.clone()
    };
    let other_mtime = ArchiveKey {
        mtime: key.mtime.map(|mtime| mtime + 1),
        ..key.clone()
    };
    let unknown_mtime = ArchiveKey {
        mtime: None,
        ..key.clone()
    };

    let distinct = [
        key.clone(),
        other_outer,
        other_size,
        other_mtime,
        unknown_mtime,
    ];
    let keys: HashSet<_> = distinct.iter().cloned().chain([key]).collect();
    assert_eq!(keys.len(), distinct.len());
}

#[test]
fn password_errors_display_the_archive_and_encryption_details() {
    let archive = VPath::parse("/work/outer.zip/folder/inner.7z").expect("absolute archive path");
    for (scope, method, scope_label, method_label) in [
        (
            ArchivePasswordScope::Headers,
            ArchiveEncryptionMethod::SevenZAes,
            "headers",
            "7z AES",
        ),
        (
            ArchivePasswordScope::Members,
            ArchiveEncryptionMethod::ZipAes,
            "members",
            "WinZip AES",
        ),
        (
            ArchivePasswordScope::Members,
            ArchiveEncryptionMethod::ZipCrypto,
            "members",
            "ZipCrypto",
        ),
    ] {
        let expected = format!("Password required for {archive} ({method_label}, {scope_label})");
        let required = VfsError::ArchivePasswordRequired {
            archive: archive.clone(),
            scope,
            method,
        };
        assert_eq!(required.to_string(), expected);
    }
    assert_eq!(
        VfsError::ArchivePasswordRejected {
            archive: archive.clone(),
            method: ArchiveEncryptionMethod::ZipAes,
        }
        .to_string(),
        format!("Password rejected for {archive}")
    );
    assert_eq!(
        VfsError::ArchiveEncryptionUnsupported {
            method: "PKWARE strong encryption"
        }
        .to_string(),
        "Unsupported archive encryption: PKWARE strong encryption"
    );
}
