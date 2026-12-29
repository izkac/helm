//! Missing dynamic activations own their immutable plan. Validation runs off-lock;
//! the ordinary Engine owns every mutation, completion receipt and Undo effect.
use super::activation::PreparedPlace;
use super::*;
use crate::{DynamicResolutionRequest, ParsedTemplate};
use quickthorn_api::*;
use quickthorn_ops::{ConflictPolicy, Engine, JobRequest, JobSpec, UndoEffect};
use quickthorn_vfs::MountedProvider;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone)]
enum Original {
    Single(Box<FolderOpenArgs>),
    Pair(Box<HotlistGoArgs>),
}
#[derive(Clone)]
struct Invocation {
    context: FolderOpenContext,
    original: Original,
    record: FavoriteRecord,
    side: Option<PairSide>,
    plan: MissingFolderPlan,
    resolution: DynamicTargetResolution,
    pair_targets: Vec<Option<FavoriteTarget>>,
    routing: u64,
    current: Option<FavoriteTarget>,
    remote: bool,
}
impl Invocation {
    fn context(&self) -> &FolderOpenContext {
        &self.context
    }
    fn matches(&self, a: &HotlistCreateMissingFolderArgs) -> bool {
        if a.id != self.record.id
            || a.intent != self.resolution.intent
            || a.expected != self.plan.resolved.target
            || a.side != self.side
        {
            return false;
        }
        match &self.original {
            Original::Single(o) => {
                a.capture == o.context && a.mode == o.mode && a.pair_mode.is_none() && !a.swap
            }
            Original::Pair(o) => {
                o.context.as_ref() == Some(&a.capture)
                    && a.mode == o.mode
                    && a.pair_mode == o.pair_mode
                    && a.swap == o.swap
            }
        }
    }
}

struct Chain {
    invocation: Invocation,
    health: Option<super::favorite_health::Admission>,
    args: HotlistCreateMissingFolderArgs,
    result: MissingFolderCreationResult,
    cancelled: bool,
    validation: Option<std::thread::JoinHandle<MissingFolderPreparationOutcome>>,
}
#[derive(Default)]
pub(super) struct MissingState {
    plans: VecDeque<Invocation>,
    chains: VecDeque<Chain>,
}
/// Prepare under the workspace lock; perform after releasing it. No native
/// input, metadata or listing is read by preparation or status enumeration.
#[must_use]
pub struct MissingFolderPreparation {
    invocation: Invocation,
    health: Option<super::favorite_health::Admission>,
    args: HotlistCreateMissingFolderArgs,
    created: Vec<CreatedMissingFolder>,
    parsed: Vec<Option<ParsedTemplate>>,
    request: DynamicResolutionRequest,
    mounts: MountedProvider,
    engine: Option<Arc<Engine>>,
    clock: Arc<dyn crate::Clock>,
    locations: Vec<crate::Location>,
    cancel: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
}
impl Drop for MissingFolderPreparation {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        self.finished.store(true, Ordering::Release);
    }
}
pub struct MissingFolderPreparationOutcome {
    prepared: MissingFolderPreparation,
    validation: crate::Result<Validated>,
}
struct Validated {
    resolution: DynamicTargetResolution,
    changed: bool,
    places: Vec<PreparedPlace>,
}
fn dynamic(error: DynamicTargetError) -> CoreError {
    CoreError::DynamicTarget {
        error: Box::new(error),
    }
}
fn expired(intent: &str) -> CoreError {
    dynamic(DynamicTargetError::ResolutionExpired {
        intent: intent.into(),
        generation: 0,
    })
}
fn plan_of(r: &DynamicTargetResolution) -> Option<&MissingFolderPlan> {
    match &r.outcome {
        Some(DynamicResolutionOutcome::Error {
            error:
                ApiError {
                    kind: ApiErrorKind::DynamicTarget { error },
                    ..
                },
        }) => match error.as_ref() {
            DynamicTargetError::MissingFolder { plan } => Some(plan),
            _ => None,
        },
        _ => None,
    }
}
fn target_of(r: &DynamicTargetResolution) -> Option<FavoriteTarget> {
    match &r.outcome {
        Some(DynamicResolutionOutcome::Resolved { destination }) => {
            Some(destination.target.clone())
        }
        _ => plan_of(r).map(|p| p.resolved.target.clone()),
    }
}
fn fail_result(r: &mut MissingFolderCreationResult, error: CoreError) {
    r.status = if error == CoreError::FolderTargetStale {
        MissingFolderCreationStatus::Stale
    } else if matches!(&error, CoreError::DynamicTarget { error } if matches!(error.as_ref(),DynamicTargetError::Cancelled))
    {
        MissingFolderCreationStatus::Cancelled
    } else {
        MissingFolderCreationStatus::Failed
    };
    r.error = Some(error.into());
}
fn open_status(status: FolderWorkStatus) -> MissingFolderCreationStatus {
    match status {
        FolderWorkStatus::Pending => MissingFolderCreationStatus::Pending,
        FolderWorkStatus::Opened | FolderWorkStatus::Unchanged | FolderWorkStatus::Switched => {
            MissingFolderCreationStatus::Opened
        }
        FolderWorkStatus::Cancelled => MissingFolderCreationStatus::Cancelled,
        FolderWorkStatus::Stale => MissingFolderCreationStatus::Stale,
        FolderWorkStatus::ResolutionChanged => MissingFolderCreationStatus::ResolutionChanged,
        _ => MissingFolderCreationStatus::Failed,
    }
}
fn completed_mkdir_item(job: &quickthorn_ops::JobSummary) -> bool {
    matches!(job.state, JobState::Completed | JobState::Cancelled)
        && job.progress.items_total == 1
        && job.progress.items_done == 1
        && job.failure_count == 0
        && job.pending_failure_count == 0
        && job.skipped == 0
}
fn pending(inv: &Invocation) -> MissingFolderCreationResult {
    MissingFolderCreationResult {
        intent: inv.resolution.intent.clone(),
        status: MissingFolderCreationStatus::Pending,
        plan: inv.plan.clone(),
        created: Vec::new(),
        current_job: None,
        error: None,
        open: None,
        pair_open: None,
        resolution: Some(inv.resolution.clone()),
    }
}
fn resolution_changed(
    result: &mut MissingFolderCreationResult,
    inv: &Invocation,
    value: &Validated,
) {
    result.status = MissingFolderCreationStatus::ResolutionChanged;
    result.resolution = Some(value.resolution.clone());
    if matches!(inv.original, Original::Pair(_)) {
        result.error = Some(
            CoreError::PairResolutionChanged {
                resolutions: Box::new(DynamicPairResolutions {
                    left: value.places.first().and_then(|p| p.resolution.clone()),
                    right: value.places.get(1).and_then(|p| p.resolution.clone()),
                }),
            }
            .into(),
        );
    }
}
impl MissingFolderPreparation {
    pub fn perform(mut self) -> MissingFolderPreparationOutcome {
        let validation = self.validate();
        MissingFolderPreparationOutcome {
            prepared: self,
            validation,
        }
    }
    fn validate(&mut self) -> crate::Result<Validated> {
        let inv = &self.invocation;
        // Freeze all native inputs before either side touches the provider.
        for parsed in self.parsed.iter().flatten() {
            let _ = self.request.prepare_inputs(parsed);
        }
        let source: Vec<_> = match &inv.record.place {
            FavoritePlace::Folder(p) => vec![p.clone()],
            FavoritePlace::Pair { left, right } => vec![left.clone(), right.clone()],
        };
        let selected = usize::from(inv.side == Some(PairSide::Right));
        let mut places = Vec::new();
        let mut selected_resolution = None;
        let mut selected_failure = None;
        let mut changed = false;
        for (index, mut place) in source.into_iter().enumerate() {
            let mut resolution = None;
            let mut error = None;
            if let Some(parsed) = &self.parsed[index] {
                let mut r = inv.resolution.clone();
                r.source = DynamicResolveSource::Favorite {
                    id: inv.record.id.clone(),
                    side: if self.parsed.len() == 2 {
                        Some(if index == 0 {
                            PairSide::Left
                        } else {
                            PairSide::Right
                        })
                    } else {
                        None
                    },
                };
                r.canonical_target = Some(place.target.clone());
                r.canonical_template = Some(parsed.canonical_text().into());
                r.class = Some(parsed.class());
                let uses_repo = parsed.segments().iter().flat_map(|s| &s.parts).any(|p| {
                    matches!(
                        p.kind,
                        crate::TemplatePartKind::Token(crate::TemplateToken::Repo)
                    )
                });
                let value = if uses_repo && inv.remote {
                    Err(dynamic(DynamicTargetError::UnsupportedLocation {
                        cause: UnsupportedLocationCause::Remote,
                    }))
                } else {
                    self.request.resolve_filesystem(
                        &place.target,
                        parsed,
                        &self.mounts,
                        inv.current.as_ref(),
                        &self.cancel,
                    )
                };
                match value {
                    Ok(value) => {
                        place.target = value.destination.target.clone();
                        r.facts = value.facts.clone();
                        r.outcome = Some(DynamicResolutionOutcome::Resolved {
                            destination: Box::new(value.destination.clone()),
                        });
                        let expected = if index == selected {
                            Some(&inv.plan.resolved.target)
                        } else {
                            inv.pair_targets.get(index).and_then(|v| v.as_ref())
                        };
                        if expected.is_some_and(|e| e != &place.target) {
                            changed = true;
                        }
                        if !changed {
                            let checked =
                                self.request
                                    .check_destination(&value, &self.mounts, &self.cancel);
                            if index == selected {
                                let remaining = &inv.plan.missing[self.created.len()..];
                                let expected_ancestor = self
                                    .created
                                    .last()
                                    .map(|c| &c.target)
                                    .or(inv.plan.existing_ancestor.as_ref());
                                let valid = match &checked {
                                    Err(CoreError::DynamicTarget { error }) => match error.as_ref()
                                    {
                                        DynamicTargetError::MissingFolder { plan } => {
                                            plan.creatable
                                                && plan.resolved == inv.plan.resolved
                                                && plan.base == inv.plan.base
                                                && plan.existing_ancestor.as_ref()
                                                    == expected_ancestor
                                                && plan.missing == remaining
                                        }
                                        _ => false,
                                    },
                                    Ok(()) => remaining.is_empty(),
                                    _ => false,
                                };
                                if !valid {
                                    match checked {
                                        Err(e @ CoreError::Vfs(_)) => return Err(e),
                                        Err(e) if !matches!(&e,CoreError::DynamicTarget {error} if matches!(error.as_ref(),DynamicTargetError::MissingFolder{..})) => {
                                            return Err(e)
                                        }
                                        _ => {
                                            changed = true;
                                        }
                                    }
                                }
                            } else if let Err(e) = checked {
                                r.outcome = Some(DynamicResolutionOutcome::Error {
                                    error: e.clone().into(),
                                });
                                error = Some(e);
                            }
                        }
                    }
                    Err(e) => {
                        r.outcome = Some(DynamicResolutionOutcome::Error {
                            error: e.clone().into(),
                        });
                        error = Some(e);
                    }
                }
                if index == selected {
                    selected_resolution = Some(r.clone());
                }
                resolution = Some(Box::new(r));
            }
            if index == selected {
                selected_failure = error.clone();
            }
            places.push(PreparedPlace {
                place,
                resolution,
                error,
                session: None,
            });
        }
        let resolution = selected_resolution.ok_or(CoreError::FolderTargetStale)?;
        if let Some(error) = selected_failure {
            return Err(error);
        }
        if self.cancel.load(Ordering::Acquire) {
            return Err(dynamic(DynamicTargetError::Cancelled));
        }
        // Reconcile actual successful Mkdir outcomes. Where the ordinary provider
        // supports Undo proof, also reject a replaced final prefix directory.
        if let Some(engine) = &self.engine {
            for created in &self.created {
                let path = crate::favorite_local_path(&created.target)?;
                let facts = engine
                    .undo_facts(created.job)
                    .ok_or(CoreError::FolderTargetStale)?;
                let proof = facts.effects().iter().find_map(|effect| match effect {
                    UndoEffect::Created { target, proof } if target.path() == &path => Some(proof),
                    _ => None,
                });
                // Ancestors gain children after later successful Mkdir jobs;
                // their original empty-child proof is no longer current. Their
                // exact successful receipts plus each checked child establish
                // the prefix; the newest created directory must still match.
                if let Some(proof) = proof {
                    if created == self.created.last().ok_or(CoreError::FolderTargetStale)?
                        && !engine.provider().mutation_proof_matches(&path, proof)?
                    {
                        return Err(CoreError::FolderTargetStale);
                    }
                } else if !facts.effects().is_empty()
                    || !engine
                        .job(created.job)
                        .is_some_and(|j| completed_mkdir_item(&j))
                {
                    return Err(CoreError::FolderTargetStale);
                }
                if !engine.provider().metadata(&path)?.is_dir() {
                    return Err(CoreError::FolderTargetStale);
                }
            }
        }
        if !changed
            && matches!(inv.original, Original::Pair(_))
            && self.created.len() == inv.plan.missing.len()
        {
            for p in &mut places {
                if p.error.is_none() && matches!(p.place.target, FavoriteTarget::Local { .. }) {
                    p.session = Some(
                        crate::favorite_local_path(&p.place.target)
                            .map_err(CoreError::from)
                            .and_then(|path| {
                                super::open_session(
                                    &self.mounts,
                                    &path,
                                    &self.clock,
                                    &self.locations,
                                )
                            }),
                    );
                }
            }
        }
        Ok(Validated {
            resolution,
            changed,
            places,
        })
    }
}

impl Workspace {
    fn missing_capture(
        &self,
        context: &FolderOpenContext,
    ) -> crate::Result<(Option<FavoriteTarget>, bool)> {
        let i = self.captured_folder_index(&context.source)?;
        let tab = self
            .column(context.source.pane)
            .tab(i)
            .ok_or(CoreError::FolderTargetStale)?;
        Ok((
            tab.file()
                .ok()
                .map(|f| crate::favorite_local_target(f.path())),
            tab.live_remote_path().is_some(),
        ))
    }
    fn retain_missing(&mut self, inv: Invocation) {
        self.folder_work
            .missing
            .plans
            .retain(|p| p.resolution.intent != inv.resolution.intent || p.side != inv.side);
        self.folder_work.missing.plans.push_back(inv);
        while self.folder_work.missing.plans.len() > 32 {
            self.folder_work.missing.plans.pop_front();
        }
    }
    pub(super) fn retain_missing_single(
        &mut self,
        args: FolderOpenArgs,
        resolution: DynamicTargetResolution,
    ) -> crate::Result<()> {
        let Some(plan) = plan_of(&resolution).cloned() else {
            return Ok(());
        };
        let Some(id) = &args.destination.favorite_id else {
            return Ok(());
        };
        let record = self
            .hotlist
            .get_id(id)
            .cloned()
            .ok_or(CoreError::FolderTargetStale)?;
        let (current, remote) = self.missing_capture(&args.context)?;
        self.retain_missing(Invocation {
            context: args.context.clone(),
            side: args.destination.side,
            original: Original::Single(Box::new(args)),
            record,
            plan,
            resolution,
            pair_targets: Vec::new(),
            routing: self.mounts.routing_revision(),
            current,
            remote,
        });
        Ok(())
    }
    pub(super) fn retain_missing_places(
        &mut self,
        context: &FolderOpenContext,
        records: &[FavoriteRecord],
        places: &[PreparedPlace],
        pair: Option<&HotlistGoArgs>,
        routing: u64,
    ) -> crate::Result<()> {
        let (current, remote) = self.missing_capture(context)?;
        let pair_targets = places
            .iter()
            .map(|p| {
                p.resolution
                    .as_deref()
                    .and_then(target_of)
                    .or_else(|| Some(p.place.target.clone()))
            })
            .collect::<Vec<_>>();
        for (index, p) in places.iter().enumerate() {
            let Some(resolution) = p.resolution.as_deref() else {
                continue;
            };
            let Some(plan) = plan_of(resolution).cloned() else {
                continue;
            };
            let (original, record, side) = if let Some(pair) = pair {
                let mut pair = pair.clone();
                pair.context = Some(context.clone());
                pair.intent = Some(resolution.intent.clone());
                (
                    Original::Pair(Box::new(pair)),
                    records[0].clone(),
                    Some(if index == 0 {
                        PairSide::Left
                    } else {
                        PairSide::Right
                    }),
                )
            } else {
                let record = records[index].clone();
                let a = FolderOpenArgs {
                    destination: FolderResolveArgs {
                        project: None,
                        favorite_id: Some(record.id.clone()),
                        source: FolderSearchSource::Favorites,
                        target: None,
                        path: None,
                        side: None,
                        context: None,
                        dynamic_resolution: None,
                    },
                    context: context.clone(),
                    intent: resolution.intent.clone(),
                    generation: resolution.generation,
                    mode: FolderOpenMode::NewTab,
                    expected: Some(plan.resolved.target.clone()),
                    existing_tab: None,
                    alias_expectation: None,
                };
                (Original::Single(Box::new(a)), record, None)
            };
            self.retain_missing(Invocation {
                context: context.clone(),
                original,
                record,
                side,
                plan,
                resolution: resolution.clone(),
                pair_targets: pair_targets.clone(),
                routing,
                current: current.clone(),
                remote,
            });
        }
        Ok(())
    }
    fn check_missing_invocation(&self, inv: &Invocation) -> crate::Result<()> {
        self.check_favorite_cache()?;
        self.captured_folder_context_index(inv.context())?;
        if self.mounts.routing_revision() != inv.routing
            || self.hotlist.get_id(&inv.record.id) != Some(&inv.record)
        {
            return Err(CoreError::FolderTargetStale);
        }
        if let Original::Single(a) = &inv.original {
            if let Some(t) = &a.existing_tab {
                self.captured_folder_index(&CapturedFolderPane {
                    pane: t.pane,
                    tab: t.tab,
                    route_generation: t.route_generation,
                })?;
            }
        }
        Ok(())
    }
    fn prepare_missing_validation(
        &mut self,
        inv: Invocation,
        args: HotlistCreateMissingFolderArgs,
        created: Vec<CreatedMissingFolder>,
    ) -> crate::Result<MissingFolderPreparation> {
        self.check_missing_invocation(&inv)?;
        let targets = match &inv.record.place {
            FavoritePlace::Folder(p) => vec![&p.target],
            FavoritePlace::Pair { left, right } => vec![&left.target, &right.target],
        };
        let parsed = targets
            .into_iter()
            .map(|t| self.hotlist.parsed_template(t).cloned())
            .collect();
        let (cancel, finished) = self.reserve_missing_validation(&args.intent)?;
        let mut request = DynamicResolutionRequest::new(
            self.env_lookup(),
            self.known_folders(),
            self.local_calendar(),
        );
        request.set_cancel(cancel.clone());
        Ok(MissingFolderPreparation {
            health: self.favorite_health_admission(&inv.record),
            invocation: inv,
            args,
            created,
            parsed,
            request,
            mounts: self.mounts.clone(),
            engine: self.engine.clone(),
            clock: self.clock.clone(),
            locations: self.cached_drive_locations(),
            cancel,
            finished,
        })
    }
    pub fn prepare_missing_folder_command(
        &mut self,
        registry: &crate::Registry<Workspace>,
        id: &str,
        args: &serde_json::Value,
    ) -> crate::Result<Option<MissingFolderPreparation>> {
        if id != "hotlist.create_missing_folder" {
            return Ok(None);
        }
        registry.validate_args(id, args)?;
        let a: HotlistCreateMissingFolderArgs =
            serde_json::from_value(args.clone()).map_err(|e| CoreError::InvalidArguments {
                id: id.into(),
                message: e.to_string(),
            })?;
        self.prepare_missing_folder(a)
    }
    fn prepare_missing_folder(
        &mut self,
        args: HotlistCreateMissingFolderArgs,
    ) -> crate::Result<Option<MissingFolderPreparation>> {
        let inv = self
            .folder_work
            .missing
            .chains
            .iter()
            .find(|c| c.args.intent == args.intent)
            .map(|c| c.invocation.clone())
            .or_else(|| {
                self.folder_work
                    .missing
                    .plans
                    .iter()
                    .find(|p| p.resolution.intent == args.intent && p.side == args.side)
                    .or_else(|| {
                        self.folder_work
                            .missing
                            .plans
                            .iter()
                            .find(|p| p.resolution.intent == args.intent)
                    })
                    .cloned()
            })
            .ok_or_else(|| expired(&args.intent))?;
        if !inv.matches(&args) {
            return Err(CoreError::FolderTargetStale);
        }
        // Immutable request matching precedes coalescence, including terminal chains.
        if args.confirmed
            && self
                .folder_work
                .missing
                .chains
                .iter()
                .any(|c| c.args.intent == args.intent)
        {
            return Ok(None);
        }
        self.check_missing_invocation(&inv)?;
        if !inv.plan.creatable {
            return Err(dynamic(DynamicTargetError::MissingFolder {
                plan: Box::new(inv.plan.clone()),
            }));
        }
        if self
            .folder_work
            .missing
            .chains
            .iter()
            .filter(|c| c.result.status == MissingFolderCreationStatus::Pending)
            .count()
            >= 8
        {
            return Err(crate::FavoriteError::Busy.into());
        }
        self.prepare_missing_validation(inv, args, Vec::new())
            .map(Some)
    }
    pub fn create_missing_folder(
        &mut self,
        args: HotlistCreateMissingFolderArgs,
    ) -> crate::Result<MissingFolderCreationResult> {
        let intent = args.intent.clone();
        match self.prepare_missing_folder(args)? {
            Some(p) => self.finish_missing_folder_preparation(p.perform()),
            None => self.missing_folder_creation_status(&intent),
        }
    }
    pub fn finish_missing_folder_preparation(
        &mut self,
        outcome: MissingFolderPreparationOutcome,
    ) -> crate::Result<MissingFolderCreationResult> {
        let MissingFolderPreparationOutcome {
            prepared: p,
            validation,
        } = outcome;
        let allowed = self.release_activation(&p.cancel);
        self.check_missing_invocation(&p.invocation)?;
        if !allowed {
            return Err(dynamic(DynamicTargetError::Cancelled));
        }
        let v = validation?;
        let mut result = pending(&p.invocation);
        if v.changed {
            resolution_changed(&mut result, &p.invocation, &v);
            self.folder_work.missing.chains.push_back(Chain {
                health: p.health.clone(),
                invocation: p.invocation.clone(),
                args: p.args.clone(),
                result: result.clone(),
                cancelled: false,
                validation: None,
            });
            self.trim_missing_chains();
            return Ok(result);
        }
        result.resolution = Some(v.resolution);
        if !p.args.confirmed {
            return Err(CoreError::ConfirmationRequired {
                target: p.invocation.plan.resolved.path.as_str().into(),
                subject: crate::ConfirmationSubject::MissingFolder,
            });
        }
        if let Some(c) = self
            .folder_work
            .missing
            .chains
            .iter()
            .find(|c| c.args.intent == p.args.intent)
        {
            return Ok(c.result.clone());
        }
        let mut chain = Chain {
            health: p.health.clone(),
            invocation: p.invocation.clone(),
            args: p.args.clone(),
            result,
            cancelled: false,
            validation: None,
        };
        self.submit_missing_job(&mut chain)?;
        let result = chain.result.clone();
        self.folder_work.missing.chains.push_back(chain);
        self.trim_missing_chains();
        Ok(result)
    }
    fn submit_missing_job(&mut self, chain: &mut Chain) -> crate::Result<()> {
        self.check_missing_invocation(&chain.invocation)?;
        let n = chain.result.created.len();
        let FavoriteTarget::Local { segments } = &chain.invocation.plan.resolved.target else {
            return Err(CoreError::FolderTargetStale);
        };
        let count = segments.len() - chain.invocation.plan.missing.len() + n + 1;
        let target = FavoriteTarget::Local {
            segments: segments[..count].to_vec(),
        };
        let engine = self
            .engine
            .as_ref()
            .ok_or_else(|| CoreError::CommandNotWired("hotlist.create_missing_folder".into()))?;
        let job = engine
            .submit_deferred(JobSpec::new(
                JobRequest::Mkdir {
                    path: crate::favorite_local_path(&target)?,
                },
                ConflictPolicy::Fail,
            ))
            .map_err(crate::dispatch::from_ops)?;
        chain.result.current_job = Some(job);
        Ok(())
    }
    fn trim_missing_chains(&mut self) {
        while self
            .folder_work
            .missing
            .chains
            .iter()
            .filter(|c| c.result.status != MissingFolderCreationStatus::Pending)
            .count()
            > 32
        {
            if let Some(i) = self
                .folder_work
                .missing
                .chains
                .iter()
                .position(|c| c.result.status != MissingFolderCreationStatus::Pending)
            {
                self.folder_work.missing.chains.remove(i);
            }
        }
    }
    pub fn missing_folder_creation_status(
        &mut self,
        intent: &str,
    ) -> crate::Result<MissingFolderCreationResult> {
        self.poll_folder_work();
        self.folder_work
            .missing
            .chains
            .iter()
            .find(|c| c.args.intent == intent)
            .map(|c| c.result.clone())
            .ok_or_else(|| expired(intent))
    }
    pub fn missing_folder_creation_unavailable_reason(&self) -> Option<&'static str> {
        if self
            .folder_work
            .missing
            .plans
            .iter()
            .any(|p| p.plan.creatable && self.check_missing_invocation(p).is_ok())
        {
            None
        } else {
            Some("No retained creatable missing dynamic folder")
        }
    }
    pub(super) fn cancel_missing_creation(&mut self, intent: &str) -> crate::Result<bool> {
        let plans = self.folder_work.missing.plans.len();
        self.folder_work
            .missing
            .plans
            .retain(|p| p.resolution.intent != intent);
        let had_plan = self.folder_work.missing.plans.len() != plans;
        let Some(c) = self
            .folder_work
            .missing
            .chains
            .iter_mut()
            .find(|c| c.args.intent == intent)
        else {
            return Ok(had_plan);
        };
        if c.result.status != MissingFolderCreationStatus::Pending {
            return Ok(true);
        }
        c.cancelled = true;
        if let (Some(job), Some(engine)) = (c.result.current_job, &self.engine) {
            if engine.job(job).is_some_and(|j| !j.state.is_terminal()) {
                engine
                    .cancel(job)
                    .map_err(|e| CoreError::Ops(e.to_string()))?;
            }
        }
        Ok(true)
    }
    pub(super) fn poll_missing_creations(&mut self) {
        let count = self.folder_work.missing.chains.len();
        for _ in 0..count {
            let Some(mut c) = self.folder_work.missing.chains.pop_front() else {
                break;
            };
            if c.result.status == MissingFolderCreationStatus::Pending {
                self.advance_missing_creation(&mut c);
            }
            self.folder_work.missing.chains.push_back(c);
        }
        self.trim_missing_chains();
    }
    fn advance_missing_creation(&mut self, c: &mut Chain) {
        if c.result
            .open
            .as_ref()
            .is_some_and(|r| r.status == FolderWorkStatus::Pending)
        {
            match self.folder_open_result(&c.args.intent) {
                Ok(r) => {
                    if r.status != FolderWorkStatus::Pending {
                        c.result.status = open_status(r.status);
                        c.result.error = r.error.clone().or_else(|| {
                            (r.status == FolderWorkStatus::Cancelled)
                                .then(|| dynamic(DynamicTargetError::Cancelled).into())
                        });
                    }
                    c.result.open = Some(r)
                }
                Err(e) => fail_result(&mut c.result, e),
            }
            return;
        }
        if let Some(worker) = &c.validation {
            if !worker.is_finished() {
                return;
            }
            let Some(worker) = c.validation.take() else {
                return;
            };
            match worker.join() {
                Ok(outcome) => {
                    let MissingFolderPreparationOutcome {
                        prepared: p,
                        validation,
                    } = outcome;
                    let allowed = self.release_activation(&p.cancel);
                    if c.cancelled {
                        fail_result(&mut c.result, dynamic(DynamicTargetError::Cancelled));
                        return;
                    }
                    if !allowed {
                        fail_result(&mut c.result, dynamic(DynamicTargetError::Cancelled));
                        return;
                    }
                    if let Err(e) = self.check_missing_invocation(&c.invocation) {
                        fail_result(&mut c.result, e);
                        return;
                    }
                    match validation {
                        Ok(v) => {
                            c.result.resolution = Some(v.resolution.clone());
                            if v.changed {
                                resolution_changed(&mut c.result, &c.invocation, &v);
                                return;
                            }
                            if c.result.created.len() < c.invocation.plan.missing.len() {
                                if let Err(e) = self.submit_missing_job(c) {
                                    fail_result(&mut c.result, e)
                                }
                            } else {
                                self.finish_missing_open(c, v);
                            }
                        }
                        Err(e) => fail_result(&mut c.result, e),
                    }
                }
                Err(_) => fail_result(
                    &mut c.result,
                    CoreError::Ops(
                        "Missing-folder validation worker exited without a result".into(),
                    ),
                ),
            }
            return;
        }
        if let Some(job) = c.result.current_job {
            let Some(engine) = self.engine.clone() else {
                fail_result(&mut c.result, CoreError::FolderTargetStale);
                return;
            };
            let Some(summary) = engine.job(job) else {
                fail_result(&mut c.result, CoreError::FolderTargetStale);
                return;
            };
            if !summary.state.is_terminal() {
                return;
            }
            let n = c.result.created.len();
            let expected = match &c.invocation.plan.resolved.target {
                FavoriteTarget::Local { segments } => FavoriteTarget::Local {
                    segments: segments[..segments.len() - c.invocation.plan.missing.len() + n + 1]
                        .to_vec(),
                },
                _ => {
                    fail_result(&mut c.result, CoreError::FolderTargetStale);
                    return;
                }
            };
            let successful = completed_mkdir_item(&summary) || engine.undo_facts(job).is_some_and(|facts|facts.effects().iter().any(|e|matches!(e,UndoEffect::Created{target,..} if crate::favorite_local_path(&expected).is_ok_and(|p| &p==target.path()))));
            if successful {
                c.result.created.push(CreatedMissingFolder {
                    segment: c.invocation.plan.missing[n].clone(),
                    target: expected,
                    job,
                });
            }
            if c.cancelled {
                fail_result(&mut c.result, dynamic(DynamicTargetError::Cancelled));
                return;
            }
            if summary.state != JobState::Completed || !successful {
                let error = engine
                    .failures(job, 0, 1)
                    .and_then(|w| w.failures.into_iter().next())
                    .map(|f| CoreError::Vfs(f.error))
                    .unwrap_or_else(|| {
                        if summary.state == JobState::Cancelled {
                            dynamic(DynamicTargetError::Cancelled)
                        } else {
                            CoreError::Ops(
                                "Mkdir did not complete with a successful creation receipt".into(),
                            )
                        }
                    });
                fail_result(&mut c.result, error);
                return;
            }
            c.result.current_job = None;
        }
        if c.cancelled {
            fail_result(&mut c.result, dynamic(DynamicTargetError::Cancelled));
            return;
        }
        match self.prepare_missing_validation(
            c.invocation.clone(),
            c.args.clone(),
            c.result.created.clone(),
        ) {
            Ok(p) => match std::thread::Builder::new()
                .name("missing-folder-validate".into())
                .spawn(move || p.perform())
            {
                Ok(worker) => c.validation = Some(worker),
                Err(_) => fail_result(&mut c.result, crate::FavoriteError::Busy.into()),
            },
            Err(CoreError::Favorite(crate::FavoriteError::Busy)) => {}
            Err(e) => fail_result(&mut c.result, e),
        }
    }
    fn finish_missing_open(&mut self, c: &mut Chain, v: Validated) {
        match &c.invocation.original {
            Original::Single(a) => {
                match self.resume_missing_single(*a.clone(), v.resolution, c.health.clone()) {
                    Ok(r) => {
                        c.result.status = open_status(r.status);
                        c.result.error = r.error.clone().or_else(|| {
                            (r.status == FolderWorkStatus::Cancelled)
                                .then(|| dynamic(DynamicTargetError::Cancelled).into())
                        });
                        c.result.open = Some(r);
                    }
                    Err(e) => fail_result(&mut c.result, e),
                }
            }
            Original::Pair(a) => {
                match self.open_prepared_pair(
                    *a.clone(),
                    c.invocation.record.clone(),
                    v.places,
                    c.health.clone(),
                ) {
                    Ok(r) => {
                        c.result.status = MissingFolderCreationStatus::Opened;
                        c.result.pair_open = Some(r)
                    }
                    Err(e) => fail_result(&mut c.result, e),
                }
            }
        }
    }
}
