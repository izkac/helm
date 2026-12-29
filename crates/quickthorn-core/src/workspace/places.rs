//! favorite-places: pair activation (Decisions 1-3), Open group as tabs
//! (Decision 4) and their in-memory Undo-open receipt (Decision 8), which
//! [`Workspace::undo_place_open`] consumes.
//!
//! A pair is one place, so every synchronously knowable check for both sides
//! runs before any pane changes: target resolution and saved-connection
//! existence through the shared [`Workspace::resolve_folder_destination`],
//! the captured tabs, each local side's metadata preflight through the same
//! `open_session` a navigation uses, and each remote side's cache-only mount
//! resolution. A side that fails drops every session already opened for the
//! other side (dropping cancels its enumeration) and nothing changes. Remote
//! sides then join the shared folder path (connection coordinator, loading
//! and recovery) after the local sides are installed, so a refused side
//! starts no connection attempt.
//!
//! A tab already at a side's or entry's target is reused, including a remote
//! place's pending or recovery tab (matched by its typed endpoint identity);
//! one still owned by its pending intent answers that intent, so repeating an
//! activation never starts a second intent, tab or connection attempt.
//!
//! A group is a set of independent places: entries open one at a time in
//! saved order in the invoking pane, a failing entry is skipped with its cause
//! and gets no tab, and remote entries queue behind the first entry of their
//! saved connection, so one activation makes at most one connection attempt
//! per saved connection.
use super::activation::PreparedPlace;
use super::arrival::apply_arrival_view;
use super::folder_navigation::Placeholder;
use super::{history::HistoryMode, Tab, Workspace};
use crate::error::{CoreError, Result};
use crate::favorites::{favorite_local_path, invalid};
use crate::ListingSession;
use quickthorn_api::{
    CapturedFolderPane, FavoritePlace, FavoritePlaceTarget, FavoriteTarget, FolderOpenArgs,
    FolderOpenContext, FolderOpenMode, FolderOpenResult, FolderResolveArgs, FolderSearchSource,
    FolderWorkStatus, GroupEntryOutcome, GroupOpenResult, HotlistGoArgs, HotlistOpenGroupArgs,
    PairOpenMode, PairOpenResult, PairSide, PairSideOutcome, PaneRoute, PaneSide, PlaceOpenOutcome,
    PlaceSkipReason, TabId, UndoOpenResult, UndoOpenTab, UndoOpenTabOutcome, PLACE_GROUP_TAB_LIMIT,
};

/// Per saved connection within one group activation: the intent later entries
/// wait for, or the outcome they share when the first entry could not start.
type ConnectionLeaders =
    std::collections::HashMap<String, std::result::Result<String, PlaceOpenOutcome>>;
use quickthorn_vfs::VPath;

/// The workspace's record of its most recent pair or group activation, kept in
/// memory only and replaced by the next one. Undo open reverts each effect
/// independently from these records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaceOpenReceipt {
    /// The pane that invoked the activation; Undo open returns focus to it.
    pub invoking: PaneSide,
    /// Each pane's active tab before the activation, left then right.
    pub previous_active: Vec<(PaneSide, TabId)>,
    /// Tabs the activation created, with their route generation at install.
    pub created: Vec<(PaneSide, TabId, u64)>,
    /// Tabs navigated in place, with their route generation after navigation.
    pub navigated: Vec<(PaneSide, TabId, u64)>,
    /// Folder intents of remote sides accepted into the shared path; their tabs
    /// arrive later and are read from `folder_open_result`.
    pub pending: Vec<String>,
}

/// How one side reaches its pane once every check has passed.
enum Arrival {
    /// A tab already at the target: activated, never navigated.
    Reuse(TabId),
    /// A validated local folder whose session is already open.
    Local {
        path: VPath,
        session: ListingSession,
    },
    /// A saved connection, planned here and accepted after the local sides
    /// are installed.
    Remote(RemotePlace),
}

/// A remote place planned from caches only: its target, the deep folder its
/// tab shows from acceptance and the typed endpoint identity that tab retains.
struct RemotePlace {
    target: FavoriteTarget,
    path: VPath,
    identity: quickthorn_api::RemoteRouteIdentity,
    resolution: Option<Box<quickthorn_api::DynamicTargetResolution>>,
}

struct SidePlan {
    side: PairSide,
    pane: PaneSide,
    capture: CapturedFolderPane,
    place: FavoritePlaceTarget,
    arrival: Arrival,
}

fn side_label(side: PairSide) -> &'static str {
    match side {
        PairSide::Left => "left",
        PairSide::Right => "right",
    }
}

fn pane_of(side: PairSide) -> PaneSide {
    match side {
        PairSide::Left => PaneSide::Left,
        PairSide::Right => PaneSide::Right,
    }
}

/// Where a saved connection's deep folder lives before its endpoint is
/// mounted. SFTP mount roots are deterministic for the endpoint, so the shared
/// reconnect reopens exactly this path. An SMB share's OS mount path is known
/// only once it is mounted, so this is a stable stand-in under `/remote/smb`.
fn placeholder_path(saved: &crate::SavedConnection, relative: &str) -> Result<VPath> {
    let base = match saved.kind {
        crate::ConnectionKind::Transfer(p) => VPath::from_os_path(
            &crate::Location::transfer(
                p,
                &saved.username,
                &saved.host,
                saved.port,
                saved.remote_root.as_deref().unwrap_or("/"),
                None,
            )
            .root,
        )
        .map_err(CoreError::Path)?,
        crate::ConnectionKind::Sftp => VPath::from_os_path(
            &crate::Location::sftp(
                &saved.username,
                &saved.host,
                saved.port,
                saved.remote_root.as_deref().unwrap_or("/"),
            )
            .root,
        )
        .map_err(CoreError::Path)?,
        crate::ConnectionKind::Smb => VPath::from_segments(
            [
                "remote",
                "smb",
                saved.host.as_str(),
                saved.share.as_deref().unwrap_or(""),
            ]
            .into_iter()
            .filter(|segment| !segment.is_empty())
            .map(quickthorn_vfs::VfsName::from)
            .collect(),
        ),
    };
    super::folder_navigation::normalize_folder_components(base.segments().to_vec(), relative.into())
}

/// A typed-target open through the shared folder path, under a fresh intent.
fn place_open_args(
    target: FavoriteTarget,
    context: FolderOpenContext,
    mode: FolderOpenMode,
) -> FolderOpenArgs {
    FolderOpenArgs {
        expected: None,
        generation: 0,
        alias_expectation: None,
        destination: FolderResolveArgs {
            project: None,
            dynamic_resolution: None,
            favorite_id: None,
            target: Some(target),
            path: None,
            source: FolderSearchSource::Favorites,
            context: None,
            side: None,
        },
        context,
        mode,
        existing_tab: None,
        intent: crate::connections::generate_record_id(&std::collections::HashSet::new()),
    }
}

/// The shared folder path's receipt as a place outcome. Acceptance is
/// `PendingConnection`, never `Opened`.
fn place_outcome(result: Result<FolderOpenResult>) -> PlaceOpenOutcome {
    match result {
        Ok(result) => match result.status {
            FolderWorkStatus::Pending => PlaceOpenOutcome::PendingConnection {
                intent: result.intent,
                tab: result.tab,
                connection_attempt: result.connection_attempt,
            },
            FolderWorkStatus::Opened => match result.tab {
                Some(tab) => PlaceOpenOutcome::Opened { tab },
                None => PlaceOpenOutcome::Stale { tab: None },
            },
            FolderWorkStatus::Unchanged | FolderWorkStatus::Switched => match result.tab {
                Some(tab) => PlaceOpenOutcome::Reused { tab },
                None => PlaceOpenOutcome::Stale { tab: None },
            },
            FolderWorkStatus::Stale => PlaceOpenOutcome::Stale { tab: result.tab },
            _ => PlaceOpenOutcome::Failed {
                error: result
                    .error
                    .unwrap_or_else(|| CoreError::FolderTargetStale.into()),
                tab: result.tab,
            },
        },
        Err(CoreError::FolderTargetStale) => PlaceOpenOutcome::Stale { tab: None },
        Err(error) => PlaceOpenOutcome::Failed {
            error: error.into(),
            tab: None,
        },
    }
}

impl Workspace {
    /// Whether the place commands can run now, with the reasons they cannot.
    /// Cache-only; opens no provider. `group_id` names the group Open group as
    /// tabs would act on.
    pub fn place_availability(&self, group_id: Option<&str>) -> quickthorn_api::PlaceAvailability {
        use quickthorn_api::{PlaceCommandState, PlaceUnavailable};
        let state = |reasons: Vec<PlaceUnavailable>| {
            if reasons.is_empty() {
                PlaceCommandState::Available
            } else {
                PlaceCommandState::Unavailable { reasons }
            }
        };
        let not_durable = [PaneSide::Left, PaneSide::Right]
            .into_iter()
            .filter(|&pane| {
                self.cached_folder_target(self.column(pane).active())
                    .is_none()
            })
            .map(|pane| PlaceUnavailable::PaneNotDurable { pane })
            .collect();
        let open_group = group_id.map(|group_id| {
            let known = self
                .hotlist
                .groups()
                .iter()
                .any(|group| group.id == group_id);
            let has_folder = self.hotlist.entries().iter().any(|record| {
                record.group_id.as_deref() == Some(group_id)
                    && matches!(record.place, FavoritePlace::Folder(_))
            });
            state(match (known, has_folder) {
                (false, _) => vec![PlaceUnavailable::UnknownGroup {
                    group_id: group_id.to_owned(),
                }],
                (true, false) => vec![PlaceUnavailable::GroupEmpty {
                    group_id: group_id.to_owned(),
                }],
                (true, true) => Vec::new(),
            })
        });
        quickthorn_api::PlaceAvailability {
            add_both_panes: state(not_durable),
            open_group,
            undo_open: state(if self.place_receipt.is_none() {
                vec![PlaceUnavailable::NoReceipt]
            } else {
                Vec::new()
            }),
        }
    }

    /// The latest pair or group activation's receipt, if any.
    pub fn place_open_receipt(&self) -> Option<&PlaceOpenReceipt> {
        self.place_receipt.as_ref()
    }

    /// `hotlist.undo_open`: revert each effect of the latest pair or group
    /// activation that the user has not changed since, then reactivate each
    /// pane's previously active tab and return focus to the invoking pane.
    ///
    /// A created tab closes when its route generation is unchanged (an
    /// unchanged pane's last tab stays); a tab navigated in place goes back
    /// through its own history. Pending folder work owned by a reverted tab is
    /// cancelled first, which ends its connection attempt. Favorite records,
    /// files and file-operation Undo are not touched. The receipt is consumed.
    ///
    /// # Errors
    /// [`CoreError::NothingToUndoOpen`] without a receipt.
    pub fn undo_place_open(&mut self) -> Result<UndoOpenResult> {
        let receipt = self
            .place_receipt
            .take()
            .ok_or(CoreError::NothingToUndoOpen)?;
        let mut tabs = Vec::with_capacity(receipt.created.len() + receipt.navigated.len());
        let effects = receipt
            .created
            .iter()
            .map(|effect| (effect, true))
            .chain(receipt.navigated.iter().map(|effect| (effect, false)));
        for (&(pane, tab, generation), created) in effects {
            let current = self
                .column(pane)
                .tabs()
                .iter()
                .position(|candidate| candidate.id() == tab)
                .map(|index| (index, self.column(pane).tabs()[index].route_generation()));
            let outcome = match current {
                None => UndoOpenTabOutcome::Gone,
                Some((_, now)) if now != generation => UndoOpenTabOutcome::Changed,
                Some(_) if created && self.column(pane).tabs().len() == 1 => {
                    UndoOpenTabOutcome::KeptLastTab
                }
                Some((index, _)) => {
                    self.cancel_place_work_of(tab, &receipt.pending);
                    if created {
                        self.close_tab(pane, index)?;
                        UndoOpenTabOutcome::Closed
                    } else {
                        let back = self
                            .column(pane)
                            .tab(index)
                            .and_then(|tab| tab.peek_history_back().cloned());
                        match back {
                            Some(route) => {
                                self.navigate_route_tab(pane, index, route, HistoryMode::Back)?;
                                UndoOpenTabOutcome::Returned
                            }
                            None => UndoOpenTabOutcome::Changed,
                        }
                    }
                }
            };
            tabs.push(UndoOpenTab { pane, tab, outcome });
        }
        let mut reactivated = Vec::with_capacity(receipt.previous_active.len());
        for &(pane, tab) in &receipt.previous_active {
            if self.activate_tab_in_pane(pane, tab).is_ok() {
                reactivated.push(tab);
            }
        }
        self.set_active_side(receipt.invoking);
        Ok(UndoOpenResult {
            tabs,
            reactivated,
            focus: receipt.invoking,
        })
    }

    /// The latest receipt's record of `tab` at route generation `from` moves
    /// to `to`: an automatic effect of the activation itself (its session
    /// arriving, or its initial listing failing into recovery) is not a user
    /// change, so Undo open still reverts that tab.
    pub(super) fn advance_place_receipt(&mut self, tab: TabId, from: u64, to: u64) {
        if let Some(receipt) = &mut self.place_receipt {
            for (_, recorded_tab, recorded) in receipt
                .created
                .iter_mut()
                .chain(receipt.navigated.iter_mut())
            {
                if *recorded_tab == tab && *recorded == from {
                    *recorded = to;
                }
            }
        }
    }

    /// Cancel every pending place intent of `intents` whose tab is `tab`; the
    /// shared cancellation abandons its connection attempt.
    fn cancel_place_work_of(&mut self, tab: TabId, intents: &[String]) {
        for intent in intents {
            if self.place_intent_tab(intent) == Some(tab) {
                // Already settled work is not an error here.
                let _ = self.cancel_folder_work(intent);
            }
        }
    }

    /// Whether the record `hotlist.go` names is a pair (shared dispatch routes
    /// it to [`Self::open_pair_favorite`]).
    pub fn favorite_go_is_pair(&self, args: &HotlistGoArgs) -> Result<bool> {
        Ok(self.favorite_for_go(args)?.kind() == quickthorn_api::FavoriteRecordKind::Pair)
    }

    /// `hotlist.go` on a pair: open both sides with explicit panes.
    ///
    /// # Errors
    /// [`CoreError::PairSideInvalid`] naming every side that failed a
    /// synchronous check (nothing changed, no connection attempt started),
    /// [`CoreError::FolderTargetStale`] for a stale captured context, and a
    /// typed argument error for `side` or a single-folder `mode`.
    pub fn open_pair_favorite(&mut self, args: HotlistGoArgs) -> Result<PairOpenResult> {
        let prepared = self.prepare_pair_activation(args)?;
        match self.finish_favorite_activation(prepared.perform())? {
            quickthorn_api::QueryResult::PairOpen(r) => Ok(r),
            _ => Err(CoreError::FolderTargetStale),
        }
    }

    pub(super) fn open_prepared_pair(
        &mut self,
        args: HotlistGoArgs,
        mut record: quickthorn_api::FavoriteRecord,
        mut prepared: Vec<PreparedPlace>,
        health: Option<super::favorite_health::Admission>,
    ) -> Result<PairOpenResult> {
        let resolutions = quickthorn_api::DynamicPairResolutions {
            left: prepared[0].resolution.clone(),
            right: prepared[1].resolution.clone(),
        };
        let mut failures = Vec::new();
        let mut dynamic_errors = Vec::new();
        let preparing_failed = prepared
            .iter()
            .any(|p| p.error.is_some() || p.session.as_ref().is_some_and(Result::is_err));
        for (side, p) in [
            (PairSide::Left, &prepared[0]),
            (PairSide::Right, &prepared[1]),
        ] {
            let error = p
                .error
                .as_ref()
                .or_else(|| p.session.as_ref().and_then(|s| s.as_ref().err()))
                .cloned()
                .or_else(|| {
                    if !preparing_failed {
                        return None;
                    }
                    self.resolve_prepared_folder_destination(
                        FolderResolveArgs {
                            project: None,
                            dynamic_resolution: None,
                            target: Some(p.place.target.clone()),
                            favorite_id: None,
                            path: None,
                            source: FolderSearchSource::Favorites,
                            context: None,
                            side: None,
                        },
                        p.resolution.as_deref(),
                    )
                    .and_then(|d| {
                        if matches!(d.target, FavoriteTarget::SavedConnection { .. }) {
                            self.plan_remote_place(&d.target).map(|_| ())
                        } else {
                            Ok(())
                        }
                    })
                    .err()
                });
            if let Some(e) = &error {
                failures.push((side, e.clone()));
                if let CoreError::DynamicTarget { error } = e {
                    dynamic_errors.push(quickthorn_api::DynamicPairSideError {
                        side,
                        error: *error.clone(),
                    });
                }
            }
        }
        if !failures.is_empty() {
            for (_, error) in &failures {
                if self.favorite_health_failed(health.clone(), error) {
                    break;
                }
            }
            return Err(CoreError::PairSideInvalid {
                id: record.id,
                sides: failures.iter().map(|(s, _)| *s).collect(),
                dynamic_errors,
                reason: failures
                    .iter()
                    .map(|(s, e)| format!("{} side: {e}", side_label(*s)))
                    .collect::<Vec<_>>()
                    .join("; "),
            });
        }
        if args.expected_pair.as_ref().is_some_and(|e| {
            e.left != prepared[0].place.target || e.right != prepared[1].place.target
        }) {
            return Err(CoreError::PairResolutionChanged {
                resolutions: Box::new(resolutions),
            });
        }
        record.place = FavoritePlace::Pair {
            left: prepared[0].place.clone(),
            right: prepared[1].place.clone(),
        };
        let FavoritePlace::Pair { left, right } = record.place else {
            return Err(invalid("id", "Only a pair favorite opens both panes").into());
        };
        if args.side.is_some() {
            return Err(invalid(
                "side",
                "A side picks a destination; it cannot be combined with opening a pair",
            )
            .into());
        }
        if args.mode != FolderOpenMode::Current {
            return Err(invalid("mode", "A pair opens with pair_mode, not a folder mode").into());
        }
        let mode = args.pair_mode.unwrap_or_default();
        let context = args
            .context
            .unwrap_or_else(|| self.capture_folder_context(None));
        self.captured_folder_context_index(&context)?;
        let invoking = context.source.pane;

        // Phase 1: every synchronous check for both sides, no pane change.
        let mut plans = Vec::with_capacity(2);
        let mut failures = Vec::new();
        for (side, place) in [(PairSide::Left, left), (PairSide::Right, right)] {
            let prepared = prepared.remove(0);
            let pane = if args.swap {
                pane_of(side).other()
            } else {
                pane_of(side)
            };
            let capture = if pane == context.source.pane {
                context.source.clone()
            } else {
                context.other.clone()
            };
            match self.plan_pair_side(side, pane, capture, place, mode, prepared) {
                Ok(plan) => plans.push(plan),
                Err(error) => failures.push((side, error)),
            }
        }
        if !failures.is_empty() {
            // Dropping the plans drops every opened session, which cancels its
            // enumeration.
            drop(plans);
            for (_, error) in &failures {
                if self.favorite_health_failed(health.clone(), error) {
                    break;
                }
            }
            return Err(CoreError::PairSideInvalid {
                id: record.id,
                dynamic_errors: Vec::new(),
                sides: failures.iter().map(|(side, _)| *side).collect(),
                reason: failures
                    .iter()
                    .map(|(side, error)| format!("{} side: {error}", side_label(*side)))
                    .collect::<Vec<_>>()
                    .join("; "),
            });
        }

        // Phase 2: install reused and local sides, then admit remote sides.
        let mut receipt = PlaceOpenReceipt {
            invoking,
            previous_active: [PaneSide::Left, PaneSide::Right]
                .into_iter()
                .map(|pane| (pane, self.column(pane).active().id()))
                .collect(),
            created: Vec::new(),
            navigated: Vec::new(),
            pending: Vec::new(),
        };
        let mut outcomes = Vec::with_capacity(2);
        let mut remotes = Vec::new();
        for plan in plans {
            let outcome = match plan.arrival {
                Arrival::Reuse(tab) => {
                    self.activate_tab_in_pane(plan.pane, tab)?;
                    self.reuse_place_tab(tab, plan.place.view.as_ref())
                }
                Arrival::Local { path, session } => match mode {
                    PairOpenMode::NewTabs => {
                        let (tab, generation) = self.install_place_tab(plan.pane, path, session);
                        self.queue_arrival_landing(tab, plan.place.view.as_ref());
                        receipt.created.push((plan.pane, tab, generation));
                        PlaceOpenOutcome::Opened { tab }
                    }
                    PairOpenMode::CurrentTabs => {
                        let index = self.captured_folder_index(&plan.capture)?;
                        self.install_folder_session(
                            (plan.pane, index),
                            path,
                            session,
                            HistoryMode::Push,
                            None,
                            plan.place.view.as_ref(),
                        )?;
                        self.activate_tab_in_pane(plan.pane, plan.capture.tab)?;
                        self.queue_arrival_landing(plan.capture.tab, plan.place.view.as_ref());
                        let generation = self
                            .column(plan.pane)
                            .tab(index)
                            .map_or(0, Tab::route_generation);
                        receipt
                            .navigated
                            .push((plan.pane, plan.capture.tab, generation));
                        PlaceOpenOutcome::Opened {
                            tab: plan.capture.tab,
                        }
                    }
                },
                Arrival::Remote(remote) => {
                    remotes.push((plan.side, plan.pane, plan.capture, plan.place, remote));
                    continue;
                }
            };
            outcomes.push((plan.side, plan.pane, outcome));
        }
        // Remote sides only after every local side is installed: each gets its
        // tab now, in the shared recovery route at the saved deep folder.
        for (side, pane, capture, place, mut remote) in remotes {
            remote.resolution = match side {
                PairSide::Left => resolutions.left.clone(),
                PairSide::Right => resolutions.right.clone(),
            };
            let navigate = match mode {
                PairOpenMode::NewTabs => None,
                PairOpenMode::CurrentTabs => Some(self.captured_folder_index(&capture)?),
            };
            let outcome =
                self.accept_remote_place(pane, navigate, remote, place.view, None, &mut receipt)?;
            outcomes.push((side, pane, outcome));
        }
        self.set_active_side(invoking);
        self.place_receipt = Some(receipt);

        let mut left = None;
        let mut right = None;
        for (side, pane, outcome) in outcomes {
            let slot = match side {
                PairSide::Left => &mut left,
                PairSide::Right => &mut right,
            };
            *slot = Some(PairSideOutcome { pane, outcome });
        }
        let missing = || invalid("pair", "A pair side produced no outcome");
        let result = PairOpenResult {
            resolutions: (resolutions.left.is_some() || resolutions.right.is_some())
                .then_some(Box::new(resolutions)),
            id: record.id,
            mode,
            swapped: args.swap,
            left: left.ok_or_else(missing)?,
            right: right.ok_or_else(missing)?,
            undo_available: true,
        };
        self.track_place_health(health, &[&result.left.outcome, &result.right.outcome]);
        Ok(result)
    }

    /// `hotlist.open_group`: open a group's single-folder favorites as tabs in
    /// the captured invoking pane.
    ///
    /// # Errors
    /// [`CoreError::GroupEmpty`] when the group holds no single-folder
    /// favorite, [`CoreError::GroupExceedsTabLimit`] above
    /// [`PLACE_GROUP_TAB_LIMIT`] without `accept_truncation`, a not-found
    /// favorite error for an unknown group and [`CoreError::FolderTargetStale`]
    /// for a stale capture, and [`CoreError::GroupNothingOpened`] with every
    /// attempted entry's typed cause when no entry opens, is reused or is
    /// accepted; each changes nothing and records no receipt.
    pub fn open_group_tabs(&mut self, args: HotlistOpenGroupArgs) -> Result<GroupOpenResult> {
        let prepared = self.prepare_group_activation(args)?;
        match self.finish_favorite_activation(prepared.perform())? {
            quickthorn_api::QueryResult::GroupOpen(r) => Ok(r),
            _ => Err(CoreError::FolderTargetStale),
        }
    }

    pub(super) fn open_prepared_group(
        &mut self,
        args: HotlistOpenGroupArgs,
        records: Vec<quickthorn_api::FavoriteRecord>,
        prepared: Vec<PreparedPlace>,
        health: Vec<Option<super::favorite_health::Admission>>,
    ) -> Result<GroupOpenResult> {
        if records
            .iter()
            .any(|r| self.hotlist.get_id(&r.id) != Some(r))
        {
            return Err(CoreError::FolderTargetStale);
        }
        let mut prepared: std::collections::VecDeque<_> = prepared.into();
        let mut health: std::collections::VecDeque<_> = health.into();
        self.check_favorite_cache()?;
        if !self
            .hotlist
            .groups()
            .iter()
            .any(|group| group.id == args.group_id)
        {
            return Err(crate::FavoriteError::NotFound { id: args.group_id }.into());
        }
        let context = args
            .context
            .unwrap_or_else(|| self.capture_folder_context(None));
        self.captured_folder_context_index(&context)?;
        let pane = context.source.pane;
        let limit = usize::try_from(PLACE_GROUP_TAB_LIMIT).unwrap_or(usize::MAX);

        // Saved order; only the attempted entries and the first pair IDs are kept.
        let mut attempted = Vec::with_capacity(limit);
        let mut eligible = 0u64;
        let mut skipped_pair_ids = Vec::new();
        let mut skipped_pairs = 0u64;
        for record in self.hotlist.entries() {
            if record.group_id.as_deref() != Some(args.group_id.as_str()) {
                continue;
            }
            match &record.place {
                FavoritePlace::Folder(place) => {
                    eligible += 1;
                    if attempted.len() < limit {
                        attempted.push((record.id.clone(), place.clone()));
                    }
                }
                FavoritePlace::Pair { .. } => {
                    skipped_pairs += 1;
                    if skipped_pair_ids.len() < limit {
                        skipped_pair_ids.push(record.id.clone());
                    }
                }
            }
        }
        if eligible == 0 {
            return Err(CoreError::GroupEmpty {
                group_id: args.group_id,
            });
        }
        if eligible > PLACE_GROUP_TAB_LIMIT && !args.accept_truncation {
            return Err(CoreError::GroupExceedsTabLimit {
                group_id: args.group_id,
                eligible,
                limit: PLACE_GROUP_TAB_LIMIT,
            });
        }
        let not_attempted = eligible - attempted.len() as u64;

        let mut receipt = PlaceOpenReceipt {
            invoking: pane,
            previous_active: [PaneSide::Left, PaneSide::Right]
                .into_iter()
                .map(|side| (side, self.column(side).active().id()))
                .collect(),
            created: Vec::new(),
            navigated: Vec::new(),
            pending: Vec::new(),
        };
        let mut leaders = ConnectionLeaders::new();
        let mut first_live: Option<PlaceOpenOutcome> = None;
        let mut entries = Vec::with_capacity(attempted.len());
        for (id, _) in attempted {
            let health = health.pop_front().flatten();
            let p = prepared.pop_front().ok_or(CoreError::FolderTargetStale)?;
            let resolution = p.resolution.clone();
            let outcome = if let Some(error) = p.error.as_ref() {
                self.favorite_health_failed(health.clone(), error);
                PlaceOpenOutcome::Failed {
                    error: error.clone().into(),
                    tab: None,
                }
            } else {
                self.open_group_entry(p, &context, &mut leaders, &mut receipt, health.clone())
            };
            self.track_place_health(health, &[&outcome]);
            if first_live.is_none()
                && matches!(
                    outcome,
                    PlaceOpenOutcome::Opened { .. }
                        | PlaceOpenOutcome::Reused { .. }
                        | PlaceOpenOutcome::PendingConnection { .. }
                )
            {
                first_live = Some(outcome.clone());
            }
            entries.push(GroupEntryOutcome {
                id,
                outcome,
                resolution,
            });
        }

        // Nothing opened, was reused or was accepted, and no tab was created:
        // nothing changed, so the activation fails with every entry's cause.
        if first_live.is_none() && receipt.created.is_empty() {
            return Err(CoreError::GroupNothingOpened {
                group_id: args.group_id,
                detail: Box::new(quickthorn_api::GroupNothingOpened {
                    eligible,
                    entries,
                    not_attempted,
                    skipped_pairs,
                }),
            });
        }
        // The first live entry is shown; when none is live (a remote entry
        // whose start failed still keeps its recovery tab) the pane keeps its
        // tab.
        let shown = match first_live {
            Some(
                PlaceOpenOutcome::Opened { tab }
                | PlaceOpenOutcome::Reused { tab }
                | PlaceOpenOutcome::PendingConnection { tab: Some(tab), .. },
            ) => tab,
            _ => receipt
                .previous_active
                .iter()
                .find(|(side, _)| *side == pane)
                .map_or_else(|| self.column(pane).active().id(), |(_, tab)| *tab),
        };
        self.activate_tab_in_pane(pane, shown)?;
        self.set_active_side(pane);
        self.place_receipt = Some(receipt);
        Ok(GroupOpenResult {
            group_id: args.group_id,
            pane,
            eligible,
            entries,
            not_attempted,
            skipped_pair_ids,
            skipped_pairs,
            undo_available: true,
        })
    }

    /// One group entry, validated before its tab exists. A target that cannot
    /// be resolved (unresolved, forgotten connection, not durable here) is
    /// skipped with its repair cause; a local folder that fails its preflight,
    /// or a remote one whose cached mount resolution fails, is reported failed
    /// and gets no tab. An entry whose target already has a tab in the pane
    /// (an earlier entry's, or a pending or recovery tab of an earlier
    /// activation) reuses it.
    fn open_group_entry(
        &mut self,
        prepared: PreparedPlace,
        context: &FolderOpenContext,
        leaders: &mut ConnectionLeaders,
        receipt: &mut PlaceOpenReceipt,
        health: Option<super::favorite_health::Admission>,
    ) -> PlaceOpenOutcome {
        let PreparedPlace {
            place,
            session: prepared_session,
            resolution,
            ..
        } = prepared;
        let pane = context.source.pane;
        let target = match self.resolve_prepared_folder_destination(
            FolderResolveArgs {
                project: None,
                dynamic_resolution: None,
                favorite_id: None,
                target: Some(place.target.clone()),
                path: None,
                source: FolderSearchSource::Favorites,
                context: None,
                side: None,
            },
            resolution.as_deref(),
        ) {
            Ok(destination) => destination.target,
            Err(error) => {
                self.favorite_health_failed(health.clone(), &error);
                return PlaceOpenOutcome::Skipped {
                    reason: PlaceSkipReason::NeedsRepair {
                        reason: error.to_string(),
                    },
                };
            }
        };
        if let Some(tab) = self.tab_at_target(pane, &target) {
            let outcome = self.reuse_place_tab(tab, place.view.as_ref());
            // A reused intent still connecting leads its saved connection:
            // later entries on it start behind that intent, not beside it.
            if let (
                FavoriteTarget::SavedConnection { connection_id, .. },
                PlaceOpenOutcome::PendingConnection { intent, .. },
            ) = (&target, &outcome)
            {
                leaders
                    .entry(connection_id.clone())
                    .or_insert(Ok(intent.clone()));
            }
            return outcome;
        }
        let FavoriteTarget::SavedConnection { connection_id, .. } = &target else {
            let opened = favorite_local_path(&target)
                .map_err(CoreError::from)
                .and_then(|path| {
                    let session = prepared_session.ok_or(CoreError::FolderTargetStale)??;
                    if let Some(settings) =
                        self.settings_store().and_then(|store| store.load().ok())
                    {
                        super::apply_configured_panel_defaults(&session, &settings);
                    }
                    if let Some(preset) = &place.view {
                        apply_arrival_view(&session, preset);
                    }
                    Ok((path, session))
                });
            return match opened {
                Ok((path, session)) => {
                    let (tab, generation) = self.install_place_tab(pane, path, session);
                    self.queue_arrival_landing(tab, place.view.as_ref());
                    receipt.created.push((pane, tab, generation));
                    PlaceOpenOutcome::Opened { tab }
                }
                Err(error) => {
                    self.favorite_health_failed(health.clone(), &error);
                    PlaceOpenOutcome::Failed {
                        error: error.into(),
                        tab: None,
                    }
                }
            };
        };
        let after = match leaders.get(connection_id) {
            Some(Err(shared)) => return shared.clone(),
            Some(Ok(leader)) => Some(leader.clone()),
            None => None,
        };
        let leads = after.is_none();
        let connection_id = connection_id.clone();
        let outcome = self
            .plan_remote_place(&target)
            .and_then(|mut remote| {
                remote.resolution = resolution;
                self.accept_remote_place(pane, None, remote, place.view, after, receipt)
            })
            .unwrap_or_else(|error| {
                self.favorite_health_failed(health, &error);
                PlaceOpenOutcome::Failed {
                    error: error.into(),
                    tab: None,
                }
            });
        if let PlaceOpenOutcome::PendingConnection { intent, .. } = &outcome {
            if leads {
                leaders.insert(connection_id, Ok(intent.clone()));
            }
        } else if leads {
            leaders.insert(connection_id, Err(outcome.clone()));
        }
        outcome
    }

    /// Accept a remote side or group entry: its tab exists from now on, in the
    /// shared recovery route at the saved deep folder (appended to `pane`, or
    /// the tab at `navigate` navigated there with a history entry), and the
    /// shared folder path installs the session in that tab once the connection
    /// and listing succeed. A failure leaves the tab with its cause, where the
    /// shared reconnect reaches the folder later. A navigated tab arrives as a
    /// navigation does (`Current`), a created one as a new tab does.
    fn accept_remote_place(
        &mut self,
        pane: PaneSide,
        navigate: Option<usize>,
        remote: RemotePlace,
        view: Option<quickthorn_api::FavoriteViewPreset>,
        after: Option<String>,
        receipt: &mut PlaceOpenReceipt,
    ) -> Result<PlaceOpenOutcome> {
        let mode = match navigate {
            Some(_) => FolderOpenMode::Current,
            None => FolderOpenMode::NewTab,
        };
        let route = PaneRoute::Unavailable {
            path: remote.path.display().into(),
            remote: Some(remote.identity),
            // The cause a restored remote tab shows while its connection is
            // still being made; the outcome says it is pending.
            cause: quickthorn_api::UnavailableCause::UnreachableHost,
            has_cached_context: false,
        };
        let placeholder = match navigate {
            Some(index) => {
                self.navigate_route_tab(pane, index, route, HistoryMode::Push)?;
                let tab = self
                    .column(pane)
                    .tab(index)
                    .ok_or(CoreError::FolderTargetStale)?;
                let placeholder = Placeholder {
                    pane,
                    tab: tab.id(),
                    generation: tab.route_generation(),
                };
                receipt
                    .navigated
                    .push((pane, placeholder.tab, placeholder.generation));
                placeholder
            }
            None => {
                let id = self.alloc_tab_id();
                let tab = Tab::catalogue(id, route)?;
                let generation = tab.route_generation();
                self.column_mut(pane).push_tab(tab);
                self.sync_folder_tree_follow();
                self.mark_session_dirty();
                receipt.created.push((pane, id, generation));
                Placeholder {
                    pane,
                    tab: id,
                    generation,
                }
            }
        };
        self.bump_recovery_generation();
        self.publish_recovery_changed();
        let context = self.capture_folder_context(Some(pane));
        let args = place_open_args(remote.target, context, mode);
        if let Some(resolution) = remote.resolution {
            self.retain_place_resolution(&args.intent, *resolution);
        }
        let outcome = place_outcome(self.begin_place_folder_open(args, view, after, placeholder));
        if let PlaceOpenOutcome::PendingConnection { intent, .. } = &outcome {
            receipt.pending.push(intent.clone());
        }
        Ok(outcome)
    }

    /// Every synchronous check for one side; a local side's session is opened
    /// here (metadata preflight included) and installed only in phase 2.
    fn plan_pair_side(
        &self,
        side: PairSide,
        pane: PaneSide,
        capture: CapturedFolderPane,
        place: FavoritePlaceTarget,
        mode: PairOpenMode,
        prepared: PreparedPlace,
    ) -> Result<SidePlan> {
        let target = self
            .resolve_prepared_folder_destination(
                FolderResolveArgs {
                    project: None,
                    dynamic_resolution: None,
                    favorite_id: None,
                    target: Some(place.target.clone()),
                    path: None,
                    source: FolderSearchSource::Favorites,
                    context: None,
                    side: None,
                },
                prepared.resolution.as_deref(),
            )?
            .target;
        let reuse = match mode {
            PairOpenMode::NewTabs => self.tab_at_target(pane, &target),
            PairOpenMode::CurrentTabs => {
                let index = self.captured_folder_index(&capture)?;
                self.column(pane)
                    .tab(index)
                    .filter(|tab| self.tab_is_at_target(tab, &target))
                    .map(Tab::id)
            }
        };
        let arrival = if let Some(tab) = reuse {
            Arrival::Reuse(tab)
        } else if matches!(target, FavoriteTarget::SavedConnection { .. }) {
            Arrival::Remote(self.plan_remote_place(&target)?)
        } else {
            let path = favorite_local_path(&target)?;
            let session = prepared.session.ok_or(CoreError::FolderTargetStale)??;
            if let Some(settings) = self.settings_store().and_then(|store| store.load().ok()) {
                super::apply_configured_panel_defaults(&session, &settings);
            }
            if let Some(preset) = &place.view {
                apply_arrival_view(&session, preset);
            }
            Arrival::Local { path, session }
        };
        Ok(SidePlan {
            side,
            pane,
            capture,
            place,
            arrival,
        })
    }

    /// A remote side's or entry's cache-only planning: its saved connection,
    /// and the deep folder its tab shows from acceptance (the mounted folder,
    /// or the stand-in path while its endpoint is not mounted).
    ///
    /// # Errors
    /// A forgotten connection, or a mount resolution that fails (several
    /// mounts of the endpoint).
    fn plan_remote_place(&self, target: &FavoriteTarget) -> Result<RemotePlace> {
        let FavoriteTarget::SavedConnection {
            connection_id,
            relative_path,
        } = target
        else {
            return Err(invalid("target", "Only a saved connection is accepted remotely").into());
        };
        let saved = self.cached_saved_folder_connection(connection_id)?;
        let path = match self.mounted_saved_folder(&saved, relative_path)? {
            Some(path) => path,
            None => placeholder_path(&saved, relative_path)?,
        };
        Ok(RemotePlace {
            resolution: None,
            target: target.clone(),
            path,
            identity: super::folder_remotes::saved_identity(&saved, relative_path.clone()),
        })
    }

    /// The first tab in `pane` whose logical target is `target` (typed
    /// identity, never display text).
    fn tab_at_target(&self, pane: PaneSide, target: &FavoriteTarget) -> Option<TabId> {
        self.column(pane)
            .tabs()
            .iter()
            .find(|tab| self.tab_is_at_target(tab, target))
            .map(Tab::id)
    }

    /// Whether `tab`'s logical target is `target`: a live folder by its
    /// cached target, or a remote place's pending or recovery tab by the
    /// typed endpoint identity it retains.
    fn tab_is_at_target(&self, tab: &Tab, target: &FavoriteTarget) -> bool {
        if self.cached_folder_target(tab).as_ref() == Some(target) {
            return true;
        }
        let FavoriteTarget::SavedConnection {
            connection_id,
            relative_path,
        } = target
        else {
            return false;
        };
        let (Some(state), Ok(saved)) = (
            tab.unavailable_state(),
            self.cached_saved_folder_connection(connection_id),
        ) else {
            return false;
        };
        state.remote()
            == Some(&super::folder_remotes::saved_identity(
                &saved,
                relative_path.clone(),
            ))
    }

    /// An activation reaching `tab` already at its target, carrying `view`.
    /// A remote place's tab still owned by its pending intent answers that
    /// intent, so no second intent, tab or connection attempt starts, and
    /// that intent arrives with this activation's preset. A recovery tab
    /// keeps this preset for the shared retry; a live tab has it reapplied in
    /// place.
    fn reuse_place_tab(
        &mut self,
        tab: TabId,
        view: Option<&quickthorn_api::FavoriteViewPreset>,
    ) -> PlaceOpenOutcome {
        if let Some((intent, connection_attempt)) = self.pending_place_intent(tab) {
            self.replace_place_preset(&intent, tab, view);
            return PlaceOpenOutcome::PendingConnection {
                intent,
                tab: Some(tab),
                connection_attempt,
            };
        }
        match self.find_tab_mut(tab) {
            Some(found) if found.unavailable_state().is_some() => {
                found.keep_arrival_preset(view.cloned());
            }
            _ => self.reapply_arrival_preset(tab, view),
        }
        PlaceOpenOutcome::Reused { tab }
    }

    fn activate_tab_in_pane(&mut self, pane: PaneSide, tab: TabId) -> Result<()> {
        let index = self
            .column(pane)
            .tabs()
            .iter()
            .position(|candidate| candidate.id() == tab)
            .ok_or(CoreError::FolderTargetStale)?;
        if self.column(pane).active_index() != index {
            self.set_active_tab(pane, index)?;
        }
        Ok(())
    }

    /// Append a validated local folder's tab to `pane` (it becomes active).
    /// Returns the tab and its route generation at install.
    fn install_place_tab(
        &mut self,
        pane: PaneSide,
        path: VPath,
        session: ListingSession,
    ) -> (TabId, u64) {
        let id = self.alloc_tab_id();
        self.bus.spawn_pump(pane, id, session.events());
        let has_parent = super::navigation::parent_target_of(&self.mounts, &path).is_some();
        let mut tab = Tab::new(id, path, session);
        tab.set_has_parent(has_parent);
        self.column_mut(pane).push_tab(tab);
        self.sync_folder_tree_follow();
        self.mark_session_dirty();
        let index = self.column(pane).tabs().len() - 1;
        self.note_folder_navigation(pane, index);
        let generation = self
            .column(pane)
            .tab(index)
            .map_or(0, Tab::route_generation);
        (id, generation)
    }
}
