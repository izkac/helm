use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{DeleteMode, ListOptions, RenameOptions, VPath, VfsProvider};

#[test]
fn fake_identity_survives_rename_and_rejects_a_same_name_replacement() {
    let vfs = FakeVfs::builder()
        .file_with_content("/before", b"same".to_vec())
        .file_with_content("/other", b"same".to_vec())
        .build();
    let before = VPath::parse("/before").expect("path");
    let after = VPath::parse("/after").expect("path");
    let other = VPath::parse("/other").expect("path");
    let identity = vfs
        .metadata(&before)
        .expect("metadata")
        .object_identity
        .expect("identity");
    let listed = vfs
        .list(&VPath::parse("/").expect("root"), ListOptions::default())
        .expect("list")
        .map(|entry| entry.expect("entry"))
        .find(|entry| entry.name.display() == "before")
        .expect("source listed");
    assert_eq!(listed.metadata.object_identity, Some(identity));
    vfs.rename(&before, &after, RenameOptions::default())
        .expect("rename");
    assert_eq!(
        vfs.metadata(&after)
            .expect("renamed metadata")
            .object_identity,
        Some(identity)
    );
    vfs.delete(&after, DeleteMode::Single)
        .expect("remove renamed object");
    vfs.rename(&other, &after, RenameOptions::default())
        .expect("replace");
    assert_ne!(
        vfs.metadata(&after)
            .expect("replacement metadata")
            .object_identity,
        Some(identity)
    );
}
