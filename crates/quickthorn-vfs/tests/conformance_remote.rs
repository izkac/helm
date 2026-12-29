use quickthorn_testkit::{
    conformance::{
        self, CaseSensitivity, Expectations, ProviderInstance, ProviderUnderTest,
        RenameOverExisting,
    },
    remote_fixture::{Protocol::*, Server},
};
use quickthorn_vfs::{RemoteProtocol, RemoteProvider, VPath, VfsError, VfsProvider};

#[allow(clippy::expect_used)] // Test-only factory must supply a live loopback provider.
fn suite(protocol: quickthorn_testkit::remote_fixture::Protocol) {
    let provider = ProviderUnderTest::new(
        "remote",
        Expectations {
            case_sensitivity: CaseSensitivity::Sensitive,
            rename_over_existing: RenameOverExisting::Refuse,
            reserved_names: vec![],
            max_path_len: None,
        },
        move || {
            let server = Server::start(protocol);
            let provider =
                RemoteProvider::connect(server.options()).expect("connect loopback server");
            ProviderInstance::owning(Box::new(provider), server)
        },
    );
    let report = conformance::run(&provider);
    let caps = quickthorn_vfs::Capabilities {
        list: true,
        metadata: true,
        read: true,
        write: true,
        mkdir: true,
        delete: true,
        rename: true,
        ..Default::default()
    };
    let skipped = conformance::cases()
        .iter()
        .filter(|case| case.requires().iter().any(|c| !c.is_set(&caps)))
        .map(|case| case.name())
        .collect::<Vec<_>>();
    report.assert_conformant_with_skips(&skipped);
}

#[test]
fn ftps_conformance() {
    suite(Explicit)
}
#[test]
fn webdav_conformance() {
    suite(Https)
}

#[test]
fn ftp_requires_tls_before_login() {
    let server = Server::start(Plain);
    let mut options = server.options();
    options.protocol = RemoteProtocol::Ftps;
    assert!(matches!(
        RemoteProvider::connect(options),
        Err(VfsError::Tls { .. })
    ));
    assert_eq!(server.logins(), 0);
}

#[test]
fn ftp_and_webdav_resume_and_reject_untrusted_certificates() {
    for protocol in [Implicit, Explicit, Plain, Https, Http] {
        let server = Server::start(protocol);
        server.seed("/a b#", b"0123456789");
        if !matches!(protocol, Plain | Http) {
            let mut options = server.options();
            options.trusted_cert = None;
            assert!(RemoteProvider::connect(options).is_err());
            assert_eq!(server.logins(), 0);
        }
        let p = RemoteProvider::connect(server.options()).unwrap();
        let path = VPath::parse("/a b#").unwrap();
        assert_eq!(
            p.read_from(&path, 3).unwrap().read_to_end().unwrap(),
            b"3456789"
        );
        assert_eq!(p.read(&path).unwrap().read_to_end().unwrap(), b"0123456789");
    }
}

#[test]
fn ftp_listing_requires_a_directory() {
    let server = Server::start(Plain);
    server.seed("/a", b"");
    let provider = RemoteProvider::connect(server.options()).expect("connect loopback server");
    assert!(matches!(
        provider.list(&VPath::parse("/a").unwrap(), Default::default()),
        Err(VfsError::NotADirectory { .. })
    ));
    assert!(matches!(
        provider.list(&VPath::parse("/missing").unwrap(), Default::default()),
        Err(VfsError::NotFound { .. })
    ));
}
#[test]
fn ftp_early_data_tls_conformance() {
    suite(Implicit)
}
#[test]
fn ftp_plain_conformance() {
    suite(Plain)
}
#[test]
fn webdav_http_collection_slash_conformance() {
    suite(Http)
}
