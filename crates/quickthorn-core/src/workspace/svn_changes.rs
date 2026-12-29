use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use quickthorn_api::{SvnChangeRow, SvnChangesPage, SvnServerCheckState};
use quickthorn_vcs::svn::{self, Change, RepositoryStatus, ServerCheck, Status};
use quickthorn_vcs::{ScanState, Scans};
use quickthorn_vfs::{FileType, VPath, VfsProvider};

use super::{
    git_changes::{reveal_change, Worktree},
    Workspace,
};
use crate::{command::PaneSide, CoreError, Result};

type Discover = fn(&Path, &AtomicBool) -> std::result::Result<PathBuf, svn::Error>;
type Check = fn(&Path, &AtomicBool) -> std::result::Result<ServerCheck, svn::Error>;

pub(super) struct SvnChanges {
    scans: Scans<Status>,
    view: Option<View>,
    generation: u64,
    discover: Discover,
    check: Check,
    installed: fn() -> bool,
}

impl Default for SvnChanges {
    fn default() -> Self {
        Self::new(svn::discover, scan, svn::server_check, svn::installed)
    }
}

fn scan(root: &Path, cancel: &AtomicBool) -> io::Result<Status> {
    let mut status =
        svn::scan(root, cancel).map_err(|error| io::Error::other(unavailable(error)))?;
    status.changes.sort_unstable_by(|a, b| {
        (&a.path, &a.working_copy_root).cmp(&(&b.path, &b.working_copy_root))
    });
    Ok(status)
}

impl SvnChanges {
    pub(super) fn new(
        discover: Discover,
        scan: fn(&Path, &AtomicBool) -> io::Result<Status>,
        check: Check,
        installed: fn() -> bool,
    ) -> Self {
        Self {
            scans: Scans::new(scan),
            view: None,
            generation: 0,
            discover,
            check,
            installed,
        }
    }

    fn cancel(&mut self) {
        if self.view.take().is_some() {
            self.scans.reset();
        }
    }
}

struct View {
    side: PaneSide,
    origin: quickthorn_api::TabId,
    mount: VPath,
    provider: Arc<dyn VfsProvider + Send + Sync>,
    root: Root,
    server: ServerState,
}

enum Root {
    Finding(Worker<std::result::Result<Worktree, svn::Error>>),
    Ready(Worktree),
    Unavailable(String),
}

struct ServerState {
    report: SvnServerCheckState,
    worker: Option<Worker<std::result::Result<ServerCheck, svn::Error>>>,
    last_success: Option<CheckedChanges>,
}

struct CheckedChanges {
    checked_at: u64,
    changes: Vec<Change>,
    partial: bool,
}

impl Default for ServerState {
    fn default() -> Self {
        Self {
            report: SvnServerCheckState::NotRun,
            worker: None,
            last_success: None,
        }
    }
}

impl ServerState {
    /// Returns true when a new set of rows has landed.
    fn poll(&mut self, local: &Status) -> bool {
        let Some(worker) = &self.worker else {
            return false;
        };
        let result = worker.receive.try_recv();
        self.report = match result {
            Ok(Ok(check)) => {
                let checked_at = check
                    .checked_at
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs();
                self.last_success = Some(CheckedChanges {
                    checked_at,
                    changes: merge_server_changes(&local.changes, check.changes),
                    partial: check.partial,
                });
                SvnServerCheckState::Done { checked_at }
            }
            Ok(Err(error)) => match error {
                svn::Error::AuthenticationFailed(_) => {
                    SvnServerCheckState::AuthenticationFailed(error.to_string())
                }
                svn::Error::MissingExecutable => {
                    SvnServerCheckState::MissingExecutable(error.to_string())
                }
                _ => SvnServerCheckState::Failed(error.to_string()),
            },
            Err(mpsc::TryRecvError::Disconnected) => {
                SvnServerCheckState::Failed("SVN server check stopped".into())
            }
            Err(mpsc::TryRecvError::Empty) => return false,
        };
        self.worker = None;
        matches!(self.report, SvnServerCheckState::Done { .. })
    }

    fn rows<'a>(&'a self, local: &'a Status) -> &'a [Change] {
        self.last_success
            .as_ref()
            .map_or(&local.changes, |check| &check.changes)
    }
}

fn merge_server_changes(local: &[Change], server: Vec<Change>) -> Vec<Change> {
    let key = |row: &Change| (row.path.clone(), row.working_copy_root.clone());
    let mut changes: BTreeMap<_, _> = local.iter().map(|row| (key(row), row.clone())).collect();
    for mut row in server {
        let Some(status) = row.repository.take() else {
            continue;
        };
        if let Some(local) = changes.get_mut(&key(&row)) {
            local.repository = Some(status);
        } else if status.out_of_date() || status.lock_owner.is_some() {
            // Only the offline scan is authoritative for local changes.
            if row.item != "none" {
                row.item = "normal".into();
            }
            row.props = "none".into();
            row.tree_conflicted = false;
            row.switched = false;
            row.external = false;
            row.local_lock = false;
            row.repository = Some(status);
            changes.insert(key(&row), row);
        }
    }
    changes.into_values().collect()
}

struct Worker<T> {
    receive: Receiver<T>,
    cancel: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl<T: Send + 'static> Worker<T> {
    fn start(name: &str, run: impl FnOnce(&AtomicBool) -> T + Send + 'static) -> io::Result<Self> {
        let (send, receive) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let handle = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let _ = send.send(run(&worker_cancel));
            })?;
        Ok(Self {
            receive,
            cancel,
            handle: Some(handle),
        })
    }
}

impl<T> Drop for Worker<T> {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn unavailable(error: svn::Error) -> String {
    match &error {
        svn::Error::Command(message)
            if message
                .lines()
                .any(|line| line.starts_with("svn: E155007:")) =>
        {
            "The selected folder is not in an SVN working copy.".into()
        }
        _ => error.to_string(),
    }
}

fn refused(reason: impl Into<String>) -> CoreError {
    CoreError::InvalidArguments {
        id: "svn.changes".into(),
        message: reason.into(),
    }
}

fn external_root<'a>(root: &Worktree, row: &'a Change) -> Option<&'a Path> {
    row.working_copy_root
        .strip_prefix(&root.canonical_root)
        .ok()
        .filter(|path| !path.as_os_str().is_empty())
}

fn selectable(row: &Change) -> bool {
    row.path != Path::new(".")
        && row.path.to_str().is_some()
        && !matches!(
            row.item.as_str(),
            "external" | "deleted" | "missing" | "incomplete"
        )
}

fn is_regular_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file())
}

impl Workspace {
    pub(super) fn svn_enabled(&mut self) -> bool {
        let enabled = self
            .settings_store()
            .and_then(|store| store.load().ok())
            .is_some_and(|settings| settings.vcs.svn);
        self.git_changes.set_svn_panes(enabled);
        if !enabled {
            self.svn_changes.cancel();
        }
        enabled
    }

    pub(crate) fn svn_settings(&mut self) -> (bool, bool) {
        ((self.svn_changes.installed)(), self.svn_enabled())
    }

    /// The installed-client check for a settings preview, which has no workspace.
    pub(super) fn validate_svn_enabled(enabled: bool) -> Result<()> {
        if enabled && !svn::installed() {
            return Err(refused(svn::Error::MissingExecutable.to_string()));
        }
        Ok(())
    }

    pub(crate) fn set_svn_enabled(&mut self, enabled: bool) -> Result<()> {
        {
            let _guard = self.favorite_health.settings_gate.try_lock().map_err(|_| {
                CoreError::SettingsIo("another settings update is in progress".into())
            })?;
            let store = crate::dispatch::settings_store(self)?;
            let mut settings = store.load()?;
            if enabled && !(self.svn_changes.installed)() {
                return Err(refused(svn::Error::MissingExecutable.to_string()));
            }
            settings.vcs.svn = enabled;
            store.save(&settings)?;
        }
        self.git_changes.set_svn_panes(enabled);
        if !enabled {
            self.svn_changes.cancel();
        }
        Ok(())
    }

    pub(crate) fn open_svn_changes(&mut self, side: PaneSide) -> Result<()> {
        if !self.svn_enabled() {
            return Err(refused("SVN integration is disabled"));
        }
        let tab = self.column(side).active().file()?;
        let origin = tab.id();
        let path = tab.path();
        let (provider, relative) = self.mounts.resolve(path)?;
        let mount = VPath::from_segments(
            path.segments()[..path.segments().len() - relative.segments().len()].to_vec(),
        );
        let discover = self.svn_changes.discover;
        let root = match provider.to_os_path(&relative) {
            Ok(directory) => match Worker::start("quickthorn-svn-discover", move |cancel| {
                let root = discover(&directory, cancel)?;
                Ok(Worktree::from_root(&directory, root)?)
            }) {
                Ok(worker) => Root::Finding(worker),
                Err(error) => Root::Unavailable(error.to_string()),
            },
            Err(error) => Root::Unavailable(error.to_string()),
        };
        self.svn_changes.generation += 1;
        self.svn_changes.view = Some(View {
            side,
            origin,
            mount,
            provider,
            root,
            server: ServerState::default(),
        });
        Ok(())
    }

    pub(crate) fn refresh_svn_changes(&mut self) -> Result<()> {
        if !self.svn_enabled() {
            return Err(refused("SVN integration is disabled"));
        }
        let view = self
            .svn_changes
            .view
            .as_mut()
            .ok_or_else(|| refused("Open SVN Changes first"))?;
        match &view.root {
            Root::Finding(_) => Ok(()),
            Root::Ready(root) => {
                view.server = ServerState::default();
                self.svn_changes.generation += 1;
                self.svn_changes.scans.request(&root.canonical_root, true);
                Ok(())
            }
            Root::Unavailable(_) => {
                let side = view.side;
                self.open_svn_changes(side)
            }
        }
    }

    pub(crate) fn check_svn_server(&mut self) -> Result<()> {
        if !self.svn_enabled() {
            return Err(refused("SVN integration is disabled"));
        }
        let Some(View {
            root: Root::Ready(root),
            server,
            ..
        }) = &mut self.svn_changes.view
        else {
            return Err(refused("Open SVN Changes first"));
        };
        let ScanState::Ready {
            status,
            refreshing: false,
            ..
        } = self.svn_changes.scans.state(&root.canonical_root)
        else {
            return Err(refused("Wait for the local SVN scan to finish"));
        };
        if server.poll(status) {
            self.svn_changes.generation += 1;
        }
        if server.worker.is_none() {
            let root = root.canonical_root.clone();
            let check = self.svn_changes.check;
            server.report =
                match Worker::start("quickthorn-svn-server", move |cancel| check(&root, cancel)) {
                    Ok(worker) => {
                        server.worker = Some(worker);
                        SvnServerCheckState::Running
                    }
                    Err(error) => SvnServerCheckState::Failed(error.to_string()),
                };
        }
        Ok(())
    }

    pub(crate) fn svn_changes_page(&mut self, offset: usize, limit: usize) -> SvnChangesPage {
        if !self.svn_enabled() {
            return SvnChangesPage::Disabled;
        }
        let Some(view) = self.svn_changes.view.as_mut() else {
            return SvnChangesPage::Closed;
        };
        if let Root::Finding(worker) = &view.root {
            view.root = match worker.receive.try_recv() {
                Ok(Ok(root)) => {
                    self.svn_changes.scans.request(&root.canonical_root, false);
                    Root::Ready(root)
                }
                Ok(Err(error)) => Root::Unavailable(unavailable(error)),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Root::Unavailable("SVN discovery stopped".into())
                }
                Err(mpsc::TryRecvError::Empty) => return SvnChangesPage::Pending,
            };
        }
        let root = match &view.root {
            Root::Finding(_) => return SvnChangesPage::Pending,
            Root::Unavailable(error) => return SvnChangesPage::Unavailable(error.clone()),
            Root::Ready(root) => root,
        };
        let (status, refreshing, error) = match self.svn_changes.scans.state(&root.canonical_root) {
            ScanState::Pending => return SvnChangesPage::Pending,
            ScanState::Unavailable(error) => return SvnChangesPage::Unavailable(error.to_owned()),
            ScanState::Ready {
                status,
                refreshing,
                error,
            } => (status, refreshing, error),
        };
        if view.server.poll(status) {
            self.svn_changes.generation += 1;
        }
        let rows = view.server.rows(status);
        let total = rows.len();
        let start = offset.min(total);
        let end = start.saturating_add(limit.min(250)).min(total);
        SvnChangesPage::Ready {
            working_copy_root: root
                .visible_path(Path::new(""))
                .to_string_lossy()
                .into_owned(),
            repository_url: status.repository_url.clone(),
            revision_range: [*status.revision_range.start(), *status.revision_range.end()],
            generation: if refreshing {
                0
            } else {
                self.svn_changes.generation
            },
            total,
            rows: rows[start..end]
                .iter()
                .map(|row| {
                    let server = row.repository.as_ref();
                    SvnChangeRow {
                        path: row.path.to_string_lossy().into_owned(),
                        content: row.item.clone(),
                        properties: row.props.clone(),
                        tree_conflicted: row.tree_conflicted,
                        switched: row.switched,
                        external: row.external,
                        external_root: external_root(root, row)
                            .map(|path| root.visible_path(path).to_string_lossy().into_owned()),
                        local_lock: row.local_lock,
                        out_of_date: server.map(RepositoryStatus::out_of_date),
                        server_lock_owner: server.and_then(|status| status.lock_owner.clone()),
                        can_jump: selectable(row) && is_regular_file(&root.visible_path(&row.path)),
                    }
                })
                .collect(),
            refreshing: refreshing || view.server.worker.is_some(),
            error: error.map(str::to_owned),
            partial: status.partial
                || view
                    .server
                    .last_success
                    .as_ref()
                    .is_some_and(|check| check.partial),
            server_check: view.server.report.clone(),
            previous_server_check_at: view
                .server
                .last_success
                .as_ref()
                .filter(|_| !matches!(view.server.report, SvnServerCheckState::Done { .. }))
                .map(|check| check.checked_at),
        }
    }

    pub(crate) fn jump_svn_change(&mut self, generation: u64, index: usize) -> Result<()> {
        if !self.svn_enabled() {
            return Err(refused("SVN integration is disabled"));
        }
        if generation == 0 || generation != self.svn_changes.generation {
            return Err(refused("SVN changes have been refreshed"));
        }
        let Some(View {
            side,
            origin,
            provider,
            mount,
            root: Root::Ready(root),
            server,
        }) = self.svn_changes.view.as_ref()
        else {
            return Err(refused("SVN changes are unavailable"));
        };
        let side = *side;
        if self.column(side).active().file()?.id() != *origin {
            return Err(refused("The original pane tab is no longer active"));
        }
        let ScanState::Ready {
            status,
            refreshing: false,
            ..
        } = self.svn_changes.scans.state(&root.canonical_root)
        else {
            return Err(refused("SVN changes are unavailable"));
        };
        let row = server
            .rows(status)
            .get(index)
            .ok_or_else(|| refused("SVN change is out of range"))?;
        if !selectable(row) {
            return Err(refused("The change has no selectable native filename"));
        }
        if !root.anchor_unchanged() {
            return Err(refused("The working-copy path has moved"));
        }
        let owner = external_root(root, row).unwrap_or_else(|| Path::new(""));
        let suffix = row
            .path
            .strip_prefix(owner)
            .map_err(|_| refused("The changed path is outside its working copy"))?;
        let path = root.visible_path(owner).join(suffix);
        let parent = path
            .parent()
            .ok_or_else(|| refused("The changed path has no parent"))?;
        let leaf = path
            .file_name()
            .ok_or_else(|| refused("The changed path has no name"))?;
        let relative_file = provider.native_path_to_relative(&path)?;
        let metadata = provider
            .metadata_no_follow(&relative_file)
            .map_err(|_| refused("The changed path no longer exists"))?;
        if metadata.file_type != FileType::File || !is_regular_file(&path) {
            return Err(refused("The changed path is not a file"));
        }
        let relative = provider.native_path_to_relative(parent)?;
        let target = VPath::from_segments(
            mount
                .segments()
                .iter()
                .chain(relative.segments())
                .cloned()
                .collect(),
        );
        let outcome = self.reveal_path(side, target, leaf, metadata.is_hidden)?;
        reveal_change(outcome, refused)
    }
}
