//! A kill between the records of one submission. The queue may only run a
//! complete plan, and never report a job as completed that did part of its work.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::Path;
use std::sync::Arc;

use quickthorn_api::JobId;
use quickthorn_ops::{
    ConflictPolicy, Engine, JobRequest, JobSpec, JobState, Journal, ProviderIdentity,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{VPath, VfsError, VfsProvider};
use serde_json::Value;

const NAMES: [&str; 3] = ["a.txt", "b.txt", "c.txt"];

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("valid test path")
}

fn fixture() -> Arc<FakeVfs> {
    let mut builder = FakeVfs::builder().dir("/src").dir("/dst");
    for name in NAMES {
        builder = builder.file_with_content(&format!("/src/{name}"), name);
    }
    Arc::new(builder.build())
}

fn engine(vfs: &Arc<FakeVfs>, queue: &Path) -> Engine {
    Engine::open_with_provider_identity(
        Arc::clone(vfs) as Arc<_>,
        ProviderIdentity::new("fake:torn-submission"),
        Journal::open(queue).expect("open journal"),
        |_| {},
    )
    .expect("open engine")
}

fn copy() -> JobSpec {
    JobSpec::new(
        JobRequest::Copy {
            sources: NAMES
                .iter()
                .map(|name| vp(&format!("/src/{name}")))
                .collect(),
            destination: vp("/dst"),
        },
        ConflictPolicy::Fail,
    )
}

/// The journal as a kill would leave it: `items` plan records after `job`'s
/// `Submitted`, and nothing later.
fn cut_submission(queue: &Path, job: JobId, items: usize) {
    let text = std::fs::read_to_string(queue).expect("read journal");
    let mut kept = String::new();
    let mut left = None;
    for line in text.lines() {
        let record: Value = serde_json::from_str(line).expect("whole record");
        if left == Some(0) {
            break;
        }
        if let Some(left) = &mut left {
            assert!(
                record.get("Item").is_some() || record.get("ReverseItem").is_some(),
                "the plan has more than {items} items: {line}"
            );
            *left -= 1;
        }
        if record["Submitted"]["job"] == job.get() {
            left = Some(items);
        }
        kept.push_str(line);
        kept.push('\n');
    }
    assert_eq!(left, Some(0), "the submission was found and cut");
    std::fs::write(queue, kept).expect("cut journal");
}

fn copied(vfs: &FakeVfs) -> usize {
    NAMES
        .iter()
        .filter(|name| vfs.metadata(&vp(&format!("/dst/{name}"))).is_ok())
        .count()
}

#[test]
fn a_copy_killed_while_its_plan_is_written_still_copies_every_file() {
    // All three items but no `Planned` is a torn submission too.
    for written in 0..=NAMES.len() {
        let dir = tempfile::tempdir().expect("tempdir");
        let queue = dir.path().join("queue.jsonl");
        let id = {
            let engine = engine(&fixture(), &queue);
            let id = engine.submit(copy()).expect("submit");
            engine.wait(id);
            id
        };
        cut_submission(&queue, id, written);

        // The kill came before any file was touched.
        let vfs = fixture();
        let engine = engine(&vfs, &queue);
        assert_eq!(copied(&vfs), 0, "opening the queue runs nothing");
        engine.resume_recovered();
        assert_eq!(engine.wait(id), Some(JobState::Completed));
        assert_eq!(copied(&vfs), NAMES.len(), "{written} items were written");
        let progress = engine.job(id).expect("job").progress;
        assert_eq!(progress.items_done, NAMES.len() as u64);
    }
}

#[test]
fn an_undo_killed_while_its_plan_is_written_still_undoes_every_file() {
    for written in 0..=NAMES.len() {
        let dir = tempfile::tempdir().expect("tempdir");
        let queue = dir.path().join("queue.jsonl");
        let vfs = fixture();
        {
            let engine = engine(&vfs, &queue);
            let id = engine.submit(copy()).expect("submit");
            assert_eq!(engine.wait(id), Some(JobState::Completed));
        }
        let undo = {
            // The undo the kill cut off deletes nothing.
            vfs.schedule(FaultRule::fail(
                OpKind::Delete,
                VfsError::Other {
                    message: "killed".into(),
                },
            ));
            let engine = engine(&vfs, &queue);
            let undo = engine.submit_undo().expect("submit undo");
            engine.wait(undo);
            vfs.clear_faults();
            undo
        };
        assert_eq!(copied(&vfs), NAMES.len());
        cut_submission(&queue, undo, written);

        let engine = engine(&vfs, &queue);
        assert_eq!(copied(&vfs), NAMES.len(), "opening the queue runs nothing");
        engine.resume_recovered();
        assert_eq!(engine.wait(undo), Some(JobState::Completed));
        assert_eq!(copied(&vfs), 0, "{written} undo steps were written");
    }
}
