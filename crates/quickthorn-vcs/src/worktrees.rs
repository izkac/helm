//! Git worktree listing (`git worktree list --porcelain -z`) and sibling
//! relative-folder resolution.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use crate::index::{GitRunner, SystemGitRunner};

/// One worktree entry returned by `git worktree list --porcelain -z`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeEntry {
    pub path: PathBuf,
    pub head: Option<String>,
    /// Short branch name (`refs/heads/` stripped), or `None` when detached/bare.
    pub branch: Option<String>,
    pub detached: bool,
    pub bare: bool,
    pub is_main: bool,
    /// `Some("")` when locked without a reason, `Some(reason)` with a reason.
    pub locked: Option<String>,
    /// `Some("")` when prunable without a reason, `Some(reason)` with a reason.
    pub prunable: Option<String>,
    /// True when the worktree path no longer exists on disk.
    pub missing: bool,
}

impl WorktreeEntry {
    /// Whether Quickthorn can open this worktree as a browsable folder.
    pub fn can_open(&self) -> bool {
        !self.missing && !self.bare
    }
}

/// Resolved destination when opening a sibling worktree from an active folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiblingTarget {
    pub worktree_root: PathBuf,
    pub path: PathBuf,
    pub relative_folder: PathBuf,
    pub fell_back_to_root: bool,
}

/// Why a worktree could not be opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeOpenError {
    Missing(PathBuf),
    Bare(PathBuf),
    OutsideSourceWorktree {
        source_root: PathBuf,
        current_dir: PathBuf,
    },
}

impl fmt::Display for WorktreeOpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(path) => write!(
                f,
                "Worktree path is missing and cannot be opened: {}",
                path.display()
            ),
            Self::Bare(path) => write!(
                f,
                "Bare worktree has no working directory and cannot be opened: {}",
                path.display()
            ),
            Self::OutsideSourceWorktree {
                source_root,
                current_dir,
            } => write!(
                f,
                "Active folder {} is outside worktree {}",
                current_dir.display(),
                source_root.display()
            ),
        }
    }
}

impl std::error::Error for WorktreeOpenError {}

#[derive(Default)]
struct StanzaBuilder {
    path: Option<PathBuf>,
    head: Option<String>,
    branch: Option<String>,
    detached: bool,
    bare: bool,
    locked: Option<String>,
    prunable: Option<String>,
}

impl StanzaBuilder {
    fn apply_record(&mut self, record: &[u8]) -> io::Result<()> {
        if let Some(raw_path) = record.strip_prefix(b"worktree ") {
            self.path = Some(crate::path(raw_path)?);
            return Ok(());
        }
        let text = String::from_utf8_lossy(record);
        if let Some(oid) = text.strip_prefix("HEAD ") {
            let trimmed = oid.trim();
            if !trimmed.is_empty() {
                self.head = Some(trimmed.to_owned());
            }
        } else if let Some(branch) = text.strip_prefix("branch ") {
            let clean = branch
                .strip_prefix("refs/heads/")
                .unwrap_or(branch)
                .to_owned();
            self.branch = Some(clean);
        } else if text == "detached" {
            self.detached = true;
        } else if text == "bare" {
            self.bare = true;
        } else if text == "locked" {
            self.locked = Some(String::new());
        } else if let Some(reason) = text.strip_prefix("locked ") {
            self.locked = Some(reason.to_owned());
        } else if text == "prunable" {
            self.prunable = Some(String::new());
        } else if let Some(reason) = text.strip_prefix("prunable ") {
            self.prunable = Some(reason.to_owned());
        }
        Ok(())
    }

    fn finish(self, is_main: bool, exists_dir: &impl Fn(&Path) -> bool) -> Option<WorktreeEntry> {
        let path = self.path?;
        let missing = !exists_dir(&path);
        Some(WorktreeEntry {
            path,
            head: self.head,
            branch: self.branch,
            detached: self.detached,
            bare: self.bare,
            is_main,
            locked: self.locked,
            prunable: self.prunable,
            missing,
        })
    }
}

/// Parse `git worktree list --porcelain -z` output.
pub fn parse_porcelain_z(
    output: &[u8],
    exists_dir: impl Fn(&Path) -> bool,
) -> io::Result<Vec<WorktreeEntry>> {
    let mut entries = Vec::new();
    let mut current = StanzaBuilder::default();
    let trimmed = output.strip_suffix(&[0]).unwrap_or(output);

    for record in trimmed.split(|&byte| byte == 0) {
        if record.is_empty() {
            if let Some(entry) =
                std::mem::take(&mut current).finish(entries.is_empty(), &exists_dir)
            {
                entries.push(entry);
            }
            continue;
        }
        if record.starts_with(b"worktree ") && current.path.is_some() {
            if let Some(entry) =
                std::mem::take(&mut current).finish(entries.is_empty(), &exists_dir)
            {
                entries.push(entry);
            }
        }
        current.apply_record(record)?;
    }

    if let Some(entry) = current.finish(entries.is_empty(), &exists_dir) {
        entries.push(entry);
    }

    Ok(entries)
}

/// List all worktrees of the repository containing `root`.
pub fn list_worktrees(root: &Path, cancel: &AtomicBool) -> io::Result<Vec<WorktreeEntry>> {
    list_worktrees_with_runner(&SystemGitRunner, root, Path::is_dir, cancel)
}

/// List all worktrees through an injected [`GitRunner`] and directory probe.
pub fn list_worktrees_with_runner(
    runner: &dyn GitRunner,
    root: &Path,
    exists_dir: impl Fn(&Path) -> bool,
    cancel: &AtomicBool,
) -> io::Result<Vec<WorktreeEntry>> {
    let out = runner.run(
        root,
        &["worktree", "list", "--porcelain", "-z"],
        None,
        cancel,
    )?;
    parse_porcelain_z(&out, exists_dir)
}

fn relative_inside_root(source_root: &Path, current_dir: &Path) -> Option<PathBuf> {
    if let Ok(rel) = current_dir.strip_prefix(source_root) {
        return Some(rel.to_path_buf());
    }
    let canon_root = std::fs::canonicalize(source_root).ok()?;
    let canon_dir = std::fs::canonicalize(current_dir).ok()?;
    canon_dir
        .strip_prefix(&canon_root)
        .ok()
        .map(Path::to_path_buf)
}

/// Resolve the same relative folder in `target`, falling back to `target.path`
/// when that folder does not exist there.
pub fn resolve_sibling_folder(
    source_root: &Path,
    current_dir: &Path,
    target: &WorktreeEntry,
    exists_dir: impl Fn(&Path) -> bool,
) -> Result<SiblingTarget, WorktreeOpenError> {
    if target.missing || !exists_dir(&target.path) {
        return Err(WorktreeOpenError::Missing(target.path.clone()));
    }
    if target.bare {
        return Err(WorktreeOpenError::Bare(target.path.clone()));
    }
    let relative = relative_inside_root(source_root, current_dir).ok_or_else(|| {
        WorktreeOpenError::OutsideSourceWorktree {
            source_root: source_root.to_path_buf(),
            current_dir: current_dir.to_path_buf(),
        }
    })?;
    if relative.as_os_str().is_empty() {
        return Ok(SiblingTarget {
            worktree_root: target.path.clone(),
            path: target.path.clone(),
            relative_folder: relative,
            fell_back_to_root: false,
        });
    }
    let candidate = target.path.join(&relative);
    if exists_dir(&candidate) {
        Ok(SiblingTarget {
            worktree_root: target.path.clone(),
            path: candidate,
            relative_folder: relative,
            fell_back_to_root: false,
        })
    } else {
        Ok(SiblingTarget {
            worktree_root: target.path.clone(),
            path: target.path.clone(),
            relative_folder: relative,
            fell_back_to_root: true,
        })
    }
}

#[cfg(test)]
#[path = "worktrees_tests.rs"]
mod tests;
