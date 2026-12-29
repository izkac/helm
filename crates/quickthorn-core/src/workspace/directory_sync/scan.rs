//! Read-only recursive comparison. Provider calls never hold the window lock.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed},
        mpsc::Sender,
        Arc, Mutex, MutexGuard,
    },
    thread::{self, JoinHandle},
};

use quickthorn_api::{
    SyncAction, SyncClassification as Class, SyncCounts, SyncEntryKind as Kind, SyncPlanPreview,
    SyncPlanProgress, SyncPlanStatus, SyncRow, SyncRowFilter, SyncSetActionArgs, SyncStartArgs,
    SyncStatus, SyncWindowAnswer, MAX_SYNC_WINDOW_ROWS,
};
use quickthorn_vfs::{
    FileType, ListOptions, Metadata, MountedProvider, ProviderKind, VPath, VfsError, VfsName,
    VfsProvider,
};

use super::plan;

use crate::{
    diff::{hash_contents, hash_open_file},
    name_filter::glob_match,
    TaggedEvent,
};

const MAX_DEPTH: usize = 64;
const MAX_PATH_BYTES: usize = 4096;

#[derive(Clone)]
pub(super) struct Root {
    pub absolute: VPath,
    pub relative: VPath,
    pub provider: Arc<dyn VfsProvider + Send + Sync>,
    pub mounts: MountedProvider,
}

impl Root {
    pub fn path(&self, relative: &str) -> VPath {
        append(&self.relative, relative)
    }

    pub fn sync_directory(
        &self,
        relative: &str,
    ) -> quickthorn_vfs::Result<Box<dyn quickthorn_vfs::SyncDirectory + '_>> {
        self.provider
            .bind_sync_directory(&self.relative, &self.path(relative))
    }

    pub fn check_route(&self, relative: &str) -> Result<(), String> {
        let path = append(&self.absolute, relative);
        if let Some(ancestor) = self.mounts.descendant_mount_at(&self.absolute, &path) {
            return Err(format!("Synchronization excludes mounted entry {ancestor}"));
        }
        Ok(())
    }
}

pub(super) fn append(root: &VPath, relative: &str) -> VPath {
    let mut result = root.clone();
    for name in relative.split('/').filter(|name| !name.is_empty()) {
        result.push(VfsName::from(name));
    }
    result
}

pub(super) fn safe_component(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', ':', '\0'])
}

#[derive(Clone)]
pub(super) struct Observation {
    pub path: String,
    pub metadata: Option<Metadata>,
    pub issue: Option<String>,
    pub content: Option<blake3::Hash>,
}

type Tree = BTreeMap<String, Observation>;

#[derive(Clone)]
pub(super) struct Row {
    pub key: String,
    pub visible: bool,
    pub view: SyncRow,
    pub entries: [Option<Observation>; 2],
}

pub(super) struct State {
    pub status: SyncStatus,
    pub rows: Arc<Vec<Row>>,
    indices: Vec<usize>,
    different: Vec<usize>,
    issues: Vec<usize>,
    pub overrides: BTreeMap<String, SyncAction>,
    pub plan_status: SyncPlanStatus,
    plan_progress: Option<SyncPlanProgress>,
    preview: Option<SyncPlanPreview>,
    plan_error: Option<String>,
    current_job: Option<quickthorn_api::JobId>,
    completed_jobs: u32,
    pub unreadable: u32,
    pub root_metadata: [Option<Metadata>; 2],
}

struct Shared {
    session: u64,
    cancel: Arc<AtomicBool>,
    observed: [AtomicU32; 2],
    bytes: [AtomicU64; 2],
    state: Mutex<State>,
    events: Option<Sender<TaggedEvent>>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn publish(&self) {
        if let Some(events) = &self.events {
            let _ = events.send(TaggedEvent::SyncChanged {
                session: self.session,
            });
        }
    }
}

pub(crate) struct SyncSession {
    shared: Arc<Shared>,
    pub(super) roots: [Root; 2],
    pub(super) options: SyncStartArgs,
    scan_worker: JoinHandle<()>,
    plan_worker: Option<JoinHandle<()>>,
}

impl SyncSession {
    pub(super) fn start(
        session: u64,
        roots: [Root; 2],
        options: SyncStartArgs,
        events: Sender<TaggedEvent>,
    ) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            session,
            cancel: Arc::new(AtomicBool::new(false)),
            observed: Default::default(),
            bytes: Default::default(),
            state: Mutex::new(State::new()),
            events: Some(events),
        });
        let state = Arc::clone(&shared);
        let inputs = roots.clone();
        let settings = options.clone();
        let worker = thread::Builder::new()
            .name("quickthorn-sync".into())
            .spawn(move || scan(&inputs, &settings, &state))?;
        Ok(Self {
            shared,
            roots,
            options,
            scan_worker: worker,
            plan_worker: None,
        })
    }

    pub(crate) fn cancel(&self) {
        self.shared.cancel.store(true, Relaxed);
        let mut state = self.state();
        if state.status == SyncStatus::Scanning {
            state.status = SyncStatus::Cancelled;
            self.shared.publish();
        }
    }

    pub(crate) fn is_running(&self) -> bool {
        !self.scan_worker.is_finished()
            || self
                .plan_worker
                .as_ref()
                .is_some_and(|worker| !worker.is_finished())
    }

    pub(super) fn state(&self) -> MutexGuard<'_, State> {
        self.shared.lock()
    }

    pub(super) fn set_action(&self, args: SyncSetActionArgs) -> Result<(), String> {
        let mut state = self.state();
        if state.status != SyncStatus::Ready
            || matches!(
                state.plan_status,
                SyncPlanStatus::Preparing | SyncPlanStatus::Applying
            )
            || state.completed_jobs != 0
            || state.current_job.is_some()
        {
            return Err("Actions can be changed only on a finished, unapplied scan".into());
        }
        let row = state
            .rows
            .iter()
            .find(|row| row.visible && row.view.relative_path == args.relative_path)
            .ok_or("The selected row is outside the comparison")?;
        plan::validate_override(row, &self.options, args.action)?;
        if args.action == SyncAction::Automatic {
            state.overrides.remove(&args.relative_path);
        } else {
            state.overrides.insert(args.relative_path, args.action);
        }
        state.preview = None;
        state.plan_status = SyncPlanStatus::Idle;
        state.plan_error = None;
        self.shared.publish();
        Ok(())
    }

    pub(super) fn preview(&mut self, mounts: MountedProvider) -> Result<(), String> {
        {
            let mut state = self.state();
            if state.status == SyncStatus::Scanning
                || matches!(
                    state.plan_status,
                    SyncPlanStatus::Preparing | SyncPlanStatus::Applying | SyncPlanStatus::Applied
                )
                || state.completed_jobs != 0
                || state.current_job.is_some()
            {
                return Err("Wait for the scan to finish or start a new comparison".into());
            }
            if state.status != SyncStatus::Cancelled {
                self.shared.cancel.store(false, Relaxed);
            }
            state.plan_status = SyncPlanStatus::Preparing;
            state.plan_error = None;
            state.preview = None;
        }
        let shared = Arc::clone(&self.shared);
        let roots = self.roots.clone();
        let options = self.options.clone();
        self.launch("quickthorn-sync-preview", move || {
            let snapshot = shared.lock().observation_snapshot();
            let result = plan::seal(
                &snapshot,
                &roots,
                &options,
                &mounts,
                &shared.cancel,
                |progress| {
                    // Window polling samples this value without sending an event per file.
                    shared.lock().plan_progress = Some(progress);
                },
            );
            let mut state = shared.lock();
            state.plan_progress = None;
            match result {
                _ if snapshot.status != SyncStatus::Cancelled && shared.cancel.load(Relaxed) => {
                    state.fail("Plan preparation stopped. No files changed.".into());
                }
                Ok(plan) => {
                    state.preview = Some(plan.preview);
                    state.plan_status = SyncPlanStatus::Previewed;
                }
                Err(error) => state.fail(error),
            }
            shared.publish();
        })
    }

    pub(super) fn apply(
        &mut self,
        mounts: MountedProvider,
        engine: Option<Arc<quickthorn_ops::Engine>>,
        digest: &str,
    ) -> Result<(), String> {
        let (engine, overrides) = {
            let mut state = self.state();
            let Some(approved) = state.preview.as_ref().filter(|preview| {
                state.plan_status == SyncPlanStatus::Previewed && preview.plan_digest == digest
            }) else {
                return Err("The plan digest is missing or stale; review a new preview".into());
            };
            if let Some(reason) = &approved.blocked_reason {
                return Err(reason.clone());
            }
            if state.status != SyncStatus::Ready {
                return Err("Applying a plan requires a complete scan".into());
            }
            let engine = engine.ok_or("No file operation queue is attached")?;
            state.plan_status = SyncPlanStatus::Applying;
            state.plan_error = None;
            (engine, state.overrides.clone())
        };
        let shared = Arc::clone(&self.shared);
        let roots = self.roots.clone();
        let options = self.options.clone();
        let digest = digest.to_owned();
        self.launch("quickthorn-sync-apply", move || {
            let route_revision = mounts.routing_revision();
            let result = revalidate(&shared, &roots, &options, &mounts, overrides, &digest)
                .and_then(|plan| {
                    plan.execute(
                        &roots,
                        &engine,
                        &mounts,
                        route_revision,
                        &shared.cancel,
                        |job| {
                            let mut state = shared.lock();
                            state.current_job = job;
                            if job.is_none() {
                                state.completed_jobs += 1;
                            }
                            if let Some(job) = job.filter(|_| shared.cancel.load(Relaxed)) {
                                let _ = engine.cancel(job);
                            }
                            shared.publish();
                        },
                    )
                });
            let mut state = shared.lock();
            match result {
                Ok(()) => state.plan_status = SyncPlanStatus::Applied,
                Err(error) => state.fail(error),
            }
            shared.publish();
        })
    }

    fn launch(&mut self, name: &str, run: impl FnOnce() + Send + 'static) -> Result<(), String> {
        match thread::Builder::new().name(name.into()).spawn(run) {
            Ok(worker) => {
                self.plan_worker = Some(worker);
                Ok(())
            }
            Err(error) => {
                self.state().fail(error.to_string());
                self.shared.publish();
                Err(error.to_string())
            }
        }
    }

    pub(super) fn current_job(&self) -> Option<quickthorn_api::JobId> {
        let state = self.state();
        if state.plan_status == SyncPlanStatus::Applying {
            state.current_job
        } else {
            None
        }
    }

    pub(crate) fn window(&self, offset: u64, len: u32, show: SyncRowFilter) -> SyncWindowAnswer {
        let state = self.state();
        let indices = match show {
            SyncRowFilter::All => &state.indices,
            SyncRowFilter::Different => &state.different,
            SyncRowFilter::Issues => &state.issues,
        };
        let start = offset.min(indices.len() as u64) as usize;
        let end = start
            .saturating_add(len.min(MAX_SYNC_WINDOW_ROWS) as usize)
            .min(indices.len());
        SyncWindowAnswer {
            session: self.shared.session,
            left: self.roots[0].absolute.display().into(),
            right: self.roots[1].absolute.display().into(),
            status: state.status,
            observed_entries: std::array::from_fn(|side| self.shared.observed[side].load(Relaxed)),
            bytes_read: std::array::from_fn(|side| self.shared.bytes[side].load(Relaxed)),
            unreadable: state.unreadable,
            total_rows: indices.len() as u32,
            counts: SyncCounts {
                all: state.indices.len() as u32,
                different: state.different.len() as u32,
                issues: state.issues.len() as u32,
            },
            offset,
            rows: indices[start..end]
                .iter()
                .map(|&index| {
                    let row = &state.rows[index];
                    let mut view = row.view.clone();
                    view.action = plan::selected(row, &self.options, &state);
                    view
                })
                .collect(),
            plan_status: state.plan_status,
            plan_progress: state.plan_progress,
            preview: state.preview.clone(),
            plan_error: state.plan_error.clone(),
            current_job: state.current_job,
            completed_jobs: state.completed_jobs,
        }
    }
}

impl Drop for SyncSession {
    fn drop(&mut self) {
        self.shared.cancel.store(true, Relaxed);
    }
}

impl State {
    fn new() -> Self {
        Self {
            status: SyncStatus::Scanning,
            rows: Arc::default(),
            indices: Vec::new(),
            different: Vec::new(),
            issues: Vec::new(),
            root_metadata: [None, None],
            unreadable: 0,
            overrides: BTreeMap::new(),
            plan_status: SyncPlanStatus::Idle,
            plan_progress: None,
            preview: None,
            plan_error: None,
            current_job: None,
            completed_jobs: 0,
        }
    }

    fn append(&mut self, rows: &mut Vec<Row>) {
        let start = self.rows.len();
        for (index, row) in rows.iter().enumerate().filter(|(_, row)| row.visible) {
            self.indices.push(start + index);
            if !matches!(
                row.view.classification,
                Class::EqualContent | Class::EqualMetadata
            ) {
                self.different.push(start + index);
            }
            if matches!(
                row.view.classification,
                Class::Unreadable | Class::TypeConflict
            ) {
                self.issues.push(start + index);
            }
        }
        Arc::make_mut(&mut self.rows).append(rows);
    }

    fn observation_snapshot(&self) -> Self {
        Self {
            status: self.status,
            rows: Arc::clone(&self.rows),
            root_metadata: self.root_metadata.clone(),
            unreadable: self.unreadable,
            overrides: self.overrides.clone(),
            ..Self::new()
        }
    }

    fn fail(&mut self, error: String) {
        self.plan_status = SyncPlanStatus::Failed;
        self.plan_error = Some(error);
    }
}

fn revalidate(
    shared: &Shared,
    roots: &[Root; 2],
    options: &SyncStartArgs,
    mounts: &MountedProvider,
    overrides: BTreeMap<String, SyncAction>,
    digest: &str,
) -> Result<plan::Plan, String> {
    let scratch = Shared {
        session: shared.session,
        cancel: Arc::clone(&shared.cancel),
        observed: Default::default(),
        bytes: Default::default(),
        state: Mutex::new(State::new()),
        events: None,
    };
    scan(roots, options, &scratch);
    let mut state = scratch.lock();
    if state.status != SyncStatus::Ready {
        return Err("The refreshed scan is incomplete; compare again".into());
    }
    state.overrides = overrides;
    let current = plan::seal(&state, roots, options, mounts, &shared.cancel, |_| {})
        .map_err(|error| format!("Cannot revalidate plan digest: {error}"))?;
    if current.preview.plan_digest != digest || current.preview.deletions_blocked {
        return Err("The plan digest changed after review; compare again".into());
    }
    Ok(current)
}

fn scan(roots: &[Root; 2], options: &SyncStartArgs, shared: &Shared) {
    let fold = roots
        .iter()
        .any(|root| root.provider.case_insensitive_names(&root.relative));
    let [left, right] = thread::scope(|scope| {
        let right = thread::Builder::new()
            .name("quickthorn-sync-right".into())
            .spawn_scoped(scope, || walk(&roots[1], options, shared, 1, fold));
        let left = walk(&roots[0], options, shared, 0, fold);
        let right = match right {
            Ok(worker) => worker
                .join()
                .unwrap_or_else(|_| failed_tree("Directory scan worker stopped")),
            Err(error) => failed_tree(&error.to_string()),
        };
        [left, right]
    });
    let mut status = if left.1 || right.1 {
        SyncStatus::Truncated
    } else {
        SyncStatus::Ready
    };
    let [left, right] = [left.0, right.0];
    let root_metadata = [
        left.get("").and_then(|item| item.metadata.clone()),
        right.get("").and_then(|item| item.metadata.clone()),
    ];
    let mut blocked = BTreeSet::new();
    let mut batch = Vec::new();
    let mut unreadable = 0;
    let pattern: Option<Vec<char>> = options.filter.as_ref().map(|pattern| {
        if fold {
            pattern.to_lowercase().chars().collect()
        } else {
            pattern.chars().collect()
        }
    });
    // Both trees are already sorted. Consume them in order instead of
    // allocating another copy of every key before publishing the first row.
    let mut left = left.into_iter().peekable();
    let mut right = right.into_iter().peekable();
    let pairs = std::iter::from_fn(|| {
        let take_right = match (left.peek(), right.peek()) {
            (Some((a, _)), Some((b, _))) => a > b,
            (None, _) => true,
            _ => false,
        };
        if take_right {
            let (key, item) = right.next()?;
            return Some((key, [None, Some(item)]));
        }
        let (key, item) = left.next()?;
        let other = right
            .next_if(|(name, _)| name == &key)
            .map(|(_, item)| item);
        Some((key, [Some(item), other]))
    });
    for (index, (key, entries)) in pairs.enumerate() {
        if shared.cancel.load(Relaxed) {
            status = SyncStatus::Cancelled;
            break;
        }
        // Never wrap the wire counts, even when the two trees are disjoint.
        if index == u32::MAX as usize {
            status = SyncStatus::Truncated;
            break;
        }
        let under_blocked = parents(&key).any(|parent| blocked.contains(parent));
        let mut row = classify(entries, options, under_blocked);
        if row.view.classification == Class::Unreadable {
            unreadable += 1;
        }
        if matches!(
            row.view.classification,
            Class::Unreadable | Class::TypeConflict
        ) {
            blocked.insert(key.clone());
        }
        row.visible = row.view.classification == Class::Unreadable
            || (!key.is_empty()
                && pattern.as_ref().is_none_or(|pattern| {
                    glob_match(
                        pattern,
                        &key.rsplit('/')
                            .next()
                            .unwrap_or("")
                            .chars()
                            .collect::<Vec<_>>(),
                    )
                }));
        row.key = key;
        if under_blocked {
            row.view.issue = Some("An enclosing directory could not be compared safely".into());
        }
        batch.push(row);
        if batch.len() == MAX_SYNC_WINDOW_ROWS as usize {
            let mut state = shared.lock();
            if state.status == SyncStatus::Cancelled {
                break;
            }
            state.unreadable = unreadable;
            state.append(&mut batch);
            shared.publish();
        }
    }
    let mut state = shared.lock();
    if state.status != SyncStatus::Cancelled {
        state.append(&mut batch);
        state.unreadable = unreadable;
        state.root_metadata = root_metadata;
        state.status = status;
    }
    shared.publish();
}

pub(super) fn parents(path: &str) -> impl Iterator<Item = &str> {
    let mut current = Some(path);
    std::iter::from_fn(move || {
        let path = current?;
        current = if path.is_empty() {
            None
        } else {
            Some(path.rsplit_once('/').map_or("", |(parent, _)| parent))
        };
        Some(path)
    })
}

fn failed_tree(reason: &str) -> (Tree, bool) {
    (
        BTreeMap::from([(
            "".into(),
            Observation {
                path: String::new(),
                metadata: None,
                issue: Some(reason.into()),
                content: None,
            },
        )]),
        false,
    )
}

fn walk(
    root: &Root,
    options: &SyncStartArgs,
    shared: &Shared,
    side: usize,
    fold: bool,
) -> (Tree, bool) {
    let caps = root.provider.capabilities();
    let metadata = if caps.metadata_no_follow {
        for end in 0..root.relative.segments().len() {
            let path = VPath::from_segments(root.relative.segments()[..end].to_vec());
            match root.provider.metadata_no_follow(&path) {
                Ok(meta) if meta.is_dir() => {}
                Ok(_) => return failed_tree("The root traverses a link or non-directory"),
                Err(error) => return failed_tree(&error.to_string()),
            }
        }
        root.provider.metadata_no_follow(&root.relative)
    } else {
        root.provider.metadata(&root.relative)
    };
    let metadata = match metadata {
        Ok(metadata) if metadata.is_dir() => metadata,
        Ok(_) => return failed_tree("The root is not a regular directory"),
        Err(error) => return failed_tree(&error.to_string()),
    };
    let mut tree = BTreeMap::new();
    tree.insert(
        String::new(),
        Observation {
            path: String::new(),
            metadata: Some(metadata),
            issue: None,
            content: None,
        },
    );
    let mut pending = vec![(String::new(), String::new(), 0)];
    // The only implicit ceiling is the representation of observed_entries.
    let limit = options.entry_limit.unwrap_or(u32::MAX);
    let mut observed = 0;
    while let Some((key, path, depth)) = pending.pop() {
        if shared.cancel.load(Relaxed) {
            break;
        }
        if tree.get(&key).is_some_and(|item| item.issue.is_some()) {
            continue;
        }
        let directory = root.path(&path);
        if let Err(error) = root.check_route(&path) {
            mark_issue(&mut tree, &key, error);
            continue;
        }
        if caps.metadata_no_follow {
            match root.provider.metadata_no_follow(&directory) {
                Ok(current) if current.is_dir() => {}
                Ok(_) => {
                    mark_issue(
                        &mut tree,
                        &key,
                        "The directory changed during the scan".into(),
                    );
                    continue;
                }
                Err(error) => {
                    mark_issue(&mut tree, &key, error.to_string());
                    continue;
                }
            }
        }
        let binding = match root.sync_directory(&path) {
            Ok(binding) => Some(binding),
            Err(VfsError::Unsupported { .. }) if root.provider.kind() == ProviderKind::Archive => {
                None
            }
            Err(error) => {
                mark_issue(&mut tree, &key, error.to_string());
                continue;
            }
        };
        let (provider, list_path) = binding
            .as_ref()
            .map_or((&*root.provider as &dyn VfsProvider, &directory), |bound| {
                (bound.provider(), bound.directory())
            });
        let mut list = match match &binding {
            Some(bound) => bound.list(),
            None => provider.list(
                list_path,
                ListOptions {
                    max_workers: Some(0),
                    ..ListOptions::default()
                },
            ),
        } {
            Ok(list) => list,
            Err(error) => {
                mark_issue(&mut tree, &key, error.to_string());
                continue;
            }
        };
        while !shared.cancel.load(Relaxed) {
            let Some(entry) = list.next() else { break };
            if observed == limit {
                return (tree, true);
            }
            observed += 1;
            shared.observed[side].store(observed, Relaxed);
            if observed % MAX_SYNC_WINDOW_ROWS == 0 {
                shared.publish();
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    mark_issue(&mut tree, &key, error.to_string());
                    continue;
                }
            };
            let Some(name) = entry
                .name
                .as_os_str()
                .to_str()
                .filter(|name| safe_component(name))
            else {
                mark_issue(
                    &mut tree,
                    &key,
                    "The provider returned an unsafe or non-Unicode entry name".into(),
                );
                continue;
            };
            let child = join_relative(&path, name);
            if child.len() > MAX_PATH_BYTES {
                return (tree, true);
            }
            let folded;
            let name = if fold {
                folded = name.to_lowercase();
                &folded
            } else {
                name
            };
            let child_key = join_relative(&key, name);
            let leaf = append(list_path, child.rsplit('/').next().unwrap_or(&child));
            let boundary = root.check_route(&child).and_then(|()| {
                binding
                    .as_ref()
                    .map_or(Ok(()), |bound| bound.check_leaf(&leaf))
                    .map_err(|error| error.to_string())
            });
            let is_dir = entry.metadata.is_dir();
            let safe_to_descend = boundary.is_ok();
            let mut item = Observation {
                path: child.clone(),
                metadata: safe_to_descend.then_some(entry.metadata),
                issue: boundary.err(),
                content: None,
            };
            if item.metadata.as_ref().is_some_and(Metadata::is_symlink) {
                item.issue = Some("Symbolic links are excluded from synchronization".into());
            } else if safe_to_descend && options.by_content && provider.is_online_only(&leaf) {
                item.issue = Some(
                    "This file is online only. Comparing its content would download it".into(),
                );
            } else if safe_to_descend && options.by_content && !is_dir {
                let expected = item.metadata.as_ref().map_or(0, |m| m.size);
                let hash = if let Some(bound) = &binding {
                    bound
                        .read_file(&leaf)
                        .map_err(|error| error.to_string())
                        .and_then(|(handle, _)| {
                            hash_open_file(handle, expected, &shared.cancel, &shared.bytes[side])
                        })
                } else {
                    hash_contents(
                        provider,
                        &leaf,
                        expected,
                        &shared.cancel,
                        &shared.bytes[side],
                    )
                };
                match hash {
                    Ok((hash, size))
                        if item
                            .metadata
                            .as_ref()
                            .is_some_and(|metadata| metadata.size == size) =>
                    {
                        item.content = Some(hash)
                    }
                    Ok(_) => item.issue = Some("File size changed during the scan".into()),
                    Err(error) => item.issue = Some(error),
                }
            }
            match tree.entry(child_key.clone()) {
                std::collections::btree_map::Entry::Vacant(slot) => {
                    slot.insert(item);
                    if is_dir && safe_to_descend && options.subdirs {
                        if depth == MAX_DEPTH {
                            return (tree, true);
                        }
                        pending.push((child_key, child, depth + 1));
                    }
                }
                std::collections::btree_map::Entry::Occupied(mut slot) => {
                    slot.get_mut().issue = Some("Multiple entries resolve to the same name".into());
                }
            }
        }
    }
    for mount in root.mounts.nested_mount_points(&root.absolute) {
        let relative = &mount.segments()[root.absolute.segments().len()..];
        let Some(parts) = relative
            .iter()
            .map(|name| name.as_os_str().to_str())
            .collect::<Option<Vec<_>>>()
        else {
            mark_issue(
                &mut tree,
                "",
                "A descendant provider mount has an unrepresentable name".into(),
            );
            continue;
        };
        let path = parts.join("/");
        let key = if fold {
            path.to_lowercase()
        } else {
            path.clone()
        };
        if tree.contains_key(&key) {
            continue;
        }
        if tree.len() > limit as usize {
            return (tree, true);
        }
        tree.insert(
            key,
            Observation {
                path,
                metadata: None,
                issue: Some(format!("Synchronization excludes mounted entry {mount}")),
                content: None,
            },
        );
    }
    (tree, false)
}

fn mark_issue(tree: &mut Tree, key: &str, reason: String) {
    if let Some(item) = tree.get_mut(key) {
        item.issue = Some(reason);
    }
}

fn join_relative(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_owned()
    } else {
        format!("{parent}/{name}")
    }
}

fn classify(entries: [Option<Observation>; 2], options: &SyncStartArgs, blocked: bool) -> Row {
    let [left, right] = entries.each_ref().map(Option::as_ref);
    let [a, b] = entries
        .each_ref()
        .map(|entry| entry.as_ref().and_then(|entry| entry.metadata.as_ref()));
    let issue = left
        .and_then(|item| item.issue.clone())
        .or_else(|| right.and_then(|item| item.issue.clone()));
    let classification = if blocked || issue.is_some() {
        Class::Unreadable
    } else {
        match (a, b) {
            (Some(_), None) => Class::LeftOnly,
            (None, Some(_)) => Class::RightOnly,
            (Some(a), Some(b)) if a.file_type != b.file_type => Class::TypeConflict,
            (Some(a), Some(_)) if a.is_dir() => Class::EqualMetadata,
            (Some(_), Some(_)) if options.by_content => {
                if left.and_then(|item| item.content) == right.and_then(|item| item.content) {
                    Class::EqualContent
                } else {
                    Class::ContentDiffers
                }
            }
            (Some(a), Some(b)) => compare_metadata(a, b, options),
            (None, None) => Class::Unreadable,
        }
    };
    let view = SyncRow {
        relative_path: left
            .or(right)
            .map_or_else(String::new, |item| item.path.clone()),
        classification,
        kinds: [a, b].map(|item| {
            item.map(|item| match item.file_type {
                FileType::File => Kind::File,
                FileType::Dir => Kind::Directory,
                FileType::Symlink { .. } => Kind::Link,
            })
        }),
        size_bytes: [a, b].map(|item| {
            item.filter(|item| item.file_type == FileType::File)
                .map(|item| item.size)
        }),
        mtimes: [a, b].map(|item| item.and_then(|item| item.mtime)),
        issue,
        action: SyncAction::Skip,
    };
    Row {
        key: String::new(),
        visible: false,
        view,
        entries,
    }
}

fn compare_metadata(a: &Metadata, b: &Metadata, options: &SyncStartArgs) -> Class {
    if options.ignore_date {
        return if a.size == b.size {
            Class::EqualMetadata
        } else {
            Class::MetadataDiffers
        };
    }
    match (a.mtime, b.mtime) {
        (Some(left), Some(right)) if left.abs_diff(right) > options.timestamp_tolerance_secs => {
            if left > right {
                Class::LeftNewer
            } else {
                Class::RightNewer
            }
        }
        (Some(_), Some(_)) if a.size == b.size => Class::EqualMetadata,
        _ => Class::MetadataDiffers,
    }
}
