use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{ProviderKind, VfsProvider};

#[test]
fn fake_vfs_reports_virtual_provider_kind() {
    assert_eq!(FakeVfs::empty().kind(), ProviderKind::Virtual);
}
