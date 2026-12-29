//! Deterministic test clock for controlled time simulation.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use quickthorn_core::Clock;

/// Lock a [`Mutex`], recovering the inner value even if a prior panic
/// poisoned it (test-harness state must stay usable across assertion
/// failures within the same test process).
fn lock_or_recover<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Inner state of a [`TestClock`].
#[derive(Debug, Clone, Copy)]
struct ClockState {
    /// Real instant captured at clock creation (used as the reference point).
    origin_real: Instant,
    /// Simulated elapsed time since origin.
    simulated_elapsed: Duration,
}

/// A deterministic test clock that starts at a fixed origin and can be stepped.
///
/// The clock begins at an arbitrary fixed simulated instant (specified at
/// construction). The `now()` method returns `origin_real + simulated_elapsed`,
/// where `origin_real` is captured at creation and `simulated_elapsed` is
/// controlled by `advance()`.
///
/// # Clone and sharing
///
/// Clones of `TestClock` share the same underlying state via `Arc<Mutex<..>>`.
/// All clones see the same time after advancing any of them.
///
/// # Poisoning recovery
///
/// If a test panics while holding the lock (extremely rare), the clock
/// recovers by unwinding the poison, ensuring the harness state remains
/// usable for subsequent tests.
#[derive(Debug, Clone)]
pub struct TestClock {
    state: Arc<Mutex<ClockState>>,
}

impl TestClock {
    /// Create a new test clock starting at the given simulated elapsed time.
    ///
    /// The actual `Instant` returned by `now()` will be the captured system
    /// time plus `initial_elapsed`. Only *differences* matter; the absolute
    /// value is irrelevant.
    pub fn new(initial_elapsed: Duration) -> Self {
        let state = ClockState {
            origin_real: Instant::now(),
            simulated_elapsed: initial_elapsed,
        };
        Self {
            state: Arc::new(Mutex::new(state)),
        }
    }

    /// Advance the clock by the given duration.
    ///
    /// This affects all clones of this clock (they share state).
    pub fn advance(&self, duration: Duration) {
        let mut state = lock_or_recover(&self.state);
        state.simulated_elapsed += duration;
    }
}

impl Clock for TestClock {
    fn now(&self) -> Instant {
        let state = lock_or_recover(&self.state);
        state.origin_real + state.simulated_elapsed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_clock_now_stable_when_not_advanced() {
        let clock = TestClock::new(Duration::from_secs(0));
        let t1 = clock.now();
        let t2 = clock.now();
        // Should return the same instant (no advance in between).
        assert_eq!(t1, t2);
    }

    #[test]
    fn test_clock_advance_moves_it_by_exactly_duration() {
        let clock = TestClock::new(Duration::from_secs(0));
        let t1 = clock.now();
        let advance_by = Duration::from_secs(5);
        clock.advance(advance_by);
        let t2 = clock.now();
        assert_eq!(t2 - t1, advance_by);
    }

    #[test]
    fn test_clock_clones_share_state() {
        let clock1 = TestClock::new(Duration::from_secs(0));
        let t1_before = clock1.now();

        let clock2 = clock1.clone();
        clock2.advance(Duration::from_secs(3));

        let t1_after = clock1.now();
        // clock1 should see the advance made by clock2 (shared state).
        assert_eq!(t1_after - t1_before, Duration::from_secs(3));
    }

    #[test]
    fn test_clock_advance_is_cumulative() {
        let clock = TestClock::new(Duration::from_secs(0));
        let t0 = clock.now();

        clock.advance(Duration::from_secs(2));
        let t1 = clock.now();

        clock.advance(Duration::from_secs(3));
        let t2 = clock.now();

        assert_eq!(t1 - t0, Duration::from_secs(2));
        assert_eq!(t2 - t1, Duration::from_secs(3));
        assert_eq!(t2 - t0, Duration::from_secs(5));
    }

    #[test]
    fn test_clock_multiple_clones_sync() {
        let clock = TestClock::new(Duration::from_millis(100));
        let clone1 = clock.clone();
        let clone2 = clock.clone();

        let t_init = clock.now();

        clone1.advance(Duration::from_millis(50));
        let t_after_1 = clone2.now();
        assert_eq!(t_after_1 - t_init, Duration::from_millis(50));

        clone2.advance(Duration::from_millis(25));
        let t_after_2 = clock.now();
        assert_eq!(t_after_2 - t_init, Duration::from_millis(75));
    }
}
