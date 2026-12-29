use std::sync::Arc;

use super::NameIndex;

#[cfg(target_os = "windows")]
use super::EverythingNameIndex as CompiledIndex;
#[cfg(target_os = "linux")]
use super::LocateNameIndex as CompiledIndex;
#[cfg(target_os = "macos")]
use super::SpotlightNameIndex as CompiledIndex;
#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
use no_backend::NoNameIndex as CompiledIndex;

/// Creates the platform's read-only system name index port.
pub struct NativeNameIndex;

impl NativeNameIndex {
    pub fn shared() -> Arc<dyn NameIndex> {
        Arc::new(CompiledIndex)
    }
}

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
mod no_backend {
    use std::{
        path::{Path, PathBuf},
        sync::atomic::AtomicBool,
        time::Instant,
    };

    use super::super::{
        Availability, IndexError, IndexProbe, NameIndex, QueryEnd, QueryRequest, RootCoverage,
        UnavailableReason,
    };

    pub(super) struct NoNameIndex;

    impl NameIndex for NoNameIndex {
        fn probe(&self, _: Instant) -> IndexProbe {
            IndexProbe {
                backend: None,
                version: None,
                availability: Availability::Unavailable {
                    reason: UnavailableReason::NoBackend,
                },
            }
        }

        fn coverage(&self, _: &Path, _: Instant) -> RootCoverage {
            RootCoverage::Unknown
        }

        fn query(
            &self,
            _: &QueryRequest<'_>,
            _: &mut dyn FnMut(Vec<PathBuf>),
            _: &AtomicBool,
        ) -> Result<QueryEnd, IndexError> {
            Err(UnavailableReason::NoBackend.into())
        }
    }
}
