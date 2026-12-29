//! Sibling Git worktree listing, opposite-pane navigation with root fallback,
//! and location-picker integration.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;

use quickthorn_platform::drives::DriveAccess;
use quickthorn_vcs::worktrees::WorktreeEntry;
use quickthorn_vfs::VPath;

use crate::command::PaneSide;
use crate::error::{CoreError, Result};
use crate::locations::{Location, LocationKind};

use super::history::HistoryMode;
use super::Workspace;

/// One worktree of the active repository projected for core/UI consumers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitWorktreeItem {
    pub id: String,
    pub path: String,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub detached: bool,
    pub bare: bool,
    pub is_main: bool,
    pub is_current: bool,
    pub locked: Option<String>,
    pub prunable: Option<String>,
    pub missing: bool,
    pub can_open: bool,
}

/// Answer to listing worktrees for the active pane's repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitWorktreesResult {
    Disabled,
    Unavailable(String),
    Ready {
        repo_root: String,
        current_worktree: String,
        current_relative_folder: String,
        worktrees: Vec<GitWorktreeItem>,
    },
}

/// Outcome of opening a sibling worktree in a pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitWorktreeOpenResult {
    pub side: PaneSide,
    pub worktree_root: String,
    pub opened_path: String,
    pub relative_folder: String,
    pub fell_back_to_root: bool,
    pub message: Option<String>,
}

#[derive(Default)]
struct CachedWorktreeLocations {
    /// Canonical root of the active worktree for which `entries` were listed.
    /// Keying on worktree root keeps the cache warm while navigating subfolders.
    worktree_root: Option<PathBuf>,
    entries: Vec<(Location, DriveAccess)>,
}

#[derive(Default)]
pub(super) struct GitWorktreesState {
    cache: Mutex<CachedWorktreeLocations>,
}

impl GitWorktreesState {
    pub(super) fn clear(&self) {
        let mut guard = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.worktree_root = None;
        guard.entries.clear();
    }

    fn store(&self, worktree_root: PathBuf, entries: Vec<(Location, DriveAccess)>) {
        let mut guard = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.worktree_root = Some(worktree_root);
        guard.entries = entries;
    }

    fn cached_for_dir(&self, active_dir: &Path) -> Option<Vec<(Location, DriveAccess)>> {
        let guard = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = guard.worktree_root.as_deref()?;
        if dir_within_root(active_dir, root) {
            Some(guard.entries.clone())
        } else {
            None
        }
    }
}

pub(crate) fn worktree_location_id(path: &Path) -> String {
    let normalized = normalize_path_text(path);
    format!("git-worktree:{normalized}")
}

fn normalize_path_text(path: &Path) -> String {
    let text = strip_verbatim_prefix(path)
        .to_string_lossy()
        .replace('\\', "/");
    let stripped = text.trim_end_matches('/');
    if stripped.is_empty() {
        text
    } else {
        stripped.to_owned()
    }
}

/// Remove Windows' `\\?\` verbatim prefix so pane paths and outcome strings
/// match ordinary OS paths.
fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(raw) = path.to_str() {
            if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
                return PathBuf::from(format!(r"\\{unc}"));
            }
            if let Some(plain) = raw.strip_prefix(r"\\?\") {
                return PathBuf::from(plain);
            }
        }
    }
    path.to_path_buf()
}

fn dir_within_root(dir: &Path, root: &Path) -> bool {
    if dir.starts_with(root) {
        return true;
    }
    let clean_dir = strip_verbatim_prefix(dir);
    let clean_root = strip_verbatim_prefix(root);
    clean_dir.starts_with(&clean_root)
}

fn paths_refer_to_same_dir(left: &Path, right: &Path) -> bool {
    if left == right || normalize_path_text(left) == normalize_path_text(right) {
        return true;
    }
    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn matches_worktree_target(entry: &WorktreeEntry, target: &str) -> bool {
    if worktree_location_id(&entry.path) == target {
        return true;
    }
    paths_refer_to_same_dir(&entry.path, Path::new(target))
}

fn format_worktree_label(entry: &WorktreeEntry) -> String {
    let name = entry
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| entry.path.to_string_lossy().into_owned());
    let branch = if let Some(branch) = &entry.branch {
        branch.as_str()
    } else if entry.detached {
        "detached"
    } else if entry.bare {
        "bare"
    } else {
        "unknown"
    };
    let mut tags = Vec::new();
    if entry.locked.is_some() {
        tags.push("locked");
    }
    if entry.prunable.is_some() {
        tags.push("prunable");
    }
    if entry.missing {
        tags.push("missing");
    }
    if tags.is_empty() {
        format!("{name} ({branch})")
    } else {
        format!("{name} ({branch}) \u{b7} {}", tags.join(" \u{b7} "))
    }
}

fn to_location_entries(entries: &[WorktreeEntry]) -> Vec<(Location, DriveAccess)> {
    entries
        .iter()
        .filter(|entry| !entry.bare)
        .map(|entry| {
            let access = if entry.missing {
                DriveAccess::Unavailable
            } else {
                DriveAccess::Reachable
            };
            let location = Location {
                id: worktree_location_id(&entry.path),
                label: format_worktree_label(entry),
                kind: LocationKind::GitWorktree,
                root: entry.path.clone(),
                total_bytes: None,
                available_bytes: None,
                smb_identity: None,
            };
            (location, access)
        })
        .collect()
}

fn format_git_relative(rel: &Path) -> String {
    if rel.as_os_str().is_empty() {
        String::new()
    } else {
        quickthorn_vcs::file::git_path(rel)
            .unwrap_or_else(|_| rel.to_string_lossy().replace('\\', "/"))
    }
}

fn relative_display(root: &Path, dir: &Path) -> String {
    let canon_rel = match (std::fs::canonicalize(dir), std::fs::canonicalize(root)) {
        (Ok(canon_dir), Ok(canon_root)) => canon_dir
            .strip_prefix(&canon_root)
            .ok()
            .map(Path::to_path_buf),
        _ => None,
    };
    let rel = canon_rel
        .or_else(|| dir.strip_prefix(root).ok().map(Path::to_path_buf))
        .unwrap_or_default();
    format_git_relative(&rel)
}

fn worktree_refused(id: &'static str, reason: impl Into<String>) -> CoreError {
    CoreError::InvalidArguments {
        id: id.into(),
        message: reason.into(),
    }
}

impl Workspace {
    fn active_local_directory(&self) -> Option<PathBuf> {
        let tab = self.column(self.active_side()).active().file().ok()?;
        let (provider, relative) = self.mounts.resolve(tab.path()).ok()?;
        provider.to_os_path(&relative).ok()
    }

    /// List worktrees of the active pane's Git repository.
    pub fn list_git_worktrees(&mut self) -> GitWorktreesResult {
        if !self.git_enabled() {
            return GitWorktreesResult::Disabled;
        }
        let Some(directory) = self.active_local_directory() else {
            return GitWorktreesResult::Unavailable(
                "Active folder is not a local directory.".into(),
            );
        };
        let cancel = AtomicBool::new(false);
        let root = match quickthorn_vcs::discover_optional(&directory, &cancel) {
            Ok(Some(root)) => root,
            Ok(None) => {
                self.git_worktrees.clear();
                return GitWorktreesResult::Unavailable(
                    "Active folder is not inside a Git worktree.".into(),
                );
            }
            Err(err) => return GitWorktreesResult::Unavailable(err.to_string()),
        };
        let entries = match quickthorn_vcs::worktrees::list_worktrees(&root, &cancel) {
            Ok(entries) => entries,
            Err(err) => return GitWorktreesResult::Unavailable(err.to_string()),
        };
        self.git_worktrees
            .store(root.clone(), to_location_entries(&entries));

        let repo_root = entries
            .iter()
            .find(|entry| entry.is_main)
            .map(|entry| {
                strip_verbatim_prefix(&entry.path)
                    .to_string_lossy()
                    .into_owned()
            })
            .unwrap_or_else(|| strip_verbatim_prefix(&root).to_string_lossy().into_owned());
        let current_relative_folder = relative_display(&root, &directory);
        let worktrees = entries
            .into_iter()
            .map(|entry| {
                let is_current = paths_refer_to_same_dir(&entry.path, &root);
                let can_open = entry.can_open();
                GitWorktreeItem {
                    id: worktree_location_id(&entry.path),
                    path: strip_verbatim_prefix(&entry.path)
                        .to_string_lossy()
                        .into_owned(),
                    branch: entry.branch,
                    head: entry.head,
                    detached: entry.detached,
                    bare: entry.bare,
                    is_main: entry.is_main,
                    is_current,
                    locked: entry.locked,
                    prunable: entry.prunable,
                    missing: entry.missing,
                    can_open,
                }
            })
            .collect();

        GitWorktreesResult::Ready {
            repo_root,
            current_worktree: strip_verbatim_prefix(&root).to_string_lossy().into_owned(),
            current_relative_folder,
            worktrees,
        }
    }

    /// Open a worktree location entry in `pane`, refusing missing paths.
    pub(super) fn open_worktree_location(&mut self, root: &Path, pane: PaneSide) -> Result<()> {
        if !root.is_dir() {
            return Err(worktree_refused(
                "locations.open",
                format!(
                    "Worktree path is missing and cannot be opened: {}",
                    root.display()
                ),
            ));
        }
        let nav_root = strip_verbatim_prefix(
            &std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf()),
        );
        let target = VPath::from_os_path(&nav_root).map_err(CoreError::Path)?;
        let index = self.column(pane).active_index();
        self.navigate_tab(pane, index, target, HistoryMode::Push)
    }

    fn resolve_worktree_open_target(
        &mut self,
        target: &str,
    ) -> Result<quickthorn_vcs::worktrees::SiblingTarget> {
        if !self.git_enabled() {
            return Err(worktree_refused(
                "git.open_worktree",
                "Git integration is disabled",
            ));
        }
        let directory = self.active_local_directory().ok_or_else(|| {
            worktree_refused(
                "git.open_worktree",
                "Active folder is not a local directory.",
            )
        })?;
        let cancel = AtomicBool::new(false);
        let source_root = quickthorn_vcs::discover_optional(&directory, &cancel)
            .map_err(|err| worktree_refused("git.open_worktree", err.to_string()))?
            .ok_or_else(|| {
                worktree_refused(
                    "git.open_worktree",
                    "Active folder is not inside a Git worktree.",
                )
            })?;
        let entries = quickthorn_vcs::worktrees::list_worktrees(&source_root, &cancel)
            .map_err(|err| worktree_refused("git.open_worktree", err.to_string()))?;
        let chosen = entries
            .iter()
            .find(|entry| matches_worktree_target(entry, target))
            .ok_or_else(|| {
                worktree_refused(
                    "git.open_worktree",
                    format!("Unknown Git worktree: {target}"),
                )
            })?;
        quickthorn_vcs::worktrees::resolve_sibling_folder(
            &source_root,
            &directory,
            chosen,
            Path::is_dir,
        )
        .map_err(|err| worktree_refused("git.open_worktree", err.to_string()))
    }

    /// Open a sibling worktree in `side` (defaulting to the opposite pane) at the
    /// active pane's same relative folder, falling back visibly to its root when
    /// absent. Never changes any branch.
    pub fn open_git_worktree(
        &mut self,
        target: &str,
        side: Option<PaneSide>,
    ) -> Result<GitWorktreeOpenResult> {
        let resolved = self.resolve_worktree_open_target(target)?;
        let target_side = side.unwrap_or_else(|| self.active_side().other());
        let nav_path = strip_verbatim_prefix(
            &std::fs::canonicalize(&resolved.path).unwrap_or_else(|_| resolved.path.clone()),
        );
        let vpath = VPath::from_os_path(&nav_path).map_err(CoreError::Path)?;
        let tab_index = self.column(target_side).active_index();
        self.navigate_tab(target_side, tab_index, vpath, HistoryMode::Push)?;

        let rel_display = format_git_relative(&resolved.relative_folder);
        let clean_root = strip_verbatim_prefix(&resolved.worktree_root);
        let message = resolved.fell_back_to_root.then(|| {
            format!(
                "Folder '{}' does not exist in this worktree; opened worktree root ({}).",
                rel_display,
                clean_root.display()
            )
        });
        Ok(GitWorktreeOpenResult {
            side: target_side,
            worktree_root: clean_root.to_string_lossy().into_owned(),
            opened_path: nav_path.to_string_lossy().into_owned(),
            relative_folder: rel_display,
            fell_back_to_root: resolved.fell_back_to_root,
            message,
        })
    }

    /// Cached worktree locations for the active pane's repository without
    /// spawning Git (safe for read-only `Query::Locations`).
    ///
    /// Reads the cached `git_changes.enabled` flag intentionally because this
    /// helper takes `&self` and must never perform settings or Git I/O.
    pub(super) fn cached_worktree_locations(&self) -> Vec<(Location, DriveAccess)> {
        if !self.git_changes.enabled {
            return Vec::new();
        }
        let Some(directory) = self.active_local_directory() else {
            return Vec::new();
        };
        self.git_worktrees
            .cached_for_dir(&directory)
            .unwrap_or_default()
    }

    /// Worktree locations for the active pane's repository. Spawns Git only
    /// when `refresh` is `true` so read-only callers using `list_locations(false)`
    /// (such as `Query::Connections`) never pay process-spawn overhead.
    pub(super) fn worktree_locations(&self, refresh: bool) -> Vec<(Location, DriveAccess)> {
        if !self.git_changes.enabled {
            self.git_worktrees.clear();
            return Vec::new();
        }
        let Some(directory) = self.active_local_directory() else {
            self.git_worktrees.clear();
            return Vec::new();
        };
        if !refresh {
            return self
                .git_worktrees
                .cached_for_dir(&directory)
                .unwrap_or_default();
        }
        let cancel = AtomicBool::new(false);
        match quickthorn_vcs::discover_optional(&directory, &cancel) {
            Ok(Some(root)) => {
                let entries = quickthorn_vcs::worktrees::list_worktrees(&root, &cancel)
                    .map(|list| to_location_entries(&list))
                    .unwrap_or_default();
                self.git_worktrees.store(root, entries.clone());
                entries
            }
            _ => {
                self.git_worktrees.clear();
                Vec::new()
            }
        }
    }
}

#[cfg(test)]
#[path = "git_worktrees_tests.rs"]
mod tests;
