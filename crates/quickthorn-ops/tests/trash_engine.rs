//! Engine-level trash: submit / settle via [`Engine::with_trash`], refused
//! paths, and job-surface verb / item progress.
//!
//! Item-level execute coverage lives in `execute.rs` (task 2.2). This file
//! closes the engine / job-surface gaps (task 2.3).

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use quickthorn_ops::{ConflictPolicy, Engine, JobRequest, JobSpec, JobState};
use quickthorn_platform::trash::FakeTrash;
use quickthorn_vfs::{ListOptions, LocalProvider, StagingTag, VPath, VfsError, VfsProvider};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn seed_file(root: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = root.join(name);
    std::fs::write(&path, bytes).expect("seed file");
    path
}

/// Counting wrapper: every `delete` increments so trash tests can prove the
/// permanent-delete path was never taken (same idea as `execute.rs`).
struct DeleteCounter {
    inner: Arc<LocalProvider>,
    deletes: AtomicU64,
}

impl DeleteCounter {
    fn new(inner: Arc<LocalProvider>) -> Self {
        Self {
            inner,
            deletes: AtomicU64::new(0),
        }
    }

    fn delete_calls(&self) -> u64 {
        self.deletes.load(Ordering::Relaxed)
    }
}

impl VfsProvider for DeleteCounter {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        quickthorn_vfs::Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }

    fn list(
        &self,
        path: &VPath,
        opts: ListOptions,
    ) -> Result<quickthorn_vfs::ListingStream, VfsError> {
        self.inner.list(path, opts)
    }

    fn metadata(&self, path: &VPath) -> Result<quickthorn_vfs::Metadata, VfsError> {
        self.inner.metadata(path)
    }

    fn read(&self, path: &VPath) -> Result<quickthorn_vfs::ReadHandle, VfsError> {
        self.inner.read(path)
    }

    fn write(
        &self,
        path: &VPath,
        opts: quickthorn_vfs::WriteOptions,
    ) -> Result<quickthorn_vfs::WriteHandle, VfsError> {
        self.inner.write(path, opts)
    }

    fn discard_incomplete(&self, dest: &VPath, tag: &StagingTag) -> Result<(), VfsError> {
        self.inner.discard_incomplete(dest, tag)
    }

    fn mkdir(&self, path: &VPath) -> Result<(), VfsError> {
        self.inner.mkdir(path)
    }

    fn delete(&self, path: &VPath, mode: quickthorn_vfs::DeleteMode) -> Result<(), VfsError> {
        self.deletes.fetch_add(1, Ordering::Relaxed);
        self.inner.delete(path, mode)
    }

    fn rename(
        &self,
        from: &VPath,
        to: &VPath,
        opts: quickthorn_vfs::RenameOptions,
    ) -> Result<(), VfsError> {
        self.inner.rename(from, to, opts)
    }

    fn to_os_path(&self, path: &VPath) -> Result<PathBuf, VfsError> {
        self.inner.to_os_path(path)
    }
}

/// Spec: A trash job settles after moving every target (two files, FakeTrash).
#[test]
fn trash_job_settles_after_moving_every_target_via_fake_trash() {
    let tmp = tempfile::tempdir().expect("tempdir");
    // LocalProvider speaks canonical OS paths (`\\?\C:\...` on Windows).
    let dir = tmp.path().canonicalize().expect("canonical root");
    let names = ["alpha.txt", "beta.txt"];
    let expected_os: Vec<PathBuf> = names
        .iter()
        .enumerate()
        .map(|(i, name)| seed_file(dir.as_path(), name, format!("payload-{i}").as_bytes()))
        .collect();
    let expected_count = expected_os.len() as u64;

    let provider = Arc::new(LocalProvider::new(dir.clone()));
    let trash = Arc::new(FakeTrash::new());
    let engine = Engine::new(Arc::clone(&provider) as Arc<_>, |_| {})
        .with_trash(Arc::clone(&trash) as Arc<_>);

    let targets: Vec<VPath> = names.iter().map(|n| vp(&format!("/{n}"))).collect();
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Trash { targets },
            ConflictPolicy::Fail,
        ))
        .expect("submit");

    assert_eq!(engine.wait(id), Some(JobState::Completed));

    let summary = engine.job(id).expect("job");
    assert!(
        summary.state.is_clean_success(),
        "job must complete cleanly, got {:?}",
        summary.state
    );
    assert_eq!(summary.failure_count, 0);
    assert_eq!(
        summary.progress.items_done, expected_count,
        "items_done must match the fixture target count"
    );
    assert_eq!(summary.progress.items_total, expected_count);

    for path in &expected_os {
        assert!(
            !path.exists(),
            "original must be gone after settle: {}",
            path.display()
        );
    }
    let mut moved = trash.moved_paths();
    moved.sort();
    let mut expected_sorted = expected_os.clone();
    expected_sorted.sort();
    assert_eq!(
        moved, expected_sorted,
        "FakeTrash must record both OS paths — proves Engine::with_trash ran the port"
    );
}

/// Spec: A refused target does not permanently delete.
#[test]
fn refused_trash_target_via_engine_records_failure_without_delete() {
    let tmp = tempfile::tempdir().expect("tempdir");
    // LocalProvider speaks canonical OS paths (`\\?\C:\...` on Windows).
    let dir = tmp.path().canonicalize().expect("canonical root");
    let keep_name = "keep.txt";
    let keep_os = seed_file(dir.as_path(), keep_name, b"stay");

    let provider = Arc::new(LocalProvider::new(dir.clone()));
    let counting = Arc::new(DeleteCounter::new(Arc::clone(&provider)));
    let trash = Arc::new(FakeTrash::new());
    trash.refuse_path(&keep_os);

    let engine = Engine::new(Arc::clone(&counting) as Arc<_>, |_| {})
        .with_trash(Arc::clone(&trash) as Arc<_>);

    let id = engine
        .submit(JobSpec::new(
            JobRequest::Trash {
                targets: vec![vp(&format!("/{keep_name}"))],
            },
            ConflictPolicy::Fail,
        ))
        .expect("submit");

    let state = engine.wait(id).expect("terminal state");
    assert!(
        matches!(state, JobState::CompletedWithErrors | JobState::Failed),
        "refused trash must not look like clean success, got {state:?}"
    );

    let summary = engine.job(id).expect("job");
    assert!(
        summary.failure_count >= 1,
        "item/job must record failure, failure_count={}",
        summary.failure_count
    );
    let failures = engine.failures(id, 0, 1).expect("item failure");
    let reason = failures.failures[0].error.to_string();
    assert!(
        reason.contains("refused") && !reason.contains("Shift+Delete"),
        "{reason}"
    );
    assert!(
        keep_os.exists(),
        "refused trash must leave the original path alone"
    );
    assert!(
        trash.moved_paths().is_empty(),
        "refusal must not record a successful move"
    );
    assert_eq!(
        counting.delete_calls(),
        0,
        "trash MUST NOT call VfsProvider::delete"
    );
}

/// Spec: Trash is observable on the job surface — verb + progress in items.
#[test]
fn trash_is_observable_on_the_job_surface() {
    let dir = tempfile::tempdir().expect("tempdir");
    let names = ["one.txt", "two.txt", "three.txt"];
    for (i, name) in names.iter().enumerate() {
        seed_file(dir.path(), name, format!("body-{i}").as_bytes());
    }
    let fixture_total = names.len() as u64;

    let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
    let trash = Arc::new(FakeTrash::new());
    let engine = Engine::new(provider as Arc<_>, |_| {}).with_trash(trash as Arc<_>);

    let targets: Vec<VPath> = names.iter().map(|n| vp(&format!("/{n}"))).collect();
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Trash { targets },
            ConflictPolicy::Fail,
        ))
        .expect("submit");

    // Observable immediately after submit (and still after settle).
    let listed = engine.jobs();
    assert_eq!(listed.len(), 1, "Query/jobs must list the trash job");
    assert_eq!(listed[0].verb, "trash");
    assert_eq!(
        listed[0].progress.items_total, fixture_total,
        "progress total must come from the fixture target count"
    );

    let summary = engine.job(id).expect("job");
    assert_eq!(summary.verb, "trash");
    assert_eq!(summary.progress.items_total, fixture_total);

    assert_eq!(engine.wait(id), Some(JobState::Completed));
    let settled = engine.job(id).expect("job");
    assert_eq!(settled.verb, "trash");
    assert_eq!(settled.progress.items_done, fixture_total);
    assert_eq!(settled.progress.items_total, fixture_total);
}
