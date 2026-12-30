//! Folders that look untouched for a while.
use std::path::Path;
use std::time::{Duration, SystemTime};

/// Set the modification time of everything in `folder` to an hour ago.
///
/// On Linux and macOS a managed folder counts as in use while it changed in the
/// last 15 minutes. Windows checks for open files instead and needs no old times.
pub fn age_folder(folder: &Path) -> std::io::Result<()> {
    if cfg!(windows) {
        return Ok(());
    }
    if folder.is_dir() {
        for entry in std::fs::read_dir(folder)? {
            age_folder(&entry?.path())?;
        }
    }
    std::fs::File::open(folder)?.set_modified(SystemTime::now() - Duration::from_secs(3600))
}
