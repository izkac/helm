//! A directory cursor for read-only size estimates. Never use a measurement as deletion evidence.
use quickthorn_platform::{cleanup_walk, fs_no_follow};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub(super) struct Measurement {
    stack: Vec<PathBuf>,
    entries: Option<fs::ReadDir>,
    bytes: u64,
}

impl Measurement {
    pub fn new(path: &Path) -> Self {
        Self {
            stack: vec![path.to_owned()],
            entries: None,
            bytes: 0,
        }
    }

    /// The caller can resume the same iterator without recounting any entries.
    pub fn advance(
        &mut self,
        remaining: &mut u64,
        mut cancelled: impl FnMut() -> bool,
    ) -> io::Result<Option<u64>> {
        loop {
            if cancelled() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            if self.entries.is_none() {
                let Some(dir) = self.stack.pop() else {
                    return Ok(Some(self.bytes));
                };
                let (meta, link) = fs_no_follow::metadata(&dir)?;
                if link || !meta.is_dir() {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                self.entries = Some(fs::read_dir(dir)?);
            }
            if *remaining == 0 {
                return Ok(None);
            }
            let Some(entry) = self.entries.as_mut().and_then(Iterator::next) else {
                self.entries = None;
                continue;
            };
            *remaining -= 1;
            let path = entry?.path();
            let (meta, link) = fs_no_follow::metadata(&path)?;
            if link {
                continue;
            }
            if meta.is_dir() {
                let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
                if cleanup_walk::same_mount(parent, &path)? {
                    self.stack.push(path);
                }
            } else if meta.is_file() {
                self.bytes = self.bytes.saturating_add(meta.len());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cursor_resumes_after_cancellation_without_recounting() {
        let root = tempfile::tempdir().unwrap();
        for n in 0..5 {
            fs::write(root.path().join(n.to_string()), b"abc").unwrap();
        }
        let mut cursor = Measurement::new(root.path());
        assert_eq!(cursor.advance(&mut 2, || false).unwrap(), None);
        assert_eq!(
            cursor.advance(&mut 2, || true).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        let mut left = 10;
        assert_eq!(cursor.advance(&mut left, || false).unwrap(), Some(15));
        assert_eq!(left, 7);
    }
}
