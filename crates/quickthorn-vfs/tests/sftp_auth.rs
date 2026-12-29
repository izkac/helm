//! Key-file and SSH-agent sign-in against the embedded fixture
//! (`sftp-key-agent-sign-in`; UX review 2026-11-19, NW10).

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use quickthorn_vfs::sftp_fixture::{
    FixtureAgent, FixtureNode, FixtureServer, FIXTURE_KEY_PASSPHRASE, FIXTURE_USER,
};
use quickthorn_vfs::{
    sftp_key_needs_passphrase, SftpAuth, SftpConnectOptions, SftpProvider, VPath, VfsError,
    VfsProvider,
};
use russh::keys::{Algorithm, PrivateKey};

fn connect(server: &FixtureServer, auth: SftpAuth) -> quickthorn_vfs::Result<SftpProvider> {
    SftpProvider::connect(SftpConnectOptions {
        host: server.addr().ip().to_string(),
        port: server.addr().port(),
        username: FIXTURE_USER.to_owned(),
        auth,
        remote_root: "/".to_owned(),
        insecure_accept_any_host_key: true,
        accept_new_host_key: false,
        known_hosts_path: None,
    })
}

fn server() -> FixtureServer {
    FixtureServer::start(&[("hello.txt", FixtureNode::File(b"hi"))])
}

/// Signing in is only proven by using the session.
fn assert_lists_hello(provider: &SftpProvider) {
    let meta = provider
        .metadata(&VPath::parse("/hello.txt").expect("vpath"))
        .expect("stat over the signed-in session");
    assert_eq!(meta.size, 2);
}

#[test]
fn key_file_signs_in_without_a_password() {
    let server = server();
    let provider = connect(
        &server,
        SftpAuth::KeyFile {
            path: server.client_key_path(),
            passphrase: None,
        },
    )
    .expect("key sign-in");
    assert_lists_hello(&provider);
}

#[test]
fn encrypted_key_needs_the_right_passphrase() {
    let server = server();
    let path = server.encrypted_client_key_path();
    assert!(sftp_key_needs_passphrase(&path).expect("readable key"));
    assert!(!sftp_key_needs_passphrase(&server.client_key_path()).expect("readable key"));

    for wrong in [None, Some("not the passphrase".to_owned())] {
        let err = connect(
            &server,
            SftpAuth::KeyFile {
                path: path.clone(),
                passphrase: wrong,
            },
        )
        .err()
        .expect("must not sign in");
        assert!(
            matches!(err, VfsError::AuthenticationFailed { .. }),
            "{err:?}"
        );
    }

    let provider = connect(
        &server,
        SftpAuth::KeyFile {
            path,
            passphrase: Some(FIXTURE_KEY_PASSPHRASE.to_owned()),
        },
    )
    .expect("passphrase sign-in");
    assert_lists_hello(&provider);
}

#[test]
fn unreadable_key_file_is_invalid_input_naming_the_path() {
    let server = server();
    let missing = server.root_path().join("no-such-key");
    let err = connect(
        &server,
        SftpAuth::KeyFile {
            path: missing.clone(),
            passphrase: None,
        },
    )
    .err()
    .expect("missing key");
    assert!(
        matches!(&err, VfsError::InvalidInput { message } if message.contains("no-such-key")),
        "{err:?}"
    );
    // A file that is not a key (the served hello.txt) is refused the same way.
    assert!(matches!(
        sftp_key_needs_passphrase(&server.root_path().join("hello.txt")),
        Err(VfsError::InvalidInput { .. })
    ));
}

#[test]
fn a_key_the_server_does_not_know_is_refused() {
    let server = server();
    let other = FixtureServer::start(&[]);
    let err = connect(
        &server,
        SftpAuth::KeyFile {
            path: other.client_key_path(),
            passphrase: None,
        },
    )
    .err()
    .expect("foreign key");
    assert!(
        matches!(err, VfsError::AuthenticationFailed { .. }),
        "{err:?}"
    );
}

#[test]
fn agent_signs_in_and_survives_a_reconnect() {
    let server = server();
    let agent = server.start_agent();
    let provider = connect(
        &server,
        SftpAuth::Agent {
            socket: Some(agent.socket().to_path_buf()),
        },
    )
    .expect("agent sign-in");
    assert_lists_hello(&provider);

    // Reconnect signs in through the agent again.
    server.disconnect_clients();
    assert_lists_hello(&provider);
}

#[test]
fn agent_without_an_accepted_key_is_refused() {
    let server = server();
    let stranger = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).expect("key");
    let agent = FixtureAgent::start(&stranger);
    let err = connect(
        &server,
        SftpAuth::Agent {
            socket: Some(agent.socket().to_path_buf()),
        },
    )
    .err()
    .expect("agent holds no accepted key");
    assert!(
        matches!(err, VfsError::AuthenticationFailed { .. }),
        "{err:?}"
    );
}
