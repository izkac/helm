use std::ffi::OsStr;
use std::io;
use std::mem::{size_of, MaybeUninit};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::ptr;

use super::{ProcessFact, ProcessProbeError, ProcessSnapshot};
use crate::process_identity::start_time;

pub(super) fn snapshot() -> Result<ProcessSnapshot, ProcessProbeError> {
    // SAFETY: a null buffer requests the estimated number of process IDs.
    let estimate = unsafe { libc::proc_listallpids(ptr::null_mut(), 0) };
    if estimate <= 0 {
        return Err(io::Error::last_os_error().into());
    }
    let mut capacity = estimate as usize + 64;
    for _ in 0..4 {
        let mut pids = vec![0 as libc::pid_t; capacity];
        let bytes = i32::try_from(capacity * size_of::<libc::pid_t>())
            .map_err(|_| ProcessProbeError::Enumeration(io::ErrorKind::InvalidData))?;
        // SAFETY: pids is writable for exactly bytes bytes.
        let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
        if count <= 0 {
            return Err(io::Error::last_os_error().into());
        }
        if (count as usize) < capacity {
            pids.truncate(count as usize);
            let mut snapshot = ProcessSnapshot::default();
            for pid in pids {
                snapshot.push(ProcessFact {
                    pid: pid as u32,
                    started: start_time(pid as u32),
                    executable: executable(pid),
                    cwd: cwd(pid),
                });
            }
            return Ok(snapshot);
        }
        capacity *= 2;
    }
    Err(ProcessProbeError::Enumeration(io::ErrorKind::InvalidData))
}

fn executable(pid: libc::pid_t) -> Option<PathBuf> {
    let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: path is a writable buffer of the size passed.
    let count = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
    if count <= 0 {
        return None;
    }
    absolute_path(&path)
}

fn cwd(pid: libc::pid_t) -> Option<PathBuf> {
    let mut info = MaybeUninit::<libc::proc_vnodepathinfo>::uninit();
    let size = size_of::<libc::proc_vnodepathinfo>() as i32;
    // SAFETY: the writable buffer matches the selected information class.
    let count = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if count != size {
        return None;
    }
    // SAFETY: proc_pidinfo reported filling the structure.
    let info = unsafe { info.assume_init() };
    let path: Vec<u8> = info
        .pvi_cdir
        .vip_path
        .into_iter()
        .flatten()
        .map(|byte| byte as u8)
        .collect();
    absolute_path(&path)
}

fn absolute_path(bytes: &[u8]) -> Option<PathBuf> {
    let end = bytes.iter().position(|byte| *byte == 0)?;
    let path = PathBuf::from(OsStr::from_bytes(&bytes[..end]));
    path.is_absolute().then_some(path)
}
