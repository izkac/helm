//! Group observations share physical admission and terminal retention with resolves.
use super::*;
use crate::dynamic_resolution::ResolutionProgress;
use quickthorn_api::{
    DynamicResolutionProgress, DynamicResolutionStatus, DynamicTargetError, GroupOpenStatus,
    HotlistOpenGroupArgs,
};
use std::sync::Mutex;

pub(crate) struct GroupWork {
    // Includes the original immutable source/other-pane capture. Retired with
    // the exact terminal payload, never kept in a separate permission cache.
    pub args: HotlistOpenGroupArgs,
    pub observation: Arc<Mutex<GroupOpenStatus>>,
    pub progress: Arc<ResolutionProgress>,
}

pub(crate) fn cancelled(observation: &mut GroupOpenStatus) {
    if observation.status == DynamicResolutionStatus::Pending {
        observation.status = DynamicResolutionStatus::Cancelled;
        observation.progress = DynamicResolutionProgress::Normal;
        observation.result = None;
        observation.error = Some(
            CoreError::DynamicTarget {
                error: Box::new(DynamicTargetError::Cancelled),
            }
            .into(),
        );
    }
}

pub(crate) fn protocol_intent(intent: &str) -> Result<()> {
    check_intent(intent).map_err(|_| CoreError::InvalidArguments {
        id: "hotlist.open_group".into(),
        message: "Use a nonempty intent of at most 128 bytes without control characters".into(),
    })
}

impl dynamic::ResolutionState {
    pub(super) fn retain_group(&mut self, group: GroupWork) {
        self.terminal
            .push_back(dynamic::Terminal::Group(Box::new(group)));
        while self.terminal.len() > MAX_RETAINED {
            self.terminal.pop_front();
        }
    }
}

impl Workspace {
    pub(crate) fn check_group_generation(&self, args: &HotlistOpenGroupArgs) -> Result<()> {
        if let Some(intent) = &args.intent {
            protocol_intent(intent)?;
            if self
                .folder_work
                .prepared_latest
                .get(intent)
                .is_some_and(|latest| args.generation <= *latest)
                || self.has_explicit_resolution_identity(intent)
            {
                return Err(CoreError::InvalidArguments {
                    id: "hotlist.open_group".into(),
                    message: "Use an unaccepted increasing group generation".into(),
                });
            }
        }
        Ok(())
    }
    pub(crate) fn has_explicit_resolution_identity(&self, intent: &str) -> bool {
        self.folder_work.resolutions.latest.contains_key(intent)
    }

    pub(crate) fn register_group_preparation(
        &mut self,
        cancel: &Arc<AtomicBool>,
        args: HotlistOpenGroupArgs,
        observation: Arc<Mutex<GroupOpenStatus>>,
        progress: Arc<ResolutionProgress>,
    ) {
        if let Some(pending) = self
            .folder_work
            .pending
            .iter_mut()
            .find(|p| Arc::ptr_eq(&p.cancel, cancel))
        {
            if let Action::Prepared { group, .. } = &mut pending.action {
                *group = Some(Box::new(GroupWork {
                    args,
                    observation,
                    progress,
                }));
            }
        }
    }

    pub(crate) fn take_group_preparation(
        &mut self,
        cancel: &Arc<AtomicBool>,
    ) -> Option<Box<GroupWork>> {
        self.folder_work.pending.iter_mut().find_map(|p| {
            if Arc::ptr_eq(&p.cancel, cancel) {
                if let Action::Prepared { group, .. } = &mut p.action {
                    return group.take();
                }
            }
            None
        })
    }

    pub(crate) fn finish_group_observation(
        &mut self,
        group: GroupWork,
        result: &Result<quickthorn_api::QueryResult>,
    ) {
        {
            let mut r = group.observation.lock().unwrap_or_else(|p| p.into_inner());
            if r.status == DynamicResolutionStatus::Pending {
                r.status = DynamicResolutionStatus::Complete;
                r.progress = DynamicResolutionProgress::Normal;
                match result {
                    Ok(quickthorn_api::QueryResult::GroupOpen(result)) => {
                        r.result = Some(Box::new(result.clone()))
                    }
                    Err(e) => r.error = Some(e.clone().into()),
                    _ => r.error = Some(CoreError::FolderTargetStale.into()),
                }
            }
        }
        self.folder_work.resolutions.retain_group(group);
    }

    pub(super) fn cancel_group_preparation(&mut self, intent: &str) -> bool {
        let mut groups = Vec::new();
        for pending in &mut self.folder_work.pending {
            if pending.intent != intent {
                continue;
            }
            if let Action::Prepared { group, .. } = &mut pending.action {
                if let Some(group) = group.take() {
                    pending.cancel.store(true, Ordering::Release);
                    cancelled(&mut group.observation.lock().unwrap_or_else(|p| p.into_inner()));
                    groups.push(*group);
                }
            }
        }
        let found = !groups.is_empty() || self.folder_work.resolutions.terminal.iter().any(|entry| {
            matches!(entry, dynamic::Terminal::Group(g) if g.args.intent.as_deref() == Some(intent))
        });
        for group in groups {
            self.folder_work.resolutions.retain_group(group);
        }
        found
    }

    /// Exact metadata-only read. Never polls navigation, starts a worker, or
    /// substitutes another generation. Dropped owners settle during retirement.
    pub fn group_open_status(&mut self, intent: &str, generation: u64) -> Result<GroupOpenStatus> {
        protocol_intent(intent)?;
        self.retire_prepared_activations();
        for entry in &self.folder_work.resolutions.terminal {
            if let dynamic::Terminal::Group(g) = entry {
                if g.args.intent.as_deref() == Some(intent) && g.args.generation == generation {
                    return Ok(g
                        .observation
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .clone());
                }
            }
        }
        for pending in &self.folder_work.pending {
            if pending.intent == intent && pending.generation == generation {
                if let Action::Prepared { group: Some(g), .. } = &pending.action {
                    let mut r = g
                        .observation
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .clone();
                    if r.status == DynamicResolutionStatus::Pending {
                        r.progress = g.progress.observation();
                    }
                    return Ok(r);
                }
            }
        }
        Err(CoreError::DynamicTarget {
            error: Box::new(DynamicTargetError::ResolutionExpired {
                intent: intent.into(),
                generation,
            }),
        })
    }
}
