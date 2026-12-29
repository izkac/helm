use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use quickthorn_api::{FindCriteriaProblem, FindGitIgnoreCoverage};
use quickthorn_vfs::{ListingStream, VPath, VfsError, VfsProvider};

use crate::{CoreError, Result};

pub(crate) trait GitIgnoreBackend: Send + Sync {
    fn installed(&self) -> bool;
    fn discover(&self, directory: &Path, cancel: &AtomicBool) -> io::Result<Option<PathBuf>>;
    fn open(&self, root: &Path) -> io::Result<Box<dyn GitIgnoreSession>>;
}

pub(crate) trait GitIgnoreSession: Send {
    fn check(&mut self, paths: &[&Path], cancel: &AtomicBool) -> io::Result<Vec<bool>>;
}

pub(crate) struct SystemGit;

impl GitIgnoreBackend for SystemGit {
    fn installed(&self) -> bool {
        quickthorn_vcs::installed()
    }

    fn discover(&self, directory: &Path, cancel: &AtomicBool) -> io::Result<Option<PathBuf>> {
        quickthorn_vcs::discover_optional(directory, cancel)
    }

    fn open(&self, root: &Path) -> io::Result<Box<dyn GitIgnoreSession>> {
        Ok(Box::new(quickthorn_vcs::IgnoreQuery::open(root)?))
    }
}

impl GitIgnoreSession for quickthorn_vcs::IgnoreQuery {
    fn check(&mut self, paths: &[&Path], cancel: &AtomicBool) -> io::Result<Vec<bool>> {
        Self::check(self, paths, cancel)
    }
}

pub(crate) fn require_git(enabled: bool, backend: &dyn GitIgnoreBackend) -> Result<()> {
    let (problem, reason) = if !enabled {
        (
            FindCriteriaProblem::GitDisabled,
            "Enable Git integration to skip Git-ignored entries.",
        )
    } else if !backend.installed() {
        (
            FindCriteriaProblem::GitNotInstalled,
            "Install Git and make it available on PATH to skip Git-ignored entries.",
        )
    } else {
        return Ok(());
    };
    Err(CoreError::InvalidFindCriteria {
        field: "skip_git_ignored".into(),
        problem,
        reason: reason.into(),
    })
}

type WorktreeSession = std::result::Result<Box<dyn GitIgnoreSession>, String>;

pub(super) struct GitIgnoreSearch {
    backend: Arc<dyn GitIgnoreBackend>,
    sessions: Mutex<HashMap<PathBuf, WorktreeSession>>,
}

pub(super) enum GitDirectory {
    Active {
        worktree: PathBuf,
        relative: PathBuf,
    },
    Inactive(FindGitIgnoreCoverage),
}

impl GitIgnoreSearch {
    pub(super) fn new(backend: Arc<dyn GitIgnoreBackend>) -> Self {
        Self {
            backend,
            sessions: Mutex::default(),
        }
    }

    pub(super) fn directory(
        &self,
        vfs: &dyn VfsProvider,
        path: &VPath,
        expected: Option<&Path>,
        submitted_root: bool,
        cancel: &AtomicBool,
    ) -> io::Result<GitDirectory> {
        if !submitted_root && expected.is_none() {
            return Ok(GitDirectory::Inactive(
                FindGitIgnoreCoverage::OutsideWorktree,
            ));
        }
        let native = match vfs.to_os_path(path) {
            Ok(native) => native.canonicalize()?,
            Err(VfsError::Unsupported { .. }) => {
                return Ok(GitDirectory::Inactive(FindGitIgnoreCoverage::NonLocal));
            }
            Err(error) => return Err(io::Error::other(error)),
        };
        let worktree = match expected {
            Some(root)
                if native.starts_with(root)
                    && (native == root || !native.join(".git").try_exists()?) =>
            {
                Some(root.to_path_buf())
            }
            // Explicit roots, nested Git repositories and submodules can
            // each have their own rules and index.
            _ => self.backend.discover(&native, cancel)?,
        };
        let Some(worktree) = worktree else {
            return Ok(GitDirectory::Inactive(
                FindGitIgnoreCoverage::OutsideWorktree,
            ));
        };
        let relative = native
            .strip_prefix(&worktree)
            .map_err(io::Error::other)?
            .to_path_buf();
        Ok(GitDirectory::Active { worktree, relative })
    }

    pub(super) fn check(
        &self,
        worktree: &Path,
        paths: &[&Path],
        cancel: &AtomicBool,
    ) -> io::Result<Vec<bool>> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        if cancel.load(Ordering::Acquire) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let session = sessions.entry(worktree.to_path_buf()).or_insert_with(|| {
            self.backend
                .open(worktree)
                .map_err(|error| error.to_string())
        });
        let decisions = session
            .as_mut()
            .map_err(|reason| io::Error::other(reason.clone()))?
            .check(paths, cancel)
            .and_then(|decisions| {
                if decisions.len() != paths.len() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Git ignore results do not match the batch",
                    ));
                }
                Ok(decisions)
            });
        if let Err(error) = &decisions {
            *session = Err(error.to_string());
        }
        decisions
    }

    pub(super) fn filter_listing(
        &self,
        worktree: &Path,
        relative: &Path,
        mut listing: ListingStream,
        cancel: &AtomicBool,
    ) -> io::Result<(ListingStream, u64)> {
        const BATCH_SIZE: usize = 256;
        let mut visible = Vec::new();
        let mut skipped = 0u64;
        let mut batch_entries = Vec::with_capacity(BATCH_SIZE);
        let mut batch_children = Vec::with_capacity(BATCH_SIZE);

        loop {
            batch_entries.clear();
            batch_children.clear();
            for item in listing.by_ref() {
                if cancel.load(Ordering::Acquire) {
                    break;
                }
                if let Ok(entry) = &item {
                    batch_children.push(relative.join(entry.name.as_os_str()));
                }
                batch_entries.push(item);
                if batch_entries.len() >= BATCH_SIZE {
                    break;
                }
            }
            if batch_entries.is_empty() {
                break;
            }
            let paths: Vec<&Path> = batch_children.iter().map(PathBuf::as_path).collect();
            let decisions = self.check(worktree, &paths, cancel)?;
            let mut decisions = decisions.into_iter();
            for entry in batch_entries.drain(..) {
                if entry.is_err() {
                    visible.push(entry);
                } else if decisions.next() == Some(true) {
                    skipped += 1;
                } else {
                    visible.push(entry);
                }
            }
            if cancel.load(Ordering::Acquire) {
                break;
            }
        }
        Ok((ListingStream::from_results(visible), skipped))
    }
}
