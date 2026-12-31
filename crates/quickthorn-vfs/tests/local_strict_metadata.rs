//! Project places require strict node metadata, without ordinary target hints.
#![allow(clippy::expect_used)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use quickthorn_vfs::{
    Capabilities, FileType, LocalProvider, MountTable, MountedProvider, TargetKind, VPath,
    VfsError, VfsProvider,
};

fn path(text: &str) -> VPath {
    VPath::parse(text).expect("fixture path")
}

#[test]
fn project_places_strict_metadata_preserves_regular_node_fields() {
    let root = tempfile::tempdir().expect("owned root");
    std::fs::write(root.path().join(".config"), b"version = 1\n").expect("file fixture");
    std::fs::create_dir(root.path().join("folder")).expect("directory fixture");
    let local = LocalProvider::new(root.path().to_owned());
    assert!(local.capabilities().metadata_no_follow);
    for text in ["/.config", "/folder", "/"] {
        let ordinary = local.metadata(&path(text)).expect("ordinary node metadata");
        let strict = local
            .metadata_no_follow(&path(text))
            .expect("strict node metadata");
        assert_eq!(strict, ordinary);
    }
    assert_eq!(
        local.metadata_no_follow(&path("/missing")),
        Err(VfsError::NotFound {
            path: "/missing".into()
        })
    );
}

#[cfg(any(unix, windows))]
#[test]
fn project_places_strict_metadata_reports_links_without_target_hints() {
    let root = tempfile::tempdir().expect("owned root");
    let file = root.path().join("real");
    std::fs::write(&file, b"private target bytes").expect("target fixture");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&file, root.path().join("link")).expect("native symlink");
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(&file, root.path().join("link"))
        .expect("native symlink, no privilege skip");
    let local = LocalProvider::new(root.path().to_owned());
    let ordinary = local
        .metadata(&path("/link"))
        .expect("ordinary link metadata");
    assert_eq!(
        ordinary.file_type,
        FileType::Symlink {
            target: Some(TargetKind::File)
        }
    );
    let strict = local
        .metadata_no_follow(&path("/link"))
        .expect("strict link metadata");
    assert_eq!(strict.file_type, FileType::Symlink { target: None });
    assert_eq!(strict.object_identity, ordinary.object_identity);
    assert_eq!(strict.mtime, ordinary.mtime);
    assert_eq!(strict.size, ordinary.size);
    assert_eq!(strict.is_hidden, ordinary.is_hidden);
}

// macOS refuses to create a name that is not UTF-8.
#[cfg(any(target_os = "linux", windows))]
#[test]
fn project_places_strict_operations_preserve_opaque_native_root_names() {
    let root = tempfile::tempdir().expect("owned opaque-root fixture");
    #[cfg(unix)]
    let name = {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(vec![b'n', 0xff])
    };
    #[cfg(windows)]
    let name = {
        use std::os::windows::ffi::OsStringExt;
        std::ffi::OsString::from_wide(&[0x006e, 0xd800])
    };
    assert!(
        name.to_str().is_none(),
        "fixture must not round-trip through UTF-8 display"
    );
    let native = root.path().join(name);
    std::fs::create_dir(&native).expect("native opaque directory");
    let bytes = b"native identity retained";
    std::fs::write(native.join("places.toml"), bytes).expect("native configuration fixture");
    let local = LocalProvider::new(native);
    let strict = local
        .metadata_no_follow(&path("/places.toml"))
        .expect("opaque-root strict metadata");
    assert_eq!(strict.file_type, FileType::File);
    assert_eq!(strict.size, bytes.len() as u64);
    assert_eq!(
        local
            .read_bounded_no_follow(&path("/places.toml"), bytes.len())
            .expect("opaque-root bounded bytes"),
        bytes
    );
}

struct EnrichedOnly(AtomicUsize);

#[test]
fn project_places_mounted_strict_metadata_errors_name_the_callers_logical_path() {
    let root = tempfile::tempdir().expect("owned routed metadata root");
    std::fs::write(root.path().join("file"), b"bytes").expect("file fixture");
    let mut table = MountTable::new();
    table.mount(
        path("/local"),
        Arc::new(LocalProvider::new(root.path().to_owned())),
    );
    let mounted = MountedProvider::new(table);
    assert_eq!(
        mounted.metadata_no_follow(&path("/local/missing")),
        Err(VfsError::NotFound {
            path: "/local/missing".into()
        })
    );
    // Windows reports this native path as missing; Unix reports ENOTDIR.
    // The router must retain that native classification and rebase its path.
    #[cfg(windows)]
    assert_eq!(
        mounted.metadata_no_follow(&path("/local/file/child")),
        Err(VfsError::NotFound {
            path: "/local/file/child".into()
        })
    );
    #[cfg(unix)]
    assert_eq!(
        mounted.metadata_no_follow(&path("/local/file/child")),
        Err(VfsError::NotADirectory {
            path: "/local/file/child".into()
        })
    );
}

impl VfsProvider for EnrichedOnly {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            metadata: true,
            ..Capabilities::default()
        }
    }

    fn metadata(&self, _path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(VfsError::Other {
            message: "ordinary metadata must not be called".into(),
        })
    }
}

#[test]
fn project_places_strict_default_and_router_never_fall_back_to_enriched_metadata() {
    let unsupported = Arc::new(EnrichedOnly(AtomicUsize::new(0)));
    let expected = Err(VfsError::Unsupported {
        op: "metadata_no_follow",
    });
    assert!(!unsupported.capabilities().metadata_no_follow);
    assert_eq!(unsupported.metadata_no_follow(&path("/link")), expected);
    let root = tempfile::tempdir().expect("owned local root");
    std::fs::write(root.path().join("file"), b"local bytes").expect("local fixture");
    let mut table = MountTable::new();
    table.mount(path("/remote"), unsupported.clone());
    table.mount(
        path("/local"),
        Arc::new(LocalProvider::new(root.path().to_owned())),
    );
    let mounted = MountedProvider::new(table);
    assert!(!mounted.capabilities().metadata_no_follow);
    assert!(
        !mounted
            .capabilities_at(&path("/remote/link"))
            .expect("remote caps")
            .metadata_no_follow
    );
    assert_eq!(mounted.metadata_no_follow(&path("/remote/link")), expected);
    assert_eq!(unsupported.0.load(Ordering::SeqCst), 0);
    assert!(
        mounted
            .capabilities_at(&path("/local/file"))
            .expect("local caps")
            .metadata_no_follow
    );
    let strict = mounted
        .metadata_no_follow(&path("/local/file"))
        .expect("routed strict metadata");
    assert_eq!(strict.file_type, FileType::File);
    assert_eq!(strict.size, b"local bytes".len() as u64);
}
