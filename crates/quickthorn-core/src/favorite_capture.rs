//! Compact capture provenance; projection and physical work run on the writer.
use crate::favorite_identity::FavoriteHealthTargetGuard;
use crate::favorite_state_store::{
    FavoriteHealthOutcome, FavoriteHealthUpdate, FavoriteIdentityCapture, FavoriteStateDay,
    FavoriteStateDiagnostic, FavoriteStateStore, FavoriteStateWrite, IdentityProjection,
};
use quickthorn_platform::folder_identity::{
    FolderIdentityPort, IdentityCancelToken, IdentityUnsupported,
};
use quickthorn_vfs::{MountedProvider, ProviderKind};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

pub(crate) struct CaptureRoute {
    mounts: MountedProvider,
    revision: u64,
    port: Arc<dyn FolderIdentityPort>,
    valid: AtomicBool,
}
impl CaptureRoute {
    pub(crate) fn new(mounts: MountedProvider, port: Arc<dyn FolderIdentityPort>) -> Arc<Self> {
        let revision = mounts.routing_revision();
        Arc::new(Self {
            mounts,
            revision,
            port,
            valid: AtomicBool::new(true),
        })
    }
    pub(crate) fn cancel_capture(&self) {
        self.valid.store(false, Ordering::Release);
    }
}
pub(crate) struct CaptureJob {
    pub id: String,
    pub guard: FavoriteHealthTargetGuard,
    pub valid: Arc<AtomicBool>,
    pub route: Arc<CaptureRoute>,
    pub health: Option<CaptureHealth>,
}
pub(crate) struct CaptureHealth {
    pub day: FavoriteStateDay,
    pub epoch: u64,
    pub permitted: Arc<AtomicBool>,
}
impl CaptureJob {
    pub fn health_update(&self) -> Option<FavoriteHealthUpdate> {
        self.health
            .as_ref()
            .filter(|health| health.permitted.load(Ordering::Acquire))
            .map(|health| FavoriteHealthUpdate {
                id: self.id.clone(),
                target_guard: self.guard,
                day: health.day.clone(),
                epoch: health.epoch,
                outcome: FavoriteHealthOutcome::Success,
            })
    }
    pub fn admitted(&self) -> bool {
        self.current_route() && self.route.valid.load(Ordering::Acquire)
    }
    pub fn health_admitted(&self) -> bool {
        self.current_route()
    }
    fn current_route(&self) -> bool {
        self.valid.load(Ordering::Acquire)
            && self.route.mounts.routing_revision() == self.route.revision
    }
    pub fn perform(
        &self,
        store: &FavoriteStateStore,
    ) -> Result<Option<FavoriteStateWrite>, FavoriteStateDiagnostic> {
        let current = || self.admitted();
        if !current() {
            return Ok(None);
        }
        let record = store.current_record(&self.id, self.guard)?;
        let Some(target @ quickthorn_api::FavoriteTarget::Local { .. }) = record.folder_target()
        else {
            return store
                .reconcile_target(&self.id, self.guard, current)
                .map(Some);
        };
        let logical = crate::favorites::favorite_local_path(target).map_err(|_| {
            FavoriteStateDiagnostic::StaleTarget {
                id: self.id.clone(),
            }
        })?;
        let cancel = IdentityCancelToken::new();
        let health = self.health_update();
        store
            .capture_identity_projected(
                FavoriteIdentityCapture {
                    id: &self.id,
                    target,
                    port: self.route.port.as_ref(),
                    cancel: &cancel,
                    health: health.as_ref(),
                    health_permitted: &|| {
                        self.health
                            .as_ref()
                            .is_some_and(|health| health.permitted.load(Ordering::Acquire))
                    },
                },
                || {
                    let (provider, relative) = self
                        .route
                        .mounts
                        .resolve(&logical)
                        .map_err(|_| FavoriteStateDiagnostic::Projection)?;
                    if provider.kind() != ProviderKind::Local {
                        return Ok(IdentityProjection::Unsupported(
                            IdentityUnsupported::NonLocalRoute,
                        ));
                    }
                    // Only the selected provider can project its mounted-relative path.
                    match provider.to_os_path(&relative) {
                        Ok(native) => Ok(IdentityProjection::Native(native)),
                        Err(quickthorn_vfs::VfsError::Unsupported { .. }) => Ok(
                            IdentityProjection::Unsupported(IdentityUnsupported::NonLocalRoute),
                        ),
                        Err(_) => Err(FavoriteStateDiagnostic::Projection),
                    }
                },
                current,
            )
            .map(Some)
    }
}
