//! File handoffs need a pure mapping, separate from worker path validation.
#![allow(clippy::expect_used, clippy::unwrap_used)]
use quickthorn_vfs::{LocalProvider, MountTable, MountedProvider, VPath, VfsName, VfsProvider};
use std::sync::Arc;

#[test]
fn file_handoff_projection_routes_exact_paths_without_requiring_existence() {
    let root = tempfile::tempdir().unwrap();
    let provider = Arc::new(LocalProvider::new(root.path().to_path_buf()));
    let mut table = MountTable::new();
    table.mount(VPath::parse("/mounted").unwrap(), provider);
    let router = MountedProvider::new(table);
    let projected = router
        .project_os_path(&VPath::parse("/mounted/missing/exact name.txt").unwrap())
        .unwrap();
    assert_eq!(
        VPath::from_os_path(&projected).unwrap(),
        VPath::from_os_path(&root.path().join("missing/exact name.txt")).unwrap()
    );
    assert!(!projected.exists());
}

#[test]
fn file_handoff_projection_rejects_non_normal_segments_and_relative_roots() {
    let root = tempfile::tempdir().unwrap();
    let provider = LocalProvider::new(root.path().to_path_buf());
    for name in ["..", ".", "", "/absolute", "with/slash", "bad\0name"] {
        assert!(
            provider
                .project_os_path(&VPath::from_segments(vec![VfsName::from(name)]))
                .is_err(),
            "{name:?}"
        );
    }
    let relative = LocalProvider::new(std::path::PathBuf::from("relative"));
    assert!(relative
        .project_os_path(&VPath::parse("/file").unwrap())
        .is_err());
}

#[cfg(unix)]
#[test]
fn file_handoff_projection_preserves_native_non_utf8_bytes() {
    use std::os::unix::ffi::OsStringExt;
    let root = tempfile::tempdir().unwrap();
    let provider = LocalProvider::new(root.path().to_path_buf());
    let raw = std::ffi::OsString::from_vec(b"exact\xff".to_vec());
    let path = VPath::from_segments(vec![VfsName::from(raw.clone())]);
    assert_eq!(
        provider.project_os_path(&path).unwrap(),
        root.path().join(raw)
    );
}
