//! Copy, move, rename and delete on a location that reports no file IDs, as
//! some network servers do. Only Undo needs those IDs; the work itself must
//! not ("cannot bind local provider root ...: the root has no stable identity").

#![cfg(all(windows, debug_assertions))]
#![allow(clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use quickthorn_ops::{
    ConflictPolicy, Engine, EngineUndoStatus, JobRequest, JobSpec, JobState, Journal,
};
use quickthorn_platform::fs_no_follow::no_file_ids::{pretend_for_test, Server};
use quickthorn_vfs::{LocalProvider, MountTable, MountedProvider, VPath};

/// Past every small-file shortcut, and past the size Quickthorn reads for Undo.
const LARGE: usize = 9 * 1024 * 1024;

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid path")
}

struct Fixture {
    _dir: tempfile::TempDir,
    _root: Option<tempfile::TempDir>,
    disk: PathBuf,
    share: PathBuf,
    /// Where `share` is in Quickthorn.
    at: String,
    engine: Engine,
}

fn fixture(server: Server) -> Fixture {
    let root = tempfile::tempdir().expect("owned fixture");
    pretend_for_test(root.path(), server).expect("share");
    let mut fixture = fixture_on(root.path(), "work");
    fixture._root = Some(root);
    fixture
}

/// A new folder `name` on the share whose root is `root`.
fn fixture_on(root: &Path, name: &str) -> Fixture {
    let dir = tempfile::tempdir().expect("owned fixture");
    let (disk, share) = (dir.path().join("disk"), root.join(name));
    std::fs::create_dir(&disk).expect("disk");
    std::fs::create_dir(&share).expect("a folder of our own");
    let mut table = MountTable::new();
    table.mount(vp("/disk"), Arc::new(LocalProvider::new(disk.clone())));
    table.mount(
        vp("/remote/smb/nas/share"),
        Arc::new(LocalProvider::new(root.to_path_buf())),
    );
    let engine = Engine::open(
        Arc::new(MountedProvider::new(table)),
        Journal::open(dir.path().join("queue")).expect("queue"),
        |_| {},
    )
    .expect("engine");
    Fixture {
        _dir: dir,
        _root: None,
        disk,
        share,
        at: format!("/remote/smb/nas/share/{name}"),
        engine,
    }
}

impl Fixture {
    fn run(&self, request: JobRequest, policy: ConflictPolicy) {
        let job = self
            .engine
            .submit(
                JobSpec::new(request, policy)
                    .with_error_policy(quickthorn_api::ErrorPolicy::Continue),
            )
            .expect("submit");
        let state = self.engine.wait(job);
        let failures = self.engine.failures(job, 0, 10);
        assert_eq!(state, Some(JobState::Completed), "{failures:?}");
        let undo = self.engine.undo_status();
        assert!(!matches!(undo, EngineUndoStatus::Ready(_)), "{undo:?}");
    }
}

fn fill(folder: &Path) {
    std::fs::create_dir_all(folder.join("tree/inner")).expect("tree");
    std::fs::write(folder.join("small.txt"), b"small").expect("small");
    std::fs::write(folder.join("large.bin"), vec![7_u8; LARGE]).expect("large");
    for n in 0..40 {
        std::fs::write(folder.join(format!("tree/inner/{n}.txt")), n.to_string()).expect("leaf");
    }
}

fn assert_filled(folder: &Path) {
    let read = |name: &str| std::fs::read(folder.join(name)).expect("arrived");
    assert_eq!(read("small.txt"), b"small");
    assert_eq!(read("large.bin"), vec![7_u8; LARGE]);
    for n in 0..40 {
        assert_eq!(
            read(&format!("tree/inner/{n}.txt")),
            n.to_string().as_bytes()
        );
    }
}

fn is_empty(folder: &Path) -> bool {
    std::fs::read_dir(folder).expect("list").next().is_none()
}

fn everything_in(mount: &str) -> Vec<VPath> {
    ["small.txt", "large.bin", "tree"]
        .map(|name| vp(&format!("{mount}/{name}")))
        .to_vec()
}

fn move_there_and_back(f: &Fixture) {
    fill(&f.disk);
    f.run(
        JobRequest::Move {
            sources: everything_in("/disk"),
            destination: vp(&f.at),
        },
        ConflictPolicy::Ask,
    );
    assert_filled(&f.share);
    assert!(is_empty(&f.disk));
    f.run(
        JobRequest::Move {
            sources: everything_in(&f.at),
            destination: vp("/disk"),
        },
        ConflictPolicy::Ask,
    );
    assert_filled(&f.disk);
    assert!(is_empty(&f.share));
}

fn replace_there(f: &Fixture) {
    fill(&f.disk);
    fill(&f.share);
    std::fs::write(f.share.join("small.txt"), b"older").expect("old");
    std::fs::write(f.share.join("large.bin"), b"older").expect("old");
    f.run(
        JobRequest::Copy {
            sources: everything_in("/disk"),
            destination: vp(&f.at),
        },
        ConflictPolicy::Overwrite,
    );
    assert_filled(&f.share);
    assert_filled(&f.disk);
    assert_eq!(std::fs::read_dir(&f.share).expect("list").count(), 3);
}

/// Leaves `share` empty.
fn work_inside(f: &Fixture) {
    fill(&f.share);
    let sub = vp(&format!("{}/sub", f.at));
    f.run(JobRequest::Mkdir { path: sub.clone() }, ConflictPolicy::Ask);
    f.run(
        JobRequest::Move {
            sources: everything_in(&f.at),
            destination: sub.clone(),
        },
        ConflictPolicy::Ask,
    );
    assert_filled(&f.share.join("sub"));
    let renamed = vp(&format!("{}/renamed", f.at));
    f.run(
        JobRequest::Rename {
            from: sub,
            to: renamed.clone(),
        },
        ConflictPolicy::Ask,
    );
    assert_filled(&f.share.join("renamed"));
    f.run(
        JobRequest::Delete {
            targets: vec![renamed],
            recursive: true,
        },
        ConflictPolicy::Ask,
    );
    assert!(is_empty(&f.share));
}

#[test]
fn files_and_folders_move_there_and_back() {
    move_there_and_back(&fixture(Server::WithoutIds));
    move_there_and_back(&fixture(Server::WithOldIds));
}

#[test]
fn files_there_can_be_replaced() {
    replace_there(&fixture(Server::WithoutIds));
    replace_there(&fixture(Server::WithOldIds));
}

#[test]
fn work_inside_that_location_succeeds() {
    work_inside(&fixture(Server::WithoutIds));
    work_inside(&fixture(Server::WithOldIds));
}

/// The same on a real server: set `QUICKTHORN_TEST_SHARE` to a share, `\\server\share`.
/// Works only in a new folder `quickthorn-test` there, and removes it.
#[test]
#[ignore = "needs a network share in QUICKTHORN_TEST_SHARE"]
fn a_real_share_works_too() {
    let root =
        PathBuf::from(std::env::var_os("QUICKTHORN_TEST_SHARE").expect("QUICKTHORN_TEST_SHARE"));
    let handle = quickthorn_platform::fs_no_follow::open_node(&root, true).expect("open the share");
    println!(
        "file ID: {:?}",
        quickthorn_platform::fs_no_follow::node_identity(&handle).map(|(_, _, mode)| mode)
    );
    println!(
        "file system: {:?}",
        quickthorn_platform::fs_no_follow::volume_file_system(&handle)
    );
    let f = fixture_on(&root, "quickthorn-test");
    move_there_and_back(&f);
    std::fs::remove_dir_all(&f.disk).expect("disk");
    replace_there(&f);
    for name in ["small.txt", "large.bin"] {
        std::fs::remove_file(f.share.join(name)).expect("own file");
    }
    std::fs::remove_dir_all(f.share.join("tree")).expect("own folder");
    work_inside(&f);
    std::fs::remove_dir(&f.share).expect("our folder is empty again");
}
