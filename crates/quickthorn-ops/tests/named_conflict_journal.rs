//! Durable indexed collision decisions through the public Engine and journal.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
use quickthorn_ops::{
    ConflictDecision, ConflictPolicy, Engine, JobRequest, JobSpec, JobState, Journal,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{VPath, VfsError, VfsProvider};
use std::sync::Arc;

fn vp(s: &str) -> VPath {
    VPath::parse(s).unwrap()
}
fn open(vfs: &Arc<FakeVfs>, path: &std::path::Path) -> Engine {
    Engine::open(vfs.clone(), Journal::open(path).unwrap(), |_| {}).unwrap()
}
fn read(vfs: &FakeVfs, path: &str) -> Vec<u8> {
    vfs.read(&vp(path)).unwrap().read_to_end().unwrap()
}
fn fixture() -> Arc<FakeVfs> {
    Arc::new(
        FakeVfs::builder()
            .file_with_content("/a", b"source-alpha".to_vec())
            .file_with_content("/b", b"source-bravo-long".to_vec())
            .dir("/out")
            .file_with_content("/out/a", b"occupant-a".to_vec())
            .file_with_content("/out/b", b"occupant-b-long".to_vec())
            .file_with_content("/out/chosen", b"chosen-occupant-distinct".to_vec())
            .build(),
    )
}
fn submit(engine: &Engine) -> quickthorn_api::JobId {
    engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/a"), vp("/b")],
                destination: vp("/out"),
            },
            ConflictPolicy::Ask,
        ))
        .unwrap()
}

#[test]
fn unanswered_question_survives_reopen_and_named_reparks_without_leaking() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue.jsonl");
    let vfs = fixture();
    let (id, question) = {
        let engine = open(&vfs, &path);
        let id = submit(&engine);
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        (id, engine.job(id).unwrap().parked_on.unwrap())
    };
    // Opening must restore facts, with zero work against the provider.
    vfs.schedule(FaultRule::fail(
        OpKind::Metadata,
        VfsError::Other {
            message: "opening must not rediscover collision".into(),
        },
    ));
    {
        let engine = open(&vfs, &path);
        assert_eq!(engine.job(id).unwrap().state, JobState::AwaitingDecision);
        assert!(!engine.job(id).unwrap().awaiting_resume);
        assert_eq!(engine.job(id).unwrap().parked_on, Some(question.clone()));
        assert!(vfs.fault_reports().iter().all(|r| r.calls_seen == 0));
    }
    // Use a fresh provider with the identical on-disk domain fixture.
    let vfs = fixture();
    {
        let engine = open(&vfs, &path);
        engine
            .resolve_conflict_named_observed(id, "chosen", None)
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        let q = engine.job(id).unwrap().parked_on.unwrap();
        assert_eq!(q.target, "/out/chosen");
        assert_eq!(q.collision.size, read(&vfs, "/out/chosen").len() as u64);
    }
    {
        let engine = open(&vfs, &path);
        assert_eq!(
            engine.job(id).unwrap().parked_on.unwrap().target,
            "/out/chosen"
        );
        engine
            .resolve_conflict_named_observed(id, "exact final ", None)
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        assert_eq!(read(&vfs, "/out/exact final "), read(&vfs, "/a"));
        assert_eq!(engine.job(id).unwrap().parked_on.unwrap().target, "/out/b");
        assert_eq!(engine.job(id).unwrap().progress.items_done, 1);
    }
    {
        let engine = open(&vfs, &path);
        assert_eq!(engine.job(id).unwrap().parked_on.unwrap().target, "/out/b");
        engine
            .resolve_conflict(id, ConflictDecision::Skip, false)
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
        assert_eq!(engine.job(id).unwrap().progress.items_done, 2);
        assert_eq!(engine.job(id).unwrap().skipped, 1);
    }
    assert_eq!(read(&vfs, "/out/a"), b"occupant-a");
    assert_eq!(read(&vfs, "/out/b"), b"occupant-b-long");
    assert_eq!(read(&vfs, "/out/chosen"), b"chosen-occupant-distinct");
}

#[test]
fn decision_records_require_lazy_format_six_and_preserve_old_readability() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue.jsonl");
    let vfs = fixture();
    {
        let engine = open(&vfs, &path);
        let id = submit(&engine);
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    }
    let text = std::fs::read_to_string(&path).unwrap();
    let transition = text
        .find("{\"Version\":6}")
        .expect("new decision format transition");
    assert!(transition < text.find("\"Parked\"").expect("durable pending question"));
    let without = text.replace("{\"Version\":6}\n", "");
    std::fs::write(&path, without).unwrap();
    assert!(quickthorn_ops::replay(&path)
        .unwrap_err()
        .to_string()
        .contains("before format 6 transition"));
    for version in 1..=5 {
        std::fs::write(&path, format!("{{\"Version\":{version}}}\n")).unwrap();
        Journal::open(&path).unwrap();
        assert!(!std::fs::read_to_string(&path)
            .unwrap()
            .contains("{\"Version\":6}"));
    }
}

fn add_history(vfs: &Arc<FakeVfs>, path: &std::path::Path) {
    let engine = open(vfs, path);
    let id = engine
        .submit(JobSpec::new(
            JobRequest::CreateFile {
                path: vp("/history"),
            },
            ConflictPolicy::Fail,
        ))
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
}

#[test]
fn named_cross_device_expansion_reopens_exact_subtree_and_never_repeats_finished_copy() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue.jsonl");
    let alpha = b"move-alpha";
    let bravo = b"move-bravo-distinct";
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src/taken")
            .file_with_content("/src/taken/a", alpha.to_vec())
            .file_with_content("/src/taken/b", bravo.to_vec())
            .dir("/dst")
            .file_with_content("/dst/taken", b"original occupant".to_vec())
            .dir("/dst/occupied")
            .file_with_content("/dst/occupied/keep", b"occupied dir bytes".to_vec())
            .build(),
    );
    add_history(&vfs, &path);
    let id = {
        let engine = open(&vfs, &path);
        let id = engine
            .submit(JobSpec::new(
                JobRequest::Move {
                    sources: vec![vp("/src/taken")],
                    destination: vp("/dst"),
                },
                ConflictPolicy::Ask,
            ))
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        engine
            .resolve_conflict_named_observed(id, "occupied", None)
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        assert_eq!(
            engine.job(id).unwrap().parked_on.unwrap().target,
            "/dst/occupied"
        );
        assert_eq!(read(&vfs, "/dst/occupied/keep"), b"occupied dir bytes");
        assert!(vfs.metadata(&vp("/dst/occupied/a")).is_err());
        vfs.schedule(
            FaultRule::fail(
                OpKind::Rename,
                VfsError::CrossDevice {
                    from: "/src/taken".into(),
                    to: "/dst/chosen".into(),
                },
            )
            .on_path(&vp("/src/taken")),
        );
        vfs.schedule(
            FaultRule::occupy(
                OpKind::NoReplacePublish,
                &vp("/dst/chosen/b"),
                b"publication arrival".to_vec(),
            )
            .on_path(&vp("/dst/chosen/b")),
        );
        engine
            .resolve_conflict_named_observed(id, "chosen", None)
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        assert_eq!(
            engine.job(id).unwrap().parked_on.unwrap().target,
            "/dst/chosen/b"
        );
        assert_eq!(read(&vfs, "/dst/chosen/a"), alpha);
        assert_eq!(read(&vfs, "/src/taken/a"), alpha);
        assert_eq!(read(&vfs, "/src/taken/b"), bravo);
        assert!(vfs.unfired_faults().is_empty());
        id
    };
    let before = quickthorn_ops::replay(&path)
        .unwrap()
        .jobs
        .into_iter()
        .find(|j| j.id == id)
        .unwrap();
    assert!(before
        .items
        .iter()
        .any(|i| i.action() == quickthorn_ops::ItemAction::Remove
            && i.is_guarded()
            && i.target() == &vp("/src/taken/b")));
    assert!(Journal::open(&path).unwrap().compact().unwrap());
    let compacted = std::fs::read_to_string(&path).unwrap();
    let header: serde_json::Value =
        serde_json::from_str(compacted.lines().next().unwrap()).unwrap();
    // The completed history job's outcome summary requires format 13, which
    // also covers the parked decision's format 6 records.
    assert_eq!(header["Version"], 13);
    let after = quickthorn_ops::replay(&path)
        .unwrap()
        .jobs
        .into_iter()
        .find(|j| j.id == id)
        .unwrap();
    assert_eq!(after.items, before.items);
    assert_eq!(after.cursor, before.cursor);
    assert_eq!(after.parked, before.parked);
    vfs.schedule(
        FaultRule::fail(
            OpKind::Read,
            VfsError::Other {
                message: "finished copy repeated".into(),
            },
        )
        .on_path(&vp("/src/taken/a")),
    );
    {
        let engine = open(&vfs, &path);
        assert_eq!(engine.job(id).unwrap().state, JobState::AwaitingDecision);
        assert!(!engine.job(id).unwrap().awaiting_resume);
        engine
            .resolve_conflict_named_observed(id, "renamed-b", None)
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::Completed));
        let summary = engine.job(id).unwrap();
        assert_eq!(summary.progress.items_done, summary.progress.items_total);
        assert_eq!(summary.failure_count, 0);
        assert_eq!(summary.skipped, 0);
    }
    assert!(vfs.fault_reports().last().unwrap().calls_seen == 0);
    assert_eq!(read(&vfs, "/dst/chosen/a"), alpha);
    assert_eq!(read(&vfs, "/dst/chosen/renamed-b"), bravo);
    assert_eq!(read(&vfs, "/dst/chosen/b"), b"publication arrival");
    assert_eq!(read(&vfs, "/dst/taken"), b"original occupant");
    assert!(vfs.metadata(&vp("/src/taken")).is_err());
}

#[test]
fn compacted_named_pack_retains_every_member_and_exact_chosen_archive() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue.jsonl");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a", b"archive alpha".to_vec())
            .file_with_content("/b", b"archive bravo distinct".to_vec())
            .dir("/out")
            .file_with_content("/out/original.zip", b"original zip occupant".to_vec())
            .file_with_content("/out/chosen.zip", b"chosen zip occupant longer".to_vec())
            .build(),
    );
    add_history(&vfs, &path);
    let id = {
        let engine = open(&vfs, &path);
        let id = engine
            .submit(JobSpec::new(
                JobRequest::Pack {
                    sources: vec![vp("/a"), vp("/b")],
                    destination: vp("/out/original.zip"),
                },
                ConflictPolicy::Ask,
            ))
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        engine
            .resolve_conflict_named_observed(id, "chosen.zip", None)
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        id
    };
    assert!(Journal::open(&path).unwrap().compact().unwrap());
    let replay = quickthorn_ops::replay(&path).unwrap();
    let job = replay.jobs.iter().find(|j| j.id == id).unwrap();
    assert_eq!(job.items.len(), ["/a", "/b"].len());
    assert!(job
        .items
        .iter()
        .all(|i| i.target() == &vp("/out/chosen.zip")));
    {
        let engine = open(&vfs, &path);
        assert_eq!(
            engine.job(id).unwrap().parked_on.unwrap().target,
            "/out/chosen.zip"
        );
        engine
            .resolve_conflict_named_observed(id, "final.zip", None)
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::Completed));
        assert_eq!(
            engine.job(id).unwrap().progress.items_done,
            job.items.len() as u64
        );
    }
    let zip = quickthorn_vfs::ZipArchiveProvider::new(vfs.clone(), vp("/out/final.zip"));
    for source in ["/a", "/b"] {
        assert_eq!(
            zip.read(&vp(source)).unwrap().read_to_end().unwrap(),
            read(&vfs, source)
        );
    }
    assert_eq!(read(&vfs, "/out/original.zip"), b"original zip occupant");
    assert_eq!(read(&vfs, "/out/chosen.zip"), b"chosen zip occupant longer");
}

#[test]
fn durable_answer_before_execution_recovers_queued_until_explicit_resume() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue.jsonl");
    let vfs = fixture();
    let id = {
        let engine = open(&vfs, &path);
        let id = submit(&engine);
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        engine.pause(id).unwrap();
        engine
            .resolve_conflict_named_observed(id, " exact queued ", None)
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::Paused));
        id
    };
    let text = std::fs::read_to_string(&path).unwrap();
    let records: Vec<serde_json::Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let named = records.iter().find_map(|r| r.get("NamedResolved")).unwrap();
    assert_eq!(named["index"], 0);
    assert_eq!(
        named["target"]["segments"],
        serde_json::json!(["out", " exact queued "])
    );
    assert!(text.find("{\"Version\":6}").unwrap() < text.find("\"NamedResolved\"").unwrap());
    let without_park_or_declaration = text
        .lines()
        .filter(|line| !line.contains("\"Parked\"") && *line != "{\"Version\":6}")
        .collect::<Vec<_>>()
        .join("\n");
    let invalid_path = dir.path().join("undeclared-named.jsonl");
    std::fs::write(&invalid_path, without_park_or_declaration).unwrap();
    assert!(quickthorn_ops::replay(&invalid_path)
        .unwrap_err()
        .to_string()
        .contains("before format 6 transition"));
    {
        let engine = open(&vfs, &path);
        let job = engine.job(id).unwrap();
        assert_eq!(job.state, JobState::Queued);
        assert!(job.awaiting_resume);
        assert!(job.parked_on.is_none());
        assert!(vfs.metadata(&vp("/out/ exact queued ")).is_err());
        assert_eq!(read(&vfs, "/out/a"), b"occupant-a");
        engine.resume_recovered_job(id).unwrap();
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        assert_eq!(read(&vfs, "/out/ exact queued "), read(&vfs, "/a"));
        assert_eq!(engine.job(id).unwrap().parked_on.unwrap().target, "/out/b");
    }
}
