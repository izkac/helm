//! One process-wide claim on `std::env` for tests.
//!
//! # Why this exists
//!
//! `std::env::set_var` is process-global, and `cargo test` runs a binary's
//! tests in parallel threads. Any test that points `QUICKTHORN_QUEUE_DIR` (or
//! `QUICKTHORN_SESSION_FILE`, `QUICKTHORN_HOTLIST_FILE`, or `XDG_DATA_HOME`) somewhere and
//! then opens a shell is racing every other test in that binary: whoever opens
//! next reads whatever the environment happens to say at that instant.
//!
//! The historical answer in this workspace was a `static ENV_LOCK` per module
//! — several of them, in the same binary, excluding nothing from each other.
//! Two tests holding *different* locks are not serialised at all, which is how
//! `quickthorn-tui`'s suite ended up failing roughly one run in three on a test that
//! never touched the environment itself (F40). One lock per process is the
//! whole fix, so there is one lock, here.
//!
//! # Scope
//!
//! Hold this across the environment mutation **and** whatever reads it —
//! typically a shell open. It does not need to be held for the rest of the
//! test: the code under test reads the environment once, at open, and keeps
//! handles afterwards. Keeping the critical section that small is what stops
//! this from serialising a suite it only needs to serialise a few lines of.

use std::cell::Cell;
use std::sync::{Mutex, MutexGuard};

/// The lock itself. Private: [`env_lock`] is the only way to take it, which is
/// what makes the reentrancy bookkeeping below trustworthy.
static ENV_LOCK: Mutex<()> = Mutex::new(());

thread_local! {
    /// How many [`EnvGuard`]s this thread holds.
    static DEPTH: Cell<usize> = const { Cell::new(0) };

    /// The real guard, parked here rather than inside an [`EnvGuard`].
    ///
    /// This is what makes release order-independent. If the `MutexGuard` lived
    /// in the outermost `EnvGuard`, then `let a = env_lock(); let b =
    /// env_lock(); drop(a);` would release the mutex while `b` still claims to
    /// hold it — silently disabling isolation for the rest of that test, with
    /// nothing to see in the output. Parking it here means the lock is
    /// released when the *count* reaches zero, whichever guard happens to go
    /// last.
    static HELD: std::cell::RefCell<Option<MutexGuard<'static, ()>>> =
        const { std::cell::RefCell::new(None) };
}

/// A claim on the process environment, reentrant within one thread.
///
/// Nesting is deliberate: a test that brackets its own `XDG_DATA_HOME` change
/// with this must still be able to call a helper that also takes it.
/// `std::sync::Mutex` is not reentrant, so without this the nested call would
/// deadlock — and a deadlock surfaces as a whole-suite timeout naming nothing,
/// which is a far worse failure than the race it was protecting against.
#[derive(Debug)]
pub struct EnvGuard {
    /// Not `Send`: the depth counter and the parked guard are thread-local, so
    /// releasing on another thread would corrupt both.
    _not_send: std::marker::PhantomData<*const ()>,
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        let remaining = DEPTH.with(|depth| {
            let next = depth.get().saturating_sub(1);
            depth.set(next);
            next
        });
        if remaining == 0 {
            HELD.with(|held| held.borrow_mut().take());
        }
    }
}

/// Claim the process environment until the returned guard is dropped.
///
/// # Panics
///
/// Does not panic on a poisoned lock: poisoning means some other test panicked
/// while holding it, which is that test's failure to report — not a reason to
/// fail every later test in the binary too.
#[must_use]
pub fn env_lock() -> EnvGuard {
    let nested = DEPTH.with(|depth| {
        let held = depth.get();
        depth.set(held + 1);
        held > 0
    });
    if !nested {
        let guard = ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        HELD.with(|held| *held.borrow_mut() = Some(guard));
    }
    EnvGuard {
        _not_send: std::marker::PhantomData,
    }
}

/// Set `key` to `value`, or remove it when `value` is `None`, restoring the
/// previous setting when the returned guard drops.
///
/// Only meaningful while an [`EnvGuard`] is held.
#[must_use]
pub fn scoped_var(key: &'static str, value: Option<&std::ffi::OsStr>) -> ScopedVar {
    let previous = std::env::var_os(key);
    match value {
        Some(value) => std::env::set_var(key, value),
        None => std::env::remove_var(key),
    }
    ScopedVar { key, previous }
}

/// Restores one environment variable on drop.
#[derive(Debug)]
pub struct ScopedVar {
    key: &'static str,
    previous: Option<std::ffi::OsString>,
}

impl Drop for ScopedVar {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => std::env::set_var(self.key, value),
            None => std::env::remove_var(self.key),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Nesting on one thread does not deadlock.
    #[test]
    fn the_lock_is_reentrant_within_a_thread() {
        let outer = env_lock();
        let inner = env_lock();
        drop(inner);
        drop(outer);
    }

    /// Releasing out of order still holds the lock until the last guard goes.
    ///
    /// The failure this rules out is silent: an out-of-order drop that
    /// released the mutex early would leave the remaining guard believing it
    /// still had exclusive access, and every later assertion in that test
    /// would be racing.
    #[test]
    fn releasing_out_of_order_keeps_the_claim() {
        let first = env_lock();
        let second = env_lock();
        drop(first);
        assert!(
            DEPTH.with(Cell::get) == 1,
            "one guard is still outstanding, so the claim must still be held"
        );
        assert!(
            HELD.with(|held| held.borrow().is_some()),
            "the underlying lock must not have been released while a guard remains"
        );
        drop(second);
        assert!(
            HELD.with(|held| held.borrow().is_none()),
            "the last guard must release the underlying lock"
        );
    }

    #[test]
    fn scoped_var_sets_and_restores() {
        const KEY: &str = "QUICKTHORN_TESTKIT_SCOPED_VAR_PROBE";
        let _guard = env_lock();
        std::env::remove_var(KEY);
        {
            let _scoped = scoped_var(KEY, Some(std::ffi::OsStr::new("value")));
            assert_eq!(std::env::var(KEY).as_deref(), Ok("value"));
        }
        assert!(std::env::var_os(KEY).is_none(), "must restore to unset");
    }
}
