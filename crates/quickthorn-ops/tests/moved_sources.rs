//! The removal half of a move between drives: batched, and still kept back
//! when anything is wrong.

#![allow(clippy::expect_used, clippy::panic)]
// Some helpers serve only the tests that macOS leaves out.
#![cfg_attr(target_os = "macos", allow(dead_code, unused_imports))]

use std::path::Path;
use std::sync::Arc;

use quickthorn_ops::{
    ConflictPolicy, Engine, JobRequest, JobSpec, JobState, Journal, ProviderIdentity,
};
use quickthorn_vfs::{LocalProvider, MountTable, MountedProvider, VPath, VfsProvider};

fn vp(s: &str) -> VPath {
    VPath::parse(s).expect("valid vpath")
}

const FILES: [&str; 6] = [
    "tree/a.txt",
    "tree/b.txt",
    "tree/sub/c.txt",
    "tree/sub/d.txt",
    "tree/sub/deep/e.txt",
    "tree/sub/deep/f.txt",
];

/// Two drives, `/from` holding [`FILES`] and an empty `/to`.
struct Drives {
    from: tempfile::TempDir,
    to: tempfile::TempDir,
    journal: tempfile::TempDir,
    engine: Engine,
}

impl Drives {
    fn new() -> Self {
        let [from, to, journal] = [(); 3].map(|()| tempfile::tempdir().expect("folder"));
        std::fs::create_dir_all(from.path().join("tree/sub/deep")).expect("tree");
        for file in FILES {
            std::fs::write(from.path().join(file), file).expect("file");
        }
        let mut table = MountTable::new();
        for (name, dir) in [("/from", &from), ("/to", &to)] {
            table.mount(
                vp(name),
                Arc::new(LocalProvider::new(dir.path().to_path_buf())),
            );
        }
        let mounted = MountedProvider::new(table);
        let identity = mounted.stable_undo_identity().expect("identity");
        let engine = Engine::open_with_provider_identity(
            mounted.as_provider(),
            ProviderIdentity::new(identity),
            Journal::open(journal.path().join("queue.jsonl")).expect("journal"),
            |_| {},
        )
        .expect("engine");
        Self {
            from,
            to,
            journal,
            engine,
        }
    }

    fn move_tree(&self) -> Option<JobState> {
        let job = self
            .engine
            .submit(JobSpec::new(
                JobRequest::Move {
                    sources: vec![vp("/from/tree")],
                    destination: vp("/to"),
                },
                ConflictPolicy::Fail,
            ))
            .expect("submit move");
        self.engine.wait(job)
    }
}

fn assert_complete(root: &Path) {
    for file in FILES {
        let content = std::fs::read_to_string(root.join(file)).expect(file);
        assert_eq!(content, file);
    }
}

fn set_read_only(path: &Path, read_only: bool) {
    let mut permissions = std::fs::metadata(path).expect("metadata").permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(read_only);
    std::fs::set_permissions(path, permissions).expect("permissions");
}

#[test]
#[cfg(any(target_os = "linux", windows))]
fn originals_are_removed_in_one_batch_and_undo_brings_them_back() {
    let drives = Drives::new();
    set_read_only(&drives.from.path().join(FILES[3]), true);

    assert_eq!(drives.move_tree(), Some(JobState::Completed));
    assert_complete(drives.to.path());
    assert!(!drives.from.path().join("tree").exists());
    let journal =
        std::fs::read_to_string(drives.journal.path().join("queue.jsonl")).expect("journal");
    let alone = journal
        .lines()
        .filter(|line| line.starts_with(r#"{"Started""#) || line.contains(r#""Started":"#))
        .filter(|line| line.contains(".txt"))
        .count();
    assert_eq!(
        alone, 0,
        "no original is removed with a disk flush of its own"
    );

    let undo = drives.engine.submit_undo().expect("submit undo");
    assert_eq!(drives.engine.wait(undo), Some(JobState::Completed));
    assert_complete(drives.from.path());
    assert!(!drives.to.path().join("tree").exists());
}

/// A program that keeps one original open must not cost anyone a file.
#[test]
#[cfg(windows)]
fn an_original_in_use_stays_and_ends_the_removal() {
    use std::os::windows::fs::OpenOptionsExt as _;

    let drives = Drives::new();
    // The deepest folder is emptied first.
    let held = drives.from.path().join(FILES[4]);
    let in_use = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(1) // others may read, not delete
        .open(&held)
        .expect("open");

    assert_ne!(drives.move_tree(), Some(JobState::Completed));
    assert_complete(drives.to.path());
    assert!(held.exists());
    for kept in &FILES[..4] {
        assert!(drives.from.path().join(kept).exists(), "{kept}");
    }
    drop(in_use);
}

/// Undo looks at and removes several files at once. It still refuses the whole
/// undo when one file changed, and otherwise leaves nothing behind.
#[test]
#[cfg(any(target_os = "linux", windows))]
fn a_large_undo_is_all_or_nothing() {
    let drives = Drives::new();
    let tree = drives.from.path().join("tree");
    for index in 0..300 {
        std::fs::write(tree.join(format!("sub/{index}.txt")), index.to_string()).expect("file");
    }
    let copy = |name: &str| {
        std::fs::create_dir(drives.to.path().join(name)).expect("folder");
        let job = drives
            .engine
            .submit(JobSpec::new(
                JobRequest::Copy {
                    sources: vec![vp("/from/tree")],
                    destination: vp(&format!("/to/{name}")),
                },
                ConflictPolicy::Fail,
            ))
            .expect("submit copy");
        assert_eq!(drives.engine.wait(job), Some(JobState::Completed));
        drives.to.path().join(name).join("tree")
    };
    let count = |dir: &Path| std::fs::read_dir(dir.join("sub")).expect("folder").count();

    let whole = copy("whole");
    let edited = copy("edited");
    std::fs::write(edited.join("sub/200.txt"), "mine").expect("edit");
    assert!(
        drives.engine.submit_undo().is_err(),
        "one file is not the copy"
    );
    assert_eq!(count(&edited), 303, "nothing was removed");

    // The edited copy is on top of the undo list; a fresh one goes over it.
    let fresh = copy("fresh");
    assert_eq!(count(&fresh), 303);
    let undo = drives.engine.submit_undo().expect("undo");
    assert_eq!(drives.engine.wait(undo), Some(JobState::Completed));
    assert!(!fresh.exists());
    assert_eq!(count(&whole), 303);
    assert_eq!(count(&tree), 303);
}
