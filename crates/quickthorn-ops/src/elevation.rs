//! Failure facts captured while the engine still owns the original plan item.
use crate::{ItemAction, JobRequest, PlanItem, RetryProof};
use quickthorn_api::ConflictPolicy;
use quickthorn_platform::elevation::Attributes;
use quickthorn_vfs::{VfsError, VfsProvider};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FailureStage {
    CreateDirectory,
    CopyFile,
    Rename,
    RemoveFile,
    RemoveEmptyDirectory,
    RemoveMoveSource,
    SetAttributes,
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailureEvidence {
    pub access_denied: bool,
    pub local: bool,
    pub stage: FailureStage,
    pub proof: RetryProof,
    pub source: Option<String>,
    pub target: Option<String>,
    pub conflict: ConflictPolicy,
    pub attributes: Option<Attributes>,
}
impl FailureEvidence {
    pub(crate) fn scan(error: &VfsError) -> Self {
        Self {
            access_denied: matches!(error, VfsError::AccessDenied { .. }),
            local: false,
            stage: FailureStage::Unsupported,
            proof: RetryProof::Unknown,
            source: None,
            target: None,
            conflict: ConflictPolicy::Fail,
            attributes: None,
        }
    }

    pub(crate) fn capture(
        provider: &dyn VfsProvider,
        request: &JobRequest,
        item: &PlanItem,
        error: &VfsError,
        proof: RetryProof,
        conflict: ConflictPolicy,
    ) -> Self {
        use FailureStage::*;
        let stage = match (request, item.action()) {
            (JobRequest::MultiRename { .. }, _) => Unsupported,
            (_, ItemAction::CreateDir | ItemAction::EnsureDir) => CreateDirectory,
            (_, ItemAction::CopyFile) => CopyFile,
            (_, ItemAction::MoveEntry) => Rename,
            (_, ItemAction::RemoveEmptySourceDir) => RemoveEmptyDirectory,
            (_, ItemAction::Remove) if item.is_directory_step() => RemoveEmptyDirectory,
            (_, ItemAction::Remove) if item.is_guarded() => RemoveMoveSource,
            (_, ItemAction::Remove) => RemoveFile,
            (_, ItemAction::SetAttributes) => SetAttributes,
            _ => Unsupported,
        };
        let local = provider.is_local_at(item.target())
            && item.source().is_none_or(|path| provider.is_local_at(path));
        let project = |path: &quickthorn_vfs::VPath| {
            let projected = provider.project_os_path(path).ok()?;
            quickthorn_platform::elevation::projected_path(&projected)
        };
        let access_denied = matches!(error, VfsError::AccessDenied { .. });
        // Only single, indivisible local operations can supply additional
        // proof. A failed multi-field attribute patch can have partial effects.
        let attributes = item.attributes().map(|a| Attributes {
            mtime: a.mtime,
            atime: a.atime,
            read_only: a.read_only,
            hidden: a.hidden,
            archive: a.archive,
            posix_mode: a.posix_mode,
        });
        let atomic = matches!(stage, RemoveFile | RemoveEmptyDirectory | RemoveMoveSource)
            || (matches!(stage, CreateDirectory | Rename) && conflict == ConflictPolicy::Fail);
        let proof = if proof == RetryProof::Unknown && local && access_denied && atomic {
            RetryProof::BeforeMutation
        } else {
            proof
        };
        Self {
            stage,
            access_denied,
            local,
            conflict,
            proof,
            attributes,
            source: if local && access_denied {
                item.source().and_then(project)
            } else {
                None
            },
            target: if local && access_denied {
                project(item.target())
            } else {
                None
            },
        }
    }
}

use quickthorn_platform::elevation::{
    Action, Consent, Destination, ElevationPort, Manifest, Outcome, Source, Unavailable,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElevatedRequest {
    pub(crate) manifest: Manifest,
    pub(crate) remaining: Vec<quickthorn_platform::elevation::Review>,
    pub(crate) digest: String,
    pub(crate) indices: Vec<u32>,
    pub(crate) parked: Option<crate::FailureIdentity>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ElevationPlan {
    pub digest: String,
    pub actions: Vec<Action>,
    pub indices: Vec<u32>,
    pub ineligible: Vec<(u32, Unavailable)>,
    pub prompts: usize,
    pub(crate) parts: Vec<quickthorn_platform::elevation::Review>,
    pub(crate) user: String,
    pub(crate) parked: Option<crate::FailureIdentity>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ElevationAudit {
    pub origin: u64,
    pub digest: String,
    pub indices: Vec<u32>,
    pub consent: Option<Consent>,
    pub outcomes: Vec<Outcome>,
    pub started: u64,
    pub ended: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum Checkpoint {
    Launch(Box<Manifest>),
    Approved,
    Item { index: u32, outcome: Outcome },
    End { consent: Consent, at: u64 },
}

impl ElevatedRequest {
    pub(crate) fn audit(&self) -> ElevationAudit {
        ElevationAudit {
            origin: self.manifest.review.origin,
            digest: self.digest.clone(),
            indices: self.indices.clone(),
            consent: None,
            outcomes: vec![Outcome::Unknown; self.indices.len()],
            started: self.manifest.created,
            ended: None,
        }
    }
}

impl ElevationAudit {
    pub(crate) fn record(&mut self, step: &Checkpoint) {
        match step {
            Checkpoint::Launch(_) => self.consent = None,
            Checkpoint::Approved => self.consent = Some(Consent::Approved),
            Checkpoint::Item { index, outcome } => {
                if let Some(item) = self.outcomes.get_mut(*index as usize) {
                    *item = outcome.clone();
                }
            }
            Checkpoint::End { consent, at } => {
                if !matches!(consent, Consent::LaunchFailed { .. } | Consent::Approved) {
                    for outcome in &mut self.outcomes {
                        if *outcome == Outcome::Unknown {
                            *outcome = Outcome::NotAttempted;
                        }
                    }
                }
                self.consent = Some(consent.clone());
                self.ended = Some(*at);
            }
        }
    }
}

impl FailureEvidence {
    pub(crate) fn check(&self, completed: bool) -> Result<(), Unavailable> {
        use Unavailable::*;
        if !self.access_denied {
            return Err(NotAccessDenied);
        }
        if self.stage == FailureStage::Unsupported {
            return Err(UnsupportedOperation);
        }
        if !self.local {
            return Err(NotLocal);
        }
        if completed || self.proof == RetryProof::Unknown {
            return Err(PartialEffectPossible);
        }
        Ok(())
    }

    pub(crate) fn action(&self, port: &dyn ElevationPort) -> Result<Action, Unavailable> {
        use FailureStage::*;
        use Unavailable::*;
        let target = self.target.as_ref().ok_or(EvidenceUnavailable)?;
        let destination = || {
            Destination::review(
                port,
                target,
                self.conflict == ConflictPolicy::Overwrite && self.stage != CreateDirectory,
            )
        };
        Ok(match self.stage {
            Unsupported => return Err(UnsupportedOperation),
            CreateDirectory => Action::CreateDirectory {
                destination: destination()?,
                mode: self.attributes.as_ref().and_then(|a| a.posix_mode),
            },
            CopyFile | Rename => {
                let source =
                    Source::review(port, self.source.as_deref().ok_or(EvidenceUnavailable)?)?;
                let destination = destination()?;
                if self.stage == CopyFile && !source.identity.directory {
                    Action::CopyFile {
                        source,
                        destination,
                    }
                } else if self.stage == Rename
                    && source.identity.volume == destination.parent.volume
                    && !(source.identity.directory && destination.replace.is_some())
                {
                    Action::Rename {
                        source,
                        destination,
                    }
                } else {
                    return Err(UnsupportedOperation);
                }
            }
            RemoveMoveSource | RemoveFile | RemoveEmptyDirectory => {
                let source = Source::review(port, target)?;
                if source.identity.directory != (self.stage == RemoveEmptyDirectory) {
                    return Err(EvidenceUnavailable);
                }
                if source.identity.directory {
                    Action::RemoveEmptyDirectory { source }
                } else {
                    Action::RemoveFile { source }
                }
            }
            SetAttributes => {
                let source = Source::review(port, target)?;
                if !source.identity.directory && source.identity.links != 1 {
                    return Err(MultipleHardLinks);
                }
                Action::SetAttributes {
                    source,
                    attributes: self.attributes.clone().ok_or(EvidenceUnavailable)?,
                }
            }
        })
    }
}

#[cfg(all(test, any(windows, target_os = "linux")))]
mod tests {
    use super::*;
    use quickthorn_platform::elevation::Channel;

    /// Only looks at paths, with the port's own read-only inspection.
    struct Port;
    impl ElevationPort for Port {
        fn requester(&self) -> Result<String, Unavailable> {
            Err(Unavailable::HelperMissing)
        }
        fn launch(&self, _: &Manifest, _: &mut dyn Channel) -> Consent {
            Consent::Cancelled
        }
    }

    /// F129: the copied folder's permissions reach the reviewed request.
    #[test]
    fn a_refused_folder_copy_asks_for_the_same_permissions() {
        let target = std::env::temp_dir().join("quickthorn-f129-never-created");
        for posix_mode in [None, Some(0o750)] {
            let evidence = FailureEvidence {
                access_denied: true,
                local: true,
                stage: FailureStage::CreateDirectory,
                proof: RetryProof::BeforeMutation,
                source: None,
                target: target.to_str().map(str::to_owned),
                conflict: ConflictPolicy::Fail,
                attributes: Some(Attributes {
                    posix_mode,
                    ..Attributes::default()
                }),
            };
            let action = evidence.action(&Port).unwrap();
            assert!(
                matches!(action, Action::CreateDirectory { mode, .. } if mode == posix_mode),
                "{action:?}"
            );
        }
    }
}
