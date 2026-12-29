//! A move between two drives removes what it has copied while it copies on.

#![allow(clippy::expect_used, clippy::panic)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use quickthorn_ops::{ConflictPolicy, Engine, JobRequest, JobSpec, JobState};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{
    Capabilities, DeleteMode, ListOptions, ListingStream, Metadata, ProviderKind, ReadHandle,
    RenameOptions, VPath, VfsError, VfsProvider, WriteHandle, WriteOptions,
};

/// More than one group of files that a move keeps together.
const FIRST: usize = 1100;
const SECOND: usize = 20;

fn vp(s: &str) -> VPath {
    VPath::parse(s).expect("valid vpath")
}

/// Holds back every removal until a file of the second folder is written.
struct Drives {
    inner: FakeVfs,
    second_started: (Mutex<bool>, Condvar),
    waited_in_vain: AtomicBool,
}

impl VfsProvider for Drives {
    fn kind(&self) -> ProviderKind {
        self.inner.kind()
    }
    fn parallel_items(&self) -> usize {
        4
    }
    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }
    fn different_link_volumes(&self, link: &VPath, target: &VPath) -> bool {
        self.inner.different_link_volumes(link, target)
    }
    fn list(&self, path: &VPath, opts: ListOptions) -> quickthorn_vfs::Result<ListingStream> {
        self.inner.list(path, opts)
    }
    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<Metadata> {
        self.inner.metadata(path)
    }
    fn read(&self, path: &VPath) -> quickthorn_vfs::Result<ReadHandle> {
        self.inner.read(path)
    }
    fn write(&self, path: &VPath, opts: WriteOptions) -> quickthorn_vfs::Result<WriteHandle> {
        if path.display().starts_with("/dst/b/") {
            *self.second_started.0.lock().expect("flag") = true;
            self.second_started.1.notify_all();
        }
        self.inner.write(path, opts)
    }
    fn mkdir(&self, path: &VPath) -> quickthorn_vfs::Result<()> {
        self.inner.mkdir(path)
    }
    fn delete(&self, path: &VPath, mode: DeleteMode) -> quickthorn_vfs::Result<()> {
        if !self.waited_in_vain.load(Ordering::SeqCst) {
            let (started, changed) = &self.second_started;
            let (_started, wait) = changed
                .wait_timeout_while(
                    started.lock().expect("flag"),
                    Duration::from_secs(10),
                    |started| !*started,
                )
                .expect("flag");
            self.waited_in_vain
                .fetch_or(wait.timed_out(), Ordering::SeqCst);
        }
        self.inner.delete(path, mode)
    }
    fn rename(&self, from: &VPath, to: &VPath, opts: RenameOptions) -> quickthorn_vfs::Result<()> {
        self.inner.rename(from, to, opts)
    }
}

fn move_two_folders(rule: Option<FaultRule>) -> (Arc<Drives>, JobState) {
    let mut vfs = FakeVfs::builder().dir("/src").dir("/dst");
    for (folder, files) in [("a", FIRST), ("b", SECOND)] {
        vfs = vfs.dir(&format!("/src/{folder}"));
        for n in 0..files {
            vfs = vfs.file(&format!("/src/{folder}/{n}"), 3);
        }
    }
    let inner = vfs.build().with_volume(&vp("/dst"), 7);
    if let Some(rule) = rule {
        inner.schedule(rule);
    }
    let drives = Arc::new(Drives {
        inner,
        second_started: (Mutex::new(false), Condvar::new()),
        waited_in_vain: AtomicBool::new(false),
    });
    let engine = Engine::new(drives.clone(), |_| {});
    let job = engine
        .submit(
            JobSpec::new(
                JobRequest::Move {
                    sources: vec![vp("/src/a"), vp("/src/b")],
                    destination: vp("/dst"),
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(quickthorn_api::ErrorPolicy::Continue),
        )
        .expect("submit");
    let state = engine.wait(job).expect("finished");
    (drives, state)
}

fn count(drives: &Drives, path: &str) -> Option<usize> {
    drives
        .list(&vp(path), ListOptions::default())
        .ok()
        .map(Iterator::count)
}

#[test]
fn copied_files_are_removed_while_the_next_ones_are_copied() {
    let (drives, state) = move_two_folders(None);
    assert_eq!(state, JobState::Completed);
    assert!(
        !drives.waited_in_vain.load(Ordering::SeqCst),
        "the second folder was not copied before the first was removed"
    );
    assert_eq!(count(&drives, "/src"), Some(0));
    assert_eq!(count(&drives, "/dst/a"), Some(FIRST));
    assert_eq!(count(&drives, "/dst/b"), Some(SECOND));
}

#[test]
fn a_failed_removal_keeps_what_is_not_removed_yet() {
    let rule = FaultRule::fail(
        OpKind::Delete,
        VfsError::Other {
            message: "no".into(),
        },
    )
    .on_path(&vp("/src/a/1099"));
    let (drives, state) = move_two_folders(Some(rule));
    assert_ne!(state, JobState::Completed);
    assert!(drives.metadata(&vp("/src/a/1099")).is_ok());
    assert_eq!(count(&drives, "/src/b"), Some(SECOND));
    // Nothing is lost: both folders are complete at the target.
    assert_eq!(count(&drives, "/dst/a"), Some(FIRST));
    assert_eq!(count(&drives, "/dst/b"), Some(SECOND));
}

#[test]
fn a_failed_copy_keeps_its_folder_and_not_the_one_moved_before_it() {
    let rule = FaultRule::fail(
        OpKind::Write,
        VfsError::Other {
            message: "no".into(),
        },
    )
    .on_path(&vp("/dst/b/7"));
    let (drives, state) = move_two_folders(Some(rule));
    assert_ne!(state, JobState::Completed);
    assert!(!drives.waited_in_vain.load(Ordering::SeqCst));
    assert_eq!(count(&drives, "/src/a"), None);
    assert_eq!(count(&drives, "/dst/a"), Some(FIRST));
    assert_eq!(count(&drives, "/src/b"), Some(SECOND));
}
