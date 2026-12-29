use super::*;

#[test]
fn favorite_failure_contract_preserves_sftp_permission_status() {
    fn status(code: StatusCode) -> russh_sftp::client::error::Error {
        russh_sftp::client::error::Error::Status(russh_sftp::protocol::Status {
            id: 1,
            status_code: code,
            error_message: "same".into(),
            language_tag: String::new(),
        })
    }
    let path = VPath::parse("/folder").expect("path");
    let denied = SftpProvider::map_sftp_err(status(StatusCode::PermissionDenied), &path);
    let generic = SftpProvider::map_sftp_err(status(StatusCode::Failure), &path);
    assert!(matches!(generic, VfsError::Io { .. }));
    assert_eq!(
        denied,
        VfsError::AccessDenied {
            path: path.display()
        }
    );
}
