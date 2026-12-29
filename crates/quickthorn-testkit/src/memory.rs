//! Process resident-set-size (RSS) probe for soak scenarios.
//!
//! Reads the OS's real notion of "how much physical memory does this
//! process currently hold": `/proc/self/status` on Linux, `task_info` with
//! `MACH_TASK_BASIC_INFO` on macOS, `GetProcessMemoryInfo` on Windows. A
//! host with none of these returns [`MemoryProbeError::Unavailable`] —
//! never a fabricated zero.

use thiserror::Error;

/// Error returned when the current process's RSS cannot be determined.
#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
pub enum MemoryProbeError {
    /// No RSS-reading mechanism exists for this platform.
    #[error("process RSS probe is unavailable on this platform")]
    Unavailable,
    /// The platform-specific mechanism ran but reported failure or returned
    /// something unparsable.
    #[error("process RSS probe failed: {0}")]
    ProbeFailed(&'static str),
}

#[cfg(target_os = "linux")]
pub fn current_rss_bytes() -> Result<u64, MemoryProbeError> {
    let status = std::fs::read_to_string("/proc/self/status")
        .map_err(|_| MemoryProbeError::ProbeFailed("failed to read /proc/self/status"))?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let kb_str = rest
                .split_whitespace()
                .next()
                .ok_or(MemoryProbeError::ProbeFailed("VmRSS line missing a value"))?;
            let kb: u64 = kb_str
                .parse()
                .map_err(|_| MemoryProbeError::ProbeFailed("VmRSS value is not a number"))?;
            return Ok(kb.saturating_mul(1024));
        }
    }
    Err(MemoryProbeError::ProbeFailed(
        "VmRSS line not found in /proc/self/status",
    ))
}

#[cfg(target_os = "macos")]
pub fn current_rss_bytes() -> Result<u64, MemoryProbeError> {
    // Minimal local FFI bindings for `task_info(MACH_TASK_BASIC_INFO)` —
    // deliberately not pulling in the `mach2` crate for one call.
    #[allow(non_camel_case_types)]
    type kern_return_t = i32;
    #[allow(non_camel_case_types)]
    type mach_port_t = u32;
    #[allow(non_camel_case_types)]
    type task_t = mach_port_t;
    #[allow(non_camel_case_types)]
    type task_flavor_t = i32;
    #[allow(non_camel_case_types)]
    type task_info_t = *mut i32;
    #[allow(non_camel_case_types)]
    type mach_msg_type_number_t = u32;

    const MACH_TASK_BASIC_INFO: task_flavor_t = 20;
    const KERN_SUCCESS: kern_return_t = 0;

    #[repr(C)]
    struct TimeValue {
        seconds: i32,
        microseconds: i32,
    }

    #[repr(C)]
    struct MachTaskBasicInfo {
        virtual_size: u64,
        resident_size: u64,
        resident_size_max: u64,
        user_time: TimeValue,
        system_time: TimeValue,
        policy: i32,
        suspend_count: i32,
    }

    extern "C" {
        fn mach_task_self() -> task_t;
        fn task_info(
            target_task: task_t,
            flavor: task_flavor_t,
            task_info_out: task_info_t,
            task_info_out_count: *mut mach_msg_type_number_t,
        ) -> kern_return_t;
    }

    let count = (std::mem::size_of::<MachTaskBasicInfo>() / std::mem::size_of::<i32>())
        as mach_msg_type_number_t;
    let mut info = MachTaskBasicInfo {
        virtual_size: 0,
        resident_size: 0,
        resident_size_max: 0,
        user_time: TimeValue {
            seconds: 0,
            microseconds: 0,
        },
        system_time: TimeValue {
            seconds: 0,
            microseconds: 0,
        },
        policy: 0,
        suspend_count: 0,
    };
    let mut out_count = count;
    // SAFETY: `info` is sized exactly to `count` `i32` words (checked via
    // `size_of`), `out_count` matches, and `mach_task_self`/`task_info` are
    // the standard Mach calls for reading the calling task's own info.
    let kr = unsafe {
        task_info(
            mach_task_self(),
            MACH_TASK_BASIC_INFO,
            &mut info as *mut MachTaskBasicInfo as task_info_t,
            &mut out_count,
        )
    };
    if kr != KERN_SUCCESS {
        return Err(MemoryProbeError::ProbeFailed(
            "task_info(MACH_TASK_BASIC_INFO) returned a non-zero kern_return_t",
        ));
    }
    Ok(info.resident_size)
}

#[cfg(target_os = "windows")]
pub fn current_rss_bytes() -> Result<u64, MemoryProbeError> {
    // Minimal local FFI bindings for `GetProcessMemoryInfo` (Psapi.dll) —
    // deliberately not pulling in the `windows`/`winapi` crates for one call.
    type Bool = i32;
    type Dword = u32;
    type Handle = *mut std::ffi::c_void;
    type SizeT = usize;

    #[repr(C)]
    struct ProcessMemoryCounters {
        cb: Dword,
        page_fault_count: Dword,
        peak_working_set_size: SizeT,
        working_set_size: SizeT,
        quota_peak_paged_pool_usage: SizeT,
        quota_paged_pool_usage: SizeT,
        quota_peak_non_paged_pool_usage: SizeT,
        quota_non_paged_pool_usage: SizeT,
        pagefile_usage: SizeT,
        peak_pagefile_usage: SizeT,
    }

    // `GetCurrentProcess` is a kernel32 intrinsic-ish call implicitly
    // available on every Windows target; `GetProcessMemoryInfo` (unprefixed)
    // is the symbol Psapi.dll actually exports — the `K32`-prefixed variant
    // lives in kernel32.dll instead and would fail to link against "psapi".
    extern "system" {
        fn GetCurrentProcess() -> Handle;
    }

    #[link(name = "psapi")]
    extern "system" {
        fn GetProcessMemoryInfo(
            process: Handle,
            counters: *mut ProcessMemoryCounters,
            cb: Dword,
        ) -> Bool;
    }

    let mut counters = ProcessMemoryCounters {
        cb: std::mem::size_of::<ProcessMemoryCounters>() as Dword,
        page_fault_count: 0,
        peak_working_set_size: 0,
        working_set_size: 0,
        quota_peak_paged_pool_usage: 0,
        quota_paged_pool_usage: 0,
        quota_peak_non_paged_pool_usage: 0,
        quota_non_paged_pool_usage: 0,
        pagefile_usage: 0,
        peak_pagefile_usage: 0,
    };
    // SAFETY: `counters` is sized via `cb` per the Win32 contract, and
    // `GetCurrentProcess`/`GetProcessMemoryInfo` are the standard Psapi
    // calls for reading the calling process's own memory counters.
    let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) };
    if ok == 0 {
        return Err(MemoryProbeError::ProbeFailed("GetProcessMemoryInfo failed"));
    }
    Ok(counters.working_set_size as u64)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub fn current_rss_bytes() -> Result<u64, MemoryProbeError> {
    Err(MemoryProbeError::Unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_rss_bytes_increases_across_a_large_held_allocation() {
        let before = current_rss_bytes().expect("first RSS read must succeed");

        let mut held = vec![0u8; 64 * 1024 * 1024];
        // Touch every page so it's actually resident, not just reserved.
        for (i, b) in held.iter_mut().enumerate() {
            *b = (i % 256) as u8;
        }

        let after = current_rss_bytes().expect("second RSS read must succeed");
        assert!(
            after > before,
            "RSS after touching a 64MiB allocation ({after}) must exceed RSS before it ({before})"
        );

        drop(held); // keep the allocation alive across both reads
    }

    #[test]
    fn unavailable_error_is_a_typed_constant() {
        // Not a default/zero value: distinct from every ProbeFailed(_) case
        // and directly assertable.
        let err = MemoryProbeError::Unavailable;
        assert_eq!(err, MemoryProbeError::Unavailable);
        assert_ne!(err, MemoryProbeError::ProbeFailed("anything"));
    }
}
