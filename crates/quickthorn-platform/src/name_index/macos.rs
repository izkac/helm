use super::{CoverageReason, RootCoverage};
use std::{
    path::{Component, Path},
    process::Command,
};

const MDFIND: &str = "/usr/bin/mdfind";

pub(super) fn mdfind_command(root: &Path, expression: &str) -> Command {
    let mut command = Command::new(MDFIND);
    command.args(["-0", "-onlyin"]).arg(root).arg(expression);
    command
}

/// The folder on the way to `root` that keeps Spotlight out, if there is one.
/// Spotlight indexes nothing inside a folder whose name starts with a dot,
/// while `mdutil` still reports the whole volume as indexed.
pub(super) fn hidden_from_spotlight(root: &Path) -> Option<CoverageReason> {
    root.components().find_map(|component| match component {
        Component::Normal(name) if name.as_encoded_bytes().starts_with(b".") => Some(
            CoverageReason::PrunedName(name.to_string_lossy().into_owned()),
        ),
        _ => None,
    })
}

pub(super) fn parse_mdutil(output: &str, volume: &Path) -> RootCoverage {
    let mut requested_volume = false;
    for line in output.lines().map(str::trim) {
        if let Some(header) = line
            .strip_suffix(':')
            .filter(|header| header.starts_with('/'))
        {
            requested_volume = Path::new(header) == volume;
        } else if requested_volume {
            match line {
                "Indexing enabled." => return RootCoverage::Covered,
                "Indexing disabled." | "Indexing and searching disabled." => {
                    return RootCoverage::NotCovered {
                        reason: CoverageReason::IndexingDisabled,
                    };
                }
                _ => {}
            }
        }
    }
    RootCoverage::Unknown
}

#[cfg(target_os = "macos")]
mod native {
    use super::*;
    use crate::name_index::{
        process::{bounded, capture, no_cancel, stream_query, CandidateStream, PipedChild},
        Availability, BackendId, Freshness, IndexError, IndexProbe, NameIndex, Omissions, QueryEnd,
        QueryRequest, UnavailableReason, FIRST_BATCH_TIMEOUT,
    };
    use std::{
        ffi::{CStr, CString, OsStr},
        fs, io,
        mem::MaybeUninit,
        os::unix::ffi::OsStrExt,
        path::PathBuf,
        sync::atomic::{AtomicBool, Ordering},
        time::Instant,
    };

    const MDUTIL: &str = "/usr/bin/mdutil";

    /// Read-only macOS adapter for Spotlight.
    #[derive(Debug, Default)]
    pub struct SpotlightNameIndex;

    fn volume_root(root: &Path) -> io::Result<PathBuf> {
        let path = CString::new(root.as_os_str().as_bytes())?;
        let mut stats = MaybeUninit::<libc::statfs>::uninit();
        // SAFETY: path is a NUL-terminated C string; statfs writes to the
        // allocated struct and initializes it on success.
        if unsafe { libc::statfs(path.as_ptr(), stats.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let stats = unsafe { stats.assume_init() };
        // SAFETY: statfs supplies a NUL-terminated mount name in f_mntonname.
        let mount = unsafe { CStr::from_ptr(stats.f_mntonname.as_ptr()) };
        Ok(PathBuf::from(OsStr::from_bytes(mount.to_bytes())))
    }

    impl NameIndex for SpotlightNameIndex {
        fn probe(&self, deadline: Instant) -> IndexProbe {
            let tools = bounded(deadline, |_| {
                Ok(fs::metadata(MDFIND)?.is_file() && fs::metadata(MDUTIL)?.is_file())
            });
            let availability = match tools {
                Ok(true) => Availability::Available {
                    freshness: Freshness::Live,
                    omissions: Omissions::spotlight(),
                },
                result => Availability::Unavailable {
                    reason: match result {
                        Err(IndexError::Timeout) => UnavailableReason::Timeout,
                        Err(IndexError::Io(err)) if err.kind() != io::ErrorKind::NotFound => {
                            UnavailableReason::IpcRefused
                        }
                        _ => UnavailableReason::NotInstalled,
                    },
                },
            };
            IndexProbe {
                backend: Some(BackendId::Spotlight),
                version: None,
                availability,
            }
        }

        fn coverage(&self, root: &Path, deadline: Instant) -> RootCoverage {
            let root = root.to_path_buf();
            let coverage = bounded(deadline, move |deadline| {
                if !root.is_absolute() || root.canonicalize()? != root {
                    return Ok(RootCoverage::Unknown);
                }
                if let Some(reason) = hidden_from_spotlight(&root) {
                    return Ok(RootCoverage::NotCovered { reason });
                }
                let volume = volume_root(&root)?;
                let mut command = Command::new(MDUTIL);
                command.env("LC_ALL", "C").arg("-s").arg(&volume);
                let output = capture(&mut command, deadline, no_cancel(), false)?;
                let output = std::str::from_utf8(&output)
                    .map_err(|_| IndexError::InvalidOutput("mdutil status is not UTF-8"))?;
                Ok(parse_mdutil(output, &volume))
            });
            match coverage {
                Ok(coverage) => coverage,
                Err(IndexError::Timeout) => RootCoverage::NotCovered {
                    reason: CoverageReason::Timeout,
                },
                Err(_) => RootCoverage::Unknown,
            }
        }

        fn query(
            &self,
            request: &QueryRequest<'_>,
            sink: &mut dyn FnMut(Vec<PathBuf>),
            cancel: &AtomicBool,
        ) -> Result<QueryEnd, IndexError> {
            if cancel.load(Ordering::Acquire) {
                return Ok(QueryEnd::Cancelled);
            }
            if request.query.backend() != BackendId::Spotlight {
                return Err(IndexError::WrongBackend);
            }
            if !request.root.is_absolute() {
                return Err(IndexError::InvalidOutput(
                    "Spotlight requires an absolute root",
                ));
            }
            let deadline = Instant::now() + FIRST_BATCH_TIMEOUT;
            let mut process =
                PipedChild::spawn(&mut mdfind_command(request.root, request.query.argument()))?;
            let stream = CandidateStream::new(request.root, request.limit, sink, cancel);
            stream_query(&mut process, stream, deadline, false)
        }
    }
}

#[cfg(target_os = "macos")]
pub use native::SpotlightNameIndex;
