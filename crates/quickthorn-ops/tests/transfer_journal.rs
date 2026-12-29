#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::parallel_support::vp;
use crate::transfer_rate_limit::SteppedClock;
use quickthorn_ops::{
    Clock, ConflictPolicy, ElapsedTime, Engine, ErrorPolicy, FilterCounts, JobRequest, JobSpec,
    JobState, Journal, TransferFilter, TransferOptions, MIN_TRANSFER_SPEED_LIMIT,
};
use quickthorn_testkit::{FakeVfs, FaultRule, OpKind};
use quickthorn_vfs::{DeleteMode, LocalProvider, VfsProvider};

const RATE: u64 = MIN_TRANSFER_SPEED_LIMIT;
const TARGET: &str = "/dst/source";

fn open_fake(root: &Path, vfs: &Arc<FakeVfs>) -> Engine {
    Engine::open(
        vfs.clone(),
        Journal::open(root.join("queue")).unwrap(),
        |_| {},
    )
    .unwrap()
}

fn copy_exact(policy: ConflictPolicy, options: TransferOptions) -> JobSpec {
    JobSpec::new(
        JobRequest::CopyTo {
            source: vp("/source"),
            target: vp(TARGET),
        },
        policy,
    )
    .with_error_policy(ErrorPolicy::Continue)
    .with_transfer_options(options)
}

fn copy_filtered() -> JobSpec {
    JobSpec::new(
        JobRequest::Copy {
            sources: vec![vp("/src")],
            destination: vp("/dst"),
        },
        ConflictPolicy::Fail,
    )
    .with_error_policy(ErrorPolicy::Continue)
    .with_transfer_options(TransferOptions {
        filter: Some(TransferFilter {
            include: vec!["*.keep".into()],
            ..TransferFilter::default()
        }),
        verify: true,
        speed_limit: Some(RATE),
        fast_write: false,
    })
}

fn filtered_fixture(payload: &[u8]) -> Arc<FakeVfs> {
    Arc::new(
        FakeVfs::builder()
            .dir("/dst")
            .dir("/src")
            .file_with_content("/src/data.keep", payload)
            .file_with_content("/src/omit.tmp", b"omit")
            .build(),
    )
}

#[test]
fn resumes_stored_plan_with_filter_counts_verification_and_latest_limit() {
    let dir = tempfile::tempdir().unwrap();
    let payload = vec![47; (6 * RATE) as usize];
    let vfs = filtered_fixture(&payload);
    let engine = open_fake(dir.path(), &vfs).with_clock(SteppedClock::new());
    let (rule, gate) = FaultRule::hang(OpKind::StagedReadback);
    vfs.schedule(rule.on_path(&vp("/dst/src/data.keep")));
    let spec = copy_filtered();
    let job = engine.submit(spec.clone()).unwrap();
    let entered = gate.wait_until_entered(Duration::from_secs(5));
    let rate = 2 * RATE;
    let update = engine.set_job_speed_limit(job, Some(rate));
    let scans = vfs.call_count(OpKind::List);
    let readback_before_resume = vfs.staged_readback_bytes();
    drop(engine);
    gate.release();
    assert!(entered);
    update.unwrap();

    let engine = open_fake(dir.path(), &vfs).with_clock(SteppedClock::new());
    let mut expected = spec.transfer_options;
    expected.speed_limit = Some(rate);
    let job_before_resume = engine.job(job).unwrap();
    assert_eq!(job_before_resume.transfer_options, expected);
    assert_eq!(
        job_before_resume.filter_counts,
        Some(FilterCounts {
            files_excluded: ["/src/omit.tmp"].len() as u64,
            ..FilterCounts::default()
        })
    );
    engine.resume_recovered();
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    assert_eq!(vfs.call_count(OpKind::List), scans);
    assert_eq!(
        vfs.staged_readback_bytes() - readback_before_resume,
        payload.len() as u64
    );
    assert_eq!(
        vfs.metadata(&vp("/dst/src/data.keep")).unwrap().size,
        payload.len() as u64
    );
    assert!(vfs.metadata(&vp("/dst/src/omit.tmp")).is_err());
    let burst = RATE.max(rate / 4);
    let elapsed = Duration::from_secs_f64((2 * payload.len() as u64 - burst) as f64 / rate as f64);
    let observed = engine.observation(job).unwrap();
    assert_eq!(observed.timing.elapsed, ElapsedTime::Known(elapsed));
    assert_eq!(observed.verified_files, ["/src/data.keep"].len() as u64);
}

#[test]
fn deferred_import_recovers_filter_and_a_cleared_limit() {
    let dir = tempfile::tempdir().unwrap();
    let vfs = filtered_fixture(b"kept");
    let engine = open_fake(dir.path(), &vfs);
    let (rule, gate) = FaultRule::hang(OpKind::List);
    vfs.schedule(rule.on_path(&vp("/src")));
    let spec = copy_filtered();
    let job = engine.submit_deferred(spec.clone()).unwrap();
    let entered = gate.wait_until_entered(Duration::from_secs(5));
    let update = engine.set_job_speed_limit(job, None);
    drop(engine);
    gate.release();
    assert!(entered);
    update.unwrap();

    // Reopen against the same source tree with a fresh fault schedule.
    let vfs = filtered_fixture(b"kept");
    let engine = open_fake(dir.path(), &vfs);
    let mut expected = spec.transfer_options;
    expected.speed_limit = None;
    assert_eq!(engine.job(job).unwrap().transfer_options, expected);
    let (rule, gate) = FaultRule::hang(OpKind::List);
    vfs.schedule(rule.on_path(&vp("/src")));
    engine.resume_recovered();
    let entered = gate.wait_until_entered(Duration::from_secs(5));
    expected.speed_limit = Some(3 * RATE);
    let update = engine.set_job_speed_limit(job, expected.speed_limit);
    gate.release();
    assert!(entered);
    update.unwrap();
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    assert!(vfs.metadata(&vp("/dst/src/data.keep")).is_ok());
    assert!(vfs.metadata(&vp("/dst/src/omit.tmp")).is_err());
    assert_eq!(
        engine
            .job(job)
            .unwrap()
            .filter_counts
            .unwrap()
            .files_excluded,
        ["/src/omit.tmp"].len() as u64
    );
    drop(engine);
    let engine = open_fake(dir.path(), &vfs);
    assert_eq!(engine.job(job).unwrap().transfer_options, expected);
    assert!(engine.job(job).unwrap().filter_counts.is_some());
}

#[test]
fn previous_format_resumes_with_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue");
    let legacy = concat!(
        "{\"Version\":9}\n",
        "{\"Submitted\":{\"job\":41,\"request\":{\"Copy\":{\"sources\":[{\"segments\":[\"source\"],\"exact\":true}],\"destination\":{\"segments\":[\"dst\"],\"exact\":true}}},\"conflict\":\"Fail\",\"error\":\"Continue\"}}\n",
        "{\"Item\":{\"job\":41,\"action\":\"CopyFile\",\"source\":{\"segments\":[\"source\"],\"exact\":true},\"target\":{\"segments\":[\"dst\",\"source\"],\"exact\":true},\"bytes\":4,\"guarded\":false}}\n",
        "{\"Planned\":{\"job\":41}}\n",
    );
    fs::write(&path, legacy).unwrap();
    let payload = b"data";
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/dst")
            .file_with_content("/source", payload)
            .build(),
    );
    let engine = open_fake(dir.path(), &vfs);
    let job = engine.jobs().pop().unwrap();
    assert_eq!(job.transfer_options, TransferOptions::default());
    assert_eq!(job.filter_counts, None);
    assert_eq!(fs::read_to_string(&path).unwrap(), legacy);
    engine.resume_recovered();
    assert_eq!(engine.wait(job.id), Some(JobState::Completed));
    assert_eq!(
        vfs.metadata(&vp(TARGET)).unwrap().size,
        payload.len() as u64
    );
    assert_eq!(vfs.staged_readback_bytes(), 0);
    assert!(!fs::read_to_string(&path)
        .unwrap()
        .contains("\"Version\":10"));
}

struct StopDuringReadback {
    root: std::path::PathBuf,
    clock: Arc<SteppedClock>,
}

impl Clock for StopDuringReadback {
    fn now(&self) -> Instant {
        self.clock.now()
    }

    fn wait_for_transfer(&self, deadline: Instant, wait: &mut dyn FnMut(Duration)) {
        // With two minimum-rate chunks and a one-chunk burst, the first
        // wait is in the copy and the second is in staged read-back.
        if self.now() - self.clock.base == Duration::from_secs(1) {
            fs::write(self.root.join("reading"), b"reading").unwrap();
            loop {
                std::thread::park();
            }
        }
        self.clock.wait_for_transfer(deadline, wait);
    }
}

fn open_local(root: &Path) -> Engine {
    Engine::open(
        Arc::new(LocalProvider::new(root.to_path_buf())),
        Journal::open(root.join("queue")).unwrap(),
        |_| {},
    )
    .unwrap()
}

fn staging_files(root: &Path) -> usize {
    fs::read_dir(root.join("dst"))
        .unwrap()
        .filter(|entry| {
            entry
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".quickthorn-staging.")
        })
        .count()
}

#[test]
#[ignore = "spawned by the read-back crash test"]
fn readback_child() {
    let root =
        std::path::PathBuf::from(std::env::var_os("QUICKTHORN_TRANSFER_READBACK_ROOT").unwrap());
    let engine = open_local(&root).with_clock(Arc::new(StopDuringReadback {
        root,
        clock: SteppedClock::new(),
    }));
    let job = engine
        .submit(copy_exact(
            ConflictPolicy::Overwrite,
            TransferOptions {
                verify: true,
                speed_limit: Some(RATE),
                ..TransferOptions::default()
            },
        ))
        .unwrap();
    engine.wait(job);
}

#[test]
fn kill_during_readback_leaves_destination_unchanged_and_rechecks_after_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let payload = vec![17; (2 * RATE) as usize];
    let occupant = b"prior destination";
    fs::write(root.join("source"), &payload).unwrap();
    fs::create_dir(root.join("dst")).unwrap();
    fs::write(root.join("dst/source"), occupant).unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "transfer_journal::readback_child", "--ignored"])
        .env("QUICKTHORN_TRANSFER_READBACK_ROOT", root)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !root.join("reading").exists() && Instant::now() < deadline {
        if let Some(status) = child.try_wait().unwrap() {
            panic!("child exited before read-back: {status}");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(root.join("reading").exists());
    assert_eq!(fs::read(root.join("dst/source")).unwrap(), occupant);
    assert_eq!(staging_files(root), [TARGET].len());
    let engine = open_local(root).with_clock(SteppedClock::new());
    assert_eq!(fs::read(root.join("dst/source")).unwrap(), occupant);
    assert_eq!(staging_files(root), 0);
    let job = engine.jobs()[0].id;
    engine.resume_recovered();
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    assert_eq!(fs::read(root.join("dst/source")).unwrap(), payload);
    assert_eq!(staging_files(root), 0);
    assert_eq!(
        engine.observation(job).unwrap().verified_files,
        [TARGET].len() as u64
    );
}

#[test]
fn verified_publication_survives_a_crash_before_finished() {
    let dir = tempfile::tempdir().unwrap();
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/dst")
            .file_with_content("/source", b"verified")
            .build(),
    );
    let engine = open_fake(dir.path(), &vfs);
    let job = engine
        .submit(copy_exact(
            ConflictPolicy::Fail,
            TransferOptions {
                verify: true,
                ..TransferOptions::default()
            },
        ))
        .unwrap();
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    drop(engine);
    let path = dir.path().join("queue");
    let text = fs::read_to_string(&path).unwrap();
    let first_finish = text.find("{\"Finished\":").unwrap();
    fs::write(&path, &text[..first_finish]).unwrap();
    vfs.delete(&vp("/source"), DeleteMode::Single).unwrap();
    let staged_before = vfs.call_count(OpKind::StagedReadback);
    let engine = open_fake(dir.path(), &vfs);
    engine.resume_recovered();
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    assert_eq!(vfs.call_count(OpKind::StagedReadback), staged_before);
    assert_eq!(
        engine.observation(job).unwrap().verified_files,
        [TARGET].len() as u64
    );
}

fn truncate_before(path: &Path, record: &str) {
    let text = fs::read_to_string(path).unwrap();
    fs::write(path, &text[..text.find(record).unwrap()]).unwrap();
}

#[test]
fn review_32_replayed_filtered_file_move_refuses_replacement_directory() {
    let dir = tempfile::tempdir().unwrap();
    let vfs = filtered_fixture(b"selected");
    let source = vp("/src/data.keep");
    let target = vp("/dst/data.keep");
    let spec = JobSpec::new(
        JobRequest::MoveTo {
            source: source.clone(),
            target: target.clone(),
        },
        ConflictPolicy::Fail,
    )
    .with_error_policy(ErrorPolicy::Continue)
    .with_transfer_options(TransferOptions {
        filter: Some(TransferFilter {
            include: vec!["*.keep".into()],
            ..Default::default()
        }),
        ..Default::default()
    });
    let engine = open_fake(dir.path(), &vfs);
    let job = engine.submit(spec).unwrap();
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    drop(engine);
    truncate_before(&dir.path().join("queue"), r#"{"Started":"#);
    vfs.mkdir(&source).unwrap();
    let excluded = vp("/src/data.keep/excluded.tmp");
    let mut writer = vfs.write(&excluded, Default::default()).unwrap();
    writer.write_all(b"excluded").unwrap();
    writer.finish().unwrap();
    vfs.delete(&target, DeleteMode::Single).unwrap();

    let engine = open_fake(dir.path(), &vfs);
    engine.resume_recovered();
    assert_eq!(engine.wait(job), Some(JobState::CompletedWithErrors));
    assert!(vfs.metadata(&excluded).is_ok());
    assert!(vfs.metadata(&target).is_err());
}

#[test]
fn review_36_move_recovery_removes_only_the_original_source() {
    for changed in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let vfs = filtered_fixture(b"original");
        let source = vp("/src/data.keep");
        let target = vp(TARGET);
        vfs.schedule(
            FaultRule::fail(
                OpKind::Rename,
                quickthorn_vfs::VfsError::CrossDevice {
                    from: source.display(),
                    to: target.display(),
                },
            )
            .on_path(&source),
        );
        vfs.schedule(
            FaultRule::fail(
                OpKind::Delete,
                quickthorn_vfs::VfsError::Other {
                    message: "preserve source for replay".into(),
                },
            )
            .on_path(&source),
        );
        let engine = open_fake(dir.path(), &vfs);
        let job = engine
            .submit(
                JobSpec::new(
                    JobRequest::MoveTo {
                        source: source.clone(),
                        target: target.clone(),
                    },
                    ConflictPolicy::Fail,
                )
                .with_error_policy(ErrorPolicy::Continue)
                .with_transfer_options(TransferOptions {
                    verify: true,
                    ..Default::default()
                }),
            )
            .unwrap();
        assert_eq!(engine.wait(job), Some(JobState::CompletedWithErrors));
        drop(engine);
        assert!(vfs.metadata(&source).is_ok());
        let published = vfs.read(&target).unwrap().read_to_end().unwrap();
        assert_eq!(published, b"original");
        assert!(vfs.unfired_faults().is_empty());
        let text = fs::read_to_string(dir.path().join("queue")).unwrap();
        let checkpoint = text.find(r#"{"VerifiedCopy":"#).unwrap();
        let finish = checkpoint + text[checkpoint..].find(r#"{"Finished":"#).unwrap();
        fs::write(dir.path().join("queue"), &text[..finish]).unwrap();
        // Recreate the same source revision, without the crash-run fault
        // schedule, and materialize the bytes the first attempt published.
        let vfs = filtered_fixture(b"original");
        let mut writer = vfs.write(&target, Default::default()).unwrap();
        writer.write_all(&published).unwrap();
        writer.finish().unwrap();
        if changed {
            let mut writer = vfs.write(&source, Default::default()).unwrap();
            writer.write_all(b"replaced").unwrap();
            writer.finish().unwrap();
        }

        let engine = open_fake(dir.path(), &vfs);
        engine.resume_recovered();
        assert_eq!(
            engine.wait(job),
            Some(if changed {
                JobState::CompletedWithErrors
            } else {
                JobState::Completed
            })
        );
        assert_eq!(vfs.metadata(&source).is_ok(), changed);
        assert_eq!(
            vfs.read(&target).unwrap().read_to_end().unwrap(),
            b"original"
        );
    }
}

#[test]
fn review_36_verified_evidence_survives_two_interrupted_batches() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("queue");
    let files = [("/first", "/dst/first"), ("/second", "/dst/second")];
    let mut builder = FakeVfs::builder().dir("/dst");
    for (source, _) in files {
        builder = builder.file_with_content(source, b"verified");
    }
    let vfs = Arc::new(builder.build().with_parallel_items(files.len()));
    let engine = open_fake(dir.path(), &vfs);
    let job = engine
        .submit(
            JobSpec::new(
                JobRequest::Copy {
                    sources: files.iter().map(|(src, _)| vp(src)).collect(),
                    destination: vp("/dst"),
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(ErrorPolicy::Continue)
            .with_transfer_options(TransferOptions {
                verify: true,
                ..Default::default()
            }),
        )
        .unwrap();
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    drop(engine);
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains(r#"{"StartedBatch":"#));
    let interrupted = text
        .lines()
        .filter(|line| !line.starts_with(r#"{"Finished":"#) && !line.starts_with(r#"{"Terminal":"#))
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&path, format!("{interrupted}\n")).unwrap();
    for (src, _) in files {
        vfs.delete(&vp(src), DeleteMode::Single).unwrap();
    }

    let engine = open_fake(dir.path(), &vfs);
    let mut gates = Vec::new();
    for (_, target) in files {
        let (rule, gate) = FaultRule::hang(OpKind::Read);
        vfs.schedule(rule.on_path(&vp(target)));
        gates.push(gate);
    }
    engine.resume_recovered();
    let both_entered = gates
        .iter()
        .all(|gate| gate.wait_until_entered(Duration::from_secs(5)));
    let second_start = fs::read_to_string(&path).unwrap();
    drop(engine);
    for gate in gates {
        gate.release();
    }
    assert!(both_entered);
    fs::write(&path, second_start).unwrap();

    let engine = open_fake(dir.path(), &vfs);
    engine.resume_recovered();
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    assert_eq!(engine.job(job).unwrap().verified_files, files.len() as u64);
}

#[test]
fn review_35_verify_history_keeps_counts_and_failure_kinds_after_compaction() {
    let dir = tempfile::tempdir().unwrap();
    let good = ["/src/a", "/src/b"];
    let failures = [("/dst/src/c", true), ("/dst/src/d", false)];
    let mut builder = FakeVfs::builder().dir("/dst").dir("/src");
    for path in good.into_iter().chain(["/src/c", "/src/d"]) {
        builder = builder.file_with_content(path, b"data");
    }
    let vfs = Arc::new(builder.build());
    vfs.schedule(FaultRule::corrupt_staged_byte(0).on_path(&vp(failures[0].0)));
    vfs.schedule(
        FaultRule::fail(
            OpKind::StagedReadback,
            quickthorn_vfs::VfsError::Io {
                message: "readback failure".into(),
            },
        )
        .on_path(&vp(failures[1].0)),
    );
    let engine = open_fake(dir.path(), &vfs);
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
                ..Default::default()
            }),
        )
        .unwrap();
    assert_eq!(engine.wait(job), Some(JobState::CompletedWithErrors));
    drop(engine);
    for compact in [false, true] {
        if compact {
            assert!(Journal::open(dir.path().join("queue"))
                .unwrap()
                .compact()
                .unwrap());
        }
        let engine = open_fake(dir.path(), &vfs);
        let summary = engine.job(job).unwrap();
        assert_eq!(summary.verified_files, good.len() as u64);
        assert_eq!(summary.verify_failed_files, failures.len() as u64);
        let saved = engine
            .failures(job, 0, failures.len().try_into().unwrap())
            .unwrap();
        for (path, mismatch) in failures {
            assert!(saved.failures.iter().any(|entry| entry.path == path
                && match &entry.error {
                    quickthorn_vfs::VfsError::VerifyMismatch { path: error_path } =>
                        mismatch && error_path == path,
                    quickthorn_vfs::VfsError::VerifyUnreadable {
                        path: error_path, ..
                    } => !mismatch && error_path == path,
                    _ => false,
                }));
        }
    }
}

#[test]
fn review_36_no_replace_metadata_failure_abandons_verified_staging() {
    let dir = tempfile::tempdir().unwrap();
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/dst")
            .file_with_content("/source", b"verified")
            .build(),
    );
    let engine = open_fake(dir.path(), &vfs);
    let (rule, gate) = FaultRule::hang(OpKind::StagedReadback);
    vfs.schedule(rule.on_path(&vp(TARGET)));
    let job = engine
        .submit(copy_exact(
            ConflictPolicy::Fail,
            TransferOptions {
                verify: true,
                ..Default::default()
            },
        ))
        .unwrap();
    let entered = gate.wait_until_entered(Duration::from_secs(5));
    vfs.schedule(
        FaultRule::fail(
            OpKind::Metadata,
            quickthorn_vfs::VfsError::Io {
                message: "destination lookup failed".into(),
            },
        )
        .on_path(&vp(TARGET)),
    );
    gate.release();
    assert!(entered);
    assert_eq!(engine.wait(job), Some(JobState::CompletedWithErrors));
    assert!(matches!(
        vfs.read(&vp(TARGET)),
        Err(quickthorn_vfs::VfsError::NotFound { .. })
    ));
    assert_eq!(vfs.in_flight_writes(), 0);
}

#[test]
fn review_35_parked_verify_failure_and_kept_folder_survive_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let vfs = filtered_fixture(b"kept");
    let engine = open_fake(dir.path(), &vfs);
    let filtered_move = JobSpec::new(
        JobRequest::Move {
            sources: vec![vp("/src")],
            destination: vp("/dst"),
        },
        ConflictPolicy::Fail,
    )
    .with_transfer_options(TransferOptions {
        filter: copy_filtered().transfer_options.filter,
        ..Default::default()
    });
    let moving = engine.submit(filtered_move).unwrap();
    assert_eq!(engine.wait(moving), Some(JobState::Completed));
    let source = vp("/source");
    let mut writer = vfs.write(&source, Default::default()).unwrap();
    writer.write_all(b"payload").unwrap();
    writer.finish().unwrap();
    vfs.schedule(FaultRule::corrupt_staged_byte(0).on_path(&vp(TARGET)));
    let copying = engine
        .submit(
            copy_exact(
                ConflictPolicy::Fail,
                TransferOptions {
                    verify: true,
                    ..Default::default()
                },
            )
            .with_error_policy(ErrorPolicy::Ask),
        )
        .unwrap();
    assert_eq!(engine.wait(copying), Some(JobState::AwaitingDecision));
    drop(engine);

    let engine = open_fake(dir.path(), &vfs);
    assert_eq!(
        engine.job(moving).unwrap().source_folders_kept,
        ["/src"].len() as u64
    );
    engine
        .resolve_failure_observed(copying, quickthorn_ops::FailureDecision::Skip, None)
        .unwrap();
    assert_eq!(engine.wait(copying), Some(JobState::CompletedWithErrors));
    drop(engine);
    assert!(Journal::open(dir.path().join("queue"))
        .unwrap()
        .compact()
        .unwrap());

    let engine = open_fake(dir.path(), &vfs);
    assert_eq!(
        engine.job(moving).unwrap().source_folders_kept,
        ["/src"].len() as u64
    );
    assert_eq!(
        engine.job(copying).unwrap().verify_failed_files,
        [TARGET].len() as u64
    );
    let failures = engine.failures(copying, 0, 1).unwrap();
    assert_eq!(failures.failures[0].path, TARGET);
    assert!(
        matches!(&failures.failures[0].error, quickthorn_vfs::VfsError::VerifyMismatch { path } if path == TARGET)
    );
}

fn review2_filtered_move(
    source: &quickthorn_vfs::VPath,
    target: &quickthorn_vfs::VPath,
) -> JobSpec {
    JobSpec::new(
        JobRequest::MoveTo {
            source: source.clone(),
            target: target.clone(),
        },
        ConflictPolicy::Fail,
    )
    .with_error_policy(ErrorPolicy::Continue)
    .with_transfer_options(TransferOptions {
        filter: Some(TransferFilter {
            include: vec!["*.keep".into()],
            ..Default::default()
        }),
        ..Default::default()
    })
}

fn review2_write(vfs: &dyn VfsProvider, target: &quickthorn_vfs::VPath, bytes: &[u8]) {
    let mut writer = vfs.write(target, Default::default()).unwrap();
    writer.write_all(bytes).unwrap();
    writer.finish().unwrap();
}

#[test]
fn review2_b_replayed_filtered_link_refuses_replacement_directory() {
    let dir = tempfile::tempdir().unwrap();
    let source = vp("/source.keep");
    let target = vp("/target");
    let excluded = vp("/source.keep/excluded.tmp");
    let vfs = Arc::new(FakeVfs::builder().symlink("/source.keep", None).build());
    let engine = open_fake(dir.path(), &vfs);
    let job = engine
        .submit(review2_filtered_move(&source, &target))
        .unwrap();
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    drop(engine);
    truncate_before(&dir.path().join("queue"), r#"{"Started":"#);
    vfs.delete(&target, DeleteMode::Single).unwrap();
    vfs.mkdir(&source).unwrap();
    review2_write(&*vfs, &excluded, b"excluded");

    let engine = open_fake(dir.path(), &vfs);
    engine.resume_recovered();
    assert_eq!(engine.wait(job), Some(JobState::CompletedWithErrors));
    assert!(vfs.metadata(&excluded).is_ok());
    assert!(matches!(
        vfs.metadata(&target),
        Err(quickthorn_vfs::VfsError::NotFound { .. })
    ));
}

#[test]
fn review2_b_filtered_leaf_refuses_directory_merge_after_kind_check() {
    review2_filtered_leaf_replacement(true);
}

#[test]
fn review2_b_filtered_leaf_refuses_directory_expansion_after_kind_check() {
    review2_filtered_leaf_replacement(false);
}

fn review2_filtered_leaf_replacement(merge: bool) {
    let dir = tempfile::tempdir().unwrap();
    let source = vp("/src/source.keep");
    let target = vp("/dst/source.keep");
    let excluded = vp("/src/source.keep/excluded.tmp");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/src")
            .dir("/dst")
            .file_with_content("/src/source.keep", b"selected")
            .build(),
    );
    let engine = open_fake(dir.path(), &vfs);
    let mut spec = review2_filtered_move(&source, &target);
    spec.request = JobRequest::Move {
        sources: vec![source.clone()],
        destination: vp("/dst"),
    };
    let job = engine.submit(spec).unwrap();
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    drop(engine);
    truncate_before(&dir.path().join("queue"), r#"{"Started":"#);
    vfs.delete(&target, DeleteMode::Single).unwrap();
    review2_write(&*vfs, &source, b"selected");

    let engine = open_fake(dir.path(), &vfs);
    let (rule, gate) = if merge {
        vfs.mkdir(&target).unwrap();
        let (rule, gate) = FaultRule::hang(OpKind::Metadata);
        (rule.on_path(&target), gate)
    } else {
        vfs.schedule(
            FaultRule::fail(
                OpKind::Rename,
                quickthorn_vfs::VfsError::CrossDevice {
                    from: source.display(),
                    to: target.display(),
                },
            )
            .on_path(&source),
        );
        let (rule, gate) = FaultRule::hang(OpKind::Rename);
        (rule.on_path(&source), gate)
    };
    vfs.schedule(rule);
    engine.resume_recovered();
    let entered = gate.wait_until_entered(Duration::from_secs(5));
    let replacement = (|| {
        vfs.delete(&source, DeleteMode::Single)?;
        vfs.mkdir(&source)?;
        let mut writer = vfs.write(&excluded, Default::default())?;
        writer.write_all(b"excluded")?;
        writer.finish()
    })();
    gate.release();
    assert!(entered);
    replacement.unwrap();
    assert_eq!(engine.wait(job), Some(JobState::CompletedWithErrors));
    assert!(vfs.metadata(&excluded).is_ok());
    assert!(matches!(
        vfs.metadata(&vp("/dst/source.keep/excluded.tmp")),
        Err(quickthorn_vfs::VfsError::NotFound { .. })
    ));
    assert_eq!(vfs.call_count(OpKind::List), 0);
}

#[test]
fn review2_a_reopened_directory_cleanup_keeps_replacement_file() {
    let dir = tempfile::tempdir().unwrap();
    let source = vp("/source");
    let vfs = Arc::new(
        FakeVfs::builder()
            .dir("/source")
            .dir("/dst")
            .file_with_content("/source/child", b"selected")
            .dir("/dst/source")
            .build(),
    );
    let engine = open_fake(dir.path(), &vfs);
    let job = engine
        .submit(
            JobSpec::new(
                JobRequest::Move {
                    sources: vec![source.clone()],
                    destination: vp("/dst"),
                },
                ConflictPolicy::Fail,
            )
            .with_error_policy(ErrorPolicy::Continue),
        )
        .unwrap();
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    drop(engine);

    let queue = dir.path().join("queue");
    let text = fs::read_to_string(&queue).unwrap();
    let start = text.rfind(r#"{"Started":"#).unwrap();
    assert!(text[start..]
        .lines()
        .next()
        .unwrap()
        .contains(r#""source""#));
    fs::write(&queue, &text[..start]).unwrap();
    let replacement = b"unrelated file";
    review2_write(&*vfs, &source, replacement);

    let engine = open_fake(dir.path(), &vfs);
    engine.resume_recovered();
    assert_eq!(engine.wait(job), Some(JobState::CompletedWithErrors));
    assert_eq!(
        vfs.read(&source).unwrap().read_to_end().unwrap(),
        replacement
    );
    assert_eq!(
        vfs.read(&vp("/dst/source/child"))
            .unwrap()
            .read_to_end()
            .unwrap(),
        b"selected"
    );
}

fn review2_interrupted_verified_move(
    captured: bool,
) -> (tempfile::TempDir, Arc<FakeVfs>, quickthorn_api::JobId) {
    let dir = tempfile::tempdir().unwrap();
    let source = vp("/src/data.keep");
    let target = vp("/dst/data.keep");
    let vfs = filtered_fixture(b"original");
    vfs.schedule(
        FaultRule::fail(
            OpKind::Rename,
            quickthorn_vfs::VfsError::CrossDevice {
                from: source.display(),
                to: target.display(),
            },
        )
        .on_path(&source),
    );
    vfs.schedule(
        FaultRule::fail(
            OpKind::Delete,
            quickthorn_vfs::VfsError::Other {
                message: "interrupt before source unlink".into(),
            },
        )
        .on_path(&source),
    );
    let request = if captured {
        JobRequest::TransferChildren {
            operation: quickthorn_api::TransferOperation::Move,
            parent: vp("/src"),
            names: vec![quickthorn_vfs::VfsName::from("data.keep")].into(),
            destination: vp("/dst"),
        }
    } else {
        JobRequest::MoveTo {
            source: source.clone(),
            target: target.clone(),
        }
    };
    let engine = open_fake(dir.path(), &vfs);
    let job = engine
        .submit(
            JobSpec::new(request, ConflictPolicy::Fail)
                .with_error_policy(ErrorPolicy::Continue)
                .with_transfer_options(TransferOptions {
                    verify: true,
                    ..Default::default()
                }),
        )
        .unwrap();
    assert_eq!(engine.wait(job), Some(JobState::CompletedWithErrors));
    drop(engine);
    assert_eq!(
        vfs.read(&target).unwrap().read_to_end().unwrap(),
        b"original"
    );
    assert!(vfs.metadata(&source).is_ok());
    let queue = dir.path().join("queue");
    let text = fs::read_to_string(&queue).unwrap();
    let start = text.rfind(r#"{"Started":"#).unwrap();
    assert!(text[start..]
        .lines()
        .next()
        .unwrap()
        .contains(r#""src","data.keep""#));
    fs::write(queue, &text[..start]).unwrap();
    let vfs = filtered_fixture(b"original");
    review2_write(&*vfs, &target, b"original");
    (dir, vfs, job)
}

#[test]
fn review2_d_recovered_captured_move_removes_unchanged_source() {
    let (dir, vfs, job) = review2_interrupted_verified_move(true);
    let engine = open_fake(dir.path(), &vfs);
    engine.resume_recovered();
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    assert!(matches!(
        vfs.metadata(&vp("/src/data.keep")),
        Err(quickthorn_vfs::VfsError::NotFound { .. })
    ));
    assert_eq!(
        vfs.read(&vp("/dst/data.keep"))
            .unwrap()
            .read_to_end()
            .unwrap(),
        b"original"
    );
}

#[test]
fn review2_g_second_resume_recognizes_source_unlinked_before_finished() {
    let (dir, vfs, job) = review2_interrupted_verified_move(false);
    let engine = open_fake(dir.path(), &vfs);
    engine.resume_recovered();
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    drop(engine);
    assert!(matches!(
        vfs.metadata(&vp("/src/data.keep")),
        Err(quickthorn_vfs::VfsError::NotFound { .. })
    ));

    let queue = dir.path().join("queue");
    let text = fs::read_to_string(&queue).unwrap();
    let finish = text.rfind(r#"{"Finished":"#).unwrap();
    fs::write(queue, &text[..finish]).unwrap();
    let engine = open_fake(dir.path(), &vfs);
    engine.resume_recovered();
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    assert_eq!(
        vfs.read(&vp("/dst/data.keep"))
            .unwrap()
            .read_to_end()
            .unwrap(),
        b"original"
    );
}
