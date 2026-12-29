//! Public discovery exports stay reachable through `quickthorn_platform::discovery`.

use std::time::Duration;

use quickthorn_platform::discovery::{
    DiscoveryProbe, FakeDiscovery, LanDiscoveryProbe, MdnsDiscoveryProbe, WsDiscoveryProbe,
    SERVICE_TYPE_AFP, SERVICE_TYPE_DEVICE_INFO, SERVICE_TYPE_FTP, SERVICE_TYPE_NFS,
    SERVICE_TYPE_SFTP_SSH, SERVICE_TYPE_SMB, SERVICE_TYPE_WEBDAV, SERVICE_TYPE_WEBDAVS,
};

#[test]
fn discovery_exports_are_injectable() {
    let fake: Box<dyn DiscoveryProbe> = Box::new(FakeDiscovery::new());
    let snapshot = fake.browse(Duration::from_millis(1));
    assert!(snapshot.services.is_empty());
    assert!(snapshot.errors.is_empty());

    let _native: Box<dyn DiscoveryProbe> = Box::new(MdnsDiscoveryProbe::new());
    let _ws: Box<dyn DiscoveryProbe> = Box::new(WsDiscoveryProbe::new());
    let _lan: Box<dyn DiscoveryProbe> = Box::new(LanDiscoveryProbe::new());
    assert!(SERVICE_TYPE_SMB.ends_with("._tcp.local."));
    assert!(SERVICE_TYPE_SFTP_SSH.ends_with("._tcp.local."));
    assert!(SERVICE_TYPE_AFP.ends_with("._tcp.local."));
    assert!(SERVICE_TYPE_NFS.ends_with("._tcp.local."));
    assert!(SERVICE_TYPE_WEBDAV.ends_with("._tcp.local."));
    assert!(SERVICE_TYPE_WEBDAVS.ends_with("._tcp.local."));
    assert!(SERVICE_TYPE_FTP.ends_with("._tcp.local."));
    assert!(SERVICE_TYPE_DEVICE_INFO.ends_with("._tcp.local."));
}
