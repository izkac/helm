//! The engine's typed error surface.

use thiserror::Error;

/// Why an engine could not preview or apply History retention.
#[derive(Debug, Error)]
pub enum RetentionError {
    #[error("undo is being submitted. Try changing History retention again")]
    Busy,
    #[error(transparent)]
    Journal(#[from] OpsError),
}

/// Typed reasons a global undo submission was not accepted.
#[derive(Debug, Error)]
pub enum UndoSubmitError {
    #[error("there is no ready operation to undo")]
    Empty,
    #[error("file work is still active; wait for it to finish before undo")]
    Busy,
    #[error("the latest operation cannot be undone: {reason}")]
    Unavailable { reason: String },
    #[error("an undo submission is already being committed")]
    Consuming,
    #[error("the undo slot was already spent")]
    Spent,
    #[error("undo requires a durable queue journal")]
    PersistenceUnavailable,
    #[error("undo requires a stable provider identity")]
    ProviderIdentityUnavailable,
    #[error(transparent)]
    Plan(#[from] crate::ReversePlanError),
    #[error("{source}")]
    Preflight {
        /// Exact affected path from the reverse plan item, when present.
        target: Option<quickthorn_vfs::VPath>,
        #[source]
        source: crate::ReversePreflightError,
    },
}

/// Typed reasons a global redo submission was not accepted.
#[derive(Debug, Error)]
pub enum RedoSubmitError {
    #[error("there is no undone operation to redo")]
    Empty,
    #[error("file work is still active; wait for it to finish before redo")]
    Busy,
    #[error("the last undone operation cannot be redone: {reason}")]
    Unavailable { reason: String },
    #[error("a redo submission is already being committed")]
    Consuming,
    #[error("redo requires a durable queue journal")]
    PersistenceUnavailable,
    #[error("redo requires a stable provider identity")]
    ProviderIdentityUnavailable,
    #[error(transparent)]
    Plan(crate::ReversePlanError),
    #[error("{source}")]
    Preflight {
        /// Exact affected path from the redo plan item, when present.
        target: Option<quickthorn_vfs::VPath>,
        #[source]
        source: crate::ReversePreflightError,
    },
}

/// Undo and redo share one submission path; its refusals read as redo's.
impl From<UndoSubmitError> for RedoSubmitError {
    fn from(error: UndoSubmitError) -> Self {
        match error {
            UndoSubmitError::Empty | UndoSubmitError::Spent => Self::Empty,
            UndoSubmitError::Busy => Self::Busy,
            UndoSubmitError::Unavailable { reason } => Self::Unavailable { reason },
            UndoSubmitError::Consuming => Self::Consuming,
            UndoSubmitError::PersistenceUnavailable => Self::PersistenceUnavailable,
            UndoSubmitError::ProviderIdentityUnavailable => Self::ProviderIdentityUnavailable,
            UndoSubmitError::Plan(error) => Self::Plan(error),
            UndoSubmitError::Preflight { target, source } => Self::Preflight { target, source },
        }
    }
}

/// Errors from the operation engine.
#[derive(Debug, Error)]
pub enum OpsError {
    /// The request cannot mean anything: no sources, a destination that is
    /// not an existing directory, or a pack destination with an unsupported
    /// archive extension.
    ///
    /// Distinct from an item failing. This one is answered before a job is
    /// accepted, so nothing was queued and nothing was touched — which is what
    /// a caller needs to know in order to fix its own call rather than go
    /// looking at the disk.
    #[error("invalid request: {message}")]
    InvalidRequest { message: String },

    #[error("invalid request: {field}[{index}]: {reason}")]
    InvalidTransferPattern {
        field: &'static str,
        index: usize,
        reason: &'static str,
    },

    #[error("invalid request: speed_limit {limit} must be between 64 KiB/s and 100 GiB/s")]
    InvalidTransferSpeedLimit { limit: u64 },

    #[error("cannot change the speed limit of finished job {job}")]
    TerminalTransferSpeedLimit { job: quickthorn_api::JobId },

    #[error("no such job: {job}")]
    SpeedLimitJobNotFound { job: quickthorn_api::JobId },

    #[error("{job} is not a copy or move")]
    NotTransferJob { job: quickthorn_api::JobId },

    #[error("verify_unavailable: {} does not support staged read-back", destination.display())]
    VerifyUnavailable { destination: quickthorn_vfs::VPath },

    /// The queue's own durable record could not be read or written.
    ///
    /// Separate from [`Self::Vfs`] because it is not about the user's files at
    /// all: it means the engine cannot remember what it is doing, which is
    /// fatal to the job it describes rather than to one item. An item executed
    /// without a durable record is an item recovery cannot clean up.
    #[error("queue journal: {message}")]
    Journal { message: String },

    /// The filesystem refused something the engine needed in order to plan.
    #[error(transparent)]
    Vfs(#[from] quickthorn_vfs::VfsError),

    /// Global undo was not safe or not available at submission time.
    #[error(transparent)]
    Undo(#[from] UndoSubmitError),

    /// Global redo was not safe or not available at submission time.
    #[error(transparent)]
    Redo(#[from] RedoSubmitError),
}

/// Result alias for operation-engine fallible paths.
pub type Result<T> = std::result::Result<T, OpsError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_invalid_request_says_what_was_wrong_with_it() {
        let err = OpsError::InvalidRequest {
            message: "a job needs at least one source".to_owned(),
        };
        let rendered = err.to_string();
        assert!(
            rendered.contains("invalid request") && rendered.contains("at least one source"),
            "the display must be actionable, got: {rendered}"
        );
    }

    /// The `#[error(transparent)]` forward: a VFS failure must read as itself,
    /// not as "operation engine error: <the real message>".
    #[test]
    fn a_vfs_failure_renders_as_the_vfs_error_it_wraps() {
        let vfs = quickthorn_vfs::VfsError::NotFound {
            path: "/missing".to_owned(),
        };
        let expected = vfs.to_string();
        let err: OpsError = vfs.into();
        assert_eq!(err.to_string(), expected);
    }

    /// `Debug` is what a `Result::unwrap` panic and every `assert!` failure
    /// renders, so it is worth one line of coverage.
    #[test]
    fn debug_names_the_variant() {
        let rendered = format!(
            "{:?}",
            OpsError::InvalidRequest {
                message: "x".to_owned()
            }
        );
        assert!(rendered.starts_with("InvalidRequest"), "got {rendered}");
    }
}
