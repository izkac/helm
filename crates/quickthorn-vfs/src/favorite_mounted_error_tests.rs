use super::*;

#[test]
fn favorite_failure_contract_preserves_logical_path_on_strict_mount() {
    let logical = VPath::parse("/mounted/private").expect("logical path");
    assert_eq!(
        strict_error_at(
            VfsError::AccessDenied {
                path: "/private".into()
            },
            &logical
        ),
        VfsError::AccessDenied {
            path: logical.display()
        }
    );
}
