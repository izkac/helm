//! Quick VCS actions (external TortoiseGit / TortoiseSVN launcher) settings,
//! cached per-tab ancestry, target validation, and detached launch dispatch.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use quickthorn_api::{
    ContextScope, TabId, VcsQuickActionKind, VcsQuickActionPlan, VcsQuickActionProvider,
    VcsQuickActionRequest, VcsQuickActionsSettings,
};
use quickthorn_platform::process_runner::{
    cleanup_stale_list_files, OsProcessRunner, ProcessRunner, DEFAULT_STALE_LIST_FILE_AGE,
    VCS_PATH_LIST_PREFIX,
};
use quickthorn_platform::vcs_clients::{
    build_tortoise_spec, OsVcsClientProbe, VcsClientAvailability, VcsClientKind, VcsClientProbe,
};
use quickthorn_vcs::{VcsAncestry, VcsRootKind};
use quickthorn_vfs::{VPath, VfsProvider};

use super::{Tab, Workspace};
use crate::{CoreError, Result};

pub(super) fn default_process_runner() -> Arc<dyn ProcessRunner> {
    Arc::new(OsProcessRunner)
}

pub(super) fn default_vcs_client_probe() -> Arc<dyn VcsClientProbe> {
    Arc::new(OsVcsClientProbe::new())
}

/// True when `path` is a Windows UNC share (`\\server\share` or `\\?\UNC\...`),
/// where synchronous ancestor probes in `Query::Workspace` would stall on
/// network filesystem stat round-trips.
fn is_unc_os_path(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        matches!(
            path.components().next(),
            Some(Component::Prefix(prefix))
                if matches!(prefix.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..))
        )
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

#[derive(Default)]
struct VcsAncestryState {
    entries: HashMap<TabId, (VPath, VcsAncestry, bool)>,
    tab_gen: HashMap<TabId, u64>,
    in_flight_unc: HashMap<TabId, (u64, VPath)>,
}

pub(super) struct VcsAncestryCache {
    state: Arc<Mutex<VcsAncestryState>>,
    probes: Arc<AtomicU64>,
    enabled: AtomicBool,
}

impl Default for VcsAncestryCache {
    fn default() -> Self {
        Self {
            state: Arc::new(Mutex::new(VcsAncestryState::default())),
            probes: Arc::new(AtomicU64::new(0)),
            enabled: AtomicBool::new(true),
        }
    }
}

impl VcsAncestryCache {
    pub(super) fn with_enabled(enabled: bool) -> Self {
        Self {
            state: Arc::new(Mutex::new(VcsAncestryState::default())),
            probes: Arc::new(AtomicU64::new(0)),
            enabled: AtomicBool::new(enabled),
        }
    }

    pub(super) fn probe_count(&self) -> u64 {
        self.probes.load(Ordering::Relaxed)
    }

    /// Mark a tab's cached ancestry stale for re-probing (e.g. on window focus
    /// or manual refresh) while retaining the last known answer for the same
    /// path so UNC/WSL quick-action buttons do not flicker away mid-probe.
    ///
    /// If a background UNC probe for `(tab, path)` is already in flight, keeps
    /// that probe alive instead of stranding it or piling up duplicate threads
    /// on slow shares, and returns `true`.
    pub(super) fn refresh_tab(&self, tab: TabId, path: &VPath) -> bool {
        if let Ok(mut guard) = self.state.lock() {
            if let Some((_, in_flight_path)) = guard.in_flight_unc.get(&tab) {
                if in_flight_path == path {
                    return true;
                }
            }
            let next = guard
                .tab_gen
                .get(&tab)
                .copied()
                .unwrap_or(0)
                .wrapping_add(1);
            guard.tab_gen.insert(tab, next);
            guard.in_flight_unc.remove(&tab);
            if let Some(entry) = guard.entries.get_mut(&tab) {
                entry.2 = true;
            }
        }
        false
    }

    /// Drop all state for a closed tab so any in-flight background probe can
    /// never repopulate it.
    pub(super) fn forget_tab(&self, tab: TabId) {
        if let Ok(mut guard) = self.state.lock() {
            guard.tab_gen.remove(&tab);
            guard.entries.remove(&tab);
            guard.in_flight_unc.remove(&tab);
        }
    }

    /// Generation-checked publication for an async UNC probe. Returns `true`
    /// only when the probe was still current AND changed the cached ancestry.
    fn finish_async_unc(
        state: &Mutex<VcsAncestryState>,
        tab_id: TabId,
        expected_gen: u64,
        probe_path: VPath,
        found: VcsAncestry,
    ) -> bool {
        let Ok(mut guard) = state.lock() else {
            return false;
        };
        if guard.tab_gen.get(&tab_id) != Some(&expected_gen) {
            return false;
        }
        if guard.in_flight_unc.get(&tab_id) != Some(&(expected_gen, probe_path.clone())) {
            return false;
        }
        guard.in_flight_unc.remove(&tab_id);
        let prev = guard
            .entries
            .get(&tab_id)
            .filter(|(p, _, _)| *p == probe_path)
            .map(|(_, a, _)| a.clone())
            .unwrap_or_default();
        let changed = prev != found;
        guard.entries.insert(tab_id, (probe_path, found, false));
        changed
    }

    pub(super) fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }

    pub(super) fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Release);
    }
}

fn command_id_for(provider: VcsQuickActionProvider, action: VcsQuickActionKind) -> String {
    format!("vcs.{}.{}", provider.as_str(), action.as_str())
}

fn refused(
    provider: VcsQuickActionProvider,
    action: VcsQuickActionKind,
    msg: impl Into<String>,
) -> CoreError {
    CoreError::InvalidArguments {
        id: command_id_for(provider, action),
        message: msg.into(),
    }
}

fn tortoise_verb(
    provider: VcsQuickActionProvider,
    action: VcsQuickActionKind,
) -> Result<&'static str> {
    match (provider, action) {
        (VcsQuickActionProvider::Git, VcsQuickActionKind::Commit) => Ok("commit"),
        (VcsQuickActionProvider::Git, VcsQuickActionKind::Pull) => Ok("pull"),
        (VcsQuickActionProvider::Git, VcsQuickActionKind::Push) => Ok("push"),
        (VcsQuickActionProvider::Git, VcsQuickActionKind::Log) => Ok("log"),
        (VcsQuickActionProvider::Git, VcsQuickActionKind::Diff) => Ok("diff"),
        (VcsQuickActionProvider::Git, VcsQuickActionKind::Revert) => Ok("revert"),
        (VcsQuickActionProvider::Git, VcsQuickActionKind::Fetch) => Ok("fetch"),
        (VcsQuickActionProvider::Git, VcsQuickActionKind::Add) => Ok("add"),
        (VcsQuickActionProvider::Svn, VcsQuickActionKind::Commit) => Ok("commit"),
        (VcsQuickActionProvider::Svn, VcsQuickActionKind::Update) => Ok("update"),
        (VcsQuickActionProvider::Svn, VcsQuickActionKind::Log) => Ok("log"),
        (VcsQuickActionProvider::Svn, VcsQuickActionKind::Diff) => Ok("diff"),
        (VcsQuickActionProvider::Svn, VcsQuickActionKind::Revert) => Ok("revert"),
        (VcsQuickActionProvider::Svn, VcsQuickActionKind::Lock) => Ok("lock"),
        (VcsQuickActionProvider::Svn, VcsQuickActionKind::Unlock) => Ok("unlock"),
        (VcsQuickActionProvider::Svn, VcsQuickActionKind::Add) => Ok("add"),
        _ => Err(refused(
            provider,
            action,
            format!(
                "Action `{}` is not supported for {}.",
                action.as_str(),
                provider_label(provider)
            ),
        )),
    }
}

fn provider_label(provider: VcsQuickActionProvider) -> &'static str {
    match provider {
        VcsQuickActionProvider::Git => "Git",
        VcsQuickActionProvider::Svn => "SVN",
    }
}

fn client_kind_for(provider: VcsQuickActionProvider) -> VcsClientKind {
    match provider {
        VcsQuickActionProvider::Git => VcsClientKind::TortoiseGit,
        VcsQuickActionProvider::Svn => VcsClientKind::TortoiseSvn,
    }
}

fn canonical_root_key(root: &Path) -> PathBuf {
    std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf())
}

/// Strip Win32 extended-length verbatim prefixes (`\\?\` / `\\?\UNC\`) that
/// `LocalProvider` canonicalization emits, because TortoiseGit / TortoiseSVN
/// dialogs display and parse standard Win32 paths (`C:\...`, `\\server\...`).
fn normalize_local_os_path(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(text) = path.to_str() {
            if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
                return PathBuf::from(format!(r"\\{rest}"));
            }
            if let Some(rest) = text.strip_prefix(r"\\?\") {
                return PathBuf::from(rest);
            }
        }
        path
    }
    #[cfg(not(windows))]
    {
        path
    }
}

fn is_worktree_wide(provider: VcsQuickActionProvider, action: VcsQuickActionKind) -> bool {
    matches!(
        (provider, action),
        (
            VcsQuickActionProvider::Git,
            VcsQuickActionKind::Pull | VcsQuickActionKind::Push | VcsQuickActionKind::Fetch
        )
    )
}

fn cleanup_stale_once() {
    static ONCE: OnceLock<()> = OnceLock::new();
    let _ = ONCE.get_or_init(|| {
        let _ = cleanup_stale_list_files(
            &std::env::temp_dir(),
            VCS_PATH_LIST_PREFIX,
            DEFAULT_STALE_LIST_FILE_AGE,
        );
    });
}

impl Workspace {
    /// Replace the detached process runner (tests inject [`quickthorn_platform::process_runner::FakeProcessRunner`]).
    pub fn set_process_runner(&mut self, runner: Arc<dyn ProcessRunner>) {
        self.process_runner = runner;
    }

    /// Replace the external VCS GUI client probe (tests inject [`quickthorn_platform::vcs_clients::FakeVcsClientProbe`]).
    pub fn set_vcs_client_probe(&mut self, probe: Arc<dyn VcsClientProbe>) {
        self.vcs_client_probe = probe;
    }

    /// Number of pure-filesystem ancestry probes executed by the tab cache.
    pub fn vcs_ancestry_probe_count(&self) -> u64 {
        self.vcs_ancestry_cache.probe_count()
    }

    /// Persist `[vcs] quick_actions` independently of `[vcs] git` / `[vcs] svn`.
    pub(crate) fn set_vcs_quick_actions_enabled(&self, enabled: bool) -> Result<()> {
        let _guard =
            self.favorite_health.settings_gate.try_lock().map_err(|_| {
                CoreError::SettingsIo("another settings update is in progress".into())
            })?;
        let store = crate::dispatch::settings_store(self)?;
        let mut settings = store.load()?;
        settings.vcs.quick_actions = enabled;
        store.save(&settings)?;
        self.vcs_ancestry_cache.set_enabled(enabled);
        Ok(())
    }

    pub(crate) fn vcs_quick_actions_enabled(&self) -> bool {
        self.vcs_ancestry_cache.enabled()
    }

    pub(crate) fn vcs_quick_actions_settings(&self) -> VcsQuickActionsSettings {
        let git = self.vcs_client_probe.detect(VcsClientKind::TortoiseGit);
        let svn = self.vcs_client_probe.detect(VcsClientKind::TortoiseSvn);
        let (git_client_installed, git_unavailable_reason) = match git {
            VcsClientAvailability::Available(_) => (true, None),
            VcsClientAvailability::Unavailable { reason } => (false, Some(reason)),
        };
        let (svn_client_installed, svn_unavailable_reason) = match svn {
            VcsClientAvailability::Available(_) => (true, None),
            VcsClientAvailability::Unavailable { reason } => (false, Some(reason)),
        };
        VcsQuickActionsSettings {
            enabled: self.vcs_quick_actions_enabled(),
            git_client_installed,
            svn_client_installed,
            git_unavailable_reason,
            svn_unavailable_reason,
        }
    }

    /// Refresh a tab's VCS ancestry after focus or explicit refresh without
    /// waiting for a follow-up `Query::Workspace`. Keeps an already in-flight
    /// UNC probe for the same `(tab, path)` alive, otherwise starts a fresh
    /// background probe (UNC) or synchronous re-probe (local) and notifies the
    /// workspace bus when availability changes.
    pub(crate) fn refresh_tab_vcs_ancestry(
        &self,
        side: crate::command::PaneSide,
        tab: TabId,
        path: &VPath,
    ) {
        if self.vcs_ancestry_cache.refresh_tab(tab, path) {
            return;
        }
        if !self.vcs_quick_actions_enabled() {
            return;
        }
        let prev = self.vcs_ancestry_cache.state.lock().ok().and_then(|guard| {
            guard
                .entries
                .get(&tab)
                .filter(|(p, _, _)| p == path)
                .map(|(_, a, _)| a.clone())
        });
        let next = self.cached_tab_vcs_ancestry(tab, path);
        if let Some(prev) = prev {
            if prev != next {
                let _ = self
                    .bus
                    .global_sender()
                    .send(super::events::TaggedEvent::Listing {
                        side,
                        tab,
                        event: super::events::WorkspaceEvent::Listing(
                            crate::session::ListingUpdated {
                                generation: 0,
                                total: 0,
                            },
                        ),
                    });
            }
        }
    }

    /// Cached bounded availability booleans for `TabSnapshot`.
    /// Never spawns subprocesses and hits the per-tab cache on repeated snapshots.
    pub(crate) fn tab_quick_actions_availability(&self, tab: &Tab) -> (bool, bool) {
        if tab.find_view().is_some() || !self.vcs_quick_actions_enabled() {
            return (false, false);
        }
        let Ok(file) = tab.file() else {
            return (false, false);
        };
        let ancestry = self.cached_tab_vcs_ancestry(tab.id(), file.path());
        match ancestry.nearest_kind() {
            Some(VcsRootKind::Git) => (
                self.vcs_client_probe
                    .detect(VcsClientKind::TortoiseGit)
                    .is_available(),
                false,
            ),
            Some(VcsRootKind::Svn) => (
                false,
                self.vcs_client_probe
                    .detect(VcsClientKind::TortoiseSvn)
                    .is_available(),
            ),
            None => (false, false),
        }
    }

    fn cached_tab_vcs_ancestry(&self, tab_id: TabId, path: &VPath) -> VcsAncestry {
        let mut stale_previous: Option<VcsAncestry> = None;
        if let Ok(guard) = self.vcs_ancestry_cache.state.lock() {
            if let Some((cached_path, cached_ancestry, stale)) = guard.entries.get(&tab_id) {
                if cached_path == path {
                    if !*stale {
                        return cached_ancestry.clone();
                    }
                    stale_previous = Some(cached_ancestry.clone());
                }
            }
        }
        let ancestry = if self.mounts.provider_kind_at(path).ok()
            == Some(quickthorn_vfs::ProviderKind::Local)
        {
            match self.mounts.project_os_path(path) {
                Ok(os_path) if os_path.is_absolute() => {
                    if is_unc_os_path(&os_path) {
                        // Never perform synchronous network metadata stats
                        // under the workspace lock: probe full depth on a
                        // background thread with generation-checked
                        // publication, keeping any last-known answer for
                        // this path until the probe completes and notifying
                        // the workspace bus when availability changes.
                        let spawn_gen =
                            self.vcs_ancestry_cache
                                .state
                                .lock()
                                .ok()
                                .and_then(|mut guard| {
                                    let current_gen =
                                        guard.tab_gen.get(&tab_id).copied().unwrap_or(0);
                                    if guard.in_flight_unc.get(&tab_id)
                                        == Some(&(current_gen, path.clone()))
                                    {
                                        return None;
                                    }
                                    let next_gen = current_gen.wrapping_add(1);
                                    guard.tab_gen.insert(tab_id, next_gen);
                                    guard.in_flight_unc.insert(tab_id, (next_gen, path.clone()));
                                    Some(next_gen)
                                });
                        if let Some(expected_gen) = spawn_gen {
                            let state = Arc::clone(&self.vcs_ancestry_cache.state);
                            let probes = Arc::clone(&self.vcs_ancestry_cache.probes);
                            let probe_path = path.clone();
                            let notify_side =
                                if self.left.tabs().iter().any(|tab| tab.id() == tab_id) {
                                    crate::command::PaneSide::Left
                                } else {
                                    crate::command::PaneSide::Right
                                };
                            let bus = self.bus.global_sender();
                            let spawned = std::thread::Builder::new()
                                .name("quickthorn-vcs-unc-ancestry".to_owned())
                                .spawn(move || {
                                    probes.fetch_add(1, Ordering::Relaxed);
                                    let found = quickthorn_vcs::detect_ancestry(&os_path);
                                    if VcsAncestryCache::finish_async_unc(
                                        &state,
                                        tab_id,
                                        expected_gen,
                                        probe_path,
                                        found,
                                    ) {
                                        let _ = bus.send(super::events::TaggedEvent::Listing {
                                            side: notify_side,
                                            tab: tab_id,
                                            event: super::events::WorkspaceEvent::Listing(
                                                crate::session::ListingUpdated {
                                                    generation: 0,
                                                    total: 0,
                                                },
                                            ),
                                        });
                                    }
                                });
                            if spawned.is_err() {
                                if let Ok(mut guard) = self.vcs_ancestry_cache.state.lock() {
                                    if guard.in_flight_unc.get(&tab_id)
                                        == Some(&(expected_gen, path.clone()))
                                    {
                                        guard.in_flight_unc.remove(&tab_id);
                                    }
                                }
                            }
                        }
                        return stale_previous.unwrap_or_default();
                    }
                    self.vcs_ancestry_cache
                        .probes
                        .fetch_add(1, Ordering::Relaxed);
                    quickthorn_vcs::detect_ancestry(&os_path)
                }
                _ => VcsAncestry::default(),
            }
        } else {
            VcsAncestry::default()
        };
        if let Ok(mut guard) = self.vcs_ancestry_cache.state.lock() {
            let next_gen = guard
                .tab_gen
                .get(&tab_id)
                .copied()
                .unwrap_or(0)
                .wrapping_add(1);
            guard.tab_gen.insert(tab_id, next_gen);
            guard.in_flight_unc.remove(&tab_id);
            guard
                .entries
                .insert(tab_id, (path.clone(), ancestry.clone(), false));
        }
        ancestry
    }

    pub(crate) fn run_vcs_quick_action(
        &mut self,
        request: VcsQuickActionRequest,
    ) -> Result<VcsQuickActionPlan> {
        let provider = request.provider;
        let action = request.action;
        let verb = tortoise_verb(provider, action)?;

        if !self.vcs_quick_actions_enabled() {
            return Err(refused(
                provider,
                action,
                "Quick VCS actions are disabled in settings (vcs.quick_actions = false). Turn on Quick VCS actions in Settings → Version control or set vcs.quick_actions = true.",
            ));
        }

        let executable = match self.vcs_client_probe.detect(client_kind_for(provider)) {
            VcsClientAvailability::Available(path) => path,
            VcsClientAvailability::Unavailable { reason } => {
                return Err(refused(provider, action, reason));
            }
        };

        if request.scope.is_some() && !request.paths.is_empty() {
            return Err(refused(
                provider,
                action,
                "Cannot combine a captured context scope with explicit paths.",
            ));
        }

        let raw_targets =
            self.resolve_vcs_targets(provider, action, request.scope.as_ref(), &request.paths)?;
        if raw_targets.is_empty() {
            return Err(refused(
                provider,
                action,
                "No local files or folders are selected for this action.",
            ));
        }

        // Validate every target belongs to the SAME repository root (all-or-nothing).
        let mut first_root: Option<(PathBuf, PathBuf)> = None;
        for target in &raw_targets {
            let root = match provider {
                VcsQuickActionProvider::Git => quickthorn_vcs::git_ancestor_root(target),
                VcsQuickActionProvider::Svn => quickthorn_vcs::svn_ancestor_root(target),
            };
            let Some(root) = root else {
                return Err(refused(
                    provider,
                    action,
                    format!(
                        "`{}` is not inside a {} working copy.",
                        target.display(),
                        provider_label(provider)
                    ),
                ));
            };
            let key = canonical_root_key(&root);
            match &first_root {
                None => first_root = Some((root, key)),
                Some((existing_root, existing_key)) => {
                    if *existing_key != key {
                        return Err(refused(
                            provider,
                            action,
                            format!(
                                "Selected items span multiple {} repositories (`{}` and `{}`). Choose items from one repository.",
                                provider_label(provider),
                                existing_root.display(),
                                root.display()
                            ),
                        ));
                    }
                }
            }
        }

        let Some((repo_root, _)) = first_root else {
            return Err(refused(
                provider,
                action,
                "Could not determine a repository root for the selected items.",
            ));
        };

        // Enforce single-file Diff and single-item Log constraints.
        match action {
            VcsQuickActionKind::Diff => {
                if raw_targets.len() != 1 {
                    return Err(refused(provider, action, "Diff requires a single file."));
                }
                let is_file = std::fs::symlink_metadata(&raw_targets[0])
                    .is_ok_and(|meta| meta.file_type().is_file());
                if !is_file {
                    return Err(refused(
                        provider,
                        action,
                        "Diff requires a single file, not a folder.",
                    ));
                }
            }
            VcsQuickActionKind::Log if raw_targets.len() != 1 => {
                return Err(refused(
                    provider,
                    action,
                    "Show Log requires a single file or folder.",
                ));
            }
            _ => {}
        }

        let final_targets = if is_worktree_wide(provider, action) {
            vec![repo_root.clone()]
        } else {
            raw_targets
        };

        let spec = build_tortoise_spec(&executable, verb, &final_targets, Some(repo_root.clone()));

        let mut plan_args: Vec<String> = spec
            .args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        for raw in &spec.windows_raw_args {
            plan_args.push(raw.to_string_lossy().into_owned());
        }
        if let Some(list) = &spec.temp_list_file {
            if list.quote_after_prefix {
                plan_args.push(format!(r#"{}"<temp-list-file>""#, list.arg_prefix));
            } else {
                plan_args.push(format!("{}<temp-list-file>", list.arg_prefix));
            }
            plan_args.extend(list.trailing_args.iter().cloned());
        }

        if !request.dry_run {
            cleanup_stale_once();
            self.process_runner
                .spawn_detached(&spec)
                .map_err(|err| refused(provider, action, err.to_string()))?;
        }

        Ok(VcsQuickActionPlan {
            provider,
            action,
            client: client_kind_for(provider).display_name().to_owned(),
            executable: executable.to_string_lossy().into_owned(),
            args: plan_args,
            cwd: Some(repo_root.to_string_lossy().into_owned()),
            targets: final_targets
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect(),
            uses_path_file: spec.temp_list_file.is_some(),
            dry_run: request.dry_run,
        })
    }

    fn resolve_vcs_targets(
        &self,
        provider: VcsQuickActionProvider,
        action: VcsQuickActionKind,
        scope: Option<&ContextScope>,
        explicit_paths: &[String],
    ) -> Result<Vec<PathBuf>> {
        if !explicit_paths.is_empty() {
            let mut out = Vec::with_capacity(explicit_paths.len());
            for raw in explicit_paths {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(refused(provider, action, "Target path must not be empty."));
                }
                let path = PathBuf::from(trimmed);
                let exists_or_parent_exists = std::fs::symlink_metadata(&path).is_ok()
                    || path
                        .parent()
                        .is_some_and(|parent| !parent.as_os_str().is_empty() && parent.exists());
                if !exists_or_parent_exists {
                    return Err(refused(
                        provider,
                        action,
                        format!("Target path does not exist: `{}`", path.display()),
                    ));
                }
                out.push(path);
            }
            return Ok(out);
        }

        if let Some(scope) = scope {
            self.validate_context_scope(scope.token)?;
            if let Some(folder) = &scope.folder {
                let capture = self.export_folder(folder)?;
                let mut out = Vec::with_capacity(capture.entries.len());
                for entry in &capture.entries {
                    match &entry.os_path {
                        Some(os_path) => out.push(normalize_local_os_path(PathBuf::from(os_path))),
                        None => {
                            return Err(refused(
                                provider,
                                action,
                                format!(
                                    "`{}` has no local OS path for VCS quick actions.",
                                    entry.name
                                ),
                            ));
                        }
                    }
                }
                return Ok(out);
            }
            if scope.parent_only {
                return self.active_tab_local_folder(provider, action);
            }
            let chosen = self.chosen_paths()?;
            return self.project_all_local_paths(provider, action, &chosen);
        }

        // No explicit scope/paths (palette or custom keybinding): use marks/cursor,
        // falling back to the active local directory when nothing is chosen.
        if self.active_tab().file().is_err() && self.active_fed_view().is_none() {
            return Err(refused(
                provider,
                action,
                "VCS quick actions are available only for local files and folders.",
            ));
        }
        match self.chosen_paths() {
            Ok(chosen) => self.project_all_local_paths(provider, action, &chosen),
            Err(CoreError::NothingChosen) => self.active_tab_local_folder(provider, action),
            Err(err) => Err(err),
        }
    }

    fn active_tab_local_folder(
        &self,
        provider: VcsQuickActionProvider,
        action: VcsQuickActionKind,
    ) -> Result<Vec<PathBuf>> {
        let file = self.active_tab().file().map_err(|_| {
            refused(
                provider,
                action,
                "VCS quick actions are available only for local files and folders.",
            )
        })?;
        match self.mounts.project_os_path(file.path()) {
            Ok(os_path) if os_path.is_absolute() => Ok(vec![normalize_local_os_path(os_path)]),
            _ => Err(refused(
                provider,
                action,
                "Current folder has no local OS path for VCS quick actions.",
            )),
        }
    }

    fn project_all_local_paths(
        &self,
        provider: VcsQuickActionProvider,
        action: VcsQuickActionKind,
        vpaths: &[VPath],
    ) -> Result<Vec<PathBuf>> {
        let mut out = Vec::with_capacity(vpaths.len());
        for vpath in vpaths {
            match self.mounts.project_os_path(vpath) {
                Ok(os_path) if os_path.is_absolute() => out.push(normalize_local_os_path(os_path)),
                _ => {
                    return Err(refused(
                        provider,
                        action,
                        format!(
                            "`{}` has no local OS path for VCS quick actions.",
                            vpath.display()
                        ),
                    ));
                }
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::time::Duration;

    use quickthorn_api::{
        Command, Query, QueryResult, VcsQuickActionKind, VcsQuickActionProvider,
        VcsQuickActionRequest,
    };
    use quickthorn_platform::process_runner::{FakeProcessRunner, ListFileEncoding};
    use quickthorn_platform::vcs_clients::FakeVcsClientProbe;
    use quickthorn_testkit::FakeVfs;
    use quickthorn_vfs::{LocalProvider, MountTable, VPath};

    use crate::{
        build_registry, default_keymap, handle_command, handle_query, Settings, SettingsStore,
        Workspace,
    };

    fn local_workspace_at(root: &Path, settings_dir: Option<&Path>) -> Workspace {
        let mut mounts = MountTable::new();
        mounts.mount(
            VPath::from_segments(Vec::new()),
            Arc::new(LocalProvider::new(root.to_path_buf())),
        );
        let start = VPath::from_segments(Vec::new());
        let mut ws = Workspace::new(mounts, start.clone(), start).expect("local workspace");
        if let Some(dir) = settings_dir {
            ws.set_settings_store(SettingsStore::at(dir.join("settings.toml")));
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if ws
                .active_tab()
                .file()
                .expect("file tab")
                .session()
                .is_complete()
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        ws
    }

    fn fake_git_exe() -> PathBuf {
        PathBuf::from(r"C:\Program Files\TortoiseGit\bin\TortoiseGitProc.exe")
    }

    fn fake_svn_exe() -> PathBuf {
        PathBuf::from(r"C:\Program Files\TortoiseSVN\bin\TortoiseProc.exe")
    }

    #[test]
    fn single_file_git_commit_uses_direct_quoted_path_and_dry_run_skips_spawn() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("my repo");
        fs::create_dir_all(repo.join(".git")).expect(".git");
        let file = repo.join("hello & world;1.txt");
        fs::write(&file, "hi").expect("file");

        let mut ws = local_workspace_at(&repo, Some(dir.path()));
        let runner = Arc::new(FakeProcessRunner::new());
        ws.set_process_runner(runner.clone());
        ws.set_vcs_client_probe(Arc::new(FakeVcsClientProbe::with_clients(
            Some(fake_git_exe()),
            None,
        )));

        let req = VcsQuickActionRequest {
            provider: VcsQuickActionProvider::Git,
            action: VcsQuickActionKind::Commit,
            scope: None,
            paths: vec![file.to_string_lossy().into_owned()],
            dry_run: true,
        };
        let plan = ws.run_vcs_quick_action(req.clone()).expect("dry run plan");
        assert!(plan.dry_run);
        assert!(!plan.uses_path_file);
        assert_eq!(plan.executable, fake_git_exe().to_string_lossy());
        assert_eq!(plan.args[0], "/command:commit");
        assert_eq!(plan.args[1], format!(r#"/path:"{}""#, file.display()));
        assert_eq!(plan.cwd.as_deref(), Some(repo.to_string_lossy().as_ref()));
        assert!(runner.recorded().is_empty(), "dry_run must not spawn");

        let mut live_req = req;
        live_req.dry_run = false;
        let live_plan = ws.run_vcs_quick_action(live_req).expect("live launch");
        assert!(!live_plan.dry_run);
        let recorded = runner.recorded();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].program, fake_git_exe());
        assert_eq!(recorded[0].args, vec![OsString::from("/command:commit")]);
        assert_eq!(
            recorded[0].windows_raw_args,
            vec![OsString::from(format!(r#"/path:"{}""#, file.display()))]
        );
        assert!(recorded[0].temp_list_file.is_none());
    }

    #[test]
    fn multi_file_commit_uses_utf16_pathfile_and_preserves_marks() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        fs::create_dir_all(repo.join(".git")).expect(".git");
        let a = repo.join("a one.txt");
        let b = repo.join("b & two;3.txt");
        fs::write(&a, "a").expect("a");
        fs::write(&b, "b").expect("b");

        let mut ws = local_workspace_at(&repo, Some(dir.path()));
        let runner = Arc::new(FakeProcessRunner::new());
        ws.set_process_runner(runner.clone());
        ws.set_vcs_client_probe(Arc::new(FakeVcsClientProbe::with_clients(
            Some(fake_git_exe()),
            None,
        )));

        // Mark both files in the active pane.
        let win = ws
            .active_tab()
            .file()
            .expect("file")
            .session()
            .query_window(0, 20);
        for (idx, row) in win.rows.iter().enumerate() {
            if row.name == "a one.txt" || row.name == "b & two;3.txt" {
                ws.toggle_selection_at(idx as u64).expect("mark row");
            }
        }
        let marks_before = ws.active_tab().file().expect("file").selection().len();
        assert_eq!(marks_before, 2);

        let plan = ws
            .run_vcs_quick_action(VcsQuickActionRequest {
                provider: VcsQuickActionProvider::Git,
                action: VcsQuickActionKind::Commit,
                scope: None,
                paths: Vec::new(),
                dry_run: false,
            })
            .expect("multi-file commit");
        assert!(plan.uses_path_file);
        assert_eq!(plan.targets.len(), 2);
        assert_eq!(
            ws.active_tab().file().expect("file").selection().len(),
            2,
            "marks must stay untouched"
        );

        let recorded = runner.recorded();
        assert_eq!(recorded.len(), 1);
        let list = recorded[0]
            .temp_list_file
            .as_ref()
            .expect("multi-file commit must use list file");
        assert_eq!(list.encoding, ListFileEncoding::Utf16LeBom);
        assert!(list.quote_after_prefix);
        assert_eq!(list.arg_prefix, "/pathfile:");
        assert_eq!(list.trailing_args, vec!["/deletepathfile".to_owned()]);
        assert_eq!(list.paths.len(), 2);
    }

    #[test]
    fn git_pull_push_fetch_resolve_to_worktree_root() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        let nested = repo.join("crates").join("sub");
        fs::create_dir_all(repo.join(".git")).expect(".git");
        fs::create_dir_all(&nested).expect("nested");
        let file = nested.join("main.rs");
        fs::write(&file, "fn main() {}").expect("main.rs");

        let mut ws = local_workspace_at(&nested, Some(dir.path()));
        let runner = Arc::new(FakeProcessRunner::new());
        ws.set_process_runner(runner.clone());
        ws.set_vcs_client_probe(Arc::new(FakeVcsClientProbe::with_clients(
            Some(fake_git_exe()),
            None,
        )));

        for (action, cmd) in [
            (VcsQuickActionKind::Pull, "/command:pull"),
            (VcsQuickActionKind::Push, "/command:push"),
            (VcsQuickActionKind::Fetch, "/command:fetch"),
        ] {
            let plan = ws
                .run_vcs_quick_action(VcsQuickActionRequest {
                    provider: VcsQuickActionProvider::Git,
                    action,
                    scope: None,
                    paths: vec![file.to_string_lossy().into_owned()],
                    dry_run: true,
                })
                .expect("worktree-wide action");
            assert_eq!(plan.args[0], cmd);
            assert_eq!(plan.targets, vec![repo.to_string_lossy().into_owned()]);
        }
    }

    #[test]
    fn folder_background_scope_ignores_marked_rows_and_stale_scope_refuses() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        let sub = repo.join("sub");
        fs::create_dir_all(repo.join(".git")).expect(".git");
        fs::create_dir_all(&sub).expect("sub");
        fs::write(repo.join("a.txt"), "a").expect("a");
        fs::write(repo.join("b.txt"), "b").expect("b");

        let mut ws = local_workspace_at(&repo, Some(dir.path()));
        let runner = Arc::new(FakeProcessRunner::new());
        ws.set_process_runner(runner.clone());
        ws.set_vcs_client_probe(Arc::new(FakeVcsClientProbe::with_clients(
            Some(fake_git_exe()),
            None,
        )));

        let win = ws
            .active_tab()
            .file()
            .expect("file")
            .session()
            .query_window(0, 20);
        for (idx, row) in win.rows.iter().enumerate() {
            if row.name == "a.txt" || row.name == "b.txt" {
                ws.toggle_selection_at(idx as u64).expect("mark");
            }
        }
        assert_eq!(ws.active_tab().file().expect("file").selection().len(), 2);

        let scope = ws
            .prepare_context_target(crate::command::SelectContextPrepareArgs {
                folder: true,
                ..Default::default()
            })
            .expect("prepare folder scope");
        assert!(scope.folder.is_some());

        let plan = ws
            .run_vcs_quick_action(VcsQuickActionRequest {
                provider: VcsQuickActionProvider::Git,
                action: VcsQuickActionKind::Commit,
                scope: Some(scope.clone()),
                paths: Vec::new(),
                dry_run: true,
            })
            .expect("folder commit");
        assert_eq!(
            plan.targets,
            vec![repo.to_string_lossy().into_owned()],
            "folder-background scope must target the folder, not marked rows"
        );

        // Navigate into `sub`, making the captured folder scope stale.
        ws.navigate(ws.active_side(), VPath::from_segments(vec!["sub".into()]))
            .expect("navigate to sub");
        let err = ws
            .run_vcs_quick_action(VcsQuickActionRequest {
                provider: VcsQuickActionProvider::Git,
                action: VcsQuickActionKind::Commit,
                scope: Some(scope),
                paths: Vec::new(),
                dry_run: false,
            })
            .expect_err("stale scope must refuse");
        assert!(matches!(err, crate::CoreError::ContextScopeStale));
        assert!(runner.recorded().is_empty());
    }

    #[test]
    fn single_file_diff_refuses_multi_file_and_folder_and_log_refuses_multi() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("repo");
        fs::create_dir_all(repo.join(".git")).expect(".git");
        let a = repo.join("a.txt");
        let b = repo.join("b.txt");
        fs::write(&a, "a").expect("a");
        fs::write(&b, "b").expect("b");

        let mut ws = local_workspace_at(&repo, Some(dir.path()));
        let runner = Arc::new(FakeProcessRunner::new());
        ws.set_process_runner(runner.clone());
        ws.set_vcs_client_probe(Arc::new(FakeVcsClientProbe::with_clients(
            Some(fake_git_exe()),
            None,
        )));

        // Multi-file diff refused.
        let err = ws
            .run_vcs_quick_action(VcsQuickActionRequest {
                provider: VcsQuickActionProvider::Git,
                action: VcsQuickActionKind::Diff,
                scope: None,
                paths: vec![
                    a.to_string_lossy().into_owned(),
                    b.to_string_lossy().into_owned(),
                ],
                dry_run: false,
            })
            .expect_err("multi-file diff must refuse");
        assert!(err.to_string().to_lowercase().contains("single file"));

        // Folder diff refused.
        let err_dir = ws
            .run_vcs_quick_action(VcsQuickActionRequest {
                provider: VcsQuickActionProvider::Git,
                action: VcsQuickActionKind::Diff,
                scope: None,
                paths: vec![repo.to_string_lossy().into_owned()],
                dry_run: false,
            })
            .expect_err("folder diff must refuse");
        assert!(err_dir.to_string().to_lowercase().contains("single file"));

        // Multi-file log refused.
        let err_log = ws
            .run_vcs_quick_action(VcsQuickActionRequest {
                provider: VcsQuickActionProvider::Git,
                action: VcsQuickActionKind::Log,
                scope: None,
                paths: vec![
                    a.to_string_lossy().into_owned(),
                    b.to_string_lossy().into_owned(),
                ],
                dry_run: false,
            })
            .expect_err("multi-file log must refuse");
        assert!(err_log.to_string().to_lowercase().contains("single"));
        assert!(runner.recorded().is_empty());

        // Single-file diff and folder log succeed.
        assert!(ws
            .run_vcs_quick_action(VcsQuickActionRequest {
                provider: VcsQuickActionProvider::Git,
                action: VcsQuickActionKind::Diff,
                scope: None,
                paths: vec![a.to_string_lossy().into_owned()],
                dry_run: true,
            })
            .is_ok());
        assert!(ws
            .run_vcs_quick_action(VcsQuickActionRequest {
                provider: VcsQuickActionProvider::Git,
                action: VcsQuickActionKind::Log,
                scope: None,
                paths: vec![repo.to_string_lossy().into_owned()],
                dry_run: true,
            })
            .is_ok());
    }

    #[test]
    fn mixed_repo_roots_outside_repo_and_non_local_targets_are_refused_whole() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo_a = dir.path().join("repo-a");
        let repo_b = dir.path().join("repo-b");
        let plain = dir.path().join("plain");
        fs::create_dir_all(repo_a.join(".git")).expect("git a");
        fs::create_dir_all(repo_b.join(".git")).expect("git b");
        fs::create_dir_all(&plain).expect("plain");
        let file_a = repo_a.join("a.txt");
        let file_b = repo_b.join("b.txt");
        let file_plain = plain.join("p.txt");
        fs::write(&file_a, "a").expect("a");
        fs::write(&file_b, "b").expect("b");
        fs::write(&file_plain, "p").expect("p");

        let mut ws = local_workspace_at(&repo_a, Some(dir.path()));
        let runner = Arc::new(FakeProcessRunner::new());
        ws.set_process_runner(runner.clone());
        ws.set_vcs_client_probe(Arc::new(FakeVcsClientProbe::with_clients(
            Some(fake_git_exe()),
            Some(fake_svn_exe()),
        )));

        // Mixed roots -> refused whole.
        let err_mixed = ws
            .run_vcs_quick_action(VcsQuickActionRequest {
                provider: VcsQuickActionProvider::Git,
                action: VcsQuickActionKind::Commit,
                scope: None,
                paths: vec![
                    file_a.to_string_lossy().into_owned(),
                    file_b.to_string_lossy().into_owned(),
                ],
                dry_run: false,
            })
            .expect_err("mixed roots must refuse");
        assert!(err_mixed.to_string().to_lowercase().contains("multiple"));

        // Outside repo -> refused.
        assert!(ws
            .run_vcs_quick_action(VcsQuickActionRequest {
                provider: VcsQuickActionProvider::Git,
                action: VcsQuickActionKind::Commit,
                scope: None,
                paths: vec![file_plain.to_string_lossy().into_owned()],
                dry_run: false,
            })
            .is_err());

        // Provider/action mismatch -> refused.
        assert!(ws
            .run_vcs_quick_action(VcsQuickActionRequest {
                provider: VcsQuickActionProvider::Git,
                action: VcsQuickActionKind::Update,
                scope: None,
                paths: vec![file_a.to_string_lossy().into_owned()],
                dry_run: false,
            })
            .is_err());

        // Non-local FakeVfs pane -> refused.
        let mut fake_mounts = MountTable::new();
        fake_mounts.mount(VPath::from_segments(Vec::new()), Arc::new(FakeVfs::empty()));
        let root = VPath::from_segments(Vec::new());
        let mut fake_ws = Workspace::new(fake_mounts, root.clone(), root).expect("fake ws");
        fake_ws.set_process_runner(runner.clone());
        fake_ws.set_vcs_client_probe(Arc::new(FakeVcsClientProbe::with_clients(
            Some(fake_git_exe()),
            None,
        )));
        assert!(fake_ws
            .run_vcs_quick_action(VcsQuickActionRequest {
                provider: VcsQuickActionProvider::Git,
                action: VcsQuickActionKind::Commit,
                scope: None,
                paths: Vec::new(),
                dry_run: false,
            })
            .is_err());
        assert!(runner.recorded().is_empty());
    }

    #[test]
    fn gating_refuses_when_setting_disabled_or_client_missing_without_terminal_fallback() {
        let dir = tempfile::tempdir().expect("tempdir");
        let svn_wc = dir.path().join("svn-wc");
        fs::create_dir_all(svn_wc.join(".svn")).expect(".svn");
        fs::write(svn_wc.join(".svn/wc.db"), b"db").expect("wc.db");
        let file = svn_wc.join("readme.txt");
        fs::write(&file, "svn").expect("file");

        let store = SettingsStore::at(dir.path().join("settings.toml"));
        let mut settings = Settings::default();
        settings.vcs.svn = false;
        settings.vcs.quick_actions = false;
        store.save(&settings).expect("save settings");

        let mut ws = local_workspace_at(&svn_wc, Some(dir.path()));
        let runner = Arc::new(FakeProcessRunner::new());
        ws.set_process_runner(runner.clone());
        ws.set_vcs_client_probe(Arc::new(FakeVcsClientProbe::with_clients(
            None,
            Some(fake_svn_exe()),
        )));

        // Disabled via vcs.quick_actions = false.
        let err_off = ws
            .run_vcs_quick_action(VcsQuickActionRequest {
                provider: VcsQuickActionProvider::Svn,
                action: VcsQuickActionKind::Update,
                scope: None,
                paths: vec![file.to_string_lossy().into_owned()],
                dry_run: false,
            })
            .expect_err("disabled setting must refuse");
        assert!(err_off.to_string().contains("vcs.quick_actions"));
        assert!(runner.recorded().is_empty());

        // Turn quick_actions back on while vcs.svn (CLI) stays false -> TortoiseSVN succeeds!
        ws.set_vcs_quick_actions_enabled(true)
            .expect("enable quick_actions");
        let plan = ws
            .run_vcs_quick_action(VcsQuickActionRequest {
                provider: VcsQuickActionProvider::Svn,
                action: VcsQuickActionKind::Update,
                scope: None,
                paths: vec![file.to_string_lossy().into_owned()],
                dry_run: false,
            })
            .expect("TortoiseSVN works even when vcs.svn CLI switch is false");
        assert_eq!(plan.args[0], "/command:update");
        assert_eq!(runner.recorded().len(), 1);

        // Missing Git GUI client -> typed refusal with install hint, never spawns terminal.
        let err_missing = ws
            .run_vcs_quick_action(VcsQuickActionRequest {
                provider: VcsQuickActionProvider::Git,
                action: VcsQuickActionKind::Commit,
                scope: None,
                paths: vec![file.to_string_lossy().into_owned()],
                dry_run: false,
            })
            .expect_err("missing TortoiseGit must refuse");
        assert!(err_missing.to_string().contains("TortoiseGit"));
        assert_eq!(runner.recorded().len(), 1);
    }

    #[test]
    fn tab_vcs_ancestry_availability_projects_cached_flags_without_repeated_probes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let git_repo = dir.path().join("git-repo");
        let nested_svn = git_repo.join("vendor").join("svn-sub");
        let plain = dir.path().join("plain");
        fs::create_dir_all(git_repo.join(".git")).expect(".git");
        fs::create_dir_all(nested_svn.join(".svn")).expect(".svn");
        fs::write(nested_svn.join(".svn/wc.db"), b"db").expect("wc.db");
        fs::create_dir_all(&plain).expect("plain");

        let mut ws = local_workspace_at(dir.path(), Some(dir.path()));
        ws.set_vcs_client_probe(Arc::new(FakeVcsClientProbe::with_clients(
            Some(fake_git_exe()),
            Some(fake_svn_exe()),
        )));
        ws.navigate(
            ws.active_side(),
            VPath::from_segments(vec!["git-repo".into()]),
        )
        .expect("nav git-repo");

        let registry = build_registry().expect("registry");
        let keymap = default_keymap().expect("keymap");

        let probes_before = ws.vcs_ancestry_probe_count();
        for _ in 0..5 {
            let QueryResult::Workspace(snap) =
                handle_query(Some(&mut ws), &registry, &keymap, Query::Workspace)
                    .expect("workspace query")
            else {
                panic!("expected Workspace snapshot");
            };
            let active_tab = &snap.left.tabs[0];
            assert!(active_tab.git_quick_actions_available);
            assert!(!active_tab.svn_quick_actions_available);
        }
        // 5 full workspace snapshots cover 2 tabs (left + right): exactly 1 probe per tab, 0 on repeats.
        assert_eq!(
            ws.vcs_ancestry_probe_count(),
            probes_before + 2,
            "repeated snapshots on the same tabs must hit the ancestry cache"
        );

        // Navigate into nested SVN inside Git -> nearest_kind picks SVN.
        ws.navigate(
            ws.active_side(),
            VPath::from_segments(vec!["git-repo".into(), "vendor".into(), "svn-sub".into()]),
        )
        .expect("nav nested svn");
        let QueryResult::Workspace(snap) =
            handle_query(Some(&mut ws), &registry, &keymap, Query::Workspace)
                .expect("workspace query")
        else {
            panic!("expected Workspace snapshot");
        };
        assert!(!snap.left.tabs[0].git_quick_actions_available);
        assert!(snap.left.tabs[0].svn_quick_actions_available);

        // Navigate into plain directory -> both false.
        ws.navigate(ws.active_side(), VPath::from_segments(vec!["plain".into()]))
            .expect("nav plain");
        let QueryResult::Workspace(snap) =
            handle_query(Some(&mut ws), &registry, &keymap, Query::Workspace)
                .expect("workspace query")
        else {
            panic!("expected Workspace snapshot");
        };
        assert!(!snap.left.tabs[0].git_quick_actions_available);
        assert!(!snap.left.tabs[0].svn_quick_actions_available);

        // Back to git-repo, then disable vcs.quick_actions -> both false.
        ws.navigate(
            ws.active_side(),
            VPath::from_segments(vec!["git-repo".into()]),
        )
        .expect("nav git-repo");
        handle_command(
            &mut ws,
            &registry,
            Command::SetVcsQuickActionsEnabled { enabled: false },
        )
        .expect("disable quick_actions");
        let QueryResult::Workspace(snap) =
            handle_query(Some(&mut ws), &registry, &keymap, Query::Workspace)
                .expect("workspace query")
        else {
            panic!("expected Workspace snapshot");
        };
        assert!(!snap.left.tabs[0].git_quick_actions_available);
        assert!(!snap.left.tabs[0].svn_quick_actions_available);
    }

    #[test]
    fn async_unc_ancestry_checks_generation_retains_on_refresh_and_rejects_forgotten_tabs() {
        use super::{VcsAncestry, VcsAncestryCache};
        use quickthorn_api::TabId;

        let cache = VcsAncestryCache::default();
        let tab = TabId::new(42);
        let path = VPath::parse("/share/repo").expect("vpath");
        let git_found = VcsAncestry {
            git_root: Some(PathBuf::from(r"\\server\share\repo")),
            svn_root: None,
        };

        // Simulate starting probe gen 1.
        {
            let mut guard = cache.state.lock().unwrap();
            guard.tab_gen.insert(tab, 1);
            guard.in_flight_unc.insert(tab, (1, path.clone()));
        }
        // Refocusing while a probe for the SAME `(tab, path)` is already in
        // flight preserves that probe instead of stranding it.
        assert!(cache.refresh_tab(tab, &path));
        // Current gen still publishes and reports changed = true.
        assert!(VcsAncestryCache::finish_async_unc(
            &cache.state,
            tab,
            1,
            path.clone(),
            git_found.clone(),
        ));

        // Once settled, `refresh_tab` bumps generation and marks stale while
        // keeping the last known value so menus don't flicker mid-probe.
        assert!(!cache.refresh_tab(tab, &path));
        {
            let guard = cache.state.lock().unwrap();
            let (p, a, stale) = guard.entries.get(&tab).expect("retained across refresh");
            assert_eq!(p, &path);
            assert_eq!(a, &git_found);
            assert!(*stale);
        }
        // A stale probe from gen 1 cannot overwrite after refresh.
        assert!(!VcsAncestryCache::finish_async_unc(
            &cache.state,
            tab,
            1,
            path.clone(),
            VcsAncestry::default(),
        ));

        // `forget_tab` removes the closed tab and blocks late workers from repopulating it.
        {
            let mut guard = cache.state.lock().unwrap();
            let g = guard.tab_gen.get(&tab).copied().unwrap_or(0) + 1;
            guard.tab_gen.insert(tab, g);
            guard.in_flight_unc.insert(tab, (g, path.clone()));
            let stale_g = g;
            drop(guard);
            cache.forget_tab(tab);
            assert!(!VcsAncestryCache::finish_async_unc(
                &cache.state,
                tab,
                stale_g,
                path,
                git_found,
            ));
            assert!(!cache.state.lock().unwrap().entries.contains_key(&tab));
        }
    }

    #[test]
    fn app_focused_reprobes_settled_tab_and_emits_listing_event_without_workspace_query() {
        use super::super::events::test_support::{poll_for_tagged_event, POLL_TICK, POLL_WITHIN};
        use crate::session::ListingUpdated;
        use crate::workspace::{TaggedEvent, WorkspaceEvent};

        let dir = tempfile::tempdir().expect("tempdir");
        let work = dir.path().join("work");
        fs::create_dir_all(&work).expect("work");

        let mut ws = local_workspace_at(dir.path(), Some(dir.path()));
        ws.set_vcs_client_probe(Arc::new(FakeVcsClientProbe::with_clients(
            Some(fake_git_exe()),
            Some(fake_svn_exe()),
        )));
        ws.navigate(ws.active_side(), VPath::from_segments(vec!["work".into()]))
            .expect("nav work");

        let registry = build_registry().expect("registry");
        let keymap = default_keymap().expect("keymap");

        // Initial snapshot settles the cache as "no repo".
        let QueryResult::Workspace(snap) =
            handle_query(Some(&mut ws), &registry, &keymap, Query::Workspace)
                .expect("workspace query")
        else {
            panic!("expected Workspace snapshot");
        };
        let active_tab = snap.left.tabs[0].tab;
        assert!(!snap.left.tabs[0].git_quick_actions_available);

        // Subscribe before triggering `AppFocused` so the bus delivers the
        // synthetic VCS availability notification to this subscriber.
        let sub = ws.subscribe();

        // Simulate `git init` externally, then `AppFocused` with NO follow-up Query::Workspace.
        fs::create_dir_all(work.join(".git")).expect(".git");
        let probes_before = ws.vcs_ancestry_probe_count();
        ws.app_focused();
        assert!(
            ws.vcs_ancestry_probe_count() > probes_before,
            "AppFocused must immediately re-probe settled active tabs"
        );

        let notified = poll_for_tagged_event(&sub, POLL_WITHIN, POLL_TICK, |ev| {
            matches!(
                ev,
                TaggedEvent::Listing {
                    tab,
                    event: WorkspaceEvent::Listing(ListingUpdated {
                        generation: 0,
                        total: 0,
                    }),
                    ..
                } if *tab == active_tab
            )
        });
        assert!(
            notified.is_some(),
            "AppFocused must notify the workspace bus with a synthetic listing event when VCS quick-action availability changes"
        );

        // Next workspace snapshot reflects the newly discovered Git repo without another probe.
        let probes_after_focus = ws.vcs_ancestry_probe_count();
        let QueryResult::Workspace(snap) =
            handle_query(Some(&mut ws), &registry, &keymap, Query::Workspace)
                .expect("workspace query")
        else {
            panic!("expected Workspace snapshot");
        };
        assert!(snap.left.tabs[0].git_quick_actions_available);
        assert_eq!(ws.vcs_ancestry_probe_count(), probes_after_focus);
    }
}
