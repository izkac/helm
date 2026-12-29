use crate::{sftp_fixture::FixtureServer, SftpConnectOptions, SftpProvider, VfsError};

#[test]
fn favorite_failure_contract_preserves_explicit_authentication_rejection() {
    let fixture = FixtureServer::start(&[]);
    let result = SftpProvider::connect(SftpConnectOptions {
        host: fixture.addr().ip().to_string(),
        port: fixture.addr().port(),
        username: crate::sftp_fixture::FIXTURE_USER.into(),
        auth: crate::SftpAuth::Password("wrong-password".into()),
        remote_root: "/".into(),
        insecure_accept_any_host_key: true,
        accept_new_host_key: false,
        known_hosts_path: None,
    });
    let error = match result {
        Ok(_) => panic!("fixture must reject the password"),
        Err(error) => error,
    };
    assert_eq!(
        error,
        VfsError::AuthenticationFailed {
            host: fixture.addr().ip().to_string(),
            port: fixture.addr().port(),
        }
    );
}
