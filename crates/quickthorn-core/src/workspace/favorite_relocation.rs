//! Missing literal favorite lookup. Tokens name captured, bounded workspace state.
use super::folder_identity_work::{
    IdentityAdmissionError, IdentityJobId, IdentityWorkOutcome, IdentityWorkStatus,
};
use super::folder_navigation::opened;
use super::Workspace;
use crate::favorite_identity::FavoriteTargetDigest;
use crate::{CoreError, Result};
use quickthorn_api::{
    FavoriteRelocationChoice as Choice, FavoriteRelocationObservation as Observation,
    FolderOpenArgs, FolderOpenResult, FolderWorkStatus, HotlistRelocateArgs,
    HotlistRelocateResult as RelocateResult, RelocationStaleReason as Stale,
};
use quickthorn_platform::folder_identity::{FolderIdentity, IdentityResolution};
use quickthorn_vfs::{VPath, VfsProvider};
use rand::TryRng;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::{
    atomic::{AtomicU8, Ordering},
    mpsc,
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_RETAINED: usize = 32;
const TTL: Duration = Duration::from_secs(300);
type Entropy = Arc<dyn Fn() -> Result<[u8; 16]> + Send + Sync>;

#[derive(Clone)]
pub(super) struct Capture {
    store: crate::FavoriteStore,
    id: String,
    digest: FavoriteTargetDigest,
    revision: String,
    identity: FolderIdentity,
    args: FolderOpenArgs,
    preset: Option<quickthorn_api::FavoriteViewPreset>,
    original: VPath,
    mount: VPath,
    provider: Arc<dyn VfsProvider + Send + Sync>,
    mounts: quickthorn_vfs::MountedProvider,
    context: [(std::sync::Weak<std::sync::atomic::AtomicU64>, u64); 2],
    relative: VPath,
    routing: u64,
    epoch: u64,
}

/// The confirmation task consumes this same receipt; client display text is never authority.
#[derive(Clone)]
pub(super) struct Offer {
    pub id: String,
    pub digest: FavoriteTargetDigest,
    pub revision: String,
    pub identity: FolderIdentity,
    pub native: PathBuf,
    pub logical: VPath,
    pub args: FolderOpenArgs,
    pub preset: Option<quickthorn_api::FavoriteViewPreset>,
    pub deadline: Instant,
    expires_at: String,
    publication: Arc<AtomicU8>,
    capture: Capture,
}
struct Lookup {
    job: IdentityJobId,
    // Keep the existing receipt journal's exact accepted request. The offer
    // payload separately keeps only its bounded saved-ID destination.
    args: FolderOpenArgs,
    capture: Capture,
    result: FolderOpenResult,
    error: Option<CoreError>,
}
pub(super) struct Runtime {
    epoch: u64,
    admissions: HashMap<String, Capture>,
    pending: Vec<Lookup>,
    offers: VecDeque<(String, Offer)>,
    retired: VecDeque<(String, String, Stale)>,
    entropy: Entropy,
}
impl Default for Runtime {
    fn default() -> Self {
        Self {
            epoch: 0,
            admissions: HashMap::new(),
            pending: Vec::new(),
            offers: VecDeque::new(),
            retired: VecDeque::new(),
            entropy: Arc::new(|| {
                let mut bytes = [0; 16];
                rand::rngs::SysRng
                    .try_fill_bytes(&mut bytes)
                    .map_err(|error| {
                        crate::favorites::invalid(
                            "relocation",
                            format!("Secure offer entropy is unavailable: {error}"),
                        )
                    })?;
                Ok(bytes)
            }),
        }
    }
}

pub struct FavoriteRelocationPreparation {
    body: Preparation,
}
enum Preparation {
    Finished(Box<RelocateResult>),
    Waiting {
        token: String,
        offer: Box<Offer>,
        result: mpsc::Receiver<Confirmation>,
        deadline: Instant,
    },
}
pub struct FavoriteRelocationCompletion {
    body: Completed,
}
enum Completed {
    Finished(RelocateResult),
    Worker {
        token: String,
        offer: Box<Offer>,
        result: Confirmation,
    },
}
enum Confirmation {
    Verified(crate::FavoriteSnapshot),
    Committed(Box<super::hotlist::FavoriteWriteOutcome>),
    Conflict(crate::FavoriteSnapshot),
    Stale(Stale),
    Failed(CoreError),
}
struct Publication {
    reader: Option<crate::favorite_health_recorder::FavoriteHealthFlushHandle>,
    route: Arc<crate::favorite_capture::CaptureRoute>,
}

impl FavoriteRelocationPreparation {
    /// All waiting occurs after the host has released its Workspace guard.
    pub fn perform(self) -> FavoriteRelocationCompletion {
        let body = match self.body {
            Preparation::Finished(result) => Completed::Finished(*result),
            Preparation::Waiting {
                token,
                offer,
                result,
                deadline,
            } => {
                let outcome = match result
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                {
                    Ok(outcome) => outcome,
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        Confirmation::Failed(verification_error("Identity worker stopped"))
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        // Once publication won admission it owns a real mutation receipt.
                        // Never report a committed edit as a no-write timeout.
                        if offer
                            .publication
                            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
                            .is_err()
                            && offer.publication.load(Ordering::Acquire) == 2
                        {
                            result.recv().unwrap_or_else(|_| {
                                Confirmation::Failed(verification_error("Identity worker stopped"))
                            })
                        } else {
                            Confirmation::Failed(verification_error(
                                "Identity verification timed out",
                            ))
                        }
                    }
                };
                Completed::Worker {
                    token,
                    offer,
                    result: outcome,
                }
            }
        };
        FavoriteRelocationCompletion { body }
    }
}

fn verification_error(reason: &str) -> CoreError {
    crate::favorites::invalid("relocation", reason).into()
}

fn snapshot_matches(snapshot: &crate::FavoriteSnapshot, offer: &Offer) -> bool {
    snapshot
        .get_id(&offer.id)
        .and_then(|r| r.folder_target())
        .and_then(|target| FavoriteTargetDigest::for_target(target).ok())
        .as_ref()
        == Some(&offer.digest)
}

fn confirm_on_worker(
    offer: &Offer,
    args: &HotlistRelocateArgs,
    port: &dyn quickthorn_platform::folder_identity::FolderIdentityPort,
    budget: &quickthorn_platform::folder_identity::IdentityBudget,
    cancel: &quickthorn_platform::folder_identity::IdentityCancelToken,
    clock: &dyn crate::Clock,
    publication: Publication,
) -> Confirmation {
    let live = || {
        !cancel.is_cancelled()
            && !budget.is_expired()
            && clock.now() < offer.deadline
            && offer.publication.load(Ordering::Acquire) == 0
            && offer.capture.mounts.routing_revision() == offer.capture.routing
            && offer.capture.context.iter().all(|(weak, expected)| {
                weak.upgrade()
                    .is_some_and(|current| current.load(Ordering::Acquire) == *expected)
            })
    };
    let snapshot = match offer.capture.store.load_current_snapshot() {
        Ok(snapshot) => snapshot,
        Err(error) => return Confirmation::Failed(error.into()),
    };
    if !snapshot_matches(&snapshot, offer) {
        return Confirmation::Stale(Stale::TargetChanged);
    }
    if !live() {
        return Confirmation::Failed(verification_error("Identity verification expired"));
    }
    let relative = VPath::from_segments(
        offer.logical.segments()[offer.capture.mount.segments().len()..].to_vec(),
    );
    if !offer
        .capture
        .provider
        .to_os_path(&relative)
        .is_ok_and(|path| path.as_os_str() == offer.native.as_os_str())
    {
        return Confirmation::Stale(Stale::CandidateChanged);
    }
    if !live() {
        return Confirmation::Failed(verification_error("Identity verification expired"));
    }
    match port.resolve(&offer.native, &offer.identity, budget, cancel) {
        Ok(IdentityResolution::Found { path }) if path.as_os_str() == offer.native.as_os_str() => {}
        Ok(IdentityResolution::TimedOut | IdentityResolution::Cancelled) => {
            return Confirmation::Failed(verification_error("Identity verification expired"))
        }
        Err(error) => return Confirmation::Failed(verification_error(&error.to_string())),
        _ => return Confirmation::Stale(Stale::CandidateChanged),
    }
    if !live() {
        return Confirmation::Failed(verification_error("Identity verification expired"));
    }
    let mapped = offer
        .capture
        .provider
        .native_path_to_relative(&offer.native);
    if mapped.ok().as_ref() != Some(&relative)
        || !offer
            .capture
            .provider
            .to_os_path(&relative)
            .is_ok_and(|path| path.as_os_str() == offer.native.as_os_str())
    {
        return Confirmation::Stale(Stale::CandidateChanged);
    }
    for count in 0..=relative.segments().len() {
        if !live() {
            return Confirmation::Failed(verification_error("Identity verification expired"));
        }
        let ancestor = VPath::from_segments(relative.segments()[..count].to_vec());
        if !offer
            .capture
            .provider
            .metadata_no_follow(&ancestor)
            .is_ok_and(|m| m.is_dir())
        {
            return Confirmation::Stale(Stale::CandidateChanged);
        }
    }
    if port.capture(&offer.native, cancel).ok()
        != Some(
            quickthorn_platform::folder_identity::IdentityCapture::Captured(offer.identity.clone()),
        )
    {
        return Confirmation::Stale(Stale::CandidateChanged);
    }
    let snapshot = match offer.capture.store.load_current_snapshot() {
        Ok(snapshot) => snapshot,
        Err(error) => return Confirmation::Failed(error.into()),
    };
    if !snapshot_matches(&snapshot, offer) {
        return Confirmation::Stale(Stale::TargetChanged);
    }
    if !live() {
        return Confirmation::Failed(verification_error("Identity verification expired"));
    }
    if args.choice == Choice::OpenOnce {
        return Confirmation::Verified(snapshot);
    }
    if args.expected_revision != offer.revision || snapshot.revision() != offer.revision {
        return Confirmation::Conflict(snapshot);
    }
    let Some(mut record) = snapshot.get_id(&offer.id).cloned() else {
        return Confirmation::Stale(Stale::TargetChanged);
    };
    let quickthorn_api::FavoritePlace::Folder(folder) = &mut record.place else {
        return Confirmation::Stale(Stale::TargetChanged);
    };
    folder.target = crate::favorite_local_target(&offer.logical);
    match offer.capture.store.transaction_admitted(
        Some(&offer.revision),
        quickthorn_api::FavoriteMutation::Edit { record },
        || {
            live()
                && offer
                    .publication
                    .compare_exchange(0, 2, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
        },
    ) {
        Ok((snapshot, previous, mutation)) => {
            Confirmation::Committed(Box::new(super::hotlist::FavoriteWriteOutcome::relocation(
                snapshot,
                previous,
                mutation,
                publication.reader,
                publication.route,
            )))
        }
        Err(failure) if failure.error == crate::FavoriteError::Conflict => {
            match offer.capture.store.load_current_snapshot() {
                Ok(snapshot) => Confirmation::Conflict(snapshot),
                Err(error) => Confirmation::Failed(error.into()),
            }
        }
        Err(_) if !live() => Confirmation::Stale(Stale::Superseded),
        Err(failure) => Confirmation::Failed(failure.error.into()),
    }
}

impl Workspace {
    pub fn favorite_relocation_unavailable_reason(&self) -> Option<&'static str> {
        if self.hotlist_store.is_none() {
            Some("No favorites store is configured")
        } else if self.favorite_diagnostic().is_some() {
            Some("Favorites must be reloaded before relocating a folder")
        } else if !self.folder_work.relocation.offers.iter().any(|(_, offer)| {
            offer.publication.load(Ordering::Acquire) == 0 && self.relocation_stale(offer).is_none()
        }) {
            Some("No unexpired relocation offer is available")
        } else {
            None
        }
    }
    pub fn prepare_favorite_relocation_command(
        &mut self,
        registry: &crate::Registry<Workspace>,
        id: &str,
        args: &serde_json::Value,
    ) -> Result<Option<FavoriteRelocationPreparation>> {
        if id != "hotlist.relocate" {
            return Ok(None);
        }
        registry.validate_args(id, args)?;
        let parsed =
            serde_json::from_value(args.clone()).map_err(|error| CoreError::InvalidArguments {
                id: id.into(),
                message: error.to_string(),
            })?;
        self.prepare_favorite_relocation(parsed).map(Some)
    }

    pub fn prepare_favorite_relocation(
        &mut self,
        args: HotlistRelocateArgs,
    ) -> Result<FavoriteRelocationPreparation> {
        crate::favorites::validate_id(&args.id)?;
        let revision_valid =
            args.expected_revision
                .split_once(':')
                .is_some_and(|(number, digest)| {
                    !number.is_empty()
                        && number.len() <= 20
                        && number.bytes().all(|b| b.is_ascii_digit())
                        && digest.len() == 16
                        && digest
                            .bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                });
        if args.token.len() != 32
            || !args
                .token
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || !revision_valid
        {
            return Err(
                crate::favorites::invalid("relocation", "Invalid token or revision").into(),
            );
        }
        self.poll_favorite_relocations();
        let Some(offer) = self
            .folder_work
            .relocation
            .offers
            .iter()
            .find(|(key, offer)| key == &args.token && offer.id == args.id)
            .map(|(_, offer)| offer.clone())
        else {
            let reason = self
                .folder_work
                .relocation
                .retired
                .iter()
                .find(|(key, id, _)| key == &args.token && id == &args.id)
                .map_or(Stale::UnknownToken, |(_, _, reason)| *reason);
            return Ok(FavoriteRelocationPreparation {
                body: Preparation::Finished(Box::new(RelocateResult::StaleOffer { reason })),
            });
        };
        let (send, result) = mpsc::sync_channel(1);
        let worker_offer = offer.clone();
        let worker_args = args.clone();
        let clock = self.clock.clone();
        let publication = Publication {
            reader: self.favorite_health_flush_handle(),
            route: self.favorite_capture_route(),
        };
        let admitted = self.start_identity_work(
            format!("relocate-{}", args.token),
            Duration::from_secs(2),
            move |port, budget, cancel| {
                let result = confirm_on_worker(
                    &worker_offer,
                    &worker_args,
                    port,
                    budget,
                    cancel,
                    clock.as_ref(),
                    publication,
                );
                let _ = send.try_send(result);
                IdentityWorkOutcome::ConfirmationComplete
            },
        );
        let job = match admitted {
            Ok(job) => job,
            Err(error) => {
                let error = if error == IdentityAdmissionError::Busy {
                    CoreError::from(crate::FavoriteError::Busy)
                } else {
                    verification_error("Identity worker is unavailable")
                };
                self.invalidate_favorite_relocation_offer(&args.token);
                return Ok(FavoriteRelocationPreparation {
                    body: Preparation::Finished(Box::new(RelocateResult::VerificationFailed {
                        error: error.into(),
                    })),
                });
            }
        };
        let deadline = self
            .identity_resolution_native_deadline(job)
            .unwrap_or_else(Instant::now);
        Ok(FavoriteRelocationPreparation {
            body: Preparation::Waiting {
                token: args.token,
                offer: Box::new(offer),
                result,
                deadline,
            },
        })
    }

    pub fn finish_favorite_relocation(
        &mut self,
        completed: FavoriteRelocationCompletion,
    ) -> Result<RelocateResult> {
        let (token, offer, result) = match completed.body {
            Completed::Finished(result) => return Ok(result),
            Completed::Worker {
                token,
                offer,
                result,
            } => (token, offer, result),
        };
        self.poll_identity_resolution();
        if let Confirmation::Committed(outcome) = result {
            let stale = if offer.capture.epoch != self.folder_work.relocation.epoch
                || self.clock.now() >= offer.deadline
                || !self
                    .folder_work
                    .relocation
                    .offers
                    .iter()
                    .any(|(key, _)| key == &token)
            {
                Some(Stale::Superseded)
            } else if offer.capture.routing != self.mounts.routing_revision()
                || self
                    .captured_folder_context_index(&offer.args.context)
                    .is_err()
            {
                Some(Stale::ContextChanged)
            } else {
                None
            };
            let mutation = self.finish_favorite_write(Ok(*outcome))?;
            self.retire_relocation_token(&token, Stale::Superseded);
            let open = if stale.is_some() {
                let mut args = offer.args.clone();
                args.intent =
                    crate::connections::generate_record_id(&std::collections::HashSet::new());
                let open = opened(
                    &args,
                    FolderWorkStatus::Stale,
                    None,
                    Some(CoreError::FolderTargetStale),
                );
                self.retain_folder_open(args, open.clone(), Some(CoreError::FolderTargetStale));
                open
            } else {
                self.open_relocation(&offer, true)
            };
            return Ok(RelocateResult::Updated { mutation, open });
        }
        if let Some(reason) = self.relocation_stale(&offer) {
            self.retire_relocation_token(&token, reason);
            return Ok(RelocateResult::StaleOffer { reason });
        }
        if !self
            .folder_work
            .relocation
            .offers
            .iter()
            .any(|(key, _)| key == &token)
        {
            let reason = self
                .folder_work
                .relocation
                .retired
                .iter()
                .find(|(key, _, _)| key == &token)
                .map_or(Stale::UnknownToken, |(_, _, reason)| *reason);
            return Ok(RelocateResult::StaleOffer { reason });
        }
        Ok(match result {
            Confirmation::Verified(snapshot) => {
                self.finish_favorite_write(Ok(
                    super::hotlist::FavoriteWriteOutcome::relocation_snapshot(snapshot),
                ))?;
                self.retire_relocation_token(&token, Stale::Superseded);
                RelocateResult::OpenOnce {
                    open: self.open_relocation(&offer, false),
                }
            }
            Confirmation::Conflict(snapshot) => {
                let available = snapshot_matches(&snapshot, &offer);
                let revision = snapshot.revision();
                self.finish_favorite_write(Ok(
                    super::hotlist::FavoriteWriteOutcome::relocation_snapshot(snapshot),
                ))?;
                if !available {
                    self.retire_relocation_token(&token, Stale::TargetChanged);
                }
                let mut error: quickthorn_api::ApiError =
                    CoreError::from(crate::FavoriteError::Conflict).into();
                error.reason = format!("{} Current revision: {}", error.reason, revision);
                RelocateResult::RevisionConflict {
                    error,
                    open_once_available: available,
                    expires_at: offer.expires_at.clone(),
                }
            }
            Confirmation::Stale(reason) => {
                self.retire_relocation_token(&token, reason);
                RelocateResult::StaleOffer { reason }
            }
            Confirmation::Failed(error) => {
                self.invalidate_favorite_relocation_offer(&token);
                RelocateResult::VerificationFailed {
                    error: error.into(),
                }
            }
            Confirmation::Committed(_) => {
                return Err(verification_error("Unexpected committed confirmation"))
            }
        })
    }

    fn open_relocation(&mut self, offer: &Offer, saved: bool) -> FolderOpenResult {
        let mut args = offer.args.clone();
        args.intent = crate::connections::generate_record_id(&std::collections::HashSet::new());
        args.expected = None;
        args.alias_expectation = None;
        args.destination.favorite_id = saved.then(|| offer.id.clone());
        args.destination.target = (!saved).then(|| crate::favorite_local_target(&offer.logical));
        self.begin_relocated_folder_open(args.clone(), offer.preset.clone())
            .unwrap_or_else(|error| opened(&args, FolderWorkStatus::Failed, None, Some(error)))
    }
    pub(super) fn invalidate_favorite_relocations(&mut self) {
        let offers = std::mem::take(&mut self.folder_work.relocation.offers);
        for (token, offer) in offers {
            self.retire_relocation(token, offer, Stale::Superseded);
        }
        self.cancel_identity_resolution(None);
        self.folder_work.relocation.epoch = self.folder_work.relocation.epoch.saturating_add(1);
        for (intent, _) in std::mem::take(&mut self.folder_work.relocation.admissions) {
            self.cancel_favorite_health(&intent);
        }
        for lookup in std::mem::take(&mut self.folder_work.relocation.pending) {
            let intent = lookup.capture.args.intent.clone();
            self.cancel_favorite_health(&intent);
            let result = opened(
                &lookup.capture.args,
                FolderWorkStatus::Cancelled,
                None,
                None,
            );
            self.retain_folder_open(lookup.args, result, None);
            self.finish_deferred_favorite_failure(&intent, false);
        }
    }

    pub(super) fn capture_favorite_relocation(
        &mut self,
        args: &FolderOpenArgs,
        original: &VPath,
        provider: &Arc<dyn VfsProvider + Send + Sync>,
        relative: &VPath,
    ) {
        let capture = (|| {
            if args.existing_tab.is_some()
                || args.destination.side.is_some()
                || args.destination.project.is_some()
                || args.destination.dynamic_resolution.is_some()
                || args.alias_expectation.is_some()
                || self.folder_work.relocation.epoch == u64::MAX
            {
                return None;
            }
            let id = args.destination.favorite_id.as_ref()?;
            let saved = self.hotlist.get_id(id)?;
            let target @ quickthorn_api::FavoriteTarget::Local { .. } = saved.folder_target()?
            else {
                return None;
            };
            super::activation::validate_runtime_target(target).ok()?;
            if &crate::favorite_local_path(target).ok()? != original {
                return None;
            }
            let digest = FavoriteTargetDigest::for_target(target).ok()?;
            let state = self.cached_favorite_state(id)?;
            if state.target.as_ref() != Some(&digest) {
                return None;
            }
            let identity = state.identity.clone()?;
            let prefix = original
                .segments()
                .len()
                .checked_sub(relative.segments().len())?;
            // Retain a canonical saved-ID request, not unbounded user input or a whole record.
            let mut original_args = args.clone();
            original_args.expected = None;
            original_args.destination = quickthorn_api::FolderResolveArgs {
                favorite_id: Some(id.clone()),
                source: args.destination.source,
                project: None,
                dynamic_resolution: None,
                context: args.destination.context.clone(),
                target: None,
                path: None,
                side: None,
            };
            Some(Capture {
                store: self.hotlist_store.as_ref()?.clone(),
                id: id.clone(),
                digest,
                revision: self.hotlist.revision(),
                identity,
                args: original_args,
                preset: self.folder_favorite_preset(Some(id)),
                original: original.clone(),
                mount: VPath::from_segments(original.segments()[..prefix].to_vec()),
                provider: provider.clone(),
                mounts: self.mounts.share(),
                context: [
                    (
                        self.find_tab(args.context.source.tab)?.route_liveness(),
                        args.context.source.route_generation,
                    ),
                    (
                        self.find_tab(args.context.other.tab)?.route_liveness(),
                        args.context.other.route_generation,
                    ),
                ],
                relative: relative.clone(),
                routing: self.mounts.routing_revision(),
                epoch: self.folder_work.relocation.epoch,
            })
        })();
        if let Some(capture) = capture {
            if self.folder_work.relocation.admissions.len() < MAX_RETAINED {
                self.folder_work
                    .relocation
                    .admissions
                    .insert(args.intent.clone(), capture);
            }
        }
    }

    fn relocation_capture_current(&self, capture: &Capture) -> bool {
        capture.epoch == self.folder_work.relocation.epoch
            && capture.routing == self.mounts.routing_revision()
            && self
                .captured_folder_context_index(&capture.args.context)
                .is_ok()
            && self
                .hotlist
                .get_id(&capture.id)
                .and_then(|record| record.folder_target())
                .and_then(|target| FavoriteTargetDigest::for_target(target).ok())
                .as_ref()
                == Some(&capture.digest)
    }

    /// Called before any missing terminal receipt or health event is retained.
    pub(super) fn begin_favorite_relocation_lookup(
        &mut self,
        args: &FolderOpenArgs,
        result: &mut FolderOpenResult,
        error: Option<&CoreError>,
    ) -> bool {
        let Some(capture) = self.folder_work.relocation.admissions.remove(&args.intent) else {
            return false;
        };
        if !matches!(
            error,
            Some(CoreError::Vfs(quickthorn_vfs::VfsError::NotFound { .. }))
        ) {
            return false;
        }
        if !self.relocation_capture_current(&capture) {
            self.cancel_favorite_health(&args.intent);
            result.status = FolderWorkStatus::Stale;
            return false;
        }
        self.defer_favorite_health_failure(&args.intent);
        let saved = super::folder_identity_work::IdentitySavedTarget {
            store: capture.store.clone(),
            id: capture.id.clone(),
            digest: capture.digest.clone(),
        };
        let admitted = self.begin_projected_identity_resolution(
            args.intent.clone(),
            capture.provider.clone(),
            capture.relative.clone(),
            capture.identity.clone(),
            saved,
        );
        match admitted {
            Ok(job) => {
                self.folder_work.relocation.pending.push(Lookup {
                    job,
                    args: args.clone(),
                    capture,
                    result: result.clone(),
                    error: error.cloned(),
                });
                true
            }
            Err(error) => {
                if error == IdentityAdmissionError::Busy {
                    result.relocation = Some(Box::new(Observation::Busy {
                        favorite_id: capture.id,
                    }));
                }
                // Worker/admission failures retain the honest original missing error.
                false
            }
        }
    }

    pub(super) fn pending_favorite_relocation(&self, intent: &str) -> Option<FolderOpenResult> {
        self.folder_work
            .relocation
            .pending
            .iter()
            .find(|lookup| lookup.capture.args.intent == intent)
            .map(|lookup| opened(&lookup.capture.args, FolderWorkStatus::Pending, None, None))
    }

    pub(super) fn replay_favorite_relocation(
        &self,
        args: &FolderOpenArgs,
    ) -> Result<Option<FolderOpenResult>> {
        let Some(lookup) = self
            .folder_work
            .relocation
            .pending
            .iter()
            .find(|lookup| lookup.capture.args.intent == args.intent)
        else {
            return Ok(None);
        };
        if args != &lookup.args {
            return Err(crate::favorites::invalid(
                "intent",
                "This intent already owns a different relocation request",
            )
            .into());
        }
        Ok(Some(opened(args, FolderWorkStatus::Pending, None, None)))
    }

    pub(super) fn cancel_favorite_relocation(&mut self, intent: &str) -> bool {
        self.folder_work.relocation.admissions.remove(intent);
        let offers = std::mem::take(&mut self.folder_work.relocation.offers);
        for (token, offer) in offers {
            if offer.args.intent == intent {
                self.retire_relocation(token, offer, Stale::Superseded);
            } else {
                self.folder_work.relocation.offers.push_back((token, offer));
            }
        }
        let Some(index) = self
            .folder_work
            .relocation
            .pending
            .iter()
            .position(|lookup| lookup.capture.args.intent == intent)
        else {
            return false;
        };
        let lookup = self.folder_work.relocation.pending.remove(index);
        self.cancel_identity_resolution(Some(intent));
        self.finish_deferred_favorite_failure(intent, false);
        self.retain_folder_open(
            lookup.args,
            opened(
                &lookup.capture.args,
                FolderWorkStatus::Cancelled,
                None,
                None,
            ),
            None,
        );
        true
    }

    pub(super) fn poll_favorite_relocations(&mut self) {
        let pending = std::mem::take(&mut self.folder_work.relocation.pending);
        for mut lookup in pending {
            let intent = lookup.capture.args.intent.clone();
            let status = self.identity_resolution_status(lookup.job);
            if !self.relocation_capture_current(&lookup.capture) {
                self.cancel_identity_resolution(Some(&intent));
                self.cancel_favorite_health(&intent);
                lookup.result = opened(
                    &lookup.capture.args,
                    FolderWorkStatus::Stale,
                    None,
                    Some(CoreError::FolderTargetStale),
                );
                lookup.error = Some(CoreError::FolderTargetStale);
            } else {
                let Some(IdentityWorkStatus::Complete(outcome)) = status else {
                    self.folder_work.relocation.pending.push(lookup);
                    continue;
                };
                let observation = match outcome {
                    IdentityWorkOutcome::Candidate { native, relative } => {
                        self.make_relocation_offer(&lookup.capture, native, relative)
                    }
                    IdentityWorkOutcome::TimedOut => Ok(Some(Observation::TimedOut {
                        favorite_id: lookup.capture.id.clone(),
                    })),
                    IdentityWorkOutcome::Cancelled => {
                        self.cancel_favorite_health(&intent);
                        lookup.result = opened(
                            &lookup.capture.args,
                            FolderWorkStatus::Cancelled,
                            None,
                            None,
                        );
                        lookup.error = None;
                        Ok(None)
                    }
                    IdentityWorkOutcome::StaleTarget => {
                        self.cancel_favorite_health(&intent);
                        lookup.result = opened(
                            &lookup.capture.args,
                            FolderWorkStatus::Stale,
                            None,
                            Some(CoreError::FolderTargetStale),
                        );
                        lookup.error = Some(CoreError::FolderTargetStale);
                        Ok(None)
                    }
                    IdentityWorkOutcome::Port(Ok(resolution)) => Ok(match resolution {
                        IdentityResolution::InTrash => Some(Observation::InTrash {
                            favorite_id: lookup.capture.id.clone(),
                        }),
                        IdentityResolution::NotFound { limited_coverage } => {
                            Some(Observation::NotFound {
                                favorite_id: lookup.capture.id.clone(),
                                limited_coverage,
                            })
                        }
                        IdentityResolution::Ambiguous => Some(Observation::Ambiguous {
                            favorite_id: lookup.capture.id.clone(),
                        }),
                        IdentityResolution::VolumeUnavailable => {
                            Some(Observation::VolumeUnavailable {
                                favorite_id: lookup.capture.id.clone(),
                            })
                        }
                        IdentityResolution::VolumeMismatch => Some(Observation::VolumeMismatch {
                            favorite_id: lookup.capture.id.clone(),
                        }),
                        _ => None,
                    }),
                    _ => Ok(None),
                };
                match observation {
                    Ok(value) => lookup.result.relocation = value.map(Box::new),
                    Err(error) => {
                        lookup.result.error = Some(error.into());
                    }
                }
            }
            self.retain_folder_open(lookup.args, lookup.result, lookup.error);
        }
        let now = self.clock.now();
        let retained = std::mem::take(&mut self.folder_work.relocation.offers);
        for (token, offer) in retained {
            let reason = if now >= offer.deadline {
                Some(Stale::Expired)
            } else {
                self.relocation_stale(&offer)
            };
            if let Some(reason) = reason {
                self.retire_relocation(token, offer, reason);
            } else {
                self.folder_work.relocation.offers.push_back((token, offer));
            }
        }
    }

    fn make_relocation_offer(
        &mut self,
        capture: &Capture,
        native: PathBuf,
        relative: VPath,
    ) -> Result<Option<Observation>> {
        let mut segments = capture.mount.segments().to_vec();
        segments.extend_from_slice(relative.segments());
        let logical = VPath::from_segments(segments);
        let (provider, routed) = self.mounts.resolve(&logical)?;
        if logical == capture.original
            || routed != relative
            || !Arc::ptr_eq(&provider, &capture.provider)
        {
            return Ok(None);
        }
        let target = crate::favorite_local_target(&logical);
        super::activation::validate_runtime_target(&target)?;
        let mut token = None;
        for _ in 0..4 {
            let bytes = (self.folder_work.relocation.entropy)()?;
            let generated: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
            if !self
                .folder_work
                .relocation
                .offers
                .iter()
                .any(|(token, _)| token == &generated)
            {
                token = Some(generated);
                break;
            }
        }
        let token = token.ok_or_else(|| {
            crate::favorites::invalid("relocation", "Secure offer token collision limit reached")
        })?;
        let expires_at = expires_at()?;
        let observation = Observation::Offered {
            favorite_id: capture.id.clone(),
            candidate: crate::favorite_target_display(&target),
            token: token.clone(),
            expires_at: expires_at.clone(),
        };
        self.folder_work.relocation.offers.push_front((
            token,
            Offer {
                id: capture.id.clone(),
                digest: capture.digest.clone(),
                revision: capture.revision.clone(),
                identity: capture.identity.clone(),
                native,
                logical,
                args: capture.args.clone(),
                preset: capture.preset.clone(),
                deadline: self.clock.now() + TTL,
                expires_at,
                publication: Arc::new(AtomicU8::new(0)),
                capture: capture.clone(),
            },
        ));
        self.folder_work.relocation.offers.truncate(MAX_RETAINED);
        Ok(Some(observation))
    }

    #[cfg(test)]
    pub(super) fn favorite_relocation_offer(&mut self, id: &str, token: &str) -> Option<Offer> {
        self.poll_favorite_relocations();
        self.folder_work
            .relocation
            .offers
            .iter()
            .find(|(key, offer)| key == token && offer.id == id)
            .map(|(_, offer)| offer.clone())
    }
    pub(super) fn invalidate_favorite_relocation_offer(&mut self, token: &str) {
        self.retire_relocation_token(token, Stale::CandidateChanged);
    }

    fn retire_relocation(&mut self, token: String, offer: Offer, reason: Stale) {
        let _ = offer
            .publication
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire);
        self.folder_work
            .relocation
            .retired
            .push_front((token, offer.id, reason));
        self.folder_work.relocation.retired.truncate(MAX_RETAINED);
    }

    fn retire_relocation_token(&mut self, token: &str, reason: Stale) {
        if let Some(index) = self
            .folder_work
            .relocation
            .offers
            .iter()
            .position(|(key, _)| key == token)
        {
            if let Some((token, offer)) = self.folder_work.relocation.offers.remove(index) {
                self.retire_relocation(token, offer, reason);
            }
        }
    }

    fn relocation_stale(&self, offer: &Offer) -> Option<Stale> {
        if self.clock.now() >= offer.deadline {
            return Some(Stale::Expired);
        }
        if offer.capture.epoch != self.folder_work.relocation.epoch {
            return Some(Stale::Superseded);
        }
        if offer.capture.routing != self.mounts.routing_revision()
            || self
                .captured_folder_context_index(&offer.args.context)
                .is_err()
        {
            return Some(Stale::ContextChanged);
        }
        if self
            .hotlist
            .get_id(&offer.id)
            .and_then(|r| r.folder_target())
            .and_then(|target| FavoriteTargetDigest::for_target(target).ok())
            .as_ref()
            != Some(&offer.digest)
        {
            return Some(Stale::TargetChanged);
        }
        None
    }
}

fn expires_at() -> Result<String> {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|time| time.as_secs().checked_add(TTL.as_secs()))
        .and_then(|time| i64::try_from(time).ok())
        .ok_or_else(|| {
            crate::favorites::invalid("relocation", "Offer display clock is unavailable")
        })?;
    let (year, month, day) = crate::find::civil_from_days(seconds.div_euclid(86400));
    if !(0..=9999).contains(&year) {
        return Err(
            crate::favorites::invalid("relocation", "Offer display date is out of range").into(),
        );
    }
    let day_seconds = seconds.rem_euclid(86400);
    Ok(format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        day_seconds / 3600,
        day_seconds % 3600 / 60,
        day_seconds % 60
    ))
}

#[cfg(test)]
#[path = "favorite_relocation_tests.rs"]
mod tests;
