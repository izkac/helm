//! Best-effort native process birth times for leases.

use std::time::SystemTime;

pub fn start_time(pid: u32) -> Option<SystemTime> {
    native::start_time(pid)
}

#[cfg(windows)]
pub(super) use native::start_time_from_handle;

pub fn parent() -> Option<(u32, SystemTime)> {
    let pid = native::parent_pid()?;
    let started = start_time(pid)?;
    // The parent PID may have been reused since this process was created.
    (started <= start_time(std::process::id())?).then_some((pid, started))
}

#[cfg(windows)]
mod native {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use windows_sys::Win32::Foundation::{FILETIME, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    pub(super) fn parent_pid() -> Option<u32> {
        // SAFETY: this takes a process-only snapshot; PID is unused for this flag.
        let handle = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if handle == INVALID_HANDLE_VALUE {
            return None;
        }
        // SAFETY: this is a newly owned, valid snapshot handle.
        let snapshot = unsafe { OwnedHandle::from_raw_handle(handle) };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let pid = std::process::id();
        // SAFETY: the snapshot is open and the sized entry is writable.
        let mut found = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) };
        while found != 0 {
            if entry.th32ProcessID == pid {
                return Some(entry.th32ParentProcessID);
            }
            // SAFETY: the same open snapshot and writable entry are used.
            found = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) };
        }
        None
    }

    pub(super) fn start_time(pid: u32) -> Option<SystemTime> {
        // SAFETY: requests a query-only process handle.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return None;
        }
        // SAFETY: the non-null handle is newly owned.
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        start_time_from_handle(&handle)
    }

    pub(crate) fn start_time_from_handle(handle: &OwnedHandle) -> Option<SystemTime> {
        let (mut created, mut exited, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        // SAFETY: all four pointers refer to writable FILETIMEs.
        let found = unsafe {
            GetProcessTimes(
                handle.as_raw_handle(),
                &mut created,
                &mut exited,
                &mut kernel,
                &mut user,
            )
        };
        if found == 0 {
            return None;
        }
        const UNIX_EPOCH_TICKS: u64 = 116_444_736_000_000_000;
        const TICKS_PER_SEC: u64 = 10_000_000;
        let ticks = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
        let ticks = ticks.checked_sub(UNIX_EPOCH_TICKS)?;
        UNIX_EPOCH.checked_add(Duration::new(
            ticks / TICKS_PER_SEC,
            ((ticks % TICKS_PER_SEC) * 100) as u32,
        ))
    }
}

#[cfg(target_os = "linux")]
mod native {
    use std::fs;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    pub(super) fn parent_pid() -> Option<u32> {
        // SAFETY: getppid has no input or memory requirements.
        u32::try_from(unsafe { libc::getppid() }).ok()
    }

    pub(super) fn start_time(pid: u32) -> Option<SystemTime> {
        let stat = fs::read(format!("/proc/{pid}/stat")).ok()?;
        // The process name in parentheses can contain spaces, closing
        // parentheses and non-UTF-8 bytes. Only the numeric suffix matters.
        let end = stat.iter().rposition(|byte| *byte == b')')?;
        let fields = std::str::from_utf8(&stat[end + 1..]).ok()?;
        let ticks = fields.split_whitespace().nth(19)?.parse::<u64>().ok()?;
        // SAFETY: _SC_CLK_TCK queries a process-independent numeric setting.
        let rate = u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) }).ok()?;
        let seconds = ticks.checked_div(rate)?;
        let nanos = (ticks % rate).checked_mul(1_000_000_000)? / rate;
        let boot = fs::read_to_string("/proc/stat").ok()?;
        let boot = boot
            .lines()
            .find_map(|line| line.strip_prefix("btime "))?
            .parse::<u64>()
            .ok()?;
        UNIX_EPOCH.checked_add(Duration::new(boot.checked_add(seconds)?, nanos as u32))
    }
}

#[cfg(target_os = "macos")]
mod native {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    pub(super) fn parent_pid() -> Option<u32> {
        // SAFETY: getppid has no input or memory requirements.
        u32::try_from(unsafe { libc::getppid() }).ok()
    }

    pub(super) fn start_time(pid: u32) -> Option<SystemTime> {
        let pid = libc::c_int::try_from(pid).ok()?;
        let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::uninit();
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        // SAFETY: the buffer has the size and layout expected by PROC_PIDTBSDINFO.
        let received = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                info.as_mut_ptr().cast(),
                size,
            )
        };
        if received != size {
            return None;
        }
        // SAFETY: proc_pidinfo reported writing the entire structure.
        let info = unsafe { info.assume_init() };
        UNIX_EPOCH
            .checked_add(Duration::from_secs(info.pbi_start_tvsec))?
            .checked_add(Duration::from_micros(info.pbi_start_tvusec))
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod native {
    use std::time::SystemTime;

    pub(super) fn parent_pid() -> Option<u32> {
        None
    }
    pub(super) fn start_time(_: u32) -> Option<SystemTime> {
        None
    }
}
