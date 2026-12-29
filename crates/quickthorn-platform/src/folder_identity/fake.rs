use std::collections::{HashMap, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::control::lock;
use super::{
    FolderIdentity, FolderIdentityPort, IdentityBudget, IdentityCancelToken, IdentityCapture,
    IdentityError, IdentityGate, IdentityResolution, IdentityUnsupported,
};

#[derive(Debug, Clone)]
enum FakeDelay {
    Immediate,
    Elapsed(Duration),
    Gate {
        gate: IdentityGate,
        cooperative: bool,
    },
}

/// A one-shot result, optionally gated or charged deterministic elapsed work.
/// Gated uncooperative steps deliberately ignore cancellation/deadlines after
/// entry so the workspace worker can prove it fences blocked and late calls.
#[derive(Debug, Clone)]
pub struct FakeIdentityStep<T> {
    result: T,
    delay: FakeDelay,
}

impl<T> FakeIdentityStep<T> {
    pub fn immediate(result: T) -> Self {
        Self {
            result,
            delay: FakeDelay::Immediate,
        }
    }

    /// Resolution charges this work against the remaining budget, without sleep.
    pub fn elapsed(result: T, elapsed: Duration) -> Self {
        Self {
            result,
            delay: FakeDelay::Elapsed(elapsed),
        }
    }

    pub fn gated(result: T, gate: IdentityGate, cooperative: bool) -> Self {
        Self {
            result,
            delay: FakeDelay::Gate { gate, cooperative },
        }
    }

    fn wait(
        &self,
        cancel: &IdentityCancelToken,
        budget: Option<&IdentityBudget>,
    ) -> Option<IdentityResolution> {
        match &self.delay {
            FakeDelay::Immediate => None,
            FakeDelay::Elapsed(elapsed) => budget
                .filter(|budget| *elapsed >= budget.remaining())
                .map(|_| IdentityResolution::TimedOut),
            FakeDelay::Gate { gate, cooperative } => gate.wait(*cooperative, cancel, budget),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FakeIdentityPlacement {
    Ordinary,
    Trash,
    Internal,
}

#[derive(Debug, Clone)]
struct Volume {
    identity: FolderIdentity,
    available: bool,
    limited_coverage: bool,
}

#[derive(Debug, Clone)]
struct Folder {
    identity: FolderIdentity,
    placement: FakeIdentityPlacement,
}

type CaptureStep = FakeIdentityStep<Result<IdentityCapture, IdentityError>>;
type ResolveStep = FakeIdentityStep<Result<IdentityResolution, IdentityError>>;

#[derive(Debug, Default)]
struct FakeState {
    volumes: HashMap<PathBuf, Volume>,
    folders: HashMap<PathBuf, Folder>,
    captures: HashMap<PathBuf, VecDeque<CaptureStep>>,
    resolves: HashMap<PathBuf, VecDeque<ResolveStep>>,
}

/// In-memory native-path fixtures. Clones share fixtures, queues and counters.
/// Unconfigured capture/resolve fails closed; scripts are consumed once and
/// never repeat their last success. Configuring/inspecting performs no I/O and
/// does not count as a port call. Internal candidate verification does not count
/// as a second explicit capture.
#[derive(Debug, Clone, Default)]
pub struct FakeFolderIdentity {
    state: Arc<Mutex<FakeState>>,
    captures: Arc<AtomicUsize>,
    resolves: Arc<AtomicUsize>,
}

impl FakeFolderIdentity {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn capture_count(&self) -> usize {
        self.captures.load(Ordering::Acquire)
    }

    pub fn resolve_count(&self) -> usize {
        self.resolves.load(Ordering::Acquire)
    }

    /// Record the native root spelling and current mounted volume. Replacing
    /// its key models another disk at the same letter/mount point. `available`
    /// false retains the root fixture while modeling a removed volume.
    pub fn set_volume(&self, root: impl Into<PathBuf>, identity: &FolderIdentity, available: bool) {
        lock(&self.state).volumes.insert(
            root.into(),
            Volume {
                identity: identity.clone(),
                available,
                limited_coverage: false,
            },
        );
    }

    /// Explicitly model a bounded search which did not cover the whole volume.
    pub fn set_limited_coverage(&self, root: &Path, limited: bool) -> Result<(), IdentityError> {
        let mut state = lock(&self.state);
        let volume = state
            .volumes
            .get_mut(root)
            .ok_or(IdentityError::Unscripted)?;
        volume.limited_coverage = limited;
        Ok(())
    }

    pub fn insert_folder(
        &self,
        path: impl Into<PathBuf>,
        identity: FolderIdentity,
        placement: FakeIdentityPlacement,
    ) {
        lock(&self.state).folders.insert(
            path.into(),
            Folder {
                identity,
                placement,
            },
        );
    }

    pub fn remove_folder(&self, path: &Path) {
        lock(&self.state).folders.remove(path);
    }

    /// Move the actual fixture entry rather than programming a constant result.
    pub fn move_folder(&self, from: &Path, to: impl Into<PathBuf>) -> Result<(), IdentityError> {
        let mut state = lock(&self.state);
        let to = to.into();
        if state.folders.contains_key(&to) {
            return Err(IdentityError::Io(std::io::ErrorKind::AlreadyExists));
        }
        let folder = state
            .folders
            .remove(from)
            .ok_or(IdentityError::Unscripted)?;
        state.folders.insert(to, folder);
        Ok(())
    }

    pub fn script_capture(&self, path: impl Into<PathBuf>, step: CaptureStep) {
        lock(&self.state)
            .captures
            .entry(path.into())
            .or_default()
            .push_back(step);
    }

    /// A scripted Found is still freshly checked against current fixtures.
    pub fn script_resolve(&self, path: impl Into<PathBuf>, step: ResolveStep) {
        lock(&self.state)
            .resolves
            .entry(path.into())
            .or_default()
            .push_back(step);
    }
}

impl FolderIdentityPort for FakeFolderIdentity {
    fn capture(
        &self,
        path: &Path,
        cancel: &IdentityCancelToken,
    ) -> Result<IdentityCapture, IdentityError> {
        self.captures.fetch_add(1, Ordering::AcqRel);
        if cancel.is_cancelled() {
            return Err(IdentityError::Cancelled);
        }
        let step = lock(&self.state)
            .captures
            .get_mut(path)
            .and_then(VecDeque::pop_front);
        if let Some(step) = step {
            if step.wait(cancel, None).is_some() {
                return Err(IdentityError::Cancelled);
            }
            return step.result;
        }
        let state = lock(&self.state);
        let folder = state.folders.get(path).ok_or(IdentityError::Unscripted)?;
        let (_, volume) = recorded_volume(&state, path).ok_or(IdentityError::Unscripted)?;
        if !volume.available {
            return Err(IdentityError::Io(std::io::ErrorKind::NotFound));
        }
        if volume_failure(volume, &folder.identity).is_some() {
            return Err(IdentityError::Unscripted);
        }
        Ok(IdentityCapture::Captured(folder.identity.clone()))
    }

    fn resolve(
        &self,
        path: &Path,
        identity: &FolderIdentity,
        budget: &IdentityBudget,
        cancel: &IdentityCancelToken,
    ) -> Result<IdentityResolution, IdentityError> {
        self.resolves.fetch_add(1, Ordering::AcqRel);
        if cancel.is_cancelled() {
            return Ok(IdentityResolution::Cancelled);
        }
        if budget.is_expired() {
            return Ok(IdentityResolution::TimedOut);
        }
        let step = lock(&self.state)
            .resolves
            .get_mut(path)
            .and_then(VecDeque::pop_front);
        if let Some(step) = step {
            if let Some(outcome) = step.wait(cancel, Some(budget)) {
                return Ok(outcome);
            }
            let result = step.result?;
            return Ok(match result {
                IdentityResolution::Found { path: candidate } => {
                    verify(&lock(&self.state), path, &candidate, identity)
                }
                result => result,
            });
        }
        let state = lock(&self.state);
        let (root, volume) = recorded_volume(&state, path).ok_or(IdentityError::Unscripted)?;
        if let Some(outcome) = volume_failure(volume, identity) {
            return Ok(outcome);
        }
        let mut matches = state.folders.iter().filter(|(candidate, folder)| {
            folder.identity == *identity
                && confined(candidate, root)
                && recorded_volume(&state, candidate)
                    .is_some_and(|(candidate_root, _)| candidate_root == root)
        });
        let Some((candidate, _)) = matches.next() else {
            return Ok(IdentityResolution::NotFound {
                limited_coverage: volume.limited_coverage,
            });
        };
        if matches.next().is_some() {
            return Ok(IdentityResolution::Ambiguous);
        }
        Ok(verify(&state, path, candidate, identity))
    }
}

fn confined(path: &Path, root: &Path) -> bool {
    path.is_absolute()
        && path.starts_with(root)
        && !path
            .components()
            .any(|component| component == Component::ParentDir)
}

fn recorded_volume<'a>(state: &'a FakeState, path: &Path) -> Option<(&'a PathBuf, &'a Volume)> {
    state
        .volumes
        .iter()
        .filter(|(root, _)| confined(path, root))
        .max_by_key(|(root, _)| root.components().count())
}

fn volume_failure(volume: &Volume, identity: &FolderIdentity) -> Option<IdentityResolution> {
    if !volume.available {
        Some(IdentityResolution::VolumeUnavailable)
    } else if volume.identity.platform() != identity.platform() {
        Some(IdentityResolution::Unsupported(
            IdentityUnsupported::ForeignPlatform,
        ))
    } else if volume.identity.volume() != identity.volume() {
        Some(IdentityResolution::VolumeMismatch)
    } else {
        None
    }
}

fn verify(
    state: &FakeState,
    recorded: &Path,
    candidate: &Path,
    identity: &FolderIdentity,
) -> IdentityResolution {
    let Some((root, volume)) = recorded_volume(state, recorded) else {
        return IdentityResolution::VerificationFailed;
    };
    if let Some(outcome) = volume_failure(volume, identity) {
        return outcome;
    }
    if !confined(candidate, root)
        || recorded_volume(state, candidate)
            .is_none_or(|(candidate_root, _)| candidate_root != root)
    {
        return IdentityResolution::VerificationFailed;
    }
    let Some(folder) = state
        .folders
        .get(candidate)
        .filter(|folder| folder.identity == *identity)
    else {
        return IdentityResolution::VerificationFailed;
    };
    match folder.placement {
        FakeIdentityPlacement::Ordinary => IdentityResolution::Found {
            path: candidate.to_path_buf(),
        },
        FakeIdentityPlacement::Trash | FakeIdentityPlacement::Internal => {
            IdentityResolution::InTrash
        }
    }
}
