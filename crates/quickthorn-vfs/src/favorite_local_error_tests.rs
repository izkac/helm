use super::*;

#[test]
fn favorite_failure_contract_preserves_native_permission_kind() {
    let path = VPath::parse("/folder").expect("path");
    let denied = map_io_error(
        &io::Error::new(io::ErrorKind::PermissionDenied, "same"),
        &path,
    );
    let generic = map_io_error(&io::Error::other("same"), &path);
    assert!(matches!(generic, VfsError::Io { .. }));
    assert_eq!(
        denied,
        VfsError::AccessDenied {
            path: path.display()
        }
    );
}
