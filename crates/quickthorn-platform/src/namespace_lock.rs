//! Cross-process and in-process shared/exclusive serialization of Quickthorn's short
//! local mutation sections on Windows — the counterpart of `flock(LOCK_SH/EX)`
//! on `/` used on Linux and macOS (ADR-0195).
//!
//! - **Shared** (`acquire_shared`): used by concurrent non-backup leaf
//!   mutations (`fast_copy` publish, `write` publish, `delete(Single)`,
//!   `delete(EmptyDirectory)`, `mkdir`, `discard_incomplete`). Multiple worker
//!   threads run in parallel with zero per-item OS lock syscalls once the
//!   process holds the shared file lock (`readers > 0`).
//! - **Exclusive** (`acquire`): used by undo-backup transitions (`stash`,
//!   `restore`, `discard`, `delete_if_proof_matches`,
//!   `relocate_if_identity_matches`), `delete(Recursive)`, and `rename`.
//!   Blocks all shared holders across threads and processes and fires
//!   `on_contention` when waiting.
//!
//! Backed by `LockFileEx` on a per-user lock file, so a process that crashes
//! or exits while holding the lock has its handle closed and the OS releases
//! the lock automatically.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::io::AsRawHandle;
use std::path::PathBuf;
use std::sync::{Condvar, Mutex, OnceLock};

use windows::Win32::Foundation::{ERROR_LOCK_VIOLATION, HANDLE, WIN32_ERROR};
use windows::Win32::Storage::FileSystem::{
    LockFileEx, UnlockFileEx, LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LOCK_FILE_FLAGS,
};
use windows::Win32::System::IO::OVERLAPPED;

#[derive(Default)]
struct LockState {
    readers: usize,
    writer: bool,
    waiting_writers: usize,
    acquiring_os_shared: bool,
}

struct Coordinator {
    state: Mutex<LockState>,
    cvar: Condvar,
}

static COORDINATOR: OnceLock<Coordinator> = OnceLock::new();
static LOCK_FILE: OnceLock<Result<File, String>> = OnceLock::new();

fn coordinator() -> &'static Coordinator {
    COORDINATOR.get_or_init(|| Coordinator {
        state: Mutex::new(LockState::default()),
        cvar: Condvar::new(),
    })
}

fn lock_file_path() -> PathBuf {
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
        let dir = PathBuf::from(local_app_data).join("quickthorn");
        if std::fs::create_dir_all(&dir).is_ok() {
            return dir.join("local-namespace-v1.lock");
        }
    }
    std::env::temp_dir().join("quickthorn-local-namespace-v1.lock")
}

fn lock_handle() -> io::Result<HANDLE> {
    let result = LOCK_FILE.get_or_init(|| {
        let path = lock_file_path();
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|err| format!("{}: {err}", path.display()))
    });
    match result {
        Ok(file) => Ok(HANDLE(file.as_raw_handle())),
        Err(msg) => Err(io::Error::other(msg.clone())),
    }
}

fn os_lock(handle: HANDLE, flags: LOCK_FILE_FLAGS) -> io::Result<()> {
    let mut overlapped = OVERLAPPED::default();
    // SAFETY: `handle` is the process-lifetime cached lock file handle and
    // `overlapped` is a valid zero-initialized synchronous byte-range descriptor.
    unsafe { LockFileEx(handle, flags, Some(0), 1, 0, &mut overlapped) }.map_err(map_win32_error)
}

fn os_unlock(handle: HANDLE) {
    let mut overlapped = OVERLAPPED::default();
    // SAFETY: unlocks the 1-byte range at offset 0 locked by `os_lock`.
    unsafe {
        let _ = UnlockFileEx(handle, Some(0), 1, 0, &mut overlapped);
    }
}

fn map_win32_error(error: windows::core::Error) -> io::Error {
    match WIN32_ERROR::from_error(&error) {
        Some(ERROR_LOCK_VIOLATION) => io::Error::from(io::ErrorKind::WouldBlock),
        Some(code) => io::Error::from_raw_os_error(code.0 as i32),
        None => io::Error::from(error),
    }
}

fn os_acquire(
    handle: HANDLE,
    exclusive: bool,
    reported: &mut bool,
    on_contention: &mut Option<impl FnOnce()>,
) -> io::Result<()> {
    let base_flags = if exclusive {
        LOCKFILE_EXCLUSIVE_LOCK
    } else {
        LOCK_FILE_FLAGS(0)
    };
    match os_lock(handle, base_flags | LOCKFILE_FAIL_IMMEDIATELY) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
            if !*reported {
                *reported = true;
                if let Some(cb) = on_contention.take() {
                    cb();
                }
            }
            os_lock(handle, base_flags)
        }
        Err(err) => Err(err),
    }
}

/// Holds the exclusive namespace lock until dropped.
#[derive(Debug)]
pub struct NamespaceLock {
    handle: HANDLE,
}

// SAFETY: `LockFileEx` locks belong to the process's file handle (not a single
// OS thread), and our in-process coordinator synchronizes drop safely.
unsafe impl Send for NamespaceLock {}

/// Holds a shared namespace lock until dropped. Multiple shared holders run
/// concurrently across threads and processes, blocking only exclusive holders.
#[derive(Debug)]
pub struct SharedNamespaceLock {
    handle: HANDLE,
}

// SAFETY: Same as `NamespaceLock`.
unsafe impl Send for SharedNamespaceLock {}

/// Acquire the exclusive namespace lock, calling `on_contention` once if
/// another thread or process makes this call wait.
pub fn acquire(on_contention: impl FnOnce()) -> io::Result<NamespaceLock> {
    let handle = lock_handle()?;
    let coord = coordinator();
    let mut on_contention = Some(on_contention);
    let mut reported = false;

    let mut state = coord
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    state.waiting_writers += 1;
    while state.writer || state.readers > 0 || state.acquiring_os_shared {
        if !reported {
            reported = true;
            drop(state);
            if let Some(cb) = on_contention.take() {
                cb();
            }
            state = coord
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            continue;
        }
        state = coord
            .cvar
            .wait(state)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
    }
    state.waiting_writers -= 1;
    state.writer = true;
    drop(state);

    if let Err(err) = os_acquire(handle, true, &mut reported, &mut on_contention) {
        let mut state = coord
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.writer = false;
        coord.cvar.notify_all();
        return Err(err);
    }

    Ok(NamespaceLock { handle })
}

/// Acquire a shared namespace lock, calling `on_contention` once if an
/// exclusive holder makes this call wait.
pub fn acquire_shared(on_contention: impl FnOnce()) -> io::Result<SharedNamespaceLock> {
    let handle = lock_handle()?;
    let coord = coordinator();
    let mut on_contention = Some(on_contention);
    let mut reported = false;

    let mut state = coord
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    loop {
        if state.writer || state.waiting_writers > 0 || state.acquiring_os_shared {
            if !reported && (state.writer || state.waiting_writers > 0) {
                reported = true;
                drop(state);
                if let Some(cb) = on_contention.take() {
                    cb();
                }
                state = coord
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                continue;
            }
            state = coord
                .cvar
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            continue;
        }
        if state.readers > 0 {
            state.readers += 1;
            return Ok(SharedNamespaceLock { handle });
        }
        state.acquiring_os_shared = true;
        drop(state);

        let acquired = os_acquire(handle, false, &mut reported, &mut on_contention);
        let mut state = coord
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.acquiring_os_shared = false;
        match acquired {
            Ok(()) => {
                state.readers = 1;
                coord.cvar.notify_all();
                return Ok(SharedNamespaceLock { handle });
            }
            Err(err) => {
                coord.cvar.notify_all();
                return Err(err);
            }
        }
    }
}

impl Drop for NamespaceLock {
    fn drop(&mut self) {
        os_unlock(self.handle);
        let coord = coordinator();
        let mut state = coord
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.writer = false;
        coord.cvar.notify_all();
    }
}

impl Drop for SharedNamespaceLock {
    fn drop(&mut self) {
        let coord = coordinator();
        let mut state = coord
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.readers = state.readers.saturating_sub(1);
        if state.readers == 0 {
            os_unlock(self.handle);
            coord.cvar.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    /// A second exclusive holder waits for the first and reports contention.
    #[test]
    fn a_second_acquirer_waits_and_reports_contention() {
        let first = super::acquire(|| {}).expect("first acquire");
        let (tx, rx) = mpsc::channel();
        let waiter = std::thread::spawn(move || {
            let contention = tx.clone();
            let lock = super::acquire(move || contention.send("contended").expect("send"))
                .expect("second acquire");
            tx.send("acquired").expect("send");
            drop(lock);
        });
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(30))
                .expect("contention"),
            "contended"
        );
        drop(first);
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(30)).expect("acquired"),
            "acquired"
        );
        waiter.join().expect("waiter");
    }

    /// Multiple shared holders acquire concurrently without blocking or contention.
    #[test]
    fn shared_acquirers_run_concurrently_without_contention() {
        let first = super::acquire_shared(|| {}).expect("first shared");
        let second = super::acquire_shared(|| panic!("second shared must not contend"))
            .expect("second shared");
        let (tx, rx) = mpsc::channel();
        let waiter = std::thread::spawn(move || {
            let contention = tx.clone();
            let lock = super::acquire(move || contention.send("contended").expect("send"))
                .expect("exclusive after shared");
            tx.send("acquired").expect("send");
            drop(lock);
        });
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(30))
                .expect("exclusive must contend on active shared holders"),
            "contended"
        );
        drop(first);
        drop(second);
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(30)).expect("acquired"),
            "acquired"
        );
        waiter.join().expect("waiter");
    }
}
