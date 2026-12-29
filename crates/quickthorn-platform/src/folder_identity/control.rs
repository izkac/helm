//! Shared cancellation and deterministic work gates for the portable port.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};

use super::{IdentityBudget, IdentityResolution};

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[derive(Debug, Default)]
struct CancelState {
    cancelled: AtomicBool,
    gates: Mutex<Vec<Weak<GateInner>>>,
}

/// Clones share cancellation. Cancelling also wakes cooperative Fake gates;
/// native adapters check this token between physical operations.
#[derive(Debug, Clone, Default)]
pub struct IdentityCancelToken {
    inner: Arc<CancelState>,
}

impl IdentityCancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.inner.cancelled.store(true, Ordering::Release);
        for gate in lock(&self.inner.gates).iter().filter_map(Weak::upgrade) {
            // Pair notification with the gate mutex to avoid a lost wakeup
            // between its cancellation check and Condvar::wait.
            let _guard = lock(&gate.state);
            gate.changed.notify_all();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.cancelled.load(Ordering::Acquire)
    }

    fn register(&self, gate: &Arc<GateInner>) {
        let mut gates = lock(&self.inner.gates);
        gates.retain(|gate| gate.strong_count() != 0);
        let gate = Arc::downgrade(gate);
        if !gates.iter().any(|entry| entry.ptr_eq(&gate)) {
            gates.push(gate);
        }
    }
}

#[derive(Debug, Default)]
struct GateState {
    entered: bool,
    released: bool,
}

#[derive(Debug, Default)]
struct GateInner {
    state: Mutex<GateState>,
    changed: Condvar,
}

/// Deterministic latch for cancellation and late-completion tests. Synchronize
/// on entry/release, never a sleep or an elapsed-time assertion.
#[derive(Debug, Clone, Default)]
pub struct IdentityGate {
    inner: Arc<GateInner>,
}

impl IdentityGate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn wait_until_entered(&self) {
        let mut state = lock(&self.inner.state);
        while !state.entered {
            state = self
                .inner
                .changed
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }

    pub fn release(&self) {
        lock(&self.inner.state).released = true;
        self.inner.changed.notify_all();
    }

    pub(super) fn wait(
        &self,
        cooperative: bool,
        cancel: &IdentityCancelToken,
        budget: Option<&IdentityBudget>,
    ) -> Option<IdentityResolution> {
        if cooperative {
            cancel.register(&self.inner);
        }
        let mut state = lock(&self.inner.state);
        state.entered = true;
        self.inner.changed.notify_all();
        loop {
            if cooperative {
                if cancel.is_cancelled() {
                    return Some(IdentityResolution::Cancelled);
                }
                if budget.is_some_and(IdentityBudget::is_expired) {
                    return Some(IdentityResolution::TimedOut);
                }
            }
            if state.released {
                return None;
            }
            state = if let Some(budget) = budget.filter(|_| cooperative) {
                self.inner
                    .changed
                    .wait_timeout(state, budget.remaining())
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .0
            } else {
                self.inner
                    .changed
                    .wait(state)
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
            };
        }
    }
}
