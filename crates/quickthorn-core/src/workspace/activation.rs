//! Pair/group preparation owned by the caller while its workspace lock is released.
use super::*;
use crate::{DynamicResolutionRequest, ParsedTemplate};
use quickthorn_api::*;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) fn validate_expected(target: &FavoriteTarget) -> crate::Result<()> {
    if !matches!(
        target,
        FavoriteTarget::Local { .. } | FavoriteTarget::SavedConnection { .. }
    ) {
        return Err(crate::favorites::invalid(
            "expected",
            "Use a concrete local or saved-connection destination",
        )
        .into());
    }
    validate_runtime_target(target)?;
    Ok(())
}
// Validate concrete runtime geometry without applying a persisted JSON budget.
// Logical VPath roots remain valid for existing literal/provider fixtures.
pub(super) fn validate_runtime_target(target: &FavoriteTarget) -> crate::Result<()> {
    if matches!(target, FavoriteTarget::Local { .. }) {
        let path = crate::favorite_local_path(target)?;
        let bytes: usize = path
            .segments()
            .iter()
            .map(|s| crate::explicit_paths::native_byte_len(s.as_os_str()))
            .sum();
        let unit = if cfg!(windows) { 2 } else { 1 };
        let separators = path.segments().len().saturating_sub(1);
        // A Windows drive prefix adds ':' and a separator; Unix adds '/'.
        let prefix = if cfg!(windows) && path.segments().len() == 1 {
            2 * unit
        } else {
            unit
        };
        if bytes
            .saturating_add(separators * unit)
            .saturating_add(prefix)
            > 32768
        {
            return Err(CoreError::DynamicTarget {
                error: Box::new(DynamicTargetError::InvalidResolvedPath {
                    cause: InvalidResolvedPathCause::TooLong,
                    token: None,
                }),
            });
        }
        Ok(())
    } else {
        crate::favorites::validate_target(target).map_err(Into::into)
    }
}
pub(super) struct PreparedPlace {
    pub place: FavoritePlaceTarget,
    pub resolution: Option<Box<DynamicTargetResolution>>,
    pub session: Option<crate::Result<ListingSession>>,
    pub error: Option<CoreError>,
}
enum ActivationKind {
    Pair(Box<HotlistGoArgs>),
    Group(HotlistOpenGroupArgs),
}
/// One of the shared eight folder-work permits. `perform` must run outside the
/// caller's workspace mutex; `finish_favorite_activation` revalidates all captures.
#[must_use]
pub struct FavoriteActivation {
    kind: ActivationKind,
    context: FolderOpenContext,
    records: Vec<FavoriteRecord>,
    health: Vec<Option<super::favorite_health::Admission>>,
    parsed: Vec<Option<ParsedTemplate>>,
    reuse: Vec<Vec<FavoriteTarget>>,
    request: DynamicResolutionRequest,
    mounts: quickthorn_vfs::MountedProvider,
    locations: Vec<crate::Location>,
    clock: Arc<dyn crate::Clock>,
    current: Option<FavoriteTarget>,
    remote: bool,
    virtual_route: bool,
    routing: u64,
    revision: String,
    intent: String,
    generation: u64,
    cancel: Arc<AtomicBool>,
    entry_intents: Vec<String>,
    _lease: ActivationLease,
}
struct ActivationLease {
    observation: Option<Arc<std::sync::Mutex<GroupOpenStatus>>>,
    cancel: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
}
impl Drop for ActivationLease {
    fn drop(&mut self) {
        if let Some(observation) = &self.observation {
            super::folder_navigation::group::cancelled(
                &mut observation.lock().unwrap_or_else(|p| p.into_inner()),
            );
        }
        self.cancel.store(true, Ordering::Release);
        self.finished.store(true, Ordering::Release);
    }
}
pub struct FavoriteActivationOutcome {
    prepared: FavoriteActivation,
    places: Vec<PreparedPlace>,
}
impl FavoriteActivation {
    pub fn intent(&self) -> &str {
        &self.intent
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
    pub fn perform(mut self) -> FavoriteActivationOutcome {
        // Freeze both sides before either filesystem operation. The same native
        // caches, including failures, are reused for every side of this request.
        if self.parsed.len() == 2 {
            if let (Some(left), Some(right)) = (&self.parsed[0], &self.parsed[1]) {
                let _ = self.request.prepare_pair_inputs(left, right);
            }
        }
        for parsed in self.parsed.iter().flatten() {
            let _ = self.request.prepare_inputs(parsed);
        }
        let source_places: Vec<_> = self
            .records
            .iter()
            .flat_map(|r| match &r.place {
                FavoritePlace::Folder(p) => vec![p.clone()],
                FavoritePlace::Pair { left, right } => vec![left.clone(), right.clone()],
            })
            .collect();
        let mut places = Vec::with_capacity(source_places.len());
        let mut values = Vec::with_capacity(source_places.len());
        for (index, mut place) in source_places.into_iter().enumerate() {
            let mut resolution = None;
            let mut error = None;
            let mut value_for_check = None;
            if let Some(parsed) = &self.parsed[index] {
                let uses_repo = parsed.segments().iter().flat_map(|s| &s.parts).any(|p| {
                    matches!(
                        p.kind,
                        crate::TemplatePartKind::Token(crate::TemplateToken::Repo)
                    )
                });
                let result = if uses_repo && self.virtual_route {
                    Err(CoreError::DynamicTarget {
                        error: Box::new(DynamicTargetError::UnsupportedLocation {
                            cause: UnsupportedLocationCause::Virtual,
                        }),
                    })
                } else if uses_repo && self.remote {
                    Err(CoreError::DynamicTarget {
                        error: Box::new(DynamicTargetError::UnsupportedLocation {
                            cause: UnsupportedLocationCause::Remote,
                        }),
                    })
                } else {
                    self.request.resolve_filesystem(
                        &place.target,
                        parsed,
                        &self.mounts,
                        self.current.as_ref(),
                        &self.cancel,
                    )
                };
                let source = match &self.kind {
                    ActivationKind::Pair(_) => DynamicResolveSource::Favorite {
                        id: self.records[0].id.clone(),
                        side: Some(if index == 0 {
                            PairSide::Left
                        } else {
                            PairSide::Right
                        }),
                    },
                    ActivationKind::Group(_) => DynamicResolveSource::Favorite {
                        id: self.records[index].id.clone(),
                        side: None,
                    },
                };
                let mut r = DynamicTargetResolution {
                    intent: match &self.kind {
                        ActivationKind::Group(_) => self.entry_intents[index].clone(),
                        _ => self.intent.clone(),
                    },
                    generation: self.generation,
                    store_revision: self.revision.clone(),
                    source,
                    canonical_target: Some(place.target.clone()),
                    canonical_template: Some(parsed.canonical_text().into()),
                    class: Some(parsed.class()),
                    status: DynamicResolutionStatus::Complete,
                    progress: DynamicResolutionProgress::Normal,
                    facts: self.request.input_facts(parsed),
                    warnings: Vec::new(),
                    outcome: None,
                };
                match result {
                    Ok(value) => {
                        value_for_check = Some(value.clone());
                        place.target = value.destination.target.clone();
                        r.facts = value.facts;
                        r.outcome = Some(DynamicResolutionOutcome::Resolved {
                            destination: Box::new(value.destination),
                        });
                    }
                    Err(e) => {
                        r.outcome = Some(DynamicResolutionOutcome::Error {
                            error: e.clone().into(),
                        });
                        error = Some(e);
                    }
                }
                resolution = Some(Box::new(r));
            }
            places.push(PreparedPlace {
                place,
                resolution,
                session: None,
                error,
            });
            values.push(value_for_check);
        }
        // No target session (and no connection) before both fresh expectations.
        let mismatch = match &self.kind {
            ActivationKind::Pair(args) => args.expected_pair.as_ref().is_some_and(|e| {
                places[0].place.target != e.left || places[1].place.target != e.right
            }),
            _ => false,
        };
        if !mismatch {
            for (index, p) in places.iter_mut().enumerate() {
                if let Some(value) = &values[index] {
                    if let Err(e) =
                        self.request
                            .check_destination(value, &self.mounts, &self.cancel)
                    {
                        if let Some(r) = &mut p.resolution {
                            r.outcome = Some(DynamicResolutionOutcome::Error {
                                error: e.clone().into(),
                            });
                        }
                        p.error = Some(e);
                    }
                }
                if self.reuse[index].contains(&p.place.target) {
                    continue;
                }
                if p.error.is_none()
                    && matches!(p.place.target, FavoriteTarget::Local { .. })
                    && !self.cancel.load(Ordering::Acquire)
                {
                    p.session = Some(
                        crate::favorite_local_path(&p.place.target)
                            .map_err(CoreError::from)
                            .and_then(|path| {
                                self.request.begin_provider_work(&self.mounts, &path);
                                let result = super::open_session(
                                    &self.mounts,
                                    &path,
                                    &self.clock,
                                    &self.locations,
                                );
                                self.request.mark_progress();
                                result
                            }),
                    );
                }
            }
        }
        FavoriteActivationOutcome {
            prepared: self,
            places,
        }
    }
}
impl Workspace {
    pub fn prepare_favorite_activation_command(
        &mut self,
        registry: &crate::Registry<Workspace>,
        id: &str,
        args: &serde_json::Value,
    ) -> crate::Result<Option<FavoriteActivation>> {
        if id != "hotlist.go" && id != "hotlist.open_group" {
            return Ok(None);
        }
        registry.validate_args(id, args)?;
        let parse = |e: serde_json::Error| CoreError::InvalidArguments {
            id: id.into(),
            message: e.to_string(),
        };
        if id == "hotlist.go" {
            let args: HotlistGoCommandArgs = serde_json::from_value(args.clone()).map_err(parse)?;
            if !args.has_target() {
                return Ok(None);
            }
            let args = args.into_fields();
            if args.side.is_some() || !self.favorite_go_is_pair(&args)? {
                return Ok(None);
            }
            self.prepare_pair_activation(args).map(Some)
        } else {
            self.prepare_group_activation(serde_json::from_value(args.clone()).map_err(parse)?)
                .map(Some)
        }
    }
    pub(super) fn prepare_pair_activation(
        &mut self,
        mut args: HotlistGoArgs,
    ) -> crate::Result<FavoriteActivation> {
        let record = self.favorite_for_go(&args)?.clone();
        for (field, present) in [
            ("expected", args.expected.is_some()),
            ("side", args.side.is_some()),
            ("mode", args.mode != FolderOpenMode::Current),
        ] {
            if present {
                return Err(crate::favorites::invalid(
                    field,
                    "Use pair expectations and pair mode to activate both sides",
                )
                .into());
            }
        }
        if let Some(e) = &args.expected_pair {
            validate_expected(&e.left)?;
            validate_expected(&e.right)?;
        }
        if !matches!(record.place, FavoritePlace::Pair { .. }) {
            return Err(crate::favorites::invalid("id", "Choose a pair").into());
        }
        let context = args
            .context
            .clone()
            .unwrap_or_else(|| self.capture_folder_context(None));
        args.context = Some(context.clone());
        let intent = args
            .intent
            .clone()
            .unwrap_or_else(|| crate::connections::generate_record_id(&Default::default()));
        let generation = args.generation;
        self.prepare_activation(
            ActivationKind::Pair(Box::new(args)),
            context,
            vec![record],
            intent,
            generation,
        )
    }
    pub(super) fn prepare_group_activation(
        &mut self,
        mut args: HotlistOpenGroupArgs,
    ) -> crate::Result<FavoriteActivation> {
        self.check_group_generation(&args)?;
        self.check_favorite_cache()?;
        if !self.hotlist.groups().iter().any(|g| g.id == args.group_id) {
            return Err(crate::FavoriteError::NotFound { id: args.group_id }.into());
        }
        let records: Vec<_> = self
            .hotlist
            .entries()
            .iter()
            .filter(|r| {
                r.group_id.as_deref() == Some(&args.group_id)
                    && matches!(r.place, FavoritePlace::Folder(_))
            })
            .cloned()
            .collect();
        let dynamic = self
            .hotlist
            .entries()
            .iter()
            .filter(|r| r.group_id.as_deref() == Some(&args.group_id))
            .any(|r| {
                let dynamic = |p: &FavoritePlaceTarget| {
                    matches!(
                        p.target,
                        FavoriteTarget::Template { .. } | FavoriteTarget::RemoteTemplate { .. }
                    )
                };
                match &r.place {
                    FavoritePlace::Folder(p) => dynamic(p),
                    FavoritePlace::Pair { left, right } => dynamic(left) || dynamic(right),
                }
            });
        if args.intent.is_none() && dynamic {
            return Err(CoreError::InvalidArguments {
                id: "hotlist.open_group".into(),
                message: "Dynamic groups require a caller-owned intent".into(),
            });
        }
        if records.is_empty() {
            return Err(CoreError::GroupEmpty {
                group_id: args.group_id,
            });
        }
        if records.len() > PLACE_GROUP_TAB_LIMIT as usize && !args.accept_truncation {
            return Err(CoreError::GroupExceedsTabLimit {
                group_id: args.group_id,
                eligible: records.len() as u64,
                limit: PLACE_GROUP_TAB_LIMIT,
            });
        }
        let context = args
            .context
            .clone()
            .unwrap_or_else(|| self.capture_folder_context(None));
        args.context = Some(context.clone());
        let intent = args
            .intent
            .clone()
            .unwrap_or_else(|| crate::connections::generate_record_id(&Default::default()));
        args.intent = Some(intent.clone());
        let generation = args.generation;
        self.prepare_activation(
            ActivationKind::Group(args),
            context,
            records
                .into_iter()
                .take(PLACE_GROUP_TAB_LIMIT as usize)
                .collect(),
            intent,
            generation,
        )
    }
    fn prepare_activation(
        &mut self,
        kind: ActivationKind,
        context: FolderOpenContext,
        records: Vec<FavoriteRecord>,
        intent: String,
        generation: u64,
    ) -> crate::Result<FavoriteActivation> {
        self.poll_favorite_health();
        self.captured_folder_context_index(&context)?;
        let parsed = records
            .iter()
            .flat_map(|r| match &r.place {
                FavoritePlace::Folder(p) => vec![&p.target],
                FavoritePlace::Pair { left, right } => vec![&left.target, &right.target],
            })
            .map(|t| self.hotlist.parsed_template(t).cloned())
            .collect();
        let panes = match &kind {
            ActivationKind::Pair(args) => vec![
                if args.swap {
                    PaneSide::Right
                } else {
                    PaneSide::Left
                },
                if args.swap {
                    PaneSide::Left
                } else {
                    PaneSide::Right
                },
            ],
            ActivationKind::Group(_) => vec![context.source.pane; records.len()],
        };
        let reuse = panes.into_iter().map(|pane| {
            let current_only = matches!(&kind, ActivationKind::Pair(a) if a.pair_mode == Some(PairOpenMode::CurrentTabs));
            let capture = if pane == context.source.pane { &context.source } else { &context.other };
            self.column(pane).tabs().iter().filter(|tab| !current_only || tab.id() == capture.tab).filter_map(|tab| self.cached_folder_target(tab)).collect()
        }).collect();
        let tab = self
            .column(context.source.pane)
            .tabs()
            .iter()
            .find(|t| t.id() == context.source.tab)
            .ok_or(CoreError::FolderTargetStale)?;
        let current = tab
            .file()
            .ok()
            .map(|f| crate::favorite_local_target(f.path()));
        let remote = tab.live_remote_path().is_some();
        let virtual_route = matches!(tab.file(), Err(CoreError::NotFileRoute));
        let (cancel, finished) = self.reserve_activation(&intent, generation)?;
        let mut request = DynamicResolutionRequest::new(
            self.env_lookup(),
            self.known_folders(),
            self.local_calendar(),
        );
        request.set_cancel(cancel.clone());
        let observation = if let ActivationKind::Group(args) = &kind {
            let observation = Arc::new(std::sync::Mutex::new(GroupOpenStatus {
                intent: intent.clone(),
                generation,
                status: DynamicResolutionStatus::Pending,
                progress: DynamicResolutionProgress::Normal,
                result: None,
                error: None,
            }));
            let progress = Arc::new(crate::dynamic_resolution::ResolutionProgress::new(
                self.clock.clone(),
                self.cached_drive_locations(),
            ));
            request.set_progress(progress.clone());
            self.register_group_preparation(&cancel, args.clone(), observation.clone(), progress);
            Some(observation)
        } else {
            None
        };
        // Entry identities are core-owned and independent of the public string's
        // byte length. They also address retained missing-folder plans.
        let entry_intents = (0..records.len())
            .map(|_| crate::connections::generate_record_id(&Default::default()))
            .collect();
        let health: Vec<_> = records
            .iter()
            .map(|record| self.favorite_health_admission(record))
            .collect();
        self.remember_favorite_health_admissions(&intent, &health);
        Ok(FavoriteActivation {
            kind,
            context,
            records,
            health,
            parsed,
            reuse,
            request,
            mounts: self.mounts.clone(),
            clock: self.clock.clone(),
            locations: self.cached_drive_locations(),
            current,
            remote,
            virtual_route,
            routing: self.mounts.routing_revision(),
            revision: self.hotlist.revision(),
            intent,
            generation,
            entry_intents,
            _lease: ActivationLease {
                observation,
                cancel: cancel.clone(),
                finished,
            },
            cancel,
        })
    }
    pub fn finish_favorite_activation(
        &mut self,
        outcome: FavoriteActivationOutcome,
    ) -> crate::Result<QueryResult> {
        let FavoriteActivationOutcome {
            prepared: p,
            places,
        } = outcome;
        let group = self.take_group_preparation(&p.cancel);
        let result = (|| {
            if !self.release_activation(&p.cancel) {
                return Err(CoreError::DynamicTarget {
                    error: Box::new(DynamicTargetError::Cancelled),
                });
            }
            self.check_favorite_cache()?;
            self.captured_folder_context_index(&p.context)?;
            if self.mounts.routing_revision() != p.routing
                || (matches!(p.kind, ActivationKind::Group(_))
                    && self.hotlist.revision() != p.revision)
                || p.records
                    .iter()
                    .any(|r| self.hotlist.get_id(&r.id) != Some(r))
            {
                return Err(CoreError::FolderTargetStale);
            }
            self.retain_missing_places(
                &p.context,
                &p.records,
                &places,
                match &p.kind {
                    ActivationKind::Pair(args) => Some(args.as_ref()),
                    _ => None,
                },
                p.routing,
            )?;
            match p.kind {
                ActivationKind::Pair(args) => self
                    .open_prepared_pair(
                        *args,
                        p.records
                            .into_iter()
                            .next()
                            .ok_or(CoreError::FolderTargetStale)?,
                        places,
                        p.health.into_iter().next().flatten(),
                    )
                    .map(QueryResult::PairOpen),
                ActivationKind::Group(args) => self
                    .open_prepared_group(args, p.records, places, p.health)
                    .map(QueryResult::GroupOpen),
            }
        })();
        if let Some(group) = group {
            self.finish_group_observation(*group, &result);
        }
        result
    }
}
