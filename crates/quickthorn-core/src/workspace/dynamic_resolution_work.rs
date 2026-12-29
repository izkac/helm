//! Explicit preview runtime. Admission/retirement shares FolderWork's actual permits.
use super::*;
use crate::dynamic_resolution::ResolutionProgress;
use crate::{DynamicResolutionRequest, TemplateScope};
use quickthorn_api::{
    DynamicResolutionOutcome as Outcome, DynamicResolutionProgress,
    DynamicResolutionStatus as Status, DynamicResolveArgs, DynamicResolveSource,
    DynamicTargetError, DynamicTargetResolution,
};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct ResolutionState {
    pub(super) terminal: VecDeque<Terminal>,
    pub(super) latest: Generations,
    next_id: u64,
    finishing: Vec<Finished>,
    #[cfg(feature = "test-support")]
    started: u64,
}
/// The newest generation each intent used. Clients name intents freely, often
/// one per action, so only the most recent ones are kept (F101).
#[derive(Default)]
pub(crate) struct Generations {
    newest: HashMap<String, u64>,
    /// Least recently used first.
    order: VecDeque<String>,
}
impl Generations {
    /// Far above the work that can still answer: `MAX_PENDING` running and
    /// `MAX_RETAINED` finished entries.
    const MAX: usize = 1024;

    pub(crate) fn get(&self, intent: &str) -> Option<&u64> {
        self.newest.get(intent)
    }
    pub(crate) fn contains_key(&self, intent: &str) -> bool {
        self.newest.contains_key(intent)
    }
    pub(crate) fn remove(&mut self, intent: &str) {
        if self.newest.remove(intent).is_some() {
            self.order.retain(|known| known != intent);
        }
    }
    /// Record `generation` as the newest of `intent`. Forgets the least
    /// recently used intent above the limit, never one with running work.
    pub(super) fn insert(&mut self, intent: &str, generation: u64, running: &[Pending]) {
        self.remove(intent);
        self.newest.insert(intent.into(), generation);
        self.order.push_back(intent.into());
        while self.order.len() > Self::MAX {
            let idle = |known: &String| !running.iter().any(|p| &p.intent == known);
            let Some(oldest) = self.order.iter().position(idle) else {
                return;
            };
            if let Some(forgotten) = self.order.remove(oldest) {
                self.newest.remove(&forgotten);
            }
        }
    }
}
type DynamicTerminal = (
    DynamicResolveArgs,
    DynamicTargetResolution,
    Option<ReferenceCapture>,
);
pub(super) enum Terminal {
    Dynamic(Box<DynamicTerminal>),
    Group(Box<super::group::GroupWork>),
}
impl Terminal {
    fn dynamic(&self) -> Option<&DynamicTerminal> {
        match self {
            Self::Dynamic(r) => Some(r),
            Self::Group(_) => None,
        }
    }
    fn dynamic_mut(&mut self) -> Option<&mut DynamicTerminal> {
        match self {
            Self::Dynamic(r) => Some(r),
            Self::Group(_) => None,
        }
    }
}
pub(super) struct Capture {
    id: u64,
    args: DynamicResolveArgs,
    target: FavoriteTarget,
    routing: u64,
    reference: ReferenceCapture,
    observation: DynamicTargetResolution,
    progress: Arc<ResolutionProgress>,
    failure: Arc<std::sync::Mutex<Option<CoreError>>>,
    worker: std::thread::JoinHandle<()>,
}
fn dynamic(error: DynamicTargetError) -> CoreError {
    CoreError::DynamicTarget {
        error: Box::new(error),
    }
}
fn argument_error(field: &str, message: &str) -> CoreError {
    CoreError::InvalidArguments {
        id: "ResolveFavoriteTarget".into(),
        message: format!("{field}: {message}"),
    }
}
fn resolution_intent(intent: &str) -> Result<()> {
    check_intent(intent).map_err(|_| {
        argument_error(
            "intent",
            "Use a nonempty identity of at most 128 bytes without control characters",
        )
    })
}
fn expired(intent: &str, generation: u64) -> CoreError {
    dynamic(DynamicTargetError::ResolutionExpired {
        intent: intent.into(),
        generation,
    })
}
fn set_error(observation: &mut DynamicTargetResolution, error: CoreError, status: Status) {
    observation.status = status;
    observation.progress = DynamicResolutionProgress::Normal;
    observation.outcome = Some(Outcome::Error {
        error: error.into(),
    });
}
impl ResolutionState {
    fn retain(&mut self, args: DynamicResolveArgs, result: DynamicTargetResolution) {
        self.retain_capture(args, result, None)
    }
    fn retain_capture(
        &mut self,
        args: DynamicResolveArgs,
        result: DynamicTargetResolution,
        reference: Option<ReferenceCapture>,
    ) {
        // A late worker is never allowed to insert an evicted cancellation again.
        if let Some((_, previous, capture)) = self
            .terminal
            .iter_mut()
            .filter_map(Terminal::dynamic_mut)
            .find(|(_, r, _)| r.intent == result.intent && r.generation == result.generation)
        {
            *previous = result;
            *capture = reference;
            return;
        }
        self.terminal
            .push_back(Terminal::Dynamic(Box::new((args, result, reference))));
        while self.terminal.len() > MAX_RETAINED {
            self.terminal.pop_front();
        }
    }
}
impl Workspace {
    /// Counts genuine admissions at the production owner, not observation reads.
    #[cfg(feature = "test-support")]
    pub fn dynamic_resolution_work_started(&self) -> u64 {
        self.folder_work.resolutions.started
    }

    pub fn begin_dynamic_resolution(
        &mut self,
        args: DynamicResolveArgs,
    ) -> Result<DynamicTargetResolution> {
        self.begin_resolution(args, false)
    }

    pub(super) fn begin_activation_resolution(
        &mut self,
        args: DynamicResolveArgs,
        expected: Option<FavoriteTarget>,
    ) -> Result<DynamicTargetResolution> {
        self.begin_resolution_impl(args, true, expected)
    }

    fn begin_resolution(
        &mut self,
        args: DynamicResolveArgs,
        fresh: bool,
    ) -> Result<DynamicTargetResolution> {
        self.begin_resolution_impl(args, fresh, None)
    }
    fn begin_resolution_impl(
        &mut self,
        args: DynamicResolveArgs,
        fresh: bool,
        expected: Option<FavoriteTarget>,
    ) -> Result<DynamicTargetResolution> {
        resolution_intent(&args.intent)?;
        self.poll_dynamic_resolution_work();
        if let Some(latest) = self.folder_work.resolutions.latest.get(&args.intent) {
            if args.generation < *latest {
                return Err(argument_error(
                    "generation",
                    "Use an increasing resolution generation",
                ));
            }
            if args.generation == *latest && !fresh {
                let previous = self
                    .folder_work
                    .pending
                    .iter()
                    .find_map(|p| match &p.action {
                        Action::Resolve(c)
                            if c.args.intent == args.intent
                                && c.args.generation == args.generation =>
                        {
                            Some(&c.args)
                        }
                        _ => None,
                    })
                    .or_else(|| {
                        self.folder_work
                            .resolutions
                            .terminal
                            .iter()
                            .filter_map(Terminal::dynamic)
                            .find(|(_, r, _)| {
                                r.intent == args.intent && r.generation == args.generation
                            })
                            .map(|(a, _, _)| a)
                    });
                match previous {
                    Some(previous) if previous == &args => {
                        return self.dynamic_resolution_status(&args.intent, args.generation)
                    }
                    Some(_) => {
                        return Err(argument_error(
                            "generation",
                            "This generation already describes different arguments",
                        ))
                    }
                    None => return Err(expired(&args.intent, args.generation)),
                }
            }
        }
        if self.folder_work.prepared_latest.contains_key(&args.intent)
            || self
                .folder_work
                .pending
                .iter()
                .any(|p| p.intent == args.intent && !matches!(p.action, Action::Resolve(_)))
            || self
                .folder_work
                .opens
                .iter()
                .any(|(_, r, _)| r.intent == args.intent)
            || self
                .folder_work
                .completions
                .iter()
                .any(|r| r.intent == args.intent)
            || self
                .folder_work
                .queued
                .iter()
                .any(|q| q.args.intent == args.intent)
        {
            return Err(argument_error(
                "intent",
                "This identity owns other folder work",
            ));
        }
        // Cancel the old generation promptly even if its blocked worker still owns
        // the last permit. The caller can retry the new generation after Busy.
        self.cancel_dynamic_resolution(&args.intent);
        if fresh {
            self.folder_work.resolutions.terminal.retain(|entry| {
                entry.dynamic().is_none_or(|(_, r, _)| {
                    r.intent != args.intent || r.generation != args.generation
                })
            });
        }
        if self.folder_work.pending.len() >= MAX_PENDING {
            return Err(crate::FavoriteError::Busy.into());
        }
        self.captured_folder_context_index(&args.context)?;
        if args
            .current_folder
            .as_ref()
            .is_some_and(|t| !matches!(t, FavoriteTarget::Local { .. }))
        {
            return Err(argument_error(
                "current_folder",
                "Use a concrete local current folder",
            ));
        }
        let target = self.dynamic_source_target(&args.source)?;
        let mut observation = DynamicTargetResolution {
            intent: args.intent.clone(),
            generation: args.generation,
            store_revision: self.hotlist.revision(),
            source: args.source.clone(),
            canonical_target: None,
            canonical_template: None,
            class: None,
            status: Status::Pending,
            progress: DynamicResolutionProgress::Normal,
            outcome: None,
            facts: Default::default(),
            warnings: Vec::new(),
        };
        let (text, scope) = match &target {
            FavoriteTarget::Template { template } => (template.as_str(), TemplateScope::Local),
            FavoriteTarget::RemoteTemplate { template, .. } => {
                (template.as_str(), TemplateScope::Remote)
            }
            _ => {
                return Err(argument_error(
                    "source",
                    "Resolve requires an explicit dynamic target",
                ))
            }
        };
        let parsed = match &args.source {
            DynamicResolveSource::Favorite { .. } => self
                .hotlist
                .parsed_template(&target)
                .cloned()
                .ok_or_else(|| {
                    argument_error("source", "No cached dynamic syntax for this favorite")
                }),
            DynamicResolveSource::Draft { .. } => {
                crate::dynamic_targets::canonicalize_dynamic_input(
                    text,
                    scope,
                    args.native_variables,
                )
                .map_err(dynamic)
            }
        };
        let parsed = match parsed {
            Ok(parsed) => parsed,
            Err(error) => {
                self.folder_work.resolutions.latest.insert(
                    &args.intent,
                    args.generation,
                    &self.folder_work.pending,
                );
                set_error(&mut observation, error, Status::Complete);
                self.folder_work
                    .resolutions
                    .retain(args, observation.clone());
                return Ok(observation);
            }
        };
        let canonical_target = match &target {
            FavoriteTarget::Template { .. } => FavoriteTarget::Template {
                template: parsed.canonical_text().into(),
            },
            FavoriteTarget::RemoteTemplate { connection_id, .. } => {
                FavoriteTarget::RemoteTemplate {
                    connection_id: connection_id.clone(),
                    template: parsed.canonical_text().into(),
                }
            }
            _ => {
                return Err(argument_error(
                    "source",
                    "Resolve requires a dynamic target",
                ))
            }
        };
        observation.canonical_target = Some(canonical_target.clone());
        observation.canonical_template = Some(parsed.canonical_text().into());
        observation.class = Some(parsed.class());
        let captured_remote = args.current_folder.is_none()
            && self
                .column(args.context.source.pane)
                .tabs()
                .iter()
                .find(|tab| tab.id() == args.context.source.tab)
                .is_some_and(|tab| tab.live_remote_path().is_some());
        let captured_virtual = args.current_folder.is_none()
            && self
                .column(args.context.source.pane)
                .tabs()
                .iter()
                .find(|tab| tab.id() == args.context.source.tab)
                .is_some_and(|tab| matches!(tab.file(), Err(CoreError::NotFileRoute)));
        let uses_repo = parsed.segments().iter().flat_map(|s| &s.parts).any(|p| {
            matches!(
                p.kind,
                crate::TemplatePartKind::Token(crate::TemplateToken::Repo)
            )
        });
        let current = args.current_folder.clone().or_else(|| {
            let index = self.captured_folder_index(&args.context.source).ok()?;
            let tab = self.column(args.context.source.pane).tab(index)?;
            let file = tab.file().ok()?;
            // Preserve the real route; the resolver rejects remote/archive/virtual
            // before any provider call, rather than treating mount paths as local.
            Some(favorite_local_target(file.path()))
        });
        let progress = Arc::new(ResolutionProgress::new(
            self.clock.clone(),
            self.cached_drive_locations(),
        ));
        let mut request = DynamicResolutionRequest::new(
            self.env_lookup(),
            self.known_folders(),
            self.local_calendar(),
        );
        request.set_progress(progress.clone());
        let routing = self.mounts.routing_revision();
        let mounts = self.mounts.clone();
        self.folder_work.resolutions.next_id += 1;
        let id = self.folder_work.resolutions.next_id;
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        request.set_cancel(cancel.clone());
        let tx = self.folder_work.tx.clone();
        let mut result = observation.clone();
        let failure = Arc::new(std::sync::Mutex::new(None));
        let worker_failure = failure.clone();
        let worker_args = args.clone();
        let reference = ReferenceCapture {
            target: target.clone(),
            routing,
            current: current.clone(),
            remote: captured_remote,
        };
        let worker = std::thread::Builder::new()
            .name("favorite-resolve".into())
            .spawn(move || {
                if matches!(worker_args.source, DynamicResolveSource::Draft { .. }) {
                    result.warnings = request.draft_warnings(&parsed);
                }
                let outcome = if worker_cancel.load(Ordering::Acquire) {
                    Err(dynamic(DynamicTargetError::Cancelled))
                } else if worker_args.allow_filesystem && uses_repo && captured_virtual {
                    Err(dynamic(DynamicTargetError::UnsupportedLocation {
                        cause: quickthorn_api::UnsupportedLocationCause::Virtual,
                    }))
                } else if worker_args.allow_filesystem && uses_repo && captured_remote {
                    Err(dynamic(DynamicTargetError::UnsupportedLocation {
                        cause: quickthorn_api::UnsupportedLocationCause::Remote,
                    }))
                } else if worker_args.allow_filesystem {
                    request.resolve_filesystem(
                        &canonical_target,
                        &parsed,
                        &mounts,
                        current.as_ref(),
                        &worker_cancel,
                    )
                } else {
                    request.resolve(&canonical_target, &parsed).map_err(dynamic)
                };
                let outcome = outcome.and_then(|value| {
                    if fresh
                        && expected
                            .as_ref()
                            .is_none_or(|e| e == &value.destination.target)
                    {
                        request.check_destination(&value, &mounts, &worker_cancel)?;
                    }
                    Ok(value)
                });
                result.facts = request.input_facts(&parsed);
                match outcome {
                    Ok(value) => {
                        result.facts = value.facts;
                        result.status = Status::Complete;
                        result.outcome = Some(Outcome::Resolved {
                            destination: Box::new(value.destination),
                        });
                    }
                    Err(error) => {
                        *worker_failure.lock().unwrap_or_else(|p| p.into_inner()) =
                            Some(error.clone());
                        set_error(&mut result, error, Status::Complete);
                    }
                }
                let _ = tx.send(Finished::Resolve {
                    id,
                    intent: worker_args.intent,
                    generation: worker_args.generation,
                    result: Box::new(result),
                });
            })
            .map_err(|_| CoreError::from(crate::FavoriteError::Busy))?;
        let capture = Capture {
            id,
            args: args.clone(),
            target,
            routing,
            reference,
            observation: observation.clone(),
            progress,
            failure,
            worker,
        };
        self.folder_work.resolutions.latest.insert(
            &args.intent,
            args.generation,
            &self.folder_work.pending,
        );
        #[cfg(feature = "test-support")]
        {
            self.folder_work.resolutions.started += 1;
        }
        self.folder_work.pending.push(Pending {
            intent: args.intent,
            generation: args.generation,
            cancel,
            action: Action::Resolve(Box::new(capture)),
        });
        Ok(observation)
    }

    fn dynamic_source_target(&self, source: &DynamicResolveSource) -> Result<FavoriteTarget> {
        match source {
            DynamicResolveSource::Draft { target } => Ok(target.clone()),
            DynamicResolveSource::Favorite { id, side } => {
                self.check_favorite_cache()?;
                let record = self
                    .hotlist
                    .get_id(id)
                    .ok_or_else(|| crate::FavoriteError::NotFound { id: id.clone() })?;
                crate::favorites::pick_only_target(record, *side)
            }
        }
    }

    fn poll_dynamic_resolution_work(&mut self) {
        self.poll_dynamic_worker_exits();
        while let Ok(finished) = self.folder_work.rx.try_recv() {
            match finished {
                Finished::Resolve {
                    id,
                    intent,
                    generation,
                    result,
                } => self.finish_dynamic_resolution(id, &intent, generation, *result),
                other => self.folder_work.ready.push_back(other),
            }
        }
    }

    pub(super) fn poll_dynamic_worker_exits(&mut self) {
        self.retire_prepared_activations();
        // Each deferred completion is revisited once per poll; never wait under
        // the workspace lock for a worker that has sent but has not exited yet.
        for finished in std::mem::take(&mut self.folder_work.resolutions.finishing) {
            if let Finished::Resolve {
                id,
                intent,
                generation,
                result,
            } = finished
            {
                self.finish_dynamic_resolution(id, &intent, generation, *result);
            }
        }
    }

    pub fn dynamic_resolution_status(
        &mut self,
        intent: &str,
        generation: u64,
    ) -> Result<DynamicTargetResolution> {
        resolution_intent(intent)?;
        self.poll_dynamic_resolution_work();
        if let Some((_, r, _)) = self
            .folder_work
            .resolutions
            .terminal
            .iter()
            .filter_map(Terminal::dynamic)
            .find(|(_, r, _)| r.intent == intent && r.generation == generation)
        {
            return Ok(r.clone());
        }
        if let Some(capture) = self
            .folder_work
            .pending
            .iter()
            .find_map(|p| match &p.action {
                Action::Resolve(c)
                    if p.intent == intent
                        && p.generation == generation
                        && !p.cancel.load(Ordering::Acquire) =>
                {
                    Some(c)
                }
                _ => None,
            })
        {
            let mut r = capture.observation.clone();
            r.progress = capture.progress.observation();
            return Ok(r);
        }
        Err(expired(intent, generation))
    }

    pub(super) fn cancel_dynamic_resolution(&mut self, intent: &str) -> bool {
        let mut cancelled = Vec::new();
        for pending in &self.folder_work.pending {
            if pending.intent != intent || pending.cancel.load(Ordering::Acquire) {
                continue;
            }
            if let Action::Resolve(c) = &pending.action {
                pending.cancel.store(true, Ordering::Release);
                let mut r = c.observation.clone();
                set_error(
                    &mut r,
                    dynamic(DynamicTargetError::Cancelled),
                    Status::Cancelled,
                );
                cancelled.push((c.args.clone(), r));
            }
        }
        let found = !cancelled.is_empty()
            || self
                .folder_work
                .resolutions
                .terminal
                .iter()
                .filter_map(Terminal::dynamic)
                .any(|(_, r, _)| r.intent == intent);
        for (args, result) in cancelled {
            self.folder_work.resolutions.retain(args, result);
        }
        found
    }

    pub(super) fn finish_dynamic_resolution(
        &mut self,
        id: u64,
        intent: &str,
        generation: u64,
        mut result: DynamicTargetResolution,
    ) {
        let Some(index) = self.folder_work.pending.iter().position(|p| {
            p.intent == intent
                && p.generation == generation
                && matches!(&p.action,Action::Resolve(c) if c.id==id)
        }) else {
            return;
        };
        if matches!(&self.folder_work.pending[index].action,Action::Resolve(c) if !c.worker.is_finished())
        {
            self.folder_work
                .resolutions
                .finishing
                .push(Finished::Resolve {
                    id,
                    intent: intent.into(),
                    generation,
                    result: Box::new(result),
                });
            return;
        }
        let pending = self.folder_work.pending.remove(index);
        let Action::Resolve(c) = pending.action else {
            return;
        };
        let _ = c.worker.join(); // is_finished checked above: this cannot block on I/O.
        if pending.cancel.load(Ordering::Acquire) {
            return;
        }
        if self.folder_work.resolutions.latest.get(intent) != Some(&generation) {
            return;
        }
        if self.mounts.routing_revision() != c.routing
            || self.captured_folder_context_index(&c.args.context).is_err()
            || !self
                .dynamic_source_target(&c.args.source)
                .is_ok_and(|target| target == c.target)
        {
            set_error(&mut result, CoreError::FolderTargetStale, Status::Complete);
        }
        self.folder_work
            .resolutions
            .retain_capture(c.args, result.clone(), Some(c.reference));
        let failure = if matches!(result.outcome.as_ref(), Some(Outcome::Error { error }) if error.kind == quickthorn_api::ApiErrorKind::FolderTargetStale)
        {
            Some(CoreError::FolderTargetStale)
        } else {
            c.failure.lock().unwrap_or_else(|p| p.into_inner()).take()
        };
        // Resolve queries may drain this worker, but cannot publish navigation.
        self.queue_dynamic_open(result, failure);
    }
}

#[derive(Clone)]
pub(crate) struct ReferenceCapture {
    pub target: FavoriteTarget,
    pub routing: u64,
    pub current: Option<FavoriteTarget>,
    pub remote: bool,
}
impl Workspace {
    pub(crate) fn referenced_base(
        &self,
        reference: &quickthorn_api::DynamicResolutionRef,
        favorite_id: &str,
        target: &FavoriteTarget,
    ) -> Result<(ReferenceCapture, FavoriteTarget)> {
        resolution_intent(&reference.intent)?;
        let terminal = self
            .folder_work
            .resolutions
            .terminal
            .iter()
            .filter_map(Terminal::dynamic)
            .find(|(_, r, _)| r.intent == reference.intent && r.generation == reference.generation);
        let Some((args, result, capture)) = terminal else {
            if self.folder_work.pending.iter().any(|p| {
                p.intent == reference.intent
                    && p.generation == reference.generation
                    && !p.cancel.load(Ordering::Acquire)
                    && matches!(&p.action, Action::Resolve(_))
            }) {
                return Err(argument_error(
                    "dynamic_resolution",
                    "Wait for this exact resolution to complete",
                ));
            }
            return Err(expired(&reference.intent, reference.generation));
        };
        if self.folder_work.resolutions.latest.get(&reference.intent) != Some(&reference.generation)
            || result.status == Status::Cancelled
        {
            return Err(dynamic(DynamicTargetError::Cancelled));
        }
        let valid_source =
            matches!(&args.source, DynamicResolveSource::Favorite{id,side:None} if id==favorite_id);
        if !valid_source {
            return Err(argument_error(
                "dynamic_resolution",
                "Use the same single-folder favorite query",
            ));
        }
        if result.status != Status::Complete {
            return Err(argument_error(
                "dynamic_resolution",
                "Resolution is not complete",
            ));
        }
        let Some(Outcome::Resolved { destination }) = &result.outcome else {
            return Err(argument_error(
                "dynamic_resolution",
                "Use a successful resolved query",
            ));
        };
        let capture = capture.as_ref().ok_or_else(|| {
            argument_error("dynamic_resolution", "No immutable capture for this query")
        })?;
        if &capture.target != target
            || self
                .hotlist
                .get_id(favorite_id)
                .and_then(|r| r.folder_target())
                != Some(target)
        {
            return Err(CoreError::FolderTargetStale);
        }
        if result.class == Some(quickthorn_api::DynamicTargetClass::FileSystem)
            && !args.allow_filesystem
        {
            return Err(argument_error(
                "dynamic_resolution",
                "The query did not allow filesystem work",
            ));
        }
        self.captured_folder_context_index(&args.context)?;
        if self.mounts.routing_revision() != capture.routing {
            return Err(CoreError::FolderTargetStale);
        }
        Ok((capture.clone(), destination.target.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// F101: one intent per action must not grow the workspace for ever.
    #[test]
    fn generations_forget_old_intents_but_never_running_or_recent_ones() {
        let running = [Pending {
            intent: "running".into(),
            generation: 7,
            cancel: Default::default(),
            action: Action::Prepared {
                finished: Default::default(),
                group: None,
            },
        }];
        let mut generations = Generations::default();
        generations.insert("running", 7, &running);
        for n in 0..5000 {
            generations.insert(&format!("one-shot-{n}"), 1, &running);
            generations.insert("reused", n, &running);
        }
        assert_eq!(generations.newest.len(), Generations::MAX);
        assert_eq!(generations.order.len(), Generations::MAX);
        assert_eq!(generations.get("running"), Some(&7));
        assert_eq!(generations.get("reused"), Some(&4999));
        assert_eq!(generations.get("one-shot-4999"), Some(&1));
        assert!(!generations.contains_key("one-shot-0"));
    }
}
