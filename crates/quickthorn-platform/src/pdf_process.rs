//! Run one PDF worker with an OS memory limit and a cancellable deadline.

use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

pub const WORKER_ARG: &str = "--quickthorn-pdf-worker";
pub const ISOLATION_EXIT: i32 = 78;
const MEMORY_LIMIT: usize = 768 * 1024 * 1024;
const MAX_REPLY_BYTES: u64 = 6 * 1024 * 1024;
/// mimalloc, the allocator of our executables, reserves 1 GiB of addresses at
/// start. That alone is more than [`MEMORY_LIMIT`], so each later request to
/// the OS was refused and about one page in fifty failed.
const ALLOCATOR_RESERVE: (&str, &str) = ("MIMALLOC_ARENA_RESERVE", "32MiB");

#[derive(Debug, PartialEq, Eq)]
pub enum PdfProcessError {
    IsolationUnavailable,
    RendererFailed,
    TimedOut,
    Cancelled,
}

/// Send one bounded request to the worker in the current executable.
pub fn run(
    request: &[u8],
    deadline: Instant,
    cancelled: impl Fn() -> bool,
) -> Result<Vec<u8>, PdfProcessError> {
    let executable = std::env::current_exe().map_err(|_| PdfProcessError::IsolationUnavailable)?;
    let mut command = Command::new(executable);
    command.arg(WORKER_ARG);
    run_command(command, request, deadline, cancelled)
}

fn run_command(
    mut command: Command,
    request: &[u8],
    deadline: Instant,
    cancelled: impl Fn() -> bool,
) -> Result<Vec<u8>, PdfProcessError> {
    check_deadline(deadline, &cancelled)?;
    command
        .env_clear()
        .env(ALLOCATOR_RESERVE.0, ALLOCATOR_RESERVE.1)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    os::configure(&mut command);
    let mut child = Worker(
        command
            .spawn()
            .map_err(|_| PdfProcessError::IsolationUnavailable)?,
    );
    // On Windows the child waits for its request header before checking the job.
    #[allow(clippy::let_unit_value)] // A real guard on Windows only.
    let _limit = os::limit_child(&child.0).map_err(|_| PdfProcessError::IsolationUnavailable)?;
    let mut input = child
        .0
        .stdin
        .take()
        .ok_or(PdfProcessError::IsolationUnavailable)?;
    let output = child
        .0
        .stdout
        .take()
        .ok_or(PdfProcessError::IsolationUnavailable)?;
    std::thread::scope(|scope| {
        let reader = std::thread::Builder::new()
            .spawn_scoped(scope, move || {
                let mut bytes = Vec::new();
                output.take(MAX_REPLY_BYTES + 1).read_to_end(&mut bytes)?;
                Ok::<_, std::io::Error>(bytes)
            })
            .map_err(|_| PdfProcessError::IsolationUnavailable)?;
        let writer =
            std::thread::Builder::new().spawn_scoped(scope, move || input.write_all(request));
        let writer = match writer {
            Ok(writer) => writer,
            Err(_) => {
                child.stop();
                return Err(PdfProcessError::IsolationUnavailable);
            }
        };
        let result = loop {
            if let Err(error) = check_deadline(deadline, &cancelled) {
                break Err(error);
            }
            match child.0.try_wait() {
                Ok(Some(status)) if status.success() => break Ok(()),
                Ok(Some(status)) if status.code() == Some(ISOLATION_EXIT) => {
                    break Err(PdfProcessError::IsolationUnavailable)
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(5)),
                _ => break Err(PdfProcessError::RendererFailed),
            }
        };
        if result.is_err() {
            child.stop();
        }
        result?;
        writer
            .join()
            .ok()
            .and_then(Result::ok)
            .ok_or(PdfProcessError::RendererFailed)?;
        let reply = reader
            .join()
            .ok()
            .and_then(Result::ok)
            .ok_or(PdfProcessError::RendererFailed)?;
        check_deadline(deadline, &cancelled)?;
        if reply.len() as u64 > MAX_REPLY_BYTES {
            return Err(PdfProcessError::RendererFailed);
        }
        Ok(reply)
    })
}

fn check_deadline(deadline: Instant, cancelled: &impl Fn() -> bool) -> Result<(), PdfProcessError> {
    if cancelled() {
        Err(PdfProcessError::Cancelled)
    } else if Instant::now() >= deadline {
        Err(PdfProcessError::TimedOut)
    } else {
        Ok(())
    }
}

// macOS refuses the memory limit, so there the PDF reader never starts.
#[cfg(all(test, any(windows, target_os = "linux")))]
mod tests {
    use super::*;

    #[test]
    #[ignore = "launched by the process boundary test"]
    fn bounded_worker_fixture() {
        let mut marker = String::new();
        std::io::stdin()
            .read_to_string(&mut marker)
            .expect("marker path");
        prepare_worker().expect("hard process memory limit");
        assert!(Vec::<u8>::new()
            .try_reserve_exact(MEMORY_LIMIT * 2)
            .is_err());
        std::fs::write(marker, b"running under limit").expect("signal ready");
        loop {
            std::thread::park();
        }
    }

    #[test]
    fn pdf_process_cancels_an_active_worker_under_the_hard_memory_limit() {
        let marker_dir = tempfile::tempdir().expect("test directory");
        let marker = marker_dir.path().join("ready");
        let mut command = Command::new(std::env::current_exe().expect("test executable"));
        command.args([
            "--ignored",
            "--exact",
            "pdf_process::tests::bounded_worker_fixture",
        ]);
        let result = run_command(
            command,
            marker.to_string_lossy().as_bytes(),
            Instant::now() + Duration::from_secs(8),
            // The file exists a moment before its text does.
            || std::fs::read(&marker).is_ok_and(|text| text == b"running under limit"),
        );
        assert_eq!(result, Err(PdfProcessError::Cancelled));
    }
}

struct Worker(Child);

impl Worker {
    fn stop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            self.stop();
        }
    }
}

/// Establish or confirm the hard memory limit before reading the PDF body.
pub fn prepare_worker() -> std::io::Result<()> {
    os::prepare_worker()
}

#[cfg(windows)]
mod os {
    use super::{Child, Command, MEMORY_LIMIT};
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::os::windows::process::CommandExt;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        QueryInformationJobObject, SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
    };

    const REQUIRED: u32 = JOB_OBJECT_LIMIT_ACTIVE_PROCESS
        | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        | JOB_OBJECT_LIMIT_PROCESS_MEMORY;

    pub(super) fn configure(command: &mut Command) {
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        if let Some(system_root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", system_root);
        }
    }

    pub(super) fn limit_child(child: &Child) -> io::Result<OwnedHandle> {
        // SAFETY: null arguments create a private unnamed job with default security.
        let raw = unsafe { CreateJobObjectW(null(), null()) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: CreateJobObjectW returned a unique handle owned by this process.
        let job = unsafe { OwnedHandle::from_raw_handle(raw) };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags =
            REQUIRED | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
        limits.BasicLimitInformation.ActiveProcessLimit = 1;
        limits.ProcessMemoryLimit = MEMORY_LIMIT;
        // SAFETY: the handle and correctly-sized structure live for both calls.
        let ok = unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of_val(&limits) as u32,
            ) != 0
                && AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) != 0
        };
        if ok {
            Ok(job)
        } else {
            Err(io::Error::last_os_error())
        }
    }

    pub(super) fn prepare_worker() -> io::Result<()> {
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        // SAFETY: a null handle queries the job attached to this process.
        let ok = unsafe {
            QueryInformationJobObject(
                null_mut(),
                JobObjectExtendedLimitInformation,
                (&mut limits as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of_val(&limits) as u32,
                null_mut(),
            )
        };
        if ok != 0
            && limits.BasicLimitInformation.LimitFlags & REQUIRED == REQUIRED
            && limits.BasicLimitInformation.ActiveProcessLimit == 1
            && (1..=MEMORY_LIMIT).contains(&limits.ProcessMemoryLimit)
        {
            Ok(())
        } else {
            Err(io::Error::other("PDF worker has no bounded job"))
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod os {
    use super::{Child, Command, MEMORY_LIMIT};
    use std::io;

    pub(super) fn configure(_: &mut Command) {}
    pub(super) fn limit_child(_: &Child) -> io::Result<()> {
        Ok(())
    }

    pub(super) fn prepare_worker() -> io::Result<()> {
        // SAFETY: both calls use initialized rlimit values in this worker process.
        unsafe {
            let memory = libc::rlimit {
                rlim_cur: MEMORY_LIMIT as _,
                rlim_max: MEMORY_LIMIT as _,
            };
            let no_core_dump = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            if libc::setrlimit(libc::RLIMIT_AS, &memory) != 0
                || libc::setrlimit(libc::RLIMIT_CORE, &no_core_dump) != 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        check_room_under_limit()
    }

    /// Addresses reserved before the limit count against it. Say so at once if
    /// nothing is left, rather than fail on some pages and not on others.
    fn check_room_under_limit() -> io::Result<()> {
        const PROBE: usize = 64 * 1024;
        // SAFETY: a fresh anonymous mapping that is never read or written, and
        // is released here.
        unsafe {
            let probe = libc::mmap(
                std::ptr::null_mut(),
                PROBE,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANON,
                -1,
                0,
            );
            if probe == libc::MAP_FAILED {
                return Err(io::Error::last_os_error());
            }
            libc::munmap(probe, PROBE);
        }
        Ok(())
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod os {
    use super::{Child, Command};
    use std::io;

    pub(super) fn configure(_: &mut Command) {}
    pub(super) fn limit_child(_: &Child) -> io::Result<()> {
        prepare_worker()
    }
    pub(super) fn prepare_worker() -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "PDF worker isolation unavailable",
        ))
    }
}
