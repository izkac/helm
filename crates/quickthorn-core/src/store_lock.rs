//! Persistent cooperating-process lock shared by favorites and suggestions.
//!
//! The lock file stays on disk. The operating system releases the lock when
//! the holding process dies, so a crashed writer cannot block the next one.
//! Callers pass `now` and `park` so a test can step a clock instead of
//! sleeping for the whole wait. Favorites pass [`Instant::now`] and
//! [`std::thread::sleep`]; suggestions pass their injected clock.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

/// Pause between lock attempts. Favorites already waited in 10 ms slices.
pub(crate) const LOCK_POLL_SLICE: Duration = Duration::from_millis(10);

#[derive(Debug)]
pub(crate) enum StoreLockError {
    Busy,
    Io { path: String, message: String },
}

/// Take `path`, waiting until `wait` has elapsed on `now`.
///
/// The file is created if needed and never removed. `truncate` stays false
/// so a second opener does not clear a lock file another process holds.
pub(crate) fn acquire_store_lock(
    path: &Path,
    wait: Duration,
    mut now: impl FnMut() -> Instant,
    mut park: impl FnMut(Duration),
) -> Result<File, StoreLockError> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|error| io_error(path, error))?;
    let started = now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) => {}
            Err(std::fs::TryLockError::Error(error)) => return Err(io_error(path, error)),
        }
        if now().saturating_duration_since(started) >= wait {
            return Err(StoreLockError::Busy);
        }
        park(LOCK_POLL_SLICE);
    }
}

fn io_error(path: &Path, error: io::Error) -> StoreLockError {
    StoreLockError::Io {
        path: path.display().to_string(),
        message: error.to_string(),
    }
}
