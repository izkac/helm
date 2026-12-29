//! Ask failures retain unfinished work and the real filesystem state.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
use quickthorn_ops::{ConflictPolicy, Engine, ErrorPolicy, JobRequest, JobSpec, JobState, Journal};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{VPath, VfsError, VfsProvider};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::Arc;

struct TransientRead {
    inner: Arc<FakeVfs>,
    fail: AtomicBool,
    chunk_failure: Arc<AtomicBool>,
    publish_failure: Arc<AtomicBool>,
    fast_mode: AtomicU8,
    fast_calls: AtomicUsize,
    list_failures: AtomicUsize,
    atomic_publish: AtomicBool,
    path_failure: AtomicBool,
}
impl TransientRead {
    fn new(inner: Arc<FakeVfs>) -> Self {
        Self {
            inner,
            fail: AtomicBool::new(false),
            chunk_failure: Arc::new(AtomicBool::new(false)),
            publish_failure: Arc::new(AtomicBool::new(false)),
            fast_mode: AtomicU8::new(0),
            fast_calls: AtomicUsize::new(0),
            list_failures: AtomicUsize::new(0),
            atomic_publish: AtomicBool::new(true),
            path_failure: AtomicBool::new(false),
        }
    }
}
struct TransientSink {
    inner: Option<quickthorn_vfs::WriteHandle>,
    moved: u64,
    chunk_failure: Arc<AtomicBool>,
    publish_failure: Arc<AtomicBool>,
}
impl quickthorn_vfs::WriteSink for TransientSink {
    fn write_chunk(&mut self, bytes: &[u8]) -> quickthorn_vfs::Result<usize> {
        if self.moved >= quickthorn_ops::PROGRESS_STEP
            && self.chunk_failure.swap(false, Ordering::SeqCst)
        {
            return Err(VfsError::Other {
                message: "transient staged chunk refusal".into(),
            });
        }
        let written = self.inner.as_mut().unwrap().write(bytes)?;
        self.moved += written as u64;
        Ok(written)
    }
    fn finish(&mut self) -> quickthorn_vfs::Result<()> {
        self.finish_with_proof().map(|_| ())
    }
    fn finish_with_proof(&mut self) -> quickthorn_vfs::Result<quickthorn_vfs::WritePublication> {
        if self.publish_failure.swap(false, Ordering::SeqCst) {
            return Err(VfsError::Other {
                message: "transient atomic publication refusal".into(),
            });
        }
        self.inner.take().unwrap().finish_with_proof()
    }
    fn abandon(&mut self) {
        self.inner.take();
    }
}
impl VfsProvider for TransientRead {
    fn list(
        &self,
        path: &VPath,
        opts: quickthorn_vfs::ListOptions,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::ListingStream> {
        let fails = |left: usize| left.checked_sub(1);
        if path == &vp("/tree/x")
            && self
                .list_failures
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, fails)
                .is_ok()
        {
            return Err(VfsError::Other {
                message: "transient expansion scan failure before child work".into(),
            });
        }
        self.inner.list(path, opts)
    }
    fn metadata(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        self.inner.metadata(path)
    }
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        let mut caps = self.inner.capabilities();
        caps.metadata_no_follow = false;
        caps.read_bounded_no_follow = false;
        caps.atomic_publish = self.atomic_publish.load(Ordering::SeqCst);
        caps
    }
    fn to_os_path(&self, path: &VPath) -> quickthorn_vfs::Result<std::path::PathBuf> {
        if self.path_failure.swap(false, Ordering::SeqCst) {
            return Err(VfsError::Other {
                message: "translation refused before destructive call".into(),
            });
        }
        self.inner.to_os_path(path)
    }
    fn stable_undo_identity(&self) -> Option<String> {
        self.inner.stable_undo_identity()
    }
    fn fast_copy(
        &self,
        source: &VPath,
        target: &VPath,
        opts: quickthorn_vfs::FastCopyOptions,
        progress: &mut dyn FnMut(quickthorn_vfs::FastCopyProgress) -> bool,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::FastCopyReport> {
        self.fast_calls.fetch_add(1, Ordering::SeqCst);
        if self.fast_mode.load(Ordering::SeqCst) == 0 {
            return self.inner.fast_copy(source, target, opts, progress);
        }
        // A bare provider error deliberately reveals no publication outcome.
        // This hostile implementation really publishes first.
        let bytes = self.inner.read(source)?.read_to_end()?;
        let mut writer = self.inner.write(
            target,
            quickthorn_vfs::WriteOptions {
                staging_tag: opts.staging_tag,
                require_proof: opts.require_proof,
                no_replace: opts.no_replace,
                direct_new_file: opts.direct_new_file,
            },
        )?;
        writer.write_all(&bytes)?;
        writer.finish()?;
        Err(VfsError::Other {
            message: "ambiguous response after fast publication".into(),
        })
    }
    fn read(&self, path: &VPath) -> quickthorn_vfs::Result<quickthorn_vfs::ReadHandle> {
        if path == &vp("/a") && self.fail.swap(false, Ordering::SeqCst) {
            return Err(VfsError::Other {
                message: "one transient read refusal".into(),
            });
        }
        self.inner.read(path)
    }
    fn write(
        &self,
        path: &VPath,
        opts: quickthorn_vfs::WriteOptions,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::WriteHandle> {
        let inner = self.inner.write(path, opts)?;
        if path == &vp("/out/a") || path == &vp("/out/chosen") {
            Ok(quickthorn_vfs::WriteHandle::new(Box::new(TransientSink {
                inner: Some(inner),
                moved: 0,
                chunk_failure: self.chunk_failure.clone(),
                publish_failure: self.publish_failure.clone(),
            })))
        } else {
            Ok(inner)
        }
    }
    fn mkdir(&self, path: &VPath) -> quickthorn_vfs::Result<()> {
        self.inner.mkdir(path)
    }
    fn delete(&self, path: &VPath, mode: quickthorn_vfs::DeleteMode) -> quickthorn_vfs::Result<()> {
        self.inner.delete(path, mode)
    }
    fn rename(
        &self,
        from: &VPath,
        to: &VPath,
        opts: quickthorn_vfs::RenameOptions,
    ) -> quickthorn_vfs::Result<()> {
        self.inner.rename(from, to, opts)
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
    fn discard_incomplete(
        &self,
        path: &VPath,
        tag: &quickthorn_vfs::StagingTag,
    ) -> quickthorn_vfs::Result<()> {
        self.inner.discard_incomplete(path, tag)
    }
}

fn vp(s: &str) -> VPath {
    VPath::parse(s).unwrap()
}
fn fixture() -> Arc<FakeVfs> {
    Arc::new(
        FakeVfs::builder()
            .file_with_content("/a", b"alpha".to_vec())
            .file_with_content("/b", b"bravo-longer".to_vec())
            .dir("/out")
            .build(),
    )
}

#[test]
fn failure_decision_retry_lands_exactly_once_and_skip_abort_finalize() {
    use quickthorn_ops::FailureDecision;
    for decision in [
        FailureDecision::Retry,
        FailureDecision::Skip,
        FailureDecision::SkipAll,
        FailureDecision::Abort,
    ] {
        let vfs = fixture();
        let provider = Arc::new(TransientRead::new(vfs.clone()));
        provider.fail.store(true, Ordering::SeqCst);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.jsonl");
        let engine = Engine::open(provider, Journal::open(&path).unwrap(), |_| {}).unwrap();
        let id = copy(&engine, ErrorPolicy::Ask);
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        let observed = engine.job(id).unwrap();
        assert!(engine
            .resolve_failure_observed(id, decision, Some(observed.generation + 1))
            .is_err());
        assert_eq!(engine.job(id).unwrap().generation, observed.generation);
        engine
            .resolve_failure_observed(id, decision, Some(observed.generation))
            .unwrap();
        let state = engine.wait(id).unwrap();
        if decision == FailureDecision::Retry {
            assert_eq!(state, JobState::Completed);
            assert_eq!(
                vfs.read(&vp("/out/a")).unwrap().read_to_end().unwrap(),
                b"alpha"
            );
            let job = engine.job(id).unwrap();
            assert_eq!(job.failure_count, 0);
            assert_eq!(job.progress.items_done, job.progress.items_total);
            assert_eq!(
                job.progress.bytes_done,
                b"alpha".len() as u64 + b"bravo-longer".len() as u64
            );
        } else {
            assert_eq!(
                state,
                if decision == FailureDecision::Abort {
                    JobState::Cancelled
                } else {
                    JobState::CompletedWithErrors
                }
            );
            assert_eq!(engine.job(id).unwrap().failure_count, 1);
            assert!(vfs.metadata(&vp("/out/a")).is_err());
        }
        let before = engine.job(id).unwrap();
        assert!(engine
            .resolve_failure_observed(id, FailureDecision::Skip, None)
            .is_err());
        drop(engine);
        // Every answered terminal job, including Abort, must be recognized
        // by compaction rather than pinned forever as unfinished work.
        let mut journal = Journal::open(&path).unwrap();
        assert!(
            journal.compact().unwrap(),
            "{decision:?} terminal was pinned"
        );
        drop(journal);
        let recovered = quickthorn_ops::replay(&path).unwrap();
        let job = recovered.jobs.iter().find(|job| job.id == id).unwrap();
        assert_eq!(job.failures, before.failure_count);
        assert_eq!(job.items_done, before.progress.items_done);
        assert!(job.pending_failures.is_empty());
    }
}

#[test]
fn failure_decision_staged_attempt_preserves_completed_sibling_live_and_reopened() {
    for reopen in [false, true] {
        let bytes = vec![b'X'; quickthorn_ops::PROGRESS_STEP as usize + 2 * 64 * 1024];
        let sibling = b"completed sibling baseline";
        let vfs = Arc::new(
            FakeVfs::builder()
                .file_with_content("/a", bytes.clone())
                .file_with_content("/b", sibling.to_vec())
                .dir("/out")
                .build(),
        );
        let provider = Arc::new(TransientRead::new(vfs.clone()));
        provider.chunk_failure.store(true, Ordering::SeqCst);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.jsonl");
        let engine = Engine::open(provider.clone(), Journal::open(&path).unwrap(), |_| {}).unwrap();
        let prior = engine
            .submit(JobSpec::new(
                JobRequest::CreateFile {
                    path: vp("/completed-before-job"),
                },
                ConflictPolicy::Fail,
            ))
            .unwrap();
        assert_eq!(engine.wait(prior), Some(JobState::Completed));
        let id = engine
            .submit(
                JobSpec::new(
                    JobRequest::Copy {
                        sources: vec![vp("/b"), vp("/a")],
                        destination: vp("/out"),
                    },
                    ConflictPolicy::Fail,
                )
                .with_error_policy(ErrorPolicy::Ask),
            )
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        let parked = engine.job(id).unwrap();
        let pending = parked.parked_failure.unwrap();
        assert!(pending.attempt_announced_bytes >= quickthorn_ops::PROGRESS_STEP);
        assert_eq!(
            pending.retry_proof,
            quickthorn_ops::RetryProof::AtomicStagingAbandoned
        );
        assert_eq!(parked.progress.bytes_done, sibling.len() as u64);
        assert_eq!(parked.progress.items_done, 1);
        assert!(vfs.metadata(&vp("/out/a")).is_err());
        let engine = if reopen {
            drop(engine);
            let mut journal = Journal::open(&path).unwrap();
            assert!(journal.compact().unwrap());
            Engine::open(provider.clone(), journal, |_| {}).unwrap()
        } else {
            engine
        };
        assert_eq!(
            engine.job(id).unwrap().progress.bytes_done,
            sibling.len() as u64
        );
        engine
            .resolve_failure_observed(id, quickthorn_ops::FailureDecision::Retry, None)
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::Completed));
        let completed = engine.job(id).unwrap();
        assert_eq!(
            completed.progress.bytes_done,
            sibling.len() as u64 + bytes.len() as u64
        );
        assert_eq!(
            completed.progress.items_done,
            completed.progress.items_total
        );
        assert_eq!(completed.failure_count, 0);
        assert_eq!(
            vfs.read(&vp("/out/a")).unwrap().read_to_end().unwrap(),
            bytes
        );
        assert_eq!(
            vfs.read(&vp("/out/b")).unwrap().read_to_end().unwrap(),
            sibling
        );
        let replay = quickthorn_ops::replay(&path).unwrap();
        let recovered = replay.jobs.iter().find(|job| job.id == id).unwrap();
        assert!(recovered.pending_failures.is_empty());
        assert_eq!(recovered.bytes_done, completed.progress.bytes_done);
        assert_eq!(recovered.items_done, completed.progress.items_done);
        if !reopen {
            assert_eq!(engine.observation(id).unwrap().file_outcomes.succeeded, 2);
        }
    }
}

#[test]
fn failure_decision_legacy_or_invalid_retry_marker_never_grants_permission() {
    for legacy in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.jsonl");
        let vfs = fixture();
        let provider = Arc::new(TransientRead::new(vfs.clone()));
        provider.fail.store(true, Ordering::SeqCst);
        let id = {
            let engine =
                Engine::open(provider.clone(), Journal::open(&path).unwrap(), |_| {}).unwrap();
            let id = copy(&engine, ErrorPolicy::Ask);
            assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
            id
        };
        let journal = std::fs::read_to_string(&path).unwrap();
        let mut lines = Vec::new();
        for line in journal.lines() {
            let mut record: serde_json::Value = serde_json::from_str(line).unwrap();
            if let Some(failure) = record
                .pointer_mut("/PendingFailure/failure")
                .and_then(|v| v.as_object_mut())
            {
                if legacy {
                    failure.remove("retry_proof");
                    failure.remove("attempt_announced_bytes");
                } else {
                    failure.insert("retry_proof".into(), serde_json::json!("Unknown"));
                }
                failure.insert("retry_requested".into(), serde_json::json!(true));
            }
            lines.push(serde_json::to_string(&record).unwrap());
        }
        std::fs::write(&path, format!("{}\n", lines.join("\n"))).unwrap();
        let engine = Engine::open(provider, Journal::open(&path).unwrap(), |_| {}).unwrap();
        let question = engine.job(id).unwrap();
        assert_eq!(question.state, JobState::AwaitingDecision);
        assert_eq!(
            question.parked_failure.unwrap().retry_proof,
            quickthorn_ops::RetryProof::Unknown
        );
        assert!(engine
            .resolve_failure_observed(id, quickthorn_ops::FailureDecision::Retry, None)
            .is_err());
        assert!(vfs.metadata(&vp("/out/a")).is_err());
        engine
            .resolve_failure_observed(id, quickthorn_ops::FailureDecision::Skip, None)
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
    }
}

#[test]
fn failure_decision_default_ask_keeps_fast_path_and_refuses_ambiguous_retry() {
    let vfs = fixture();
    let provider = Arc::new(TransientRead::new(vfs.clone()));
    provider.fast_mode.store(1, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue.jsonl");
    let engine = Engine::open(provider.clone(), Journal::open(&path).unwrap(), |_| {})
        .unwrap()
        .with_provider_identity(quickthorn_ops::ProviderIdentity::new("fake:ambiguous"));
    let prior = engine
        .submit(JobSpec::new(
            JobRequest::CreateFile {
                path: vp("/prior-undo"),
            },
            ConflictPolicy::Fail,
        ))
        .unwrap();
    assert_eq!(engine.wait(prior), Some(JobState::Completed));
    assert!(matches!(
        engine.undo_status(),
        quickthorn_ops::EngineUndoStatus::Ready(_)
    ));
    let id = copy(&engine, ErrorPolicy::Ask);
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    assert_eq!(provider.fast_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        vfs.read(&vp("/out/a")).unwrap().read_to_end().unwrap(),
        b"alpha"
    );
    let before = engine.job(id).unwrap();
    assert_eq!(
        before.parked_failure.as_ref().unwrap().retry_proof,
        quickthorn_ops::RetryProof::Unknown
    );
    assert!(engine
        .resolve_failure_observed(
            id,
            quickthorn_ops::FailureDecision::Retry,
            Some(before.generation)
        )
        .is_err());
    assert_eq!(engine.job(id).unwrap().generation, before.generation);
    assert_eq!(provider.fast_calls.load(Ordering::SeqCst), 1);
    engine
        .resolve_failure_observed(id, quickthorn_ops::FailureDecision::Abort, None)
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::Cancelled));
    assert_eq!(
        vfs.read(&vp("/out/a")).unwrap().read_to_end().unwrap(),
        b"alpha"
    );
    assert!(matches!(
        engine.undo_status(),
        quickthorn_ops::EngineUndoStatus::Unavailable(_)
    ));
}

#[test]
fn failure_decision_move_cleanup_refuses_retry_and_preserves_completed_copy() {
    let vfs = fixture();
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
                message: "source cleanup response unknown".into(),
            },
        )
        .on_path(&vp("/a")),
    );
    let engine = Engine::new(vfs.clone(), |_| {});
    let id = engine
        .submit(
            JobSpec::new(
                JobRequest::Move {
                    sources: vec![vp("/a")],
                    destination: vp("/out"),
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(ErrorPolicy::Ask),
        )
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    let before = engine.job(id).unwrap();
    assert_eq!(before.progress.items_done, 1);
    assert!(engine
        .resolve_failure_observed(id, quickthorn_ops::FailureDecision::Retry, None)
        .is_err());
    assert_eq!(engine.job(id).unwrap().generation, before.generation);
    for path in ["/a", "/out/a"] {
        assert_eq!(
            vfs.read(&vp(path)).unwrap().read_to_end().unwrap(),
            b"alpha"
        );
    }
    engine
        .resolve_failure_observed(id, quickthorn_ops::FailureDecision::Skip, None)
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
    let outcome = engine.observation(id).unwrap().file_outcomes;
    assert_eq!(outcome.succeeded, 1);
    assert_eq!(engine.job(id).unwrap().failure_count, 1);
    assert_eq!(
        engine.job(id).unwrap().progress.bytes_done,
        b"alpha".len() as u64
    );
}

#[test]
fn failure_decision_move_copy_child_retry_keeps_original_move_and_cleanup_exact_once() {
    // Raw move progress includes both Copy and Remove logical work. Compare
    // the retried run with an executed clean run of the identical request;
    // file outcomes and destination content still count one landed file.
    let baseline = fixture();
    baseline.schedule(
        FaultRule::fail(
            OpKind::Rename,
            VfsError::CrossDevice {
                from: "/a".into(),
                to: "/out/a".into(),
            },
        )
        .on_path(&vp("/a")),
    );
    let clean = Engine::new(baseline, |_| {});
    let clean_id = clean
        .submit(
            JobSpec::new(
                JobRequest::Move {
                    sources: vec![vp("/a")],
                    destination: vp("/out"),
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(ErrorPolicy::Ask),
        )
        .unwrap();
    assert_eq!(clean.wait(clean_id), Some(JobState::Completed));
    let clean_progress = clean.job(clean_id).unwrap().progress;
    let vfs = fixture();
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
    let provider = Arc::new(TransientRead::new(vfs.clone()));
    provider.fail.store(true, Ordering::SeqCst);
    let engine = Engine::new(provider, |_| {});
    let id = engine
        .submit(
            JobSpec::new(
                JobRequest::Move {
                    sources: vec![vp("/a")],
                    destination: vp("/out"),
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(ErrorPolicy::Ask),
        )
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    assert_eq!(engine.job(id).unwrap().progress.items_done, 0);
    engine
        .resolve_failure_observed(id, quickthorn_ops::FailureDecision::Retry, None)
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    assert_eq!(
        vfs.read(&vp("/out/a")).unwrap().read_to_end().unwrap(),
        b"alpha"
    );
    assert!(vfs.metadata(&vp("/a")).is_err());
    assert_eq!(engine.job(id).unwrap().failure_count, 0);
    assert_eq!(engine.job(id).unwrap().progress.items_done, 2);
    assert_eq!(
        engine.job(id).unwrap().progress.bytes_done,
        clean_progress.bytes_done
    );
    assert_eq!(engine.observation(id).unwrap().file_outcomes.succeeded, 1);
    assert_eq!(vfs.fault_reports()[0].calls_seen, 1);
}

#[test]
fn failure_decision_named_retry_rechecks_the_exact_target() {
    for new_occupant in [false, true] {
        let vfs = Arc::new(
            FakeVfs::builder()
                .file_with_content("/a", b"source".to_vec())
                .dir("/out")
                .file_with_content("/out/a", b"original occupant".to_vec())
                .build(),
        );
        let provider = Arc::new(TransientRead::new(vfs.clone()));
        provider.publish_failure.store(true, Ordering::SeqCst);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.jsonl");
        let engine = Engine::open(provider.clone(), Journal::open(&path).unwrap(), |_| {}).unwrap();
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
        engine
            .resolve_conflict_named_observed(id, "chosen", None)
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        assert_eq!(
            engine.job(id).unwrap().parked_failure.unwrap().target,
            "/out/chosen"
        );
        drop(engine);
        let engine = Engine::open(provider, Journal::open(&path).unwrap(), |_| {}).unwrap();
        if new_occupant {
            let mut writer = vfs
                .write(&vp("/out/chosen"), quickthorn_vfs::WriteOptions::default())
                .unwrap();
            writer.write_all(b"new occupant").unwrap();
            writer.finish().unwrap();
        }
        engine
            .resolve_failure_observed(id, quickthorn_ops::FailureDecision::Retry, None)
            .unwrap();
        if new_occupant {
            assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
            assert!(engine.job(id).unwrap().parked_failure.is_none());
            assert_eq!(
                vfs.read(&vp("/out/chosen")).unwrap().read_to_end().unwrap(),
                b"new occupant"
            );
            engine
                .resolve_conflict_named_observed(id, "last", None)
                .unwrap();
        }
        assert_eq!(engine.wait(id), Some(JobState::Completed));
        assert_eq!(
            vfs.read(&vp(if new_occupant {
                "/out/last"
            } else {
                "/out/chosen"
            }))
            .unwrap()
            .read_to_end()
            .unwrap(),
            b"source"
        );
        assert_eq!(
            vfs.read(&vp("/out/a")).unwrap().read_to_end().unwrap(),
            b"original occupant"
        );
    }
}

#[test]
fn failure_decision_exact_overwrite_rollback_retries_without_reusing_a_stash() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/a", b"incoming bytes".to_vec())
            .dir("/out")
            .file_with_content("/out/a", b"exact previous bytes".to_vec())
            .build(),
    );
    let provider = Arc::new(TransientRead::new(vfs.clone()));
    provider.publish_failure.store(true, Ordering::SeqCst);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue.jsonl");
    let id = {
        let engine = Engine::open(provider.clone(), Journal::open(&path).unwrap(), |_| {})
            .unwrap()
            .with_provider_identity(quickthorn_ops::ProviderIdentity::new(
                "fake:failure-rollback",
            ));
        let id = engine
            .submit(
                JobSpec::new(
                    JobRequest::Copy {
                        sources: vec![vp("/a")],
                        destination: vp("/out"),
                    },
                    ConflictPolicy::Overwrite,
                )
                .with_error_policy(ErrorPolicy::Ask),
            )
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        assert_eq!(
            engine.job(id).unwrap().parked_failure.unwrap().retry_proof,
            quickthorn_ops::RetryProof::ExactOverwriteRestored
        );
        assert_eq!(
            vfs.read(&vp("/out/a")).unwrap().read_to_end().unwrap(),
            b"exact previous bytes"
        );
        id
    };
    let recovered = quickthorn_ops::replay(&path).unwrap();
    assert!(recovered.pending_backups.is_empty());
    let engine = Engine::open(provider, Journal::open(&path).unwrap(), |_| {})
        .unwrap()
        .with_provider_identity(quickthorn_ops::ProviderIdentity::new(
            "fake:failure-rollback",
        ));
    engine
        .resolve_failure_observed(id, quickthorn_ops::FailureDecision::Retry, None)
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    assert_eq!(
        vfs.read(&vp("/out/a")).unwrap().read_to_end().unwrap(),
        b"incoming bytes"
    );
    assert_eq!(engine.job(id).unwrap().failure_count, 0);
    assert_eq!(engine.job(id).unwrap().progress.items_done, 1);
    assert_eq!(
        engine.job(id).unwrap().progress.bytes_done,
        b"incoming bytes".len() as u64
    );
    assert_eq!(engine.undo_facts(id).unwrap().effects().len(), 1);
}

#[test]
fn failure_decision_duplicate_durable_skip_is_inert() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue.jsonl");
    let vfs = fixture();
    let provider = Arc::new(TransientRead::new(vfs));
    provider.fail.store(true, Ordering::SeqCst);
    let id = {
        let engine = Engine::open(provider, Journal::open(&path).unwrap(), |_| {}).unwrap();
        let id = copy(&engine, ErrorPolicy::Ask);
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        engine
            .resolve_failure_observed(id, quickthorn_ops::FailureDecision::Skip, None)
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
        id
    };
    let mut text = std::fs::read_to_string(&path).unwrap();
    let answer = text
        .lines()
        .find(|line| line.contains("\"FailureResolved\""))
        .unwrap()
        .to_owned();
    text.push_str(&answer);
    text.push('\n');
    std::fs::write(&path, text).unwrap();
    let replay = quickthorn_ops::replay(&path).unwrap();
    let job = replay.jobs.iter().find(|job| job.id == id).unwrap();
    assert_eq!(job.state, JobState::CompletedWithErrors);
    assert_eq!(job.failures, 1);
    assert_eq!(job.items_done, job.items.len() as u64);
}

#[test]
fn failure_decision_repeated_attempt_requires_fresh_observation_and_answer_survives_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue.jsonl");
    let vfs = fixture();
    let provider = Arc::new(TransientRead::new(vfs.clone()));
    provider.fail.store(true, Ordering::SeqCst);
    let id = {
        let engine = Engine::open(provider.clone(), Journal::open(&path).unwrap(), |_| {}).unwrap();
        let id = copy(&engine, ErrorPolicy::Ask);
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        let old = engine.job(id).unwrap();
        provider.fail.store(true, Ordering::SeqCst);
        engine
            .resolve_failure_observed(
                id,
                quickthorn_ops::FailureDecision::Retry,
                Some(old.generation),
            )
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        let fresh = engine.job(id).unwrap();
        assert!(fresh.generation > old.generation);
        assert!(engine
            .resolve_failure_observed(
                id,
                quickthorn_ops::FailureDecision::Skip,
                Some(old.generation)
            )
            .is_err());
        assert_eq!(engine.job(id).unwrap().generation, fresh.generation);
        // Deterministically stop between the durable answer and reexecution.
        engine.pause(id).unwrap();
        engine
            .resolve_failure_observed(id, quickthorn_ops::FailureDecision::Retry, None)
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::Paused));
        id
    };
    let engine = Engine::open(provider, Journal::open(&path).unwrap(), |_| {}).unwrap();
    assert!(engine.job(id).unwrap().parked_failure.is_none());
    // An accepted answer survives, but recovery still waits for the normal
    // explicit resume boundary. Submitting another job must not resume it.
    let other = engine
        .submit(JobSpec::new(
            JobRequest::CreateFile {
                path: vp("/independent-after-reopen"),
            },
            ConflictPolicy::Fail,
        ))
        .unwrap();
    assert_eq!(engine.wait(other), Some(JobState::Completed));
    assert!(
        vfs.metadata(&vp("/out/a")).is_err(),
        "unrelated submission resumed a recovered Retry"
    );
    assert!(engine.job(id).unwrap().awaiting_resume);
    engine.resume_recovered();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    assert_eq!(engine.job(id).unwrap().failure_count, 0);
    assert_eq!(engine.job(id).unwrap().progress.items_done, 2);
    assert_eq!(
        engine.job(id).unwrap().progress.bytes_done,
        b"alpha".len() as u64 + b"bravo-longer".len() as u64
    );
    assert_eq!(
        vfs.read(&vp("/out/a")).unwrap().read_to_end().unwrap(),
        b"alpha"
    );
}

#[test]
fn failure_decision_pack_retries_whole_group_and_empty_create_uses_atomic_proof() {
    let vfs = fixture();
    let provider = Arc::new(TransientRead::new(vfs.clone()));
    provider.fail.store(true, Ordering::SeqCst);
    let engine = Engine::new(provider.clone(), |_| {});
    let id = engine
        .submit(
            JobSpec::new(
                JobRequest::Pack {
                    sources: vec![vp("/b"), vp("/a")],
                    destination: vp("/out/archive.zip"),
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(ErrorPolicy::Ask),
        )
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    let question = engine.job(id).unwrap().parked_failure.unwrap();
    assert_eq!(
        question.identity,
        quickthorn_ops::FailureIdentity::Item { index: 0, end: 2 }
    );
    assert_eq!(
        question.attempt_announced_bytes,
        b"bravo-longer".len() as u64
    );
    engine
        .resolve_failure_observed(id, quickthorn_ops::FailureDecision::Retry, None)
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    let zip = quickthorn_vfs::ZipArchiveProvider::new(vfs.clone(), vp("/out/archive.zip"));
    assert_eq!(
        zip.read(&vp("/a")).unwrap().read_to_end().unwrap(),
        b"alpha"
    );
    assert_eq!(
        zip.read(&vp("/b")).unwrap().read_to_end().unwrap(),
        b"bravo-longer"
    );
    assert_eq!(engine.job(id).unwrap().progress.items_done, 2);
    assert_eq!(
        engine.job(id).unwrap().progress.bytes_done,
        b"alpha".len() as u64 + b"bravo-longer".len() as u64
    );
    assert_eq!(engine.observation(id).unwrap().file_outcomes.succeeded, 2);
    provider.publish_failure.store(true, Ordering::SeqCst);
    let created = engine
        .submit(
            JobSpec::new(
                JobRequest::CreateFile {
                    path: vp("/out/chosen"),
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(ErrorPolicy::Ask),
        )
        .unwrap();
    assert_eq!(engine.wait(created), Some(JobState::AwaitingDecision));
    engine
        .resolve_failure_observed(created, quickthorn_ops::FailureDecision::Retry, None)
        .unwrap();
    assert_eq!(engine.wait(created), Some(JobState::Completed));
    assert_eq!(vfs.metadata(&vp("/out/chosen")).unwrap().size, 0);
}

#[test]
fn failure_decision_move_expansion_scan_retries_only_its_unstarted_item() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/tree")
            .dir("/tree/x")
            .file_with_content("/tree/x/a", b"nested".to_vec())
            .dir("/out")
            .dir("/out/tree")
            .dir("/out/tree/x")
            .build(),
    );
    let provider = Arc::new(TransientRead::new(vfs.clone()));
    // Once while it is planned, which leaves the move whole, and once while it runs.
    provider.list_failures.store(2, Ordering::SeqCst);
    let engine = Engine::new(provider, |_| {});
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
    let before = engine.job(id).unwrap();
    assert_eq!(before.progress.items_done, 0);
    assert_eq!(before.parked_failure.unwrap().scan_coverage[0].0, "/tree/x");
    assert!(vfs.metadata(&vp("/out/tree/x/a")).is_err());
    engine
        .resolve_failure_observed(id, quickthorn_ops::FailureDecision::Retry, None)
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    assert_eq!(
        vfs.read(&vp("/out/tree/x/a"))
            .unwrap()
            .read_to_end()
            .unwrap(),
        b"nested"
    );
    assert!(vfs.metadata(&vp("/tree")).is_err());
    assert_eq!(engine.job(id).unwrap().failure_count, 0);
}

#[test]
fn failure_decision_pre_mutation_directory_and_trash_refusals_can_retry() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/existing")
            .file_with_content("/a", b"alpha".to_vec())
            .build(),
    );
    let provider = Arc::new(TransientRead::new(vfs.clone()));
    let engine = Engine::new(provider.clone(), |_| {});
    let id = engine
        .submit(
            JobSpec::new(
                JobRequest::Mkdir {
                    path: vp("/existing"),
                },
                ConflictPolicy::Overwrite,
            )
            .with_error_policy(ErrorPolicy::Ask),
        )
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    vfs.delete(&vp("/existing"), quickthorn_vfs::DeleteMode::Single)
        .unwrap();
    engine
        .resolve_failure_observed(id, quickthorn_ops::FailureDecision::Retry, None)
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::Completed));
    assert!(vfs.metadata(&vp("/existing")).unwrap().is_dir());
    provider.path_failure.store(true, Ordering::SeqCst);
    let trashed = engine
        .submit(
            JobSpec::new(
                JobRequest::Trash {
                    targets: vec![vp("/a")],
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(ErrorPolicy::Ask),
        )
        .unwrap();
    assert_eq!(engine.wait(trashed), Some(JobState::AwaitingDecision));
    assert_eq!(
        vfs.read(&vp("/a")).unwrap().read_to_end().unwrap(),
        b"alpha"
    );
    engine
        .resolve_failure_observed(trashed, quickthorn_ops::FailureDecision::Retry, None)
        .unwrap();
    assert_eq!(engine.wait(trashed), Some(JobState::Completed));
    assert!(vfs.metadata(&vp("/a")).is_err());
}

#[test]
fn failure_decision_uses_selected_destination_atomic_contract_on_mixed_mounts() {
    for atomic in [true, false] {
        let good = fixture();
        let bad = fixture();
        let good_provider = Arc::new(TransientRead::new(good.clone()));
        let bad_provider = Arc::new(TransientRead::new(bad.clone()));
        bad_provider.atomic_publish.store(false, Ordering::SeqCst);
        if atomic {
            good_provider.publish_failure.store(true, Ordering::SeqCst);
        } else {
            bad_provider.publish_failure.store(true, Ordering::SeqCst);
        }
        let mut table = quickthorn_vfs::MountTable::new();
        table.mount(vp("/good"), good_provider);
        table.mount(vp("/bad"), bad_provider);
        let provider = Arc::new(quickthorn_vfs::MountedProvider::new(table));
        assert!(!provider.capabilities().atomic_publish);
        let engine = Engine::new(provider, |_| {});
        let id = engine
            .submit(
                JobSpec::new(
                    JobRequest::Copy {
                        sources: vec![vp("/good/a")],
                        destination: vp(if atomic { "/good/out" } else { "/bad/out" }),
                    },
                    ConflictPolicy::Fail,
                )
                .with_error_policy(ErrorPolicy::Ask),
            )
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        let decision = if atomic {
            quickthorn_ops::FailureDecision::Retry
        } else {
            quickthorn_ops::FailureDecision::Skip
        };
        if !atomic {
            assert!(engine
                .resolve_failure_observed(id, quickthorn_ops::FailureDecision::Retry, None)
                .is_err());
        }
        engine.resolve_failure_observed(id, decision, None).unwrap();
        assert_eq!(
            engine.wait(id),
            Some(if atomic {
                JobState::Completed
            } else {
                JobState::CompletedWithErrors
            })
        );
        if atomic {
            assert_eq!(
                good.read(&vp("/out/a")).unwrap().read_to_end().unwrap(),
                b"alpha"
            );
        } else {
            assert!(bad.metadata(&vp("/out/a")).is_err());
        }
    }
}

#[test]
fn failure_decision_drained_batch_keeps_each_failure_reachable() {
    let vfs = Arc::new(
        FakeVfs::builder()
            .parallel_items(2)
            .file_with_content("/a", b"alpha".to_vec())
            .file_with_content("/b", b"bravo-longer".to_vec())
            .dir("/out")
            .build(),
    );
    let (a_rule, a_gate) = FaultRule::hang(OpKind::Read);
    let (b_rule, b_gate) = FaultRule::hang(OpKind::Read);
    vfs.schedule(a_rule.on_path(&vp("/a")));
    vfs.schedule(b_rule.on_path(&vp("/b")));
    for source in ["/a", "/b"] {
        vfs.schedule(
            FaultRule::fail(
                OpKind::Read,
                VfsError::Other {
                    message: format!("{source} failure"),
                },
            )
            .on_path(&vp(source)),
        );
    }
    let engine = Engine::new(vfs.clone(), |_| {});
    let id = copy(&engine, ErrorPolicy::Ask);
    assert!(a_gate.wait_until_entered(std::time::Duration::from_secs(5)));
    assert!(b_gate.wait_until_entered(std::time::Duration::from_secs(5)));
    b_gate.release();
    a_gate.release();
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    let first = engine.job(id).unwrap();
    assert_eq!(first.pending_failure_count, 2);
    assert_eq!(
        first.parked_failure.unwrap().identity,
        quickthorn_ops::FailureIdentity::Item { index: 0, end: 1 }
    );
    engine
        .resolve_failure_observed(id, quickthorn_ops::FailureDecision::Retry, None)
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    assert_eq!(engine.job(id).unwrap().pending_failure_count, 2);
    engine
        .resolve_failure_observed(id, quickthorn_ops::FailureDecision::Skip, None)
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    let second = engine.job(id).unwrap();
    assert_eq!(
        second.parked_failure.unwrap().identity,
        quickthorn_ops::FailureIdentity::Item { index: 1, end: 2 }
    );
    assert_eq!(second.failure_count, 1);
    assert_eq!(second.progress.items_done, 1);
    assert!(engine
        .resolve_failure_observed(
            id,
            quickthorn_ops::FailureDecision::Abort,
            Some(first.generation)
        )
        .is_err());
    engine
        .resolve_failure_observed(id, quickthorn_ops::FailureDecision::SkipAll, None)
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
    assert_eq!(engine.job(id).unwrap().failure_count, 2);
    assert_eq!(engine.job(id).unwrap().progress.items_done, 2);
    assert!(vfs.metadata(&vp("/out/a")).is_err());
    assert!(vfs.metadata(&vp("/out/b")).is_err());
}

#[test]
fn failure_decision_mixed_collision_batch_preserves_retry_authority_after_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue.jsonl");
    let vfs = Arc::new(
        FakeVfs::builder()
            .parallel_items(2)
            .file_with_content("/a", b"alpha".to_vec())
            .file_with_content("/b", b"bravo-longer".to_vec())
            .dir("/out")
            .build(),
    );
    let (a_rule, a_gate) = FaultRule::hang(OpKind::Read);
    let (b_rule, b_gate) = FaultRule::hang(OpKind::Read);
    vfs.schedule(a_rule.on_path(&vp("/a")));
    vfs.schedule(b_rule.on_path(&vp("/b")));
    vfs.schedule(
        FaultRule::occupy(
            OpKind::NoReplacePublish,
            &vp("/out/a"),
            b"concurrent occupant".to_vec(),
        )
        .on_path(&vp("/out/a")),
    );
    vfs.schedule(
        FaultRule::fail(
            OpKind::Read,
            VfsError::Other {
                message: "b read failure".into(),
            },
        )
        .on_path(&vp("/b")),
    );
    let id = {
        let engine = Engine::open(vfs.clone(), Journal::open(&path).unwrap(), |_| {}).unwrap();
        let id = engine
            .submit(
                JobSpec::new(
                    JobRequest::Copy {
                        sources: vec![vp("/a"), vp("/b")],
                        destination: vp("/out"),
                    },
                    ConflictPolicy::Ask,
                )
                .with_error_policy(ErrorPolicy::Ask),
            )
            .unwrap();
        assert!(a_gate.wait_until_entered(std::time::Duration::from_secs(5)));
        assert!(b_gate.wait_until_entered(std::time::Duration::from_secs(5)));
        a_gate.release();
        b_gate.release();
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        assert_eq!(
            engine.job(id).unwrap().parked_failure.unwrap().identity,
            quickthorn_ops::FailureIdentity::Item { index: 1, end: 2 }
        );
        engine.pause(id).unwrap();
        engine
            .resolve_failure_observed(id, quickthorn_ops::FailureDecision::Retry, None)
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::Paused));
        id
    };
    let engine = Engine::open(vfs.clone(), Journal::open(&path).unwrap(), |_| {}).unwrap();
    let recovered = engine.job(id).unwrap();
    assert_eq!(recovered.state, JobState::Queued);
    assert!(recovered.awaiting_resume);
    engine.resume_recovered();
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    assert_eq!(
        engine.job(id).unwrap().parked_failure.unwrap().identity,
        quickthorn_ops::FailureIdentity::Item { index: 1, end: 2 }
    );
    engine
        .resolve_failure_observed(id, quickthorn_ops::FailureDecision::Skip, None)
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    assert!(engine.job(id).unwrap().parked_failure.is_none());
    assert_eq!(engine.job(id).unwrap().parked_on.unwrap().target, "/out/a");
    assert_eq!(engine.job(id).unwrap().progress.items_done, 1);
    engine
        .resolve_conflict(id, quickthorn_ops::ConflictDecision::Skip, false)
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
    assert_eq!(engine.job(id).unwrap().failure_count, 1);
    assert_eq!(engine.job(id).unwrap().progress.items_done, 2);
    assert_eq!(
        vfs.read(&vp("/out/a")).unwrap().read_to_end().unwrap(),
        b"concurrent occupant"
    );
    assert!(vfs.metadata(&vp("/out/b")).is_err());
}

#[test]
fn failure_decision_skip_all_is_job_local_and_abort_counts_completed_siblings() {
    for abort in [false, true] {
        let vfs = fixture();
        vfs.schedule(
            FaultRule::fail(
                OpKind::Read,
                VfsError::Other {
                    message: "persistent a refusal".into(),
                },
            )
            .on_path(&vp("/a")),
        );
        vfs.schedule(
            FaultRule::fail(
                OpKind::Read,
                VfsError::Other {
                    message: "persistent b refusal".into(),
                },
            )
            .on_path(&vp("/b")),
        );
        let engine = Engine::new(vfs.clone(), |_| {});
        let id = copy(&engine, ErrorPolicy::Ask);
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        engine
            .resolve_failure_observed(
                id,
                if abort {
                    quickthorn_ops::FailureDecision::Abort
                } else {
                    quickthorn_ops::FailureDecision::SkipAll
                },
                None,
            )
            .unwrap();
        assert_eq!(
            engine.wait(id),
            Some(if abort {
                JobState::Cancelled
            } else {
                JobState::CompletedWithErrors
            })
        );
        assert_eq!(
            engine.job(id).unwrap().failure_count,
            if abort { 1 } else { 2 }
        );
        let other = copy(&engine, ErrorPolicy::Ask);
        assert_eq!(engine.wait(other), Some(JobState::AwaitingDecision));
        assert_eq!(engine.job(other).unwrap().failure_count, 0);
        engine
            .resolve_failure_observed(other, quickthorn_ops::FailureDecision::Abort, None)
            .unwrap();
    }
    let vfs = fixture();
    let provider = Arc::new(TransientRead::new(vfs.clone()));
    provider.fail.store(true, Ordering::SeqCst);
    let engine = Engine::new(provider, |_| {});
    let id = engine
        .submit(
            JobSpec::new(
                JobRequest::Copy {
                    sources: vec![vp("/b"), vp("/a")],
                    destination: vp("/out"),
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(ErrorPolicy::Ask),
        )
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
    engine
        .resolve_failure_observed(id, quickthorn_ops::FailureDecision::Abort, None)
        .unwrap();
    let job = engine.job(id).unwrap();
    assert_eq!(job.state, JobState::Cancelled);
    assert_eq!(job.progress.items_done, job.progress.items_total);
    assert_eq!(job.progress.bytes_done, b"bravo-longer".len() as u64);
    assert_eq!(job.failure_count, 1);
    assert_eq!(engine.observation(id).unwrap().file_outcomes.succeeded, 1);
    assert_eq!(engine.observation(id).unwrap().file_outcomes.failed, 1);
    assert_eq!(
        vfs.read(&vp("/out/b")).unwrap().read_to_end().unwrap(),
        b"bravo-longer"
    );
}
fn copy(engine: &Engine, policy: ErrorPolicy) -> quickthorn_api::JobId {
    engine
        .submit(
            JobSpec::new(
                JobRequest::Copy {
                    sources: vec![vp("/a"), vp("/b")],
                    destination: vp("/out"),
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(policy),
        )
        .unwrap()
}
#[test]
fn ask_failure_is_unfinished_durable_and_wrong_kind_answers_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue.jsonl");
    let vfs = fixture();
    vfs.schedule(
        FaultRule::fail(
            OpKind::Read,
            VfsError::Other {
                message: "read denied alpha".into(),
            },
        )
        .on_path(&vp("/a")),
    );
    let id = {
        let engine = Engine::open(vfs.clone(), Journal::open(&path).unwrap(), |_| {}).unwrap();
        let id = copy(&engine, ErrorPolicy::Ask);
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        let summary = engine.job(id).unwrap();
        assert_eq!(summary.failure_count, 0);
        let pending = summary.parked_failure.unwrap();
        assert_eq!(pending.target, "/out/a");
        assert_eq!(pending.source.as_deref(), Some("/a"));
        assert!(pending.reason.contains("read denied alpha"));
        assert!(engine
            .resolve_conflict(id, quickthorn_ops::ConflictDecision::Skip, false)
            .is_err());
        assert!(engine
            .resolve_conflict_named_observed(id, "other", None)
            .is_err());
        assert_eq!(engine.job(id).unwrap().state, JobState::AwaitingDecision);
        assert!(vfs.metadata(&vp("/out/a")).is_err());
        let other = engine
            .submit(JobSpec::new(
                JobRequest::CreateFile {
                    path: vp("/independent"),
                },
                ConflictPolicy::Fail,
            ))
            .unwrap();
        assert_eq!(engine.wait(other), Some(JobState::Completed));
        assert!(vfs.metadata(&vp("/independent")).is_ok());
        id
    };
    let before = vfs.fault_reports();
    let engine = Engine::open(vfs.clone(), Journal::open(&path).unwrap(), |_| {}).unwrap();
    let summary = engine.job(id).unwrap();
    assert_eq!(summary.state, JobState::AwaitingDecision);
    assert!(!summary.awaiting_resume);
    assert_eq!(summary.parked_failure.unwrap().target, "/out/a");
    assert_eq!(vfs.fault_reports()[0].calls_seen, before[0].calls_seen);
    engine.cancel(id).unwrap();
    assert_eq!(engine.wait(id), Some(JobState::Cancelled));
}

#[test]
fn collision_fail_is_not_a_non_conflict_question() {
    for policy in [ConflictPolicy::Fail, ConflictPolicy::Ask] {
        let vfs = Arc::new(
            FakeVfs::builder()
                .file_with_content("/a", b"source".to_vec())
                .dir("/out")
                .file_with_content("/out/a", b"occupant".to_vec())
                .build(),
        );
        let engine = Engine::new(vfs.clone(), |_| {});
        let id = engine
            .submit(
                JobSpec::new(
                    JobRequest::Copy {
                        sources: vec![vp("/a")],
                        destination: vp("/out"),
                    },
                    policy,
                )
                .with_error_policy(ErrorPolicy::Ask),
            )
            .unwrap();
        if policy == ConflictPolicy::Ask {
            assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
            engine
                .resolve_conflict(id, quickthorn_ops::ConflictDecision::Fail, false)
                .unwrap();
        }
        assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
        assert_eq!(engine.job(id).unwrap().failure_count, 1);
        assert!(engine.job(id).unwrap().parked_failure.is_none());
        assert_eq!(
            vfs.read(&vp("/out/a")).unwrap().read_to_end().unwrap(),
            b"occupant"
        );
    }
}

#[test]
fn continue_and_stop_keep_their_original_effects() {
    for policy in [ErrorPolicy::Continue, ErrorPolicy::Stop] {
        let vfs = fixture();
        vfs.schedule(
            FaultRule::fail(
                OpKind::Read,
                VfsError::Other {
                    message: "alpha failure".into(),
                },
            )
            .on_path(&vp("/a")),
        );
        let engine = Engine::new(vfs.clone(), |_| {});
        let id = copy(&engine, policy);
        let expected = if policy == ErrorPolicy::Continue {
            JobState::CompletedWithErrors
        } else {
            JobState::Failed
        };
        assert_eq!(engine.wait(id), Some(expected));
        let job = engine.job(id).unwrap();
        assert_eq!(job.failure_count, 1);
        assert_eq!(job.pending_failure_count, 0);
        assert!(vfs.metadata(&vp("/out/a")).is_err());
        assert_eq!(
            vfs.metadata(&vp("/out/b")).is_ok(),
            policy == ErrorPolicy::Continue
        );
        if policy == ErrorPolicy::Continue {
            assert_eq!(
                vfs.read(&vp("/out/b")).unwrap().read_to_end().unwrap(),
                b"bravo-longer"
            );
        }
    }
}

#[test]
fn scan_coverage_is_parked_before_work_and_survives_a_torn_planned_barrier() {
    for deferred in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.jsonl");
        let vfs = fixture();
        let id = {
            let engine = Engine::open(vfs.clone(), Journal::open(&path).unwrap(), |_| {}).unwrap();
            let spec = JobSpec::new(
                JobRequest::Copy {
                    sources: vec![vp("/a"), vp("/missing"), vp("/also-missing")],
                    destination: vp("/out"),
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(ErrorPolicy::Ask);
            let id = if deferred {
                engine.submit_deferred(spec)
            } else {
                engine.submit(spec)
            }
            .unwrap();
            assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
            let pending = engine.pending_failures(id, 0, 128).unwrap();
            assert_eq!(pending.len(), ["/missing", "/also-missing"].len());
            assert_eq!(
                pending[0].identity,
                quickthorn_ops::FailureIdentity::Scan { ordinal: 0 }
            );
            assert_eq!(pending[0].target, "/missing");
            assert_eq!(engine.job(id).unwrap().progress.items_done, 0);
            assert!(vfs.metadata(&vp("/out/a")).is_err());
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
        let engine = Engine::open(vfs.clone(), Journal::open(&path).unwrap(), |_| {}).unwrap();
        let job = engine.job(id).unwrap();
        assert_eq!(job.state, JobState::AwaitingDecision);
        assert!(!job.awaiting_resume);
        assert_eq!(job.pending_failure_count, 2);
        assert_eq!(job.progress.items_total, 1);
        assert_eq!(
            engine.pending_failures(id, 0, 1).unwrap()[0].target,
            "/missing"
        );
        assert!(vfs.metadata(&vp("/out/a")).is_err());
    }
}

#[test]
fn ask_is_declared_before_even_a_successful_submission() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue.jsonl");
    let vfs = fixture();
    {
        let engine = Engine::open(vfs, Journal::open(&path).unwrap(), |_| {}).unwrap();
        let id = copy(&engine, ErrorPolicy::Ask);
        assert_eq!(engine.wait(id), Some(JobState::Completed));
    }
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.find("{\"Version\":6}").unwrap() < text.find("\"Submitted\"").unwrap());
    std::fs::write(&path, text.replace("{\"Version\":6}\n", "")).unwrap();
    assert!(quickthorn_ops::replay(&path)
        .unwrap_err()
        .to_string()
        .contains("before format 6 transition"));
}

#[test]
fn parallel_failures_are_all_retained_without_completing_their_items() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue.jsonl");
    let vfs = Arc::new(
        FakeVfs::builder()
            .parallel_items(2)
            .file_with_content("/a", b"alpha".to_vec())
            .file_with_content("/b", b"bravo-longer".to_vec())
            .dir("/out")
            .build(),
    );
    let (rule, gate) = FaultRule::hang(OpKind::Read);
    vfs.schedule(rule);
    vfs.schedule(
        FaultRule::fail(
            OpKind::Read,
            VfsError::Other {
                message: "alpha blocked".into(),
            },
        )
        .on_path(&vp("/a")),
    );
    vfs.schedule(
        FaultRule::fail(
            OpKind::Read,
            VfsError::Other {
                message: "bravo blocked distinctly".into(),
            },
        )
        .on_path(&vp("/b")),
    );
    let id = {
        let engine = Engine::open(vfs.clone(), Journal::open(&path).unwrap(), |_| {}).unwrap();
        let id = copy(&engine, ErrorPolicy::Ask);
        assert!(gate.wait_until_waiting(2, std::time::Duration::from_secs(5)));
        gate.release();
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        let pending = engine.pending_failures(id, 0, 128).unwrap();
        assert_eq!(pending.len(), ["/a", "/b"].len());
        assert_eq!(
            pending[0].identity,
            quickthorn_ops::FailureIdentity::Item { index: 0, end: 1 }
        );
        assert_eq!(
            pending[1].identity,
            quickthorn_ops::FailureIdentity::Item { index: 1, end: 2 }
        );
        assert_eq!(pending[1].source.as_deref(), Some("/b"));
        assert!(pending[1].reason.contains("bravo blocked distinctly"));
        assert_eq!(engine.job(id).unwrap().progress.items_done, 0);
        assert_eq!(engine.observation(id).unwrap().file_outcomes.failed, 0);
        id
    };
    let engine = Engine::open(vfs.clone(), Journal::open(&path).unwrap(), |_| {}).unwrap();
    assert_eq!(engine.pending_failures(id, 0, 128).unwrap().len(), 2);
    assert_eq!(
        engine.job(id).unwrap().parked_failure.unwrap().target,
        "/out/a"
    );
    assert!(vfs.metadata(&vp("/out/a")).is_err());
    assert!(vfs.metadata(&vp("/out/b")).is_err());
}

#[test]
fn move_expansion_retains_all_scan_errors_without_running_partial_copy_or_delete() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue.jsonl");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/tree")
            .dir("/tree/x")
            .dir("/tree/y")
            .file_with_content("/tree/x/a", b"alpha".to_vec())
            .file_with_content("/tree/y/b", b"bravo".to_vec())
            .dir("/out")
            .build(),
    );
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
    for path in ["/tree/x", "/tree/y"] {
        vfs.schedule(
            FaultRule::fail(
                OpKind::List,
                VfsError::Other {
                    message: format!("scan denied {path}"),
                },
            )
            .on_path(&vp(path)),
        );
    }
    let id = {
        let engine = Engine::open(vfs.clone(), Journal::open(&path).unwrap(), |_| {}).unwrap();
        let id = engine
            .submit(
                JobSpec::new(
                    JobRequest::Move {
                        sources: vec![vp("/tree")],
                        destination: vp("/out"),
                    },
                    ConflictPolicy::Fail,
                )
                .with_error_policy(ErrorPolicy::Ask),
            )
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        let question = engine.job(id).unwrap().parked_failure.unwrap();
        assert_eq!(
            question.identity,
            quickthorn_ops::FailureIdentity::Item { index: 0, end: 1 }
        );
        let paths: std::collections::BTreeSet<_> = question
            .scan_coverage
            .iter()
            .map(|e| e.0.as_str())
            .collect();
        assert_eq!(paths, ["/tree/x", "/tree/y"].into_iter().collect());
        assert_eq!(engine.job(id).unwrap().progress.items_done, 0);
        id
    };
    let engine = Engine::open(vfs.clone(), Journal::open(&path).unwrap(), |_| {}).unwrap();
    assert!(
        engine
            .job(id)
            .unwrap()
            .parked_failure
            .unwrap()
            .scan_coverage
            .len()
            >= ["/tree/x", "/tree/y"].len()
    );
    assert!(vfs.metadata(&vp("/out/tree")).is_err());
    assert_eq!(
        vfs.read(&vp("/tree/x/a")).unwrap().read_to_end().unwrap(),
        b"alpha"
    );
    assert_eq!(
        vfs.read(&vp("/tree/y/b")).unwrap().read_to_end().unwrap(),
        b"bravo"
    );
}

#[test]
fn failure_above_interrupted_cursor_retains_its_actual_identity() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue.jsonl");
    let vfs = Arc::new(
        FakeVfs::builder()
            .parallel_items(2)
            .file_with_content("/a", b"alpha".to_vec())
            .file_with_content("/b", b"bravo".to_vec())
            .dir("/out")
            .build(),
    );
    let (a_rule, a_gate) = FaultRule::hang(OpKind::Read);
    vfs.schedule(a_rule.on_path(&vp("/a")));
    let (b_rule, b_gate) = FaultRule::hang(OpKind::Read);
    vfs.schedule(b_rule.on_path(&vp("/b")));
    vfs.schedule(
        FaultRule::fail(
            OpKind::Read,
            VfsError::Other {
                message: "bravo failed above cursor".into(),
            },
        )
        .on_path(&vp("/b")),
    );
    let id = {
        let engine = Engine::open(vfs.clone(), Journal::open(&path).unwrap(), |_| {}).unwrap();
        let id = copy(&engine, ErrorPolicy::Ask);
        assert!(a_gate.wait_until_entered(std::time::Duration::from_secs(5)));
        assert!(b_gate.wait_until_entered(std::time::Duration::from_secs(5)));
        engine.pause(id).unwrap();
        b_gate.release();
        a_gate.release();
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        assert_eq!(
            engine.job(id).unwrap().parked_failure.unwrap().identity,
            quickthorn_ops::FailureIdentity::Item { index: 1, end: 2 }
        );
        assert_eq!(engine.job(id).unwrap().progress.items_done, 0);
        id
    };
    let recovered = quickthorn_ops::replay(&path).unwrap();
    let job = recovered.jobs.iter().find(|j| j.id == id).unwrap();
    assert_eq!(job.cursor, 0);
    let engine = Engine::open(vfs.clone(), Journal::open(&path).unwrap(), |_| {}).unwrap();
    let question = engine.job(id).unwrap().parked_failure.unwrap();
    assert_eq!(
        question.identity,
        quickthorn_ops::FailureIdentity::Item { index: 1, end: 2 }
    );
    assert_eq!(question.source.as_deref(), Some("/b"));
    assert!(question.reason.contains("bravo failed above cursor"));
    assert!(vfs.metadata(&vp("/out/a")).is_err());
    assert!(vfs.metadata(&vp("/out/b")).is_err());
}

#[test]
fn a_failure_after_directory_replacement_retains_the_real_deleted_entry_fact() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue.jsonl");
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/replace", b"deleted occupant".to_vec())
            .build(),
    );
    vfs.schedule(
        FaultRule::fail(
            OpKind::Mkdir,
            VfsError::Other {
                message: "mkdir after delete denied".into(),
            },
        )
        .on_path(&vp("/replace")),
    );
    let id = {
        let engine = Engine::open(vfs.clone(), Journal::open(&path).unwrap(), |_| {}).unwrap();
        let id = engine
            .submit(
                JobSpec::new(
                    JobRequest::Mkdir {
                        path: vp("/replace"),
                    },
                    ConflictPolicy::Overwrite,
                )
                .with_error_policy(ErrorPolicy::Ask),
            )
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        let pending = engine.job(id).unwrap().parked_failure.unwrap();
        assert!(!pending.unavailable_reasons.is_empty());
        assert!(!engine
            .undo_facts(id)
            .unwrap()
            .unavailable_reasons()
            .is_empty());
        assert!(vfs.metadata(&vp("/replace")).is_err());
        id
    };
    let engine = Engine::open(vfs.clone(), Journal::open(&path).unwrap(), |_| {}).unwrap();
    assert!(!engine
        .job(id)
        .unwrap()
        .parked_failure
        .unwrap()
        .unavailable_reasons
        .is_empty());
    assert!(!engine
        .undo_facts(id)
        .unwrap()
        .unavailable_reasons()
        .is_empty());
    engine.cancel(id).unwrap();
    assert_eq!(engine.wait(id), Some(JobState::Cancelled));
    assert_eq!(engine.job(id).unwrap().progress.items_done, 0);
    assert!(vfs.metadata(&vp("/replace")).is_err());
}

#[test]
fn completed_sibling_bytes_and_undo_are_preserved_once_while_the_failure_stays_unfinished() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue.jsonl");
    let vfs = fixture();
    vfs.schedule(
        FaultRule::fail(
            OpKind::Read,
            VfsError::Other {
                message: "bravo read denied".into(),
            },
        )
        .on_path(&vp("/b")),
    );
    let (id, facts) = {
        let engine = Engine::open(vfs.clone(), Journal::open(&path).unwrap(), |_| {})
            .unwrap()
            .with_provider_identity(quickthorn_ops::ProviderIdentity::new("fake:siblings"));
        let id = copy(&engine, ErrorPolicy::Ask);
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        let bytes = vfs.read(&vp("/out/a")).unwrap().read_to_end().unwrap();
        assert_eq!(bytes, b"alpha");
        let summary = engine.job(id).unwrap();
        assert_eq!(summary.progress.items_done, 1);
        assert_eq!(summary.progress.bytes_done, bytes.len() as u64);
        assert_eq!(engine.observation(id).unwrap().file_outcomes.succeeded, 1);
        let facts = engine.undo_facts(id).unwrap();
        assert_eq!(facts.effects().len(), 1);
        assert_eq!(summary.parked_failure.unwrap().target, "/out/b");
        (id, facts)
    };
    let engine = Engine::open(vfs.clone(), Journal::open(&path).unwrap(), |_| {})
        .unwrap()
        .with_provider_identity(quickthorn_ops::ProviderIdentity::new("fake:siblings"));
    assert_eq!(engine.undo_facts(id).unwrap(), facts);
    assert_eq!(engine.job(id).unwrap().progress.items_done, 1);
    assert_eq!(
        engine.job(id).unwrap().progress.bytes_done,
        b"alpha".len() as u64
    );
    assert_eq!(
        engine.job(id).unwrap().parked_failure.unwrap().target,
        "/out/b"
    );
    assert!(vfs.metadata(&vp("/out/b")).is_err());
    engine.cancel(id).unwrap();
    assert_eq!(engine.wait(id), Some(JobState::Cancelled));
    assert!(engine.job(id).unwrap().parked_failure.is_none());
    assert_eq!(engine.pending_failures(id, 0, 128).unwrap().len(), 1);
    assert_eq!(engine.undo_facts(id).unwrap(), facts);
}

#[test]
fn failed_archive_retains_the_whole_unfinished_group() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue.jsonl");
    let vfs = fixture();
    vfs.schedule(
        FaultRule::fail(
            OpKind::Read,
            VfsError::Other {
                message: "bravo archive input failed".into(),
            },
        )
        .on_path(&vp("/b")),
    );
    let sources = vec![vp("/a"), vp("/b")];
    let expected_end = sources.len();
    let id = {
        let engine = Engine::open(vfs.clone(), Journal::open(&path).unwrap(), |_| {}).unwrap();
        let id = engine
            .submit(
                JobSpec::new(
                    JobRequest::Pack {
                        sources,
                        destination: vp("/out/group.zip"),
                    },
                    ConflictPolicy::Fail,
                )
                .with_error_policy(ErrorPolicy::Ask),
            )
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        let question = engine.job(id).unwrap().parked_failure.unwrap();
        assert_eq!(
            question.identity,
            quickthorn_ops::FailureIdentity::Item {
                index: 0,
                end: expected_end
            }
        );
        assert_eq!(question.target, "/out/group.zip");
        assert!(question.reason.contains("bravo archive input failed"));
        assert_eq!(engine.job(id).unwrap().progress.items_done, 0);
        assert_eq!(engine.observation(id).unwrap().file_outcomes.failed, 0);
        id
    };
    let engine = Engine::open(vfs.clone(), Journal::open(&path).unwrap(), |_| {}).unwrap();
    assert_eq!(
        engine.job(id).unwrap().parked_failure.unwrap().identity,
        quickthorn_ops::FailureIdentity::Item {
            index: 0,
            end: expected_end
        }
    );
    assert!(vfs.metadata(&vp("/out/group.zip")).is_err());
}

#[test]
fn query_caps_oversized_unicode_reason_without_changing_raw_journal_evidence_or_paths() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue.jsonl");
    let source = format!("/{}", "?".repeat(1200));
    let target = format!("/out{}", source);
    let message = format!("{}:raw-tail", "??".repeat(5000));
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content(&source, b"source".to_vec())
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
    let id = {
        let engine = Engine::open(vfs.clone(), Journal::open(&path).unwrap(), |_| {}).unwrap();
        let id = engine
            .submit(
                JobSpec::new(
                    JobRequest::Copy {
                        sources: vec![vp(&source)],
                        destination: vp("/out"),
                    },
                    ConflictPolicy::Fail,
                )
                .with_error_policy(ErrorPolicy::Ask),
            )
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        let question = engine.job(id).unwrap().parked_failure.unwrap();
        assert!(question.reason.chars().count() <= 1024);
        assert_eq!(question.source.as_deref(), Some(source.as_str()));
        assert_eq!(question.target, target);
        id
    };
    let recovered = quickthorn_ops::replay(&path).unwrap();
    let raw = recovered
        .jobs
        .iter()
        .find(|j| j.id == id)
        .unwrap()
        .pending_failures
        .values()
        .next()
        .unwrap();
    assert!(raw.reason.contains(&message));
    let engine = Engine::open(vfs.clone(), Journal::open(&path).unwrap(), |_| {}).unwrap();
    let question = &engine.pending_failures(id, 0, 1).unwrap()[0];
    assert!(question.reason.chars().count() <= 1024);
    assert_eq!(question.source.as_deref(), Some(source.as_str()));
    assert_eq!(question.target, target);
}
