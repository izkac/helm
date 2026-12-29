#![allow(clippy::unwrap_used)]

use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use crate::parallel_support::vp;
use crate::transfer_rate_limit::SteppedClock;
use quickthorn_ops::{
    Clock, ConflictPolicy, ElapsedTime, Engine, ErrorPolicy, FileOutcomeResult, FileOutcomeRow,
    FilterCounts, JobRequest, JobSpec, JobState, Phase, TransferFilter, TransferOptions, WorkTotal,
    PROGRESS_STEP,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::VfsError;

#[test]
fn filter_and_verification_outcomes_are_visible_during_readback_and_in_history() {
    let source = b"example payload";
    let kept = ["good", "bad"];
    let excluded = ["ignore.tmp"];
    let mut builder = FakeVfs::builder().dir("/src").dir("/dst");
    for name in kept.into_iter().chain(excluded) {
        builder = builder.file_with_content(&format!("/src/{name}"), source);
    }
    let vfs = Arc::new(builder.build());
    vfs.schedule(FaultRule::corrupt_staged_byte(0).on_path(&vp("/dst/src/bad")));
    let (rule, gate) = FaultRule::hang(OpKind::StagedReadback);
    vfs.schedule(rule.on_path(&vp("/dst/src/good")));
    let engine = Engine::new(vfs.clone(), |_| {});
    let job = engine
        .submit(
            JobSpec::new(
                JobRequest::Copy {
                    sources: vec![vp("/src")],
                    destination: vp("/dst"),
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(ErrorPolicy::Continue)
            .with_transfer_options(TransferOptions {
                verify: true,
                filter: Some(TransferFilter {
                    exclude_files: vec!["*.tmp".into()],
                    ..TransferFilter::default()
                }),
                ..TransferOptions::default()
            }),
        )
        .unwrap();
    let entered = gate.wait_until_entered(Duration::from_secs(5));
    let live = engine.observation(job).unwrap();
    let live_rows = engine.file_outcomes(job, 0, kept.len() as u32).unwrap();
    gate.release();
    assert!(entered);
    let counts = FilterCounts {
        files_excluded: excluded.len() as u64,
        ..FilterCounts::default()
    };
    assert_eq!(live.filter_counts, Some(counts));
    let readback = live.current_item.unwrap().verification.unwrap();
    assert_eq!(readback.bytes_read, 0);
    assert_eq!(readback.total_bytes, source.len() as u64);
    assert!(live_rows.rows.iter().any(|row| matches!(row,
        FileOutcomeRow::Verifying { path, readback }
        if path == "/dst/src/good" && readback.bytes_read == 0)));

    assert_eq!(engine.wait(job), Some(JobState::CompletedWithErrors));
    let history = engine.observation(job).unwrap();
    assert_eq!(history.filter_counts, Some(counts));
    assert_eq!(history.file_outcomes.skipped, 0);
    assert_eq!(history.verified_files, ["good"].len() as u64);
    assert_eq!(history.verify_failed_files, ["bad"].len() as u64);
    assert_eq!(
        engine.job(job).unwrap().verify_failed_files,
        history.verify_failed_files
    );
    let rows = engine
        .file_outcomes(job, 0, kept.len() as u32)
        .unwrap()
        .rows;
    assert!(matches!(
        rows.as_slice(),
        [
            FileOutcomeRow::Settled {
                result: FileOutcomeResult::VerifyFailed,
                ..
            },
            FileOutcomeRow::Settled {
                result: FileOutcomeResult::Verified,
                ..
            },
        ]
    ));
    assert!(matches!(
        engine.failures(job, 0, 1).unwrap().failures[0].error,
        VfsError::VerifyMismatch { .. }
    ));
}

struct GateOnWait {
    steady: Arc<SteppedClock>,
    entered: mpsc::Sender<Duration>,
    proceed: std::sync::Mutex<mpsc::Receiver<()>>,
    stop_at: Duration,
}

impl Clock for GateOnWait {
    fn now(&self) -> Instant {
        self.steady.now()
    }

    fn wait_for_transfer(&self, deadline: Instant, wait: &mut dyn FnMut(Duration)) {
        if self.now() - self.steady.base == self.stop_at {
            self.entered.send(self.stop_at).unwrap();
            self.proceed.lock().unwrap().recv().unwrap();
        }
        self.steady.wait_for_transfer(deadline, wait);
    }
}

#[test]
fn a_throttle_wait_reports_limits_and_counts_as_transfer_time() {
    let rate = PROGRESS_STEP;
    let bytes = 4 * PROGRESS_STEP;
    let burst = rate / 4;
    let stop_at = Duration::from_secs((2 * PROGRESS_STEP) / rate)
        - Duration::from_secs(1) / (rate / burst) as u32;
    let (enter, entered) = mpsc::channel();
    let (proceed, release) = mpsc::channel();
    let provider = Arc::new(
        FakeVfs::builder()
            .file_with_content("/source", vec![91; bytes as usize])
            .build(),
    );
    let engine = Engine::new(provider, |_| {}).with_clock(Arc::new(GateOnWait {
        steady: SteppedClock::new(),
        entered: enter,
        proceed: std::sync::Mutex::new(release),
        stop_at,
    }));
    engine.set_global_speed_limit(Some(4 * rate)).unwrap();
    let job = engine
        .submit(
            JobSpec::new(
                JobRequest::CopyTo {
                    source: vp("/source"),
                    target: vp("/target"),
                },
                ConflictPolicy::Fail,
            )
            .with_transfer_options(TransferOptions {
                speed_limit: Some(rate),
                ..TransferOptions::default()
            }),
        )
        .unwrap();
    let reached = entered.recv_timeout(Duration::from_secs(5));
    let seen = engine.observation(job).unwrap();
    let _ = proceed.send(());
    assert_eq!(reached.unwrap(), stop_at);
    assert_eq!(seen.phase, Phase::Transferring);
    assert_eq!(seen.job_speed_limit, Some(rate));
    assert_eq!(seen.global_speed_limit, Some(4 * rate));
    assert_eq!(seen.effective_speed_limit, Some(rate));
    assert!(seen.waiting_for_speed_limit);
    assert_eq!(seen.timing.elapsed, ElapsedTime::Known(stop_at));
    let sampled_bytes = 2 * PROGRESS_STEP;
    let measured_rate = sampled_bytes as f64 / stop_at.as_secs_f64();
    let allowance = burst as f64 / stop_at.as_secs_f64();
    assert!(measured_rate <= rate as f64 + allowance);
    assert_eq!(seen.timing.rate_bytes_per_sec, Some(measured_rate as u64));
    let eta = Duration::from_secs_f64((bytes - sampled_bytes) as f64 / measured_rate);
    assert_eq!(seen.timing.eta, Some(eta));
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    assert!(!engine.observation(job).unwrap().waiting_for_speed_limit);
}

struct EventClock(Instant);

impl Clock for EventClock {
    fn now(&self) -> Instant {
        self.0
    }
}

#[test]
fn an_unlimited_copy_keeps_its_progress_event_sequence() {
    let bytes = 2 * PROGRESS_STEP + 17;
    let provider = Arc::new(
        FakeVfs::builder()
            .file_with_content("/source", vec![32; bytes as usize])
            .build(),
    );
    let (send, receive) = mpsc::channel();
    let engine = Engine::new(provider, move |event| send.send(event).unwrap())
        .with_clock(Arc::new(EventClock(Instant::now())));
    let job = engine
        .submit(JobSpec::new(
            JobRequest::CopyTo {
                source: vp("/source"),
                target: vp("/target"),
            },
            ConflictPolicy::Fail,
        ))
        .unwrap();
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    let completed = engine.job(job).unwrap();
    assert_eq!(completed.progress.bytes_done, bytes);
    let terminal_generation = completed.generation;
    let mut events = Vec::new();
    while events.last() != Some(&terminal_generation) {
        events.push(
            receive
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .generation,
        );
    }
    // A frozen clock coalesces ordinary progress inside the first interval.
    // Submission, entering Running and settlement still notify.
    assert_eq!(events.len(), ["submission", "running", "complete"].len());
    let initial = 1;
    let progress_updates = bytes / PROGRESS_STEP;
    let checkpoint_and_terminal = 2;
    assert_eq!(
        events,
        vec![
            initial,
            initial + 1,
            initial + progress_updates + checkpoint_and_terminal,
        ]
    );
    assert_eq!(engine.observation(job).unwrap().current_item, None);
    assert!(
        matches!(engine.file_outcomes(job, 0, 1).unwrap().rows.as_slice(),
        [FileOutcomeRow::Settled { result: FileOutcomeResult::Succeeded,
            transferred: WorkTotal::Known(moved), .. }] if *moved == bytes)
    );
}

#[test]
fn verification_readback_spends_the_same_transfer_budget() {
    let source = 3 * quickthorn_ops::MIN_TRANSFER_SPEED_LIMIT;
    let rate = quickthorn_ops::MIN_TRANSFER_SPEED_LIMIT;
    let burst = rate;
    let provider = Arc::new(
        FakeVfs::builder()
            .file_with_content("/source", vec![71; source as usize])
            .build(),
    );
    let clock = SteppedClock::new();
    let engine = Engine::new(provider, |_| {}).with_clock(clock.clone());
    let job = engine
        .submit(
            JobSpec::new(
                JobRequest::CopyTo {
                    source: vp("/source"),
                    target: vp("/target"),
                },
                ConflictPolicy::Fail,
            )
            .with_transfer_options(TransferOptions {
                speed_limit: Some(rate),
                verify: true,
                ..TransferOptions::default()
            }),
        )
        .unwrap();
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    let expected_elapsed = Duration::from_secs((2 * source - burst) / rate);
    assert_eq!(
        engine.observation(job).unwrap().timing.elapsed,
        ElapsedTime::Known(expected_elapsed)
    );
    assert_eq!(engine.job(job).unwrap().progress.bytes_done, source);
}
