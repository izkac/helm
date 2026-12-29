//! Whole-file Git index mutations (`stage` and `unstage`) via the Git executable.
//!
//! Every index change runs through the installed Git binary with argv batching
//! and `--literal-pathspecs`, never through a shell, so hooks, filters,
//! line-ending settings, and sparse checkout behave as configured.

use std::collections::HashSet;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use crate::{git_with_input, Change};

/// Conservative per-invocation argv byte budget (well below Windows' ~32 KiB
/// `CreateProcess` command-line limit and POSIX `ARG_MAX`).
pub const DEFAULT_ARG_BUDGET_BYTES: usize = 16 * 1024;

/// Per-argument quoting/separator overhead reserved when computing argv batch size.
const ARG_OVERHEAD_BYTES: usize = 4;

/// Seam for running Git commands without a shell, injectable for unit tests.
pub trait GitRunner {
    fn run(
        &self,
        root: &Path,
        args: &[&str],
        allowed_exit: Option<i32>,
        cancel: &AtomicBool,
    ) -> io::Result<Vec<u8>>;
}

/// Runs the installed Git binary via [`crate::git_with_input`].
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemGitRunner;

impl GitRunner for SystemGitRunner {
    fn run(
        &self,
        root: &Path,
        args: &[&str],
        allowed_exit: Option<i32>,
        cancel: &AtomicBool,
    ) -> io::Result<Vec<u8>> {
        git_with_input(root, args, cancel, None, allowed_exit)
    }
}

/// Outcome of a completed stage or unstage run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexActionSummary {
    pub files: Vec<PathBuf>,
    pub batches: usize,
    pub used_unborn_rm: bool,
}

/// Failure from a Git index mutation, preserving Git's verbatim error and the
/// files affected by the failing batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexActionError {
    pub message: String,
    pub affected_files: Vec<PathBuf>,
    pub completed_files: Vec<PathBuf>,
}

impl IndexActionError {
    pub fn new(
        message: impl Into<String>,
        affected_files: Vec<PathBuf>,
        completed_files: Vec<PathBuf>,
    ) -> Self {
        Self {
            message: message.into(),
            affected_files,
            completed_files,
        }
    }

    /// Format the verbatim Git error together with affected files and any
    /// files already updated by earlier batches.
    pub fn format_with_action(&self, completed_verb: &str) -> String {
        let mut details = Vec::new();
        if !self.affected_files.is_empty() {
            let names: Vec<String> = self
                .affected_files
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
            details.push(format!("affected files: {}", names.join(", ")));
        }
        if !self.completed_files.is_empty() {
            let names: Vec<String> = self
                .completed_files
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
            details.push(format!("already {completed_verb}: {}", names.join(", ")));
        }
        if details.is_empty() {
            self.message.clone()
        } else {
            format!("{} ({})", self.message, details.join("; "))
        }
    }
}

impl fmt::Display for IndexActionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.format_with_action("processed"))
    }
}

impl std::error::Error for IndexActionError {}

fn is_change_marker(marker: u8) -> bool {
    !matches!(marker, b'.' | b' ' | b'?' | b'!')
}

/// True when a non-conflicted status row has both staged and unstaged edits,
/// meaning staging it again would replace its currently staged version.
pub fn has_staged_and_unstaged(change: &Change) -> bool {
    !change.conflict && is_change_marker(change.markers[0]) && is_change_marker(change.markers[1])
}

/// Partition `paths` into argv batches whose combined argument size stays within
/// `max_bytes`. Always places at least one path per batch so oversized single
/// paths still make forward progress.
pub fn batch_paths(paths: &[String], max_bytes: usize) -> Vec<Vec<String>> {
    let mut batches: Vec<Vec<String>> = Vec::new();
    let mut current: Vec<String> = Vec::new();
    let mut current_bytes: usize = 0;

    for path in paths {
        let cost = path.len().saturating_add(ARG_OVERHEAD_BYTES);
        if !current.is_empty() && current_bytes.saturating_add(cost) > max_bytes {
            batches.push(std::mem::take(&mut current));
            current_bytes = 0;
        }
        current.push(path.clone());
        current_bytes = current_bytes.saturating_add(cost);
    }

    if !current.is_empty() {
        batches.push(current);
    }
    batches
}

fn prepare_paths(paths: &[PathBuf]) -> Result<Vec<(PathBuf, String)>, IndexActionError> {
    if paths.is_empty() {
        return Err(IndexActionError::new(
            "No files selected for Git index action.",
            Vec::new(),
            Vec::new(),
        ));
    }
    let mut seen = HashSet::with_capacity(paths.len());
    let mut prepared = Vec::with_capacity(paths.len());
    for path in paths {
        let spec = crate::file::git_path(path).map_err(|err| {
            IndexActionError::new(err.to_string(), vec![path.clone()], Vec::new())
        })?;
        if seen.insert(spec.clone()) {
            prepared.push((path.clone(), spec));
        }
    }
    Ok(prepared)
}

fn prefix_cost(prefix: &[&str]) -> usize {
    prefix
        .iter()
        .map(|arg| arg.len().saturating_add(ARG_OVERHEAD_BYTES))
        .sum()
}

fn run_batched(
    runner: &dyn GitRunner,
    root: &Path,
    prefix: &[&str],
    prepared: &[(PathBuf, String)],
    max_batch_bytes: usize,
    used_unborn_rm: bool,
    cancel: &AtomicBool,
) -> Result<IndexActionSummary, IndexActionError> {
    let specs: Vec<String> = prepared.iter().map(|(_, spec)| spec.clone()).collect();
    let path_budget = max_batch_bytes.saturating_sub(prefix_cost(prefix));
    let batches = batch_paths(&specs, path_budget);

    let mut completed: Vec<PathBuf> = Vec::with_capacity(prepared.len());
    let mut cursor = 0usize;
    for batch in &batches {
        let batch_end = cursor + batch.len();
        let batch_paths: Vec<PathBuf> = prepared[cursor..batch_end]
            .iter()
            .map(|(path, _)| path.clone())
            .collect();
        let mut argv: Vec<&str> = Vec::with_capacity(prefix.len() + batch.len());
        argv.extend_from_slice(prefix);
        for spec in batch {
            argv.push(spec.as_str());
        }
        if let Err(err) = runner.run(root, &argv, None, cancel) {
            return Err(IndexActionError::new(
                err.to_string(),
                batch_paths,
                completed,
            ));
        }
        completed.extend(batch_paths);
        cursor = batch_end;
    }

    Ok(IndexActionSummary {
        files: completed,
        batches: batches.len(),
        used_unborn_rm,
    })
}

/// Stage whole files in `root` using `git add -- <paths>`.
pub fn stage_paths(
    root: &Path,
    paths: &[PathBuf],
    cancel: &AtomicBool,
) -> Result<IndexActionSummary, IndexActionError> {
    stage_paths_with_runner(
        &SystemGitRunner,
        root,
        paths,
        DEFAULT_ARG_BUDGET_BYTES,
        cancel,
    )
}

/// Stage whole files through an injected [`GitRunner`].
pub fn stage_paths_with_runner(
    runner: &dyn GitRunner,
    root: &Path,
    paths: &[PathBuf],
    max_batch_bytes: usize,
    cancel: &AtomicBool,
) -> Result<IndexActionSummary, IndexActionError> {
    let prepared = prepare_paths(paths)?;
    run_batched(
        runner,
        root,
        &["--literal-pathspecs", "add", "--"],
        &prepared,
        max_batch_bytes,
        false,
        cancel,
    )
}

/// Unstage whole files in `root` using `git restore --staged -- <paths>` (or
/// `git rm --cached -- <paths>` on an unborn branch).
pub fn unstage_paths(
    root: &Path,
    paths: &[PathBuf],
    cancel: &AtomicBool,
) -> Result<IndexActionSummary, IndexActionError> {
    unstage_paths_with_runner(
        &SystemGitRunner,
        root,
        paths,
        DEFAULT_ARG_BUDGET_BYTES,
        cancel,
    )
}

/// Unstage whole files through an injected [`GitRunner`].
pub fn unstage_paths_with_runner(
    runner: &dyn GitRunner,
    root: &Path,
    paths: &[PathBuf],
    max_batch_bytes: usize,
    cancel: &AtomicBool,
) -> Result<IndexActionSummary, IndexActionError> {
    let prepared = prepare_paths(paths)?;
    let all_paths: Vec<PathBuf> = prepared.iter().map(|(path, _)| path.clone()).collect();
    let head = runner
        .run(
            root,
            &["rev-parse", "--verify", "-q", "HEAD^{commit}"],
            Some(1),
            cancel,
        )
        .map_err(|err| IndexActionError::new(err.to_string(), all_paths, Vec::new()))?;
    let has_head = !String::from_utf8_lossy(&head).trim().is_empty();
    let prefix: &[&str] = if has_head {
        &["--literal-pathspecs", "restore", "--staged", "--"]
    } else {
        // With `--cached`, `-f` only removes the index entry and never touches
        // the working-tree file, allowing unstaging of `AM` files before the first commit.
        &["--literal-pathspecs", "rm", "--cached", "-f", "--"]
    };
    run_batched(
        runner,
        root,
        prefix,
        &prepared,
        max_batch_bytes,
        !has_head,
        cancel,
    )
}

#[cfg(test)]
#[path = "index_tests.rs"]
mod tests;
