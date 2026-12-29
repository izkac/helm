#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::parallel_support::vp;
use quickthorn_ops::{
    Clock, ConflictPolicy, Engine, JobRequest, JobSpec, JobState, OpsError, TransferOptions,
};
use quickthorn_testkit::FakeVfs;
use quickthorn_vfs::VfsProvider;

const CHUNK: u64 = 64 * 1024;

pub(super) struct SteppedClock {
    pub(super) base: Instant,
    waits: Mutex<Vec<Duration>>,
    elapsed: Mutex<Duration>,
}

impl SteppedClock {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            base: Instant::now(),
            waits: Mutex::default(),
            elapsed: Mutex::default(),
        })
    }
}

impl Clock for SteppedClock {
    fn now(&self) -> Instant {
        self.base + *self.elapsed.lock().unwrap()
    }

    fn wait_for_transfer(&self, deadline: Instant, _wait: &mut dyn FnMut(Duration)) {
        let delay = deadline - self.now();
        self.waits.lock().unwrap().push(delay);
        *self.elapsed.lock().unwrap() += delay;
    }
}

fn spec(name: &str, limit: Option<u64>) -> JobSpec {
    JobSpec::new(
        JobRequest::CopyTo {
            source: vp("/src/file"),
            target: vp(name),
        },
        ConflictPolicy::Overwrite,
    )
    .with_transfer_options(TransferOptions {
        speed_limit: limit,
        ..TransferOptions::default()
    })
}

fn fixture(bytes: u64) -> (Arc<FakeVfs>, Arc<SteppedClock>, Engine) {
    let vfs = Arc::new(
        FakeVfs::builder()
            .file_with_content("/src/file", vec![95; bytes as usize])
            .dir("/dst")
            .build(),
    );
    let clock = SteppedClock::new();
    let engine = Engine::new(vfs.clone(), |_| {}).with_clock(clock.clone());
    (vfs, clock, engine)
}

fn copy_waits(bytes: u64, job_rate: Option<u64>, global_rate: Option<u64>) -> Vec<Duration> {
    let (_, clock, engine) = fixture(bytes);
    engine.set_global_speed_limit(global_rate).unwrap();
    let job = engine.submit(spec("/dst/copy", job_rate)).unwrap();
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    let waits = clock.waits.lock().unwrap().clone();
    waits
}

#[test]
fn the_lower_limit_controls_reproducible_chunk_grants() {
    let rate = 16 * CHUNK;
    let bytes = 16 * rate;
    let burst = rate / 4;
    let wait_per_chunk = Duration::from_secs(1) / (rate / CHUNK) as u32;
    let expected = vec![wait_per_chunk; ((bytes - burst) / CHUNK) as usize];
    assert_eq!(copy_waits(bytes, Some(rate), Some(4 * rate)), expected);
    assert_eq!(copy_waits(bytes, Some(rate), Some(4 * rate)), expected);
    assert_eq!(copy_waits(bytes, Some(4 * rate), Some(rate)), expected);
    assert!(copy_waits(bytes, None, None).is_empty());
}

#[test]
fn invalid_limits_are_typed_and_terminal_jobs_refuse_changes() {
    let (_, _, engine) = fixture(CHUNK);
    let invalid = CHUNK - 1;
    assert!(matches!(
        engine.set_global_speed_limit(Some(invalid)),
        Err(OpsError::InvalidTransferSpeedLimit { limit }) if limit == invalid
    ));
    let job = engine.submit(spec("/dst/copy", None)).unwrap();
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    assert!(matches!(
        engine.set_job_speed_limit(job, Some(CHUNK)),
        Err(OpsError::TerminalTransferSpeedLimit { job: refused }) if refused == job
    ));
}

#[test]
fn overlapping_jobs_draw_from_one_global_bucket() {
    let (vfs, clock, engine) = fixture(CHUNK);
    let engine = engine.with_max_concurrent(2);
    engine.set_global_speed_limit(Some(CHUNK)).unwrap();
    let (rule, gate) =
        quickthorn_testkit::FaultRule::hang(quickthorn_testkit::OpKind::NoReplacePublish);
    vfs.schedule(rule.on_path(&vp("/dst/first")));
    let first = engine.submit(spec("/dst/first", None)).unwrap();
    let entered = gate.wait_until_entered(Duration::from_secs(5));
    if !entered {
        gate.release();
    }
    assert!(entered, "first job must be active after drawing its chunk");
    let second = engine.submit(spec("/dst/second", None)).unwrap();
    let second_state = engine.wait(second);
    gate.release();
    assert_eq!(second_state, Some(JobState::Completed));
    assert_eq!(engine.wait(first), Some(JobState::Completed));
    assert_eq!(*clock.waits.lock().unwrap(), [Duration::from_secs(1)]);
}

struct ParkedClock {
    stepped: Arc<SteppedClock>,
    entered: std::sync::mpsc::Sender<Duration>,
}

impl Clock for ParkedClock {
    fn now(&self) -> Instant {
        self.stepped.now()
    }

    fn wait_for_transfer(&self, deadline: Instant, wait: &mut dyn FnMut(Duration)) {
        let delay = deadline - self.now();
        if self.entered.send(delay).is_ok() {
            wait(Duration::from_secs(30));
        }
        // Any repeated wait is visible to the test. Always advance afterwards
        // so a regression can settle instead of parking the test indefinitely.
        *self.stepped.elapsed.lock().unwrap() += delay;
    }
}

#[test]
fn changing_pausing_and_cancelling_a_waiting_transfer() {
    for expected in [JobState::Completed, JobState::Paused, JobState::Cancelled] {
        let (vfs, clock, _) = fixture(4 * CHUNK);
        let (entered, waiting) = std::sync::mpsc::channel();
        let engine = Engine::new(vfs.clone(), |_| {}).with_clock(Arc::new(ParkedClock {
            stepped: clock,
            entered,
        }));
        let job = engine.submit(spec("/dst/copy", Some(CHUNK))).unwrap();
        assert_eq!(
            waiting.recv_timeout(Duration::from_secs(5)).unwrap(),
            Duration::from_secs(1)
        );
        match expected {
            JobState::Completed => engine.set_job_speed_limit(job, None).unwrap(),
            JobState::Paused => engine.pause(job).unwrap(),
            JobState::Cancelled => engine.cancel(job).unwrap(),
            _ => unreachable!(),
        }
        assert_eq!(engine.wait(job), Some(expected));
        assert!(waiting.try_recv().is_err());
        assert_eq!(
            engine.job(job).unwrap().transfer_options.speed_limit,
            (expected != JobState::Completed).then_some(CHUNK)
        );
        assert_eq!(
            vfs.metadata(&vp("/dst/copy")).is_ok(),
            expected == JobState::Completed
        );
    }
}

struct SegmentedCopy(Arc<FakeVfs>);

impl VfsProvider for SegmentedCopy {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        quickthorn_vfs::Capabilities {
            fast_copy: true,
            ..self.0.capabilities()
        }
    }

    fn metadata(
        &self,
        path: &quickthorn_vfs::VPath,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        self.0.metadata(path)
    }

    fn read(
        &self,
        path: &quickthorn_vfs::VPath,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::ReadHandle> {
        self.0.read(path)
    }

    fn write(
        &self,
        path: &quickthorn_vfs::VPath,
        opts: quickthorn_vfs::WriteOptions,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::WriteHandle> {
        self.0.write(path, opts)
    }

    fn fast_copy(
        &self,
        source: &quickthorn_vfs::VPath,
        target: &quickthorn_vfs::VPath,
        options: quickthorn_vfs::FastCopyOptions,
        progress: &mut dyn FnMut(quickthorn_vfs::FastCopyProgress) -> bool,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::FastCopyReport> {
        let mut reader = self.read(source)?;
        let mut writer = self.write(
            target,
            quickthorn_vfs::WriteOptions {
                staging_tag: options.staging_tag,
                require_proof: options.require_proof,
                no_replace: options.no_replace,
                direct_new_file: options.direct_new_file,
            },
        )?;
        let mut buf = vec![0; (2 * CHUNK) as usize];
        let mut bytes_copied = 0;
        loop {
            let count = reader.read(&mut buf)?;
            if count == 0 {
                break;
            }
            writer.write_all(&buf[..count])?;
            bytes_copied += count as u64;
            if !progress(quickthorn_vfs::FastCopyProgress { bytes_copied }) {
                return Err(quickthorn_vfs::VfsError::FastCopyFallback {
                    message: "interrupted".into(),
                });
            }
        }
        let proof = writer.finish_with_proof()?.proof;
        Ok(quickthorn_vfs::FastCopyReport {
            bytes_copied,
            mechanism: quickthorn_vfs::FastCopyMechanism::ReadWrite,
            proof,
        })
    }
}

#[test]
fn an_existing_fast_copy_repays_segment_debt() {
    let segment = 2 * CHUNK;
    let bytes = 3 * segment;
    let (vfs, clock, _) = fixture(bytes);
    let (rule, gate) = quickthorn_testkit::FaultRule::hang(quickthorn_testkit::OpKind::WriteChunk);
    vfs.schedule(rule.on_path(&vp("/dst/copy")).after_bytes(segment));
    let engine =
        Engine::new(Arc::new(SegmentedCopy(vfs.clone())), |_| {}).with_clock(clock.clone());
    let job = engine.submit(spec("/dst/copy", None)).unwrap();
    let entered = gate.wait_until_entered(Duration::from_secs(5));
    let set = engine.set_job_speed_limit(job, Some(CHUNK));
    gate.release();
    assert!(entered);
    set.unwrap();
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    assert_eq!(vfs.metadata(&vp("/dst/copy")).unwrap().size, bytes);
    let rate = CHUNK;
    let burst = CHUNK;
    assert_eq!(
        *clock.waits.lock().unwrap(),
        [
            Duration::from_secs((segment - burst) / rate),
            Duration::from_secs(segment / rate),
        ]
    );
}

#[test]
fn a_global_limit_change_reaches_a_paused_job_on_resume() {
    let chunks = 4;
    let (vfs, clock, engine) = fixture(chunks * CHUNK);
    let (rule, gate) = quickthorn_testkit::FaultRule::hang(quickthorn_testkit::OpKind::WriteChunk);
    vfs.schedule(rule.on_path(&vp("/dst/copy")));
    let job = engine.submit(spec("/dst/copy", None)).unwrap();
    let entered = gate.wait_until_entered(Duration::from_secs(5));
    let pause = engine.pause(job);
    gate.release();
    assert!(entered);
    pause.unwrap();
    assert_eq!(engine.wait(job), Some(JobState::Paused));
    assert!(clock.waits.lock().unwrap().is_empty());

    engine.set_global_speed_limit(Some(CHUNK)).unwrap();
    engine.resume(job).unwrap();
    assert_eq!(engine.wait(job), Some(JobState::Completed));
    let expected = vec![Duration::from_secs(1); (chunks - 1) as usize];
    assert_eq!(*clock.waits.lock().unwrap(), expected);
}

struct CountedReads {
    vfs: Arc<FakeVfs>,
    bytes: Arc<std::sync::atomic::AtomicU64>,
}

struct CountedSource {
    reader: quickthorn_vfs::ReadHandle,
    bytes: Arc<std::sync::atomic::AtomicU64>,
}

impl quickthorn_vfs::ReadSource for CountedSource {
    fn read_chunk(&mut self, buf: &mut [u8]) -> quickthorn_vfs::Result<usize> {
        let count = self.reader.read(buf)?;
        self.bytes
            .fetch_add(count as u64, std::sync::atomic::Ordering::Relaxed);
        Ok(count)
    }
}

impl VfsProvider for CountedReads {
    fn capabilities(&self) -> quickthorn_vfs::Capabilities {
        self.vfs.capabilities()
    }

    fn metadata(
        &self,
        path: &quickthorn_vfs::VPath,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::Metadata> {
        self.vfs.metadata(path)
    }

    fn read(
        &self,
        path: &quickthorn_vfs::VPath,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::ReadHandle> {
        Ok(quickthorn_vfs::ReadHandle::new(Box::new(CountedSource {
            reader: self.vfs.read(path)?,
            bytes: self.bytes.clone(),
        })))
    }

    fn write(
        &self,
        path: &quickthorn_vfs::VPath,
        opts: quickthorn_vfs::WriteOptions,
    ) -> quickthorn_vfs::Result<quickthorn_vfs::WriteHandle> {
        self.vfs.write(path, opts)
    }
}

struct StationaryClock {
    now: Instant,
    waits: std::sync::mpsc::Sender<()>,
}

impl Clock for StationaryClock {
    fn now(&self) -> Instant {
        self.now
    }

    fn wait_for_transfer(&self, _deadline: Instant, wait: &mut dyn FnMut(Duration)) {
        let _ = self.waits.send(());
        wait(Duration::from_secs(30));
    }
}

#[test]
fn review_34_parallel_provider_reads_stay_within_the_shared_grant() {
    let targets = ["/dst/first", "/dst/second", "/dst/third"];
    let (vfs, _, _) = fixture(CHUNK);
    let bytes = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let (waits, waiting) = std::sync::mpsc::channel();
    let engine = Engine::new(
        Arc::new(CountedReads {
            vfs: vfs.clone(),
            bytes: bytes.clone(),
        }),
        |_| {},
    )
    .with_max_concurrent(targets.len())
    .with_clock(Arc::new(StationaryClock {
        now: Instant::now(),
        waits,
    }));
    engine.set_global_speed_limit(Some(CHUNK)).unwrap();
    let jobs = targets.map(|target| {
        let mut job = spec(target, None);
        job.transfer_options.verify = true;
        engine.submit(job).unwrap()
    });
    let all_waiting = jobs
        .iter()
        .all(|_| waiting.recv_timeout(Duration::from_secs(5)).is_ok());
    let read = bytes.load(std::sync::atomic::Ordering::Relaxed) + vfs.staged_readback_bytes();
    engine.set_global_speed_limit(None).unwrap();
    for job in jobs {
        assert_eq!(engine.wait(job), Some(JobState::Completed));
    }
    assert!(all_waiting);
    assert_eq!(read, CHUNK);
}
