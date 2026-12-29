//! Delete jobs submit deferred (scan on the worker) so the job — and the
//! activity band's row for it — exists before a large tree is walked. That a
//! deferred job is observable as `Preparing` mid-scan is proven for the shared
//! path by `observation.rs`; this file holds what delete adds to it.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;

use quickthorn_ops::{ConflictPolicy, Engine, JobRequest, JobSpec, JobState, WorkTotal};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{VPath, VfsProvider};

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

#[test]
fn a_deferred_recursive_delete_plans_on_the_worker_and_removes_the_tree() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/tree")
            .dir("/tree/sub")
            .file_with_content("/tree/a.txt", b"a".to_vec())
            .file_with_content("/tree/sub/b.txt", b"b".to_vec())
            .build(),
    );
    let engine = Engine::new(Arc::clone(&vfs) as Arc<_>, |_| {});
    let id = engine
        .submit_deferred(JobSpec::new(
            JobRequest::Delete {
                targets: vec![vp("/tree")],
                recursive: true,
            },
            ConflictPolicy::Fail,
        ))
        .expect("delete is accepted for deferred planning");

    assert_eq!(engine.wait(id), Some(JobState::Completed));
    let observation = engine.observation(id).expect("observation");
    assert_eq!(
        observation.total,
        WorkTotal::Known(4),
        "tree, sub and two files"
    );
    assert!(vfs.metadata(&vp("/tree")).is_err(), "the tree is gone");
}

#[test]
fn a_deferred_delete_with_no_targets_is_refused() {
    let vfs = Arc::new(FakeVfs::builder().build());
    let engine = Engine::new(vfs as Arc<_>, |_| {});
    let refused = engine.submit_deferred(JobSpec::new(
        JobRequest::Trash { targets: vec![] },
        ConflictPolicy::Fail,
    ));
    assert!(refused.is_err());
}
