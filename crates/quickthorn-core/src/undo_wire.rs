//! Global undo and redo on the wire: the typed refusals both submissions
//! share, and the bounded `Query::Undo` answer built from the engine's two
//! stacks.

use quickthorn_api::{UndoInfo, UndoStackEntry, UndoState, MAX_UNDO_STACK_SUMMARY};
use quickthorn_ops::{EngineUndoEntry, EngineUndoStatus, RedoSubmitError, UndoSubmitError};
use quickthorn_vfs::VPath;

use crate::error::CoreError;

/// The refusal classes undo and redo share. Each direction turns one into
/// its own typed error, so a frontend never reads the direction from text.
enum Refusal {
    Empty,
    Busy,
    Unsupported(String),
    Stale {
        target: Option<String>,
        reason: String,
    },
}

impl Refusal {
    fn undo(self) -> CoreError {
        match self {
            Self::Empty => CoreError::UndoEmpty,
            Self::Busy => CoreError::UndoBusy,
            Self::Unsupported(reason) => CoreError::UndoUnsupported(reason),
            Self::Stale { target, reason } => CoreError::UndoStaleState { target, reason },
        }
    }

    fn redo(self) -> CoreError {
        match self {
            Self::Empty => CoreError::RedoEmpty,
            Self::Busy => CoreError::RedoBusy,
            Self::Unsupported(reason) => CoreError::RedoUnsupported(reason),
            Self::Stale { target, reason } => CoreError::RedoStaleState { target, reason },
        }
    }
}

/// Map an engine undo refusal to its typed core error.
pub(crate) fn from_undo_submit(err: UndoSubmitError) -> CoreError {
    let refusal = match err {
        UndoSubmitError::Empty | UndoSubmitError::Spent => Refusal::Empty,
        UndoSubmitError::Busy | UndoSubmitError::Consuming => Refusal::Busy,
        UndoSubmitError::Unavailable { reason } => Refusal::Unsupported(reason),
        UndoSubmitError::PersistenceUnavailable | UndoSubmitError::ProviderIdentityUnavailable => {
            Refusal::Unsupported(err.to_string())
        }
        UndoSubmitError::Plan(inner) => Refusal::Unsupported(inner.to_string()),
        UndoSubmitError::Preflight { target, source } => from_reverse_preflight(target, source),
    };
    refusal.undo()
}

/// Map an engine redo refusal to its typed core error.
pub(crate) fn from_redo_submit(err: RedoSubmitError) -> CoreError {
    let refusal = match err {
        RedoSubmitError::Empty => Refusal::Empty,
        RedoSubmitError::Busy | RedoSubmitError::Consuming => Refusal::Busy,
        RedoSubmitError::Unavailable { reason } => Refusal::Unsupported(reason),
        RedoSubmitError::PersistenceUnavailable | RedoSubmitError::ProviderIdentityUnavailable => {
            Refusal::Unsupported(err.to_string())
        }
        RedoSubmitError::Plan(inner) => Refusal::Unsupported(inner.to_string()),
        RedoSubmitError::Preflight { target, source } => from_reverse_preflight(target, source),
    };
    refusal.redo()
}

fn from_reverse_preflight(
    target: Option<VPath>,
    err: quickthorn_ops::ReversePreflightError,
) -> Refusal {
    match err {
        quickthorn_ops::ReversePreflightError::Refused { reason, .. } => {
            from_refusal(target, reason)
        }
        quickthorn_ops::ReversePreflightError::Failed { error, .. } => {
            from_failed_check(target, error)
        }
        quickthorn_ops::ReversePreflightError::TrashFailed { error, .. } => {
            from_trash_restore(error)
        }
    }
}

fn from_refusal(target: Option<VPath>, reason: quickthorn_ops::ReverseRefusal) -> Refusal {
    let text = format!("reverse preflight refused: {reason:?}");
    match reason {
        quickthorn_ops::ReverseRefusal::ProviderIdentityMismatch
        | quickthorn_ops::ReverseRefusal::Unsupported => Refusal::Unsupported(text),
        _ => Refusal::Stale {
            target: target.map(|path| path.to_string()),
            reason: text,
        },
    }
}

fn from_failed_check(target: Option<VPath>, error: quickthorn_vfs::VfsError) -> Refusal {
    if matches!(error, quickthorn_vfs::VfsError::Unsupported { .. }) {
        return Refusal::Unsupported(error.to_string());
    }
    Refusal::Stale {
        target: crate::error::vfs_target(&error).or_else(|| target.map(|path| path.to_string())),
        reason: error.to_string(),
    }
}

fn from_trash_restore(error: quickthorn_platform::trash::TrashRestoreError) -> Refusal {
    use quickthorn_platform::trash::TrashRestoreError;
    match error {
        TrashRestoreError::UnsupportedReceipt { .. } | TrashRestoreError::Unsupported { .. } => {
            Refusal::Unsupported(error.to_string())
        }
        TrashRestoreError::Collision { ref path }
        | TrashRestoreError::MissingOrSpent { ref path }
        | TrashRestoreError::Ambiguous { ref path }
        | TrashRestoreError::CrossVolume { ref path, .. }
        | TrashRestoreError::OriginalVolumeUnavailable { ref path, .. }
        | TrashRestoreError::Refused { ref path, .. }
        | TrashRestoreError::Io { ref path, .. } => Refusal::Stale {
            target: Some(path.clone()),
            reason: error.to_string(),
        },
    }
}

/// Project the engine's undo and redo stacks onto their bounded wire shape.
pub(crate) fn undo_info(engine: &quickthorn_ops::Engine) -> UndoInfo {
    let (undo_status, redo_status) = (engine.undo_status(), engine.redo_status());
    let undo_entries = with_status_of_top(engine.undo_stack_summary(), &undo_status);
    let redo_entries = with_status_of_top(engine.redo_stack_summary(), &redo_status);
    let undo = top_of_stack(undo_status, "Nothing to undo");
    let redo = top_of_stack(redo_status, "Nothing to redo");
    UndoInfo {
        state: undo.state,
        source_job_id: undo.source_job_id,
        operation_label: undo.operation_label,
        disabled_reason: undo.disabled_reason,
        redo_state: redo.state,
        redo_source_job_id: redo.source_job_id,
        redo_operation_label: redo.operation_label,
        redo_disabled_reason: redo.disabled_reason,
        undo_depth: depth(&undo_entries),
        redo_depth: depth(&redo_entries),
        undo_stack: stack_entries(undo_entries),
        redo_stack: stack_entries(redo_entries),
    }
}

/// The list with the reason why its top cannot be used now, such as a drive that
/// is not connected. The stack itself only knows what was recorded.
fn with_status_of_top(
    mut entries: Vec<EngineUndoEntry>,
    status: &EngineUndoStatus,
) -> Vec<EngineUndoEntry> {
    if let (Some(top), EngineUndoStatus::Unavailable(now)) = (entries.first_mut(), status) {
        *top = EngineUndoEntry::Unavailable(now.clone());
    }
    entries
}

/// One stack's top, in the four fields both directions share.
struct Top {
    state: UndoState,
    source_job_id: Option<quickthorn_api::JobId>,
    operation_label: Option<String>,
    disabled_reason: Option<String>,
}

fn top_of_stack(status: EngineUndoStatus, empty_reason: &str) -> Top {
    match status {
        EngineUndoStatus::Empty => Top {
            state: UndoState::Empty,
            source_job_id: None,
            operation_label: None,
            disabled_reason: Some(empty_reason.to_owned()),
        },
        EngineUndoStatus::Busy => Top {
            state: UndoState::Busy,
            source_job_id: None,
            operation_label: None,
            disabled_reason: Some("Wait for active file operations".to_owned()),
        },
        EngineUndoStatus::Ready(descriptor) => Top {
            state: UndoState::Ready,
            source_job_id: Some(descriptor.source_job_id()),
            operation_label: Some(descriptor.origin().operation_label().to_owned()),
            disabled_reason: None,
        },
        EngineUndoStatus::Unavailable(descriptor) => Top {
            state: UndoState::Unavailable,
            source_job_id: Some(descriptor.source_job_id()),
            operation_label: Some(descriptor.origin().operation_label().to_owned()),
            disabled_reason: Some(descriptor.reason().to_owned()),
        },
    }
}

fn depth(entries: &[EngineUndoEntry]) -> u32 {
    u32::try_from(entries.len()).unwrap_or(u32::MAX)
}

/// The newest [`MAX_UNDO_STACK_SUMMARY`] entries, newest first.
fn stack_entries(entries: Vec<EngineUndoEntry>) -> Vec<UndoStackEntry> {
    entries
        .into_iter()
        .take(MAX_UNDO_STACK_SUMMARY)
        .map(|entry| match entry {
            EngineUndoEntry::Ready(descriptor) => UndoStackEntry {
                source_job_id: descriptor.source_job_id(),
                operation_label: descriptor.origin().operation_label().to_owned(),
                available: true,
                reason: None,
            },
            EngineUndoEntry::Unavailable(descriptor) => UndoStackEntry {
                source_job_id: descriptor.source_job_id(),
                operation_label: descriptor.origin().operation_label().to_owned(),
                available: false,
                reason: Some(descriptor.reason().to_owned()),
            },
        })
        .collect()
}
