use std::time::Instant;

use super::{Availability, BackendId, NativeNameIndex, UnavailableReason};

#[test]
fn selects_the_compiled_os_backend() {
    // An expired deadline makes probing deterministic without an installed indexer.
    let probe = NativeNameIndex::shared().probe(Instant::now());
    let (backend, reason) = match std::env::consts::OS {
        "windows" => (Some(BackendId::Everything), UnavailableReason::Timeout),
        "macos" => (Some(BackendId::Spotlight), UnavailableReason::Timeout),
        "linux" => (None, UnavailableReason::Timeout),
        _ => (None, UnavailableReason::NoBackend),
    };
    assert_eq!(probe.backend, backend);
    assert_eq!(probe.availability, Availability::Unavailable { reason });
}
