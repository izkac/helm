//! Per-item choices agree with the real answer boundary and retain source ownership.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
use quickthorn_api::{DecisionAvailability, ParkedDecisions};
use quickthorn_ops::{
    ConflictDecision, ConflictPolicy, Engine, ErrorPolicy, FailureDecision, JobRequest, JobSpec,
    JobState,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{VPath, VfsError, VfsProvider};
use std::sync::Arc;

struct ReadOnce {
    inner: Arc<FakeVfs>,
    fail: std::sync::atomic::AtomicBool,
    metadata_fail_at: std::sync::atomic::AtomicUsize,
    write_fail: std::sync::atomic::AtomicBool,
    translation_fail: std::sync::atomic::AtomicBool,
    list_fail: std::sync::atomic::AtomicBool,
    rename_targets: std::sync::Mutex<Vec<VPath>>,
}
impl ReadOnce {
    fn new(inner: Arc<FakeVfs>, fail: bool, metadata_at: usize) -> Self {
        Self {
            inner,
            fail: std::sync::atomic::AtomicBool::new(fail),
            metadata_fail_at: std::sync::atomic::AtomicUsize::new(metadata_at),
            write_fail: std::sync::atomic::AtomicBool::new(false),
            translation_fail: std::sync::atomic::AtomicBool::new(false),
            list_fail: std::sync::atomic::AtomicBool::new(false),
            rename_targets: std::sync::Mutex::new(Vec::new()),
        }
    }
}
impl VfsProvider for ReadOnce {
    fn list(
        &self,
        path: &VPath,
        opts: quickthorn_vfs::ListOptions,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::ListingStream> {
        if path == &vp("/tree")
            && self
                .list_fail
                .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Err(VfsError::Other {
                message: "expansion scan before children".into(),
            });
        }
        self.inner.list(path, opts)
    }
    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        if path == &vp("/a")
            && self
                .metadata_fail_at
                .fetch_sub(1, std::sync::atomic::Ordering::SeqCst)
                == 1
        {
            return Err(VfsError::Other {
                message: "same-path validation failed before rename".into(),
            });
        }
        self.inner.metadata(path)
    }
    fn observe_identity(
        &self,
        path: &VPath,
    ) -> quickthorn_vfs::Result<Option<quickthorn_vfs::ObjectIdentity>> {
        self.inner.observe_identity(path)
    }
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        quickthorn_vfs::Capabilities {
            metadata_no_follow: false,
            read_bounded_no_follow: false,
            ..self.inner.capabilities()
        }
    }
    fn read(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::ReadHandle> {
        if path == &vp("/a") && self.fail.swap(false, std::sync::atomic::Ordering::SeqCst) {
            return Err(VfsError::Other {
                message: "one transient source-open failure".into(),
            });
        }
        self.inner.read(path)
    }
    fn write(
        &self,
        path: &VPath,
        opts: quickthorn_vfs::WriteOptions,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::WriteHandle> {
        if self
            .write_fail
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Err(VfsError::Other {
                message: "write refused before staged publication".into(),
            });
        }
        self.inner.write(path, opts)
    }
    fn mkdir(&self, path: &VPath) -> quickthorn_vfs::Result<()> {
        self.inner.mkdir(path)
    }
    fn delete(&self, path: &VPath, mode: quickthorn_vfs::DeleteMode) -> quickthorn_vfs::Result<()> {
        self.inner.delete(path, mode)
    }
    fn rename(
        &self,
        source: &VPath,
        target: &VPath,
        opts: quickthorn_vfs::RenameOptions,
    ) -> quickthorn_vfs::Result<()> {
        self.rename_targets.lock().unwrap().push(target.clone());
        self.inner.rename(source, target, opts)
    }
    fn to_os_path(&self, path: &VPath) -> quickthorn_vfs::Result<std::path::PathBuf> {
        if self
            .translation_fail
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Err(VfsError::Other {
                message: "translation refused before trash".into(),
            });
        }
        self.inner.to_os_path(path)
    }
    fn stable_undo_identity(&self) -> Option<String> {
        self.inner.stable_undo_identity()
    }
    fn stash_undo_backup(
        &self,
        path: &VPath,
        tag: &quickthorn_vfs::UndoBackupTag,
    ) -> quickthorn_vfs::Result<()> {
        self.inner.stash_undo_backup(path, tag)
    }
    fn restore_undo_backup(
        &self,
        path: &VPath,
        tag: &quickthorn_vfs::UndoBackupTag,
    ) -> quickthorn_vfs::Result<()> {
        self.inner.restore_undo_backup(path, tag)
    }
    fn discard_undo_backup(
        &self,
        path: &VPath,
        tag: &quickthorn_vfs::UndoBackupTag,
    ) -> quickthorn_vfs::Result<()> {
        self.inner.discard_undo_backup(path, tag)
    }
}

fn seed_completed(engine: &Engine) {
    let seed = engine
        .submit(JobSpec::new(
            JobRequest::CreateFile { path: vp("/seed") },
            ConflictPolicy::Fail,
        ))
        .unwrap();
    assert_eq!(engine.wait(seed), Some(JobState::Completed));
}

fn write_fixture(vfs: &FakeVfs, target: &VPath, content: &[u8]) {
    let mut writer = vfs
        .write(target, quickthorn_vfs::WriteOptions::default())
        .unwrap();
    writer.write_all(content).unwrap();
    writer.finish().unwrap();
}

fn derived_move_scan_failure(reopen: bool) {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/tree")
            .file_with_content("/tree/leaf", b"original tree payload".to_vec())
            .dir("/out")
            .file_with_content("/out/tree", b"original collision".to_vec())
            .build(),
    );
    vfs.schedule(
        FaultRule::fail(
            OpKind::Rename,
            VfsError::CrossDevice {
                from: "/tree".into(),
                to: "derived destination".into(),
            },
        )
        .on_path(&vp("/tree")),
    );
    let provider = Arc::new(ReadOnce::new(vfs.clone(), false, usize::MAX));
    provider
        .list_fail
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue.jsonl");
    let engine = Engine::open(
        provider.clone(),
        quickthorn_ops::Journal::open(&path).unwrap(),
        |_| {},
    )
    .unwrap();
    seed_completed(&engine);
    let id = engine
        .submit(
            JobSpec::new(
                JobRequest::Move {
                    sources: vec![vp("/tree")],
                    destination: vp("/out"),
                },
                ConflictPolicy::Rename,
            )
            .with_error_policy(ErrorPolicy::Ask),
        )
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    let attempted_targets = provider.rename_targets.lock().unwrap().clone();
    assert_eq!(attempted_targets.len(), 1);
    let actual_alternative = attempted_targets[0].clone();
    assert_ne!(actual_alternative, vp("/out/tree"));
    let engine = if reopen {
        drop(engine);
        let mut journal = quickthorn_ops::Journal::open(&path).unwrap();
        assert!(journal.compact().unwrap());
        Engine::open(provider.clone(), journal, |_| {}).unwrap()
    } else {
        engine
    };
    let before = engine.job(id).unwrap();
    assert_eq!(before.parked_failure.as_ref().unwrap().target, "/out/tree");
    let offered = failure_choices(&engine, id).retry;
    write_fixture(
        &vfs,
        &actual_alternative,
        b"new competitor at prior alternative",
    );
    let journal = std::fs::read(&path).unwrap();
    let facts = engine.undo_facts(id).unwrap();
    let answer =
        engine.resolve_failure_observed(id, FailureDecision::Retry, Some(before.generation));
    if answer.is_ok() {
        engine.wait(id).unwrap();
    }
    assert!(answer.is_err(), "Retry accepted: reopen={reopen}, query={offered:?}, actual targets={:?}, source remains={}", provider.rename_targets.lock().unwrap(), vfs.metadata(&vp("/tree/leaf")).is_ok());
    assert!(matches!(offered, DecisionAvailability::Unavailable { reason } if !reason.is_empty()));
    let refused = engine.job(id).unwrap();
    assert_eq!(refused.generation, before.generation);
    assert_eq!(refused.parked_failure, before.parked_failure);
    assert_eq!(refused.progress, before.progress);
    assert_eq!(refused.failure_count, before.failure_count);
    assert_eq!(std::fs::read(&path).unwrap(), journal);
    assert_eq!(engine.undo_facts(id).unwrap(), facts);
    assert_eq!(*provider.rename_targets.lock().unwrap(), attempted_targets);
    assert_eq!(bytes(&vfs, "/tree/leaf"), b"original tree payload");
    assert_eq!(bytes(&vfs, "/out/tree"), b"original collision");
    assert_eq!(
        vfs.read(&actual_alternative)
            .unwrap()
            .read_to_end()
            .unwrap(),
        b"new competitor at prior alternative"
    );
    let published = vfs.inspect(&vp("/out")).unwrap().published;
    assert_eq!(published.len(), [vp("/out/tree"), actual_alternative].len());
    engine
        .resolve_failure_observed(id, FailureDecision::Abort, None)
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::Cancelled));
}

#[test]
fn decision_availability_derived_move_scan_failure_refuses_retry_live() {
    derived_move_scan_failure(false);
}
#[test]
fn decision_availability_derived_move_scan_failure_refuses_retry_reopened() {
    derived_move_scan_failure(true);
}

#[test]
fn decision_availability_named_move_scan_failure_keeps_durable_useful_retry() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/tree")
            .file_with_content("/tree/leaf", b"named tree payload".to_vec())
            .dir("/out")
            .file_with_content("/out/tree", b"original collision".to_vec())
            .build(),
    );
    vfs.schedule(
        FaultRule::fail(
            OpKind::Rename,
            VfsError::CrossDevice {
                from: "/tree".into(),
                to: "chosen destination".into(),
            },
        )
        .on_path(&vp("/tree")),
    );
    let provider = Arc::new(ReadOnce::new(vfs.clone(), false, usize::MAX));
    provider
        .list_fail
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue.jsonl");
    let engine = Engine::open(
        provider.clone(),
        quickthorn_ops::Journal::open(&path).unwrap(),
        |_| {},
    )
    .unwrap();
    seed_completed(&engine);
    let id = engine
        .submit(
            JobSpec::new(
                JobRequest::Move {
                    sources: vec![vp("/tree")],
                    destination: vp("/out"),
                },
                ConflictPolicy::Ask,
            )
            .with_error_policy(ErrorPolicy::Ask),
        )
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    engine
        .resolve_conflict_named_observed(id, "chosen", None)
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    assert_eq!(
        failure_choices(&engine, id).retry,
        DecisionAvailability::Available
    );
    assert_eq!(
        engine.job(id).unwrap().parked_failure.unwrap().target,
        "/out/chosen"
    );
    assert_eq!(
        *provider.rename_targets.lock().unwrap(),
        vec![vp("/out/chosen")]
    );
    drop(engine);
    let mut journal = quickthorn_ops::Journal::open(&path).unwrap();
    assert!(journal.compact().unwrap());
    let engine = Engine::open(provider.clone(), journal, |_| {}).unwrap();
    assert_eq!(
        failure_choices(&engine, id).retry,
        DecisionAvailability::Available
    );
    engine
        .resolve_failure_observed(id, FailureDecision::Retry, None)
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    assert_eq!(
        *provider.rename_targets.lock().unwrap(),
        vec![vp("/out/chosen"), vp("/out/chosen")]
    );
    assert_eq!(bytes(&vfs, "/out/chosen/leaf"), b"named tree payload");
    assert_eq!(bytes(&vfs, "/out/tree"), b"original collision");
    assert!(vfs.metadata(&vp("/tree")).is_err());
    assert_eq!(engine.job(id).unwrap().failure_count, 0);
}

fn torn_scan_answers(appeared: bool) {
    for deferred in [true, false] {
        for decision in [
            FailureDecision::Skip,
            FailureDecision::SkipAll,
            FailureDecision::Abort,
        ] {
            let vfs = Arc::new(
                FakeVfs::builder()
                    .file_with_content("/a", b"valid sibling once".to_vec())
                    .dir("/out")
                    .build(),
            );
            vfs.schedule(
                FaultRule::delay(OpKind::Read, std::time::Duration::ZERO).on_path(&vp("/a")),
            );
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("queue.jsonl");
            let missing = ["/missing", "/also-missing"];
            let id = {
                let engine = Engine::open(
                    vfs.clone(),
                    quickthorn_ops::Journal::open(&path).unwrap(),
                    |_| {},
                )
                .unwrap();
                let spec = JobSpec::new(
                    JobRequest::Copy {
                        sources: std::iter::once(vp("/a"))
                            .chain(missing.iter().map(|path| vp(path)))
                            .collect(),
                        destination: vp("/out"),
                    },
                    ConflictPolicy::Ask,
                )
                .with_error_policy(ErrorPolicy::Ask);
                let id = if deferred {
                    engine.submit_deferred(spec)
                } else {
                    engine.submit(spec)
                }
                .unwrap();
                assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
                assert_eq!(
                    engine.job(id).unwrap().pending_failure_count,
                    missing.len() as u64
                );
                id
            };
            let text = std::fs::read_to_string(&path).unwrap();
            let mut prefix = String::new();
            for line in text.lines() {
                prefix.push_str(line);
                prefix.push('\n');
                if line.contains("\"ScanCoverage\"") {
                    break;
                }
            }
            assert!(!prefix.contains("\"Planned\""));
            std::fs::write(&path, prefix).unwrap();
            let engine = Engine::open(
                vfs.clone(),
                quickthorn_ops::Journal::open(&path).unwrap(),
                |_| {},
            )
            .unwrap();
            seed_completed(&engine);
            assert!(!engine.job(id).unwrap().awaiting_resume);
            assert_eq!(engine.job(id).unwrap().state, JobState::AwaitingDecision);
            assert_eq!(engine.job(id).unwrap().progress.items_total, 1);
            assert_eq!(vfs.fault_reports()[0].calls_seen, 0);
            if appeared {
                for source in missing {
                    write_fixture(&vfs, &vp(source), b"appeared after original question");
                }
            }
            let initial = engine.pending_failures(id, 0, 128).unwrap();
            assert_eq!(initial.len(), missing.len());
            assert_eq!(
                initial
                    .iter()
                    .map(|failure| failure.identity.clone())
                    .collect::<Vec<_>>(),
                (0..missing.len())
                    .map(|ordinal| quickthorn_ops::FailureIdentity::Scan { ordinal })
                    .collect::<Vec<_>>()
            );
            engine.resolve_failure_observed(id, decision, None).unwrap();
            let engine = if decision == FailureDecision::Skip {
                assert_eq!(engine.job(id).unwrap().failure_count, 1);
                assert_eq!(
                    engine.job(id).unwrap().pending_failure_count,
                    missing.len() as u64 - 1
                );
                drop(engine);
                let mut journal = quickthorn_ops::Journal::open(&path).unwrap();
                assert!(journal.compact().unwrap());
                let engine = Engine::open(vfs.clone(), journal, |_| {}).unwrap();
                assert_eq!(engine.job(id).unwrap().failure_count, 1);
                assert_eq!(
                    engine.pending_failures(id, 0, 1).unwrap()[0].identity,
                    initial[1].identity
                );
                engine
                    .resolve_failure_observed(id, FailureDecision::Skip, None)
                    .unwrap();
                engine
            } else {
                engine
            };
            let terminal = if decision == FailureDecision::Abort {
                JobState::Cancelled
            } else {
                JobState::CompletedWithErrors
            };
            assert_eq!(
                engine.wait(id),
                Some(terminal),
                "appeared={appeared}, deferred={deferred}, decision={decision:?}: {:?}",
                engine.job(id)
            );
            let done = engine.job(id).unwrap();
            assert_eq!(done.failure_count, missing.len() as u64);
            assert_eq!(done.pending_failure_count, 0);
            assert_eq!(
                done.progress.items_done,
                u64::from(decision != FailureDecision::Abort)
            );
            assert_eq!(
                vfs.fault_reports()[0].calls_seen,
                u64::from(decision != FailureDecision::Abort)
            );
            if decision != FailureDecision::Abort {
                assert_eq!(bytes(&vfs, "/out/a"), b"valid sibling once");
            } else {
                assert!(vfs.metadata(&vp("/out/a")).is_err());
            }
            for source in missing {
                assert!(vfs.metadata(&vp(&format!("/out{}", source))).is_err());
            }
            drop(engine);
            let mut journal = quickthorn_ops::Journal::open(&path).unwrap();
            assert!(journal.compact().unwrap());
            let engine = Engine::open(vfs.clone(), journal, |_| {}).unwrap();
            let recovered = engine.job(id).unwrap();
            assert_eq!(recovered.state, terminal);
            assert_eq!(recovered.failure_count, missing.len() as u64);
            assert_eq!(recovered.progress.items_done, done.progress.items_done);
            assert_eq!(recovered.progress.items_total, 1);
            assert_eq!(
                vfs.fault_reports()[0].calls_seen,
                u64::from(decision != FailureDecision::Abort)
            );
        }
    }
}

#[test]
fn decision_availability_torn_scan_answers_preserve_missing_sources() {
    torn_scan_answers(false);
}
#[test]
fn decision_availability_torn_scan_answers_preserve_appeared_sources() {
    torn_scan_answers(true);
}

fn failure_choices(engine: &Engine, id: quickthorn_api::JobId) -> quickthorn_api::FailureDecisions {
    let summary = engine.job(id).unwrap();
    let ParkedDecisions::Failure(choices) = summary.decisions.unwrap() else {
        panic!("failure choices")
    };
    assert_eq!(
        engine.pending_failures(id, 0, 1).unwrap()[0]
            .decisions
            .as_ref(),
        Some(&choices)
    );
    assert_eq!(choices.skip, DecisionAvailability::Available);
    assert_eq!(choices.skip_all, DecisionAvailability::Available);
    assert_eq!(choices.abort, DecisionAvailability::Available);
    choices
}

#[test]
fn decision_availability_safe_copy_query_and_answer_survive_reopen_compaction() {
    for reopen in [false, true] {
        let vfs = Arc::new(
            FakeVfs::builder()
                .file_with_content("/a", b"safe retry payload".to_vec())
                .dir("/out")
                .build(),
        );
        let provider = Arc::new(ReadOnce::new(vfs.clone(), true, usize::MAX));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.jsonl");
        let engine = Engine::open(
            provider.clone(),
            quickthorn_ops::Journal::open(&path).unwrap(),
            |_| {},
        )
        .unwrap();
        seed_completed(&engine);
        let id = engine
            .submit(
                JobSpec::new(
                    JobRequest::Copy {
                        sources: vec![vp("/a")],
                        destination: vp("/out"),
                    },
                    ConflictPolicy::Ask,
                )
                .with_error_policy(ErrorPolicy::Ask),
            )
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        let engine = if reopen {
            drop(engine);
            let mut journal = quickthorn_ops::Journal::open(&path).unwrap();
            assert!(journal.compact().unwrap());
            Engine::open(provider, journal, |_| {}).unwrap()
        } else {
            engine
        };
        let before = engine.job(id).unwrap();
        assert!(!before.awaiting_resume);
        assert!(before.parked_on.is_none());
        assert_eq!(
            before.parked_failure.as_ref().unwrap().source.as_deref(),
            Some("/a")
        );
        assert_eq!(
            failure_choices(&engine, id).retry,
            DecisionAvailability::Available
        );
        assert!(engine
            .resolve_conflict(id, ConflictDecision::Skip, true)
            .is_err());
        assert!(engine
            .resolve_conflict_named_observed(id, "wrong-kind", None)
            .is_err());
        assert!(engine
            .resolve_failure_observed(id, FailureDecision::SkipAll, Some(before.generation + 1))
            .is_err());
        assert_eq!(engine.job(id).unwrap().generation, before.generation);
        assert!(vfs.metadata(&vp("/out/a")).is_err());
        engine
            .resolve_failure_observed(id, FailureDecision::Retry, Some(before.generation))
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::Completed));
        let done = engine.job(id).unwrap();
        assert_eq!(bytes(&vfs, "/out/a"), b"safe retry payload");
        assert_eq!(done.progress.items_done, 1);
        assert_eq!(done.progress.bytes_done, b"safe retry payload".len() as u64);
        assert_eq!(done.failure_count, 0);
        assert!(done.decisions.is_none());
    }
}

#[test]
fn decision_availability_same_path_move_pre_call_refusal_has_useful_retry() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a", b"original retained".to_vec())
            .build(),
    );
    let provider = Arc::new(ReadOnce::new(vfs.clone(), false, 3));
    let engine = Engine::new(provider, |_| {});
    let id = engine
        .submit(
            JobSpec::new(
                JobRequest::Rename {
                    from: vp("/a"),
                    to: vp("/a"),
                },
                ConflictPolicy::Ask,
            )
            .with_error_policy(ErrorPolicy::Ask),
        )
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    assert_eq!(
        failure_choices(&engine, id).retry,
        DecisionAvailability::Available
    );
    assert_eq!(
        engine.job(id).unwrap().parked_failure.unwrap().retry_proof,
        quickthorn_ops::RetryProof::BeforeMutation
    );
    engine
        .resolve_failure_observed(id, FailureDecision::Retry, None)
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    assert_eq!(bytes(&vfs, "/a"), b"original retained");
    assert_eq!(engine.job(id).unwrap().progress.items_done, 1);
}

#[test]
fn decision_availability_move_cleanup_is_unavailable_without_query_io_or_recopy() {
    for reopen in [false, true] {
        for answer in [FailureDecision::Skip, FailureDecision::Abort] {
            let vfs = Arc::new(
                FakeVfs::builder()
                    .file_with_content("/a", b"copied once".to_vec())
                    .dir("/out")
                    .build(),
            );
            vfs.schedule(
                FaultRule::fail(
                    OpKind::Rename,
                    VfsError::CrossDevice {
                        from: "/a".into(),
                        to: "/out/a".into(),
                    },
                )
                .on_path(&vp("/a")),
            );
            vfs.schedule(
                FaultRule::fail(
                    OpKind::Delete,
                    VfsError::Other {
                        message: "uncertain source cleanup".into(),
                    },
                )
                .on_path(&vp("/a")),
            );
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("queue.jsonl");
            let engine = Engine::open(
                vfs.clone(),
                quickthorn_ops::Journal::open(&path).unwrap(),
                |_| {},
            )
            .unwrap();
            seed_completed(&engine);
            let id = engine
                .submit(
                    JobSpec::new(
                        JobRequest::Move {
                            sources: vec![vp("/a")],
                            destination: vp("/out"),
                        },
                        ConflictPolicy::Ask,
                    )
                    .with_error_policy(ErrorPolicy::Ask),
                )
                .unwrap();
            assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
            let engine = if reopen {
                drop(engine);
                let mut journal = quickthorn_ops::Journal::open(&path).unwrap();
                assert!(journal.compact().unwrap());
                Engine::open(vfs.clone(), journal, |_| {}).unwrap()
            } else {
                engine
            };
            for op in [
                OpKind::Metadata,
                OpKind::Read,
                OpKind::Write,
                OpKind::Delete,
                OpKind::Rename,
                OpKind::List,
            ] {
                vfs.schedule(
                    FaultRule::fail(
                        op,
                        VfsError::Other {
                            message: "query must not call provider".into(),
                        },
                    )
                    .after_calls(u64::MAX),
                );
            }
            let before_reports = vfs.fault_reports();
            let before = engine.job(id).unwrap();
            let journal = std::fs::read(&path).unwrap();
            let facts = engine.undo_facts(id).unwrap();
            assert!(
                matches!(failure_choices(&engine, id).retry, DecisionAvailability::Unavailable { reason } if reason.contains("deletion"))
            );
            assert_eq!(vfs.fault_reports(), before_reports);
            assert_eq!(
                before.parked_failure.as_ref().unwrap().identity,
                quickthorn_ops::FailureIdentity::Item { index: 1, end: 2 }
            );
            assert!(!before.awaiting_resume);
            assert!(engine
                .resolve_failure_observed(id, FailureDecision::Retry, Some(before.generation))
                .is_err());
            let refused = engine.job(id).unwrap();
            assert_eq!(refused.generation, before.generation);
            assert_eq!(refused.decisions, before.decisions);
            assert_eq!(refused.parked_failure, before.parked_failure);
            assert_eq!(refused.progress, before.progress);
            assert_eq!(std::fs::read(&path).unwrap(), journal);
            assert_eq!(engine.undo_facts(id).unwrap(), facts);
            assert_eq!(vfs.fault_reports(), before_reports);
            for target in ["/a", "/out/a"] {
                assert_eq!(bytes(&vfs, target), b"copied once");
            }
            engine
                .resolve_failure_observed(id, answer, Some(before.generation))
                .unwrap();
            assert_eq!(
                engine.wait(id),
                Some(if answer == FailureDecision::Abort {
                    JobState::Cancelled
                } else {
                    JobState::CompletedWithErrors
                })
            );
            let done = engine.job(id).unwrap();
            assert_eq!(done.progress.items_done, 2);
            assert_eq!(done.progress.bytes_done, b"copied once".len() as u64);
            assert_eq!(done.failure_count, 1);
            for target in ["/a", "/out/a"] {
                assert_eq!(bytes(&vfs, target), b"copied once");
            }
            drop(engine);
            let mut journal = quickthorn_ops::Journal::open(&path).unwrap();
            assert!(journal.compact().unwrap());
            let engine = Engine::open(vfs, journal, |_| {}).unwrap();
            assert_eq!(engine.job(id).unwrap().failure_count, 1);
            assert_eq!(
                engine.job(id).unwrap().progress.items_done,
                done.progress.items_done
            );
            assert!(engine.job(id).unwrap().decisions.is_none());
        }
    }
}

#[test]
fn decision_availability_query_has_typed_collision_choices() {
    use quickthorn_api::{DecisionAvailability, ParkedDecisions};
    let vfs = cycle_fixture();
    let engine = Engine::new(vfs, |_| {});
    let id = cycle(&engine);
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    let ParkedDecisions::Collision(choices) = engine.job(id).unwrap().decisions.unwrap() else {
        panic!("collision choices")
    };
    assert!(
        matches!(choices.supplied_name, DecisionAvailability::Unavailable { reason } if !reason.is_empty())
    );
    assert!(matches!(
        choices.rename,
        DecisionAvailability::Unavailable { .. }
    ));
    assert_eq!(choices.skip, DecisionAvailability::Available);
    assert_eq!(choices.fail, DecisionAvailability::Available);
}

fn vp(path: &str) -> VPath {
    VPath::parse(path).unwrap()
}
fn bytes(vfs: &FakeVfs, path: &str) -> Vec<u8> {
    vfs.read(&vp(path)).unwrap().read_to_end().unwrap()
}
fn cycle_fixture() -> Arc<FakeVfs> {
    Arc::new(
        FakeVfs::builder()
            .file_with_content("/a", b"original alpha".to_vec())
            .file_with_content("/b", b"original bravo longer".to_vec())
            .file_with_content("/.quickthorn-mr-0", b"unrelated temp occupant".to_vec())
            .build(),
    )
}
fn cycle(engine: &Engine) -> quickthorn_api::JobId {
    engine
        .submit(
            JobSpec::new(
                JobRequest::MultiRename {
                    pairs: vec![(vp("/a"), vp("/b")), (vp("/b"), vp("/a"))],
                },
                ConflictPolicy::Ask,
            )
            .with_error_policy(ErrorPolicy::Ask),
        )
        .unwrap()
}

#[test]
fn decision_availability_internal_stage_name_is_refused_before_retarget() {
    let vfs = cycle_fixture();
    let engine = Engine::new(vfs.clone(), |_| {});
    let id = cycle(&engine);
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    let before = engine.job(id).unwrap();
    assert!(engine
        .resolve_conflict_named_observed(id, "chosen", Some(before.generation))
        .is_err());
    assert_eq!(engine.job(id).unwrap().generation, before.generation);
    for (path, expected) in [
        ("/a", &b"original alpha"[..]),
        ("/b", &b"original bravo longer"[..]),
        ("/.quickthorn-mr-0", &b"unrelated temp occupant"[..]),
    ] {
        assert_eq!(bytes(&vfs, path), expected);
    }
    assert!(vfs.metadata(&vp("/chosen")).is_err());
}

#[test]
fn decision_availability_failed_stage_skip_never_consumes_unowned_temp() {
    let vfs = cycle_fixture();
    vfs.schedule(
        FaultRule::fail(
            OpKind::Rename,
            VfsError::Other {
                message: "stage rename response unknown".into(),
            },
        )
        .on_path(&vp("/a")),
    );
    let engine = Engine::new(vfs.clone(), |_| {});
    let id = cycle(&engine);
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    engine
        .resolve_conflict(id, ConflictDecision::Overwrite, false)
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    assert!(engine.job(id).unwrap().parked_failure.is_some());
    engine
        .resolve_failure_observed(id, FailureDecision::Skip, None)
        .unwrap();
    engine.wait(id).unwrap();
    assert_eq!(bytes(&vfs, "/.quickthorn-mr-0"), b"unrelated temp occupant");
    assert_eq!(bytes(&vfs, "/a"), b"original alpha");
    // A successful sibling stage may retain its own original under its temp.
    assert_eq!(bytes(&vfs, "/.quickthorn-mr-1"), b"original bravo longer");
    assert!(vfs.metadata(&vp("/b")).is_err());
}

#[test]
fn decision_availability_unattended_derived_stage_name_never_consumes_unowned_temp() {
    let vfs = cycle_fixture();
    let engine = Engine::new(vfs.clone(), |_| {});
    let id = engine
        .submit(JobSpec::new(
            JobRequest::MultiRename {
                pairs: vec![(vp("/a"), vp("/b")), (vp("/b"), vp("/a"))],
            },
            ConflictPolicy::Rename,
        ))
        .unwrap();
    engine.wait(id).unwrap();
    assert_eq!(bytes(&vfs, "/.quickthorn-mr-0"), b"unrelated temp occupant");
    assert_eq!(bytes(&vfs, "/a"), b"original alpha");
    assert_eq!(bytes(&vfs, "/.quickthorn-mr-1"), b"original bravo longer");
    assert!(vfs.metadata(&vp("/b")).is_err());
    assert_eq!(engine.job(id).unwrap().state, JobState::CompletedWithErrors);
}

#[cfg(windows)]
#[test]
fn decision_availability_native_invalid_leaf_refuses_before_answer() {
    let fixture = tempfile::tempdir().unwrap();
    std::fs::create_dir(fixture.path().join("out")).unwrap();
    std::fs::write(fixture.path().join("source"), b"native source").unwrap();
    std::fs::write(fixture.path().join("out/source"), b"native occupant").unwrap();
    // Owned, ordinary invalid character only: no device name or escaping path.
    assert!(std::fs::write(fixture.path().join("out/bad?leaf"), b"probe").is_err());
    let path = fixture.path().join("queue.jsonl");
    let engine = Engine::open(
        Arc::new(quickthorn_vfs::LocalProvider::new(
            fixture.path().to_path_buf(),
        )),
        quickthorn_ops::Journal::open(&path).unwrap(),
        |_| {},
    )
    .unwrap();
    let id = engine
        .submit(JobSpec::new(
            JobRequest::Copy {
                sources: vec![vp("/source")],
                destination: vp("/out"),
            },
            ConflictPolicy::Ask,
        ))
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    engine.pause(id).unwrap();
    let before = engine.job(id).unwrap();
    let journal = std::fs::read(&path).unwrap();
    let result = engine.resolve_conflict_named_observed(id, "bad?leaf", Some(before.generation));
    if result.is_ok() {
        assert_eq!(engine.wait(id), Some(JobState::Paused));
    }
    assert_eq!(
        std::fs::read(fixture.path().join("source")).unwrap(),
        b"native source"
    );
    assert_eq!(
        std::fs::read(fixture.path().join("out/source")).unwrap(),
        b"native occupant"
    );
    assert!(
        result.is_err(),
        "provider-invalid basename accepted: {result:?}"
    );
    assert_eq!(std::fs::read(&path).unwrap(), journal);
    assert_eq!(engine.job(id).unwrap().generation, before.generation);
    assert_eq!(engine.job(id).unwrap().parked_on, before.parked_on);
}

#[cfg(windows)]
#[test]
fn decision_availability_native_projection_pure_name_rules() {
    let fixture = tempfile::tempdir().unwrap();
    let provider = quickthorn_vfs::LocalProvider::new(fixture.path().to_path_buf());
    // These calls only project paths; no device filename is ever opened.
    for name in [
        "bad?leaf",
        "bad*leaf",
        "bad:leaf",
        "bad|leaf",
        "bad<leaf",
        "bad>leaf",
        "bad\"leaf",
        "bad\u{1}leaf",
        "trailing.",
        "trailing ",
        "CON",
        "nul.txt",
        "PRN",
        "AUX",
        "COM1.log",
        "LPT9",
        "COM².txt",
        "LPT³",
    ] {
        assert!(
            provider
                .project_os_path(&vp(&format!("/out/{name}")))
                .is_err(),
            "pure projection accepted {name:?}"
        );
    }
    for name in ["chosen.txt", ".hidden", "COM10.txt", "LPT0", "réport-ž"] {
        assert!(
            provider
                .project_os_path(&vp(&format!("/out/{name}")))
                .is_ok(),
            "pure projection refused {name:?}"
        );
    }
    use std::os::windows::ffi::OsStringExt;
    let name = std::ffi::OsString::from_wide(&[
        b'N' as u16,
        b'U' as u16,
        b'L' as u16,
        b'.' as u16,
        0xD800,
    ]);
    assert!(
        provider
            .project_os_path(&VPath::from_segments(vec![name.into()]))
            .is_err(),
        "reserved stem must not be hidden by a non-Unicode extension"
    );
}

#[test]
fn decision_availability_collision_matrix_answers_actual_operation() {
    for kind in ["copy", "move", "create-file", "mkdir", "ensure-dir", "pack"] {
        for directory in [false, true] {
            // EnsureDir merges an existing directory rather than asking.
            if kind == "ensure-dir" && directory {
                continue;
            }
            for answer in ["named", "rename", "overwrite"] {
                let target = match kind {
                    "ensure-dir" => "/out/tree",
                    "pack" => "/out/group.zip",
                    _ => "/out/a",
                };
                let builder = FakeVfs::builder()
                    .file_with_content("/a", b"incoming payload".to_vec())
                    .dir("/tree")
                    .file_with_content("/tree/leaf", b"tree payload".to_vec())
                    .dir("/out");
                let builder = if directory {
                    builder.dir(target).file_with_content(
                        &format!("{target}/keep"),
                        b"directory occupant".to_vec(),
                    )
                } else {
                    builder.file_with_content(target, b"file occupant".to_vec())
                };
                let vfs = Arc::new(builder.build());
                let request = match kind {
                    "copy" => JobRequest::Copy {
                        sources: vec![vp("/a")],
                        destination: vp("/out"),
                    },
                    "move" => JobRequest::Rename {
                        from: vp("/a"),
                        to: vp(target),
                    },
                    "create-file" => JobRequest::CreateFile { path: vp(target) },
                    "mkdir" => JobRequest::Mkdir { path: vp(target) },
                    "ensure-dir" => JobRequest::Copy {
                        sources: vec![vp("/tree")],
                        destination: vp("/out"),
                    },
                    "pack" => JobRequest::Pack {
                        sources: vec![vp("/a")],
                        destination: vp(target),
                    },
                    _ => unreachable!(),
                };
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("queue.jsonl");
                let engine = Engine::open(
                    vfs.clone(),
                    quickthorn_ops::Journal::open(&path).unwrap(),
                    |_| {},
                )
                .unwrap();
                let id = engine
                    .submit(
                        JobSpec::new(request, ConflictPolicy::Ask)
                            .with_error_policy(ErrorPolicy::Ask),
                    )
                    .unwrap();
                assert_eq!(
                    engine.wait(id),
                    Some(JobState::AwaitingDecision),
                    "{kind}/{directory}/{answer}"
                );
                let before = engine.job(id).unwrap();
                let ParkedDecisions::Collision(choices) = before.decisions.clone().unwrap() else {
                    panic!("{kind} collision")
                };
                assert_eq!(choices.supplied_name, DecisionAvailability::Available);
                if kind == "ensure-dir" {
                    assert!(matches!(
                        choices.rename,
                        DecisionAvailability::Unavailable { .. }
                    ));
                    let journal = std::fs::read(&path).unwrap();
                    assert!(engine
                        .resolve_conflict_observed(
                            id,
                            ConflictDecision::Rename,
                            true,
                            Some(before.generation)
                        )
                        .is_err());
                    assert_eq!(engine.job(id).unwrap().generation, before.generation);
                    assert_eq!(std::fs::read(&path).unwrap(), journal);
                } else {
                    assert_eq!(choices.rename, DecisionAvailability::Available);
                }
                assert_eq!(choices.skip, DecisionAvailability::Available);
                assert_eq!(choices.fail, DecisionAvailability::Available);
                if directory {
                    assert!(
                        matches!(choices.overwrite, DecisionAvailability::Unavailable { reason } if !reason.is_empty())
                    );
                    let journal = std::fs::read(&path).unwrap();
                    assert!(engine
                        .resolve_conflict_observed(
                            id,
                            ConflictDecision::Overwrite,
                            true,
                            Some(before.generation)
                        )
                        .is_err());
                    assert_eq!(engine.job(id).unwrap().generation, before.generation);
                    assert_eq!(engine.job(id).unwrap().parked_on, before.parked_on);
                    assert_eq!(std::fs::read(&path).unwrap(), journal);
                    assert_eq!(
                        bytes(&vfs, &format!("{target}/keep")),
                        b"directory occupant"
                    );
                } else {
                    assert_eq!(choices.overwrite, DecisionAvailability::Available);
                }
                assert!(engine
                    .resolve_failure_observed(id, FailureDecision::SkipAll, None)
                    .is_err());
                let output = if answer == "overwrite" && !directory {
                    engine
                        .resolve_conflict_observed(
                            id,
                            ConflictDecision::Overwrite,
                            false,
                            Some(before.generation),
                        )
                        .unwrap();
                    target.to_owned()
                } else if answer == "rename" && kind != "ensure-dir" {
                    engine
                        .resolve_conflict_observed(
                            id,
                            ConflictDecision::Rename,
                            false,
                            Some(before.generation),
                        )
                        .unwrap();
                    match kind {
                        "pack" => "/out/group (2).zip".to_owned(),
                        "ensure-dir" => "/out/tree (2)".to_owned(),
                        _ => "/out/a (2)".to_owned(),
                    }
                } else {
                    let name = if kind == "pack" {
                        "chosen.zip"
                    } else {
                        "chosen"
                    };
                    engine
                        .resolve_conflict_named_observed(id, name, Some(before.generation))
                        .unwrap();
                    format!("/out/{name}")
                };
                assert_eq!(
                    engine.wait(id),
                    Some(JobState::Completed),
                    "{kind}/{directory}/{answer}: {:?}",
                    engine.job(id)
                );
                match kind {
                    "copy" | "move" => assert_eq!(bytes(&vfs, &output), b"incoming payload"),
                    "create-file" => assert!(bytes(&vfs, &output).is_empty()),
                    "mkdir" => assert!(vfs.metadata(&vp(&output)).unwrap().is_dir()),
                    "ensure-dir" => {
                        assert_eq!(bytes(&vfs, &format!("{output}/leaf")), b"tree payload")
                    }
                    "pack" => {
                        let archive =
                            quickthorn_vfs::ZipArchiveProvider::new(vfs.clone(), vp(&output));
                        assert_eq!(
                            archive.read(&vp("/a")).unwrap().read_to_end().unwrap(),
                            b"incoming payload"
                        );
                    }
                    _ => unreachable!(),
                }
                if output != target {
                    if directory {
                        assert_eq!(
                            bytes(&vfs, &format!("{target}/keep")),
                            b"directory occupant"
                        );
                    } else {
                        assert_eq!(bytes(&vfs, target), b"file occupant");
                    }
                }
            }
        }
    }
}

/// F56: an answer for one file, given while the job was paused, was lost when
/// Quickthorn closed, and the job asked the same question again.
#[test]
fn an_answer_for_one_file_survives_a_restart_and_answers_only_that_file() {
    for (decision, first, beside) in [
        (ConflictDecision::Skip, "old a", None),
        (ConflictDecision::Overwrite, "new a", None),
        (ConflictDecision::Rename, "old a", Some("new a")),
    ] {
        let vfs = Arc::new(
            FakeVfs::builder()
                .file_with_content("/a", b"new a".to_vec())
                .file_with_content("/b", b"new b".to_vec())
                .dir("/out")
                .file_with_content("/out/a", b"old a".to_vec())
                .file_with_content("/out/b", b"old b".to_vec())
                .build(),
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.jsonl");
        let id = {
            let engine = Engine::open(
                vfs.clone(),
                quickthorn_ops::Journal::open(&path).unwrap(),
                |_| {},
            )
            .unwrap();
            seed_completed(&engine);
            let id = engine
                .submit(JobSpec::new(
                    JobRequest::Copy {
                        sources: vec![vp("/a"), vp("/b")],
                        destination: vp("/out"),
                    },
                    ConflictPolicy::Ask,
                ))
                .unwrap();
            assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
            engine.pause(id).unwrap();
            engine.resolve_conflict(id, decision, false).unwrap();
            assert_eq!(engine.wait(id), Some(JobState::Paused));
            id
        };
        let mut journal = quickthorn_ops::Journal::open(&path).unwrap();
        assert!(journal.compact().unwrap());
        let engine = Engine::open(vfs.clone(), journal, |_| {}).unwrap();
        assert!(engine.job(id).unwrap().awaiting_resume);
        assert_eq!(bytes(&vfs, "/out/a"), b"old a", "nothing runs by itself");

        engine.resume_recovered_job(id).unwrap();
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        // The next question is about the other file, not the answered one.
        let parked = engine.job(id).unwrap().parked_on.unwrap();
        assert_eq!(parked.target, "/out/b", "{decision:?}");
        assert_eq!(bytes(&vfs, "/out/a"), first.as_bytes(), "{decision:?}");
        assert_eq!(bytes(&vfs, "/out/b"), b"old b", "{decision:?}");
        match beside {
            Some(content) => assert_eq!(bytes(&vfs, "/out/a (2)"), content.as_bytes()),
            None => assert!(vfs.metadata(&vp("/out/a (2)")).is_err()),
        }

        // Asked about the second file and closed unanswered: still a question.
        drop(engine);
        let engine = Engine::open(
            vfs.clone(),
            quickthorn_ops::Journal::open(&path).unwrap(),
            |_| {},
        )
        .unwrap();
        let summary = engine.job(id).unwrap();
        assert_eq!(summary.state, JobState::AwaitingDecision);
        assert_eq!(summary.parked_on.unwrap().target, "/out/b");
        assert_eq!(bytes(&vfs, "/out/b"), b"old b", "{decision:?}");
    }
}

#[test]
fn decision_availability_skipped_stage_dependency_survives_accepted_answer_reopen_compaction() {
    for mode in ["collision-skip-all", "failure-skip", "failure-skip-all"] {
        let vfs = cycle_fixture();
        if mode != "collision-skip-all" {
            vfs.schedule(
                FaultRule::fail(
                    OpKind::Rename,
                    VfsError::Other {
                        message: "stage rename unknown".into(),
                    },
                )
                .on_path(&vp("/a")),
            );
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.jsonl");
        let id = {
            let engine = Engine::open(
                vfs.clone(),
                quickthorn_ops::Journal::open(&path).unwrap(),
                |_| {},
            )
            .unwrap();
            seed_completed(&engine);
            let id = cycle(&engine);
            assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
            if mode != "collision-skip-all" {
                engine
                    .resolve_conflict(id, ConflictDecision::Overwrite, false)
                    .unwrap();
                assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
                assert!(matches!(
                    failure_choices(&engine, id).retry,
                    DecisionAvailability::Unavailable { .. }
                ));
            }
            engine.pause(id).unwrap();
            if mode == "collision-skip-all" {
                engine
                    .resolve_conflict(id, ConflictDecision::Skip, true)
                    .unwrap();
            } else {
                engine
                    .resolve_failure_observed(
                        id,
                        if mode == "failure-skip-all" {
                            FailureDecision::SkipAll
                        } else {
                            FailureDecision::Skip
                        },
                        None,
                    )
                    .unwrap();
            }
            assert_eq!(engine.wait(id), Some(JobState::Paused));
            id
        };
        let mut journal = quickthorn_ops::Journal::open(&path).unwrap();
        assert!(journal.compact().unwrap());
        let engine = Engine::open(vfs.clone(), journal, |_| {}).unwrap();
        assert!(engine.job(id).unwrap().awaiting_resume);
        assert!(engine.job(id).unwrap().decisions.is_none());
        let unrelated = engine
            .submit(JobSpec::new(
                JobRequest::CreateFile {
                    path: vp("/unrelated"),
                },
                ConflictPolicy::Fail,
            ))
            .unwrap();
        assert_eq!(engine.wait(unrelated), Some(JobState::Completed));
        assert_eq!(bytes(&vfs, "/b"), b"original bravo longer");
        assert!(vfs.metadata(&vp("/.quickthorn-mr-1")).is_err());
        engine.resume_recovered_job(id).unwrap();
        assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
        assert_eq!(bytes(&vfs, "/.quickthorn-mr-0"), b"unrelated temp occupant");
        assert_eq!(bytes(&vfs, "/a"), b"original alpha");
        assert_eq!(bytes(&vfs, "/.quickthorn-mr-1"), b"original bravo longer");
        assert!(vfs.metadata(&vp("/b")).is_err());
        let done = engine.job(id).unwrap();
        assert_eq!(
            done.failure_count,
            if mode == "collision-skip-all" { 0 } else { 1 }
        );
        assert_eq!(done.progress.items_done, done.progress.items_total);
    }
}

#[test]
fn decision_availability_positive_attempt_matrix_really_retries() {
    for kind in [
        "copy-overwrite",
        "pack",
        "create-file",
        "mkdir-precall",
        "trash-precall",
        "move-expansion",
    ] {
        let vfs = Arc::new(
            FakeVfs::builder()
                .file_with_content("/a", b"matrix payload".to_vec())
                .dir("/tree")
                .file_with_content("/tree/leaf", b"tree payload".to_vec())
                .dir("/out")
                .file_with_content("/out/a", b"previous payload".to_vec())
                .dir("/existing")
                .build(),
        );
        let provider = Arc::new(ReadOnce::new(
            vfs.clone(),
            matches!(kind, "copy-overwrite" | "pack"),
            usize::MAX,
        ));
        provider
            .write_fail
            .store(kind == "create-file", std::sync::atomic::Ordering::SeqCst);
        provider
            .translation_fail
            .store(kind == "trash-precall", std::sync::atomic::Ordering::SeqCst);
        provider.list_fail.store(
            kind == "move-expansion",
            std::sync::atomic::Ordering::SeqCst,
        );
        if kind == "move-expansion" {
            vfs.schedule(
                FaultRule::fail(
                    OpKind::Rename,
                    VfsError::CrossDevice {
                        from: "/tree".into(),
                        to: "/out/tree".into(),
                    },
                )
                .on_path(&vp("/tree")),
            );
        }
        let request = match kind {
            "copy-overwrite" => JobRequest::Copy {
                sources: vec![vp("/a")],
                destination: vp("/out"),
            },
            "pack" => JobRequest::Pack {
                sources: vec![vp("/a")],
                destination: vp("/out/group.zip"),
            },
            "create-file" => JobRequest::CreateFile {
                path: vp("/out/new"),
            },
            "mkdir-precall" => JobRequest::Mkdir {
                path: vp("/existing"),
            },
            "trash-precall" => JobRequest::Trash {
                targets: vec![vp("/a")],
            },
            "move-expansion" => JobRequest::Move {
                sources: vec![vp("/tree")],
                destination: vp("/out"),
            },
            _ => unreachable!(),
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.jsonl");
        let engine = Engine::open(
            provider.clone(),
            quickthorn_ops::Journal::open(&path).unwrap(),
            |_| {},
        )
        .unwrap()
        .with_provider_identity(quickthorn_ops::ProviderIdentity::new(
            "fake:availability-matrix",
        ));
        // Create the compaction witness before enabling an empty-file fault.
        if kind != "create-file" {
            seed_completed(&engine);
        }
        let id = engine
            .submit(
                JobSpec::new(request, ConflictPolicy::Overwrite)
                    .with_error_policy(ErrorPolicy::Ask),
            )
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision), "{kind}");
        let question = engine.job(id).unwrap().parked_failure.unwrap();
        assert_eq!(
            failure_choices(&engine, id).retry,
            DecisionAvailability::Available,
            "{kind}: {question:?}"
        );
        if kind == "copy-overwrite" {
            assert_eq!(
                question.retry_proof,
                quickthorn_ops::RetryProof::ExactOverwriteRestored
            );
            assert_eq!(bytes(&vfs, "/out/a"), b"previous payload");
        }
        if kind == "mkdir-precall" {
            vfs.delete(&vp("/existing"), quickthorn_vfs::DeleteMode::Single)
                .unwrap();
        }
        // Reopen every positive proof without running a provider action to
        // reconstruct it. CreateFile supplies its own finished witness here.
        if kind == "create-file" {
            seed_completed(&engine);
        }
        drop(engine);
        let mut journal = quickthorn_ops::Journal::open(&path).unwrap();
        assert!(journal.compact().unwrap());
        let engine = Engine::open(provider, journal, |_| {})
            .unwrap()
            .with_provider_identity(quickthorn_ops::ProviderIdentity::new(
                "fake:availability-matrix",
            ));
        assert!(!engine.job(id).unwrap().awaiting_resume);
        assert_eq!(
            failure_choices(&engine, id).retry,
            DecisionAvailability::Available
        );
        engine
            .resolve_failure_observed(id, FailureDecision::Retry, None)
            .unwrap();
        assert_eq!(
            engine.wait(id),
            Some(JobState::Completed),
            "{kind}: {:?}",
            engine.job(id)
        );
        assert_eq!(engine.job(id).unwrap().failure_count, 0);
        match kind {
            "copy-overwrite" => assert_eq!(bytes(&vfs, "/out/a"), b"matrix payload"),
            "pack" => {
                let archive =
                    quickthorn_vfs::ZipArchiveProvider::new(vfs.clone(), vp("/out/group.zip"));
                assert_eq!(
                    archive.read(&vp("/a")).unwrap().read_to_end().unwrap(),
                    b"matrix payload"
                );
            }
            "create-file" => assert!(bytes(&vfs, "/out/new").is_empty()),
            "mkdir-precall" => assert!(vfs.metadata(&vp("/existing")).unwrap().is_dir()),
            "trash-precall" => assert!(vfs.metadata(&vp("/a")).is_err()),
            "move-expansion" => {
                assert_eq!(bytes(&vfs, "/out/tree/leaf"), b"tree payload");
                assert!(vfs.metadata(&vp("/tree")).is_err());
            }
            _ => unreachable!(),
        }
    }
}

#[test]
fn decision_availability_unknown_effect_matrix_never_authorizes_retry() {
    for kind in ["rename", "mkdir", "ensure-dir-replaced", "remove", "trash"] {
        let vfs = Arc::new(
            FakeVfs::builder()
                .file_with_content("/a", b"source payload".to_vec())
                .dir("/tree")
                .file_with_content("/tree/leaf", b"tree payload".to_vec())
                .dir("/out")
                .file_with_content("/out/tree", b"replaced occupant".to_vec())
                .build(),
        );
        let (op, fault_path, request) = match kind {
            "rename" => (
                OpKind::Rename,
                "/a",
                JobRequest::Rename {
                    from: vp("/a"),
                    to: vp("/out/a"),
                },
            ),
            "mkdir" => (
                OpKind::Mkdir,
                "/out/new",
                JobRequest::Mkdir {
                    path: vp("/out/new"),
                },
            ),
            "ensure-dir-replaced" => (
                OpKind::Mkdir,
                "/out/tree",
                JobRequest::Copy {
                    sources: vec![vp("/tree")],
                    destination: vp("/out"),
                },
            ),
            "remove" => (
                OpKind::Delete,
                "/a",
                JobRequest::Delete {
                    targets: vec![vp("/a")],
                    recursive: false,
                },
            ),
            "trash" => (
                OpKind::Delete,
                "/a",
                JobRequest::Trash {
                    targets: vec![vp("/a")],
                },
            ),
            _ => unreachable!(),
        };
        vfs.schedule(
            FaultRule::fail(
                op,
                VfsError::Other {
                    message: format!("provider outcome uncertain for {kind}"),
                },
            )
            .on_path(&vp(fault_path)),
        );
        let engine = Engine::new(vfs.clone(), |_| {});
        let id = engine
            .submit(
                JobSpec::new(request, ConflictPolicy::Overwrite)
                    .with_error_policy(ErrorPolicy::Ask),
            )
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        assert!(
            matches!(failure_choices(&engine, id).retry, DecisionAvailability::Unavailable { reason } if !reason.is_empty())
        );
        let before = engine.job(id).unwrap();
        assert_eq!(
            before.parked_failure.as_ref().unwrap().retry_proof,
            quickthorn_ops::RetryProof::Unknown
        );
        assert!(engine
            .resolve_failure_observed(id, FailureDecision::Retry, Some(before.generation))
            .is_err());
        assert_eq!(engine.job(id).unwrap().generation, before.generation);
        if kind == "ensure-dir-replaced" {
            assert!(!before
                .parked_failure
                .unwrap()
                .unavailable_reasons
                .is_empty());
            assert!(vfs.metadata(&vp("/out/tree")).is_err());
        }
        engine
            .resolve_failure_observed(id, FailureDecision::Abort, None)
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::Cancelled));
        assert_eq!(bytes(&vfs, "/a"), b"source payload");
        assert_eq!(engine.job(id).unwrap().failure_count, 1);
    }
}

#[test]
fn decision_availability_scan_siblings_are_bounded_and_observation_changes() {
    let vfs = Arc::new(FakeVfs::builder().dir("/out").build());
    let engine = Engine::new(vfs.clone(), |_| {});
    let missing: Vec<_> = (0..140).map(|i| vp(&format!("/missing-{i}"))).collect();
    let id = engine
        .submit(
            JobSpec::new(
                JobRequest::Copy {
                    sources: missing.clone(),
                    destination: vp("/out"),
                },
                ConflictPolicy::Ask,
            )
            .with_error_policy(ErrorPolicy::Ask),
        )
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    let before = engine.job(id).unwrap();
    let pending = engine.pending_failures(id, 0, u32::MAX).unwrap();
    assert_eq!(pending.len(), 128);
    assert_eq!(before.pending_failure_count, missing.len() as u64);
    assert!(matches!(
        failure_choices(&engine, id).retry,
        DecisionAvailability::Unavailable { .. }
    ));
    assert!(pending.iter().all(|failure| failure
        .decisions
        .as_ref()
        .is_some_and(|choices| matches!(choices.retry, DecisionAvailability::Unavailable { .. }))));
    engine
        .resolve_failure_observed(id, FailureDecision::Skip, Some(before.generation))
        .unwrap();
    let after = engine.job(id).unwrap();
    assert!(after.generation > before.generation);
    assert_eq!(after.pending_failure_count, missing.len() as u64 - 1);
    assert_ne!(
        after.parked_failure.as_ref().unwrap().identity,
        before.parked_failure.unwrap().identity
    );
    assert!(engine
        .resolve_failure_observed(id, FailureDecision::SkipAll, Some(before.generation))
        .is_err());
    assert_eq!(engine.job(id).unwrap().generation, after.generation);
    engine
        .resolve_failure_observed(id, FailureDecision::SkipAll, Some(after.generation))
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
    assert_eq!(engine.job(id).unwrap().failure_count, missing.len() as u64);
}

#[test]
fn decision_availability_bounds_display_without_rewriting_identity_or_durable_proof() {
    let source = format!("/{}", "ž".repeat(1200));
    let target = format!("/out{source}");
    let message = format!("{}:raw-tail", "超ž".repeat(5000));
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content(&source, b"raw source bytes".to_vec())
            .dir("/out")
            .build(),
    );
    vfs.schedule(
        FaultRule::fail(
            OpKind::Read,
            VfsError::Other {
                message: message.clone(),
            },
        )
        .on_path(&vp(&source)),
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue.jsonl");
    let id = {
        let engine = Engine::open(
            vfs.clone(),
            quickthorn_ops::Journal::open(&path).unwrap(),
            |_| {},
        )
        .unwrap();
        let id = engine
            .submit(
                JobSpec::new(
                    JobRequest::Copy {
                        sources: vec![vp(&source)],
                        destination: vp("/out"),
                    },
                    ConflictPolicy::Ask,
                )
                .with_error_policy(ErrorPolicy::Ask),
            )
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        let failure = engine.job(id).unwrap().parked_failure.unwrap();
        assert!(failure.reason.chars().count() <= 1024);
        assert_eq!(failure.source.as_deref(), Some(source.as_str()));
        assert_eq!(failure.target, target);
        assert_eq!(
            failure_choices(&engine, id).retry,
            DecisionAvailability::Available
        );
        id
    };
    let journal = std::fs::read_to_string(&path).unwrap();
    assert!(
        !journal.contains("\"decisions\""),
        "query annotations cannot become replay permission"
    );
    let raw = quickthorn_ops::replay(&path).unwrap();
    let pending = raw
        .jobs
        .iter()
        .find(|job| job.id == id)
        .unwrap()
        .pending_failures
        .values()
        .next()
        .unwrap();
    assert!(pending.reason.contains(&message));
    assert!(pending.decisions.is_none());
    let engine = Engine::open(vfs, quickthorn_ops::Journal::open(&path).unwrap(), |_| {}).unwrap();
    let pending = engine.pending_failures(id, 0, 1).unwrap().remove(0);
    assert_eq!(pending.source.as_deref(), Some(source.as_str()));
    assert_eq!(pending.target, target);
    assert!(pending.reason.chars().count() <= 1024);
    assert_eq!(
        pending.decisions.unwrap().retry,
        DecisionAvailability::Available
    );
    assert_eq!(
        serde_json::to_value(DecisionAvailability::Available).unwrap(),
        serde_json::json!("Available")
    );
    assert_eq!(
        serde_json::to_value(DecisionAvailability::Unavailable {
            reason: "unsafe".into()
        })
        .unwrap(),
        serde_json::json!({"Unavailable": {"reason": "unsafe"}})
    );
}
