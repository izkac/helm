use super::{BackendId, CoverageReason, Omissions, RootCoverage, UnavailableReason};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

const SEARCH_DIRS: [&str; 3] = ["/usr/bin", "/usr/local/bin", "/bin"];

#[derive(Debug)]
pub(super) struct LocateTool {
    pub(super) backend: BackendId,
    pub(super) executable: PathBuf,
    pub(super) version: String,
}

pub(super) fn discover_tool(
    mut version: impl FnMut(&Path) -> Result<Option<String>, UnavailableReason>,
) -> Result<LocateTool, UnavailableReason> {
    let mut found = false;
    for (program, expected, backend) in [
        ("plocate", "plocate", BackendId::Plocate),
        ("locate", "mlocate", BackendId::Mlocate),
    ] {
        for dir in SEARCH_DIRS {
            let executable = Path::new(dir).join(program);
            if let Some(version) = version(&executable)? {
                found = true;
                if version.split_whitespace().next() == Some(expected) {
                    return Ok(LocateTool {
                        backend,
                        executable,
                        version,
                    });
                }
            }
        }
    }
    Err(if found {
        UnavailableReason::UnsupportedVersion
    } else {
        UnavailableReason::NotInstalled
    })
}

impl LocateTool {
    fn database(&self) -> &str {
        match self.backend {
            BackendId::Plocate => "/var/lib/plocate/plocate.db",
            _ => "/var/lib/mlocate/mlocate.db",
        }
    }

    fn basename_command(&self) -> Command {
        let mut command = Command::new(&self.executable);
        command.env("LC_ALL", "C").env_remove("LOCATE_PATH").args([
            "--database",
            self.database(),
            "-0",
            "-i",
            "-b",
        ]);
        command
    }

    pub(super) fn query_command(&self, pattern: &str) -> Command {
        let mut command = self.basename_command();
        // Keep matching the basename independently of the encoding of its parents.
        // The stream applies the root filter and candidate limit in that order.
        if pattern.contains('?') {
            command.env("LC_ALL", "C.UTF-8");
        }
        command.args(["--", pattern]);
        command
    }
}

#[derive(Default)]
pub(super) struct Prunes {
    paths: Vec<PathBuf>,
    names: Vec<String>,
    filesystems: Vec<String>,
}

impl Prunes {
    pub(super) fn parse(text: &str) -> Self {
        let mut prunes = Self::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let Some((items, _)) = value
                .trim_start()
                .strip_prefix('"')
                .and_then(|v| v.split_once('"'))
            else {
                continue;
            };
            match key.trim() {
                "PRUNEPATHS" => {
                    prunes.paths = items.split_whitespace().map(PathBuf::from).collect()
                }
                "PRUNENAMES" => {
                    prunes.names = items.split_whitespace().map(str::to_owned).collect()
                }
                "PRUNEFS" => {
                    prunes.filesystems = items.split_whitespace().map(str::to_owned).collect()
                }
                _ => {}
            }
        }
        prunes
    }

    pub(super) fn omissions(&self) -> Omissions {
        let mut omissions = Omissions::default();
        if !self.paths.is_empty() {
            let paths: Vec<_> = self
                .paths
                .iter()
                .map(|path| path.to_string_lossy())
                .collect();
            omissions.push(format!("Excluded paths: {}", paths.join(", ")));
        }
        if !self.names.is_empty() {
            omissions.push(format!(
                "Excluded directory names: {}",
                self.names.join(", ")
            ));
        }
        if !self.filesystems.is_empty() {
            omissions.push(format!(
                "Excluded file systems: {}",
                self.filesystems.join(", ")
            ));
        }
        omissions
    }

    pub(super) fn coverage(&self, root: &Path, filesystem: Option<&str>) -> RootCoverage {
        let reason = self
            .paths
            .iter()
            .find(|path| root.starts_with(path))
            .map(|path| CoverageReason::PrunedPath(path.clone()))
            .or_else(|| {
                self.names
                    .iter()
                    .find(|name| {
                        root.components()
                            .any(|part| part.as_os_str() == name.as_str())
                    })
                    .map(|name| CoverageReason::PrunedName(name.clone()))
            })
            .or_else(|| {
                self.filesystems
                    .iter()
                    .find(|fs| filesystem.is_some_and(|kind| fs.eq_ignore_ascii_case(kind)))
                    .map(|fs| CoverageReason::PrunedFilesystem(fs.clone()))
            });
        if let Some(reason) = reason {
            RootCoverage::NotCovered { reason }
        } else if filesystem.is_some() || self.filesystems.is_empty() {
            RootCoverage::Covered
        } else {
            RootCoverage::Unknown
        }
    }
}

/// Find the most specific mount point in /proc/self/mountinfo.
pub(super) fn mount_filesystem<'a>(mountinfo: &'a str, root: &Path) -> Option<&'a str> {
    mountinfo
        .lines()
        .filter_map(|line| {
            let (fields, fs) = line.split_once(" - ")?;
            let mount = fields
                .split_whitespace()
                .nth(4)?
                .replace("\\040", " ")
                .replace("\\011", "\t")
                .replace("\\012", "\n")
                .replace("\\134", "\\");
            let mount = Path::new(&mount);
            if root.starts_with(mount) {
                Some((mount.components().count(), fs.split_whitespace().next()?))
            } else {
                None
            }
        })
        .max_by_key(|(depth, _)| *depth)
        .map(|(_, fs)| fs)
}

#[cfg(target_os = "linux")]
mod native {
    use super::*;
    use crate::name_index::{
        process::{bounded, capture, no_cancel, stream_query, CandidateStream, PipedChild},
        Availability, Freshness, IndexError, IndexProbe, NameIndex, QueryEnd, QueryRequest,
        CANDIDATE_LIMIT, FIRST_BATCH_TIMEOUT, PROBE_TIMEOUT,
    };
    use std::{
        fs, io,
        sync::atomic::{AtomicBool, Ordering},
        time::Instant,
    };

    /// Read-only Linux adapter for the system locate database.
    #[derive(Debug, Default)]
    pub struct LocateNameIndex;

    const UPDATEDB_CONF: &str = "/etc/updatedb.conf";

    fn utf8_locale_available() -> bool {
        // SAFETY: Create and free a private locale without changing the process locale.
        unsafe {
            let locale = libc::newlocale(
                libc::LC_CTYPE_MASK,
                c"C.UTF-8".as_ptr(),
                std::ptr::null_mut(),
            );
            if locale.is_null() {
                return false;
            }
            libc::freelocale(locale);
            true
        }
    }

    fn discover(deadline: Instant, cancel: &AtomicBool) -> Result<LocateTool, UnavailableReason> {
        discover_tool(|executable| {
            let mut command = Command::new(executable);
            command.env("LC_ALL", "C").arg("--version");
            match capture(&mut command, deadline, cancel, false) {
                Ok(bytes) => Ok(Some(
                    String::from_utf8_lossy(&bytes)
                        .lines()
                        .next()
                        .unwrap_or("")
                        .to_owned(),
                )),
                Err(IndexError::Io(err)) if err.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(IndexError::Timeout | IndexError::Cancelled) => Err(UnavailableReason::Timeout),
                Err(_) => Ok(Some(String::new())),
            }
        })
    }

    fn probe_tool(tool: &LocateTool, deadline: Instant) -> Result<Availability, UnavailableReason> {
        let modified = fs::metadata(tool.database())
            .and_then(|metadata| metadata.modified())
            .map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    UnavailableReason::DatabaseMissing
                } else {
                    UnavailableReason::DatabaseUnreadable
                }
            })?;
        // A system locate tool can read a setgid database that Quickthorn itself
        // cannot open. Check readability by issuing a bounded read-only query.
        let mut probe = tool.basename_command();
        probe.args(["--limit", "1", "--", "*"]);
        capture(&mut probe, deadline, no_cancel(), true).map_err(|error| {
            if matches!(error, IndexError::Timeout) {
                UnavailableReason::Timeout
            } else {
                UnavailableReason::DatabaseUnreadable
            }
        })?;
        let mut omissions = fs::read_to_string(UPDATEDB_CONF)
            .map(|text| Prunes::parse(&text).omissions())
            .unwrap_or_default();
        omissions.push("Locate returns paths visible to the current user.");
        omissions.push("Locate may omit names that are not valid UTF-8.");
        Ok(Availability::Available {
            freshness: Freshness::AsOf(modified),
            omissions,
        })
    }

    impl NameIndex for LocateNameIndex {
        fn probe(&self, deadline: Instant) -> IndexProbe {
            let probe = bounded(deadline, |deadline| {
                let tool = discover(deadline, no_cancel())?;
                let availability = probe_tool(&tool, deadline)
                    .unwrap_or_else(|reason| Availability::Unavailable { reason });
                Ok(IndexProbe {
                    backend: Some(tool.backend),
                    version: Some(tool.version),
                    availability,
                })
            });
            probe.unwrap_or_else(|error| IndexProbe {
                backend: None,
                version: None,
                availability: Availability::Unavailable {
                    reason: match error {
                        IndexError::Unavailable(reason) => reason,
                        IndexError::Timeout => UnavailableReason::Timeout,
                        _ => UnavailableReason::DatabaseUnreadable,
                    },
                },
            })
        }

        fn coverage(&self, root: &Path, deadline: Instant) -> RootCoverage {
            let root = root.to_path_buf();
            let coverage = bounded(deadline, move |_| {
                if !root.is_absolute() {
                    return Ok(RootCoverage::Unknown);
                }
                let prunes = match fs::read_to_string(UPDATEDB_CONF) {
                    Ok(text) => Prunes::parse(&text),
                    Err(err) if err.kind() == io::ErrorKind::NotFound => Prunes::default(),
                    Err(err) => return Err(err.into()),
                };
                let mountinfo = fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
                let coverage = prunes.coverage(&root, mount_filesystem(&mountinfo, &root));
                if !matches!(coverage, RootCoverage::Covered) {
                    return Ok(coverage);
                }
                // A symlinked root may have a different index spelling.
                if root.canonicalize()? != root {
                    return Ok(RootCoverage::Unknown);
                }
                Ok(coverage)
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
            let start = Instant::now();
            let tool = discover(start + PROBE_TIMEOUT, cancel);
            if cancel.load(Ordering::Acquire) {
                return Ok(QueryEnd::Cancelled);
            }
            let tool = tool?;
            if tool.backend != request.query.backend() {
                return Err(IndexError::WrongBackend);
            }
            let limit = request.limit.min(CANDIDATE_LIMIT);
            let pattern = request.query.argument();
            if pattern.contains('?') && !utf8_locale_available() {
                return Err(IndexError::ProcessFailed(
                    "Locate needs the C.UTF-8 locale to match Unicode names. Choose Search folders or enable that locale."
                        .into(),
                ));
            }
            let mut process = PipedChild::spawn(&mut tool.query_command(pattern))?;
            let stream = CandidateStream::new(request.root, limit, sink, cancel);
            stream_query(&mut process, stream, start + FIRST_BATCH_TIMEOUT, true)
        }
    }
}

#[cfg(target_os = "linux")]
pub use native::LocateNameIndex;
