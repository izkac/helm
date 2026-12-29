use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;

use quickthorn_vfs::{VPath, VfsProvider};

use quickthorn_api::{GitChangeRow, GitChangesPage, QueryResult};
use quickthorn_vcs::Page;

use super::git_markers::GitMarkers;
use super::{RevealOutcome, TaggedEvent, Workspace};
use crate::{command::PaneSide, settings::VcsSettings, CoreError, Result};

pub(super) struct GitChanges {
    pub(super) markers: GitMarkers,
    pub(super) enabled: bool,
    pub(super) svn_panes: bool,
    view: Option<View>,
    generation: u64,
}

impl GitChanges {
    pub(super) fn new(events: mpsc::Sender<TaggedEvent>, enabled: bool, svn_panes: bool) -> Self {
        Self {
            markers: GitMarkers::new(events),
            enabled,
            svn_panes,
            view: None,
            generation: 0,
        }
    }

    pub(super) fn set_svn_panes(&mut self, enabled: bool) {
        if self.svn_panes != enabled {
            self.markers.clear(true);
            self.svn_panes = enabled;
        }
    }

    pub(super) fn set_enabled(&mut self, enabled: bool) {
        if self.enabled != enabled {
            if !enabled {
                self.view = None;
            }
            self.markers.clear(false);
        }
        self.enabled = enabled;
    }

    pub(super) fn active_worktree_root(&self) -> Option<&Path> {
        match self.view.as_ref()?.root {
            Root::Ready(ref root) => Some(&root.canonical_root),
            _ => None,
        }
    }

    pub(super) fn trigger_rescan(&mut self, root: &Path) {
        if self
            .view
            .as_ref()
            .is_some_and(|view| matches!(&view.root, Root::Ready(wt) if wt.canonical_root == root))
        {
            self.generation += 1;
        }
        self.markers.request_rescan(root);
    }
}

struct View {
    side: PaneSide,
    origin: quickthorn_api::TabId,
    mount: VPath,
    provider: Arc<dyn VfsProvider + Send + Sync>,
    root: Root,
    displayed_scan: u64,
}

enum Root {
    Finding(Discovery),
    Ready(Worktree),
    Unavailable(String),
}

pub(super) struct Worktree {
    pub(super) canonical_root: PathBuf,
    canonical_anchor: PathBuf,
    visible_anchor: PathBuf,
}

impl Worktree {
    fn discover(directory: &Path, cancel: &AtomicBool) -> std::io::Result<Self> {
        let canonical_root = quickthorn_vcs::discover(directory, cancel)?;
        Self::from_root(directory, canonical_root)
    }

    pub(super) fn from_root(directory: &Path, canonical_root: PathBuf) -> std::io::Result<Self> {
        let mut canonical_anchor = std::fs::canonicalize(directory)?;
        let mut visible_anchor = directory.to_owned();
        while canonical_anchor != canonical_root {
            let Some(name) = visible_anchor.file_name() else {
                break;
            };
            let Some(parent) = visible_anchor.parent() else {
                break;
            };
            let canonical_parent = std::fs::canonicalize(parent)?;
            if !canonical_parent.starts_with(&canonical_root)
                || canonical_parent.join(name) != canonical_anchor
            {
                break;
            }
            canonical_anchor = canonical_parent;
            visible_anchor = parent.to_owned();
        }
        Ok(Self {
            canonical_root,
            canonical_anchor,
            visible_anchor,
        })
    }

    pub(super) fn visible_path(&self, relative: &Path) -> PathBuf {
        let canonical = if relative.as_os_str().is_empty() {
            self.canonical_root.clone()
        } else {
            self.canonical_root.join(relative)
        };
        match canonical.strip_prefix(&self.canonical_anchor) {
            Ok(suffix) if suffix.as_os_str().is_empty() => self.visible_anchor.clone(),
            Ok(suffix) => self.visible_anchor.join(suffix),
            Err(_) => canonical,
        }
    }

    pub(super) fn anchor_unchanged(&self) -> bool {
        std::fs::canonicalize(&self.visible_anchor).ok().as_ref() == Some(&self.canonical_anchor)
    }
}

struct Discovery {
    receive: Receiver<std::io::Result<Worktree>>,
    cancel: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Discovery {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn refused(reason: impl Into<String>) -> CoreError {
    CoreError::InvalidArguments {
        id: "git.changes".into(),
        message: reason.into(),
    }
}

impl Workspace {
    pub(crate) fn app_focused(&mut self) {
        let active_tabs: Vec<_> = [PaneSide::Left, PaneSide::Right]
            .into_iter()
            .filter_map(|side| {
                self.column(side)
                    .active()
                    .file()
                    .ok()
                    .map(|file| (side, file.id(), file.path().clone()))
            })
            .collect();
        for (side, tab, path) in &active_tabs {
            self.refresh_tab_vcs_ancestry(*side, *tab, path);
        }
        let tabs: Vec<_> = active_tabs.into_iter().map(|(_, tab, _)| tab).collect();
        self.git_changes.markers.rescan_tabs(tabs);
        if self.git_enabled() {
            let _ = self.refresh_git_changes();
        }
        if self.svn_enabled() {
            let _ = self.refresh_svn_changes();
        }
    }

    pub(super) fn git_enabled(&mut self) -> bool {
        self.refresh_git_settings().git
    }

    fn refresh_git_settings(&mut self) -> VcsSettings {
        let vcs = self
            .settings_store()
            .and_then(|store| store.load().ok())
            .map(|settings| settings.vcs)
            .unwrap_or_default();
        self.git_changes.set_enabled(vcs.git);
        if !vcs.git {
            self.forget_git_file_views();
            self.git_staging.clear();
            self.git_worktrees.clear();
        }
        vcs
    }

    pub(crate) fn git_settings(&mut self) -> QueryResult {
        let vcs = self.refresh_git_settings();
        QueryResult::GitSettings {
            installed: quickthorn_vcs::installed(),
            enabled: vcs.git,
            dim_ignored: vcs.git_dim_ignored,
            badge_position: vcs.badge_position,
        }
    }

    pub(crate) fn set_git_enabled(&mut self, enabled: bool) -> Result<()> {
        {
            let _guard = self.favorite_health.settings_gate.try_lock().map_err(|_| {
                CoreError::SettingsIo("another settings update is in progress".into())
            })?;
            let store = crate::dispatch::settings_store(self)?;
            let mut settings = store.load()?;
            Self::validate_git_enabled(enabled)?;
            settings.vcs.git = enabled;
            store.save(&settings)?;
        }
        self.git_changes.set_enabled(enabled);
        if !enabled {
            self.forget_git_file_views();
            self.git_staging.clear();
            self.git_worktrees.clear();
        }
        Ok(())
    }

    pub(crate) fn set_git_dim_ignored(&self, enabled: bool) -> Result<()> {
        let _guard =
            self.favorite_health.settings_gate.try_lock().map_err(|_| {
                CoreError::SettingsIo("another settings update is in progress".into())
            })?;
        let store = crate::dispatch::settings_store(self)?;
        let mut settings = store.load()?;
        Self::validate_git_dim_ignored(settings.vcs.git)?;
        settings.vcs.git_dim_ignored = enabled;
        store.save(&settings)?;
        Ok(())
    }

    pub(crate) fn set_vcs_badge_position(
        &self,
        position: quickthorn_api::VcsBadgePosition,
    ) -> Result<()> {
        let _guard =
            self.favorite_health.settings_gate.try_lock().map_err(|_| {
                CoreError::SettingsIo("another settings update is in progress".into())
            })?;
        let store = crate::dispatch::settings_store(self)?;
        let mut settings = store.load()?;
        settings.vcs.badge_position = position;
        store.save(&settings)?;
        Ok(())
    }

    pub(super) fn validate_git_dim_ignored(git_enabled: bool) -> Result<()> {
        if !git_enabled {
            return Err(CoreError::InvalidArguments {
                id: "vcs.git_dim_ignored".into(),
                message: "Needs Git integration. Turn it on and try again.".into(),
            });
        }
        Ok(())
    }

    pub(super) fn validate_git_enabled(enabled: bool) -> Result<()> {
        if enabled && !quickthorn_vcs::installed() {
            return Err(refused("Git is unavailable"));
        }
        Ok(())
    }

    pub(crate) fn open_git_changes(&mut self, side: PaneSide) -> Result<()> {
        if !self.git_enabled() {
            return Err(refused("Git integration is disabled"));
        }
        self.start_git_discovery(side)
    }

    fn start_git_discovery(&mut self, side: PaneSide) -> Result<()> {
        let tab = self.column(side).active().file()?;
        let origin = tab.id();
        let path = tab.path();
        let (provider, relative) = self.mounts.resolve(path)?;
        let mount = VPath::from_segments(
            path.segments()[..path.segments().len() - relative.segments().len()].to_vec(),
        );
        let root = match provider.to_os_path(&relative) {
            Ok(directory) => {
                let (send, receive) = mpsc::channel();
                let cancel = Arc::new(AtomicBool::new(false));
                let worker_cancel = Arc::clone(&cancel);
                match std::thread::Builder::new()
                    .name("quickthorn-git-discover".into())
                    .spawn(move || {
                        let _ = send.send(Worktree::discover(&directory, &worker_cancel));
                    }) {
                    Ok(worker) => Root::Finding(Discovery {
                        receive,
                        cancel,
                        worker: Some(worker),
                    }),
                    Err(error) => Root::Unavailable(error.to_string()),
                }
            }
            Err(error) => Root::Unavailable(error.to_string()),
        };
        self.git_changes.generation += 1;
        self.git_changes.view = Some(View {
            side,
            origin,
            mount,
            provider,
            root,
            displayed_scan: 0,
        });
        Ok(())
    }

    pub(crate) fn refresh_git_changes(&mut self) -> Result<()> {
        if !self.git_enabled() {
            return Err(refused("Git integration is disabled"));
        }
        let view = self
            .git_changes
            .view
            .as_ref()
            .ok_or_else(|| refused("Open Git Changes first"))?;
        if let Root::Ready(root) = &view.root {
            self.git_changes.generation += 1;
            self.git_changes
                .markers
                .request_rescan(&root.canonical_root);
            Ok(())
        } else if matches!(view.root, Root::Finding(_)) {
            Ok(())
        } else {
            self.start_git_discovery(view.side)
        }
    }

    pub(crate) fn git_changes_page(&mut self, offset: usize, limit: usize) -> GitChangesPage {
        if !self.git_enabled() {
            return GitChangesPage::Disabled;
        }
        let Some(view) = self.git_changes.view.as_mut() else {
            return GitChangesPage::Closed;
        };
        if let Root::Finding(discovery) = &view.root {
            match discovery.receive.try_recv() {
                Ok(Ok(root)) => view.root = Root::Ready(root),
                Ok(Err(error)) => view.root = Root::Unavailable(error.to_string()),
                Err(mpsc::TryRecvError::Disconnected) => {
                    view.root = Root::Unavailable("Git discovery stopped".into());
                }
                Err(mpsc::TryRecvError::Empty) => return GitChangesPage::Pending,
            }
        }
        match &view.root {
            Root::Finding(_) => GitChangesPage::Pending,
            Root::Unavailable(error) => GitChangesPage::Unavailable(error.clone()),
            Root::Ready(root) => self.git_changes.markers.with_scans(|scans| {
                // Browsing ordinary tabs can evict a worktree from the shared cache.
                scans.request(&root.canonical_root, false);
                let scan = scans.successful_generation(&root.canonical_root);
                match scans.page(&root.canonical_root, offset, limit.min(250)) {
                    Page::Pending => GitChangesPage::Pending,
                    Page::Unavailable(error) => GitChangesPage::Unavailable(error.to_owned()),
                    Page::Ready {
                        branch,
                        total,
                        rows,
                        refreshing,
                        error,
                    } => {
                        if !refreshing && view.displayed_scan != scan {
                            if view.displayed_scan != 0 {
                                self.git_changes.generation += 1;
                            }
                            view.displayed_scan = scan;
                        }
                        GitChangesPage::Ready {
                            branch: branch.map(str::to_owned),
                            generation: if refreshing {
                                0
                            } else {
                                self.git_changes.generation
                            },
                            refreshing,
                            error: error.map(str::to_owned),
                            total,
                            rows: rows
                                .iter()
                                .map(|row| GitChangeRow {
                                    path: row.path.to_string_lossy().into_owned(),
                                    original: row
                                        .original
                                        .as_ref()
                                        .map(|path| path.to_string_lossy().into_owned()),
                                    staged: char::from(row.markers[0]),
                                    unstaged: char::from(row.markers[1]),
                                    conflict: row.conflict,
                                    can_jump: row.can_jump,
                                })
                                .collect(),
                        }
                    }
                }
            }),
        }
    }

    pub(crate) fn jump_git_change(&mut self, generation: u64, index: usize) -> Result<()> {
        if !self.git_enabled() {
            return Err(refused("Git integration is disabled"));
        }
        if generation == 0 || generation != self.git_changes.generation {
            return Err(refused("Git changes have been refreshed"));
        }
        let Some(View {
            side,
            origin,
            mount,
            provider,
            root: Root::Ready(root),
            displayed_scan,
        }) = self.git_changes.view.as_ref()
        else {
            return Err(refused("Git changes are unavailable"));
        };
        let side = *side;
        if self.column(side).active().file()?.id() != *origin {
            return Err(refused("The original pane tab is no longer active"));
        }
        let path = self.git_changes.markers.with_scans(|scans| {
            if *displayed_scan == 0
                || *displayed_scan != scans.successful_generation(&root.canonical_root)
            {
                return Err(refused("Git changes have been refreshed"));
            }
            let Page::Ready {
                rows,
                refreshing: false,
                ..
            } = scans.page(&root.canonical_root, index, 1)
            else {
                return Err(refused("Git changes are unavailable"));
            };
            let row = rows
                .first()
                .ok_or_else(|| refused("Git change is out of range"))?;
            if !row.can_jump {
                return Err(refused(
                    "Git did not provide a native filename for this change",
                ));
            }
            Ok(root.visible_path(&row.path))
        })?;
        let Some(parent) = path.parent() else {
            return Err(refused("The changed path has no parent"));
        };
        // Recheck the alias captured at discovery. Git may also list files
        // inside directory junctions below that anchor.
        if !root.anchor_unchanged() {
            return Err(refused("The worktree path has moved"));
        }
        let relative_file = provider.native_path_to_relative(&path)?;
        let metadata = provider
            .metadata_no_follow(&relative_file)
            .map_err(|_| refused("The changed path no longer exists"))?;
        let relative = provider.native_path_to_relative(parent)?;
        let target = VPath::from_segments(
            mount
                .segments()
                .iter()
                .chain(relative.segments())
                .cloned()
                .collect(),
        );
        let leaf = path
            .file_name()
            .ok_or_else(|| refused("The changed path has no name"))?;
        let outcome = self.reveal_path(side, target, leaf, metadata.is_hidden)?;
        reveal_change(outcome, refused)
    }
}

impl Workspace {
    /// `F3` on a Git Changes row: compare its staged or unstaged version.
    pub(crate) fn diff_git_change(
        &mut self,
        generation: u64,
        index: usize,
        kind: quickthorn_api::GitDiffKind,
    ) -> Result<()> {
        if !self.git_enabled() {
            return Err(refused("Git integration is disabled"));
        }
        if generation == 0 || generation != self.git_changes.generation {
            return Err(refused("Git changes have been refreshed"));
        }
        let Some(View {
            root: Root::Ready(root),
            displayed_scan,
            ..
        }) = self.git_changes.view.as_ref()
        else {
            return Err(refused("Git changes are unavailable"));
        };
        let target = self.git_changes.markers.with_scans(|scans| {
            if *displayed_scan == 0
                || *displayed_scan != scans.successful_generation(&root.canonical_root)
            {
                return Err(refused("Git changes have been refreshed"));
            }
            let Page::Ready {
                rows,
                refreshing: false,
                ..
            } = scans.page(&root.canonical_root, index, 1)
            else {
                return Err(refused("Git changes are unavailable"));
            };
            let row = rows
                .first()
                .ok_or_else(|| refused("Git change is out of range"))?;
            Ok(super::git_file_diff::GitTarget {
                root: root.canonical_root.clone(),
                path: row.path.clone(),
                original: row.original.clone(),
                markers: row.markers,
                conflict: row.conflict,
            })
        })?;
        if target.conflict {
            return Err(refused(
                "This file has a merge conflict. Resolve the conflict first.",
            ));
        }
        if !target.kinds().contains(&kind) {
            return Err(refused(match kind {
                quickthorn_api::GitDiffKind::Staged => "This file has no staged changes",
                quickthorn_api::GitDiffKind::Unstaged => "This file has no unstaged changes",
            }));
        }
        self.compare_git(
            super::git_file_diff::GitComparison::change(&target, kind),
            Default::default(),
            crate::diff::MAX_TEXT_BYTES,
        )
    }
}

/// Git and SVN Changes jump only to a file they just saw on disk, so a leaf
/// the listing does not show is their own refusal, never a partial reveal.
pub(super) fn reveal_change(
    outcome: RevealOutcome,
    refused: impl FnOnce(&'static str) -> CoreError,
) -> Result<()> {
    match outcome {
        RevealOutcome::Revealed => Ok(()),
        RevealOutcome::ParentOnly { .. } => Err(refused("The changed path could not be selected")),
    }
}
