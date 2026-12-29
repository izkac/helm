//! How many small items to work on at once, found by trying.
//!
//! The best number depends on the drive, the processor and whatever reads
//! along (a virus scanner), and a wrong one can take twice as long. Every job
//! starts with the number that is usually best. A long one then runs a batch
//! with one worker more, or one fewer, and keeps the change when it is clearly
//! faster. What was learned serves the later jobs of this process.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The kind of work and the places it goes between.
pub(crate) type Key = (&'static str, u64, u64);

/// Trying costs a fraction of a second, which only long work earns back.
const WORK_BEFORE_TRYING: Duration = Duration::from_secs(2);
/// A batch shorter than this says little about speed.
const SHORTEST: Duration = Duration::from_millis(150);
/// How much faster another number must be to replace the present one.
const CLEARLY: f64 = 1.15;
/// Bytes that take about as long as opening, creating and closing one file.
const BYTES_PER_FILE: u64 = 256 * 1024;

/// Work units for one item of `bytes`, so batches of different files compare.
pub(crate) fn weight(bytes: u64) -> u64 {
    // In 1/16ths: a file counts 16, and more with its size.
    16 + bytes * 16 / BYTES_PER_FILE
}

#[derive(Debug, Clone, Copy)]
struct Known {
    best: usize,
    /// Work per second with `best`.
    rate: f64,
    worked: Duration,
    /// Bit `n`: `n` workers were tried.
    tried: u32,
}

impl Known {
    fn candidate(&self, most: usize) -> Option<usize> {
        let untried = |n: usize| (1..=most).contains(&n) && self.tried & (1 << n) == 0;
        [self.best + 1, self.best - 1]
            .into_iter()
            .find(|&n| untried(n))
            .filter(|_| self.rate > 0.0 && self.worked >= WORK_BEFORE_TRYING)
    }

    fn learn(&mut self, width: usize, rate: f64, took: Duration) {
        self.tried |= 1 << width;
        if width == self.best {
            self.rate = rate;
            self.worked += took;
        } else if rate > self.rate * CLEARLY {
            self.best = width;
            self.rate = rate;
        }
    }
}

static KNOWN: Mutex<Option<HashMap<Key, Known>>> = Mutex::new(None);

fn with_known<R>(run: impl FnOnce(&mut HashMap<Key, Known>) -> R) -> R {
    let mut known = KNOWN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    run(known.get_or_insert_with(HashMap::new))
}

/// One batch at one number of workers.
pub(crate) struct Pace {
    /// `None` when the number is given and nothing is learned.
    key: Option<Key>,
    pub(crate) width: usize,
    /// While trying: the number to fall back to and its speed.
    fallback: Option<(usize, f64)>,
    limit: AtomicUsize,
    joined: AtomicUsize,
    done: AtomicU64,
    began: Instant,
}

impl Pace {
    /// `usual` workers, or what an earlier batch found better, up to `most`.
    pub(crate) fn start(key: Key, usual: usize, most: usize) -> Self {
        let most = most.min(31);
        let usual = usual.clamp(1, most.max(1));
        let (width, fallback) = with_known(|known| {
            // Places come and go with connections; forgetting costs little.
            if known.len() > 64 {
                known.clear();
            }
            let known = known.entry(key).or_insert(Known {
                best: usual,
                rate: 0.0,
                worked: Duration::ZERO,
                tried: 0,
            });
            match known.candidate(most) {
                Some(width) => (width, Some((known.best, known.rate))),
                None => (known.best.min(most.max(1)), None),
            }
        });
        Self::new(Some(key), width, fallback)
    }

    /// Exactly `width` workers.
    pub(crate) fn fixed(width: usize) -> Self {
        Self::new(None, width.max(1), None)
    }

    fn new(key: Option<Key>, width: usize, fallback: Option<(usize, f64)>) -> Self {
        Self {
            key,
            width,
            fallback,
            limit: AtomicUsize::new(width),
            joined: AtomicUsize::new(0),
            done: AtomicU64::new(0),
            began: Instant::now(),
        }
    }

    /// Called once by each worker, which passes the answer to [`Self::go_on`].
    pub(crate) fn join(&self) -> usize {
        self.joined.fetch_add(1, Ordering::Relaxed)
    }

    /// Whether this worker takes more: not when one too many slows the others.
    pub(crate) fn go_on(&self, worker: usize) -> bool {
        worker < self.limit.load(Ordering::Relaxed)
    }

    /// Count finished work.
    pub(crate) fn did(&self, weight: u64) {
        let done = self.done.fetch_add(weight, Ordering::Relaxed) + weight;
        self.judge(done, self.began.elapsed());
    }

    fn judge(&self, done: u64, took: Duration) {
        if let Some((best, rate)) = self.fallback {
            if took >= SHORTEST && (done as f64) < rate * took.as_secs_f64() {
                self.limit.store(best.min(self.width), Ordering::Relaxed);
            }
        }
    }

    /// Remember how fast a whole batch went. Not called for one cut short.
    pub(crate) fn finish(&self) {
        let Some(key) = self.key else { return };
        let took = self.began.elapsed();
        if took >= SHORTEST {
            let rate = self.done.load(Ordering::Relaxed) as f64 / took.as_secs_f64();
            with_known(|known| {
                if let Some(known) = known.get_mut(&key) {
                    known.learn(self.width, rate, took);
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Batches of one second on a machine where `speed(n)` is the work done by
    /// `n` workers; returns the number each batch used.
    fn batches(usual: usize, most: usize, speed: impl Fn(usize) -> f64) -> Vec<usize> {
        let mut known = Known {
            best: usual,
            rate: 0.0,
            worked: Duration::ZERO,
            tried: 0,
        };
        (0..12)
            .map(|_| {
                let width = known.candidate(most).unwrap_or(known.best);
                known.learn(width, speed(width), Duration::from_secs(1));
                width
            })
            .collect()
    }

    #[test]
    fn the_usual_number_stays_when_its_neighbours_are_slower() {
        let used = batches(4, 8, |n| [0.0, 1.0, 1.8, 2.4, 3.2, 2.0, 1.8, 1.7, 1.6][n]);
        assert_eq!(used, [4, 4, 5, 3, 4, 4, 4, 4, 4, 4, 4, 4]);
    }

    #[test]
    fn a_long_job_climbs_to_the_best_number() {
        assert_eq!(batches(3, 8, |n| n.min(6) as f64)[2..7], [4, 5, 6, 7, 6]);
        assert_eq!(batches(4, 8, |n| 1.0 / n as f64)[2..8], [5, 3, 2, 1, 1, 1]);
        assert!(batches(2, 2, |n| n as f64).iter().all(|&n| n <= 2));
    }

    #[test]
    fn one_worker_too_many_leaves_early() {
        let trial = |fallback| Pace::new(None, 5, fallback);
        let slow = trial(Some((4, 1000.0)));
        slow.judge(10, SHORTEST / 2);
        assert!(slow.go_on(4), "too early to tell");
        slow.judge(100, Duration::from_millis(200));
        assert!(!slow.go_on(4) && slow.go_on(3));
        let fast = trial(Some((4, 1000.0)));
        fast.judge(300, Duration::from_millis(200));
        assert!(fast.go_on(4));
        let usual = trial(None);
        usual.judge(1, Duration::from_secs(9));
        assert!(usual.go_on(4));
    }
}
