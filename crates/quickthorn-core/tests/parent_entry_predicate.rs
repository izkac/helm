//! Where `nav.parent` would go, decided through the mount table (task 2.1).
//!
//! The parent entry exists exactly when this predicate returns a path.
//! `Workspace::parent` must use the same answer.
#![allow(clippy::expect_used, clippy::panic)]

use std::io::{Cursor, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

use quickthorn_api::PaneSide;
use quickthorn_core::Workspace;
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{MountTable, ProviderKind, VPath};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid fixture path")
}

fn wait_listed(ws: &Workspace) {
    let deadline = Instant::now() + Duration::from_secs(30);
    for side in [PaneSide::Left, PaneSide::Right] {
        let Ok(file) = ws.column(side).active().file() else {
            continue;
        };
        while !file.session().is_complete() {
            assert!(Instant::now() < deadline, "listing never completed");
            std::thread::yield_now();
        }
    }
}

fn open(mounts: MountTable, left: &str, right: &str) -> Workspace {
    let ws = Workspace::new(mounts, vp(left), vp(right)).expect("workspace opens");
    wait_listed(&ws);
    ws
}

fn root_mount(vfs: FakeVfs) -> MountTable {
    let mut mounts = MountTable::new();
    mounts.mount(VPath::from_segments(Vec::new()), Arc::new(vfs));
    mounts
}

fn fixture_zip(member: &str, bytes: &[u8]) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        zip.start_file(member, opts).expect("start member");
        zip.write_all(bytes).expect("write member");
        zip.finish().expect("finish zip");
    }
    cursor.into_inner()
}

fn path_of(ws: &Workspace) -> VPath {
    ws.column(PaneSide::Left)
        .active()
        .file()
        .expect("file tab")
        .path()
        .clone()
}

#[test]
fn namespace_root_has_no_parent_and_parent_does_not_move() {
    let vfs = FakeVfs::builder().dir("/").dir("/docs").build();
    let mut ws = open(root_mount(vfs), "/", "/");
    assert_eq!(ws.parent_target(&vp("/")), None);
    ws.parent()
        .expect("parent at the namespace root is a no-op");
    wait_listed(&ws);
    assert_eq!(path_of(&ws), vp("/"));
}

#[test]
fn local_subfolder_parent_is_where_nav_parent_goes() {
    let vfs = FakeVfs::builder()
        .dir("/")
        .dir("/docs")
        .dir("/docs/nest")
        .build();
    let mut ws = open(root_mount(vfs), "/docs/nest", "/");
    assert_eq!(ws.parent_target(&vp("/docs/nest")), Some(vp("/docs")));
    assert_eq!(ws.parent_target(&vp("/docs")), Some(vp("/")));
    ws.parent().expect("parent from a local subfolder");
    wait_listed(&ws);
    assert_eq!(path_of(&ws), vp("/docs"));
}

/// On Unix `/` is a real folder, so the made-up folders above a connection
/// (`/remote/sftp/...`) would resolve to local folders that do not exist.
#[test]
fn connection_root_has_no_parent_when_the_local_root_is_mounted() {
    for (kind, root) in [
        (ProviderKind::Sftp, "/remote/sftp/host/22/alice"),
        (ProviderKind::Ftp, "/remote/ftp/host/21/alice"),
        (ProviderKind::WebDav, "/remote/davs/host/443/alice"),
    ] {
        let local = FakeVfs::builder().dir("/").build();
        let remote = FakeVfs::builder().dir("/").dir("/docs").build();
        let mut mounts = root_mount(local.with_kind(ProviderKind::Local));
        mounts.mount(vp(root), Arc::new(remote.with_kind(kind)));
        let docs = vp(&format!("{root}/docs"));

        let mut ws = open(mounts, root, "/");
        assert_eq!(ws.parent_target(&docs), Some(vp(root)), "{kind:?}");
        assert_eq!(ws.parent_target(&vp(root)), None, "{kind:?}");
        ws.parent().expect("parent at a connection root is a no-op");
        assert_eq!(path_of(&ws), vp(root), "{kind:?}");
    }
}

#[test]
fn archive_mount_root_and_inner_folder_follow_nav_parent() {
    check_archive_parent("backup.zip", fixture_zip("nested/inside.txt", b"hello"));
}

#[test]
fn compressed_tar_archive_mount_and_leave() {
    check_archive_parent(
        "backup.tar.xz",
        include_bytes!("../../quickthorn-vfs/tests/fixtures/compressed-tar/nested.tar.xz").to_vec(),
    );
}

fn check_archive_parent(name: &str, bytes: Vec<u8>) {
    let vfs = FakeVfs::builder()
        .dir("/data")
        .file_with_content(&format!("/data/{name}"), bytes)
        .dir("/other")
        .build();
    let mut ws = open(root_mount(vfs), "/data", "/other");
    let archive_index = window_index(&ws, name);
    ws.cursor_to(archive_index).expect("cursor on archive");
    ws.enter().expect("enter archive");
    wait_listed(&ws);
    let archive = vp(&format!("/data/{name}"));
    assert_eq!(path_of(&ws), archive);
    assert_eq!(ws.parent_target(&archive), Some(vp("/data")));

    let nested = window_index(&ws, "nested");
    ws.cursor_to(nested).expect("cursor on nested");
    ws.enter().expect("enter nested folder");
    wait_listed(&ws);
    let inside = vp(&format!("/data/{name}/nested"));
    assert_eq!(path_of(&ws), inside);
    assert_eq!(ws.parent_target(&inside), Some(archive.clone()));

    ws.parent().expect("parent from inside the archive");
    wait_listed(&ws);
    assert_eq!(path_of(&ws), archive);
    assert!(
        archive_mounted(&ws, &archive),
        "leaving an inner folder must keep the archive mounted"
    );

    ws.parent().expect("parent from the archive root");
    wait_listed(&ws);
    assert_eq!(path_of(&ws), vp("/data"));
    assert!(
        !archive_mounted(&ws, &archive),
        "leaving the archive root unmounts it when unused"
    );
}

fn window_index(ws: &Workspace, name: &str) -> u64 {
    ws.column(PaneSide::Left)
        .active()
        .file()
        .expect("file tab")
        .query_window(0, 32)
        .rows
        .iter()
        .position(|row| row.name == name)
        .unwrap_or_else(|| panic!("missing {name}")) as u64
}

fn archive_mounted(ws: &Workspace, path: &VPath) -> bool {
    match ws.mounted_provider().resolve(path) {
        Ok((_, relative)) => relative.segments().is_empty(),
        Err(_) => false,
    }
}

#[test]
fn network_mount_root_parent_matches_nav_parent() {
    // A mount above which the folders really exist, so the parent is listable.
    let remote = FakeVfs::builder().dir("/").dir("/inbox").build();
    let local = FakeVfs::builder()
        .dir("/")
        .dir("/remote")
        .dir("/remote/sftp")
        .dir("/remote/sftp/host")
        .dir("/remote/sftp/host/22")
        .build();
    let connection = vp("/remote/sftp/host/22/alice");
    let mut mounts = MountTable::new();
    mounts.mount(VPath::from_segments(Vec::new()), Arc::new(local));
    mounts.mount(connection.clone(), Arc::new(remote));
    let mut ws = open(mounts, "/remote/sftp/host/22/alice", "/");
    assert_eq!(
        ws.parent_target(&connection),
        Some(vp("/remote/sftp/host/22"))
    );
    assert_eq!(
        ws.parent_target(&vp("/remote/sftp/host/22/alice/inbox")),
        Some(connection.clone())
    );
    ws.parent().expect("parent from a connection root");
    wait_listed(&ws);
    assert_eq!(path_of(&ws), vp("/remote/sftp/host/22"));
}

#[test]
fn catalogue_route_is_not_a_file_parent() {
    let vfs = FakeVfs::builder().dir("/").build();
    let mut ws = open(root_mount(vfs), "/", "/");
    ws.browse_network(PaneSide::Left)
        .expect("open the network catalogue");
    let before = ws.column(PaneSide::Left).active().route();
    let result = ws.parent();
    assert!(
        result.is_err(),
        "a catalogue tab is not a file listing, so nav.parent does not move it"
    );
    assert_eq!(ws.column(PaneSide::Left).active().route(), before);
}

fn shows_parent_entry(ws: &Workspace) -> bool {
    let window = ws
        .column(PaneSide::Left)
        .active()
        .file()
        .expect("file tab")
        .query_window(0, 64);
    window.has_parent_entry || window.rows.iter().any(|row| row.is_parent)
}

#[test]
fn drive_root_has_no_parent_when_the_namespace_root_is_not_listable() {
    // Windows drive roots are mounts at `/C`. With nothing mounted at `/`,
    // dropping a segment names a path no tab can list, so there is no parent
    // entry and `nav.parent` stays put.
    let drive = FakeVfs::builder().dir("/").dir("/docs").build();
    let mut mounts = MountTable::new();
    mounts.mount(vp("/C"), Arc::new(drive));
    let mut ws = open(mounts, "/C", "/C");
    assert_eq!(ws.parent_target(&vp("/C")), None);
    assert!(
        !shows_parent_entry(&ws),
        "a drive root with nowhere to go has no parent entry"
    );
    ws.parent()
        .expect("parent at an unlistable drive root is a no-op");
    wait_listed(&ws);
    assert_eq!(path_of(&ws), vp("/C"));
    assert_eq!(ws.parent_target(&vp("/C/docs")), Some(vp("/C")));
    ws.navigate(PaneSide::Left, vp("/C/docs"))
        .expect("open a folder on the drive");
    wait_listed(&ws);
    assert_eq!(ws.parent_target(&path_of(&ws)), Some(vp("/C")));
    assert!(
        shows_parent_entry(&ws),
        "a folder on the drive still has the drive root as its parent"
    );
    ws.parent().expect("parent from a folder on the drive");
    wait_listed(&ws);
    assert_eq!(path_of(&ws), vp("/C"));
}

#[test]
fn connection_root_has_no_parent_when_the_namespace_parent_is_not_listable() {
    // A connection root mounted alone: the namespace path above it is not
    // covered by any provider, so it is not a parent entry.
    let remote = FakeVfs::builder().dir("/").dir("/inbox").build();
    let connection = vp("/remote/sftp/host/22/alice");
    let mut mounts = MountTable::new();
    mounts.mount(connection.clone(), Arc::new(remote));
    let mut ws = open(
        mounts,
        "/remote/sftp/host/22/alice",
        "/remote/sftp/host/22/alice",
    );
    assert_eq!(ws.parent_target(&connection), None);
    assert!(
        !shows_parent_entry(&ws),
        "a connection root with an unlistable namespace parent has no parent entry"
    );
    ws.parent()
        .expect("parent at an unlistable connection root is a no-op");
    wait_listed(&ws);
    assert_eq!(path_of(&ws), connection);
    let inbox = vp("/remote/sftp/host/22/alice/inbox");
    ws.navigate(PaneSide::Left, inbox.clone())
        .expect("open a folder inside the connection");
    wait_listed(&ws);
    assert_eq!(ws.parent_target(&path_of(&ws)), Some(connection.clone()));
    assert!(
        shows_parent_entry(&ws),
        "a folder inside the connection still has the connection root as its parent"
    );
    ws.parent().expect("parent from inside the connection");
    wait_listed(&ws);
    assert_eq!(path_of(&ws), connection);
}

#[test]
fn unresolved_path_still_names_the_namespace_parent_nav_parent_would_try() {
    let vfs = FakeVfs::builder().dir("/").build();
    let ws = open(root_mount(vfs), "/", "/");
    // Nothing is mounted only at this prefix; the root mount still covers it,
    // so this is a covered path whose parent is the namespace root.
    assert_eq!(ws.parent_target(&vp("/missing")), Some(vp("/")));
}
