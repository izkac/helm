//! UX audit E4/E7: non-mutating skips avoid per-file mutation fences.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use quickthorn_ops::{
    ConflictDecision, ConflictPolicy, Engine, JobRequest, JobSpec, JobState, Journal,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{VPath, VfsProvider};
use std::sync::Arc;

fn vp(path: &str) -> VPath {
    VPath::parse(path).expect("path")
}

#[test]
fn phase3_skips_use_bounded_checkpoints_and_recover_byte_work() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("queue.jsonl");
    let mut builder = FakeVfs::builder().dir("/src").dir("/dst");
    let mut sources = Vec::new();
    for index in 0..300 {
        let source = format!("/src/{index:03}");
        builder = builder
            .file_with_content(&source, vec![1; 500])
            .file_with_content(&format!("/dst/{index:03}"), vec![2; 50]);
        sources.push(vp(&source));
    }
    let vfs = Arc::new(builder.build());
    let engine = Engine::open(
        vfs.clone() as Arc<_>,
        Journal::open(&path).expect("journal"),
        |_| {},
    )
    .expect("engine");
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources,
                destination: vp("/dst"),
            },
            ConflictPolicy::Skip,
        ))
        .expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
    let summary = engine.job(id).expect("job");
    assert_eq!(summary.progress.bytes_done, 0);
    assert_eq!(summary.progress.bytes_skipped, Some(150_000));
    assert_eq!(summary.skipped, 300);
    assert_eq!(summary.failure_count, 0);
    let text = std::fs::read_to_string(&path).expect("journal text");
    let starts = text
        .lines()
        .filter(|line| line.contains("\"Starting\"") || line.contains("\"Started\""))
        .count();
    assert_eq!(
        starts, 0,
        "known non-mutating skips must not create per-file mutation fences"
    );
    let recovered = quickthorn_ops::replay(&path).expect("replay");
    assert_eq!(recovered.jobs[0].bytes_skipped, Some(150_000));
    assert_eq!(recovered.jobs[0].skipped, 300);
    assert_eq!(vfs.metadata(&vp("/dst/299")).expect("target").size, 50);

    // A kill may leave a complete prefix and a torn next line from the
    // bounded write. Replay counts that prefix, then rechecks the remainder.
    drop(engine);
    let mut finished = 0;
    let mut prefix = String::new();
    for line in text.lines() {
        if line.contains("\"Finished\"") {
            finished += 1;
            if finished == 80 {
                prefix.push_str(&line[..line.len() / 2]);
                break;
            }
        }
        prefix.push_str(line);
        prefix.push('\n');
    }
    assert_eq!(finished, 80);
    std::fs::write(&path, prefix).expect("simulate torn owned journal");
    let recovered = quickthorn_ops::replay(&path).expect("torn replay");
    assert_eq!(recovered.jobs[0].skipped, 79);
    assert_eq!(recovered.jobs[0].bytes_skipped, Some(79 * 500));
    let engine = Engine::open(
        vfs.clone() as Arc<_>,
        Journal::open(&path).expect("reopen"),
        |_| {},
    )
    .expect("recover");
    engine.resume_recovered();
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
    assert_eq!(
        engine
            .job(id)
            .expect("recovered job")
            .progress
            .bytes_skipped,
        Some(150_000)
    );
    assert_eq!(
        vfs.metadata(&vp("/dst/299")).expect("target retained").size,
        50
    );
}

#[test]
fn phase3_skip_all_rechecks_an_absent_target() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .dir("/dst")
            .file_with_content("/src/a", vec![1; 500])
            .file_with_content("/src/b", vec![3; 800])
            .file_with_content("/dst/a", vec![2; 50])
            .file_with_content("/dst/b", vec![4; 80])
            .build(),
    );
    let engine = Engine::new(vfs.clone() as Arc<_>, |_| {});
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/src/a"), vp("/src/b")],
                destination: vp("/dst"),
            },
            ConflictPolicy::Ask,
        ))
        .expect("submit");
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    vfs.delete(&vp("/dst/b"), quickthorn_vfs::DeleteMode::Single)
        .expect("remove collision");
    engine
        .resolve_conflict(id, ConflictDecision::Skip, true)
        .expect("skip all");
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
    let summary = engine.job(id).expect("job");
    assert_eq!(summary.skipped, 1);
    assert_eq!(summary.progress.bytes_skipped, Some(500));
    assert_eq!(summary.progress.bytes_done, 800);
    assert_eq!(
        vfs.metadata(&vp("/dst/b")).expect("copied target").size,
        800
    );
}
