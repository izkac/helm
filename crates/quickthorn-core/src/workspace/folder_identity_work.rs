//! Workspace-owned resolution lifecycle. Native work never borrows Workspace.
//!
//! Missing-favorite activation supplies its original provider and saved target.
//! Projection, durable target checks and native resolution share one physical
//! slot through cancellation or timeout until every blocked call returns.
use super::Workspace;
use crate::Clock;
use quickthorn_platform::folder_identity::{
    FolderIdentity, FolderIdentityPort, IdentityBudget, IdentityCancelToken, IdentityError,
    IdentityPlatform, IdentityResolution, OsFolderIdentity,
};
use quickthorn_vfs::{VPath, VfsProvider};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const MAX_RETAINED: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct IdentityJobId(u64);

#[derive(Debug, Clone)]
#[cfg(test)]
pub(super) struct IdentityRequest {
    pub intent: String,
    pub recorded_path: PathBuf,
    pub identity: FolderIdentity,
    pub timeout: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum IdentityAdmissionError {
    Busy,
    #[cfg(test)]
    InvalidRequest,
    JobIdsExhausted,
    WorkerStart(std::io::ErrorKind),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum IdentityWorkOutcome {
    TimedOut,
    Cancelled,
    WorkerFailed,
    StaleTarget,
    ConfirmationComplete,
    Candidate { native: PathBuf, relative: VPath },
    Port(Result<IdentityResolution, IdentityError>),
}

pub(super) struct IdentitySavedTarget {
    pub store: crate::FavoriteStore,
    pub id: String,
    pub digest: crate::favorite_identity::FavoriteTargetDigest,
}
impl IdentitySavedTarget {
    fn current(&self) -> bool {
        self.store
            .load_current_snapshot()
            .ok()
            .and_then(|snapshot| {
                snapshot
                    .get_id(&self.id)
                    .and_then(|record| record.folder_target())
                    .and_then(|target| {
                        crate::favorite_identity::FavoriteTargetDigest::for_target(target).ok()
                    })
            })
            .as_ref()
            == Some(&self.digest)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum IdentityWorkStatus {
    Pending,
    Complete(IdentityWorkOutcome),
}

struct LogicalJob {
    id: IdentityJobId,
    intent: String,
    deadline: Instant,
    status: IdentityWorkStatus,
}

struct Completion {
    at: Instant,
    outcome: IdentityWorkOutcome,
}

pub(super) struct PhysicalJob {
    id: IdentityJobId,
    deadline: Instant,
    cancel: IdentityCancelToken,
    completion: mpsc::Receiver<Completion>,
    pub(super) worker: JoinHandle<()>,
}

pub(super) struct IdentityWork {
    pub(super) port: Arc<dyn FolderIdentityPort>,
    pub(super) physical: Option<PhysicalJob>,
    next_id: u64,
    jobs: VecDeque<LogicalJob>,
}

impl Default for IdentityWork {
    fn default() -> Self {
        Self {
            port: Arc::new(OsFolderIdentity),
            physical: None,
            next_id: 0,
            jobs: VecDeque::new(),
        }
    }
}

impl Drop for IdentityWork {
    fn drop(&mut self) {
        if let Some(physical) = &self.physical {
            physical.cancel.cancel();
        }
        // Dropping a handle detaches it. An uncooperative native call must never
        // hold Workspace alive or make its destructor wait for the OS.
    }
}

fn native_platform() -> IdentityPlatform {
    if cfg!(target_os = "linux") {
        IdentityPlatform::Linux
    } else if cfg!(target_os = "macos") {
        IdentityPlatform::MacOs
    } else {
        IdentityPlatform::Windows
    }
}

fn port_outcome(result: Result<IdentityResolution, IdentityError>) -> IdentityWorkOutcome {
    match result {
        Ok(IdentityResolution::TimedOut) => IdentityWorkOutcome::TimedOut,
        Ok(IdentityResolution::Cancelled) | Err(IdentityError::Cancelled) => {
            IdentityWorkOutcome::Cancelled
        }
        result => IdentityWorkOutcome::Port(result),
    }
}

impl Workspace {
    /// A host may replace the native boundary before admitting favorite work.
    /// Construction and replacement perform no provider or identity I/O.
    pub fn set_folder_identity_port(&mut self, port: Arc<dyn FolderIdentityPort>) {
        self.invalidate_favorite_relocations();
        self.folder_work.identity.port = port;
    }

    pub(super) fn begin_projected_identity_resolution(
        &mut self,
        intent: String,
        provider: Arc<dyn VfsProvider + Send + Sync>,
        relative: VPath,
        identity: FolderIdentity,
        saved: IdentitySavedTarget,
    ) -> Result<IdentityJobId, IdentityAdmissionError> {
        self.start_identity_work(
            intent,
            Duration::from_secs(2),
            move |port, budget, cancel| {
                if !saved.current() {
                    return IdentityWorkOutcome::StaleTarget;
                }
                if cancel.is_cancelled() {
                    return IdentityWorkOutcome::Cancelled;
                }
                if budget.is_expired() {
                    return IdentityWorkOutcome::TimedOut;
                }
                let native = match provider.to_os_path(&relative) {
                    Ok(path) if valid_native(&path) => path,
                    _ => {
                        return IdentityWorkOutcome::Port(Ok(
                            IdentityResolution::VerificationFailed,
                        ))
                    }
                };
                if cancel.is_cancelled() {
                    return IdentityWorkOutcome::Cancelled;
                }
                if budget.is_expired() {
                    return IdentityWorkOutcome::TimedOut;
                }
                let found = match port.resolve(&native, &identity, budget, cancel) {
                    Ok(IdentityResolution::Found { path }) => path,
                    result => {
                        return if saved.current() {
                            port_outcome(result)
                        } else {
                            IdentityWorkOutcome::StaleTarget
                        }
                    }
                };
                if cancel.is_cancelled() {
                    return IdentityWorkOutcome::Cancelled;
                }
                if budget.is_expired() {
                    return IdentityWorkOutcome::TimedOut;
                }
                let mapped = (|| {
                    if !valid_native(&found) {
                        return None;
                    }
                    let relative = provider.native_path_to_relative(&found).ok()?;
                    if provider.to_os_path(&relative).ok()?.as_os_str() != found.as_os_str() {
                        return None;
                    }
                    // Recheck every ancestor through the original provider without following links.
                    for count in 0..=relative.segments().len() {
                        if cancel.is_cancelled() || budget.is_expired() {
                            return None;
                        }
                        let ancestor = VPath::from_segments(relative.segments()[..count].to_vec());
                        if !provider.metadata_no_follow(&ancestor).ok()?.is_dir() {
                            return None;
                        }
                    }
                    if port.capture(&found, cancel).ok()?
                        != quickthorn_platform::folder_identity::IdentityCapture::Captured(identity)
                    {
                        return None;
                    }
                    Some(relative)
                })();
                if !saved.current() {
                    IdentityWorkOutcome::StaleTarget
                } else if cancel.is_cancelled() {
                    IdentityWorkOutcome::Cancelled
                } else if budget.is_expired() {
                    IdentityWorkOutcome::TimedOut
                } else if let Some(relative) = mapped {
                    IdentityWorkOutcome::Candidate {
                        native: found,
                        relative,
                    }
                } else {
                    IdentityWorkOutcome::Port(Ok(IdentityResolution::VerificationFailed))
                }
            },
        )
    }
    /// Prepared-native adapter for worker lifecycle regressions. Production
    /// uses the projected request so projection owns the same physical slot.
    #[cfg(test)]
    pub(super) fn begin_identity_resolution(
        &mut self,
        request: IdentityRequest,
    ) -> Result<IdentityJobId, IdentityAdmissionError> {
        if request.intent.is_empty()
            || request.intent.len() > 128
            || request.intent.chars().any(char::is_control)
            || !request.recorded_path.is_absolute()
            || crate::explicit_paths::native_byte_len(request.recorded_path.as_os_str()) > 32768
        {
            return Err(IdentityAdmissionError::InvalidRequest);
        }
        self.start_identity_work(
            request.intent,
            request.timeout,
            move |port, budget, cancel| {
                port_outcome(port.resolve(
                    &request.recorded_path,
                    &request.identity,
                    budget,
                    cancel,
                ))
            },
        )
    }

    pub(super) fn start_identity_work(
        &mut self,
        intent: String,
        timeout: Duration,
        perform: impl FnOnce(
                &dyn FolderIdentityPort,
                &IdentityBudget,
                &IdentityCancelToken,
            ) -> IdentityWorkOutcome
            + Send
            + 'static,
    ) -> Result<IdentityJobId, IdentityAdmissionError> {
        self.poll_identity_resolution();
        let state = &mut self.folder_work.identity;
        if state.physical.is_some() {
            return Err(IdentityAdmissionError::Busy);
        }
        state.next_id = state
            .next_id
            .checked_add(1)
            .ok_or(IdentityAdmissionError::JobIdsExhausted)?;
        let id = IdentityJobId(state.next_id);
        let budget = IdentityBudget::with_timeout(native_platform(), timeout);
        let native_deadline = budget.deadline();
        let deadline = self.clock.now() + budget.timeout();
        let cancel = IdentityCancelToken::new();
        let worker_cancel = cancel.clone();
        let (worker_completion, completion) = mpsc::sync_channel(1);
        let port = state.port.clone();
        let clock: Arc<dyn Clock> = self.clock.clone();
        let worker = std::thread::Builder::new()
            .name("quickthorn-folder-identity".into())
            .spawn(move || {
                // Compute the native result before publishing to this job's
                // bounded cell. Neither side waits for a sender or receiver.
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    perform(port.as_ref(), &budget, &worker_cancel)
                }))
                .unwrap_or(IdentityWorkOutcome::WorkerFailed);
                let finished = Completion {
                    at: clock.now(),
                    outcome,
                };
                let _ = worker_completion.try_send(finished);
            })
            .map_err(|error| IdentityAdmissionError::WorkerStart(error.kind()))?;
        state.physical = Some(PhysicalJob {
            id,
            deadline: native_deadline,
            cancel,
            completion,
            worker,
        });
        state.jobs.push_back(LogicalJob {
            id,
            intent,
            deadline,
            status: IdentityWorkStatus::Pending,
        });
        // Keep the newest receipts. No queue of native calls is ever created.
        while state.jobs.len() > MAX_RETAINED {
            state.jobs.pop_front();
        }
        Ok(id)
    }

    pub(super) fn identity_resolution_status(
        &mut self,
        id: IdentityJobId,
    ) -> Option<IdentityWorkStatus> {
        self.poll_identity_resolution();
        self.folder_work
            .identity
            .jobs
            .iter()
            .find(|job| job.id == id)
            .map(|job| job.status.clone())
    }

    pub(super) fn identity_resolution_native_deadline(&self, id: IdentityJobId) -> Option<Instant> {
        self.folder_work
            .identity
            .physical
            .as_ref()
            .filter(|job| job.id == id)
            .map(|job| job.deadline)
    }

    /// Terminal bookkeeping only: preserve the physical permit until OS return.
    pub(super) fn cancel_identity_resolution(&mut self, intent: Option<&str>) -> bool {
        let state = &mut self.folder_work.identity;
        let Some(physical) = &state.physical else {
            return false;
        };
        let Some(job) = state
            .jobs
            .iter_mut()
            .find(|job| job.id == physical.id && intent.is_none_or(|intent| job.intent == intent))
        else {
            return false;
        };
        if job.status == IdentityWorkStatus::Pending {
            job.status = IdentityWorkStatus::Complete(IdentityWorkOutcome::Cancelled);
            physical.cancel.cancel();
        }
        true
    }

    /// Never wait or join under Workspace, including an already-finished thread.
    pub(super) fn poll_identity_resolution(&mut self) {
        let state = &mut self.folder_work.identity;
        let Some(physical) = &state.physical else {
            return;
        };
        // Read liveness first: a thread can publish and exit between these two
        // reads. Never mistake that race for an exited worker with no result.
        let exited = physical.worker.is_finished();
        let finished = physical.completion.try_recv().ok();
        // The worker answers as its last step, so its native call is over and
        // the next request may start. The thread itself can end a moment later.
        let released = exited || finished.is_some();
        if let Some(job) = state.jobs.iter_mut().find(|job| job.id == physical.id) {
            if job.status == IdentityWorkStatus::Pending {
                let outcome = if let Some(finished) = finished {
                    Some(if finished.at >= job.deadline {
                        IdentityWorkOutcome::TimedOut
                    } else {
                        finished.outcome
                    })
                } else if self.clock.now() >= job.deadline {
                    physical.cancel.cancel();
                    Some(IdentityWorkOutcome::TimedOut)
                } else if exited {
                    Some(IdentityWorkOutcome::WorkerFailed)
                } else {
                    None
                };
                if let Some(outcome) = outcome {
                    job.status = IdentityWorkStatus::Complete(outcome);
                }
            }
        }
        if released {
            state.physical = None;
        }
    }
}

fn valid_native(path: &std::path::Path) -> bool {
    path.is_absolute()
        && crate::explicit_paths::native_byte_len(path.as_os_str()) <= 32768
        && !path.components().any(|component| match component {
            std::path::Component::ParentDir | std::path::Component::CurDir => true,
            std::path::Component::Normal(name) => name.to_str().is_some_and(|name| {
                let lower = name.to_ascii_lowercase();
                lower == "$recycle.bin"
                    || lower == ".trash"
                    || lower == ".trashes"
                    || lower.starts_with(".trash-")
                    || lower.starts_with(".quickthorn-staging")
            }),
            _ => false,
        })
}
