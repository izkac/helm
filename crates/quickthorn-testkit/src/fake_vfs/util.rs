//! Small helpers shared by the [`super`] submodules.

use std::sync::{Mutex, MutexGuard, PoisonError};

/// Lock a [`Mutex`], recovering the inner value even if a prior panic
/// poisoned it (test-harness state must stay usable across assertion
/// failures within the same test process).
pub(crate) fn lock_or_recover<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
