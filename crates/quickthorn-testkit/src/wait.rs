//! Waiting for background work in a test.

use std::time::{Duration, Instant};

/// Tries to go on with, for 30 seconds: `for _ in tries() { if done() { break }
/// std::thread::yield_now(); }`.
///
/// A fixed number of tries is not a wait. A busy machine can use up 100,000 of
/// them before the worker thread has run at all, and the test then fails with
/// nothing wrong. A test that passes never waits longer than its work takes.
pub fn tries() -> impl Iterator<Item = ()> {
    tries_for(Duration::from_secs(30))
}

fn tries_for(limit: Duration) -> impl Iterator<Item = ()> {
    let start = Instant::now();
    std::iter::from_fn(move || (start.elapsed() < limit).then_some(()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tries_go_on_until_the_time_is_up() {
        assert_eq!(tries().take(200_000).count(), 200_000);
        assert_eq!(tries_for(Duration::ZERO).count(), 0);
    }
}
