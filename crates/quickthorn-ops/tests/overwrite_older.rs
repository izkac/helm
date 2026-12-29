//! Phase 5: conditional overwrite uses fresh provider facts, never UI guesses.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
use quickthorn_ops::{
    ConflictDecision, ConflictPolicy, Engine, JobRequest, JobSpec, JobState, Journal,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::{VPath, VfsProvider};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
};

fn vp(path: &str) -> VPath {
    VPath::parse(path).unwrap()
}
struct TimedVfs {
    inner: FakeVfs,
    times: Mutex<BTreeMap<String, Option<i64>>>,
    writes: AtomicUsize,
}
impl TimedVfs {
    fn fixture() -> Arc<Self> {
        let mut builder = FakeVfs::builder().dir("/out");
        let mut times = BTreeMap::new();
        for (name, time) in [
            ("a", Some(50)),
            ("b", Some(100)),
            ("c", Some(150)),
            ("d", None),
        ] {
            builder = builder
                .file_with_content(&format!("/{name}"), b"incoming".to_vec())
                .file_with_content(&format!("/out/{name}"), b"existing".to_vec());
            times.insert(format!("/{name}"), Some(100));
            times.insert(format!("/out/{name}"), time);
        }
        Arc::new(Self {
            inner: builder.build(),
            times: Mutex::new(times),
            writes: AtomicUsize::new(0),
        })
    }
    fn bytes(&self, path: &str) -> Vec<u8> {
        self.inner.read(&vp(path)).unwrap().read_to_end().unwrap()
    }
}
impl VfsProvider for TimedVfs {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        self.inner.capabilities()
    }
    fn list(
        &self,
        p: &VPath,
        o: quickthorn_vfs::ListOptions,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::ListingStream> {
        self.inner.list(p, o)
    }
    fn metadata(&self, p: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        let mut meta = self.inner.metadata(p)?;
        meta.mtime = self
            .times
            .lock()
            .unwrap()
            .get(&p.display())
            .copied()
            .flatten();
        Ok(meta)
    }
    fn read(&self, p: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::ReadHandle> {
        self.inner.read(p)
    }
    fn write(
        &self,
        p: &VPath,
        o: quickthorn_vfs::WriteOptions,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::WriteHandle> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.inner.write(p, o)
    }
    fn mkdir(&self, p: &VPath) -> quickthorn_vfs::Result<()> {
        self.inner.mkdir(p)
    }
    fn delete(&self, p: &VPath, m: quickthorn_vfs::DeleteMode) -> quickthorn_vfs::Result<()> {
        self.inner.delete(p, m)
    }
    fn rename(
        &self,
        a: &VPath,
        b: &VPath,
        o: quickthorn_vfs::RenameOptions,
    ) -> quickthorn_vfs::Result<()> {
        self.inner.rename(a, b, o)
    }
}
fn request(names: &[&str]) -> JobRequest {
    JobRequest::Copy {
        sources: names.iter().map(|n| vp(&format!("/{n}"))).collect(),
        destination: vp("/out"),
    }
}

#[test]
fn phase5_apply_to_all_overwrites_only_older_and_preserves_equal_newer_unknown() {
    let vfs = TimedVfs::fixture();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("journal.jsonl");
    let id = {
        let engine = Engine::open(vfs.clone(), Journal::open(&path).unwrap(), |_| {}).unwrap();
        let id = engine
            .submit(JobSpec::new(
                request(&["a", "b", "c", "d"]),
                ConflictPolicy::Ask,
            ))
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        assert_eq!(
            engine.job(id).unwrap().decisions.unwrap(),
            quickthorn_api::ParkedDecisions::Collision(quickthorn_api::ConflictDecisions {
                overwrite: quickthorn_api::DecisionAvailability::Available,
                overwrite_older: Some(quickthorn_api::DecisionAvailability::Available),
                skip: quickthorn_api::DecisionAvailability::Available,
                rename: quickthorn_api::DecisionAvailability::Available,
                fail: quickthorn_api::DecisionAvailability::Available,
                supplied_name: quickthorn_api::DecisionAvailability::Available,
            })
        );
        engine
            .resolve_conflict(id, ConflictDecision::OverwriteOlder, true)
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
        let job = engine.job(id).unwrap();
        assert_eq!(job.skipped, 2);
        assert_eq!(job.failure_count, 1);
        assert_eq!(vfs.bytes("/out/a"), b"incoming");
        for name in ["b", "c", "d"] {
            assert_eq!(vfs.bytes(&format!("/out/{name}")), b"existing");
        }
        id
    };
    assert!(std::fs::read_to_string(&path)
        .unwrap()
        .contains("OverwriteOlder"));
    Journal::open(&path).unwrap().compact().unwrap();
    let reopened = Engine::open(vfs.clone(), Journal::open(&path).unwrap(), |_| {}).unwrap();
    assert_eq!(
        reopened.job(id).unwrap().state,
        JobState::CompletedWithErrors
    );
    assert_eq!(vfs.bytes("/out/a"), b"incoming");
}

#[test]
fn phase5_destination_becoming_newer_while_parked_is_rechecked() {
    let vfs = TimedVfs::fixture();
    let engine = Engine::new(vfs.clone(), |_| {});
    let id = engine
        .submit(JobSpec::new(request(&["a"]), ConflictPolicy::Ask))
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    vfs.times.lock().unwrap().insert("/out/a".into(), Some(200));
    engine
        .resolve_conflict(id, ConflictDecision::OverwriteOlder, false)
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
    assert_eq!(engine.job(id).unwrap().skipped, 1);
    assert_eq!(vfs.bytes("/out/a"), b"existing");
}

#[test]
fn phase5_unknown_timestamp_is_unavailable_and_cannot_be_resolved_as_older() {
    let vfs = TimedVfs::fixture();
    let engine = Engine::new(vfs.clone(), |_| {});
    let id = engine
        .submit(JobSpec::new(request(&["d"]), ConflictPolicy::Ask))
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    let quickthorn_api::ParkedDecisions::Collision(choices) =
        engine.job(id).unwrap().decisions.unwrap()
    else {
        panic!("collision")
    };
    assert!(matches!(
        choices.overwrite_older,
        Some(quickthorn_api::DecisionAvailability::Unavailable { .. })
    ));
    assert!(engine
        .resolve_conflict(id, ConflictDecision::OverwriteOlder, false)
        .is_err());
    assert_eq!(vfs.bytes("/out/d"), b"existing");
}

#[test]
fn phase5_submit_time_policy_and_move_preserve_nonolder_sources() {
    let vfs = TimedVfs::fixture();
    let engine = Engine::new(vfs.clone(), |_| {});
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Move {
                sources: vec![vp("/a"), vp("/b"), vp("/c")],
                destination: vp("/out"),
            },
            ConflictPolicy::OverwriteOlder,
        ))
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
    assert!(vfs.metadata(&vp("/a")).is_err());
    assert_eq!(vfs.bytes("/out/a"), b"incoming");
    for name in ["b", "c"] {
        assert_eq!(vfs.bytes(&format!("/{name}")), b"incoming");
        assert_eq!(vfs.bytes(&format!("/out/{name}")), b"existing");
    }
}

#[test]
fn phase5_changed_type_or_lost_timestamp_refuses_before_opening_a_writer() {
    for directory in [false, true] {
        let vfs = TimedVfs::fixture();
        let engine = Engine::new(vfs.clone(), |_| {});
        let id = engine
            .submit(JobSpec::new(request(&["a"]), ConflictPolicy::Ask))
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        if directory {
            vfs.inner
                .delete(&vp("/out/a"), quickthorn_vfs::DeleteMode::Single)
                .unwrap();
            vfs.inner.mkdir(&vp("/out/a")).unwrap();
        } else {
            vfs.times.lock().unwrap().insert("/out/a".into(), None);
        }
        engine
            .resolve_conflict(id, ConflictDecision::OverwriteOlder, false)
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
        assert_eq!(engine.job(id).unwrap().failure_count, 1);
        assert_eq!(vfs.writes.load(Ordering::SeqCst), 0);
        assert_eq!(vfs.bytes("/a"), b"incoming");
        if directory {
            assert!(vfs.metadata(&vp("/out/a")).unwrap().is_dir());
        } else {
            assert_eq!(vfs.bytes("/out/a"), b"existing");
        }
    }
}
