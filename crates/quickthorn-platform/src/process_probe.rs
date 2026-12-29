//! Read-only process inspection for managed folder cleanup.

use std::path::PathBuf;
use std::time::SystemTime;

#[derive(Clone, Debug)]
pub struct ProcessFact {
    pub pid: u32,
    pub started: Option<SystemTime>,
    pub executable: Option<PathBuf>,
    pub cwd: Option<PathBuf>,
}

#[derive(Clone, Debug, Default)]
pub struct ProcessSnapshot {
    pub processes: Vec<ProcessFact>,
    pub uninspected: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ProcessProbeError {
    #[error("The running-process check is unavailable on this system.")]
    Unsupported,
    #[error("Could not list running processes ({0}).")]
    Enumeration(std::io::ErrorKind),
}

pub trait ProcessProbe {
    fn snapshot(&self) -> Result<ProcessSnapshot, ProcessProbeError>;
}

pub struct OsProcessProbe;

impl ProcessProbe for OsProcessProbe {
    fn snapshot(&self) -> Result<ProcessSnapshot, ProcessProbeError> {
        native::snapshot()
    }
}

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
impl ProcessSnapshot {
    fn push(&mut self, process: ProcessFact) {
        if process.started.is_none() || process.executable.is_none() || process.cwd.is_none() {
            self.uninspected += 1;
        }
        self.processes.push(process);
    }
}

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
impl From<std::io::Error> for ProcessProbeError {
    fn from(error: std::io::Error) -> Self {
        Self::Enumeration(error.kind())
    }
}

#[cfg(windows)]
#[path = "process_probe/windows.rs"]
mod native;

#[cfg(target_os = "macos")]
#[path = "process_probe/macos.rs"]
mod native;

#[cfg(target_os = "linux")]
mod native {
    use std::{fs, path::Path};

    use super::{ProcessFact, ProcessProbeError, ProcessSnapshot};
    use crate::process_identity::start_time;

    pub(super) fn snapshot() -> Result<ProcessSnapshot, ProcessProbeError> {
        let mut snapshot = ProcessSnapshot::default();
        for entry in fs::read_dir("/proc")? {
            let entry = entry?;
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse().ok())
            else {
                continue;
            };
            let path = entry.path();
            snapshot.push(ProcessFact {
                pid,
                started: start_time(pid),
                executable: link(&path, "exe"),
                cwd: link(&path, "cwd"),
            });
        }
        Ok(snapshot)
    }

    fn link(path: &Path, name: &str) -> Option<std::path::PathBuf> {
        fs::read_link(path.join(name))
            .ok()
            .filter(|path| path.is_absolute())
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod native {
    use super::{ProcessProbeError, ProcessSnapshot};

    pub(super) fn snapshot() -> Result<ProcessSnapshot, ProcessProbeError> {
        Err(ProcessProbeError::Unsupported)
    }
}

#[cfg(all(test, any(windows, target_os = "linux", target_os = "macos")))]
mod tests;
