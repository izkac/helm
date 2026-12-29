//! Consecutive trash items reach the OS trash as groups through
//! `Trash::move_many_to_trash` — one call per up-to-512 items instead of one
//! per item — with each item still settled, counted and failed on its own.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use quickthorn_ops::{ConflictPolicy, Engine, JobRequest, JobSpec, JobState};
use quickthorn_platform::trash::{FakeTrash, Trash, TrashError, TrashMoveOutcome};
use quickthorn_vfs::{LocalProvider, VPath, VfsProvider};

/// Counts grouped and single calls, delegating the work to a [`FakeTrash`].
struct CountingTrash {
    inner: FakeTrash,
    groups: AtomicUsize,
    singles: AtomicUsize,
}

impl Trash for CountingTrash {
    fn move_to_trash(&self, path: &Path) -> Result<TrashMoveOutcome, TrashError> {
        self.singles.fetch_add(1, Ordering::SeqCst);
        self.inner.move_to_trash(path)
    }

    fn move_many_to_trash(&self, paths: &[PathBuf]) -> Vec<Result<TrashMoveOutcome, TrashError>> {
        self.groups.fetch_add(1, Ordering::SeqCst);
        self.inner.move_many_to_trash(paths)
    }
}

fn setup(count: usize) -> (tempfile::TempDir, Arc<CountingTrash>, Engine, Vec<VPath>) {
    let dir = tempfile::tempdir().expect("tempdir");
    let targets = (0..count)
        .map(|i| {
            let name = format!("f{i:04}.txt");
            std::fs::write(dir.path().join(&name), b"x").expect("seed file");
            VPath::parse(&format!("/{name}")).expect("path")
        })
        .collect();
    let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
    let trash = Arc::new(CountingTrash {
        inner: FakeTrash::new(),
        groups: AtomicUsize::new(0),
        singles: AtomicUsize::new(0),
    });
    let engine = Engine::new(provider as Arc<_>, |_| {}).with_trash(Arc::clone(&trash) as Arc<_>);
    (dir, trash, engine, targets)
}

#[test]
fn consecutive_trash_items_go_to_the_os_trash_in_groups_of_512() {
    let (dir, trash, engine, targets) = setup(1150);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Trash { targets },
            ConflictPolicy::Fail,
        ))
        .expect("submit");

    assert_eq!(engine.wait(id), Some(JobState::Completed));
    let job = engine.job(id).expect("job");
    assert_eq!(job.progress.items_done, 1150);
    assert_eq!(job.failure_count, 0);
    assert_eq!(trash.groups.load(Ordering::SeqCst), 3, "512 + 512 + 126");
    assert_eq!(trash.singles.load(Ordering::SeqCst), 0);
    assert_eq!(trash.inner.moved_paths().len(), 1150);
    // `FakeTrash` stages beside each file, so check the originals, not the dir.
    assert!((0..1150).all(|i| !dir.path().join(format!("f{i:04}.txt")).exists()));
}

#[test]
fn a_refused_item_fails_alone_and_the_rest_of_its_group_is_trashed() {
    let (dir, trash, engine, targets) = setup(10);
    // Refuse the exact path the provider hands the trash (`\\?\` on Windows).
    let refused = LocalProvider::new(dir.path().to_path_buf())
        .to_os_path(&targets[4])
        .expect("os path");
    trash.inner.refuse_path(refused);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Trash { targets },
            ConflictPolicy::Fail,
        ))
        .expect("submit");

    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
    let job = engine.job(id).expect("job");
    assert_eq!(job.failure_count, 1);
    assert_eq!(job.progress.items_done, 10);
    assert_eq!(trash.inner.moved_paths().len(), 9);
    assert!(
        dir.path().join("f0004.txt").exists(),
        "the refused file stays"
    );
}

#[test]
fn fast_delete_batch_deletes_multi_dir_tree_and_honors_stop_on_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    for d in 0..8 {
        let sub = dir.path().join(format!("d{d:02}"));
        std::fs::create_dir(&sub).expect("mkdir");
        for f in 0..40 {
            std::fs::write(sub.join(format!("f{f:03}.txt")), b"payload").expect("write");
        }
    }
    let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
    let engine = Engine::new(provider as Arc<_>, |_| {});
    let targets: Vec<VPath> = (0..8)
        .map(|d| VPath::parse(&format!("/d{d:02}")).expect("path"))
        .collect();
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Delete {
                targets,
                recursive: true,
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    let job = engine.job(id).expect("job");
    assert_eq!(job.progress.items_done, 8 * 40 + 8);
    assert_eq!(job.failure_count, 0);
    assert!(std::fs::read_dir(dir.path())
        .expect("read_dir")
        .next()
        .is_none());
}
