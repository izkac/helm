#![allow(clippy::expect_used)]

use std::sync::Arc;

use quickthorn_vfs::{
    ArchiveKind, Capabilities, LocalProvider, MountTable, ProviderKind, SevenZArchiveProvider,
    TarArchiveProvider, VPath, VfsProvider, ZipArchiveProvider,
};

struct UnclassifiedProvider;

impl VfsProvider for UnclassifiedProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }
}

fn path(value: &str) -> VPath {
    VPath::parse(value).expect("valid test path")
}

#[test]
fn provider_kind_default_and_production_overrides_are_typed() {
    let parent: Arc<dyn VfsProvider + Send + Sync> = Arc::new(UnclassifiedProvider);
    let archive_path = path("/fixture.archive");

    assert_eq!(UnclassifiedProvider.kind(), ProviderKind::Unknown);
    assert_eq!(LocalProvider::new("/".into()).kind(), ProviderKind::Local);
    assert_eq!(
        ZipArchiveProvider::new(Arc::clone(&parent), archive_path.clone()).kind(),
        ProviderKind::Archive
    );
    assert_eq!(
        TarArchiveProvider::new(Arc::clone(&parent), archive_path.clone(), ArchiveKind::Tar,)
            .kind(),
        ProviderKind::Archive
    );
    assert_eq!(
        SevenZArchiveProvider::new(parent, archive_path).kind(),
        ProviderKind::Archive
    );
}

#[test]
fn mount_table_kind_uses_the_same_longest_segment_prefix_and_unknown_fallback() {
    struct KindProvider(ProviderKind);
    impl VfsProvider for KindProvider {
        fn kind(&self) -> ProviderKind {
            self.0
        }

        fn capabilities(&self) -> Capabilities {
            Capabilities::default()
        }
    }

    let mut mounts = MountTable::new();
    mounts.mount(path("/"), Arc::new(KindProvider(ProviderKind::Local)));
    mounts.mount(
        path("/mnt/archive"),
        Arc::new(KindProvider(ProviderKind::Archive)),
    );
    mounts.mount(
        path("/mnt/archive/remote"),
        Arc::new(KindProvider(ProviderKind::Sftp)),
    );

    assert_eq!(
        mounts.provider_kind(&path("/ordinary")),
        ProviderKind::Local
    );
    assert_eq!(
        mounts.provider_kind(&path("/mnt/archive/photo.jpg")),
        ProviderKind::Archive
    );
    assert_eq!(
        mounts.provider_kind(&path("/mnt/archive/remote/home/file")),
        ProviderKind::Sftp
    );
    assert_eq!(
        mounts.provider_kind(&path("/mnt/archived-not-a-segment-match")),
        ProviderKind::Local
    );
    assert_eq!(
        MountTable::new().provider_kind(&path("/unmounted")),
        ProviderKind::Unknown
    );
}
