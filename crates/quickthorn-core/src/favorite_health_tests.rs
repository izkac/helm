use crate::{
    favorite_connection_failure_cause, favorite_core_failure_cause, favorite_vfs_failure_cause,
    ConnectionAttemptFailure, CoreError,
};
use quickthorn_api::FavoriteFailureCause as Cause;
use quickthorn_vfs::VfsError;

#[test]
fn favorite_failure_contract_classifies_typed_vfs_errors_without_reading_messages() {
    let cases = [
        (
            VfsError::NotFound {
                path: "same".into(),
            },
            Some(Cause::NotFound),
        ),
        (
            VfsError::NotADirectory {
                path: "same".into(),
            },
            Some(Cause::NotAFolder),
        ),
        (
            VfsError::AccessDenied {
                path: "same".into(),
            },
            Some(Cause::AccessDenied),
        ),
        (
            VfsError::NoMount {
                path: "same".into(),
            },
            Some(Cause::VolumeUnavailable),
        ),
        (
            VfsError::AuthenticationFailed {
                host: "same".into(),
                port: 22,
            },
            Some(Cause::AuthenticationFailed),
        ),
        (
            VfsError::HostKeyUntrusted {
                host: "same".into(),
                port: 22,
                algorithm: "same".into(),
                fingerprint: "same".into(),
            },
            Some(Cause::HostKeyRejected),
        ),
        (
            VfsError::HostKeyMismatch {
                host: "same".into(),
                port: 22,
                algorithm: "same".into(),
                fingerprint: "same".into(),
            },
            Some(Cause::HostKeyRejected),
        ),
        (
            VfsError::Unsupported { op: "list" },
            Some(Cause::UnsupportedTarget),
        ),
        (
            VfsError::Io {
                message:
                    "permission denied; authentication rejected; path not found; host key rejected"
                        .into(),
            },
            Some(Cause::IoError),
        ),
        (
            VfsError::Other {
                message: "permission denied; authentication rejected".into(),
            },
            Some(Cause::IoError),
        ),
        (
            VfsError::LinkRefused {
                path: "same".into(),
            },
            Some(Cause::UnsupportedTarget),
        ),
        (
            VfsError::NotRegularFile {
                path: "same".into(),
            },
            Some(Cause::IoError),
        ),
        (
            VfsError::IsADirectory {
                path: "same".into(),
            },
            Some(Cause::IoError),
        ),
        (
            VfsError::CrossDevice {
                from: "same".into(),
                to: "same".into(),
            },
            Some(Cause::IoError),
        ),
        (
            VfsError::AlreadyExists {
                path: "same".into(),
            },
            None,
        ),
        (
            VfsError::DirectoryNotEmpty {
                path: "same".into(),
            },
            None,
        ),
        (
            VfsError::InvalidInput {
                message: "same".into(),
            },
            None,
        ),
        (
            VfsError::FastCopyFallback {
                message: "same".into(),
            },
            None,
        ),
    ];
    for (error, expected) in cases {
        assert_eq!(favorite_vfs_failure_cause(&error), expected, "{error:?}");
    }
}

#[test]
fn favorite_failure_contract_keeps_typed_connection_rejection_and_skips_non_outcomes() {
    let cases = [
        (
            ConnectionAttemptFailure::Provider("authentication rejected".into()),
            Some(Cause::IoError),
        ),
        (
            ConnectionAttemptFailure::ProviderTyped(VfsError::AuthenticationFailed {
                host: "same".into(),
                port: 22,
            }),
            Some(Cause::AuthenticationFailed),
        ),
        (
            ConnectionAttemptFailure::ProviderTyped(VfsError::AccessDenied {
                path: "same".into(),
            }),
            Some(Cause::AccessDenied),
        ),
        (
            ConnectionAttemptFailure::OsMount("authentication rejected".into()),
            Some(Cause::IoError),
        ),
        (
            ConnectionAttemptFailure::OsMountMissing {
                host: "same".into(),
                share: "same".into(),
                command: None,
            },
            Some(Cause::VolumeUnavailable),
        ),
        (ConnectionAttemptFailure::Deadline, Some(Cause::Unreachable)),
        (ConnectionAttemptFailure::Cancelled, None),
        (
            ConnectionAttemptFailure::CredentialsRequired {
                account: "same".into(),
            },
            None,
        ),
        (ConnectionAttemptFailure::NotConnected, None),
        (
            ConnectionAttemptFailure::AmbiguousMount {
                host: "same".into(),
                share: "same".into(),
                candidates: vec![],
            },
            None,
        ),
    ];
    for (error, expected) in cases {
        assert_eq!(
            favorite_connection_failure_cause(&error),
            expected,
            "{error:?}"
        );
    }
}

#[test]
fn favorite_failure_contract_classifies_missing_connections_and_keeps_generic_api_errors() {
    for error in [
        CoreError::ConnectionsIdNotFound("same".into()),
        CoreError::ConnectionsNotFound("same".into()),
    ] {
        assert_eq!(
            favorite_core_failure_cause(&error),
            Some(Cause::ConnectionMissing)
        );
    }
    assert_eq!(
        favorite_core_failure_cause(&CoreError::FolderTargetStale),
        None
    );
    for error in [
        VfsError::AccessDenied {
            path: "/same".into(),
        },
        VfsError::AuthenticationFailed {
            host: "same".into(),
            port: 22,
        },
    ] {
        let core = CoreError::Vfs(error);
        assert!(favorite_core_failure_cause(&core).is_some());
        let api = quickthorn_api::ApiError::from(core);
        assert!(matches!(api.kind, quickthorn_api::ApiErrorKind::Vfs));
        assert!(api.target.is_some());
    }
}

#[test]
fn favorite_failure_contract_real_sftp_attempt_preserves_authentication_rejection() {
    use quickthorn_platform::credentials::FakeCredentialStore;
    use quickthorn_testkit::FakeVfs;
    use quickthorn_vfs::{sftp_fixture::FixtureServer, MountTable, VPath};
    use std::{sync::Arc, time::Duration};

    let server = FixtureServer::start(&[]);
    let directory = tempfile::tempdir().expect("isolated trust");
    let known = directory.path().join("known_hosts");
    server.write_known_hosts(&known);
    let mut mounts = MountTable::new();
    let root = VPath::parse("/").expect("root");
    mounts.mount(root.clone(), Arc::new(FakeVfs::builder().dir("/").build()));
    let mut workspace = crate::Workspace::new(mounts, root.clone(), root).expect("workspace");
    workspace.set_credential_store(Arc::new(FakeCredentialStore::new()));
    workspace.set_folder_connection_options(crate::AutoReconnectOptions {
        known_hosts_path: Some(known),
        accept_new_host_key: false,
        insecure_accept_any_host_key: false,
    });
    crate::build_registry()
        .expect("registry")
        .dispatch(
            &mut workspace,
            "connections.attempt.begin",
            serde_json::json!({
                "attempt": 7193, "kind": "sftp", "host": server.addr().ip().to_string(),
                "port": server.addr().port(), "username": quickthorn_vfs::sftp_fixture::FIXTURE_USER,
                "password": "wrong-password", "store_secret": false
            }),
        )
        .expect("admit real SFTP attempt");
    workspace.settle_pending_attempts(Duration::from_secs(5));
    let terminal = workspace
        .connection_attempts()
        .terminal_attempt(7193)
        .expect("terminal");
    let error = terminal.connection.expect_err("server rejected password");
    assert!(
        matches!(
            error,
            ConnectionAttemptFailure::ProviderTyped(VfsError::AuthenticationFailed { .. })
        ),
        "typed server rejection was lost: {error:?}"
    );
    assert_eq!(
        favorite_connection_failure_cause(&error),
        Some(Cause::AuthenticationFailed)
    );
}
