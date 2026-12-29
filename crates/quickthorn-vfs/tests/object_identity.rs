use quickthorn_vfs::{ListOptions, LocalProvider, RenameOptions, VPath, VfsProvider};

#[test]
fn local_identity_survives_rename_and_rejects_a_same_name_replacement() {
    let dir = tempfile::tempdir().expect("fixture");
    std::fs::write(dir.path().join("before"), b"same").expect("source");
    std::fs::write(dir.path().join("other"), b"same").expect("replacement");
    let provider = LocalProvider::new(dir.path().to_path_buf());
    let before = VPath::parse("/before").expect("path");
    let after = VPath::parse("/after").expect("path");
    let other = VPath::parse("/other").expect("path");
    let identity = provider
        .metadata(&before)
        .expect("metadata")
        .object_identity;
    #[cfg(unix)]
    assert_eq!(
        identity.is_some(),
        std::fs::symlink_metadata(dir.path().join("before"))
            .expect("native metadata")
            .created()
            .ok()
            .and_then(|birth| birth.duration_since(std::time::UNIX_EPOCH).ok())
            .is_some(),
        "a supported filesystem must publish identity, not silently opt out"
    );
    // Unsupported platforms/filesystems must fail closed. Linux's native CLI
    // rename regression separately requires usable identity on the CI fixture.
    if identity.is_none() {
        return;
    }
    let listed = provider
        .list(&VPath::parse("/").expect("root"), ListOptions::default())
        .expect("list")
        .map(|entry| entry.expect("entry"))
        .find(|entry| entry.name.display() == "before")
        .expect("source listed");
    assert_eq!(listed.metadata.object_identity, identity);
    provider
        .rename(&before, &after, RenameOptions::default())
        .expect("rename");
    assert_eq!(
        provider
            .metadata(&after)
            .expect("renamed metadata")
            .object_identity,
        identity
    );
    std::fs::remove_file(dir.path().join("after")).expect("remove renamed object");
    provider
        .rename(&other, &after, RenameOptions::default())
        .expect("replace");
    assert_ne!(
        provider
            .metadata(&after)
            .expect("replacement metadata")
            .object_identity,
        identity
    );
}
