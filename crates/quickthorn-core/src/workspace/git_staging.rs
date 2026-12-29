//! Whole-file Git staging and unstaging with overwrite confirmation and
//! post-action rescanning.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use crate::error::{CoreError, Result};

use super::Workspace;

/// Explicit non-undoable notice shown on both confirmation prompts and results.
pub const GIT_INDEX_UNDO_NOTICE: &str = "Git index changes are not part of Quickthorn's file undo.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitIndexActionKind {
    Stage,
    Unstage,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitStagePrompt {
    /// Worktree-relative paths that currently have both staged and unstaged edits.
    pub overwrite_files: Vec<String>,
    /// All worktree-relative paths that will be staged if confirmed.
    pub all_files: Vec<String>,
    /// Plain-language confirmation message naming the files and explaining both
    /// staged-version replacement and lack of Quickthorn file undo.
    pub message: String,
    /// Explicit statement that Git index changes are not part of Quickthorn's file undo.
    pub undo_notice: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitStageOutcome {
    ConfirmationRequired(GitStagePrompt),
    Applied {
        action: GitIndexActionKind,
        files: Vec<String>,
        batches: usize,
        used_unborn_rm: bool,
        undoable: bool,
        undo_notice: String,
        message: String,
    },
    Declined {
        message: String,
    },
}

#[derive(Debug, Clone)]
struct PendingStage {
    root: PathBuf,
    paths: Vec<PathBuf>,
    prompt: GitStagePrompt,
}

#[derive(Default)]
pub(super) struct GitStagingState {
    pending: Option<PendingStage>,
    rescan_requests: u64,
}

impl GitStagingState {
    pub(super) fn clear(&mut self) {
        self.pending = None;
    }

    pub(super) fn pending_prompt(&self) -> Option<&GitStagePrompt> {
        self.pending.as_ref().map(|pending| &pending.prompt)
    }

    #[cfg(test)]
    pub(super) fn rescan_requests(&self) -> u64 {
        self.rescan_requests
    }
}

fn staged_refused(id: &'static str, reason: impl Into<String>) -> CoreError {
    CoreError::InvalidArguments {
        id: id.into(),
        message: reason.into(),
    }
}

fn is_directory_on_disk(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
}

fn canonical_path_no_follow(path: &Path) -> std::io::Result<PathBuf> {
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
        if !parent.as_os_str().is_empty() {
            return Ok(std::fs::canonicalize(parent)?.join(name));
        }
    }
    std::fs::canonicalize(path)
}

fn format_overwrite_message(overwrite_files: &[String]) -> String {
    if overwrite_files.len() == 1 {
        format!(
            "Staging {} will replace its currently staged version with the working-tree version. {}",
            overwrite_files[0], GIT_INDEX_UNDO_NOTICE
        )
    } else {
        format!(
            "Staging {} will replace their currently staged versions with the working-tree versions. {}",
            overwrite_files.join(", "),
            GIT_INDEX_UNDO_NOTICE
        )
    }
}

fn format_applied_message(action: GitIndexActionKind, count: usize) -> String {
    let verb = match action {
        GitIndexActionKind::Stage => "Staged",
        GitIndexActionKind::Unstage => "Unstaged",
    };
    let noun = if count == 1 { "file" } else { "files" };
    format!("{verb} {count} {noun}. {GIT_INDEX_UNDO_NOTICE}")
}

fn display_specs(paths: &[PathBuf]) -> Vec<String> {
    paths
        .iter()
        .map(|path| {
            quickthorn_vcs::file::git_path(path)
                .unwrap_or_else(|_| path.to_string_lossy().into_owned())
        })
        .collect()
}

impl Workspace {
    /// Pending confirmation prompt for staging files that have both staged and
    /// unstaged edits, if one is awaiting a decision.
    pub fn pending_git_stage_prompt(&self) -> Option<GitStagePrompt> {
        self.git_staging.pending_prompt().cloned()
    }

    /// Stage marked whole files (or explicit worktree-relative `paths`) via the
    /// installed Git executable. When any target file has both staged and
    /// unstaged edits and `confirmed` is `false`, nothing runs and a
    /// [`GitStageOutcome::ConfirmationRequired`] prompt is returned.
    pub fn stage_git_files(
        &mut self,
        paths: Option<Vec<String>>,
        confirmed: bool,
    ) -> Result<GitStageOutcome> {
        let (root, targets) = self.resolve_git_index_targets("git.stage", paths)?;
        let (conflicted, overwrite_files, all_files) =
            self.inspect_stage_targets(&root, &targets)?;
        if !conflicted.is_empty() {
            return Err(staged_refused(
                "git.stage",
                format!(
                    "Cannot stage conflicted files: {}. Resolve the merge conflict first.",
                    conflicted.join(", ")
                ),
            ));
        }

        if !overwrite_files.is_empty() && !confirmed {
            let prompt = GitStagePrompt {
                message: format_overwrite_message(&overwrite_files),
                undo_notice: GIT_INDEX_UNDO_NOTICE.to_owned(),
                overwrite_files,
                all_files,
            };
            self.git_staging.pending = Some(PendingStage {
                root,
                paths: targets,
                prompt: prompt.clone(),
            });
            return Ok(GitStageOutcome::ConfirmationRequired(prompt));
        }

        self.git_staging.clear();
        self.execute_stage(
            &quickthorn_vcs::index::SystemGitRunner,
            root,
            targets,
            quickthorn_vcs::index::DEFAULT_ARG_BUDGET_BYTES,
        )
    }

    /// Resolve a pending stage confirmation prompt. Declining runs no Git
    /// command and leaves the index untouched. Re-scans before applying so
    /// newly conflicted or newly mixed files cannot be silently overwritten.
    pub fn confirm_git_stage(&mut self, confirmed: bool) -> Result<GitStageOutcome> {
        if !self.git_enabled() {
            return Err(staged_refused("git.stage", "Git integration is disabled"));
        }
        let Some(pending) = self.git_staging.pending.take() else {
            return Err(staged_refused(
                "git.stage",
                "No pending Git stage confirmation.",
            ));
        };
        if !confirmed {
            return Ok(GitStageOutcome::Declined {
                message: "Staging cancelled. The Git index is unchanged.".into(),
            });
        }
        let (conflicted, overwrite_files, all_files) =
            self.inspect_stage_targets(&pending.root, &pending.paths)?;
        if !conflicted.is_empty() {
            return Err(staged_refused(
                "git.stage",
                format!(
                    "Cannot stage conflicted files: {}. Resolve the merge conflict first.",
                    conflicted.join(", ")
                ),
            ));
        }
        let acknowledged: HashSet<&str> = pending
            .prompt
            .overwrite_files
            .iter()
            .map(String::as_str)
            .collect();
        if overwrite_files
            .iter()
            .any(|file| !acknowledged.contains(file.as_str()))
        {
            let prompt = GitStagePrompt {
                message: format_overwrite_message(&overwrite_files),
                undo_notice: GIT_INDEX_UNDO_NOTICE.to_owned(),
                overwrite_files,
                all_files,
            };
            self.git_staging.pending = Some(PendingStage {
                root: pending.root,
                paths: pending.paths,
                prompt: prompt.clone(),
            });
            return Ok(GitStageOutcome::ConfirmationRequired(prompt));
        }
        self.execute_stage(
            &quickthorn_vcs::index::SystemGitRunner,
            pending.root,
            pending.paths,
            quickthorn_vcs::index::DEFAULT_ARG_BUDGET_BYTES,
        )
    }

    /// Unstage marked whole files (or explicit worktree-relative `paths`) via
    /// `git restore --staged` (or `git rm --cached -f` on an unborn branch).
    pub fn unstage_git_files(&mut self, paths: Option<Vec<String>>) -> Result<GitStageOutcome> {
        let (root, targets) = self.resolve_git_index_targets("git.unstage", paths)?;
        self.git_staging.clear();
        self.execute_unstage(
            &quickthorn_vcs::index::SystemGitRunner,
            root,
            targets,
            quickthorn_vcs::index::DEFAULT_ARG_BUDGET_BYTES,
        )
    }

    fn inspect_stage_targets(
        &self,
        root: &Path,
        targets: &[PathBuf],
    ) -> Result<(Vec<String>, Vec<String>, Vec<String>)> {
        let cancel = AtomicBool::new(false);
        let status = quickthorn_vcs::scan(root, &cancel)
            .map_err(|err| staged_refused("git.stage", err.to_string()))?;

        let conflicted_set: HashSet<String> = status
            .changes
            .iter()
            .filter(|change| change.conflict)
            .filter_map(|change| quickthorn_vcs::file::git_path(&change.path).ok())
            .collect();
        let mixed: HashSet<String> = status
            .changes
            .iter()
            .filter(|change| quickthorn_vcs::index::has_staged_and_unstaged(change))
            .filter_map(|change| quickthorn_vcs::file::git_path(&change.path).ok())
            .collect();

        let all_files = display_specs(targets);
        let conflicted: Vec<String> = all_files
            .iter()
            .filter(|spec| conflicted_set.contains(spec.as_str()))
            .cloned()
            .collect();
        let overwrite_files: Vec<String> = all_files
            .iter()
            .filter(|spec| mixed.contains(spec.as_str()))
            .cloned()
            .collect();
        Ok((conflicted, overwrite_files, all_files))
    }

    fn execute_stage(
        &mut self,
        runner: &dyn quickthorn_vcs::index::GitRunner,
        root: PathBuf,
        targets: Vec<PathBuf>,
        max_batch_bytes: usize,
    ) -> Result<GitStageOutcome> {
        let cancel = AtomicBool::new(false);
        let summary = match quickthorn_vcs::index::stage_paths_with_runner(
            runner,
            &root,
            &targets,
            max_batch_bytes,
            &cancel,
        ) {
            Ok(summary) => summary,
            Err(err) => {
                if !err.completed_files.is_empty() {
                    self.trigger_post_index_rescan(&root);
                }
                return Err(staged_refused(
                    "git.stage",
                    err.format_with_action("staged"),
                ));
            }
        };
        self.trigger_post_index_rescan(&root);
        let files = display_specs(&summary.files);
        let message = format_applied_message(GitIndexActionKind::Stage, files.len());
        Ok(GitStageOutcome::Applied {
            action: GitIndexActionKind::Stage,
            files,
            batches: summary.batches,
            used_unborn_rm: false,
            undoable: false,
            undo_notice: GIT_INDEX_UNDO_NOTICE.to_owned(),
            message,
        })
    }

    fn execute_unstage(
        &mut self,
        runner: &dyn quickthorn_vcs::index::GitRunner,
        root: PathBuf,
        targets: Vec<PathBuf>,
        max_batch_bytes: usize,
    ) -> Result<GitStageOutcome> {
        let cancel = AtomicBool::new(false);
        let summary = match quickthorn_vcs::index::unstage_paths_with_runner(
            runner,
            &root,
            &targets,
            max_batch_bytes,
            &cancel,
        ) {
            Ok(summary) => summary,
            Err(err) => {
                if !err.completed_files.is_empty() {
                    self.trigger_post_index_rescan(&root);
                }
                return Err(staged_refused(
                    "git.unstage",
                    err.format_with_action("unstaged"),
                ));
            }
        };
        self.trigger_post_index_rescan(&root);
        let files = display_specs(&summary.files);
        let message = format_applied_message(GitIndexActionKind::Unstage, files.len());
        Ok(GitStageOutcome::Applied {
            action: GitIndexActionKind::Unstage,
            files,
            batches: summary.batches,
            used_unborn_rm: summary.used_unborn_rm,
            undoable: false,
            undo_notice: GIT_INDEX_UNDO_NOTICE.to_owned(),
            message,
        })
    }

    fn discover_active_git_root(&self, id: &'static str) -> Result<PathBuf> {
        let tab = self.column(self.active_side()).active().file()?;
        let (provider, relative) = self.mounts.resolve(tab.path())?;
        let directory = provider
            .to_os_path(&relative)
            .map_err(|_| staged_refused(id, "Git staging requires a local Git worktree."))?;
        let cancel = AtomicBool::new(false);
        quickthorn_vcs::discover_optional(&directory, &cancel)
            .map_err(|err| staged_refused(id, err.to_string()))?
            .ok_or_else(|| staged_refused(id, "Active folder is not inside a Git worktree."))
    }

    fn resolve_git_index_targets(
        &mut self,
        id: &'static str,
        explicit_paths: Option<Vec<String>>,
    ) -> Result<(PathBuf, Vec<PathBuf>)> {
        if !self.git_enabled() {
            return Err(staged_refused(id, "Git integration is disabled"));
        }
        match explicit_paths {
            Some(raw_paths) => self.resolve_explicit_targets(id, raw_paths),
            None => self.resolve_pane_targets(id),
        }
    }

    fn resolve_explicit_targets(
        &self,
        id: &'static str,
        raw_paths: Vec<String>,
    ) -> Result<(PathBuf, Vec<PathBuf>)> {
        if raw_paths.is_empty() {
            return Err(staged_refused(id, "No files selected."));
        }
        let root = if let Some(open_root) = self.git_changes.active_worktree_root() {
            open_root.to_path_buf()
        } else {
            self.discover_active_git_root(id)?
        };
        let mut seen = HashSet::with_capacity(raw_paths.len());
        let mut targets = Vec::with_capacity(raw_paths.len());
        for raw in raw_paths {
            let spec = quickthorn_vcs::file::git_path(Path::new(&raw))
                .map_err(|err| staged_refused(id, err.to_string()))?;
            if is_directory_on_disk(&root.join(&spec)) {
                return Err(staged_refused(
                    id,
                    "Git staging only accepts whole files, not folders.",
                ));
            }
            if seen.insert(spec.clone()) {
                targets.push(PathBuf::from(spec));
            }
        }
        Ok((root, targets))
    }

    fn resolve_pane_targets(&self, id: &'static str) -> Result<(PathBuf, Vec<PathBuf>)> {
        let chosen = self.chosen_paths()?;
        let root = self.discover_active_git_root(id)?;
        let mut seen = HashSet::with_capacity(chosen.len());
        let mut targets = Vec::with_capacity(chosen.len());
        for vpath in chosen {
            let (provider, relative) = self.mounts.resolve(&vpath)?;
            let os_path = provider.to_os_path(&relative).map_err(|_| {
                staged_refused(id, "Git staging requires files inside a local worktree.")
            })?;
            if is_directory_on_disk(&os_path) {
                return Err(staged_refused(
                    id,
                    "Git staging only accepts whole files, not folders.",
                ));
            }
            let canonical = canonical_path_no_follow(&os_path)
                .map_err(|err| staged_refused(id, err.to_string()))?;
            let rel = canonical.strip_prefix(&root).map_err(|_| {
                staged_refused(id, "Selected file is outside the active Git worktree.")
            })?;
            let spec = quickthorn_vcs::file::git_path(rel)
                .map_err(|err| staged_refused(id, err.to_string()))?;
            if seen.insert(spec.clone()) {
                targets.push(PathBuf::from(spec));
            }
        }
        Ok((root, targets))
    }

    fn trigger_post_index_rescan(&mut self, root: &Path) {
        self.git_staging.rescan_requests = self.git_staging.rescan_requests.saturating_add(1);
        self.git_changes.trigger_rescan(root);
    }
}

#[cfg(test)]
#[path = "git_staging_tests.rs"]
mod tests;
