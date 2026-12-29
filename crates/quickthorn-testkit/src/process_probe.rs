use std::sync::atomic::{AtomicUsize, Ordering};

use quickthorn_platform::process_probe::{ProcessProbe, ProcessProbeError, ProcessSnapshot};

/// Return the configured process facts or error and count snapshot requests.
pub struct FakeProcessProbe {
    result: Result<ProcessSnapshot, ProcessProbeError>,
    calls: AtomicUsize,
}

impl FakeProcessProbe {
    pub fn new(result: Result<ProcessSnapshot, ProcessProbeError>) -> Self {
        Self {
            result,
            calls: AtomicUsize::new(0),
        }
    }

    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::Relaxed)
    }
}

impl ProcessProbe for FakeProcessProbe {
    fn snapshot(&self) -> Result<ProcessSnapshot, ProcessProbeError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.result.clone()
    }
}
