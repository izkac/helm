//! File history and on-demand blame (`git-quick-view-diff`). Each runs on a
//! latest-request-wins worker, so a new request cancels the outstanding one
//! before it starts.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use quickthorn_api::{
    GitBlameAnswer, GitBlameLine, GitFileHistoryPage, GitHistoryCommit, VPathRepr,
    MAX_GIT_BLAME_LINES, MAX_GIT_HISTORY_ROWS,
};
use quickthorn_vcs::file::{BlameLine, HistoryCommit, HistoryPage, HISTORY_PAGE, MAX_BLOB_BYTES};
use quickthorn_vcs::latest::{Latest, Poll};
use quickthorn_vfs::{LocalProvider, VPath, VfsName};

use super::git_file_diff::{git_refused, GitComparison, TempDir};
use super::Workspace;
use crate::viewer::{ViewerOpenOptions, ViewerSession};
use crate::Result;

/// A file located in its worktree.
#[derive(Clone)]
struct Located {
    root: PathBuf,
    path: PathBuf,
}

fn slash_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Find the worktree of `file` (which may no longer exist on disk).
fn locate(file: &Path, cancel: &AtomicBool) -> io::Result<Located> {
    let (Some(parent), Some(name)) = (file.parent(), file.file_name()) else {
        return Err(io::Error::other("Pick a file inside a Git worktree."));
    };
    let root = quickthorn_vcs::discover(parent, cancel)?;
    let parent = std::fs::canonicalize(parent)?;
    let path = parent
        .join(name)
        .strip_prefix(&root)
        .map(Path::to_owned)
        .map_err(|_| io::Error::other("This file is outside its Git worktree."))?;
    Ok(Located { root, path })
}

enum Loaded {
    First(Located, HistoryPage),
    More(HistoryPage),
}

struct History {
    file: Located,
    start: Option<String>,
    commits: Vec<HistoryCommit>,
    has_more: bool,
    error: Option<String>,
}

#[derive(Default)]
pub(super) struct GitHistory {
    /// The history shown, once its first page arrived.
    shown: Option<History>,
    /// The first page failed.
    failed: Option<String>,
    opened: bool,
    generation: u64,
    loading: Latest<Loaded>,
    /// Keeps the file of the last "view at commit" alive for the viewer.
    viewed: Option<TempDir>,
}

/// A finished blame: the file, the requested line range and its lines.
type Blamed = (Located, u32, u32, Vec<BlameLine>);

#[derive(Default)]
pub(super) struct GitBlame {
    requested: bool,
    result: Option<std::result::Result<Blamed, String>>,
    running: Latest<Blamed>,
}

impl GitHistory {
    /// Cancel the running read and close the history; an open "view at
    /// commit" keeps its file.
    pub(super) fn stop(&mut self) {
        // Keep counting: a command echoing an older generation stays stale.
        *self = Self {
            viewed: self.viewed.take(),
            generation: self.generation,
            ..Self::default()
        };
    }

    pub(super) fn forget_viewed(&mut self) {
        self.viewed = None;
    }
}

impl Workspace {
    /// The OS path of `path`, or of the active cursor file.
    fn git_file_path(&self, path: Option<VPathRepr>) -> Result<PathBuf> {
        let path = match path {
            Some(path) => VPath::parse(path.as_str())?,
            None => self.cursor_path()?,
        };
        let (provider, relative) = self.mounts.resolve(&path)?;
        let file = provider.to_os_path(&relative)?;
        // `git log --follow` on a folder lists other files' commits. A file
        // missing on disk (deleted) still has a history.
        if std::fs::symlink_metadata(&file).is_ok_and(|meta| meta.is_dir()) {
            return Err(git_refused(
                "File history and blame need a file, not a folder.",
            ));
        }
        Ok(file)
    }

    pub(crate) fn open_git_file_history(&mut self, path: Option<VPathRepr>) -> Result<()> {
        if !self.git_enabled() {
            return Err(git_refused("Git integration is disabled"));
        }
        let file = self.git_file_path(path)?;
        let history = &mut self.git_history;
        history
            .loading
            .start(move |cancel: &AtomicBool| {
                let located = locate(&file, cancel)?;
                let page = quickthorn_vcs::file::history(
                    &located.root,
                    &located.path,
                    None,
                    0,
                    HISTORY_PAGE,
                    cancel,
                )?;
                Ok(Loaded::First(located, page))
            })
            .map_err(|error| git_refused(error.to_string()))?;
        history.shown = None;
        history.failed = None;
        history.opened = true;
        history.generation += 1;
        // Blame belongs to the file it was asked for.
        self.cancel_git_blame();
        Ok(())
    }

    pub(crate) fn load_more_git_file_history(&mut self) -> Result<()> {
        if !self.git_enabled() {
            return Err(git_refused("Git integration is disabled"));
        }
        self.settle_git_history();
        let history = &mut self.git_history;
        if history.loading.is_pending() {
            return Ok(());
        }
        let Some(shown) = history.shown.as_mut() else {
            return Err(git_refused("Open a file history first"));
        };
        if !shown.has_more {
            return Ok(());
        }
        let (file, start, offset) = (shown.file.clone(), shown.start.clone(), shown.commits.len());
        shown.error = None;
        history
            .loading
            .start(move |cancel: &AtomicBool| {
                quickthorn_vcs::file::history(
                    &file.root,
                    &file.path,
                    start.as_deref(),
                    offset,
                    HISTORY_PAGE,
                    cancel,
                )
                .map(Loaded::More)
            })
            .map_err(|error| git_refused(error.to_string()))
    }

    fn settle_git_history(&mut self) {
        let history = &mut self.git_history;
        let Poll::Done(result) = history.loading.poll() else {
            return;
        };
        match result {
            Ok(Loaded::First(file, page)) => {
                history.shown = Some(History {
                    file,
                    start: page.start,
                    commits: page.commits,
                    has_more: page.has_more,
                    error: None,
                });
            }
            Ok(Loaded::More(page)) => {
                if let Some(shown) = history.shown.as_mut() {
                    shown.commits.extend(page.commits);
                    shown.has_more = page.has_more;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => match history.shown.as_mut() {
                Some(shown) => shown.error = Some(error.to_string()),
                None => history.failed = Some(error.to_string()),
            },
        }
    }

    pub(crate) fn git_file_history_page(
        &mut self,
        offset: usize,
        limit: usize,
    ) -> GitFileHistoryPage {
        if !self.git_enabled() {
            return GitFileHistoryPage::Disabled;
        }
        self.settle_git_history();
        let history = &mut self.git_history;
        if !history.opened {
            return GitFileHistoryPage::Closed;
        }
        let loading = history.loading.is_pending();
        let Some(shown) = &history.shown else {
            return match &history.failed {
                Some(error) => GitFileHistoryPage::Unavailable(error.clone()),
                None => GitFileHistoryPage::Pending,
            };
        };
        let start = offset.min(shown.commits.len());
        let end = start
            .saturating_add(limit.min(MAX_GIT_HISTORY_ROWS))
            .min(shown.commits.len());
        GitFileHistoryPage::Ready {
            file: slash_path(&shown.file.path),
            generation: history.generation,
            total: shown.commits.len(),
            commits: shown.commits[start..end]
                .iter()
                .map(|commit| GitHistoryCommit {
                    oid: commit.oid.clone(),
                    parent: commit.parent.clone(),
                    author: commit.author.clone(),
                    time: commit.time,
                    summary: commit.summary.clone(),
                    path: slash_path(&commit.path),
                    parent_path: slash_path(&commit.parent_path),
                })
                .collect(),
            has_more: shown.has_more,
            loading,
            error: shown.error.clone(),
        }
    }

    fn history_commit(
        &mut self,
        generation: u64,
        index: usize,
    ) -> Result<(PathBuf, HistoryCommit)> {
        if !self.git_enabled() {
            return Err(git_refused("Git integration is disabled"));
        }
        self.settle_git_history();
        let history = &self.git_history;
        if generation != history.generation {
            return Err(git_refused("Another file's history is open"));
        }
        let shown = history
            .shown
            .as_ref()
            .ok_or_else(|| git_refused("The file history is not loaded"))?;
        let commit = shown
            .commits
            .get(index)
            .ok_or_else(|| git_refused("That commit is not in the loaded history"))?;
        Ok((shown.file.root.clone(), commit.clone()))
    }

    /// Open the viewer on the file as it was in a listed commit.
    // ponytail: the blob is read on the command thread (capped at 32 MiB);
    // move it to a worker if viewing old versions of big files stalls.
    pub(crate) fn view_git_history_commit(&mut self, generation: u64, index: usize) -> Result<()> {
        let (root, commit) = self.history_commit(generation, index)?;
        let never = AtomicBool::new(false);
        let bytes = match quickthorn_vcs::file::read_blob(
            &root,
            &commit.path,
            quickthorn_vcs::file::Revision::Commit(&commit.oid),
            MAX_BLOB_BYTES,
            &never,
        )
        .map_err(|error| git_refused(error.to_string()))?
        {
            quickthorn_vcs::file::Blob::Bytes(bytes) => bytes,
            quickthorn_vcs::file::Blob::Missing => {
                return Err(git_refused("The file is not in that commit"))
            }
            quickthorn_vcs::file::Blob::TooLarge { size } => {
                return Err(git_refused(format!(
                    "That version is {} MiB, above the {} MiB limit for Git versions.",
                    size.div_ceil(1 << 20),
                    MAX_BLOB_BYTES >> 20
                )))
            }
        };
        let temp = TempDir::new()?;
        let name = commit
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".into());
        std::fs::write(temp.path.join(&name), bytes)
            .map_err(|error| git_refused(error.to_string()))?;
        let mut path = VPath::root();
        path.push(VfsName::from(name.as_str()));
        let session = ViewerSession::open(
            Arc::new(LocalProvider::new(temp.path.clone())),
            path,
            ViewerOpenOptions {
                mode: self.configured_default_viewer_mode(),
                ..ViewerOpenOptions::default()
            },
        )?;
        self.viewer_session = Some(session);
        self.viewer_offset = 0;
        self.git_history.viewed = Some(temp);
        Ok(())
    }

    pub(crate) fn diff_git_history_commit(&mut self, generation: u64, index: usize) -> Result<()> {
        let (root, commit) = self.history_commit(generation, index)?;
        self.compare_git(
            GitComparison::commit(&root, &commit),
            Default::default(),
            crate::diff::MAX_TEXT_BYTES,
        )
    }

    pub(crate) fn blame_git_file(
        &mut self,
        path: Option<VPathRepr>,
        start: u32,
        end: u32,
    ) -> Result<()> {
        if !self.git_enabled() {
            return Err(git_refused("Git integration is disabled"));
        }
        if start == 0 || end < start || end - start >= MAX_GIT_BLAME_LINES {
            return Err(git_refused(format!(
                "Blame takes 1 to {MAX_GIT_BLAME_LINES} lines, counted from line 1."
            )));
        }
        let file = self.git_file_path(path)?;
        self.git_blame
            .running
            .start(move |cancel: &AtomicBool| {
                let located = locate(&file, cancel)?;
                let lines =
                    quickthorn_vcs::file::blame(&located.root, &located.path, start, end, cancel)?;
                Ok((located, start, end, lines))
            })
            .map_err(|error| git_refused(error.to_string()))?;
        self.git_blame.requested = true;
        self.git_blame.result = None;
        Ok(())
    }

    pub(crate) fn cancel_git_blame(&mut self) {
        self.git_blame.running.cancel();
        self.git_blame.requested = false;
        self.git_blame.result = None;
    }

    pub(crate) fn git_blame_answer(&mut self) -> GitBlameAnswer {
        if !self.git_enabled() {
            return GitBlameAnswer::Disabled;
        }
        let blame = &mut self.git_blame;
        match blame.running.poll() {
            Poll::Done(Ok(done)) => blame.result = Some(Ok(done)),
            Poll::Done(Err(error)) if error.kind() == io::ErrorKind::Interrupted => {}
            Poll::Done(Err(error)) => blame.result = Some(Err(error.to_string())),
            Poll::Pending => return GitBlameAnswer::Pending,
            Poll::Idle => {}
        }
        match &blame.result {
            _ if !blame.requested => GitBlameAnswer::Idle,
            None => GitBlameAnswer::Idle,
            Some(Err(error)) => GitBlameAnswer::Unavailable(error.clone()),
            Some(Ok((file, start, end, lines))) => GitBlameAnswer::Ready {
                file: slash_path(&file.path),
                start: *start,
                end: *end,
                lines: lines
                    .iter()
                    .map(|line| GitBlameLine {
                        line: line.line,
                        oid: line.oid.clone(),
                        author: line.author.clone(),
                        time: line.time,
                        summary: line.summary.clone(),
                    })
                    .collect(),
            },
        }
    }
}
