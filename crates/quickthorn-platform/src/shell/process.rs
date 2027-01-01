use std::io;
use std::process::{Child, Command};

#[cfg(windows)]
pub(super) use windows::spawn;
#[cfg(windows)]
pub use windows::{prevent_stdio_inheritance, spawn_hidden, ProcessGroup};

#[cfg(not(windows))]
/// No-op on non-Windows platforms where `Command::spawn` sets `CLOEXEC` on pipes.
pub fn prevent_stdio_inheritance() {}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::mem::{size_of, size_of_val};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::os::windows::process::CommandExt;
    use std::ptr::{null, null_mut};
    use std::sync::Once;
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{
        SetHandleInformation, ERROR_NO_MORE_FILES, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicAccountingInformation,
        JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
        TerminateJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::{
        GetProcessIdOfThread, OpenThread, ResumeThread, CREATE_NO_WINDOW, CREATE_SUSPENDED,
        THREAD_QUERY_LIMITED_INFORMATION, THREAD_SUSPEND_RESUME,
    };

    /// Clear `HANDLE_FLAG_INHERIT` on this process's standard handles so child
    /// processes spawned with `Stdio::piped()` or `Stdio::null()` cannot
    /// accidentally inherit the parent's piped stdout/stderr handles and keep
    /// them open past this process's exit. Children that explicitly request
    /// `Stdio::inherit()` still receive an inheritable duplicate from `std`.
    pub fn prevent_stdio_inheritance() {
        for std_handle in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            // SAFETY: `GetStdHandle` returns this process's standard handle or
            // null/`INVALID_HANDLE_VALUE` when detached. Clearing the inherit
            // flag on a valid handle is safe and idempotent.
            unsafe {
                let handle = GetStdHandle(std_handle);
                if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
                    let _ = SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
                }
            }
        }
    }

    /// Private job for a process and the descendants it starts.
    pub struct ProcessGroup(OwnedHandle);

    pub(crate) fn spawn(command: &mut Command) -> io::Result<(Child, ProcessGroup)> {
        spawn_in_job(command, false)
    }

    /// Spawn a hidden child and terminate its job when the last handle closes.
    pub fn spawn_hidden(command: &mut Command) -> io::Result<(Child, ProcessGroup)> {
        spawn_in_job(command, true)
    }

    fn spawn_in_job(
        command: &mut Command,
        kill_on_close: bool,
    ) -> io::Result<(Child, ProcessGroup)> {
        static STDIO_NON_INHERITABLE: Once = Once::new();
        STDIO_NON_INHERITABLE.call_once(prevent_stdio_inheritance);

        // SAFETY: null arguments create a private job with the default limits.
        let job = unsafe { CreateJobObjectW(null(), null()) };
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the successful call returned a new owned handle.
        let job = unsafe { OwnedHandle::from_raw_handle(job) };
        if kill_on_close {
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: the job stays open and limits is an initialized buffer of the supplied size.
            let configured = unsafe {
                SetInformationJobObject(
                    job.as_raw_handle(),
                    JobObjectExtendedLimitInformation,
                    (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    size_of_val(&limits) as u32,
                )
            };
            if configured == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        let mut child = command
            .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW)
            .spawn()?;
        // SAFETY: both handles remain open across the call. The initial thread
        // is suspended so it cannot start a descendant before assignment.
        let setup =
            if unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) } == 0
            {
                Err(io::Error::last_os_error())
            } else {
                resume_initial_thread(child.id())
            };
        if let Err(error) = setup {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        Ok((child, ProcessGroup(job)))
    }

    fn resume_initial_thread(pid: u32) -> io::Result<()> {
        // ChildExt::main_thread_handle is unstable. The only thread the new
        // unstarted process owns is its initial thread.
        // SAFETY: TH32CS_SNAPTHREAD takes no process parameter.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the successful call returned a new owned handle.
        let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
        let mut entry = THREADENTRY32 {
            dwSize: size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        // SAFETY: entry is initialized with its size, and the snapshot is open.
        let mut found = unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) };
        while found != 0 {
            if entry.th32OwnerProcessID == pid {
                // SAFETY: OpenThread accepts the ID from the snapshot.
                let thread = unsafe {
                    OpenThread(
                        THREAD_SUSPEND_RESUME | THREAD_QUERY_LIMITED_INFORMATION,
                        0,
                        entry.th32ThreadID,
                    )
                };
                if thread.is_null() {
                    return Err(io::Error::last_os_error());
                }
                // SAFETY: the successful call returned a new owned handle.
                let thread = unsafe { OwnedHandle::from_raw_handle(thread) };
                // SAFETY: the handle is open. Check ownership before resuming.
                if unsafe { GetProcessIdOfThread(thread.as_raw_handle()) } != pid {
                    return Err(io::Error::other("initial shell thread changed ownership"));
                }
                // SAFETY: the checked thread belongs to the suspended shell.
                return if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(())
                };
            }
            entry.dwSize = size_of::<THREADENTRY32>() as u32;
            // SAFETY: snapshot remains open and entry is initialized.
            found = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) };
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
            return Err(io::Error::other("cannot find the suspended shell thread"));
        }
        Err(error)
    }

    impl ProcessGroup {
        /// Terminate processes that belong to this private Windows job.
        pub fn terminate(&self) -> io::Result<()> {
            // SAFETY: the private job handle stays open for this operation.
            if unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        pub(crate) fn stop(&self) -> io::Result<()> {
            self.terminate()?;
            loop {
                let mut accounting = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
                // SAFETY: pointer and size describe the initialized accounting buffer.
                let ok = unsafe {
                    QueryInformationJobObject(
                        self.0.as_raw_handle(),
                        JobObjectBasicAccountingInformation,
                        (&mut accounting as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                        size_of_val(&accounting) as u32,
                        null_mut(),
                    )
                };
                if ok == 0 {
                    return Err(io::Error::last_os_error());
                }
                if accounting.ActiveProcesses == 0 {
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

/// A private process group identified by its unreaped leader.
#[cfg(unix)]
pub struct ProcessGroup(libc::pid_t);

/// Spawn a child in a private Unix process group.
#[cfg(unix)]
pub fn spawn(command: &mut Command) -> io::Result<(Child, ProcessGroup)> {
    use std::os::unix::process::CommandExt;
    // SAFETY: this pre-exec callback uses only async-signal-safe setpgid and
    // reports errno on failure.
    unsafe {
        command.pre_exec(|| {
            if libc::setpgid(0, 0) == 0 {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        });
    }
    let child = command.spawn()?;
    let group = ProcessGroup(child.id() as libc::pid_t);
    Ok((child, group))
}

#[cfg(unix)]
impl ProcessGroup {
    /// Terminate this private group while its leader remains unreaped.
    pub fn terminate(&self) -> io::Result<()> {
        self.signal(libc::SIGKILL).map(|_| ())
    }

    pub(super) fn stop(&self) -> io::Result<()> {
        if self.signal(libc::SIGTERM)? {
            std::thread::sleep(std::time::Duration::from_secs(2));
            self.signal(libc::SIGKILL)?;
        }
        Ok(())
    }

    fn signal(&self, signal: libc::c_int) -> io::Result<bool> {
        // SAFETY: the supervisor keeps the original group leader unreaped
        // until stop completes, so its PGID cannot refer to a different run.
        if unsafe { libc::killpg(self.0, signal) } == 0 {
            return Ok(true);
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error() {
            Some(libc::ESRCH) => Ok(false),
            // macOS also answers this when every process of the group has
            // ended and only the unreaped leader is left.
            #[cfg(target_os = "macos")]
            Some(libc::EPERM)
                if crate::managed_exec::process_group_has_ended(self.0).unwrap_or(false) =>
            {
                Ok(false)
            }
            _ => Err(error),
        }
    }
}

#[cfg(not(any(windows, unix)))]
pub(super) struct ProcessGroup;

#[cfg(not(any(windows, unix)))]
pub(super) fn spawn(_: &mut Command) -> io::Result<(Child, ProcessGroup)> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "shell process groups unavailable",
    ))
}

#[cfg(not(any(windows, unix)))]
impl ProcessGroup {
    pub(super) fn stop(&self) -> io::Result<()> {
        Ok(())
    }
}
