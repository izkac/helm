//! At most two discovery workers per workspace. Provider calls stay off the
//! workspace lock. A newer request for the same pane replaces the older one.

use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Instant;

use quickthorn_api::{
    ProjectPlacesDiagnostic, ProjectPlacesField, ProjectPlacesState, ProjectPlacesStatus, VPathRepr,
};
use quickthorn_vfs::{MountedProvider, ProviderKind, VPath};

use crate::project_discovery::{discovery_applies, ProjectDiscovery, PROJECT_DISCOVERY_DEADLINE};
use crate::{Location, PaneSide};

use super::project_places_cache::{self, Cache};
use super::{TaggedEvent, Workspace};

const PANES: usize = 2;

struct Shared {
    mounts: MountedProvider,
    clock: Arc<dyn crate::Clock>,
    inner: Mutex<State>,
    wake: Condvar,
    cache: Mutex<Cache>,
    events: Sender<TaggedEvent>,
}

struct State {
    shutdown: bool,
    enabled: bool,
    spawned: usize,
    busy: usize,
    panes: [Pane; PANES],
    queued: [Option<Job>; PANES],
}

struct Pane {
    generation: u64,
    revision: u64,
    folder: VPath,
    kind: ProviderKind,
    locations: Vec<Location>,
    started: Option<Instant>,
    expired: bool,
    file: Option<VPath>,
    view: ProjectPlacesState,
}

struct Job {
    generation: u64,
    folder: VPath,
    locations: Vec<Location>,
}

struct Running {
    index: usize,
    job: Job,
    started: Instant,
}

pub(super) type ProjectWatchHook = Arc<dyn Fn(&VPath) + Send + Sync>;

pub(super) struct ProjectSearchPlace {
    pub label: String,
    pub group: Option<String>,
    pub relative_target: String,
    pub root: VPath,
    pub destination: VPath,
    pub order: usize,
}

pub(super) struct ProjectSearchCache {
    pub state: ProjectPlacesState,
    pub places: Vec<ProjectSearchPlace>,
}

pub(super) struct Runtime {
    shared: Arc<Shared>,
    threads: Mutex<Vec<JoinHandle<()>>>,
    watch: ProjectWatchHook,
}

impl Runtime {
    pub(super) fn new(
        mounts: MountedProvider,
        clock: Arc<dyn crate::Clock>,
        events: Sender<TaggedEvent>,
    ) -> Self {
        let shared = Arc::new(Shared {
            mounts,
            clock,
            inner: Mutex::new(State {
                shutdown: false,
                enabled: true,
                spawned: 0,
                busy: 0,
                panes: [Pane::pending(0), Pane::pending(0)],
                queued: [None, None],
            }),
            wake: Condvar::new(),
            cache: Mutex::new(Cache::new()),
            events,
        });
        let hook_shared = Arc::clone(&shared);
        let watch = Arc::new(move |path: &VPath| invalidate_watch(&hook_shared, path));
        Self {
            shared,
            threads: Mutex::new(Vec::new()),
            watch,
        }
    }

    pub(super) fn watch_hook(&self) -> ProjectWatchHook {
        Arc::clone(&self.watch)
    }

    /// `false` drops the cache and reports disabled without a provider call.
    /// `true` discovers each pane's current folder again.
    pub(super) fn set_enabled(&self, enabled: bool) {
        let panes = {
            let mut state = lock(&self.shared.inner);
            if state.enabled == enabled {
                return;
            }
            state.enabled = enabled;
            if !enabled {
                state.queued = [None, None];
                for pane in &mut state.panes {
                    pane.generation = pane.generation.saturating_add(1);
                }
            }
            [0, 1].map(|index| {
                let pane = &state.panes[index];
                (
                    side_of(index),
                    pane.folder.clone(),
                    pane.kind,
                    pane.locations.clone(),
                )
            })
        };
        if !enabled {
            lock_cache(&self.shared.cache).clear();
            for (side, _, _, _) in panes {
                let revision = assign_status(
                    &self.shared,
                    side,
                    ProjectPlacesStatus::Disabled,
                    None,
                    None,
                    Vec::new(),
                );
                emit(&self.shared, side, revision);
            }
            return;
        }
        for (side, folder, kind, locations) in panes {
            self.request(side, folder, kind, locations);
        }
    }

    /// Drop every cached record and discover both panes again.
    pub(super) fn reload(&self) {
        lock_cache(&self.shared.cache).clear();
        let queued = {
            let state = lock(&self.shared.inner);
            [0, 1].map(|index| {
                let pane = &state.panes[index];
                (
                    side_of(index),
                    pane.folder.clone(),
                    pane.kind,
                    pane.locations.clone(),
                )
            })
        };
        for (side, folder, kind, locations) in queued {
            self.request(side, folder, kind, locations);
        }
    }

    fn request(&self, side: PaneSide, folder: VPath, kind: ProviderKind, locations: Vec<Location>) {
        let revision = queue_request(&self.shared, side, folder, kind, locations);
        emit(&self.shared, side, revision);
        self.shared.wake.notify_all();
        self.spawn_if_needed();
    }

    fn observe(&self, side: PaneSide) -> ProjectPlacesState {
        self.snapshot(side).0
    }

    fn native_file(&self, side: PaneSide) -> Option<VPath> {
        lock(&self.shared.inner).panes[pane_index(side)]
            .file
            .clone()
    }

    fn snapshot(&self, side: PaneSide) -> (ProjectPlacesState, VPath, ProviderKind, Vec<Location>) {
        let (view, revision, folder, kind, locations) = {
            let mut state = lock(&self.shared.inner);
            let pane = &mut state.panes[pane_index(side)];
            let expired = pane.view.status == ProjectPlacesStatus::Pending
                && pane
                    .started
                    .is_some_and(|started| elapsed(self.shared.clock.as_ref(), started));
            let revision = if expired {
                pane.expired = true;
                assign(
                    pane,
                    ProjectPlacesStatus::Unavailable,
                    None,
                    None,
                    unavailable_diagnostics(),
                )
            } else {
                None
            };
            (
                pane.view.clone(),
                revision,
                pane.folder.clone(),
                pane.kind,
                pane.locations.clone(),
            )
        };
        emit(&self.shared, side, revision);
        (view, folder, kind, locations)
    }

    /// Pane status plus places copied from the discovery cache. No provider call.
    pub(super) fn search_cache(&self, side: PaneSide) -> ProjectSearchCache {
        let (state, folder, kind, locations) = self.snapshot(side);
        let places = if state.status == ProjectPlacesStatus::Active {
            cached_places(&self.shared.cache, &folder, kind, &locations)
        } else {
            Vec::new()
        };
        ProjectSearchCache { state, places }
    }

    /// One offered place for this folder's current cache. No provider call.
    pub(super) fn offered_place(
        &self,
        folder: &VPath,
        kind: ProviderKind,
        locations: &[crate::Location],
        identity: &str,
    ) -> Option<ProjectSearchPlace> {
        cached_places(&self.shared.cache, folder, kind, locations)
            .into_iter()
            .find(|place| {
                super::folders::project_result_id(&place.root, &place.relative_target) == identity
            })
    }

    fn workers(&self) -> usize {
        lock(&self.shared.inner).spawned
    }

    fn busy(&self) -> usize {
        lock(&self.shared.inner).busy
    }

    fn spawn_if_needed(&self) {
        let spawn = {
            let mut state = lock(&self.shared.inner);
            if state.shutdown || !needs_worker(&state) {
                false
            } else {
                state.spawned = state.spawned.saturating_add(1);
                true
            }
        };
        if !spawn {
            return;
        }
        let shared = Arc::clone(&self.shared);
        match std::thread::Builder::new()
            .name("quickthorn-project-places".to_owned())
            .spawn(move || worker_loop(shared))
        {
            Ok(handle) => lock(&self.threads).push(handle),
            Err(_) => {
                let mut state = lock(&self.shared.inner);
                state.spawned = state.spawned.saturating_sub(1);
            }
        }
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        let busy = {
            let mut state = lock(&self.shared.inner);
            state.shutdown = true;
            state.busy
        };
        self.shared.wake.notify_all();
        let handles = std::mem::take(&mut *lock(&self.threads));
        if busy == 0 {
            for handle in handles {
                let _ = handle.join();
            }
        }
    }
}

impl Workspace {
    pub(super) fn note_project_places(&self, side: PaneSide) {
        self.arm_project_watches();
        let folder = self
            .column(side)
            .active()
            .file()
            .ok()
            .map(|file| file.path().clone());
        let Some(folder) = folder else {
            self.project_places
                .request(side, VPath::root(), ProviderKind::Unknown, Vec::new());
            return;
        };
        let kind = self
            .mounts
            .provider_kind_at(&folder)
            .unwrap_or(ProviderKind::Unknown);
        let locations = self.cached_drive_locations();
        self.project_places.request(side, folder, kind, locations);
    }

    pub(super) fn arm_project_watches(&self) {
        self.arm_folder_watches_with_usage(self.usage_watch_hook());
    }

    pub(super) fn arm_folder_watches_with_usage(&self, usage_hook: Option<UsageWatchHook>) {
        let project_hook = self.project_places.watch_hook();
        self.git_changes.markers.set_visible(
            [PaneSide::Left, PaneSide::Right]
                .map(|side| self.column(side).active().file().ok().map(|file| file.id())),
        );
        for side in [PaneSide::Left, PaneSide::Right] {
            for tab in self.column(side).tabs() {
                let Ok(file) = tab.file() else {
                    continue;
                };
                // A drive mount watches the provider-relative path. Project
                // cache keys and space-usage trees keep logical paths,
                // including any drive segment.
                let logical = file.path().clone();
                let relative = file.session().path().clone();
                let observe_folder = compose_folder_watch_observer(
                    logical,
                    relative,
                    Arc::clone(&project_hook),
                    usage_hook.clone(),
                );
                let observe_git = self.git_changes.markers.folder_watch_hook(tab.id());
                file.session().on_watch_batch(Arc::new(move |events| {
                    observe_folder(events);
                    observe_git();
                }));
            }
        }
    }

    /// Clear the session cache and discover the current folders again.
    ///
    /// `hotlist.project_reload` is the shared-dispatch caller.
    pub fn reload_project_places(&self) {
        self.project_places.reload();
    }

    /// Palette availability for one project-places command. `None` means it can run.
    pub(crate) fn project_command_unavailable_reason(&self, id: &str) -> Option<&'static str> {
        if self.project_places_disabled() {
            return Some(DISABLED_REASON);
        }
        if id == "hotlist.project_reload" {
            return self.reload_unavailable_reason();
        }
        let status = self.project_places_state(self.active_side()).status;
        match status {
            ProjectPlacesStatus::NotApplicable => Some(ROUTE_REASON),
            ProjectPlacesStatus::Invalid if id == "hotlist.project_show_file" => None,
            ProjectPlacesStatus::Invalid => Some(INVALID_REASON),
            ProjectPlacesStatus::Active
                if id == "hotlist.project_add_favorite" && self.hotlist_store.is_none() =>
            {
                Some(STORE_REASON)
            }
            ProjectPlacesStatus::Active => None,
            _ => Some(NO_PROJECT_REASON),
        }
    }

    pub(super) fn project_places_reload(&self) -> crate::error::Result<()> {
        if let Some(reason) = self.reload_unavailable_reason() {
            return Err(reload_refusal(reason));
        }
        self.reload_project_places();
        Ok(())
    }

    pub(crate) fn project_places_show_file(
        &mut self,
        args: quickthorn_api::ProjectPlacesShowFileArgs,
    ) -> crate::error::Result<quickthorn_api::FolderOpenResult> {
        self.refuse_project_pane(args.context.pane, true)?;
        let places = self
            .project_places
            .native_file(args.context.pane)
            .ok_or_else(no_project)?;
        let quickthorn = parent_folder(&places).ok_or_else(no_project)?;
        self.captured_folder_index(&args.context)?;
        // Preserve navigate_tab's typed local preflight refusal before accepting work.
        let (provider, relative) = self.mounts.resolve(&quickthorn)?;
        if !provider.metadata(&relative)?.is_dir() {
            return Err(quickthorn_vfs::VfsError::NotADirectory {
                path: relative.display(),
            }
            .into());
        }
        let context = quickthorn_api::FolderOpenContext {
            other: self.capture_folder_pane(args.context.pane.other()),
            source: args.context,
        };
        self.begin_folder_open_with_cursor(
            quickthorn_api::FolderOpenArgs {
                expected: None,
                generation: 0,
                alias_expectation: None,
                destination: quickthorn_api::FolderResolveArgs {
                    project: None,
                    dynamic_resolution: None,
                    favorite_id: None,
                    target: Some(crate::favorite_local_target(&quickthorn)),
                    path: None,
                    source: quickthorn_api::FolderSearchSource::All,
                    context: None,
                    side: None,
                },
                context,
                mode: quickthorn_api::FolderOpenMode::Current,
                existing_tab: None,
                intent: crate::connections::generate_record_id(&Default::default()),
            },
            super::tab::PendingCursor::Name("places.toml".to_owned()),
        )
    }

    pub(super) fn project_places_add_favorite(
        &mut self,
        args: quickthorn_api::ProjectPlaceAddFavoriteArgs,
    ) -> crate::error::Result<()> {
        self.refuse_project_pane(args.context.pane, false)?;
        let place = self.offered_project_place(&args.context, &args.id.0)?;
        let fields = quickthorn_api::HotlistAddFields {
            record: Some(quickthorn_api::FavoriteRecord::folder(
                "",
                place.label,
                crate::favorite_local_target(&place.destination),
            )),
            ..Default::default()
        };
        let write =
            self.prepare_hotlist_add(quickthorn_api::HotlistAddArgs::Fields(Box::new(fields)))?;
        self.finish_favorite_write(write.perform()).map(|_| ())
    }

    fn project_places_disabled(&self) -> bool {
        [PaneSide::Left, PaneSide::Right]
            .into_iter()
            .any(|side| self.project_places_state(side).status == ProjectPlacesStatus::Disabled)
    }

    fn reload_unavailable_reason(&self) -> Option<&'static str> {
        if self.project_places_disabled() {
            return Some(DISABLED_REASON);
        }
        let both_unsupported = [PaneSide::Left, PaneSide::Right].into_iter().all(|side| {
            self.project_places_state(side).status == ProjectPlacesStatus::NotApplicable
        });
        if both_unsupported {
            return Some(ROUTE_REASON);
        }
        if self.project_places_state(self.active_side()).status == ProjectPlacesStatus::Invalid {
            return Some(INVALID_REASON);
        }
        None
    }

    fn refuse_project_pane(&self, pane: PaneSide, show_file: bool) -> crate::error::Result<()> {
        if self.project_places_disabled() {
            return Err(crate::CoreError::ProjectPlacesDisabled);
        }
        match self.project_places_state(pane).status {
            ProjectPlacesStatus::NotApplicable => {
                Err(crate::CoreError::ProjectPlacesUnsupportedRoute)
            }
            ProjectPlacesStatus::Invalid if show_file => Ok(()),
            ProjectPlacesStatus::Invalid => Err(invalid_project()),
            ProjectPlacesStatus::Active => Ok(()),
            ProjectPlacesStatus::Disabled => Err(crate::CoreError::ProjectPlacesDisabled),
            _ => Err(no_project()),
        }
    }

    /// The pane's project status. A running probe past the deadline becomes
    /// unavailable here, without waiting for the provider call to return.
    pub fn project_places_state(&self, side: PaneSide) -> ProjectPlacesState {
        self.project_places.observe(side)
    }

    /// Cached places for `Query::ProjectPlaces`. No provider call and no file body.
    pub fn project_places_snapshot(&self, side: PaneSide) -> quickthorn_api::ProjectPlacesSnapshot {
        let cache = self.project_places.search_cache(side);
        let mut diagnostics = cache.state.diagnostics;
        diagnostics.truncate(quickthorn_api::PROJECT_PLACES_MAX_DIAGNOSTICS);
        let entries = cache
            .places
            .into_iter()
            .take(quickthorn_api::PROJECT_PLACES_MAX_ENTRIES)
            .map(|place| quickthorn_api::ProjectPlaceEntry {
                id: quickthorn_api::ProjectPlaceIdentity(super::folders::project_result_id(
                    &place.root,
                    &place.relative_target,
                )),
                label: place.label,
                group: place.group,
                relative_target: place.relative_target,
                destination: VPathRepr::new(place.destination.display()),
            })
            .collect();
        quickthorn_api::ProjectPlacesSnapshot {
            state: ProjectPlacesState {
                diagnostics,
                ..cache.state
            },
            entries,
        }
    }

    /// Live discovery threads. Never more than two.
    pub fn project_discovery_workers(&self) -> usize {
        self.project_places.workers()
    }

    /// Discovery calls inside a provider right now.
    pub fn project_discovery_busy(&self) -> usize {
        self.project_places.busy()
    }
}

const DISABLED_REASON: &str = "Project places are disabled by navigation.project_places";
const ROUTE_REASON: &str = "Project places are not supported on this route";
const NO_PROJECT_REASON: &str = "This folder has no project places";
const INVALID_REASON: &str = "The project places file is invalid";
const STORE_REASON: &str = "no hotlist store configured";

fn no_project() -> crate::CoreError {
    crate::CoreError::InvalidArguments {
        id: "hotlist.project_show_file".into(),
        message: NO_PROJECT_REASON.into(),
    }
}

fn invalid_project() -> crate::CoreError {
    crate::CoreError::InvalidArguments {
        id: "hotlist.project_add_favorite".into(),
        message: INVALID_REASON.into(),
    }
}

fn reload_refusal(reason: &'static str) -> crate::CoreError {
    if reason == DISABLED_REASON {
        crate::CoreError::ProjectPlacesDisabled
    } else if reason == ROUTE_REASON {
        crate::CoreError::ProjectPlacesUnsupportedRoute
    } else {
        crate::CoreError::InvalidArguments {
            id: "hotlist.project_reload".into(),
            message: reason.into(),
        }
    }
}

fn parent_folder(path: &VPath) -> Option<VPath> {
    let mut segments = path.segments().to_vec();
    segments.pop()?;
    Some(VPath::from_segments(segments))
}

fn worker_loop(shared: Arc<Shared>) {
    loop {
        let running = {
            let mut state = lock(&shared.inner);
            loop {
                if state.shutdown {
                    state.spawned = state.spawned.saturating_sub(1);
                    return;
                }
                if let Some(running) = take_job(&mut state, shared.clock.now()) {
                    state.busy = state.busy.saturating_add(1);
                    break running;
                }
                state = shared
                    .wake
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        };
        if !lock(&shared.inner).enabled {
            let revision = {
                let mut state = lock(&shared.inner);
                state.busy = state.busy.saturating_sub(1);
                finish_disabled(&mut state, &running)
            };
            emit(&shared, side_of(running.index), revision);
            shared.wake.notify_all();
            continue;
        }
        let kind = shared
            .mounts
            .provider_kind_at(&running.job.folder)
            .unwrap_or(ProviderKind::Unknown);
        let flag = Arc::clone(&shared);
        let discovery = project_places_cache::discover_cached(
            &shared.mounts,
            &running.job.folder,
            kind,
            &running.job.locations,
            &shared.cache,
            shared.clock.now(),
            &|| lock(&flag.inner).enabled,
        );
        let revision = {
            let mut state = lock(&shared.inner);
            state.busy = state.busy.saturating_sub(1);
            publish(&mut state, shared.clock.as_ref(), &running, discovery)
        };
        emit(&shared, side_of(running.index), revision);
        shared.wake.notify_all();
    }
}

fn take_job(state: &mut State, now: Instant) -> Option<Running> {
    for index in 0..PANES {
        let Some(job) = state.queued[index].take() else {
            continue;
        };
        if state.panes[index].generation != job.generation {
            continue;
        }
        state.panes[index].started = Some(now);
        state.panes[index].expired = false;
        return Some(Running {
            index,
            job,
            started: now,
        });
    }
    None
}

fn publish(
    state: &mut State,
    clock: &dyn crate::Clock,
    running: &Running,
    discovery: ProjectDiscovery,
) -> Option<u64> {
    if state.panes[running.index].generation != running.job.generation {
        return None;
    }
    if !state.enabled {
        return finish_disabled(state, running);
    }
    let pane = &mut state.panes[running.index];
    if pane.expired || elapsed(clock, running.started) {
        pane.expired = true;
        pane.started = None;
        return assign(
            pane,
            ProjectPlacesStatus::Unavailable,
            None,
            None,
            unavailable_diagnostics(),
        );
    }
    pane.started = None;
    match discovery {
        ProjectDiscovery::NotApplicable => assign(
            pane,
            ProjectPlacesStatus::NotApplicable,
            None,
            None,
            Vec::new(),
        ),
        ProjectDiscovery::None => assign(pane, ProjectPlacesStatus::None, None, None, Vec::new()),
        ProjectDiscovery::Project {
            root,
            file,
            parsed: Ok(_),
        } => assign(
            pane,
            ProjectPlacesStatus::Active,
            Some(root),
            Some(file),
            Vec::new(),
        ),
        ProjectDiscovery::Project {
            root,
            file,
            parsed: Err(diagnostics),
        } => assign(
            pane,
            ProjectPlacesStatus::Invalid,
            Some(root),
            Some(file),
            diagnostics,
        ),
    }
}

fn queue_request(
    shared: &Shared,
    side: PaneSide,
    folder: VPath,
    kind: ProviderKind,
    locations: Vec<Location>,
) -> Option<u64> {
    let index = pane_index(side);
    let mut state = lock(&shared.inner);
    if state.shutdown {
        return None;
    }
    let generation = state.panes[index].generation.saturating_add(1);
    state.panes[index].generation = generation;
    state.panes[index].started = None;
    state.panes[index].expired = false;
    state.panes[index].folder = folder.clone();
    state.panes[index].kind = kind;
    state.panes[index].locations = locations.clone();
    if !state.enabled {
        state.queued[index] = None;
        return assign(
            &mut state.panes[index],
            ProjectPlacesStatus::Disabled,
            None,
            None,
            Vec::new(),
        );
    }
    if !discovery_applies(kind, &folder, &locations) {
        state.queued[index] = None;
        return assign(
            &mut state.panes[index],
            ProjectPlacesStatus::NotApplicable,
            None,
            None,
            Vec::new(),
        );
    }
    state.queued[index] = Some(Job {
        generation,
        folder,
        locations,
    });
    assign(
        &mut state.panes[index],
        ProjectPlacesStatus::Pending,
        None,
        None,
        Vec::new(),
    )
}

fn finish_disabled(state: &mut State, running: &Running) -> Option<u64> {
    let pane = &mut state.panes[running.index];
    if pane.generation != running.job.generation {
        return None;
    }
    pane.started = None;
    assign(pane, ProjectPlacesStatus::Disabled, None, None, Vec::new())
}

fn assign_status(
    shared: &Shared,
    side: PaneSide,
    status: ProjectPlacesStatus,
    root: Option<VPath>,
    file: Option<VPath>,
    diagnostics: Vec<ProjectPlacesDiagnostic>,
) -> Option<u64> {
    let mut state = lock(&shared.inner);
    let pane = &mut state.panes[pane_index(side)];
    pane.started = None;
    pane.expired = false;
    assign(pane, status, root, file, diagnostics)
}

fn assign(
    pane: &mut Pane,
    status: ProjectPlacesStatus,
    root: Option<VPath>,
    file: Option<VPath>,
    diagnostics: Vec<ProjectPlacesDiagnostic>,
) -> Option<u64> {
    let next_root = root.as_ref().map(|path| VPathRepr::new(path.display()));
    let next_file = file.as_ref().map(|path| VPathRepr::new(path.display()));
    let changed = pane.view.status != status
        || pane.file != file
        || pane.view.root != next_root
        || pane.view.file != next_file
        || pane.view.diagnostics != diagnostics;
    if !changed {
        return None;
    }
    pane.revision = pane.revision.saturating_add(1);
    pane.file = file.clone();
    pane.view = view(status, pane.revision, root, file, diagnostics);
    Some(pane.revision)
}

fn emit(shared: &Shared, side: PaneSide, revision: Option<u64>) {
    let Some(revision) = revision else {
        return;
    };
    let _ = shared.events.send(TaggedEvent::ProjectPlacesChanged {
        pane: side,
        revision,
    });
}

fn invalidate_watch(shared: &Shared, path: &VPath) {
    lock_cache(&shared.cache).invalidate_watch(path);
    let Some(changed) = project_places_cache::owning_folder(path) else {
        return;
    };
    let refreshes = {
        let state = lock(&shared.inner);
        let mut queued = Vec::new();
        for (index, pane) in state.panes.iter().enumerate() {
            if !uses_folder(&pane.folder, &changed) {
                continue;
            }
            queued.push((
                side_of(index),
                pane.folder.clone(),
                pane.kind,
                pane.locations.clone(),
            ));
        }
        queued
    };
    for (side, folder, kind, locations) in refreshes {
        let revision = queue_request(shared, side, folder, kind, locations);
        emit(shared, side, revision);
    }
    shared.wake.notify_all();
}

fn uses_folder(folder: &VPath, ancestor: &VPath) -> bool {
    !ancestor.segments().is_empty() && folder.segments().starts_with(ancestor.segments())
}

/// Map a provider-relative watch path back onto the tab's logical path.
///
/// Identical paths stay unchanged. A drive mount's relative path is a suffix
/// of the logical path, so the drive segment is restored before cache lookup.
fn rejoin_watch_path(logical: &VPath, relative: &VPath, event: &VPath) -> VPath {
    let logical_segments = logical.segments();
    let relative_segments = relative.segments();
    let suffix = logical_segments
        .len()
        .saturating_sub(relative_segments.len());
    if logical_segments[suffix..] != *relative_segments {
        return event.clone();
    }
    let mut segments = logical_segments[..suffix].to_vec();
    segments.extend(event.segments().iter().cloned());
    VPath::from_segments(segments)
}

fn needs_worker(state: &State) -> bool {
    if state.spawned >= PANES {
        return false;
    }
    let queued = state.queued.iter().filter(|job| job.is_some()).count();
    let idle = state.spawned.saturating_sub(state.busy);
    queued > idle
}

fn elapsed(clock: &dyn crate::Clock, started: Instant) -> bool {
    clock.now().saturating_duration_since(started) >= PROJECT_DISCOVERY_DEADLINE
}

fn unavailable_diagnostics() -> Vec<ProjectPlacesDiagnostic> {
    vec![ProjectPlacesDiagnostic {
        index: None,
        field: ProjectPlacesField::File,
        line: None,
        message: "Discovery did not finish within 2 seconds".to_owned(),
    }]
}

fn side_of(index: usize) -> PaneSide {
    match index {
        0 => PaneSide::Left,
        _ => PaneSide::Right,
    }
}

fn lock_cache(cache: &Mutex<Cache>) -> MutexGuard<'_, Cache> {
    cache.lock().unwrap_or_else(PoisonError::into_inner)
}

fn cached_places(
    cache: &Mutex<Cache>,
    folder: &VPath,
    kind: ProviderKind,
    locations: &[crate::Location],
) -> Vec<ProjectSearchPlace> {
    let Some((root, document)) = ({
        let cache = lock_cache(cache);
        project_places_cache::read_cached_project(&cache, folder, kind, locations)
    }) else {
        return Vec::new();
    };
    document
        .place
        .into_iter()
        .enumerate()
        .filter_map(|(order, place)| {
            let destination = crate::project_places::append_target(&root, &place.target).ok()?;
            Some(ProjectSearchPlace {
                label: place.label,
                group: place.group,
                relative_target: place.target,
                root: root.clone(),
                destination,
                order,
            })
        })
        .collect()
}

fn view(
    status: ProjectPlacesStatus,
    generation: u64,
    root: Option<VPath>,
    file: Option<VPath>,
    diagnostics: Vec<ProjectPlacesDiagnostic>,
) -> ProjectPlacesState {
    ProjectPlacesState {
        status,
        root: root.map(|path| VPathRepr::new(path.display())),
        file: file.map(|path| VPathRepr::new(path.display())),
        revision: generation.to_string(),
        diagnostics,
    }
}

fn pane_index(side: PaneSide) -> usize {
    match side {
        PaneSide::Left => 0,
        PaneSide::Right => 1,
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Optional space-usage hook composed onto open folder watch observers.
/// Receives the tab's logical folder path and the batch of watch events whose
/// paths have been rejoined into logical workspace paths.
pub(super) type UsageWatchHook = Arc<dyn Fn(&VPath, &[quickthorn_vfs::WatchEvent]) + Send + Sync>;

fn compose_folder_watch_observer(
    logical: VPath,
    relative: VPath,
    project_hook: ProjectWatchHook,
    usage_hook: Option<UsageWatchHook>,
) -> crate::session::WatchBatchObserver {
    Arc::new(move |events: &[quickthorn_vfs::WatchEvent]| {
        for event in events {
            if let Some(name) = event.path.segments().last() {
                let display = name.display();
                if display == ".quickthorn" || display == "places.toml" {
                    project_hook(&rejoin_watch_path(&logical, &relative, &event.path));
                }
            }
        }
        if let Some(usage_hook) = usage_hook.as_ref() {
            let rejoined: Vec<quickthorn_vfs::WatchEvent> = events
                .iter()
                .map(|event| quickthorn_vfs::WatchEvent {
                    path: rejoin_watch_path(&logical, &relative, &event.path),
                    kind: event.kind,
                })
                .collect();
            usage_hook(&logical, &rejoined);
        }
    })
}

impl Pane {
    fn pending(generation: u64) -> Self {
        Self {
            generation,
            revision: 0,
            folder: VPath::root(),
            kind: ProviderKind::Unknown,
            locations: Vec::new(),
            started: None,
            expired: false,
            file: None,
            view: view(ProjectPlacesStatus::Pending, 0, None, None, Vec::new()),
        }
    }
}

#[cfg(test)]
mod watch_observer_tests {
    use super::*;
    use quickthorn_vfs::{WatchEvent, WatchEventKind};

    #[test]
    fn composed_observer_filters_project_places_and_forwards_all_to_usage_with_logical_paths() {
        let logical = VPath::parse("/C:/work/proj").expect("logical");
        let relative = VPath::parse("/work/proj").expect("relative");
        let project_seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        type UsageWatchBatchLog = Vec<(String, Vec<(String, WatchEventKind)>)>;
        let usage_seen: Arc<Mutex<UsageWatchBatchLog>> = Arc::new(Mutex::new(Vec::new()));

        let p_clone = Arc::clone(&project_seen);
        let project_hook: ProjectWatchHook = Arc::new(move |path| {
            lock(&p_clone).push(path.to_string());
        });
        let u_clone = Arc::clone(&usage_seen);
        let usage_hook: UsageWatchHook = Arc::new(move |folder, events| {
            lock(&u_clone).push((
                folder.to_string(),
                events
                    .iter()
                    .map(|e| (e.path.to_string(), e.kind))
                    .collect(),
            ));
        });

        let observer =
            compose_folder_watch_observer(logical, relative, project_hook, Some(usage_hook));
        observer(&[
            WatchEvent {
                path: VPath::parse("/work/proj/notes.txt").expect("path"),
                kind: WatchEventKind::Created,
            },
            WatchEvent {
                path: VPath::parse("/work/proj/.quickthorn").expect("path"),
                kind: WatchEventKind::Modified,
            },
            WatchEvent {
                path: VPath::parse("/work/proj/places.toml").expect("path"),
                kind: WatchEventKind::Deleted,
            },
        ]);

        assert_eq!(
            *lock(&project_seen),
            vec![
                "/C:/work/proj/.quickthorn".to_owned(),
                "/C:/work/proj/places.toml".to_owned(),
            ]
        );
        assert_eq!(
            *lock(&usage_seen),
            vec![(
                "/C:/work/proj".to_owned(),
                vec![
                    (
                        "/C:/work/proj/notes.txt".to_owned(),
                        WatchEventKind::Created
                    ),
                    (
                        "/C:/work/proj/.quickthorn".to_owned(),
                        WatchEventKind::Modified
                    ),
                    (
                        "/C:/work/proj/places.toml".to_owned(),
                        WatchEventKind::Deleted
                    ),
                ],
            )]
        );
    }
}

#[cfg(test)]
mod show_file_tests {
    use std::time::{Duration, Instant};

    use quickthorn_api::{FolderWorkStatus, PaneSide, ProjectPlacesStatus};
    use quickthorn_testkit::FakeVfs;
    use quickthorn_vfs::{MountTable, ProviderKind, VPath};

    use super::super::Workspace;

    /// A listing says it is finished a moment before its rows can be searched.
    /// Show looked in that moment and called the file missing.
    #[test]
    fn show_file_waits_until_the_finished_listing_can_be_searched() {
        let path = |text: &str| VPath::parse(text).expect("fixture path");
        let vfs = FakeVfs::builder()
            .dir("/project")
            .dir("/project/.quickthorn")
            .file("/project/.quickthorn/a-before.txt", 1)
            .file_with_content("/project/.quickthorn/places.toml", b"version = 2\n")
            .dir("/other")
            .build()
            .with_kind(ProviderKind::Local);
        let mut mounts = MountTable::new();
        mounts.mount(VPath::root(), std::sync::Arc::new(vfs));
        let mut workspace =
            Workspace::new(mounts, path("/project/.quickthorn"), path("/other")).expect("opens");
        let flag = |workspace: &Workspace, complete| {
            let tab = workspace.column(PaneSide::Left).active();
            tab.file()
                .expect("file tab")
                .session()
                .set_complete_flag_for_test(complete);
        };
        let deadline = Instant::now() + Duration::from_secs(30);
        while workspace.project_places_state(PaneSide::Left).status != ProjectPlacesStatus::Invalid
            || !workspace
                .column(PaneSide::Left)
                .active()
                .file()
                .expect("file tab")
                .session()
                .is_complete()
        {
            assert!(Instant::now() < deadline, "the fixture never settled");
            std::thread::yield_now();
        }

        flag(&workspace, false);
        let context = workspace.capture_folder_pane(PaneSide::Left);
        let shown = workspace
            .project_places_show_file(quickthorn_api::ProjectPlacesShowFileArgs { context })
            .expect("accepted");
        assert_eq!(shown.status, FolderWorkStatus::Pending, "{shown:?}");

        flag(&workspace, true);
        let shown = workspace
            .wait_folder_open(&shown.intent, Duration::from_secs(30))
            .expect("arrival");
        assert_eq!(shown.status, FolderWorkStatus::Opened, "{shown:?}");
        let row = workspace
            .column(PaneSide::Left)
            .active()
            .file()
            .expect("file tab")
            .cursor_row_within_epoch();
        assert_eq!(row.map(|row| row.name).as_deref(), Some("places.toml"));
    }
}
