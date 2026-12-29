use std::fs;

use quickthorn_platform::dir_link::{
    create_dir_link, is_dir_link, read_dir_link, remove_dir_link, DirLinkError,
};

#[test]
fn t3_1_dir_link_create_read_remove_preserves_target_and_refuses_real_dirs() {
    let temp = tempfile::tempdir().expect("tempdir");
    let target = temp.path().join("managed-target");
    let link = temp.path().join("repo-target-link");
    fs::create_dir(&target).expect("create target");
    let payload = target.join("artifact.txt");
    fs::write(&payload, b"important build data").expect("write payload");

    assert!(!is_dir_link(&target).expect("target is not link"));
    assert!(!is_dir_link(&link).expect("missing path is not link"));

    // Create directory link (NTFS junction on Windows, symlink on Unix) without admin privileges.
    create_dir_link(&link, &target).expect("create_dir_link");
    assert!(is_dir_link(&link).expect("link is detected"));
    assert_eq!(
        fs::read(link.join("artifact.txt")).expect("read through link"),
        b"important build data"
    );

    let resolved = read_dir_link(&link).expect("read_dir_link");
    assert!(
        resolved.ends_with("managed-target"),
        "expected link target to end with managed-target, got {resolved:?}"
    );

    // Refuses creating over an existing path.
    let exists_err = create_dir_link(&link, &target).expect_err("existing link must fail");
    assert!(matches!(exists_err, DirLinkError::LinkAlreadyExists { .. }));

    // Refuses removing a real directory (never deletes user data).
    let real_dir_err = remove_dir_link(&target).expect_err("real dir must be refused");
    assert!(matches!(real_dir_err, DirLinkError::NotADirLink { .. }));
    assert!(payload.exists(), "target file must survive refused remove");

    // Removing the link removes ONLY the link and leaves the target intact.
    remove_dir_link(&link).expect("remove_dir_link");
    assert!(!link.exists(), "link must be removed");
    assert!(!is_dir_link(&link).expect("removed link is not link"));
    assert!(
        payload.exists(),
        "removing link must never delete target contents"
    );
    assert_eq!(
        fs::read(&payload).expect("payload"),
        b"important build data"
    );
}
