//! Project-places task 2.1: bounded reads must never follow the final link.
#![allow(clippy::expect_used)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use quickthorn_vfs::{
    Capabilities, LocalProvider, MountTable, MountedProvider, VPath, VfsError, VfsProvider,
};

fn path(text: &str) -> VPath {
    VPath::parse(text).expect("fixture VFS path")
}

#[test]
fn project_places_bounded_read_returns_file_bytes_and_one_size_sentinel() {
    let root = tempfile::tempdir().expect("owned fixture root");
    let bytes: Vec<_> = (0..1024 * 1024).map(|index| (index % 251) as u8).collect();
    std::fs::write(root.path().join("large.toml"), &bytes).expect("1 MiB fixture");
    std::fs::write(root.path().join("empty.toml"), []).expect("empty fixture");
    let provider = LocalProvider::new(root.path().to_owned());
    assert!(provider.capabilities().read_bounded_no_follow);
    let limit = 64 * 1024;
    assert_eq!(
        provider
            .read_bounded_no_follow(&path("/large.toml"), limit)
            .expect("bounded file read"),
        bytes[..limit + 1],
    );
    assert_eq!(
        provider
            .read_bounded_no_follow(&path("/large.toml"), 0)
            .expect("zero limit sentinel"),
        bytes[..1],
    );
    assert_eq!(
        provider
            .read_bounded_no_follow(&path("/empty.toml"), 0)
            .expect("empty file"),
        Vec::<u8>::new(),
    );
    std::fs::write(root.path().join("small.toml"), b"version = 1\n").expect("small fixture");
    assert_eq!(
        provider
            .read_bounded_no_follow(&path("/small.toml"), limit)
            .expect("small complete file"),
        b"version = 1\n",
    );
    assert!(matches!(
        provider.read_bounded_no_follow(&path("/large.toml"), usize::MAX),
        Err(VfsError::InvalidInput { .. }),
    ));
}

#[test]
fn project_places_bounded_read_refuses_a_directory_with_its_logical_path() {
    let root = tempfile::tempdir().expect("owned fixture root");
    std::fs::create_dir(root.path().join("folder")).expect("directory fixture");
    let provider = LocalProvider::new(root.path().to_owned());
    assert_eq!(
        provider.read_bounded_no_follow(&path("/folder"), 64),
        Err(VfsError::IsADirectory {
            path: "/folder".into()
        }),
    );
}

struct FollowingOnly {
    reads: AtomicUsize,
}

impl VfsProvider for FollowingOnly {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            read: true,
            ..Capabilities::default()
        }
    }

    fn read(&self, _path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::ReadHandle> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Err(VfsError::Other {
            message: "ordinary following read must not be called".into(),
        })
    }
}

#[test]
fn project_places_default_and_mounted_reads_never_fall_back_to_following_read() {
    let following = Arc::new(FollowingOnly {
        reads: AtomicUsize::new(0),
    });
    let expected = Err(VfsError::Unsupported {
        op: "read_bounded_no_follow",
    });
    assert!(!following.capabilities().read_bounded_no_follow);
    assert_eq!(
        following.read_bounded_no_follow(&path("/places.toml"), 64),
        expected
    );
    let mut table = MountTable::new();
    table.mount(path("/remote"), following.clone());
    let mounted = MountedProvider::new(table);
    assert!(
        !mounted
            .capabilities_at(&path("/remote/places.toml"))
            .expect("remote capability")
            .read_bounded_no_follow
    );
    assert_eq!(
        mounted.read_bounded_no_follow(&path("/remote/places.toml"), 64),
        expected
    );
    assert_eq!(following.reads.load(Ordering::SeqCst), 0);
}

#[test]
fn project_places_mounted_read_delegates_bytes_limits_and_capability_intersection() {
    let root = tempfile::tempdir().expect("owned fixture root");
    let bytes = b"bounded configuration bytes";
    std::fs::write(root.path().join("places.toml"), bytes).expect("configuration fixture");
    let mut table = MountTable::new();
    table.mount(
        path("/local"),
        Arc::new(LocalProvider::new(root.path().to_owned())),
    );
    table.mount(
        path("/remote"),
        Arc::new(FollowingOnly {
            reads: AtomicUsize::new(0),
        }),
    );
    let mounted = MountedProvider::new(table);
    assert!(!mounted.capabilities().read_bounded_no_follow);
    assert!(
        mounted
            .capabilities_at(&path("/local/places.toml"))
            .expect("local capability")
            .read_bounded_no_follow
    );
    let limit = 4;
    assert_eq!(
        mounted
            .read_bounded_no_follow(&path("/local/places.toml"), limit)
            .expect("routed bounded bytes"),
        bytes[..limit + 1]
    );
}

#[cfg(any(unix, windows))]
fn create_directory_link(target: &std::path::Path, link: &std::path::Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).expect("native directory symlink fixture");
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(target, link)
        .expect("native directory symlink fixture, no privilege skip");
}

#[cfg(any(unix, windows))]
#[test]
fn project_places_bounded_read_refuses_directory_links_but_allows_linked_parents() {
    let root = tempfile::tempdir().expect("owned fixture root");
    let target = root.path().join("real");
    std::fs::create_dir(&target).expect("real parent");
    let bytes = b"version = 1\n";
    std::fs::write(target.join("places.toml"), bytes).expect("real file");
    let linked = root.path().join("linked");
    create_directory_link(&target, &linked);
    let cleanup = DirectoryLinkCleanup {
        link: linked,
        root: root.path().to_owned(),
    };
    let provider = LocalProvider::new(root.path().to_owned());
    assert_eq!(
        provider.read_bounded_no_follow(&path("/linked"), 64),
        Err(VfsError::LinkRefused {
            path: "/linked".into()
        })
    );
    assert_eq!(
        provider
            .metadata_no_follow(&path("/linked"))
            .expect("strict directory symlink")
            .file_type,
        quickthorn_vfs::FileType::Symlink { target: None }
    );
    assert_eq!(
        provider
            .read_bounded_no_follow(&path("/linked/places.toml"), 64)
            .expect("parent links remain allowed"),
        bytes
    );
    drop(cleanup);
}

#[cfg(any(unix, windows))]
struct DirectoryLinkCleanup {
    link: std::path::PathBuf,
    root: std::path::PathBuf,
}

#[cfg(any(unix, windows))]
#[test]
fn project_places_mounted_refusals_name_the_callers_logical_path() {
    let root = tempfile::tempdir().expect("owned routed-link root");
    let target = root.path().join("real");
    std::fs::create_dir(&target).expect("real directory");
    let linked = root.path().join("linked");
    create_directory_link(&target, &linked);
    let cleanup = DirectoryLinkCleanup {
        link: linked,
        root: root.path().to_owned(),
    };
    let mut table = MountTable::new();
    table.mount(
        path("/local"),
        Arc::new(LocalProvider::new(root.path().to_owned())),
    );
    let mounted = MountedProvider::new(table);
    assert_eq!(
        mounted.read_bounded_no_follow(&path("/local/linked"), 64),
        Err(VfsError::LinkRefused {
            path: "/local/linked".into()
        })
    );
    assert_eq!(
        mounted.read_bounded_no_follow(&path("/local/real"), 64),
        Err(VfsError::IsADirectory {
            path: "/local/real".into()
        })
    );
    drop(cleanup);
}

#[cfg(any(unix, windows))]
impl Drop for DirectoryLinkCleanup {
    fn drop(&mut self) {
        assert!(self.root.is_absolute() && self.link.starts_with(&self.root));
        // Remove just the link, before TempDir recursively removes the owned root.
        #[cfg(windows)]
        std::fs::remove_dir(&self.link).expect("unlink owned directory reparse point");
        #[cfg(unix)]
        std::fs::remove_file(&self.link).expect("unlink owned directory symlink");
    }
}

#[cfg(windows)]
#[test]
fn project_places_bounded_read_refuses_a_native_windows_junction() {
    let root = tempfile::tempdir().expect("owned junction fixture root");
    let target = root.path().join("real");
    std::fs::create_dir(&target).expect("junction target");
    std::fs::write(target.join("places.toml"), b"outside bytes").expect("junction target bytes");
    let linked = root.path().join("junction");
    let created = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", "New-Item -ItemType Junction -Path $env:QUICKTHORN_TEST_JUNCTION_LINK -Target $env:QUICKTHORN_TEST_JUNCTION_TARGET -ErrorAction Stop | Out-Null"])
        .env("QUICKTHORN_TEST_JUNCTION_LINK", &linked)
        .env("QUICKTHORN_TEST_JUNCTION_TARGET", &target)
        .output().expect("native junction creation");
    assert!(
        created.status.success(),
        "junction fixture setup failed: {}",
        String::from_utf8_lossy(&created.stderr)
    );
    let cleanup = DirectoryLinkCleanup {
        link: linked,
        root: root.path().to_owned(),
    };
    let provider = LocalProvider::new(root.path().to_owned());
    assert!(provider
        .metadata(&path("/junction"))
        .expect("junction metadata")
        .is_symlink());
    assert_eq!(
        provider
            .metadata_no_follow(&path("/junction"))
            .expect("strict junction metadata")
            .file_type,
        quickthorn_vfs::FileType::Symlink { target: None }
    );
    assert_eq!(
        provider.read_bounded_no_follow(&path("/junction"), 64),
        Err(VfsError::LinkRefused {
            path: "/junction".into()
        })
    );
    drop(cleanup);
}

#[cfg(unix)]
#[test]
fn project_places_bounded_read_special_files_cannot_strand_the_test_process() {
    use std::os::unix::ffi::OsStrExt;
    use std::time::{Duration, Instant};

    const CHILD_ROOT: &str = "QUICKTHORN_BOUNDED_SPECIAL_CHILD_ROOT";
    if let Some(root) = std::env::var_os(CHILD_ROOT) {
        let provider = LocalProvider::new(root.into());
        for text in ["/fifo", "/socket"] {
            assert_eq!(
                provider.read_bounded_no_follow(&path(text), 64),
                Err(VfsError::NotRegularFile { path: text.into() })
            );
        }
        let devices = LocalProvider::new(std::path::PathBuf::from("/dev"));
        assert_eq!(
            devices.read_bounded_no_follow(&path("/null"), 64),
            Err(VfsError::NotRegularFile {
                path: "/null".into()
            })
        );
        return;
    }
    let root = tempfile::tempdir().expect("owned special-file fixture root");
    let fifo = std::ffi::CString::new(root.path().join("fifo").as_os_str().as_bytes())
        .expect("native FIFO path");
    // SAFETY: `fifo` is NUL-terminated and remains alive throughout mkfifo.
    assert_eq!(
        unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) },
        0,
        "mkfifo: {}",
        std::io::Error::last_os_error()
    );
    let _socket = std::os::unix::net::UnixListener::bind(root.path().join("socket"))
        .expect("native socket fixture");
    let mut child = std::process::Command::new(std::env::current_exe().expect("test executable"))
        .args([
            "--exact",
            "local_bounded_read::project_places_bounded_read_special_files_cannot_strand_the_test_process",
            "--nocapture",
        ])
        .env(CHILD_ROOT, root.path())
        .spawn()
        .expect("special-file child");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = child.try_wait().expect("child exit status") {
            assert!(status.success(), "special-file child failed: {status}");
            break;
        }
        if Instant::now() >= deadline {
            child.kill().expect("terminate stranded special-file child");
            child.wait().expect("reap special-file child");
            panic!("bounded read blocked on a special file");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
