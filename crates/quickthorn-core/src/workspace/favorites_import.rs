//! One logical preview, a bounded physical executor, and no target I/O.
use super::Workspace;
use crate::favorite_store::selection_limits;
use crate::favorites_interchange::{self as interchange, ClassifiedFavoritesSource};
use crate::{ConnectionStore, DynamicResolutionRequest, FavoriteStore};
use quickthorn_api::{
    FavoritePlace, FavoriteTarget, FavoritesImportApplyArgs, FavoritesImportBound as Bound,
    FavoritesImportCancelled, FavoritesImportConnectionMatchesWindow, FavoritesImportNoteKind,
    FavoritesImportOptionField as Field, FavoritesImportPreviewArgs, FavoritesImportPreviewWindow,
    FavoritesImportSource as Source, FavoritesImportStarted, FavoritesImportState as State,
    FavoritesImportStatus as Status, FavoritesInterchangeError as Error,
    FAVORITES_IMPORT_DEFAULT_LEN, FAVORITES_IMPORT_MAX_CANDIDATES, FAVORITES_IMPORT_MAX_LEN,
    FAVORITES_IMPORT_MAX_REPORTS,
};
use quickthorn_platform::quick_access::{
    OsQuickAccess, QuickAccessProbe, QuickAccessRequest, MAX_BUDGET,
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    thread::JoinHandle,
    time::Instant,
};

const MAX_WORKERS: usize = 2;

/// The physical favorites-import source workers that the workspaces sharing
/// this pool may run at once (two). A permit belongs to the worker thread, so
/// it stays taken after the workspace that started the worker is dropped.
///
/// Every workspace uses [`FavoritesImportWorkers::process`] unless it is
/// given its own pool, which tests do so that parallel tests in one process
/// cannot take each other's permits.
#[derive(Clone, Debug)]
pub struct FavoritesImportWorkers(Arc<AtomicUsize>);
impl Default for FavoritesImportWorkers {
    /// A new, empty pool (not the process-wide one).
    fn default() -> Self {
        Self(Arc::new(AtomicUsize::new(0)))
    }
}
impl FavoritesImportWorkers {
    /// The process-wide pool every workspace uses by default.
    pub fn process() -> Self {
        static PROCESS: std::sync::LazyLock<FavoritesImportWorkers> =
            std::sync::LazyLock::new(FavoritesImportWorkers::default);
        PROCESS.clone()
    }
    /// Workers currently holding a permit.
    pub fn occupied(&self) -> usize {
        self.0.load(Ordering::Acquire)
    }
    fn acquire(&self) -> Option<Permit> {
        self.0
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < MAX_WORKERS).then_some(n + 1)
            })
            .ok()
            .map(|_| Permit(self.0.clone()))
    }
}
struct Permit(Arc<AtomicUsize>);
impl Drop for Permit {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(super) struct ReadyPreview {
    pub(super) source: ClassifiedFavoritesSource,
    candidate_positions: HashMap<String, usize>,
    pub(super) store_revision: String,
    pub(super) digest: String,
    pub(super) connections_revision: String,
    counts: BTreeMap<Status, u64>,
    note_counts: BTreeMap<FavoritesImportNoteKind, u64>,
    limits_exceeded: bool,
}
struct Preview {
    id: String,
    args: FavoritesImportPreviewArgs,
    result: Option<Result<Arc<ReadyPreview>, Error>>,
    cancel: Arc<AtomicBool>,
    explorer: QuickAccessRequest,
    deadline: Option<Instant>,
}
struct Work {
    id: String,
    args: FavoritesImportPreviewArgs,
    store: FavoriteStore,
    connections: Option<ConnectionStore>,
    resolution: DynamicResolutionRequest,
    probe: Arc<dyn QuickAccessProbe>,
    explorer: QuickAccessRequest,
    cancel: Arc<AtomicBool>,
    started: Instant,
}
struct Worker {
    id: String,
    handle: JoinHandle<Completed>,
    cancel: Arc<AtomicBool>,
    explorer: QuickAccessRequest,
}
struct Completed {
    finished: Instant,
    result: Result<Arc<ReadyPreview>, Error>,
}
pub(super) struct ImportPreviews {
    active: Option<Preview>,
    queued: Option<Work>,
    workers: Vec<Worker>,
    probe: Arc<dyn QuickAccessProbe>,
    pool: FavoritesImportWorkers,
}
impl Default for ImportPreviews {
    fn default() -> Self {
        Self {
            active: None,
            queued: None,
            workers: Vec::new(),
            probe: Arc::new(OsQuickAccess),
            pool: FavoritesImportWorkers::process(),
        }
    }
}
impl Drop for ImportPreviews {
    fn drop(&mut self) {
        self.discard();
        for worker in &self.workers {
            worker.cancel.store(true, Ordering::Release);
            worker.explorer.cancel();
        }
    }
}
impl ImportPreviews {
    fn discard(&mut self) {
        self.queued = None;
        if let Some(active) = self.active.take() {
            active.cancel.store(true, Ordering::Release);
            active.explorer.cancel();
        }
    }
    fn poll(&mut self) {
        let mut index = 0;
        while index < self.workers.len() {
            if !self.workers[index].handle.is_finished() {
                index += 1;
                continue;
            }
            let worker = self.workers.swap_remove(index);
            let completed = worker.handle.join().unwrap_or(Completed {
                finished: Instant::now(),
                result: Err(Error::StoreLoadFailed),
            });
            if let Some(active) = &mut self.active {
                if active.id == worker.id && !active.cancel.load(Ordering::Acquire) {
                    if active
                        .deadline
                        .is_some_and(|deadline| completed.finished >= deadline)
                    {
                        active.cancel.store(true, Ordering::Release);
                        active.explorer.cancel();
                        active.result = Some(Err(Error::Timeout));
                    } else {
                        active.result = Some(completed.result);
                    }
                }
            }
        }
        if let Some(active) = &mut self.active {
            if active.result.is_none()
                && active
                    .deadline
                    .is_some_and(|deadline| Instant::now() >= deadline)
            {
                active.cancel.store(true, Ordering::Release);
                active.explorer.cancel();
                active.result = Some(Err(Error::Timeout));
                self.queued = None;
            }
        }
        if self.queued.is_none() || self.workers.len() >= MAX_WORKERS {
            return;
        }
        let Some(permit) = self.pool.acquire() else {
            return;
        };
        let Some(work) = self.queued.take() else {
            return;
        };
        let id = work.id.clone();
        let cancel = work.cancel.clone();
        let explorer = work.explorer.clone();
        let spawned = std::thread::Builder::new()
            .name("favorites-import".into())
            .spawn(move || {
                let _permit = permit;
                let result = work.compute().map(Arc::new);
                Completed {
                    finished: Instant::now(),
                    result,
                }
            });
        match spawned {
            Ok(handle) => self.workers.push(Worker {
                id,
                handle,
                cancel,
                explorer,
            }),
            Err(_) => {
                if let Some(active) = &mut self.active {
                    active.result = Some(Err(Error::StoreLoadFailed));
                }
            }
        }
    }
}
impl Work {
    fn compute(mut self) -> Result<ReadyPreview, Error> {
        self.check_cancel()?;
        let snapshot = self.store.load_import_snapshot()?;
        self.check_cancel()?;
        let (connections, connections_revision) = match &self.connections {
            Some(store) => store.load_import_snapshot()?,
            None => (Vec::new(), blake3::hash(&[]).to_hex().to_string()),
        };
        self.check_cancel()?;
        let (parsed, digest) = if self.args.source == Source::Explorer {
            let remaining = MAX_BUDGET.saturating_sub(self.started.elapsed());
            if remaining.is_zero() {
                return Err(Error::Timeout);
            }
            // Preserve cancellation across queue wait while reducing the native budget.
            let mut request = self.explorer.clone();
            request.budget = remaining;
            // The workspace request is checked below and native calls are themselves bounded.
            if self.explorer.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let (parsed, digest) =
                interchange::probe_explorer_source_with_digest(self.probe.as_ref(), &request)?;
            self.check_cancel()?;
            (parsed, digest)
        } else {
            let path = self
                .args
                .path
                .as_deref()
                .ok_or_else(|| invalid(Field::SourcePath))?;
            let bytes = interchange::read_source_file(&PathBuf::from(path), self.args.source)?;
            self.check_cancel()?;
            let digest = blake3::hash(&bytes).to_hex().to_string();
            let parsed = match self.args.source {
                Source::TotalCommander => {
                    interchange::parse_total_commander(&bytes, &self.args.options)?
                }
                Source::DoubleCommander => interchange::parse_double_commander(&bytes)?,
                Source::Gtk => interchange::parse_gtk_bookmarks(&bytes)?,
                Source::Quickthorn => interchange::parse_quickthorn_favorites(&bytes)?,
                Source::Explorer => return Err(invalid(Field::SourcePath)),
            };
            (parsed, digest)
        };
        self.check_cancel()?;
        let mut source = interchange::classify_favorites_source(
            parsed,
            &snapshot,
            &connections,
            &self.args.options,
            interchange::ImportPlatform::current(),
            &mut self.resolution,
        )?;
        self.check_cancel()?;
        let mut counts = BTreeMap::new();
        let mut note_counts = BTreeMap::new();
        let mut selected = Vec::new();
        let mut candidate_positions = HashMap::with_capacity(source.candidates.len());
        for (index, candidate) in source.candidates.iter().enumerate() {
            let row = candidate.metadata();
            candidate_positions.insert(row.id.clone(), index);
            *counts.entry(row.status).or_default() += 1;
            for note in &row.notes {
                count_note(&mut note_counts, note);
            }
            if row.selected {
                selected.push(index);
            }
        }
        let limits = selection_limits(&snapshot, &source, &selected)?;
        let limits_exceeded = !limits.is_empty();
        for exceeded in limits {
            let name = match exceeded.bound {
                Bound::Favorites => "favorites",
                Bound::Groups => "groups",
                _ => "store bytes",
            };
            source.reports.push(quickthorn_api::FavoritesImportNote {
                kind: FavoritesImportNoteKind::StoreLimitExceeded,
                detail: Some(format!(
                    "{name}: {} over limit {}",
                    exceeded.excess, exceeded.limit
                )),
            });
        }
        source.reports = bounded_source_reports(std::mem::take(&mut source.reports))?;
        for note in &source.reports {
            count_note(&mut note_counts, note);
        }
        let store_revision = snapshot.revision();
        Ok(ReadyPreview {
            source,
            candidate_positions,
            store_revision,
            digest,
            connections_revision,
            counts,
            note_counts,
            limits_exceeded,
        })
    }
    fn check_cancel(&self) -> Result<(), Error> {
        if self.cancel.load(Ordering::Acquire) || self.explorer.is_cancelled() {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }
}
fn removal_weight(note: &quickthorn_api::FavoritesImportNote) -> Option<u64> {
    matches!(
        note.kind,
        FavoritesImportNoteKind::ControlsRemoved
            | FavoritesImportNoteKind::BidiRemoved
            | FavoritesImportNoteKind::AcceleratorRemoved
    )
    .then(|| note.detail.as_deref().and_then(|n| n.parse::<u64>().ok()))
    .flatten()
}

fn bounded_source_reports(
    reports: Vec<quickthorn_api::FavoritesImportNote>,
) -> Result<Vec<quickthorn_api::FavoritesImportNote>, Error> {
    let mut result: Vec<quickthorn_api::FavoritesImportNote> =
        Vec::with_capacity(reports.len().min(FAVORITES_IMPORT_MAX_REPORTS));
    let mut numeric = BTreeMap::<FavoritesImportNoteKind, (usize, u64)>::new();
    for report in reports {
        if let Some(weight) = removal_weight(&report) {
            if let Some((index, total)) = numeric.get_mut(&report.kind) {
                // Removal counts come from bounded source characters, so their
                // full aggregate fits u64 just as the global note totals do.
                *total += weight;
                result[*index].detail = Some(total.to_string());
                continue;
            }
            numeric.insert(report.kind, (result.len(), weight));
        }
        if result.len() == FAVORITES_IMPORT_MAX_REPORTS {
            return Err(Error::LimitExceeded {
                bound: Bound::SourceReports,
                limit: FAVORITES_IMPORT_MAX_REPORTS as u64,
            });
        }
        result.push(report);
    }
    Ok(result)
}

fn count_note(
    totals: &mut BTreeMap<FavoritesImportNoteKind, u64>,
    note: &quickthorn_api::FavoritesImportNote,
) {
    let weight = removal_weight(note).unwrap_or(1);
    let total = totals.entry(note.kind).or_default();
    *total = total.saturating_add(weight);
}
fn invalid(field: Field) -> Error {
    Error::InvalidOptions { field }
}
fn valid_preview(id: &str) -> bool {
    id.strip_prefix("import:c").is_some_and(|s| {
        s.len() == 16
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}
fn validate_revision(revision: &str) -> bool {
    if revision.len() > 37 {
        return false;
    }
    revision.split_once(':').is_some_and(|(number, hash)| {
        !number.is_empty()
            && number.bytes().all(|b| b.is_ascii_digit())
            && number.parse::<u64>().is_ok()
            && (number == "0" || !number.starts_with('0'))
            && hash.len() == 16
            && hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}
pub fn validate_favorites_import_bindings(
    preview: &str,
    revision: &str,
    digest: Option<&str>,
) -> Result<(), Error> {
    if !valid_preview(preview) {
        return Err(invalid(Field::Preview));
    }
    if !validate_revision(revision) {
        return Err(invalid(Field::ExpectedRevision));
    }
    if digest.is_some_and(|s| {
        s.len() != 64
            || !s
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }) {
        return Err(invalid(Field::ExpectedDigest));
    }
    Ok(())
}
impl Workspace {
    pub(super) fn favorites_import_ready(&self) -> bool {
        self.import_previews
            .active
            .as_ref()
            .is_some_and(|p| matches!(p.result, Some(Ok(_))))
    }
    pub(super) fn favorites_import_active(&self) -> bool {
        self.import_previews.active.is_some()
    }
    pub fn prepare_favorites_import_apply(
        &mut self,
        args: &FavoritesImportApplyArgs,
    ) -> Result<FavoritesImportWrite, Error> {
        let store = self.hotlist_store.clone().ok_or(Error::NoStore)?;
        if self.check_favorite_cache().is_err() {
            return Err(Error::StoreLoadFailed);
        }
        let selection = self.prepare_favorites_import_selection(args)?;
        if selection.selected.is_empty() {
            return Err(Error::NothingSelected);
        }
        Ok(FavoritesImportWrite {
            store,
            connections: self.connection_store.clone(),
            selection,
        })
    }

    pub fn finish_favorites_import_apply(
        &mut self,
        outcome: Result<FavoritesImportWriteOutcome, Error>,
    ) -> Result<quickthorn_api::FavoritesImportApplied, Error> {
        let outcome = outcome?;
        let mutation = self
            .finish_favorite_write(Ok(outcome.write))
            .map_err(|_| Error::StoreLoadFailed)?;
        Ok(quickthorn_api::FavoritesImportApplied {
            preview: outcome.preview,
            favorite_ids: outcome.favorite_ids,
            group_ids: outcome.group_ids,
            revision: mutation.revision,
            undo_token: mutation.undo_token,
        })
    }

    /// Capture a validated selection for the durable apply preparation. Store
    /// limits and revisions must be rechecked by its locked transaction.
    pub fn prepare_favorites_import_selection(
        &mut self,
        args: &FavoritesImportApplyArgs,
    ) -> Result<FavoritesImportSelection, Error> {
        validate_favorites_import_bindings(&args.preview, &args.expected_revision, None)?;
        self.import_previews.poll();
        let active = self
            .import_previews
            .active
            .as_ref()
            .filter(|p| p.id == args.preview)
            .ok_or_else(|| Error::StalePreview {
                preview: args.preview.clone(),
            })?;
        let ready = active
            .result
            .as_ref()
            .ok_or_else(|| invalid(Field::Preview))?
            .as_ref()
            .map_err(Clone::clone)?
            .clone();
        if args.expected_revision != ready.store_revision {
            return Err(Error::RevisionConflict {
                expected: args.expected_revision.clone(),
                current: ready.store_revision.clone(),
            });
        }
        let selected = select_favorites_import_candidates(&ready.source, args)?;
        Ok(FavoritesImportSelection {
            preview: args.preview.clone(),
            ready,
            selected,
        })
    }
    /// Inject the lazy platform probe. No enumeration happens during configuration.
    pub fn set_favorites_import_explorer_probe(&mut self, probe: Arc<dyn QuickAccessProbe>) {
        self.import_previews.probe = probe;
    }

    /// Run this workspace's import source workers under `workers` instead of
    /// the process-wide pool. Give the same pool to a replacement workspace to
    /// keep the permits its predecessor's hung workers still hold.
    pub fn set_favorites_import_workers(&mut self, workers: FavoritesImportWorkers) {
        self.import_previews.pool = workers;
    }

    /// Capture handles only; source, store, parsing and classification run off-lock.
    pub fn begin_favorites_import_preview(
        &mut self,
        mut args: FavoritesImportPreviewArgs,
    ) -> Result<FavoritesImportStarted, Error> {
        if self.check_favorite_cache().is_err() {
            return Err(Error::StoreLoadFailed);
        }
        interchange::validate_import_variables(&args.options.variables)?;
        args.options.encoding = interchange::canonical_import_encoding(&args.options.encoding)?;
        match (args.source, args.path.as_deref()) {
            (Source::Explorer, None) => {}
            (Source::Explorer, Some(_)) => return Err(invalid(Field::SourcePath)),
            (_, Some(path))
                if path.len() <= 32768
                    && !path.chars().any(char::is_control)
                    && PathBuf::from(path).is_absolute()
                    && !interchange::SafeImportText::new(path).had_credentials() => {}
            _ => return Err(invalid(Field::SourcePath)),
        }
        let store = self.hotlist_store.clone().ok_or(Error::NoStore)?;
        self.import_previews.poll();
        self.import_previews.discard();
        let id = format!(
            "import:{}",
            crate::connections::generate_record_id(&HashSet::new())
        );
        let cancel = Arc::new(AtomicBool::new(false));
        let explorer = QuickAccessRequest::default();
        let mut resolution = DynamicResolutionRequest::new(
            self.env_lookup(),
            self.known_folders(),
            self.local_calendar(),
        );
        resolution.set_cancel(cancel.clone());
        let started = Instant::now();
        self.import_previews.queued = Some(Work {
            id: id.clone(),
            args: args.clone(),
            store,
            connections: self.connection_store.clone(),
            resolution,
            probe: self.import_previews.probe.clone(),
            explorer: explorer.clone(),
            cancel: cancel.clone(),
            started,
        });
        let deadline = (args.source == Source::Explorer).then_some(started + MAX_BUDGET);
        self.import_previews.active = Some(Preview {
            id: id.clone(),
            args,
            result: None,
            cancel,
            explorer,
            deadline,
        });
        self.import_previews.poll();
        Ok(FavoritesImportStarted {
            preview: id,
            state: State::Pending,
        })
    }
    pub fn favorites_import_preview_window(
        &mut self,
        preview: &str,
        offset: u64,
        len: Option<u32>,
        status: Option<Status>,
    ) -> Result<FavoritesImportPreviewWindow, Error> {
        if !valid_preview(preview) {
            return Err(invalid(Field::Preview));
        }
        let len = len.unwrap_or(FAVORITES_IMPORT_DEFAULT_LEN);
        if len == 0 || len > FAVORITES_IMPORT_MAX_LEN {
            return Err(Error::LimitExceeded {
                bound: Bound::PreviewWindow,
                limit: FAVORITES_IMPORT_MAX_LEN as u64,
            });
        }
        self.import_previews.poll();
        let active = self
            .import_previews
            .active
            .as_ref()
            .filter(|p| p.id == preview)
            .ok_or_else(|| Error::StalePreview {
                preview: preview.into(),
            })?;
        let mut window = FavoritesImportPreviewWindow {
            preview: preview.into(),
            source: active.args.source,
            state: State::Pending,
            candidates: Vec::new(),
            offset,
            total: 0,
            counts: BTreeMap::new(),
            note_counts: BTreeMap::new(),
            digest: None,
            store_revision: None,
            connections_revision: None,
            options: active.args.options.clone(),
            limits_exceeded: false,
            reports: Vec::new(),
            error: None,
        };
        match &active.result {
            None => {}
            Some(Err(error)) => {
                window.state = State::Failed;
                window.error = Some(error.clone());
            }
            Some(Ok(ready)) => {
                window.state = State::Ready;
                window.counts = ready.counts.clone();
                window.note_counts = ready.note_counts.clone();
                window.digest = Some(ready.digest.clone());
                window.store_revision = Some(ready.store_revision.clone());
                window.connections_revision = Some(ready.connections_revision.clone());
                window.limits_exceeded = ready.limits_exceeded;
                window.reports = ready.source.reports.clone();
                for row in &ready.source.candidates {
                    if status.is_some_and(|s| row.metadata().status != s) {
                        continue;
                    }
                    if window.total >= offset && window.candidates.len() < len as usize {
                        window.candidates.push(row.observation());
                    }
                    window.total += 1;
                }
            }
        }
        Ok(window)
    }
    pub fn cancel_favorites_import_preview(
        &mut self,
        preview: &str,
    ) -> Result<FavoritesImportCancelled, Error> {
        if !valid_preview(preview) {
            return Err(invalid(Field::Preview));
        }
        if self
            .import_previews
            .active
            .as_ref()
            .is_none_or(|p| p.id != preview)
        {
            return Err(Error::StalePreview {
                preview: preview.into(),
            });
        }
        self.import_previews.discard();
        self.import_previews.poll();
        Ok(FavoritesImportCancelled {
            preview: preview.into(),
        })
    }

    /// Read a bounded slice of immutable ambiguity details, without store or target I/O.
    pub fn favorites_import_connection_matches(
        &self,
        preview: &str,
        candidate: &str,
        offset: u64,
        len: Option<u32>,
    ) -> Result<FavoritesImportConnectionMatchesWindow, Error> {
        if !valid_preview(preview) {
            return Err(invalid(Field::Preview));
        }
        if candidate.len() > 32
            || !candidate
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b':')
        {
            return Err(invalid(Field::Candidate));
        }
        let len = len.unwrap_or(FAVORITES_IMPORT_DEFAULT_LEN);
        if len == 0 || len > FAVORITES_IMPORT_MAX_LEN {
            return Err(Error::LimitExceeded {
                bound: Bound::PreviewWindow,
                limit: FAVORITES_IMPORT_MAX_LEN as u64,
            });
        }
        let active = self
            .import_previews
            .active
            .as_ref()
            .filter(|p| p.id == preview)
            .ok_or_else(|| Error::StalePreview {
                preview: preview.into(),
            })?;
        let ready = active
            .result
            .as_ref()
            .ok_or_else(|| invalid(Field::Preview))?
            .as_ref()
            .map_err(Clone::clone)?;
        let index = ready
            .candidate_positions
            .get(candidate)
            .ok_or_else(|| invalid(Field::Candidate))?;
        let ids = ready.source.candidates[*index].matching_connection_ids();
        let start = usize::try_from(offset).unwrap_or(usize::MAX);
        let page = ids
            .get(start..)
            .unwrap_or_default()
            .iter()
            .take(len as usize)
            .cloned()
            .collect();
        Ok(FavoritesImportConnectionMatchesWindow {
            preview: preview.into(),
            candidate: candidate.into(),
            offset,
            total: ids.len() as u64,
            ids: page,
        })
    }
}

/// Captured under the workspace mutex; `perform` owns all store I/O off-lock.
pub struct FavoritesImportWrite {
    store: FavoriteStore,
    connections: Option<ConnectionStore>,
    selection: FavoritesImportSelection,
}
pub struct FavoritesImportWriteOutcome {
    write: super::FavoriteWriteOutcome,
    preview: String,
    favorite_ids: Vec<String>,
    group_ids: Vec<String>,
}
impl FavoritesImportWrite {
    pub fn perform(self) -> Result<FavoritesImportWriteOutcome, Error> {
        let check_connections = self.selection.candidates().any(|candidate| {
            candidate
                .metadata()
                .place
                .clone()
                .map(FavoritePlace::from)
                .is_some_and(|place| {
                    place.targets().any(|side| {
                        matches!(
                            side.target,
                            FavoriteTarget::SavedConnection { .. }
                                | FavoriteTarget::RemoteTemplate { .. }
                        )
                    })
                })
        });
        let (appended, before) = self.store.import_transaction(
            self.selection.store_revision(),
            &self.selection.ready.source,
            &self.selection.selected,
            || {
                if check_connections {
                    let (_, revision) = self
                        .connections
                        .as_ref()
                        .ok_or(Error::StoreLoadFailed)?
                        .load_import_snapshot()?;
                    if revision != self.selection.connections_revision() {
                        return Err(Error::StoreLoadFailed);
                    }
                }
                Ok(())
            },
        )?;
        Ok(FavoritesImportWriteOutcome {
            write: super::FavoriteWriteOutcome::imported(appended.snapshot, before),
            preview: self.selection.preview,
            favorite_ids: appended.favorite_ids,
            group_ids: appended.group_ids,
        })
    }
}

/// Immutable captured input to the off-lock durable import transaction.
pub struct FavoritesImportSelection {
    pub(super) preview: String,
    pub(super) ready: Arc<ReadyPreview>,
    pub(super) selected: Vec<usize>,
}
impl FavoritesImportSelection {
    pub fn preview(&self) -> &str {
        &self.preview
    }
    pub fn store_revision(&self) -> &str {
        &self.ready.store_revision
    }
    pub fn connections_revision(&self) -> &str {
        &self.ready.connections_revision
    }
    pub fn digest(&self) -> &str {
        &self.ready.digest
    }
    pub fn candidates(&self) -> impl Iterator<Item = &interchange::ClassifiedFavoriteCandidate> {
        self.selected
            .iter()
            .map(|i| &self.ready.source.candidates[*i])
    }
}

/// Bounded selection by source ID, returned in source order; exclusions win.
pub fn select_favorites_import_candidates(
    source: &ClassifiedFavoritesSource,
    args: &FavoritesImportApplyArgs,
) -> Result<Vec<usize>, Error> {
    if source.candidates.len() > FAVORITES_IMPORT_MAX_CANDIDATES
        || args
            .select
            .as_ref()
            .is_some_and(|s| s.len() > FAVORITES_IMPORT_MAX_CANDIDATES)
        || args.exclude.len() > FAVORITES_IMPORT_MAX_CANDIDATES
        || (args.select.is_some() && args.select_all)
    {
        return Err(invalid(Field::Selection));
    }
    let by_id: HashMap<_, _> = source
        .candidates
        .iter()
        .enumerate()
        .map(|(i, r)| (r.metadata().id.as_str(), i))
        .collect();
    let resolve = |ids: &[String]| -> Result<HashSet<usize>, Error> {
        ids.iter()
            .map(|id| {
                // Never reflect arbitrary invalid source-position IDs in a diagnostic.
                if id.len() > 32 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b':') {
                    return Err(invalid(Field::Selection));
                }
                by_id
                    .get(id.as_str())
                    .copied()
                    .filter(|i| source.candidates[*i].metadata().selectable)
                    .ok_or_else(|| invalid(Field::Selection))
            })
            .collect()
    };
    let explicit = args.select.as_deref().map(resolve).transpose()?;
    let excluded = resolve(&args.exclude)?;
    Ok(source
        .candidates
        .iter()
        .enumerate()
        .filter(|(i, r)| {
            let r = r.metadata();
            r.selectable
                && !excluded.contains(i)
                && explicit
                    .as_ref()
                    .map_or(args.select_all || r.selected, |set| set.contains(i))
        })
        .map(|(i, _)| i)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FavoriteSnapshot;
    use quickthorn_api::{FavoriteGroup, FavoriteRecord};
    use quickthorn_platform::quick_access::{QuickAccessError, QuickAccessSnapshot};
    use std::sync::{mpsc, Mutex};
    static FIXTURE: Mutex<()> = Mutex::new(());
    struct Blocking {
        entered: mpsc::Sender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }
    impl QuickAccessProbe for Blocking {
        fn enumerate(
            &self,
            _: &QuickAccessRequest,
        ) -> Result<QuickAccessSnapshot, QuickAccessError> {
            self.entered.send(()).expect("entered");
            self.release.lock().expect("gate").recv().expect("release");
            Ok(QuickAccessSnapshot::default())
        }
    }
    struct Release(mpsc::Sender<()>, FavoritesImportWorkers);
    impl Drop for Release {
        fn drop(&mut self) {
            // Also release the extra worker admitted by the off-by-one mutation.
            for _ in 0..=MAX_WORKERS {
                let _ = self.0.send(());
            }
            let safety = Instant::now() + std::time::Duration::from_secs(10);
            while self.1.occupied() != 0 && Instant::now() < safety {
                std::thread::yield_now();
            }
        }
    }
    fn queue(state: &mut ImportPreviews, store: &FavoriteStore, probe: Arc<dyn QuickAccessProbe>) {
        state.discard();
        let args = FavoritesImportPreviewArgs {
            source: Source::Explorer,
            path: None,
            options: Default::default(),
        };
        let id = crate::connections::generate_record_id(&HashSet::new());
        let cancel = Arc::new(AtomicBool::new(false));
        let explorer = QuickAccessRequest::default();
        state.active = Some(Preview {
            id: id.clone(),
            args: args.clone(),
            result: None,
            cancel: cancel.clone(),
            explorer: explorer.clone(),
            deadline: Some(Instant::now() + MAX_BUDGET),
        });
        state.queued = Some(Work {
            id,
            args,
            store: store.clone(),
            connections: None,
            resolution: DynamicResolutionRequest::new(
                Arc::new(crate::SystemEnvLookup),
                Arc::new(crate::OsKnownFolders),
                Arc::new(crate::SystemLocalCalendar::default()),
            ),
            probe,
            explorer,
            cancel,
            started: Instant::now(),
        });
    }
    fn previews(pool: &FavoritesImportWorkers) -> ImportPreviews {
        let mut previews = ImportPreviews::default();
        previews.pool = pool.clone();
        previews
    }
    /// Pools are independent: workers hung in one pool (another test, or another
    /// set of workspaces) never take the permits of a workspace given its own.
    #[test]
    fn a_full_pool_does_not_take_permits_from_a_separate_pool() {
        let dir = tempfile::tempdir().expect("dir");
        let store = FavoriteStore::at(dir.path().join("favorites.toml"));
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let probe = Arc::new(Blocking {
            entered: entered_tx,
            release: Mutex::new(release_rx),
        });
        let full = FavoritesImportWorkers::default();
        let release = Release(release_tx, full.clone());
        let mut owner = previews(&full);
        for _ in 0..MAX_WORKERS {
            queue(&mut owner, &store, probe.clone());
            owner.poll();
            entered_rx
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("worker entered");
        }
        assert_eq!(full.occupied(), MAX_WORKERS);
        let separate = FavoritesImportWorkers::default();
        let mut other = previews(&separate);
        queue(&mut other, &store, Arc::new(Empty));
        other.poll();
        assert_eq!(
            other.workers.len(),
            1,
            "a separate pool admits its own worker"
        );
        assert_eq!(full.occupied(), MAX_WORKERS);
        drop(other);
        drop(owner);
        drop(release);
        assert_eq!(full.occupied(), 0);
    }
    #[test]
    fn physical_permits_survive_owner_drop_and_queue_deadline_is_not_restarted() {
        let _fixture = FIXTURE.lock().unwrap_or_else(|p| p.into_inner());
        let pool = FavoritesImportWorkers::default();
        let dir = tempfile::tempdir().expect("dir");
        let store = FavoriteStore::at(dir.path().join("favorites.toml"));
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let probe = Arc::new(Blocking {
            entered: entered_tx,
            release: Mutex::new(release_rx),
        });
        let release = Release(release_tx, pool.clone());
        let mut owner = previews(&pool);
        for _ in 0..MAX_WORKERS {
            queue(&mut owner, &store, probe.clone());
            owner.poll();
            entered_rx
                .recv_timeout(std::time::Duration::from_secs(10))
                .expect("worker entered");
        }
        drop(owner);
        let mut next = previews(&pool);
        queue(&mut next, &store, probe.clone());
        next.poll();
        assert!(
            next.queued.is_some(),
            "owner drop must retain all occupied physical permits"
        );
        assert!(
            next.workers.is_empty(),
            "a third physical source worker was admitted"
        );
        let started = Instant::now() - MAX_BUDGET;
        next.queued.as_mut().expect("queued").started = started;
        next.active.as_mut().expect("active").deadline = Some(started + MAX_BUDGET);
        next.poll();
        assert!(next.queued.is_none());
        assert!(matches!(
            next.active.as_ref().expect("active").result,
            Some(Err(Error::Timeout))
        ));
        drop(release);
        // Join only after releasing controlled work; no hung thread escapes this test.
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        while pool.occupied() != 0 {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
    }
    struct Empty;
    impl QuickAccessProbe for Empty {
        fn enumerate(
            &self,
            _: &QuickAccessRequest,
        ) -> Result<QuickAccessSnapshot, QuickAccessError> {
            Ok(QuickAccessSnapshot::default())
        }
    }
    #[test]
    fn active_deadline_times_out_without_releasing_workers_and_keeps_timely_buffered_results() {
        let _fixture = FIXTURE.lock().unwrap_or_else(|p| p.into_inner());
        let pool = FavoritesImportWorkers::default();
        let dir = tempfile::tempdir().expect("dir");
        let store = FavoriteStore::at(dir.path().join("favorites.toml"));
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let probe = Arc::new(Blocking {
            entered: entered_tx,
            release: Mutex::new(release_rx),
        });
        let release = Release(release_tx, pool.clone());
        let mut owner = previews(&pool);
        queue(&mut owner, &store, probe);
        owner.poll();
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("worker entered");
        let occupied = pool.occupied();
        owner.active.as_mut().expect("active").deadline =
            Some(Instant::now() - std::time::Duration::from_nanos(1));
        owner.poll();
        assert!(
            matches!(
                owner.active.as_ref().expect("active").result,
                Some(Err(Error::Timeout))
            ),
            "active Explorer I/O must publish a logical timeout"
        );
        assert_eq!(
            pool.occupied(),
            occupied,
            "timeout must retain the actual blocked physical permit"
        );
        drop(release);
        let safety = Instant::now() + std::time::Duration::from_secs(10);
        while !owner.workers.is_empty() {
            owner.poll();
            assert!(Instant::now() < safety);
            std::thread::yield_now();
        }
        assert!(
            matches!(
                owner.active.as_ref().expect("active").result,
                Some(Err(Error::Timeout))
            ),
            "late completion replaced the timeout"
        );
        queue(&mut owner, &store, Arc::new(Empty));
        owner.poll();
        while !owner.workers[0].handle.is_finished() {
            assert!(Instant::now() < safety);
            std::thread::yield_now();
        }
        // The real computation is already buffered before this deadline; polling
        // after that instant must preserve its measured timely completion.
        owner.active.as_mut().expect("active").deadline = Some(Instant::now());
        owner.poll();
        assert!(
            matches!(owner.active.as_ref().expect("active").result, Some(Ok(_))),
            "late observation discarded timely buffered work"
        );
    }
    fn classified_tc(
        text: &str,
        snapshot: &FavoriteSnapshot,
        options: &quickthorn_api::FavoritesImportOptions,
    ) -> ClassifiedFavoritesSource {
        let parsed = interchange::parse_total_commander(text.as_bytes(), options).expect("source");
        let mut resolution = DynamicResolutionRequest::new(
            Arc::new(crate::SystemEnvLookup),
            Arc::new(crate::OsKnownFolders),
            Arc::new(crate::SystemLocalCalendar::default()),
        );
        interchange::classify_favorites_source(
            parsed,
            snapshot,
            &[],
            options,
            interchange::ImportPlatform::current(),
            &mut resolution,
        )
        .expect("classify")
    }
    #[test]
    fn group_limit_reports_the_exact_selected_group_excess() {
        let _fixture = FIXTURE.lock().unwrap_or_else(|p| p.into_inner());
        let snapshot = FavoriteSnapshot {
            group: (0..crate::MAX_FAVORITE_GROUPS)
                .map(|i| FavoriteGroup {
                    id: format!("g{i}"),
                    name: format!("Stored{i}"),
                })
                .collect(),
            ..Default::default()
        };
        let groups = ["ImportedA", "ImportedB"];
        let root = if cfg!(windows) { "C:/" } else { "/" };
        let mut text = String::from("[DirMenu]\n");
        for (i, group) in groups.iter().enumerate() {
            let first = i * 3 + 1;
            text.push_str(&format!(
                "menu{first}=-{group}\nmenu{}=Folder{i}\ncmd{}=cd {root}new{i}\nmenu{}=--\n",
                first + 1,
                first + 1,
                first + 2
            ));
        }
        let source = classified_tc(&text, &snapshot, &Default::default());
        let chosen: Vec<_> = (0..source.candidates.len()).collect();
        let limits = selection_limits(&snapshot, &source, &chosen).expect("analysis");
        let groups_limit = limits
            .iter()
            .find(|l| l.bound == Bound::Groups)
            .expect("missing group excess");
        assert_eq!(groups_limit.excess as usize, groups.len());
        assert_eq!(groups_limit.limit as usize, snapshot.groups().len());
    }
    #[test]
    fn encoded_limit_reports_the_exact_pretty_document_byte_excess() {
        let _fixture = FIXTURE.lock().unwrap_or_else(|p| p.into_inner());
        let snapshot = FavoriteSnapshot::default();
        let mut options = quickthorn_api::FavoritesImportOptions::default();
        let root = if cfg!(windows) { "C:/" } else { "/" };
        options
            .variables
            .insert("A".into(), format!("{root}{}", "a".repeat(4000)));
        for name in ["B", "C", "D"] {
            options.variables.insert(name.into(), "b".repeat(4000));
        }
        let mut text = String::from("[DirMenu]\n");
        for i in 1..=1100 {
            text.push_str(&format!("menu{i}=Folder{i}\ncmd{i}=cd %A%%B%%C%%D%/{i}\n"));
        }
        let source = classified_tc(&text, &snapshot, &options);
        let chosen: Vec<_> = (0..source.candidates.len()).collect();
        let mut expected = FavoriteSnapshot {
            revision: 1,
            ..Default::default()
        };
        for (i, candidate) in source.candidates.iter().enumerate() {
            let row = candidate.metadata();
            assert!(row.selectable);
            expected.favorite.push(FavoriteRecord {
                id: format!("c{i:016x}"),
                name: row.label.clone(),
                place: row.place.clone().expect("place").into(),
                group_id: None,
                alias: row.alias.clone(),
                quick_key: row.quick_key,
            });
        }
        let expected_bytes = toml::to_string_pretty(&expected)
            .expect("expected encoding")
            .len() as u64;
        assert!(
            expected_bytes > crate::MAX_FAVORITES_FILE_BYTES,
            "fixture must exceed the real document budget"
        );
        let limits = selection_limits(&snapshot, &source, &chosen).expect("analysis");
        let byte_limit = limits
            .iter()
            .find(|l| l.bound == Bound::StoreBytes)
            .expect("missing encoded-byte excess");
        assert_eq!(
            byte_limit.excess,
            expected_bytes - crate::MAX_FAVORITES_FILE_BYTES
        );
        assert_eq!(byte_limit.limit, crate::MAX_FAVORITES_FILE_BYTES);
    }
}

#[cfg(test)]
mod report_bounds_tests {
    use super::*;
    #[test]
    fn distinct_source_reports_fail_at_the_published_bound_without_truncation() {
        let reports = (0..=FAVORITES_IMPORT_MAX_REPORTS)
            .map(|i| quickthorn_api::FavoritesImportNote {
                kind: FavoritesImportNoteKind::RedirectNotFollowed,
                detail: Some(format!("Unique report {i}")),
            })
            .collect();
        assert_eq!(
            bounded_source_reports(reports).err(),
            Some(Error::LimitExceeded {
                bound: Bound::SourceReports,
                limit: FAVORITES_IMPORT_MAX_REPORTS as u64,
            })
        );
    }
}
