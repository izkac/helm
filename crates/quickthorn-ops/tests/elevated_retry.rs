use quickthorn_ops::{ConflictPolicy, Engine, ErrorPolicy, JobRequest, JobSpec, JobState, Journal};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{VPath, VfsError, VfsProvider};
use std::sync::Arc;

fn local() -> Arc<FakeVfs> {
    Arc::new(
        FakeVfs::builder()
            .dir("/dst")
            .file_with_content("/source", b"data")
            .file_with_content("/second", b"more")
            .file_with_content("/third", b"end")
            .build()
            .with_native_root(
                if cfg!(windows) {
                    r"C:\fixture"
                } else {
                    "/fixture"
                }
                .into(),
            ),
    )
}

#[test]
fn evidence_survives_reopen_and_never_promotes_a_message() {
    for typed in [true, false] {
        let vfs = local();
        let source = VPath::parse("/source").unwrap();
        let target = VPath::parse("/dst/out").unwrap();
        let error = if typed {
            VfsError::AccessDenied {
                path: target.display(),
            }
        } else {
            VfsError::Io {
                message: "access denied".into(),
            }
        };
        vfs.schedule(FaultRule::fail(OpKind::Write, error).on_path(&target));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queue.jsonl");
        let engine = Engine::open(vfs.clone(), Journal::open(&path).unwrap(), |_| {}).unwrap();
        let id = engine
            .submit(
                JobSpec::new(JobRequest::CopyTo { source, target }, ConflictPolicy::Fail)
                    .with_error_policy(ErrorPolicy::Continue),
            )
            .unwrap();
        assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
        let before = engine
            .failures(id, 0, 1)
            .unwrap()
            .failures
            .remove(0)
            .evidence
            .unwrap();
        assert_eq!(before.access_denied, typed);
        assert!(before.local);
        assert_eq!(before.stage, quickthorn_ops::FailureStage::CopyFile);
        assert_ne!(before.proof, quickthorn_ops::RetryProof::Unknown);
        drop(engine);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains(r#""Version":18"#));
        let reopened = Engine::open(vfs, Journal::open(&path).unwrap(), |_| {}).unwrap();
        assert_eq!(
            reopened.failures(id, 0, 1).unwrap().failures[0]
                .evidence
                .as_ref(),
            Some(&before)
        );
    }
}

#[test]
fn evidence_for_a_move_with_a_landed_copy_only_authorizes_cleanup() {
    let vfs = local();
    let source = VPath::parse("/source").unwrap();
    let target = VPath::parse("/dst/source").unwrap();
    vfs.schedule(
        FaultRule::fail(
            OpKind::Rename,
            VfsError::CrossDevice {
                from: source.display(),
                to: target.display(),
            },
        )
        .on_path(&source),
    );
    vfs.schedule(
        FaultRule::fail(
            OpKind::Delete,
            VfsError::AccessDenied {
                path: source.display(),
            },
        )
        .on_path(&source),
    );
    let engine = Engine::new(vfs.clone(), |_| {});
    let id = engine
        .submit(
            JobSpec::new(
                JobRequest::Move {
                    sources: vec![source.clone()],
                    destination: VPath::parse("/dst").unwrap(),
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(ErrorPolicy::Continue),
        )
        .unwrap();
    assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
    assert_eq!(vfs.read_bounded_no_follow(&target, 10).unwrap(), b"data");
    let evidence = engine
        .failures(id, 0, 1)
        .unwrap()
        .failures
        .remove(0)
        .evidence
        .unwrap();
    assert_eq!(
        evidence.stage,
        quickthorn_ops::FailureStage::RemoveMoveSource
    );
    assert!(evidence.access_denied);
    assert_eq!(
        evidence.target.as_deref(),
        vfs.to_os_path(&source).unwrap().to_str()
    );
    assert_eq!(evidence.source, None);
}

use quickthorn_platform::elevation::{Consent, Outcome, Refusal};
use quickthorn_testkit::{ElevationScript, FakeElevationPort};

#[allow(clippy::unwrap_used)]
fn failed(engine: &Engine, vfs: &FakeVfs, policy: ErrorPolicy) -> quickthorn_api::JobId {
    let source = VPath::parse("/source").unwrap();
    let target = VPath::parse("/dst/out").unwrap();
    vfs.schedule(
        FaultRule::fail(
            OpKind::Write,
            VfsError::AccessDenied {
                path: target.display(),
            },
        )
        .on_path(&target),
    );
    let id = engine
        .submit(
            JobSpec::new(JobRequest::CopyTo { source, target }, ConflictPolicy::Fail)
                .with_error_policy(policy),
        )
        .unwrap();
    assert_eq!(
        engine.wait(id),
        Some(if policy == ErrorPolicy::Ask {
            JobState::AwaitingDecision
        } else {
            JobState::CompletedWithErrors
        })
    );
    id
}

#[test]
fn linked_consent_and_item_outcomes_leave_finished_origin_intact() {
    for consent in [
        Consent::ConsentDeclined,
        Consent::ConsentUnavailable {
            reason: "agent".into(),
        },
        Consent::HelperRefused {
            reason: Refusal::Expired,
        },
        Consent::Approved,
    ] {
        let vfs = local();
        let port = Arc::new(FakeElevationPort::new(vfs.clone()));
        let engine = Engine::new(vfs.clone(), |_| {});
        engine.set_elevation_port(port.clone());
        let id = failed(&engine, &vfs, ErrorPolicy::Continue);
        let plan = engine.elevation_plan(id, &[], None).unwrap();
        assert_eq!(plan.actions.len(), 1);
        assert!(port.requests().is_empty());
        port.script(ElevationScript {
            consent: consent.clone(),
            ..Default::default()
        });
        let child = engine
            .retry_elevated(id, &[], None, Some(&plan.digest))
            .unwrap();
        let success = consent == Consent::Approved;
        assert_eq!(
            engine.wait(child),
            Some(if success {
                JobState::Completed
            } else {
                JobState::CompletedWithErrors
            })
        );
        let audit = engine.elevation_audit(child).unwrap();
        assert_eq!(audit.consent, Some(consent));
        assert_eq!(
            audit.outcomes,
            vec![if success {
                Outcome::Done
            } else {
                Outcome::NotAttempted
            }]
        );
        assert_eq!(
            vfs.metadata(&VPath::parse("/dst/out").unwrap()).is_ok(),
            success
        );
        assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
        assert_eq!(engine.failures(id, 0, 1).unwrap().total, 1);
        assert_eq!(port.requests().len(), 1);
    }
}

#[test]
fn parked_attempt_reparks_on_refusal_and_continues_on_success() {
    let vfs = local();
    let port = Arc::new(FakeElevationPort::new(vfs.clone()));
    let engine = Engine::new(vfs.clone(), |_| {});
    engine.set_elevation_port(port.clone());
    let id = failed(&engine, &vfs, ErrorPolicy::Ask);
    for script in [
        ElevationScript {
            consent: Consent::ConsentDeclined,
            ..Default::default()
        },
        ElevationScript {
            outcomes: vec![Some(Outcome::StillDenied)],
            ..Default::default()
        },
    ] {
        let generation = engine.job(id).unwrap().generation;
        port.script(script);
        let child = engine
            .retry_elevated(id, &[], Some(generation), None)
            .unwrap();
        assert_eq!(engine.wait(child), Some(JobState::CompletedWithErrors));
        assert_eq!(engine.wait(id), Some(JobState::AwaitingDecision));
        assert!(engine.job(id).unwrap().generation > generation);
        assert!(engine
            .retry_elevated(id, &[], Some(generation), None)
            .is_err());
    }
    let generation = engine.job(id).unwrap().generation;
    let child = engine
        .retry_elevated(id, &[], Some(generation), None)
        .unwrap();
    assert_eq!(engine.wait(child), Some(JobState::Completed));
    assert_eq!(engine.wait(id), Some(JobState::Completed));
}

const CRASH_JOURNAL: &str = "QUICKTHORN_TEST_ELEVATED_CRASH_JOURNAL";
const CHECKPOINT_EXIT: i32 = 86;

#[test]
#[ignore = "spawned once per durable checkpoint by the recovery test"]
fn elevated_crash_child() {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    let Some(path) = std::env::var_os(CRASH_JOURNAL) else {
        return;
    };
    let path = std::path::PathBuf::from(path);
    let at = path
        .file_stem()
        .unwrap()
        .to_str()
        .unwrap()
        .parse::<usize>()
        .unwrap();
    // Ensure every checkpoint emits an event, independent of host timing.
    struct Tick(Instant, AtomicU64);
    impl quickthorn_ops::Clock for Tick {
        fn now(&self) -> Instant {
            self.0 + Duration::from_secs(self.1.fetch_add(1, Ordering::Relaxed))
        }
    }
    let vfs = local();
    let engine = Engine::open(vfs.clone(), Journal::open(&path).unwrap(), move |_| {
        let log = std::fs::read_to_string(&path).unwrap();
        if log
            .lines()
            .filter(|line| line.contains("\"Elevation\""))
            .count()
            == at
        {
            // Exit on the worker, before it can return to the helper or
            // write a terminal record. No Rust destructors run.
            std::process::exit(CHECKPOINT_EXIT);
        }
    })
    .unwrap()
    .with_clock(Arc::new(Tick(Instant::now(), AtomicU64::new(0))));
    engine.set_elevation_port(Arc::new(FakeElevationPort::new(vfs.clone())));
    let id = three_failures(&engine, &vfs);
    let child = engine.retry_elevated(id, &[], None, None).unwrap();
    engine.wait(child);
}

#[test]
fn interrupted_elevation_never_relaunches_or_repeats_a_done_action() {
    let dir = tempfile::tempdir().unwrap();
    // Approval, three item results and the final consent record.
    for checkpoints in 1usize..=5 {
        let checkpoint = dir.path().join(format!("{checkpoints}.jsonl"));
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "elevated_retry::elevated_crash_child",
                "--ignored",
            ])
            .env(CRASH_JOURNAL, &checkpoint)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(CHECKPOINT_EXIT));
        // Even if somebody removed all targets after the crash, the journal
        // alone must exclude completed items from the next review.
        let restored = local();
        let recovered_port = Arc::new(FakeElevationPort::new(restored.clone()));
        let reopened = Engine::open(restored, Journal::open(checkpoint).unwrap(), |_| {}).unwrap();
        reopened.set_elevation_port(recovered_port.clone());
        let jobs = reopened.jobs();
        assert_eq!(jobs.len(), 2);
        let (id, child) = (jobs[0].id, jobs[1].id);
        assert_eq!(jobs[1].state, JobState::Failed);
        reopened.resume_recovered();
        let outcomes = reopened.elevation_audit(child).unwrap().outcomes;
        let done = (checkpoints - 1).min(3);
        assert_eq!(outcomes.len(), 3);
        assert!(outcomes[..done].iter().all(|o| *o == Outcome::Done));
        assert!(outcomes[done..].iter().all(|o| *o == Outcome::Unknown));
        if done > 0 {
            assert!(matches!(
                reopened.undo_status(),
                quickthorn_ops::EngineUndoStatus::Unavailable(_)
            ));
        }
        let next = reopened.elevation_plan(id, &[], None).unwrap();
        assert_eq!(next.indices, (done as u32..3).collect::<Vec<_>>());
        assert!(recovered_port.requests().is_empty());
    }
}

fn three_failures(engine: &Engine, vfs: &FakeVfs) -> quickthorn_api::JobId {
    three_copies(engine, vfs, ErrorPolicy::Continue)
}

#[allow(clippy::unwrap_used)]
fn three_copies(engine: &Engine, vfs: &FakeVfs, policy: ErrorPolicy) -> quickthorn_api::JobId {
    let sources = ["source", "second", "third"].map(|name| {
        let target = VPath::parse(&format!("/dst/{name}")).unwrap();
        vfs.schedule(
            FaultRule::fail(
                OpKind::Write,
                VfsError::AccessDenied {
                    path: target.display(),
                },
            )
            .on_path(&target),
        );
        VPath::parse(&format!("/{name}")).unwrap()
    });
    let job = engine
        .submit(
            JobSpec::new(
                JobRequest::Copy {
                    sources: sources.into(),
                    destination: VPath::parse("/dst").unwrap(),
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(policy),
        )
        .unwrap();
    assert_eq!(
        engine.wait(job),
        Some(if policy == ErrorPolicy::Ask {
            JobState::AwaitingDecision
        } else {
            JobState::CompletedWithErrors
        })
    );
    job
}

#[test]
fn partial_success_does_not_repeat_the_item_that_landed() {
    let vfs = local();
    let port = Arc::new(FakeElevationPort::new(vfs.clone()));
    let engine = Engine::new(vfs.clone(), |_| {});
    engine.set_elevation_port(port.clone());
    let origin = three_failures(&engine, &vfs);
    port.script(ElevationScript {
        outcomes: vec![None, Some(Outcome::StillDenied)],
        crash_after: Some(2),
        ..Default::default()
    });
    let child = engine.retry_elevated(origin, &[], None, None).unwrap();
    assert_eq!(engine.wait(child), Some(JobState::CompletedWithErrors));
    assert_eq!(
        engine.elevation_audit(child).unwrap().outcomes,
        [Outcome::Done, Outcome::StillDenied, Outcome::Unknown]
    );
    let errors = engine.failures(child, 0, 1).unwrap();
    assert_eq!(errors.total, 2);
    assert_eq!(errors.failures.len(), 1);
    assert!(errors.failures[0].path.ends_with("second"));
    assert!(errors.failures[0].error.to_string().contains("denied"));
    let plan = engine.elevation_plan(origin, &[], None).unwrap();
    assert_eq!(plan.indices, [1, 2]);
    assert_eq!(plan.ineligible[0].0, 0);
    assert_eq!(port.requests().len(), 1);
}

#[test]
fn cancellation_during_consent_prevents_the_approved_action() {
    cancel_during_consent(false);
}

#[test]
fn cancelling_parked_origin_stops_its_helper_and_preserves_the_failure() {
    cancel_during_consent(true);
}

#[allow(clippy::unwrap_used)]
fn cancel_during_consent(parked: bool) {
    use quickthorn_platform::elevation::{
        Channel, ElevationPort, Fingerprint, Manifest, Unavailable,
    };
    use std::sync::Barrier;
    struct Prompt(FakeElevationPort, Barrier);
    impl ElevationPort for Prompt {
        fn requester(&self) -> Result<String, Unavailable> {
            self.0.requester()
        }
        fn now(&self) -> u64 {
            self.0.now()
        }
        fn inspect(&self, p: &std::path::Path) -> Result<Option<Fingerprint>, Outcome> {
            self.0.inspect(p)
        }
        fn launch(&self, m: &Manifest, channel: &mut dyn Channel) -> Consent {
            self.1.wait();
            self.1.wait();
            self.0.launch(m, channel)
        }
    }
    let vfs = local();
    let engine = Engine::new(vfs.clone(), |_| {});
    let port = Arc::new(Prompt(FakeElevationPort::new(vfs.clone()), Barrier::new(2)));
    engine.set_elevation_port(port.clone());
    let origin = failed(
        &engine,
        &vfs,
        if parked {
            ErrorPolicy::Ask
        } else {
            ErrorPolicy::Continue
        },
    );
    let generation = parked.then(|| engine.job(origin).unwrap().generation);
    let child = engine
        .retry_elevated(origin, &[], generation, None)
        .unwrap();
    port.1.wait();
    let cancelled = engine.cancel(if parked { origin } else { child });
    let before_release = engine.job(origin).unwrap().state;
    port.1.wait();
    if let Some(old) = generation {
        assert_eq!(before_release, JobState::AwaitingDecision);
        assert_eq!(engine.wait(child), Some(JobState::Cancelled));
        assert_eq!(engine.wait(origin), Some(JobState::AwaitingDecision));
        assert!(engine.job(origin).unwrap().generation > old);
    }
    cancelled.unwrap();
    assert_eq!(engine.wait(child), Some(JobState::Cancelled));
    let audit = engine.elevation_audit(child).unwrap();
    assert_eq!(audit.consent, Some(Consent::Cancelled));
    assert_eq!(audit.outcomes, [Outcome::NotAttempted]);
    assert!(matches!(
        vfs.read_bounded_no_follow(&VPath::parse("/dst/out").unwrap(), 10),
        Err(VfsError::NotFound { .. })
    ));
}

#[test]
fn single_local_attribute_write_can_be_reviewed_but_a_partial_patch_cannot() {
    for mode in [None, Some(0o644)] {
        let vfs = local();
        let path = VPath::parse("/source").unwrap();
        vfs.schedule(
            FaultRule::fail(
                OpKind::SetAttributes,
                VfsError::AccessDenied {
                    path: path.display(),
                },
            )
            .on_path(&path),
        );
        let engine = Engine::new(vfs.clone(), |_| {});
        engine.set_elevation_port(Arc::new(FakeElevationPort::new(vfs)));
        let spec = JobSpec::new(
            JobRequest::ChangeAttributes {
                targets: vec![path],
                recursive: false,
                attributes: quickthorn_vfs::SetAttributesRequest {
                    mtime: Some(42),
                    posix_mode: mode,
                    ..Default::default()
                },
            },
            ConflictPolicy::Fail,
        )
        .with_error_policy(ErrorPolicy::Continue);
        let id = engine.submit(spec).unwrap();
        assert_eq!(engine.wait(id), Some(JobState::CompletedWithErrors));
        let plan = engine.elevation_plan(id, &[], None).unwrap();
        if mode.is_some() {
            assert_eq!(
                plan.ineligible,
                [(
                    0,
                    quickthorn_platform::elevation::Unavailable::PartialEffectPossible
                )]
            );
        } else {
            assert!(
                matches!(plan.actions.as_slice(),[quickthorn_platform::elevation::Action::SetAttributes{attributes,..}] if attributes.mtime==Some(42))
            );
        }
    }
}

#[test]
fn dismissing_an_elevated_child_cannot_repark_its_completed_item() {
    let vfs = local();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue.jsonl");
    let engine = Engine::open(vfs.clone(), Journal::open(&path).unwrap(), |_| {}).unwrap();
    engine.set_elevation_port(Arc::new(FakeElevationPort::new(vfs.clone())));
    let origin = three_copies(&engine, &vfs, ErrorPolicy::Ask);
    let first = engine
        .pending_failures(origin, 0, 1)
        .unwrap()
        .remove(0)
        .identity;
    let generation = engine.job(origin).unwrap().generation;
    let child = engine
        .retry_elevated(origin, &[], Some(generation), None)
        .unwrap();
    assert_eq!(engine.wait(child), Some(JobState::Completed));
    assert_eq!(engine.wait(origin), Some(JobState::AwaitingDecision));
    let pending = engine.pending_failures(origin, 0, 128).unwrap();
    assert!(!pending.is_empty());
    assert!(pending.iter().all(|row| row.identity != first));
    engine.dismiss_history_job(child).unwrap();
    drop(engine);
    Journal::open(&path).unwrap().compact().unwrap();
    let reopened = Engine::open(vfs, Journal::open(&path).unwrap(), |_| {}).unwrap();
    let actual = reopened.pending_failures(origin, 0, 128).unwrap();
    assert_eq!(
        actual.iter().map(|r| &r.identity).collect::<Vec<_>>(),
        pending.iter().map(|r| &r.identity).collect::<Vec<_>>()
    );
    assert_eq!(reopened.job(origin).unwrap().progress.items_done, 1);
}
