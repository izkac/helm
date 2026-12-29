//! Native inputs for explicit picks are captured outside the host workspace lock.
use super::folder_navigation::dynamic::ReferenceCapture;
use super::*;
use crate::{CoreError, DynamicResolutionRequest, Result};
use quickthorn_api::{Command, DynamicResolutionRef, DynamicTargetError, FavoriteTarget, Query};
use std::sync::atomic::{AtomicBool, Ordering};
#[derive(Clone, PartialEq, Eq)]
pub(super) struct PickKey {
    pub target: FavoriteTarget,
    pub reference: Option<DynamicResolutionRef>,
}
pub(super) type PickResults = Vec<(PickKey, Result<FavoriteTarget>)>;
struct PickInput {
    key: PickKey,
    capture: Option<ReferenceCapture>,
    favorite_id: Option<String>,
}
pub struct PreparedPick {
    progress: Arc<crate::dynamic_resolution::ResolutionProgress>,
    inputs: Vec<PickInput>,
    request: DynamicResolutionRequest,
    context: quickthorn_api::FolderOpenContext,
    identities: Vec<(String, FavoriteTarget)>,
    mounts: quickthorn_vfs::MountedProvider,
    routing: u64,
    cancel: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
    transfer_capture: Option<u64>,
}
/// Read-only progress and explicit cancellation for one prepared pick.
/// Clones observe the same request. Dropping the handle never releases its lease.
#[derive(Clone)]
pub struct PickControl {
    cancel: Arc<AtomicBool>,
    progress: Arc<crate::dynamic_resolution::ResolutionProgress>,
}
impl PickControl {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }
    pub fn progress(&self) -> quickthorn_api::DynamicResolutionProgress {
        self.progress.observation()
    }
}
impl Drop for PreparedPick {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        self.finished.store(true, Ordering::Release);
    }
}
pub struct PickOutcome {
    prepared: PreparedPick,
    results: PickResults,
}
impl PreparedPick {
    pub fn control(&self) -> PickControl {
        PickControl {
            cancel: self.cancel.clone(),
            progress: self.progress.clone(),
        }
    }
    pub fn perform(mut self) -> PickOutcome {
        let mut results = Vec::new();
        for input in &self.inputs {
            let result = if let Some(capture) = &input.capture {
                let (template, scope) = match &input.key.target {
                    FavoriteTarget::Template { template } => {
                        (template, crate::TemplateScope::Local)
                    }
                    FavoriteTarget::RemoteTemplate { template, .. } => {
                        (template, crate::TemplateScope::Remote)
                    }
                    _ => {
                        results.push((input.key.clone(), Err(CoreError::FolderTargetStale)));
                        continue;
                    }
                };
                crate::parse_dynamic_template(template, scope)
                    .map_err(|error| CoreError::DynamicTarget {
                        error: Box::new(error),
                    })
                    .and_then(|parsed| {
                        let repo = parsed.segments().iter().flat_map(|s| &s.parts).any(|p| {
                            matches!(
                                p.kind,
                                crate::TemplatePartKind::Token(crate::TemplateToken::Repo)
                            )
                        });
                        if capture.remote && repo {
                            return Err(CoreError::DynamicTarget {
                                error: Box::new(DynamicTargetError::UnsupportedLocation {
                                    cause: quickthorn_api::UnsupportedLocationCause::Remote,
                                }),
                            });
                        }
                        self.request
                            .resolve_filesystem(
                                &input.key.target,
                                &parsed,
                                &self.mounts,
                                capture.current.as_ref(),
                                &self.cancel,
                            )
                            .map(|r| r.destination.target)
                    })
            } else {
                crate::resolve_dynamic_pick(&mut self.request, &input.key.target).map_err(|error| {
                    CoreError::DynamicTarget {
                        error: Box::new(error),
                    }
                })
            };
            results.push((input.key.clone(), result));
        }
        PickOutcome {
            prepared: self,
            results,
        }
    }
}
impl Workspace {
    fn pick_alias_input(
        &self,
        text: &str,
        reference: Option<&DynamicResolutionRef>,
        fresh: bool,
    ) -> Result<Option<PickInput>> {
        let invalid_reference = || CoreError::InvalidArguments {
            id: "ResolveFavoriteTarget".into(),
            message: "A resolution reference requires a saved single-folder alias".into(),
        };
        let Some(parsed) = crate::parse_alias_path(std::ffi::OsStr::new(text)) else {
            return if reference.is_some() {
                Err(invalid_reference())
            } else {
                Ok(None)
            };
        };
        let parsed = parsed.map_err(|error| CoreError::AliasPath(Box::new(error)))?;
        let Some(record) = self.favorite_state.aliases.record(&parsed.alias) else {
            return if reference.is_some() {
                Err(invalid_reference())
            } else {
                Ok(None)
            };
        };
        let Some(target) = record.folder_target() else {
            return if reference.is_some() {
                Err(invalid_reference())
            } else {
                Ok(None)
            };
        };
        self.pick_input(target.clone(), Some(record.id.clone()), reference, fresh)
    }
    fn pick_input(
        &self,
        target: FavoriteTarget,
        id: Option<String>,
        reference: Option<&DynamicResolutionRef>,
        fresh: bool,
    ) -> Result<Option<PickInput>> {
        if let Some(reference) = reference {
            let id = id.as_deref().ok_or_else(|| CoreError::InvalidArguments {
                id: "ResolveFavoriteTarget".into(),
                message: "A reference requires the saved alias/favorite identity".into(),
            })?;
            let (capture, _) = self.referenced_base(reference, id, &target)?;
            if !fresh {
                return Ok(None);
            }
            return Ok(Some(PickInput {
                key: PickKey {
                    target,
                    reference: Some(reference.clone()),
                },
                capture: Some(capture),
                favorite_id: Some(id.into()),
            }));
        }
        Ok(matches!(
            target,
            FavoriteTarget::Template { .. } | FavoriteTarget::RemoteTemplate { .. }
        )
        .then_some(PickInput {
            key: PickKey {
                target,
                reference: None,
            },
            capture: None,
            favorite_id: id,
        }))
    }
    fn prepare_picks(
        &mut self,
        inputs: Vec<PickInput>,
        context: Option<quickthorn_api::FolderOpenContext>,
        intent: Option<String>,
    ) -> Result<Option<PreparedPick>> {
        let mut unique = Vec::<PickInput>::new();
        let mut identities = Vec::new();
        for input in inputs {
            if let Some(id) = &input.favorite_id {
                identities.push((id.clone(), input.key.target.clone()));
            }
            if !unique.iter().any(|i| i.key == input.key) {
                unique.push(input)
            }
        }
        if unique.is_empty() {
            return Ok(None);
        }
        let context = context.unwrap_or_else(|| self.capture_folder_context(None));
        self.captured_folder_context_index(&context)?;
        let public_intent = intent.is_some();
        let intent =
            intent.unwrap_or_else(|| crate::connections::generate_record_id(&Default::default()));
        let generation = self
            .folder_work
            .prepared_latest
            .get(&intent)
            .map_or(0, |g| g.wrapping_add(1));
        let (cancel, finished) = self.reserve_activation(&intent, generation)?;
        if !public_intent {
            self.folder_work.prepared_latest.remove(&intent);
        }
        let mut request = DynamicResolutionRequest::new(
            self.env_lookup(),
            self.known_folders(),
            self.local_calendar(),
        );
        request.set_cancel(cancel.clone());
        let progress = Arc::new(crate::dynamic_resolution::ResolutionProgress::new(
            self.clock.clone(),
            self.cached_drive_locations(),
        ));
        request.set_progress(progress.clone());
        Ok(Some(PreparedPick {
            progress,
            inputs: unique,
            request,
            context,
            identities,
            mounts: self.mounts.clone(),
            routing: self.mounts.routing_revision(),
            cancel,
            finished,
            transfer_capture: None,
        }))
    }
    pub fn prepare_pick_paths(&mut self, paths: &[String]) -> Result<Option<PreparedPick>> {
        self.prepare_pick_aliases(&paths.iter().map(|p| (p.clone(), None)).collect::<Vec<_>>())
    }
    pub fn prepare_pick_aliases(
        &mut self,
        paths: &[(String, Option<Box<DynamicResolutionRef>>)],
    ) -> Result<Option<PreparedPick>> {
        let mut inputs = Vec::new();
        for (text, reference) in paths {
            inputs.extend(self.pick_alias_input(text, reference.as_deref(), true)?)
        }
        self.prepare_picks(inputs, None, None)
    }
    /// Validate the operation's captured source as well as the reference before
    /// admitting native work, and again when its off-lock result returns.
    pub fn prepare_transfer_picks(
        &mut self,
        capture: u64,
        paths: &[(String, Option<Box<DynamicResolutionRef>>)],
    ) -> Result<Option<PreparedPick>> {
        let referenced = paths.iter().any(|(_, r)| r.is_some());
        if referenced {
            self.validate_transfer_pick_capture(capture)?;
        }
        let mut prepared = self.prepare_pick_aliases(paths)?;
        if referenced {
            if let Some(p) = &mut prepared {
                p.transfer_capture = Some(capture);
            }
        }
        Ok(prepared)
    }
    pub(crate) fn has_prepared_picks(&self) -> bool {
        self.folder_work.pick_results.is_some()
    }
    pub fn prepare_pick_command(&mut self, command: &Command) -> Result<Option<PreparedPick>> {
        let Command::Execute { id, args, .. } = command else {
            return Ok(None);
        };
        let mut targets = Vec::new();
        let mut context = None;
        let mut intent = None;
        match id.as_str() {
            "folders.resolve" => {
                let a: quickthorn_api::FolderResolveArgs = serde_json::from_value(args.clone())
                    .map_err(|e| CoreError::InvalidArguments {
                        id: id.clone(),
                        message: e.to_string(),
                    })?;
                self.validate_folder_resolve(&a)?;
                context = a.context;
                if let Some(t) = a.target {
                    targets.extend(self.pick_input(
                        t,
                        None,
                        a.dynamic_resolution.as_deref(),
                        false,
                    )?)
                }
                if let Some(text) = a.path {
                    targets.extend(self.pick_alias_input(
                        &text,
                        a.dynamic_resolution.as_deref(),
                        false,
                    )?)
                }
                if let Some(id) = a.favorite_id {
                    if let Some(record) = self.hotlist.get_id(&id) {
                        targets.extend(self.pick_input(
                            crate::favorites::pick_only_target(record, a.side)?,
                            Some(id.clone()),
                            a.dynamic_resolution.as_deref(),
                            false,
                        )?)
                    }
                }
            }
            "hotlist.go" if args.get("side").is_some_and(|v| !v.is_null()) => {
                let a: quickthorn_api::HotlistGoCommandArgs = serde_json::from_value(args.clone())
                    .map_err(|e| CoreError::InvalidArguments {
                        id: id.clone(),
                        message: e.to_string(),
                    })?;
                let a = a.into_fields();
                self.validate_favorite_side(&a)?;
                context = a.context.clone();
                let record = self.favorite_for_go(&a)?;
                targets.extend(self.pick_input(
                    crate::favorites::pick_only_target(record, a.side)?,
                    Some(record.id.clone()),
                    None,
                    false,
                )?);
            }
            "folders.open" => {
                let a: quickthorn_api::FolderOpenArgs = serde_json::from_value(args.clone())
                    .map_err(|e| CoreError::InvalidArguments {
                        id: id.clone(),
                        message: e.to_string(),
                    })?;
                context = Some(a.context);
                intent = Some(a.intent);
                if let Some(text) = a
                    .destination
                    .path
                    .as_deref()
                    .or_else(|| a.alias_expectation.as_ref().map(|e| e.text.as_str()))
                {
                    targets.extend(
                        self.pick_alias_input(
                            text,
                            a.alias_expectation
                                .as_ref()
                                .and_then(|e| e.dynamic_resolution.as_deref())
                                .or(a.destination.dynamic_resolution.as_deref()),
                            true,
                        )?,
                    )
                } else if a.destination.dynamic_resolution.is_some() {
                    return Err(CoreError::InvalidArguments {
                        id: id.clone(),
                        message:
                            "A resolution reference requires an alias path or alias expectation"
                                .into(),
                    });
                }
            }
            "folders.complete" => {
                let a: quickthorn_api::FolderCompletionArgs = serde_json::from_value(args.clone())
                    .map_err(|e| CoreError::InvalidArguments {
                        id: id.clone(),
                        message: e.to_string(),
                    })?;
                context = Some(a.context);
                targets.extend(self.pick_alias_input(
                    &a.text,
                    a.dynamic_resolution.as_deref(),
                    false,
                )?);
            }
            "find.start" => {
                let a: crate::FindStartArgs =
                    serde_json::from_value(args.clone()).map_err(|e| {
                        CoreError::InvalidArguments {
                            id: id.clone(),
                            message: e.to_string(),
                        }
                    })?;
                let texts = if let Some(root) = a.root {
                    vec![root]
                } else {
                    a.roots
                        .unwrap_or_default()
                        .into_iter()
                        .map(|r| r.path)
                        .collect()
                };
                if a.alias_expectations
                    .iter()
                    .any(|e| e.expectation.dynamic_resolution.is_some())
                {
                    let mut indices = std::collections::HashSet::new();
                    if a.alias_expectations.iter().any(|e| {
                        e.root_index as usize >= texts.len() || !indices.insert(e.root_index)
                    }) {
                        return Err(CoreError::InvalidArguments {
                            id: id.clone(),
                            message: "Alias expectations require distinct existing root indices"
                                .into(),
                        });
                    }
                }
                for (index, text) in texts.iter().enumerate() {
                    let reference = a
                        .alias_expectations
                        .iter()
                        .find(|e| e.root_index == index as u32)
                        .and_then(|e| e.expectation.dynamic_resolution.as_deref());
                    targets.extend(self.pick_alias_input(text, reference, true)?);
                }
            }
            _ => {}
        }
        self.prepare_picks(targets, context, intent)
    }
    pub fn prepare_pick_query(&mut self, query: &Query) -> Result<Option<PreparedPick>> {
        let Query::ResolveTransferDestination { query } = query else {
            return Ok(None);
        };
        let mut targets = Vec::new();
        match &query.input {
            quickthorn_api::FolderDestinationInput::Favorite { id, side } => {
                if let Some(record) = self.hotlist.get_id(id) {
                    targets.extend(self.pick_input(
                        crate::favorites::pick_only_target(record, *side)?,
                        Some(id.clone()),
                        None,
                        false,
                    )?)
                }
            }
            quickthorn_api::FolderDestinationInput::Target { target, .. } => {
                targets.extend(self.pick_input(target.clone(), None, None, false)?)
            }
            quickthorn_api::FolderDestinationInput::Path {
                text,
                dynamic_resolution,
            } => {
                targets.extend(self.pick_alias_input(text, dynamic_resolution.as_deref(), false)?)
            }
            quickthorn_api::FolderDestinationInput::SearchResult { id, query, .. } => {
                let (_, row) = self.cached_folder_search_result(query.clone(), Some(id))?;
                if let Some(row) = row {
                    targets.extend(self.pick_input(row.target, row.favorite_id, None, false)?)
                }
            }
        }
        self.prepare_picks(targets, query.context.clone(), None)
    }
    /// Invoke immediately after re-entering the host lock. No native lookup may
    /// occur within this scope; unknown dynamic inputs fail closed.
    pub fn finish_pick<T>(
        &mut self,
        outcome: Option<PickOutcome>,
        action: impl FnOnce(&mut Self) -> T,
    ) -> Result<T> {
        let Some(outcome) = outcome else {
            return Ok(action(self));
        };
        let p = &outcome.prepared;
        if !self.release_activation(&p.cancel) {
            return Err(CoreError::DynamicTarget {
                error: Box::new(DynamicTargetError::Cancelled),
            });
        }
        self.captured_folder_context_index(&p.context)?;
        if let Some(capture) = p.transfer_capture {
            self.validate_transfer_pick_capture(capture)?;
        }
        if self.mounts.routing_revision() != p.routing
            || p.identities.iter().any(|(id, target)| {
                !self
                    .hotlist
                    .get_id(id)
                    .is_some_and(|r| r.place.targets().any(|p| &p.target == target))
            })
        {
            return Err(CoreError::FolderTargetStale);
        }
        for input in &p.inputs {
            if let (Some(reference), Some(id)) = (&input.key.reference, &input.favorite_id) {
                self.referenced_base(reference, id, &input.key.target)?;
            }
        }
        let previous = self.folder_work.pick_results.replace(outcome.results);
        let result = action(self);
        self.folder_work.pick_results = previous;
        Ok(result)
    }
}
