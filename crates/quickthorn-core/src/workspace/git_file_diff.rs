//! Staged/unstaged Git diffs of one file, in Quick View and in the full
//! comparison (`git-quick-view-diff`). Git versions are read on the diff
//! worker into a temporary folder owned by that comparison.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use quickthorn_api::{ApiError, GitDiffKind, QuickViewGitDiff};
use quickthorn_vcs::file::{read_blob, Blob, Revision, MAX_BLOB_BYTES};
use quickthorn_vfs::{LocalProvider, VPath, VfsError, VfsProvider};

use super::Workspace;
use crate::diff::{DiffSession, Input, Prepare, TextOptions, MAX_TEXT_BYTES};
use crate::{CoreError, Result};

/// One changed file in a known worktree, as the status scan reported it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GitTarget {
    pub root: PathBuf,
    pub path: PathBuf,
    pub original: Option<PathBuf>,
    pub markers: [u8; 2],
    pub conflict: bool,
}

impl GitTarget {
    /// Diffs this change offers: a staged edit, an unstaged edit, or both.
    pub fn kinds(&self) -> Vec<GitDiffKind> {
        if self.conflict {
            return Vec::new();
        }
        let mut kinds = Vec::new();
        if !matches!(self.markers[0], b'.' | b'?' | b'!') {
            kinds.push(GitDiffKind::Staged);
        }
        if self.markers[1] != b'.' && self.markers != *b"!!" {
            kinds.push(GitDiffKind::Unstaged);
        }
        kinds
    }
}

/// Where one side of a Git comparison comes from.
#[derive(Clone)]
pub(crate) enum Side {
    /// A stored version, read into the comparison's temporary folder.
    Blob {
        revision: Rev,
        path: PathBuf,
        caption: &'static str,
    },
    /// The working-tree file itself.
    Disk(PathBuf),
    Empty,
}

#[derive(Clone)]
pub(crate) enum Rev {
    Head,
    Index,
    Commit(String),
}

impl Rev {
    fn revision(&self) -> Revision<'_> {
        match self {
            Self::Head => Revision::Head,
            Self::Index => Revision::Index,
            Self::Commit(oid) => Revision::Commit(oid),
        }
    }
}

/// A comparison of two Git sides of one file, with captions.
#[derive(Clone)]
pub(crate) struct GitComparison {
    pub root: PathBuf,
    pub sides: [Side; 2],
    pub labels: [String; 2],
}

fn shown(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

impl GitComparison {
    pub fn change(target: &GitTarget, kind: GitDiffKind) -> Self {
        let path = target.path.clone();
        let name = shown(&path);
        let (sides, labels) = match kind {
            GitDiffKind::Staged => {
                let head_path = target.original.clone().unwrap_or_else(|| path.clone());
                let left = if target.markers[0] == b'A' {
                    (Side::Empty, "HEAD: not in HEAD (new file)".to_owned())
                } else {
                    (
                        Side::Blob {
                            revision: Rev::Head,
                            path: head_path.clone(),
                            caption: "HEAD",
                        },
                        format!("HEAD: {}", shown(&head_path)),
                    )
                };
                let right = if target.markers[0] == b'D' {
                    (Side::Empty, "Staged: deleted".to_owned())
                } else {
                    (
                        Side::Blob {
                            revision: Rev::Index,
                            path: path.clone(),
                            caption: "staged",
                        },
                        format!("Staged: {name}"),
                    )
                };
                ([left.0, right.0], [left.1, right.1])
            }
            GitDiffKind::Unstaged => {
                let left = if target.markers == *b"??" {
                    (
                        Side::Empty,
                        "Staged: not in the index (untracked)".to_owned(),
                    )
                } else {
                    (
                        Side::Blob {
                            revision: Rev::Index,
                            path: path.clone(),
                            caption: "staged",
                        },
                        format!("Staged: {name}"),
                    )
                };
                let right = if target.markers[1] == b'D' {
                    (Side::Empty, "On disk: deleted".to_owned())
                } else {
                    (Side::Disk(path.clone()), format!("On disk: {name}"))
                };
                ([left.0, right.0], [left.1, right.1])
            }
        };
        Self {
            root: target.root.clone(),
            sides,
            labels,
        }
    }

    /// A listed commit's version against its first parent's.
    pub fn commit(root: &Path, commit: &quickthorn_vcs::file::HistoryCommit) -> Self {
        let short = |oid: &str| oid.chars().take(8).collect::<String>();
        let (left, left_label) = match &commit.parent {
            Some(parent) => (
                Side::Blob {
                    revision: Rev::Commit(parent.clone()),
                    path: commit.parent_path.clone(),
                    caption: "parent",
                },
                format!("{}: {}", short(parent), shown(&commit.parent_path)),
            ),
            None => (Side::Empty, "No parent (first commit)".to_owned()),
        };
        Self {
            root: root.to_owned(),
            sides: [
                left,
                Side::Blob {
                    revision: Rev::Commit(commit.oid.clone()),
                    path: commit.path.clone(),
                    caption: "commit",
                },
            ],
            labels: [
                left_label,
                format!("{}: {}", short(&commit.oid), shown(&commit.path)),
            ],
        }
    }

    /// Diff inputs plus the worker step that writes the stored versions.
    pub fn inputs(&self, cap: u64) -> Result<([Input; 2], Prepare)> {
        let temp = TempDir::new()?;
        let provider: Arc<dyn VfsProvider + Send + Sync> =
            Arc::new(LocalProvider::new(temp.path.clone()));
        let disk: Arc<dyn VfsProvider + Send + Sync> =
            Arc::new(LocalProvider::new(self.root.clone()));
        let display = |path: &Path| {
            VPath::from_os_path(&self.root.join(path)).unwrap_or_else(|_| VPath::root())
        };
        let mut writes = Vec::new();
        let mut input = |name: &'static str, side: &Side| match side {
            Side::Disk(path) => Input {
                absolute: display(path),
                relative: relative(path),
                provider: Arc::clone(&disk),
            },
            Side::Blob { path, .. } => {
                writes.push((name, side.clone()));
                Input {
                    absolute: display(path),
                    relative: relative(Path::new(name)),
                    provider: Arc::clone(&provider),
                }
            }
            Side::Empty => {
                writes.push((name, Side::Empty));
                Input {
                    absolute: VPath::root(),
                    relative: relative(Path::new(name)),
                    provider: Arc::clone(&provider),
                }
            }
        };
        let pair = [
            input("left", &self.sides[0]),
            input("right", &self.sides[1]),
        ];
        let root = self.root.clone();
        let prepare: Prepare = Box::new(move |cancel: &AtomicBool| {
            for (name, side) in writes {
                let bytes = match side {
                    Side::Empty => Vec::new(),
                    Side::Blob {
                        revision,
                        path,
                        caption,
                    } => match read_blob(&root, &path, revision.revision(), cap, cancel) {
                        Ok(Blob::Bytes(bytes)) => bytes,
                        Ok(Blob::Missing) => Vec::new(),
                        Ok(Blob::TooLarge { size }) => {
                            return Err(failure(format!(
                                "The {caption} version is {} MiB, above the {} MiB limit for \
                                 Git versions, so it was not compared.",
                                size.div_ceil(1 << 20),
                                cap >> 20
                            )))
                        }
                        Err(error) => return Err(failure(error.to_string())),
                    },
                    Side::Disk(_) => continue,
                };
                std::fs::write(temp.path.join(name), bytes)
                    .map_err(|error| failure(error.to_string()))?;
            }
            Ok(Box::new(temp) as Box<dyn Send>)
        });
        Ok((pair, prepare))
    }
}

fn relative(path: &Path) -> VPath {
    let mut vpath = VPath::root();
    for part in path.iter() {
        vpath.push(quickthorn_vfs::VfsName::from(
            part.to_string_lossy().as_ref(),
        ));
    }
    vpath
}

fn failure(reason: String) -> ApiError {
    ApiError::from(CoreError::Vfs(VfsError::Other { message: reason }))
}

/// A temporary folder removed when the comparison that owns it ends.
pub(crate) struct TempDir {
    pub path: PathBuf,
}

impl TempDir {
    pub fn new() -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "quickthorn-git-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).map_err(|error| git_refused(error.to_string()))?;
        Ok(Self { path })
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

pub(crate) fn git_refused(message: impl Into<String>) -> CoreError {
    CoreError::InvalidArguments {
        id: "git.diff".into(),
        message: message.into(),
    }
}

/// Quick View's Git diff mode and the comparison it shows.
#[derive(Default)]
pub(super) struct QuickGitDiff {
    kind: Option<GitDiffKind>,
    shown: Option<(GitTarget, GitDiffKind, DiffSession)>,
}

impl QuickGitDiff {
    /// Cursor moved or the preview closed: stop the running comparison.
    pub(super) fn clear(&mut self) {
        // Dropping the session cancels its worker without waiting for it.
        self.shown = None;
    }
}

impl Workspace {
    pub(crate) fn set_quick_view_git_diff(&mut self, kind: Option<GitDiffKind>) -> Result<()> {
        if kind.is_some() && !self.git_enabled() {
            return Err(git_refused("Git integration is disabled"));
        }
        self.quick_git.kind = kind;
        self.quick_git.clear();
        Ok(())
    }

    /// `git.quick_view_diff`: the file, then each diff the cursor file
    /// offers, then the file again.
    pub(crate) fn cycle_quick_view_git_diff(&mut self) -> Result<()> {
        if !self.git_enabled() {
            return Err(git_refused("Git integration is disabled"));
        }
        let available = self
            .cursor_git_target()
            .map(|target| target.kinds())
            .unwrap_or_default();
        if available.is_empty() {
            return Err(git_refused(
                "The file under the cursor has no Git changes to compare.",
            ));
        }
        let shown = self
            .quick_git
            .kind
            .and_then(|kind| available.iter().position(|offered| *offered == kind));
        let next = match shown {
            None => available.first().copied(),
            Some(at) => available.get(at + 1).copied(),
        };
        self.set_quick_view_git_diff(next)
    }

    pub(crate) fn quick_view_git_diff(&mut self, offset: u64, len: u32) -> QuickViewGitDiff {
        // Reading the setting first lets a Git switched off in settings.toml
        // forget the choice before it is echoed.
        let enabled = self.git_enabled();
        let kind = self.quick_git.kind;
        let mut answer = QuickViewGitDiff {
            kind,
            available: Vec::new(),
            window: None,
        };
        if !self.quick_view_enabled || !enabled {
            self.quick_git.clear();
            return answer;
        }
        let Some(target) = self.cursor_git_target() else {
            self.quick_git.clear();
            return answer;
        };
        answer.available = target.kinds();
        let Some(kind) = kind.filter(|kind| answer.available.contains(kind)) else {
            self.quick_git.clear();
            return answer;
        };
        let current = self
            .quick_git
            .shown
            .as_ref()
            .is_some_and(|(shown, shown_kind, _)| *shown == target && *shown_kind == kind);
        if !current {
            self.quick_git.clear();
            let comparison = GitComparison::change(&target, kind);
            let session = self.diff_session_id.wrapping_add(1);
            match self.start_git_session(
                session,
                &comparison,
                TextOptions::default(),
                MAX_TEXT_BYTES,
            ) {
                Ok(started) => {
                    self.diff_session_id = session;
                    self.quick_git.shown = Some((target, kind, started));
                }
                Err(_) => return answer,
            }
        }
        answer.window = self.quick_git.shown.as_ref().map(|(_, _, session)| {
            session.window(offset, len.min(quickthorn_api::MAX_DIFF_WINDOW_ROWS))
        });
        answer
    }

    /// The Git change under the active cursor, from the pane's status scan.
    /// Never starts Git: an unknown status reads as "no change yet".
    fn cursor_git_target(&self) -> Option<GitTarget> {
        if self.active_tab_in_find_mode() {
            return None;
        }
        let tab = self.column(self.active_side()).active().file().ok()?;
        let row = tab.cursor_row_within_epoch()?;
        if row.is_dir || row.is_parent {
            return None;
        }
        self.git_changes
            .markers
            .change_for(tab.id(), std::ffi::OsStr::new(&row.name))
    }

    pub(super) fn start_git_session(
        &self,
        session: u64,
        comparison: &GitComparison,
        options: TextOptions,
        text_limit: usize,
    ) -> Result<DiffSession> {
        let (pair, prepare) = comparison.inputs(MAX_BLOB_BYTES)?;
        DiffSession::start_prepared(
            session,
            pair,
            options,
            text_limit,
            self.global_event_sender(),
            Some(comparison.labels.clone()),
            Some(prepare),
        )
        .map_err(|error| git_refused(format!("Could not start comparison: {error}")))
    }

    /// Replace the full comparison with a Git one.
    /// `compare.files` with new options on a Git comparison: read the Git
    /// versions again rather than reusing the old session's paths.
    pub(super) fn restart_git_diff(
        &mut self,
        session: u64,
        args: &quickthorn_api::CompareFilesArgs,
    ) -> Option<Result<()>> {
        let (_, comparison) = self
            .git_diff_restart
            .as_ref()
            .filter(|(id, _)| *id == session)?;
        let comparison = comparison.clone();
        let limit = args
            .text_limit_bytes
            .map_or(MAX_TEXT_BYTES, |bytes| bytes as usize);
        if limit > MAX_TEXT_BYTES {
            return Some(Err(git_refused(
                "The text limit cannot exceed 32 MiB per file.",
            )));
        }
        Some(self.compare_git(
            comparison,
            TextOptions {
                ignore_whitespace: args.ignore_whitespace,
                ignore_case: args.ignore_case,
            },
            limit,
        ))
    }

    /// Git was turned off: stop every Git read of one file and forget the
    /// choices, so nothing runs Git until it is on again. The file of an
    /// open "view at commit" stays until that viewer closes, and a shown Git
    /// comparison stays known so re-running it is refused, not swapped for
    /// a compare of two files on disk.
    pub(super) fn forget_git_file_views(&mut self) {
        self.quick_git = QuickGitDiff::default();
        self.git_history.stop();
        self.git_blame = Default::default();
    }

    pub(super) fn compare_git(
        &mut self,
        comparison: GitComparison,
        options: TextOptions,
        text_limit: usize,
    ) -> Result<()> {
        if !self.git_enabled() {
            return Err(git_refused("Git integration is disabled"));
        }
        if self
            .retired_diff
            .as_ref()
            .is_some_and(|worker| !worker.is_finished())
        {
            return Err(git_refused(
                "A previous comparison is still stopping. Try again once its read returns.",
            ));
        }
        let session = self.diff_session_id.wrapping_add(1);
        let next = self.start_git_session(session, &comparison, options, text_limit)?;
        self.retired_diff = self.diff.replace(next).and_then(DiffSession::retire);
        self.diff_session_id = session;
        self.git_diff_restart = Some((session, comparison));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(["-c", "core.autocrlf=false", "-c", "commit.gpgsign=false"])
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    /// Spec "Oversized blob": the limit is reported and that side is not diffed.
    #[test]
    fn an_oversized_blob_reports_the_limit_instead_of_diffing() {
        let repo = tempfile::tempdir().unwrap();
        git(repo.path(), &["init", "-q", "--template="]);
        std::fs::write(repo.path().join("big.txt"), "0123456789\n").unwrap();
        git(repo.path(), &["add", "big.txt"]);
        git(repo.path(), &["commit", "-qm", "one"]);
        std::fs::write(repo.path().join("big.txt"), "changed\n").unwrap();
        git(repo.path(), &["add", "big.txt"]);
        let target = GitTarget {
            root: repo.path().to_owned(),
            path: PathBuf::from("big.txt"),
            original: None,
            markers: *b"M.",
            conflict: false,
        };
        let comparison = GitComparison::change(&target, GitDiffKind::Staged);

        let (_, prepare) = comparison.inputs(4).unwrap();
        let error = prepare(&AtomicBool::new(false)).err().unwrap();
        assert!(
            error.reason.contains("The HEAD version") && error.reason.contains("not compared"),
            "{}",
            error.reason
        );

        let (_, prepare) = comparison.inputs(MAX_BLOB_BYTES).unwrap();
        assert!(prepare(&AtomicBool::new(false)).is_ok());
    }
}
