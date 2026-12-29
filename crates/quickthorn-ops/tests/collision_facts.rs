//! Task 6.1: facts belong to the worker's durable collision observation.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
use quickthorn_ops::{
    ConflictDecision, ConflictPolicy, Engine, JobRequest, JobSpec, JobState, Journal,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{LocalProvider, VPath, VfsProvider};
use serde_json::Value;
use std::{path::Path, sync::Arc};

fn vp(path: &str) -> VPath {
    VPath::parse(path).unwrap()
}
fn open(provider: Arc<dyn VfsProvider + Send + Sync>, path: &Path) -> Engine {
    Engine::open(provider, Journal::open(path).unwrap(), |_| {}).unwrap()
}
fn park(engine: &Engine, request: JobRequest) -> quickthorn_api::JobId {
    let id = engine
        .submit(JobSpec::new(request, ConflictPolicy::Ask))
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    id
}
fn record(path: &Path) -> Value {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|value| value.get("Parked").cloned())
        .next_back()
        .unwrap()
}

#[test]
fn collision_facts_native_observation_repark_compact_reopen_and_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("journal.jsonl");
    std::fs::create_dir(dir.path().join("out")).unwrap();
    let payload = b"incoming native content";
    let occupant = b"original destination";
    let next = b"distinct second occupant with a longer payload";
    std::fs::write(dir.path().join("source"), payload).unwrap();
    std::fs::write(dir.path().join("out/source"), occupant).unwrap();
    std::fs::write(dir.path().join("out/chosen"), next).unwrap();
    std::fs::File::options()
        .write(true)
        .open(dir.path().join("source"))
        .unwrap()
        .set_times(
            std::fs::FileTimes::new()
                .set_modified(std::time::UNIX_EPOCH - std::time::Duration::from_secs(86_401)),
        )
        .unwrap();
    let provider = Arc::new(LocalProvider::new(dir.path().to_path_buf()));
    let incoming = provider.metadata(&vp("/source")).unwrap();
    // LocalProvider deliberately reports pre-epoch time as unavailable.
    assert_eq!(incoming.mtime, None);
    let existing = provider.metadata(&vp("/out/source")).unwrap();
    let id = {
        let engine = open(provider.clone(), &path);
        let history = engine
            .submit(JobSpec::new(
                JobRequest::CreateFile {
                    path: vp("/history"),
                },
                ConflictPolicy::Fail,
            ))
            .unwrap();
        assert_eq!(engine.wait(history), Some(JobState::Completed));
        let id = park(
            &engine,
            JobRequest::Copy {
                sources: vec![vp("/source")],
                destination: vp("/out"),
            },
        );
        let first = engine.job(id).unwrap();
        let facts = record(&path);
        assert_eq!(facts["incoming"]["size"], incoming.size);
        assert_eq!(
            facts["incoming"]["modified"],
            serde_json::to_value(incoming.mtime).unwrap()
        );
        assert_eq!(facts["observed"]["size"], existing.size);
        assert_eq!(
            facts["observed"]["modified"],
            serde_json::to_value(existing.mtime).unwrap()
        );
        engine
            .resolve_conflict_named_observed(id, "chosen", Some(first.generation))
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        let second = engine.job(id).unwrap();
        assert_ne!(second.generation, first.generation);
        assert_eq!(second.parked_on.as_ref().unwrap().target, "/out/chosen");
        assert_eq!(record(&path)["observed"]["size"], next.len() as u64);
        id
    };
    // Neither reopen nor compact may replace the captured question with today's occupant.
    let before = record(&path);
    std::fs::write(dir.path().join("out/chosen"), b"changed externally").unwrap();
    assert!(Journal::open(&path).unwrap().compact().unwrap());
    let engine = open(provider, &path);
    assert_eq!(record(&path), before);
    let recovered = engine.job(id).unwrap().parked_on.unwrap();
    assert_eq!(
        serde_json::to_value(recovered.collision.incoming).unwrap(),
        before["incoming"]
    );
    assert_eq!(
        serde_json::to_value(recovered.collision.observed).unwrap(),
        before["observed"]
    );
    assert_eq!(
        engine.job(id).unwrap().parked_on.unwrap().collision.size,
        next.len() as u64
    );
    engine
        .resolve_conflict(id, ConflictDecision::Overwrite, false)
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    assert_eq!(
        std::fs::read(dir.path().join("out/chosen")).unwrap(),
        payload
    );
    assert_eq!(
        std::fs::read(dir.path().join("out/source")).unwrap(),
        occupant
    );
    assert_eq!(std::fs::read(dir.path().join("source")).unwrap(), payload);
}

#[test]
fn collision_facts_action_semantics_and_unavailable_legacy_records() {
    for action in ["directory", "pack", "create", "move-directory"] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.jsonl");
        let vfs = Arc::new(
            FakeVfs::builder()
                .dir("/tree")
                .file_with_content("/tree/child", b"tree bytes".to_vec())
                .file_with_content("/source", b"member bytes are not archive bytes".to_vec())
                .dir("/out")
                .file_with_content("/out/taken.zip", b"occupant".to_vec())
                .build(),
        );
        let request = match action {
            "directory" => JobRequest::Mkdir {
                path: vp("/out/taken.zip"),
            },
            "pack" => JobRequest::Pack {
                sources: vec![vp("/source")],
                destination: vp("/out/taken.zip"),
            },
            "create" => JobRequest::CreateFile {
                path: vp("/out/taken.zip"),
            },
            _ => JobRequest::MoveTo {
                source: vp("/tree"),
                target: vp("/out/taken.zip"),
            },
        };
        let id = {
            let engine = open(vfs.clone(), &path);
            park(&engine, request)
        };
        let facts = record(&path);
        assert_eq!(
            facts["incoming"]["kind"],
            if action.contains("directory") {
                "Directory"
            } else {
                "File"
            }
        );
        assert_eq!(
            facts["incoming"]["size"],
            if action == "create" {
                Value::from(0)
            } else {
                Value::Null
            }
        );
        assert!(facts["incoming"]["modified"].is_null());
        assert_eq!(facts["observed"]["size"], b"occupant".len() as u64);
        // Existing format 6 records had no fact extensions. Restore that exact shape.
        let old = std::fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|line| {
                let mut value: Value = serde_json::from_str(line).unwrap();
                if let Some(parked) = value.get_mut("Parked").and_then(Value::as_object_mut) {
                    parked.remove("incoming");
                    parked.remove("observed");
                }
                serde_json::to_string(&value).unwrap()
            })
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        std::fs::write(&path, old).unwrap();
        vfs.schedule(FaultRule::fail(
            OpKind::Metadata,
            quickthorn_vfs::VfsError::Other {
                message: "no refresh".into(),
            },
        ));
        let engine = open(vfs.clone(), &path);
        assert_eq!(engine.job(id).unwrap().state, JobState::AwaitingDecision);
        assert!(vfs.fault_reports().iter().all(|r| r.calls_seen == 0));
        let collision = engine.job(id).unwrap().parked_on.unwrap().collision;
        assert!(collision.incoming.is_none());
        let observed = collision.observed.unwrap();
        assert_eq!(observed.kind, quickthorn_api::FileInformationKind::File);
        assert_eq!(observed.size, Some(b"occupant".len() as u64));
        assert_eq!(observed.modified, None);
    }
}
