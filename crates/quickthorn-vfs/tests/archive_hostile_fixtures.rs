#![allow(
    clippy::expect_used,
    reason = "Fixture setup errors should identify the failing test step."
)]

use std::sync::Arc;

use quickthorn_testkit::archive_fixtures::{hostile_archive, HostileArchiveCase, PAYLOAD};
use quickthorn_testkit::FakeVfsBuilder;
use quickthorn_vfs::{
    verify_archive, ArchiveKind, ArchiveVerifyError, ArchiveVerifyFailure, ListOptions,
    SevenZArchiveProvider, TarArchiveProvider, VPath, VfsError, VfsProvider, ZipArchiveProvider,
};

const FORMATS: [ArchiveKind; 3] = [ArchiveKind::Zip, ArchiveKind::Tar, ArchiveKind::SevenZ];

struct Fixture {
    parent: Arc<dyn VfsProvider + Send + Sync>,
    path: VPath,
    kind: ArchiveKind,
}

impl Fixture {
    fn new(kind: ArchiveKind, case: HostileArchiveCase) -> Self {
        let bytes = hostile_archive(kind, case).expect("build hostile archive");
        let filename = "/hostile.archive";
        let parent = Arc::new(
            FakeVfsBuilder::new()
                .file_with_content(filename, bytes)
                .build(),
        );
        Self {
            parent,
            path: vp(filename),
            kind,
        }
    }

    fn mounted(&self) -> Box<dyn VfsProvider> {
        let parent = Arc::clone(&self.parent);
        let path = self.path.clone();
        match self.kind {
            ArchiveKind::Zip => Box::new(ZipArchiveProvider::new(parent, path)),
            ArchiveKind::Tar => Box::new(TarArchiveProvider::new(parent, path, self.kind)),
            ArchiveKind::SevenZ => Box::new(SevenZArchiveProvider::new(parent, path)),
            _ => unreachable!("hostile fixture format"),
        }
    }

    fn verify(
        &self,
        results: &mut Vec<(String, Result<(), ArchiveVerifyFailure>)>,
    ) -> Result<(), ArchiveVerifyError> {
        verify_archive(
            self.parent.as_ref(),
            &self.path,
            self.kind,
            &|| false,
            &mut |_| {},
            &mut |name, status| results.push((name.to_owned(), status)),
        )
    }
}

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("fixture VPath")
}

#[test]
fn unusual_member_names_are_preserved_by_verification_and_stay_inside_the_mount() {
    use HostileArchiveCase::{Absolute, Backslash, DriveQualified, ParentTraversal};
    for kind in FORMATS {
        for case in [ParentTraversal, Absolute, DriveQualified, Backslash] {
            let fixture = Fixture::new(kind, case);
            check_path_fixture(&fixture, case);
        }
    }
}

fn check_path_fixture(fixture: &Fixture, case: HostileArchiveCase) {
    let provider = fixture.mounted();
    let entries = provider
        .list(&VPath::root(), ListOptions::default())
        .and_then(|entries| entries.collect::<quickthorn_vfs::Result<Vec<_>>>())
        .expect("list virtual archive root");
    let target = case.member_name().replace('\\', "/");
    let mut verified = Vec::new();
    fixture.verify(&mut verified).expect("well-formed archive");
    assert_eq!(
        verified,
        [(case.member_name().to_owned(), Ok(()))],
        "{:?}",
        fixture.kind
    );

    if case == HostileArchiveCase::Backslash {
        assert!(entries.iter().any(|entry| entry.name.display() == "dir"));
        let mut handle = provider
            .read(&vp(&format!("/{target}")))
            .expect("nested member");
        assert_eq!(handle.read_to_end().expect("member payload"), PAYLOAD);
    } else {
        let leaf = target.rsplit('/').next().expect("fixture basename");
        assert!(matches!(
            provider.read(&vp(&format!("/{leaf}"))),
            Err(VfsError::NotFound { .. })
        ));
        assert!(matches!(
            fixture.parent.read(&vp(&format!("/{leaf}"))),
            Err(VfsError::NotFound { .. })
        ));
    }
}

#[test]
fn truncated_archives_have_typed_failures() {
    for kind in FORMATS {
        check_damage(kind, HostileArchiveCase::Truncated);
    }
}

#[test]
fn damaged_checksums_or_streams_have_typed_failures() {
    for kind in FORMATS {
        check_damage(kind, HostileArchiveCase::Corrupt);
    }
}

fn check_damage(kind: ArchiveKind, case: HostileArchiveCase) {
    let fixture = Fixture::new(kind, case);
    let provider = fixture.mounted();
    let list = provider
        .list(&VPath::root(), ListOptions::default())
        .and_then(|entries| entries.collect::<quickthorn_vfs::Result<Vec<_>>>());
    if case == HostileArchiveCase::Corrupt && kind != ArchiveKind::Tar {
        assert!(
            list.is_ok(),
            "metadata remains readable for {kind:?}: {list:?}"
        );
    } else {
        assert!(
            matches!(
                list,
                Err(VfsError::InvalidInput { .. } | VfsError::Io { .. })
            ),
            "{kind:?} {case:?}: {list:?}"
        );
    }
    let read = provider
        .read(&vp(&format!("/{}", case.member_name())))
        .and_then(|mut handle| handle.read_to_end());
    assert!(
        matches!(
            read,
            Err(VfsError::InvalidInput { .. } | VfsError::Io { .. })
        ),
        "{kind:?} {case:?}: {read:?}"
    );

    let mut results = Vec::new();
    let container = fixture.verify(&mut results);
    assert!(
        matches!(
            container,
            Err(ArchiveVerifyError::Failure(ArchiveVerifyFailure::Corrupt(
                _
            )))
        ) || matches!(results.as_slice(), [(name, Err(ArchiveVerifyFailure::Corrupt(_)))] if name == case.member_name()),
        "{kind:?} {case:?}: {container:?}, {results:?}"
    );
}
