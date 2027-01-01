//! Supervised foreground command execution for `quickthorn-cli managed exec`.
//!
//! Runs a command directly as an argv vector (never through a shell) inside an
//! OS supervision boundary (a Windows Job Object with `KILL_ON_JOB_CLOSE`, or a
//! dedicated POSIX process group), forwards termination signals, cleans up only
//! remaining children in that boundary when the primary command exits, and
//! reports when a child escaped supervision.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::Path;

/// Inputs for one supervised command run.
#[derive(Clone, Debug)]
pub struct ExecRequest<'a> {
    pub program: &'a OsStr,
    pub args: &'a [OsString],
    pub env: &'a BTreeMap<String, String>,
    pub cwd: Option<&'a Path>,
    pub session_dir: &'a Path,
}

/// Whether the OS supervision boundary remained intact through cleanup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Supervision {
    /// All processes started inside the supervision boundary have exited or
    /// been terminated.
    Confirmed,
    /// Supervision could not be confirmed (for example, a child broke away
    /// from the job object or process group and is still running).
    Lost(String),
}

/// Outcome of one supervised run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecOutcome {
    pub exit_code: i32,
    pub supervision: Supervision,
}

/// Seam for running a supervised command (real OS in production, fake in core tests).
pub trait ManagedExecRunner {
    fn run(&self, request: &ExecRequest<'_>) -> io::Result<ExecOutcome>;
}

/// Real OS implementation backed by a Windows Job Object or POSIX process group.
#[derive(Clone, Copy, Debug, Default)]
pub struct OsManagedExecRunner;

impl ManagedExecRunner for OsManagedExecRunner {
    fn run(&self, request: &ExecRequest<'_>) -> io::Result<ExecOutcome> {
        run_supervised(request)
    }
}

#[cfg(windows)]
mod native {
    use super::*;
    use std::collections::{HashMap, HashSet, VecDeque};
    use std::mem::{size_of, size_of_val};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant, SystemTime};

    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::SystemServices::JOB_OBJECT_MSG_NEW_PROCESS;
    use windows::Win32::System::IO::{CreateIoCompletionPort, GetQueuedCompletionStatus};
    use windows_sys::Win32::Foundation::{ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Console::{
        SetConsoleCtrlHandler, CTRL_BREAK_EVENT, CTRL_CLOSE_EVENT, CTRL_C_EVENT,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, Thread32First, Thread32Next,
        PROCESSENTRY32W, TH32CS_SNAPPROCESS, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob,
        JobObjectAssociateCompletionPortInformation, JobObjectBasicAccountingInformation,
        JobObjectBasicProcessIdList, JobObjectExtendedLimitInformation, QueryInformationJobObject,
        SetInformationJobObject, TerminateJobObject, JOBOBJECT_ASSOCIATE_COMPLETION_PORT,
        JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_BASIC_PROCESS_ID_LIST,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::{
        GetProcessIdOfThread, OpenThread, ResumeThread, CREATE_SUSPENDED,
        THREAD_QUERY_LIMITED_INFORMATION, THREAD_SUSPEND_RESUME,
    };

    use crate::process_identity;

    const TERMINATE_WAIT_LIMIT: Duration = Duration::from_secs(5);
    const CTRL_INTERRUPTED_EXIT_CODE: i32 = 130;

    #[derive(Default)]
    struct ActiveJobs {
        registered: bool,
        handles: Vec<usize>,
    }

    static ACTIVE_JOBS: OnceLock<Mutex<ActiveJobs>> = OnceLock::new();
    static CTRL_SIGNALLED: AtomicBool = AtomicBool::new(false);

    fn active_jobs() -> &'static Mutex<ActiveJobs> {
        ACTIVE_JOBS.get_or_init(|| Mutex::new(ActiveJobs::default()))
    }

    unsafe extern "system" fn console_ctrl_handler(ctrl_type: u32) -> i32 {
        if matches!(
            ctrl_type,
            CTRL_C_EVENT | CTRL_BREAK_EVENT | CTRL_CLOSE_EVENT
        ) {
            CTRL_SIGNALLED.store(true, Ordering::Release);
            if let Ok(state) = active_jobs().lock() {
                for &raw in &state.handles {
                    // SAFETY: registered job handles stay open until their guard drops.
                    unsafe {
                        let _ =
                            TerminateJobObject(raw as *mut _, CTRL_INTERRUPTED_EXIT_CODE as u32);
                    }
                }
            }
            return 1;
        }
        0
    }

    #[cfg(test)]
    pub(super) fn trigger_console_ctrl_for_test(ctrl_type: u32) -> i32 {
        // SAFETY: invokes our own handler with a valid Win32 control event.
        unsafe { console_ctrl_handler(ctrl_type) }
    }

    struct CtrlGuard {
        raw_job: usize,
    }

    impl CtrlGuard {
        fn install(job: &OwnedHandle) -> io::Result<Self> {
            let raw_job = job.as_raw_handle() as usize;
            let mut state = active_jobs()
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if !state.registered {
                // SAFETY: `console_ctrl_handler` matches `PHANDLER_ROUTINE`.
                if unsafe { SetConsoleCtrlHandler(Some(console_ctrl_handler), 1) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                state.registered = true;
            }
            CTRL_SIGNALLED.store(false, Ordering::Release);
            state.handles.push(raw_job);
            Ok(Self { raw_job })
        }
    }

    impl Drop for CtrlGuard {
        fn drop(&mut self) {
            let mut state = active_jobs()
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if let Some(pos) = state.handles.iter().position(|&h| h == self.raw_job) {
                state.handles.swap_remove(pos);
            }
            if state.handles.is_empty() && state.registered {
                // SAFETY: balances the `SetConsoleCtrlHandler(..., 1)` call above.
                unsafe {
                    let _ = SetConsoleCtrlHandler(Some(console_ctrl_handler), 0);
                }
                state.registered = false;
            }
        }
    }

    pub(super) fn run_supervised(request: &ExecRequest<'_>) -> io::Result<ExecOutcome> {
        run_with_limits(request, false)
    }

    #[cfg(test)]
    pub(super) fn run_supervised_allow_breakaway(
        request: &ExecRequest<'_>,
    ) -> io::Result<ExecOutcome> {
        run_with_limits(request, true)
    }

    fn create_job_completion_port(job: &OwnedHandle) -> io::Result<OwnedHandle> {
        // SAFETY: creating a standalone I/O completion port takes INVALID_HANDLE_VALUE.
        let iocp = unsafe {
            CreateIoCompletionPort(
                HANDLE(INVALID_HANDLE_VALUE),
                None,
                job.as_raw_handle() as usize,
                1,
            )
        }
        .map_err(|error| io::Error::from_raw_os_error(error.code().0))?;
        // SAFETY: `CreateIoCompletionPort` returned a fresh owned handle.
        let iocp = unsafe { OwnedHandle::from_raw_handle(iocp.0) };

        let association = JOBOBJECT_ASSOCIATE_COMPLETION_PORT {
            CompletionKey: job.as_raw_handle(),
            CompletionPort: iocp.as_raw_handle(),
        };
        // SAFETY: `job` and `iocp` are open handles and `association` has exact byte size.
        let associated = unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectAssociateCompletionPortInformation,
                (&association as *const JOBOBJECT_ASSOCIATE_COMPLETION_PORT).cast(),
                size_of_val(&association) as u32,
            )
        };
        if associated == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(iocp)
    }

    fn drain_job_pids(iocp: &OwnedHandle, expected_key: usize, out: &mut HashSet<u32>) {
        loop {
            let mut msg_id = 0u32;
            let mut completion_key = 0usize;
            let mut overlapped = null_mut();
            // SAFETY: non-blocking dequeue (`dwMilliseconds = 0`) on our owned IOCP.
            let ok = unsafe {
                GetQueuedCompletionStatus(
                    HANDLE(iocp.as_raw_handle()),
                    &mut msg_id,
                    &mut completion_key,
                    &mut overlapped,
                    0,
                )
            };
            if ok.is_err() {
                break;
            }
            if completion_key == expected_key && msg_id == JOB_OBJECT_MSG_NEW_PROCESS {
                let raw_pid = overlapped as usize;
                if let Ok(pid) = u32::try_from(raw_pid) {
                    if pid != 0 {
                        out.insert(pid);
                    }
                }
            }
        }
    }

    fn run_with_limits(
        request: &ExecRequest<'_>,
        allow_breakaway: bool,
    ) -> io::Result<ExecOutcome> {
        // SAFETY: null arguments create a private, non-inheritable job object.
        let job = unsafe { CreateJobObjectW(null(), null()) };
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `CreateJobObjectW` returned a fresh owned handle.
        let job = unsafe { OwnedHandle::from_raw_handle(job) };

        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            | if allow_breakaway {
                JOB_OBJECT_LIMIT_BREAKAWAY_OK
            } else {
                0
            };
        // SAFETY: `job` is open and `limits` is initialized with its exact byte size.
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

        // Associate a completion port before assigning the child so every PID
        // that ever joins the job (including short-lived intermediate parents)
        // is captured via JOB_OBJECT_MSG_NEW_PROCESS.
        let iocp = create_job_completion_port(&job)?;
        let _ctrl_guard = CtrlGuard::install(&job)?;

        let mut command = Command::new(request.program);
        command
            .args(request.args)
            .envs(request.env)
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .creation_flags(CREATE_SUSPENDED);
        if let Some(cwd) = request.cwd {
            command.current_dir(cwd);
        }

        let started_floor = SystemTime::now()
            .checked_sub(Duration::from_secs(2))
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let mut child = command.spawn()?;
        let child_pid = child.id();

        // SAFETY: `job` and `child` handles remain open across the call.
        let assigned =
            unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) } != 0;
        let mut supervision_issues: Vec<String> = Vec::new();
        if !assigned {
            let assign_err = io::Error::last_os_error();
            let _ = child.kill();
            let _ = child.wait();
            return Err(assign_err);
        }

        let mut in_job: i32 = 0;
        // SAFETY: `child` and `job` handles are open and `in_job` is valid.
        if unsafe { IsProcessInJob(child.as_raw_handle(), job.as_raw_handle(), &mut in_job) } == 0
            || in_job == 0
        {
            supervision_issues.push("primary command is not contained in the job object".into());
        }

        if let Err(error) = resume_initial_thread(child_pid) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }

        let status = child.wait()?;
        let exit_code = if CTRL_SIGNALLED.load(Ordering::Acquire) {
            status.code().unwrap_or(CTRL_INTERRUPTED_EXIT_CODE)
        } else {
            status.code().unwrap_or(1)
        };

        // Collect all PIDs that ever entered the job (IOCP history + live job list).
        let mut tracked_parents = HashSet::new();
        tracked_parents.insert(child_pid);
        let expected_key = job.as_raw_handle() as usize;
        drain_job_pids(&iocp, expected_key, &mut tracked_parents);
        match query_job_pids(&job) {
            Ok(live) => tracked_parents.extend(live),
            Err(reason) => supervision_issues.push(reason),
        }

        // Terminate only processes remaining inside our private job object.
        // SAFETY: `job` handle stays open for the call.
        let _ = unsafe { TerminateJobObject(job.as_raw_handle(), 1) };
        if !wait_job_empty(&job, TERMINATE_WAIT_LIMIT) {
            supervision_issues.push(
                "one or more child processes remained active in the job after termination".into(),
            );
        }
        drain_job_pids(&iocp, expected_key, &mut tracked_parents);

        // Detect any live transitive descendant of a tracked job PID (catches both
        // direct breakaway children and grandchildren whose intermediate parent
        // already exited) without accusing unrelated bystanders.
        match detect_escaped_processes(&tracked_parents, started_floor) {
            Ok(escaped) if !escaped.is_empty() => {
                let pids = escaped
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                supervision_issues.push(format!(
                    "child process(es) {pids} escaped the job object and remained running"
                ));
            }
            Ok(_) => {}
            Err(reason) => supervision_issues.push(reason),
        }

        let supervision = if supervision_issues.is_empty() {
            Supervision::Confirmed
        } else {
            Supervision::Lost(supervision_issues.join("; "))
        };
        Ok(ExecOutcome {
            exit_code,
            supervision,
        })
    }

    fn query_job_pids(job: &OwnedHandle) -> Result<HashSet<u32>, String> {
        let header_words =
            size_of::<JOBOBJECT_BASIC_PROCESS_ID_LIST>().div_ceil(size_of::<usize>());
        let mut capacity = 64usize;
        for _ in 0..4 {
            let mut buffer = vec![0usize; header_words.saturating_add(capacity)];
            let byte_len = u32::try_from(buffer.len().saturating_mul(size_of::<usize>()))
                .map_err(|_| "job process list buffer size overflowed".to_owned())?;
            let mut returned = 0u32;
            // SAFETY: `buffer` is `usize`-aligned (meeting `JOBOBJECT_BASIC_PROCESS_ID_LIST`
            // alignment) and `byte_len` is its exact capacity in bytes.
            let ok = unsafe {
                QueryInformationJobObject(
                    job.as_raw_handle(),
                    JobObjectBasicProcessIdList,
                    buffer.as_mut_ptr().cast(),
                    byte_len,
                    &mut returned,
                )
            };
            if ok != 0 {
                let base = buffer.as_ptr();
                // SAFETY: `buffer` is `usize`-aligned and at least header-sized,
                // initialized by `QueryInformationJobObject`. Copy the header by
                // value so we never form a reference spanning beyond `[usize; 1]`.
                let header =
                    unsafe { std::ptr::read(base.cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>()) };
                let list_offset =
                    std::mem::offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList);
                let max_slots =
                    (byte_len as usize).saturating_sub(list_offset) / size_of::<usize>();
                let count = (header.NumberOfProcessIdsInList as usize).min(max_slots);
                let mut pids = HashSet::with_capacity(count);
                // SAFETY: derived from the original `buffer` allocation pointer,
                // aligned to `usize`, with `count <= max_slots`.
                let list_ptr = unsafe { base.cast::<u8>().add(list_offset).cast::<usize>() };
                for i in 0..count {
                    // SAFETY: `i < count <= max_slots`, strictly within `buffer`.
                    let pid = unsafe { *list_ptr.add(i) };
                    if let Ok(pid) = u32::try_from(pid) {
                        pids.insert(pid);
                    }
                }
                return Ok(pids);
            }
            capacity = capacity.saturating_mul(4);
        }
        Err("could not query active process IDs in the job object".into())
    }

    fn wait_job_empty(job: &OwnedHandle, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            let mut accounting = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
            // SAFETY: `job` is open and `accounting` is an initialized buffer.
            let ok = unsafe {
                QueryInformationJobObject(
                    job.as_raw_handle(),
                    JobObjectBasicAccountingInformation,
                    (&mut accounting as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                    size_of_val(&accounting) as u32,
                    null_mut(),
                )
            };
            if ok == 0 {
                return false;
            }
            if accounting.ActiveProcesses == 0 {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn detect_escaped_processes(
        tracked_parents: &HashSet<u32>,
        started_floor: SystemTime,
    ) -> Result<Vec<u32>, String> {
        let self_pid = std::process::id();
        // SAFETY: `TH32CS_SNAPPROCESS` takes no process parameter.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(format!(
                "could not inspect running processes after exit: {}",
                io::Error::last_os_error()
            ));
        }
        // SAFETY: valid handle returned by `CreateToolhelp32Snapshot`.
        let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };

        let mut children_by_parent: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        // SAFETY: `entry.dwSize` is initialized and `snapshot` is open.
        let mut has_entry = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) };
        while has_entry != 0 {
            let pid = entry.th32ProcessID;
            let ppid = entry.th32ParentProcessID;
            if pid != 0 && pid != self_pid && ppid != 0 {
                children_by_parent.entry(ppid).or_default().push(pid);
            }
            entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
            // SAFETY: `snapshot` stays open.
            has_entry = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) };
        }

        // BFS from all PIDs that ever ran in the job to catch both direct
        // breakaway children and transitive descendants.
        let mut visited: HashSet<u32> = tracked_parents.clone();
        let mut queue: VecDeque<u32> = tracked_parents.iter().copied().collect();
        let mut escaped = Vec::new();
        while let Some(parent) = queue.pop_front() {
            let Some(children) = children_by_parent.get(&parent) else {
                continue;
            };
            for &pid in children {
                if !visited.insert(pid) {
                    continue;
                }
                // Guard against recycled parent PIDs by requiring a confirmed
                // process start time at or after launch.
                let started_after = process_identity::start_time(pid)
                    .is_some_and(|started| started >= started_floor);
                if started_after {
                    escaped.push(pid);
                    queue.push_back(pid);
                }
            }
        }
        escaped.sort_unstable();
        Ok(escaped)
    }

    fn resume_initial_thread(pid: u32) -> io::Result<()> {
        // SAFETY: `TH32CS_SNAPTHREAD` takes no process parameter.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: valid handle returned by `CreateToolhelp32Snapshot`.
        let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
        let mut entry = THREADENTRY32 {
            dwSize: size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        // SAFETY: `entry.dwSize` is initialized and `snapshot` is open.
        let mut found = unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) };
        while found != 0 {
            if entry.th32OwnerProcessID == pid {
                // SAFETY: `OpenThread` accepts the thread id from the snapshot.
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
                // SAFETY: `OpenThread` returned an owned handle.
                let thread = unsafe { OwnedHandle::from_raw_handle(thread) };
                // SAFETY: verify ownership before resuming.
                if unsafe { GetProcessIdOfThread(thread.as_raw_handle()) } != pid {
                    return Err(io::Error::other("initial exec thread changed ownership"));
                }
                // SAFETY: thread belongs to the suspended child.
                return if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(())
                };
            }
            entry.dwSize = size_of::<THREADENTRY32>() as u32;
            // SAFETY: `snapshot` stays open.
            found = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) };
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
            return Err(io::Error::other("cannot find the suspended exec thread"));
        }
        Err(error)
    }
}

#[cfg(unix)]
mod native {
    use super::*;
    use std::os::unix::io::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    static ACTIVE_PGID: AtomicI32 = AtomicI32::new(0);

    struct SignalState {
        refcount: usize,
        prev_int: libc::sigaction,
        prev_term: libc::sigaction,
        prev_hup: libc::sigaction,
    }

    static SIGNAL_STATE: OnceLock<Mutex<SignalState>> = OnceLock::new();

    fn signal_state() -> &'static Mutex<SignalState> {
        SIGNAL_STATE.get_or_init(|| {
            // SAFETY: zeroed `sigaction` structs are only used once `refcount > 0`
            // has populated them via `libc::sigaction`.
            let zeroed = unsafe { std::mem::zeroed() };
            Mutex::new(SignalState {
                refcount: 0,
                prev_int: zeroed,
                prev_term: zeroed,
                prev_hup: zeroed,
            })
        })
    }

    extern "C" fn forward_signal(sig: libc::c_int) {
        let pgid = ACTIVE_PGID.load(Ordering::Acquire);
        if pgid > 0 {
            // SAFETY: `killpg` is async-signal-safe per POSIX.
            unsafe {
                let _ = libc::killpg(pgid, sig);
            }
        }
    }

    struct SignalGuard {
        prev_pgid: libc::pid_t,
    }

    impl SignalGuard {
        fn install() -> io::Result<Self> {
            let mut state = signal_state()
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if state.refcount == 0 {
                // SAFETY: valid `sigaction` struct initialized with an empty mask.
                let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
                action.sa_sigaction = forward_signal as *const () as usize;
                action.sa_flags = 0;
                unsafe { libc::sigemptyset(&mut action.sa_mask) };

                let mut prev_int: libc::sigaction = unsafe { std::mem::zeroed() };
                let mut prev_term: libc::sigaction = unsafe { std::mem::zeroed() };
                let mut prev_hup: libc::sigaction = unsafe { std::mem::zeroed() };
                if unsafe { libc::sigaction(libc::SIGINT, &action, &mut prev_int) } != 0 {
                    return Err(io::Error::last_os_error());
                }
                if unsafe { libc::sigaction(libc::SIGTERM, &action, &mut prev_term) } != 0 {
                    unsafe {
                        let _ = libc::sigaction(libc::SIGINT, &prev_int, std::ptr::null_mut());
                    }
                    return Err(io::Error::last_os_error());
                }
                if unsafe { libc::sigaction(libc::SIGHUP, &action, &mut prev_hup) } != 0 {
                    unsafe {
                        let _ = libc::sigaction(libc::SIGINT, &prev_int, std::ptr::null_mut());
                        let _ = libc::sigaction(libc::SIGTERM, &prev_term, std::ptr::null_mut());
                    }
                    return Err(io::Error::last_os_error());
                }
                state.prev_int = prev_int;
                state.prev_term = prev_term;
                state.prev_hup = prev_hup;
            }
            state.refcount += 1;
            let prev_pgid = ACTIVE_PGID.load(Ordering::Acquire);
            Ok(Self { prev_pgid })
        }

        fn set_pgid(&self, pgid: libc::pid_t) {
            ACTIVE_PGID.store(pgid, Ordering::Release);
        }
    }

    impl Drop for SignalGuard {
        fn drop(&mut self) {
            ACTIVE_PGID.store(self.prev_pgid, Ordering::Release);
            let mut state = signal_state()
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            state.refcount = state.refcount.saturating_sub(1);
            if state.refcount == 0 {
                // SAFETY: restores the previous signal handlers recorded at install.
                unsafe {
                    let _ = libc::sigaction(libc::SIGINT, &state.prev_int, std::ptr::null_mut());
                    let _ = libc::sigaction(libc::SIGTERM, &state.prev_term, std::ptr::null_mut());
                    let _ = libc::sigaction(libc::SIGHUP, &state.prev_hup, std::ptr::null_mut());
                }
            }
        }
    }

    /// Hands controlling-terminal foreground ownership to the child's process
    /// group when Quickthorn owns the terminal, and restores Quickthorn's group on drop so
    /// interactive children do not stop with `SIGTTIN`.
    struct TerminalForegroundGuard {
        quickthorn_pgrp: Option<libc::pid_t>,
    }

    impl TerminalForegroundGuard {
        fn capture_if_foreground() -> Self {
            Self {
                quickthorn_pgrp: foreground_tty_pgrp(),
            }
        }

        fn is_active(&self) -> bool {
            self.quickthorn_pgrp.is_some()
        }

        fn handoff_to(&self, child_pgid: libc::pid_t) {
            if let Some(quickthorn_pgrp) = self.quickthorn_pgrp {
                if child_pgid > 0 && child_pgid != quickthorn_pgrp {
                    // Race-safe parent-side setpgid + tcsetpgrp complementing
                    // the child's pre_exec handoff (GNU libc job-control pattern).
                    unsafe {
                        let _ = libc::setpgid(child_pgid, child_pgid);
                    }
                    let _ = set_foreground_pgrp(child_pgid);
                }
            }
        }
    }

    impl Drop for TerminalForegroundGuard {
        fn drop(&mut self) {
            if let Some(quickthorn_pgrp) = self.quickthorn_pgrp.take() {
                let _ = set_foreground_pgrp(quickthorn_pgrp);
            }
        }
    }

    fn foreground_tty_pgrp() -> Option<libc::pid_t> {
        // SAFETY: querying tty status and process groups has no memory hazards.
        unsafe {
            if libc::isatty(libc::STDIN_FILENO) != 1 {
                return None;
            }
            let quickthorn_pgrp = libc::getpgrp();
            if quickthorn_pgrp > 0 && libc::tcgetpgrp(libc::STDIN_FILENO) == quickthorn_pgrp {
                Some(quickthorn_pgrp)
            } else {
                None
            }
        }
    }

    fn set_foreground_pgrp(pgid: libc::pid_t) -> bool {
        // Temporarily ignore SIGTTOU so tcsetpgrp succeeds from a background group
        // (both in the child's pre_exec after setpgid and when restoring Quickthorn's
        // group after the child exits), then restore the original SIGTTOU action.
        // Every libc call here (`sigemptyset`, `sigaction`, `tcsetpgrp`) is
        // async-signal-safe per POSIX.
        let mut ignore: libc::sigaction = unsafe { std::mem::zeroed() };
        ignore.sa_sigaction = libc::SIG_IGN;
        ignore.sa_flags = 0;
        unsafe { libc::sigemptyset(&mut ignore.sa_mask) };
        let mut prev: libc::sigaction = unsafe { std::mem::zeroed() };
        if unsafe { libc::sigaction(libc::SIGTTOU, &ignore, &mut prev) } != 0 {
            return false;
        }
        let ok = unsafe { libc::tcsetpgrp(libc::STDIN_FILENO, pgid) } == 0;
        unsafe {
            let _ = libc::sigaction(libc::SIGTTOU, &prev, std::ptr::null_mut());
        }
        ok
    }

    fn create_sentinel_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
        let mut fds = [0 as libc::c_int; 2];
        // SAFETY: `fds` is a valid 2-element array.
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `pipe` succeeded and returned two fresh owned descriptors.
        let read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        let write_fd = unsafe { OwnedFd::from_raw_fd(fds[1]) };
        for fd in [read_fd.as_raw_fd(), write_fd.as_raw_fd()] {
            if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        let flags = unsafe { libc::fcntl(read_fd.as_raw_fd(), libc::F_GETFL) };
        if flags < 0 {
            return Err(io::Error::last_os_error());
        }
        if unsafe { libc::fcntl(read_fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } != 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok((read_fd, write_fd))
    }

    fn sentinel_pipe_still_open(read_fd: &OwnedFd) -> bool {
        let mut byte = [0u8; 1];
        loop {
            // SAFETY: `read_fd` is open and non-blocking; `byte` is 1 writable byte.
            let n = unsafe { libc::read(read_fd.as_raw_fd(), byte.as_mut_ptr().cast(), 1) };
            if n == 0 {
                return false;
            }
            if n > 0 {
                return true;
            }
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return err.kind() == io::ErrorKind::WouldBlock;
        }
    }

    fn wait_leader_nowait(pid: libc::pid_t) -> io::Result<i32> {
        loop {
            let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
            // SAFETY: `P_PID` with `WEXITED | WNOWAIT` waits for `pid` to exit
            // while keeping its zombie unreaped so the kernel cannot recycle `pgid`.
            let rc = unsafe {
                libc::waitid(
                    libc::P_PID,
                    pid as libc::id_t,
                    &mut info,
                    libc::WEXITED | libc::WNOWAIT,
                )
            };
            if rc == 0 {
                // SAFETY: `waitid(P_PID, ..., WEXITED | WNOWAIT)` populates the
                // SIGCHLD fields (`si_code` and `si_status`) on success.
                let status = unsafe { info.si_status() };
                let exit_code = match info.si_code {
                    libc::CLD_EXITED => status,
                    libc::CLD_KILLED | libc::CLD_DUMPED => 128 + status,
                    _ => 1,
                };
                return Ok(exit_code);
            }
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(err);
        }
    }

    pub(super) fn run_supervised(request: &ExecRequest<'_>) -> io::Result<ExecOutcome> {
        let signal_guard = SignalGuard::install()?;
        let (sentinel_read, sentinel_write) = create_sentinel_pipe()?;
        let sentinel_write_raw = sentinel_write.as_raw_fd();
        // Capture Quickthorn's foreground tty ownership BEFORE spawn so the guard
        // restores it even if exec fails after the child's pre_exec handoff.
        let tty_guard = TerminalForegroundGuard::capture_if_foreground();
        let handoff_tty = tty_guard.is_active();
        #[cfg(target_os = "linux")]
        let parent_pid = unsafe { libc::getpid() };

        let mut command = Command::new(request.program);
        command
            .args(request.args)
            .envs(request.env)
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
        if let Some(cwd) = request.cwd {
            command.current_dir(cwd);
        }
        // SAFETY: only async-signal-safe syscalls (`setpgid`, `getpid`,
        // `sigemptyset`, `sigaction`, `tcsetpgrp`, `prctl`, `getppid`, `fcntl`)
        // run inside `pre_exec`. Calling `tcsetpgrp` in the child before `exec`
        // guarantees the child already owns the foreground terminal before its
        // first instruction runs without blocking `Command::spawn`.
        unsafe {
            command.pre_exec(move || {
                if libc::setpgid(0, 0) != 0 {
                    return Err(io::Error::last_os_error());
                }
                if handoff_tty {
                    let _ = set_foreground_pgrp(libc::getpid());
                }
                #[cfg(target_os = "linux")]
                {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    if libc::getppid() != parent_pid {
                        libc::_exit(128 + libc::SIGTERM);
                    }
                }
                if libc::fcntl(sentinel_write_raw, libc::F_SETFD, 0) != 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command.spawn()?;
        // Close parent's write end immediately so EOF means no descendant holds it.
        drop(sentinel_write);

        let pgid = child.id() as libc::pid_t;
        signal_guard.set_pgid(pgid);
        tty_guard.handoff_to(pgid);

        // Wait for the leader without reaping so its zombie keeps `pgid` reserved
        // while we terminate any remaining members of the process group.
        let leader_exit_code = match wait_leader_nowait(pgid) {
            Ok(code) => code,
            Err(error) => {
                drop(tty_guard);
                drop(signal_guard);
                // Leave the child unreaped and report supervision lost so the lease
                // stays open instead of closing while the child state is unknown.
                return Ok(ExecOutcome {
                    exit_code: 1,
                    supervision: Supervision::Lost(format!(
                        "could not wait for command exit cleanly: {error}"
                    )),
                });
            }
        };
        drop(tty_guard);

        let mut supervision_issues: Vec<String> = Vec::new();
        let group_confirmed_empty = match stop_process_group_while_zombie_held(pgid, pgid) {
            Ok(true) => true,
            Ok(false) => {
                supervision_issues.push(
                    "one or more processes remained in the process group after termination".into(),
                );
                false
            }
            Err(reason) => {
                supervision_issues.push(reason);
                false
            }
        };

        // Stop forwarding signals to `pgid` BEFORE reaping the zombie leader so
        // no late signal can target a recycled PGID. Reap ONLY when the group
        // was confirmed empty; otherwise keep the zombie unreaped so the kernel
        // keeps `pgid` reserved while surviving members may still exist, and
        // preserve the leader's real exit code from `waitid`.
        drop(signal_guard);
        let exit_code = if group_confirmed_empty {
            let status = child.wait()?;
            status
                .code()
                .unwrap_or_else(|| status.signal().map_or(leader_exit_code, |sig| 128 + sig))
        } else {
            leader_exit_code
        };

        // 1. Check whether any process outside the group still holds our sentinel pipe.
        let pipe_open = sentinel_pipe_still_open(&sentinel_read);
        // 2. Check process table (catches daemons that also closed all FDs).
        let session_env_marker = request
            .env
            .get("QUICKTHORN_SESSION_DIR")
            .map(|value| format!("QUICKTHORN_SESSION_DIR={value}"));
        match detect_escaped_unix_processes(pgid as u32, session_env_marker.as_deref()) {
            Ok(escaped) if !escaped.is_empty() => {
                let pids = escaped
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                supervision_issues.push(format!(
                    "child process(es) {pids} escaped the process group and remained running"
                ));
            }
            Ok(_) if pipe_open => {
                supervision_issues
                    .push("a child process escaped the process group and remained running".into());
            }
            Ok(_) => {}
            Err(reason) => {
                if pipe_open {
                    supervision_issues.push(
                        "a child process escaped the process group and remained running".into(),
                    );
                }
                supervision_issues.push(reason);
            }
        }

        let supervision = if supervision_issues.is_empty() {
            Supervision::Confirmed
        } else {
            Supervision::Lost(supervision_issues.join("; "))
        };
        Ok(ExecOutcome {
            exit_code,
            supervision,
        })
    }

    fn stop_process_group_while_zombie_held(
        pgid: libc::pid_t,
        leader_pid: libc::pid_t,
    ) -> Result<bool, String> {
        let initial = other_pgid_members(pgid, leader_pid)?;
        if initial.is_empty() {
            return Ok(true);
        }
        // SAFETY: `leader_pid` is still an unreaped zombie, so `pgid` cannot be recycled.
        unsafe {
            let _ = libc::killpg(pgid, libc::SIGTERM);
        }
        if wait_other_members_gone(pgid, leader_pid, Duration::from_millis(500))? {
            return Ok(true);
        }
        // SAFETY: `leader_pid` is still unreaped; escalate to `SIGKILL` for stubborn children.
        unsafe {
            let _ = libc::killpg(pgid, libc::SIGKILL);
        }
        wait_other_members_gone(pgid, leader_pid, Duration::from_secs(2))
    }

    fn wait_other_members_gone(
        pgid: libc::pid_t,
        leader_pid: libc::pid_t,
        timeout: Duration,
    ) -> Result<bool, String> {
        let deadline = Instant::now() + timeout;
        loop {
            if other_pgid_members(pgid, leader_pid)?.is_empty() {
                return Ok(true);
            }
            if Instant::now() >= deadline {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[cfg(target_os = "linux")]
    fn parse_proc_stat(text: &str) -> Option<(char, u32, i32)> {
        let rparen = text.rfind(')')?;
        let rest = text.get(rparen + 2..)?;
        let mut fields = rest.split_whitespace();
        let state = fields.next()?.chars().next()?;
        let ppid: u32 = fields.next()?.parse().ok()?;
        let pgrp: i32 = fields.next()?.parse().ok()?;
        Some((state, ppid, pgrp))
    }

    #[cfg(target_os = "linux")]
    fn other_pgid_members(pgid: libc::pid_t, leader_pid: libc::pid_t) -> Result<Vec<u32>, String> {
        let leader = leader_pid as u32;
        let mut members = Vec::new();
        let entries = std::fs::read_dir("/proc")
            .map_err(|error| format!("could not inspect /proc for group members: {error}"))?;
        for entry in entries.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<u32>().ok())
            else {
                continue;
            };
            if pid == leader {
                continue;
            }
            let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
                continue;
            };
            if let Some((state, _, pgrp)) = parse_proc_stat(&stat) {
                if state != 'Z' && pgrp == pgid {
                    members.push(pid);
                }
            }
        }
        Ok(members)
    }

    #[cfg(target_os = "linux")]
    fn detect_escaped_unix_processes(
        leader_pid: u32,
        session_env_marker: Option<&str>,
    ) -> Result<Vec<u32>, String> {
        use std::collections::{HashMap, HashSet, VecDeque};

        let self_pid = std::process::id();
        let entries = std::fs::read_dir("/proc")
            .map_err(|error| format!("could not inspect /proc after exit: {error}"))?;
        let mut children_by_parent: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut escaped = HashSet::new();
        let marker_bytes = session_env_marker.map(str::as_bytes);

        for entry in entries.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<u32>().ok())
            else {
                continue;
            };
            if pid == self_pid || pid == leader_pid {
                continue;
            }
            let path = entry.path();
            let Ok(stat) = std::fs::read_to_string(path.join("stat")) else {
                continue;
            };
            let Some((state, ppid, _)) = parse_proc_stat(&stat) else {
                continue;
            };
            if state == 'Z' {
                continue;
            }
            children_by_parent.entry(ppid).or_default().push(pid);
            if let Some(marker) = marker_bytes {
                if let Ok(environ) = std::fs::read(path.join("environ")) {
                    if environ.split(|&b| b == 0).any(|item| item == marker) {
                        escaped.insert(pid);
                    }
                }
            }
        }

        let mut queue = VecDeque::new();
        queue.push_back(leader_pid);
        let mut visited = HashSet::new();
        visited.insert(leader_pid);
        while let Some(parent) = queue.pop_front() {
            if let Some(children) = children_by_parent.get(&parent) {
                for &child in children {
                    if visited.insert(child) {
                        escaped.insert(child);
                        queue.push_back(child);
                    }
                }
            }
        }

        let mut list: Vec<u32> = escaped.into_iter().collect();
        list.sort_unstable();
        Ok(list)
    }

    #[cfg(target_os = "macos")]
    fn list_all_macos_pids() -> Result<Vec<libc::pid_t>, String> {
        use std::mem::size_of;
        let estimate = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
        if estimate <= 0 {
            return Err(format!(
                "could not list processes: {}",
                io::Error::last_os_error()
            ));
        }
        let mut capacity = estimate as usize + 64;
        for _ in 0..4 {
            let mut pids = vec![0 as libc::pid_t; capacity];
            let bytes = i32::try_from(capacity * size_of::<libc::pid_t>())
                .map_err(|_| "process list buffer overflowed".to_owned())?;
            let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
            if count <= 0 {
                return Err(format!(
                    "could not list processes: {}",
                    io::Error::last_os_error()
                ));
            }
            if (count as usize) < capacity {
                pids.truncate(count as usize);
                return Ok(pids);
            }
            capacity *= 2;
        }
        Err("could not capture stable process list".into())
    }

    #[cfg(target_os = "macos")]
    fn macos_bsd_info(pid: libc::pid_t) -> Option<libc::proc_bsdinfo> {
        use std::mem::{size_of, MaybeUninit};
        let mut info = MaybeUninit::<libc::proc_bsdinfo>::uninit();
        let size = size_of::<libc::proc_bsdinfo>() as i32;
        let rc = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                info.as_mut_ptr().cast(),
                size,
            )
        };
        if rc == size {
            Some(unsafe { info.assume_init() })
        } else {
            None
        }
    }

    /// Whether no process of the group runs any more, its leader included.
    #[cfg(target_os = "macos")]
    pub(crate) fn process_group_has_ended(pgid: libc::pid_t) -> Result<bool, String> {
        other_pgid_members(pgid, 0).map(|members| members.is_empty())
    }

    #[cfg(target_os = "macos")]
    fn other_pgid_members(pgid: libc::pid_t, leader_pid: libc::pid_t) -> Result<Vec<u32>, String> {
        const SZOMB: u32 = 5;
        let mut members = Vec::new();
        for pid in list_all_macos_pids()? {
            if pid <= 0 || pid == leader_pid {
                continue;
            }
            if let Some(info) = macos_bsd_info(pid) {
                if info.pbi_status != SZOMB && info.pbi_pgid == pgid as u32 {
                    members.push(pid as u32);
                }
            }
        }
        Ok(members)
    }

    #[cfg(target_os = "macos")]
    fn macos_process_has_env(pid: libc::pid_t, marker: &[u8]) -> bool {
        use std::mem::size_of;
        let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
        let mut size: libc::size_t = 0;
        // SAFETY: querying required buffer size with null output pointer.
        if unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                mib.len() as libc::c_uint,
                std::ptr::null_mut(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        } != 0
            || size < size_of::<libc::c_int>()
        {
            return false;
        }
        let mut alloc_size = size.saturating_add(64);
        let mut buf = vec![0u8; alloc_size];
        // SAFETY: `buf` has length `alloc_size` matching the sysctl request.
        if unsafe {
            libc::sysctl(
                mib.as_mut_ptr(),
                mib.len() as libc::c_uint,
                buf.as_mut_ptr().cast(),
                &mut alloc_size,
                std::ptr::null_mut(),
                0,
            )
        } != 0
            || alloc_size < size_of::<libc::c_int>()
        {
            return false;
        }
        let data = &buf[..alloc_size.min(buf.len())];
        let Some(argc_bytes) = data.get(..size_of::<libc::c_int>()) else {
            return false;
        };
        let Ok(argc_arr): Result<[u8; 4], _> = argc_bytes.try_into() else {
            return false;
        };
        let argc = i32::from_ne_bytes(argc_arr);
        if argc < 0 {
            return false;
        }
        let mut cursor = size_of::<libc::c_int>();
        // Skip exec_path\0 and trailing NUL padding before argv[0].
        let Some(exec_end) = data
            .get(cursor..)
            .and_then(|s| s.iter().position(|&b| b == 0))
        else {
            return false;
        };
        cursor += exec_end;
        while data.get(cursor) == Some(&0) {
            cursor += 1;
        }
        // Skip `argc` NUL-terminated argv strings.
        for _ in 0..argc {
            let Some(arg_end) = data
                .get(cursor..)
                .and_then(|s| s.iter().position(|&b| b == 0))
            else {
                return false;
            };
            cursor += arg_end + 1;
        }
        // Scan NUL-terminated KEY=VALUE environment strings.
        while let Some(rest) = data.get(cursor..) {
            if rest.is_empty() || rest[0] == 0 {
                break;
            }
            let end = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
            if &rest[..end] == marker {
                return true;
            }
            cursor += end + usize::from(end < rest.len());
        }
        false
    }

    #[cfg(target_os = "macos")]
    fn detect_escaped_unix_processes(
        leader_pid: u32,
        session_env_marker: Option<&str>,
    ) -> Result<Vec<u32>, String> {
        use std::collections::{HashMap, HashSet, VecDeque};
        const SZOMB: u32 = 5;

        let self_pid = std::process::id();
        let marker_bytes = session_env_marker.map(str::as_bytes);
        let mut children_by_parent: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut escaped = HashSet::new();
        for pid in list_all_macos_pids()? {
            let pid_u32 = pid as u32;
            if pid <= 0 || pid_u32 == self_pid || pid_u32 == leader_pid {
                continue;
            }
            if let Some(info) = macos_bsd_info(pid) {
                if info.pbi_status != SZOMB {
                    children_by_parent
                        .entry(info.pbi_ppid)
                        .or_default()
                        .push(pid_u32);
                    if let Some(marker) = marker_bytes {
                        if macos_process_has_env(pid, marker) {
                            escaped.insert(pid_u32);
                        }
                    }
                }
            }
        }
        let mut visited = HashSet::new();
        visited.insert(leader_pid);
        let mut queue = VecDeque::new();
        queue.push_back(leader_pid);
        while let Some(parent) = queue.pop_front() {
            if let Some(children) = children_by_parent.get(&parent) {
                for &child in children {
                    if visited.insert(child) {
                        escaped.insert(child);
                        queue.push_back(child);
                    }
                }
            }
        }
        let mut list: Vec<u32> = escaped.into_iter().collect();
        list.sort_unstable();
        Ok(list)
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn other_pgid_members(
        _pgid: libc::pid_t,
        _leader_pid: libc::pid_t,
    ) -> Result<Vec<u32>, String> {
        Err("process-group member inspection is unavailable on this Unix platform".into())
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn detect_escaped_unix_processes(
        _leader_pid: u32,
        _session_env_marker: Option<&str>,
    ) -> Result<Vec<u32>, String> {
        Err("escaped-process inspection is unavailable on this Unix platform".into())
    }
}

#[cfg(not(any(windows, unix)))]
mod native {
    use super::*;

    pub(super) fn run_supervised(_request: &ExecRequest<'_>) -> io::Result<ExecOutcome> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "supervised execution is unavailable on this platform",
        ))
    }
}

#[cfg(target_os = "macos")]
pub(crate) use native::process_group_has_ended;

fn run_supervised(request: &ExecRequest<'_>) -> io::Result<ExecOutcome> {
    native::run_supervised(request)
}

#[cfg(all(test, windows))]
fn run_supervised_allow_breakaway(request: &ExecRequest<'_>) -> io::Result<ExecOutcome> {
    native::run_supervised_allow_breakaway(request)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::{Child, Command, Stdio};
    use std::sync::{Mutex, MutexGuard, OnceLock};

    fn test_serial() -> MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    struct KillOnDrop(Option<Child>);

    impl Drop for KillOnDrop {
        fn drop(&mut self) {
            if let Some(mut child) = self.0.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    #[cfg(windows)]
    fn process_alive(pid: u32) -> bool {
        use windows::Win32::Foundation::{CloseHandle, WAIT_TIMEOUT};
        use windows::Win32::System::Threading::{
            OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
        };
        // SAFETY: `OpenProcess` returns a handle we close before returning.
        unsafe {
            let Ok(handle) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else {
                return false;
            };
            let alive = WaitForSingleObject(handle, 0) == WAIT_TIMEOUT;
            let _ = CloseHandle(handle);
            alive
        }
    }

    #[cfg(windows)]
    fn kill_pid(pid: u32) {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{
            OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
            PROCESS_TERMINATE,
        };
        // SAFETY: test cleanup for an explicitly spawned breakaway child.
        unsafe {
            if let Ok(handle) = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, pid) {
                let _ = TerminateProcess(handle, 1);
                let _ = WaitForSingleObject(handle, 5_000);
                let _ = CloseHandle(handle);
            }
        }
    }

    #[cfg(unix)]
    fn process_alive(pid: u32) -> bool {
        // SAFETY: signal 0 probes process existence without delivering a signal.
        unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
    }

    #[cfg(target_os = "linux")]
    fn kill_pid(pid: u32) {
        // SAFETY: test cleanup for an explicitly spawned breakaway child.
        unsafe {
            let _ = libc::kill(pid as libc::pid_t, libc::SIGKILL);
        }
    }

    #[test]
    fn exec_propagates_exit_code_env_and_argv_without_shell() {
        if let Ok(out_file) = std::env::var("QUICKTHORN_TEST_ARGV_OUT_FILE") {
            let marker = std::env::var("QUICKTHORN_TEST_MARKER").unwrap_or_default();
            let raw_args: Vec<String> = std::env::args().skip(1).collect();
            let payload = format!("{}|{}", raw_args.join("\n"), marker);
            fs::write(&out_file, payload).expect("write argv probe output");
            std::process::exit(3);
        }

        let _serial = test_serial();
        let dir = tempfile::tempdir().unwrap();
        let out_file = dir.path().join("arg.txt");
        let literal_arg = "alpha & echo INJECTED | %QUICKTHORN_TEST_MARKER% ; $(whoami)";
        let exe = std::env::current_exe().expect("current test exe");
        let mut env = BTreeMap::new();
        env.insert("QUICKTHORN_TEST_MARKER".into(), "from-session".into());
        env.insert(
            "QUICKTHORN_TEST_ARGV_OUT_FILE".into(),
            out_file.to_string_lossy().into(),
        );
        let args = vec![
            OsString::from("--exact"),
            OsString::from(
                "managed_exec::tests::exec_propagates_exit_code_env_and_argv_without_shell",
            ),
            OsString::from("--"),
            OsString::from(literal_arg),
        ];

        let request = ExecRequest {
            program: exe.as_os_str(),
            args: &args,
            env: &env,
            cwd: Some(dir.path()),
            session_dir: dir.path(),
        };
        let outcome = OsManagedExecRunner.run(&request).expect("exec should run");
        assert_eq!(outcome.exit_code, 3);
        assert_eq!(outcome.supervision, Supervision::Confirmed);
        let recorded = fs::read_to_string(&out_file).expect("child output file");
        assert!(
            recorded.ends_with(&format!("\n{literal_arg}|from-session")),
            "expected literal argv and session env without shell expansion, got: {recorded:?}"
        );
    }

    #[test]
    fn exec_cleans_up_leftover_child_and_leaves_unrelated_process_running() {
        let _serial = test_serial();
        let dir = tempfile::tempdir().unwrap();
        let child_pid_file = dir.path().join("child.pid");

        #[cfg(windows)]
        let unrelated = KillOnDrop(Some(
            Command::new("powershell.exe")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "Start-Sleep -Seconds 60",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn unrelated process"),
        ));
        #[cfg(unix)]
        let unrelated = KillOnDrop(Some(
            Command::new("/bin/sleep")
                .arg("60")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn unrelated process"),
        ));
        let unrelated_pid = unrelated.0.as_ref().unwrap().id();
        assert!(process_alive(unrelated_pid));

        let mut env = BTreeMap::new();
        env.insert(
            "QUICKTHORN_CHILD_PID_FILE".into(),
            child_pid_file.to_string_lossy().into(),
        );

        #[cfg(windows)]
        let (program, args) = (
            OsString::from("powershell.exe"),
            vec![
                OsString::from("-NoProfile"),
                OsString::from("-NonInteractive"),
                OsString::from("-Command"),
                OsString::from(
                    "$c = Start-Process -FilePath powershell.exe -ArgumentList '-NoProfile -NonInteractive -Command Start-Sleep -Seconds 60' -WindowStyle Hidden -PassThru; Set-Content -LiteralPath $env:QUICKTHORN_CHILD_PID_FILE -Value $c.Id -NoNewline; exit 0",
                ),
            ],
        );
        #[cfg(unix)]
        let (program, args) = (
            OsString::from("/bin/sh"),
            vec![
                OsString::from("-c"),
                OsString::from("sleep 60 </dev/null >/dev/null 2>&1 & printf '%s' \"$!\" > \"$QUICKTHORN_CHILD_PID_FILE\"; exit 0"),
            ],
        );

        let request = ExecRequest {
            program: &program,
            args: &args,
            env: &env,
            cwd: Some(dir.path()),
            session_dir: dir.path(),
        };
        let outcome = OsManagedExecRunner.run(&request).expect("exec should run");
        assert_eq!(outcome.exit_code, 0);
        assert_eq!(outcome.supervision, Supervision::Confirmed);

        let child_pid: u32 = fs::read_to_string(&child_pid_file)
            .expect("child pid file")
            .trim()
            .parse()
            .expect("numeric pid");
        // Windows counts a stopped process out of the job just before it is gone.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while process_alive(child_pid) && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            !process_alive(child_pid),
            "leftover child {child_pid} must be stopped when managed exec ends"
        );
        assert!(
            process_alive(unrelated_pid),
            "unrelated process {unrelated_pid} must remain untouched"
        );
    }

    #[cfg(windows)]
    #[test]
    fn exec_detects_breakaway_child_and_reports_supervision_lost() {
        // When invoked as the helper subprocess, spawn a sleeping grandchild
        // with CREATE_BREAKAWAY_FROM_JOB, record its PID, and exit 0.
        if let Ok(pid_file) = std::env::var("QUICKTHORN_TEST_BREAKAWAY_PID_FILE") {
            use std::os::windows::process::CommandExt;
            use windows_sys::Win32::System::Threading::{
                CREATE_BREAKAWAY_FROM_JOB, CREATE_NO_WINDOW,
            };
            // Intentionally left running until the parent test kills it via `kill_pid`
            // after asserting breakaway detection.
            #[allow(clippy::zombie_processes)]
            let child = Command::new("powershell.exe")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "Start-Sleep -Seconds 60",
                ])
                .creation_flags(CREATE_BREAKAWAY_FROM_JOB | CREATE_NO_WINDOW)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn breakaway grandchild");
            fs::write(&pid_file, child.id().to_string()).expect("write breakaway pid");
            return;
        }

        let _serial = test_serial();
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("escaped.pid");
        let exe = std::env::current_exe().expect("current test exe");
        let mut env = BTreeMap::new();
        env.insert(
            "QUICKTHORN_TEST_BREAKAWAY_PID_FILE".into(),
            pid_file.to_string_lossy().into(),
        );
        let args = vec![
            OsString::from("--exact"),
            OsString::from(
                "managed_exec::tests::exec_detects_breakaway_child_and_reports_supervision_lost",
            ),
            OsString::from("--nocapture"),
        ];
        let request = ExecRequest {
            program: exe.as_os_str(),
            args: &args,
            env: &env,
            cwd: Some(dir.path()),
            session_dir: dir.path(),
        };
        let outcome = run_supervised_allow_breakaway(&request).expect("breakaway run");
        let escaped_pid: u32 = fs::read_to_string(&pid_file)
            .expect("escaped pid file")
            .trim()
            .parse()
            .expect("numeric escaped pid");
        let alive_after = process_alive(escaped_pid);
        kill_pid(escaped_pid);

        assert!(
            alive_after,
            "breakaway child must have survived job termination"
        );
        assert!(
            matches!(outcome.supervision, Supervision::Lost(ref reason) if !reason.is_empty()),
            "expected Supervision::Lost on breakaway, got {:?}",
            outcome.supervision
        );
    }

    #[cfg(windows)]
    #[test]
    fn exec_detects_breakaway_grandchild_after_intermediate_parent_exits() {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::{CREATE_BREAKAWAY_FROM_JOB, CREATE_NO_WINDOW};

        if let Ok(pid_file) = std::env::var("QUICKTHORN_TEST_GRANDCHILD_STAGE2_PID_FILE") {
            // Stage 2 (intermediate child inside the job): spawns a breakaway
            // grandchild, writes its PID, and exits immediately before Stage 1 returns.
            #[allow(clippy::zombie_processes)]
            let grandchild = Command::new("powershell.exe")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "Start-Sleep -Seconds 60",
                ])
                .creation_flags(CREATE_BREAKAWAY_FROM_JOB | CREATE_NO_WINDOW)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn breakaway grandchild");
            fs::write(&pid_file, grandchild.id().to_string()).expect("write grandchild pid");
            return;
        }
        if let Ok(pid_file) = std::env::var("QUICKTHORN_TEST_GRANDCHILD_STAGE1_PID_FILE") {
            // Stage 1 (primary command): runs Stage 2 inside the job, waits for
            // Stage 2 to exit completely, then exits 0 itself.
            let exe = std::env::current_exe().expect("current test exe");
            let status = Command::new(exe)
                .args([
                    "--exact",
                    "managed_exec::tests::exec_detects_breakaway_grandchild_after_intermediate_parent_exits",
                    "--nocapture",
                ])
                .env_remove("QUICKTHORN_TEST_GRANDCHILD_STAGE1_PID_FILE")
                .env("QUICKTHORN_TEST_GRANDCHILD_STAGE2_PID_FILE", &pid_file)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .expect("run stage 2");
            assert!(status.success());
            return;
        }

        let _serial = test_serial();
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("grandchild.pid");
        let exe = std::env::current_exe().expect("current test exe");
        let mut env = BTreeMap::new();
        env.insert(
            "QUICKTHORN_TEST_GRANDCHILD_STAGE1_PID_FILE".into(),
            pid_file.to_string_lossy().into(),
        );
        let args = vec![
            OsString::from("--exact"),
            OsString::from(
                "managed_exec::tests::exec_detects_breakaway_grandchild_after_intermediate_parent_exits",
            ),
            OsString::from("--nocapture"),
        ];
        let request = ExecRequest {
            program: exe.as_os_str(),
            args: &args,
            env: &env,
            cwd: Some(dir.path()),
            session_dir: dir.path(),
        };
        let outcome = run_supervised_allow_breakaway(&request).expect("breakaway grandchild run");
        let escaped_pid: u32 = fs::read_to_string(&pid_file)
            .expect("grandchild pid file")
            .trim()
            .parse()
            .expect("numeric grandchild pid");
        let alive_after = process_alive(escaped_pid);
        kill_pid(escaped_pid);

        assert!(alive_after, "breakaway grandchild must survive job close");
        assert!(
            matches!(outcome.supervision, Supervision::Lost(ref reason) if reason.contains(&escaped_pid.to_string())),
            "expected Supervision::Lost naming grandchild {escaped_pid}, got {:?}",
            outcome.supervision
        );
    }

    #[cfg(windows)]
    #[test]
    fn ctrl_handler_terminates_active_job_and_leaves_unrelated_process_running() {
        use std::sync::mpsc;
        use std::time::{Duration, Instant};
        use windows_sys::Win32::System::Console::CTRL_C_EVENT;

        let _serial = test_serial();
        let dir = tempfile::tempdir().unwrap();
        let ready_file = dir.path().join("ready.pid");

        let unrelated = KillOnDrop(Some(
            Command::new("powershell.exe")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "Start-Sleep -Seconds 60",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn unrelated"),
        ));
        let unrelated_pid = unrelated.0.as_ref().unwrap().id();

        let dir_path = dir.path().to_path_buf();
        let ready_for_thread = ready_file.clone();
        let (tx, rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut env = BTreeMap::new();
            env.insert(
                "QUICKTHORN_READY_PID_FILE".into(),
                ready_for_thread.to_string_lossy().into(),
            );
            let program = OsString::from("powershell.exe");
            let args = vec![
                OsString::from("-NoProfile"),
                OsString::from("-NonInteractive"),
                OsString::from("-Command"),
                OsString::from(
                    "Set-Content -LiteralPath $env:QUICKTHORN_READY_PID_FILE -Value $PID -NoNewline; Start-Sleep -Seconds 60",
                ),
            ];
            let request = ExecRequest {
                program: &program,
                args: &args,
                env: &env,
                cwd: Some(&dir_path),
                session_dir: &dir_path,
            };
            let _ = tx.send(OsManagedExecRunner.run(&request));
        });

        let deadline = Instant::now() + Duration::from_secs(15);
        // The file is there, empty or locked, a moment before its content.
        let child_pid: u32 = loop {
            let written = fs::read_to_string(&ready_file).unwrap_or_default();
            if let Ok(pid) = written.trim().parse() {
                break pid;
            }
            assert!(Instant::now() < deadline, "child should write ready pid");
            std::thread::sleep(Duration::from_millis(25));
        };
        assert!(process_alive(child_pid));

        let handled = native::trigger_console_ctrl_for_test(CTRL_C_EVENT);
        assert_eq!(handled, 1);

        let outcome = rx
            .recv_timeout(Duration::from_secs(15))
            .expect("exec should finish after ctrl event")
            .expect("exec outcome");
        worker.join().expect("worker thread");

        assert_eq!(outcome.exit_code, 130);
        assert_eq!(outcome.supervision, Supervision::Confirmed);
        assert!(!process_alive(child_pid));
        assert!(process_alive(unrelated_pid));
    }

    #[cfg(unix)]
    #[test]
    fn exec_forwards_sigterm_to_child_process_group() {
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        let _serial = test_serial();
        let dir = tempfile::tempdir().unwrap();
        let ready_file = dir.path().join("ready.pid");
        let dir_path = dir.path().to_path_buf();
        let ready_for_thread = ready_file.clone();
        let (tx, rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut env = BTreeMap::new();
            env.insert(
                "QUICKTHORN_READY_PID_FILE".into(),
                ready_for_thread.to_string_lossy().into(),
            );
            let program = OsString::from("/bin/sh");
            let args = vec![
                OsString::from("-c"),
                OsString::from(
                    "printf '%s' \"$$\" > \"$QUICKTHORN_READY_PID_FILE\"; exec sleep 60",
                ),
            ];
            let request = ExecRequest {
                program: &program,
                args: &args,
                env: &env,
                cwd: Some(&dir_path),
                session_dir: &dir_path,
            };
            let _ = tx.send(OsManagedExecRunner.run(&request));
        });

        let deadline = Instant::now() + Duration::from_secs(10);
        // The file exists a moment before the number is in it.
        while fs::read_to_string(&ready_file).map_or(true, |pid| pid.is_empty())
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        let child_pid: u32 = fs::read_to_string(&ready_file)
            .expect("ready pid")
            .trim()
            .parse()
            .expect("numeric pid");
        // SAFETY: sends SIGTERM to our own process so SignalGuard forwards it.
        unsafe {
            let _ = libc::raise(libc::SIGTERM);
        }
        let outcome = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("exec finishes after SIGTERM")
            .expect("exec outcome");
        worker.join().expect("worker");
        assert_eq!(outcome.exit_code, 128 + libc::SIGTERM);
        assert_eq!(outcome.supervision, Supervision::Confirmed);
        assert!(!process_alive(child_pid));
    }

    // macOS has no `setsid` command to break away with.
    #[cfg(target_os = "linux")]
    #[test]
    fn exec_detects_setsid_breakaway_and_reports_supervision_lost() {
        let _serial = test_serial();
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("escaped.pid");
        let mut env = BTreeMap::new();
        env.insert(
            "QUICKTHORN_ESCAPED_PID_FILE".into(),
            pid_file.to_string_lossy().into(),
        );
        env.insert(
            "QUICKTHORN_SESSION_DIR".into(),
            dir.path().to_string_lossy().into(),
        );
        let program = OsString::from("/bin/sh");
        // One digit only: dash reads `exec 10>&-` as a command and exits.
        let args = vec![
            OsString::from("-c"),
            OsString::from(
                "setsid /bin/sh -c 'for fd in 3 4 5 6 7 8 9; do eval \"exec ${fd}>&-\" 2>/dev/null || true; done; : > \"$QUICKTHORN_ESCAPED_PID_FILE.ready\"; exec sleep 60' </dev/null >/dev/null 2>&1 & printf '%s' \"$!\" > \"$QUICKTHORN_ESCAPED_PID_FILE\"; i=0; while [ ! -e \"$QUICKTHORN_ESCAPED_PID_FILE.ready\" ] && [ $i -lt 1000 ]; do sleep 0.01; i=$((i+1)); done; exit 0",
            ),
        ];
        let request = ExecRequest {
            program: &program,
            args: &args,
            env: &env,
            cwd: None,
            session_dir: dir.path(),
        };
        // The parent leaves only once the child has its own session, or the
        // cleanup of the group would still reach it.
        let outcome = OsManagedExecRunner.run(&request).expect("setsid run");
        let escaped_pid: u32 = fs::read_to_string(&pid_file)
            .expect("escaped pid")
            .trim()
            .parse()
            .expect("numeric pid");
        let alive_after = process_alive(escaped_pid);
        kill_pid(escaped_pid);

        assert!(
            alive_after,
            "setsid child must survive process-group cleanup"
        );
        assert!(
            matches!(outcome.supervision, Supervision::Lost(ref reason) if !reason.is_empty()),
            "expected Supervision::Lost after setsid breakaway, got {:?}",
            outcome.supervision
        );
    }
}
