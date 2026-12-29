//! Publish a complete store through a unique, synced sibling. Callers serialize writers.
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

pub(crate) fn write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    write_admitted(path, bytes, || true)
}

/// Admission is checked after syncing the sibling, immediately before replacement.
pub(crate) fn write_admitted(
    path: &Path,
    bytes: &[u8],
    admit: impl FnOnce() -> bool,
) -> std::io::Result<()> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = temporary_path(path);
    publish_admitted(path, &temporary, bytes, admit)
}

#[cfg(test)]
fn publish(path: &Path, temporary: &Path, bytes: &[u8]) -> std::io::Result<()> {
    publish_admitted(path, temporary, bytes, || true)
}

fn publish_admitted(
    path: &Path,
    temporary: &Path,
    bytes: &[u8],
    admit: impl FnOnce() -> bool,
) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temporary)?;
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        if !admit() {
            return Err(std::io::Error::from(std::io::ErrorKind::Interrupted));
        }
        std::fs::rename(temporary, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    result
}

fn temporary_path(path: &Path) -> PathBuf {
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let mut name = path
        .file_name()
        .map_or_else(Default::default, |name| name.to_os_string());
    name.push(format!(".{}-{sequence}.tmp", std::process::id()));
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    #[test]
    fn failed_atomic_replace_preserves_target_and_removes_its_temporary() {
        let dir = tempfile::tempdir().expect("directory");
        let target = dir.path().join("blocked.toml");
        std::fs::create_dir(&target).expect("block rename with a directory");
        let kept = target.join("kept.txt");
        std::fs::write(&kept, b"original").expect("original data");
        assert!(super::write(&target, b"replacement").is_err());
        assert_eq!(std::fs::read(&kept).expect("original remains"), b"original");
        assert_eq!(std::fs::read_dir(dir.path()).expect("siblings").count(), 1);
    }

    #[test]
    fn occupied_temporary_is_never_removed_when_exclusive_creation_fails() {
        let dir = tempfile::tempdir().expect("directory");
        let target = dir.path().join("store.toml");
        let temporary = dir.path().join("occupied.tmp");
        std::fs::write(&target, b"original").expect("prior store");
        std::fs::write(&temporary, b"another writer").expect("occupied sibling");
        assert!(super::publish(&target, &temporary, b"replacement").is_err());
        assert_eq!(std::fs::read(&target).expect("store remains"), b"original");
        assert_eq!(
            std::fs::read(&temporary).expect("unowned temporary remains"),
            b"another writer"
        );
    }
}
