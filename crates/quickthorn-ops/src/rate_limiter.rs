//! Transfer byte budgets, shared by a job's workers and by the whole engine.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::engine::lock;
use crate::{Clock, Control};

const NANOS_PER_SECOND: i128 = 1_000_000_000;

#[derive(Debug, Clone, Copy)]
pub(crate) struct RateLimiter {
    rate: u64,
    burst: i128,
    // Byte-nanoseconds preserve fractional refill across chunk boundaries.
    tokens: i128,
    last: Instant,
    generation: u64,
}

#[derive(Debug, PartialEq, Eq)]
enum Grant {
    Ready,
    WaitUntil(Instant),
}

impl RateLimiter {
    fn new(rate: u64, now: Instant) -> Self {
        let burst =
            (i128::from(rate) * 250_000_000).max(crate::runner::CHUNK as i128 * NANOS_PER_SECOND);
        static NEXT_GENERATION: AtomicU64 = AtomicU64::new(0);
        Self {
            rate,
            burst,
            tokens: burst,
            last: now,
            generation: NEXT_GENERATION.fetch_add(1, Ordering::Relaxed),
        }
    }

    pub(crate) fn limit(&self) -> u64 {
        self.rate
    }

    fn refill(&mut self, now: Instant) {
        let elapsed = now.saturating_duration_since(self.last).as_nanos() as i128;
        self.tokens = (self.tokens + elapsed * i128::from(self.rate)).min(self.burst);
        self.last = now;
    }

    fn deadline(&self, bytes: u64) -> Option<Instant> {
        let required = (i128::from(bytes) * NANOS_PER_SECOND).min(self.burst);
        let shortfall = required - self.tokens;
        (shortfall > 0).then(|| {
            let rate = i128::from(self.rate);
            let delay = ((shortfall + rate - 1) / rate) as u64;
            self.last + Duration::from_nanos(delay)
        })
    }

    fn acquire(&mut self, bytes: u64, now: Instant) -> Grant {
        self.refill(now);
        if let Some(deadline) = self.deadline(bytes) {
            return Grant::WaitUntil(deadline);
        }
        self.charge(bytes);
        Grant::Ready
    }

    fn charge(&mut self, bytes: u64) {
        self.tokens -= i128::from(bytes) * NANOS_PER_SECOND;
    }

    pub(crate) fn set(bucket: &mut Option<Self>, rate: Option<u64>, now: Instant) {
        let Some(rate) = rate else {
            *bucket = None;
            return;
        };
        let mut next = Self::new(rate, now);
        if let Some(old) = bucket {
            old.refill(now);
            next.tokens = next.burst.min(old.tokens);
            next.generation = old.generation;
        }
        *bucket = Some(next);
    }
}

pub(crate) type GlobalRate = Arc<Mutex<Option<RateLimiter>>>;

#[derive(Default)]
struct JobRate {
    bucket: Option<RateLimiter>,
    revision: u64,
    waiters: usize,
}

pub(crate) struct TransferRate {
    job: Mutex<JobRate>,
    changed: Condvar,
    global: GlobalRate,
    clock: Arc<dyn Clock>,
}

impl TransferRate {
    pub(crate) fn new(clock: Arc<dyn Clock>, global: GlobalRate, rate: Option<u64>) -> Self {
        Self {
            job: Mutex::new(JobRate {
                bucket: rate.map(|rate| RateLimiter::new(rate, clock.now())),
                ..JobRate::default()
            }),
            changed: Condvar::new(),
            global,
            clock,
        }
    }

    pub(crate) fn set_job_limit(&self, rate: Option<u64>) {
        let mut job = lock(&self.job);
        RateLimiter::set(&mut job.bucket, rate, self.clock.now());
        self.notify(&mut job);
    }

    pub(crate) fn is_waiting(&self) -> bool {
        lock(&self.job).waiters > 0
    }

    pub(crate) fn wake(&self) {
        self.notify(&mut lock(&self.job));
    }

    fn notify(&self, job: &mut JobRate) {
        job.revision = job.revision.wrapping_add(1);
        self.changed.notify_all();
    }

    pub(crate) fn reserve(&self, control: &Control, bytes: u64) -> Option<[Option<u64>; 2]> {
        self.wait(control, bytes, 0)
    }

    pub(crate) fn refund(&self, permits: [Option<u64>; 2], unused: u64) {
        if unused == 0 {
            return;
        }
        let mut job = lock(&self.job);
        let mut global = lock(&self.global);
        let now = self.clock.now();
        for (bucket, permit) in [job.bucket.as_mut(), global.as_mut()]
            .into_iter()
            .zip(permits)
        {
            if let Some(bucket) = bucket.filter(|bucket| Some(bucket.generation) == permit) {
                bucket.refill(now);
                bucket.tokens =
                    (bucket.tokens + i128::from(unused) * NANOS_PER_SECOND).min(bucket.burst);
            }
        }
        self.notify(&mut job);
    }

    /// The provider has already copied this segment. Charge it immediately
    /// and clear the debt before returning control for the next segment.
    pub(crate) fn account_segment(&self, control: &Control, bytes: u64) -> bool {
        self.wait(control, 0, bytes).is_some()
    }

    fn wait(&self, control: &Control, bytes: u64, mut segment: u64) -> Option<[Option<u64>; 2]> {
        loop {
            let mut job = lock(&self.job);
            let mut global = lock(&self.global);
            let now = self.clock.now();
            if segment != 0 {
                for bucket in [job.bucket.as_mut(), global.as_mut()].into_iter().flatten() {
                    bucket.refill(now);
                    bucket.charge(segment);
                }
                segment = 0;
            }
            if control.interrupted() {
                return None;
            }
            // Commit both grants together. A worker can wait for one budget
            // without claiming tokens from the other.
            let (mut next_job, mut next_global) = (job.bucket, *global);
            let deadline = [next_job.as_mut(), next_global.as_mut()]
                .into_iter()
                .flatten()
                .filter_map(|bucket| match bucket.acquire(bytes, now) {
                    Grant::Ready => None,
                    Grant::WaitUntil(deadline) => Some(deadline),
                })
                .max();
            let Some(deadline) = deadline else {
                job.bucket = next_job;
                *global = next_global;
                return Some([
                    next_job.map(|bucket| bucket.generation),
                    next_global.map(|bucket| bucket.generation),
                ]);
            };
            drop(global);
            let revision = job.revision;
            job.waiters += 1;
            drop(job);
            self.clock.wait_for_transfer(deadline, &mut |duration| {
                let job = lock(&self.job);
                if job.revision == revision && !control.interrupted() {
                    let _wait = self.changed.wait_timeout(job, duration);
                }
            });
            lock(&self.job).waiters -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transfer_rate_limit_burst_larger_grant_and_rate_change_keep_debt() {
        let start = Instant::now();
        let chunk = crate::runner::CHUNK as u64;
        let rate = chunk * 8;
        let burst = rate / 4;
        let mut bucket = Some(RateLimiter::new(rate, start));
        let initial = bucket.as_mut().unwrap();

        assert_eq!(initial.acquire(2 * burst, start), Grant::Ready);
        assert_eq!(
            initial.deadline(0),
            Some(start + Duration::from_millis(250))
        );
        let changed_at = start + Duration::from_millis(125);
        RateLimiter::set(&mut bucket, Some(2 * rate), changed_at);
        let changed = bucket.as_mut().unwrap();
        let expected = Duration::from_secs(1) / (2 * rate / (burst / 2 + chunk)) as u32;
        assert_eq!(changed.deadline(chunk), Some(changed_at + expected));
        changed.refill(start + Duration::from_secs(60));
        assert_eq!(changed.tokens, i128::from(2 * burst) * NANOS_PER_SECOND);
    }
}
