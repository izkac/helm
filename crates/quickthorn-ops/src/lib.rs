//! Quickthorn operation engine: file operations as queued, cancellable jobs.
//!
//! # What this crate is
//!
//! Copy, move, delete, rename, multi-rename, mkdir, create-file, trash and pack,
//! executed against a
//! [`quickthorn_vfs::VfsProvider`] (and the platform trash port for recoverable
//! delete) and reported as jobs a caller can pause, cancel and inspect.
//! `ARCHITECTURE.md` §3 makes that a budget rather than a preference — "the
//! UI must never block on I/O" — and a blocking copy call is a frozen pane the
//! first time a network mount is slow.
//!
//! # What this crate is not, and why that matters
//!
//! It knows nothing about panes, tabs, cursors or selection. It is handed a
//! [`JobRequest`] naming paths and it reports outcomes; *which* entries a user
//! had selected, and where the other pane was pointing, are decided one layer
//! up in `quickthorn-core` — which owns the workspace and depends on this crate,
//! never the other way round.
//!
//! That separation is load-bearing twice over. It keeps the dependency graph
//! acyclic (`quickthorn-ops → {quickthorn-api, quickthorn-vfs, quickthorn-platform}`, `quickthorn-core →
//! quickthorn-ops`), and it means the engine can be tested against a `FakeVfs` with
//! no workspace in sight — which is the only way the fault matrix stays fast
//! enough to run on every push. `tests/independence.rs` enforces it by reading
//! this crate's own source, because a rule that is only documented lasts until
//! the first convenient import.
//!
//! Every permanent filesystem operation goes through the provider trait, and
//! nothing here branches on which provider it holds. Trash prefers the OS
//! trash port via `to_os_path`; when that is Unsupported (e.g. archive
//! members), it falls back to [`VfsProvider::delete`] so trash-in-archive still
//! removes the member. Platform trash refusal after an OS path resolves still
//! fails closed without permanent delete.

mod archive_test;
mod elevation;
mod engine;
mod storage_worker;
pub use elevation::{FailureEvidence, FailureStage};
pub use storage_worker::run_storage_batches;
mod error;
mod hashing;
mod job;
mod journal;
mod native_path;
mod pace;
mod plan;
mod publish_local;
mod rate_limiter;
mod redo;
mod reverse;
mod runner;
mod split_combine;
mod undo;
mod undo_stack;
mod unpack;
mod workers;

pub use archive_test::{ArchiveTestFailure, ArchiveTestSummary, MAX_ARCHIVE_TEST_FAILURES};
pub use engine::{
    BackupCleanupFailure, BackupCleanupFailureKind, Clock, CurrentItem, ElapsedTime, Engine,
    EngineUndoDescriptor, EngineUndoEntry, EngineUndoStatus, FailureDetails, FailureIdentity,
    FailureWindow, FileOutcomeResult, FileOutcomeRow, FileOutcomeWindow, FileOutcomes, ItemFailure,
    JobEvent, JobSummary, JobUndoFacts, MutationTarget, Observation, PendingFailure, Phase,
    PreparedDeferredSubmission, Progress, QueueStateCounts, QueueSummary, QueueView, QueueWindow,
    RetentionOutcome, RetryProof, RevealPaths, RouteSummary, SourceSummary, SystemClock, Timing,
    TrashItemFailureKind, VerificationProgress, WorkTotal, WorkUnit, MAX_FILE_OUTCOMES_PER_ENGINE,
    MAX_FILE_OUTCOMES_PER_JOB, MAX_FILE_OUTCOME_WINDOW,
};
pub use error::{OpsError, RedoSubmitError, Result, RetentionError, UndoSubmitError};
pub use job::{
    op_kind, parse_transfer_speed_limit, validate_transfer_speed_limit, Collision, FilterCounts,
    ItemAction, Job, JobRequest, JobSpec, ParkedConflict, Plan, PlanItem, ScanError,
    TransferFilter, TransferOptions, TrashRestoreDestination, MAX_TRANSFER_SPEED_LIMIT,
    MIN_TRANSFER_SPEED_LIMIT,
};
pub use journal::{
    replay, BackupState, Journal, Recovered, RecoveredBackup, RecoveredJob, RecoveredUndo,
    RetentionPolicy, RetentionPolicyError, RetiredTotals,
};
pub use plan::{scan, scan_until};
pub use quickthorn_api::{
    ConflictDecision, ConflictDecisions, ConflictPolicy, DecisionAvailability, ErrorPolicy,
    FailureDecision, FailureDecisions, JobState, ParkedDecisions,
};
pub use reverse::{
    execute_reverse_item, execute_reverse_item_with_trash, plan_created_reversal, plan_reversal,
    preflight_reverse_plan, preflight_reverse_plan_with_trash, ReverseExecutionMode,
    ReverseItemOutcome, ReversePlan, ReversePlanError, ReversePlanItem, ReversePreflightError,
    ReverseRefusal,
};
pub use runner::{
    execute, run_plan, BackupCheckpoint, Control, ControlState, CopyPathKind, Executed,
    ItemContext, ItemMutation, ManagedReceiptObligation, ManagedRelocation, OverwriteBackupContext,
    RunReport, PROGRESS_STEP, TRASH_PURGE_UNDO_BARRIER_REASON, TRASH_RESTORE_UNDO_BARRIER_REASON,
};
pub use split_combine::{CombineSource, SplitManifestKind, MAX_SPLIT_PARTS, MIN_SPLIT_PART_SIZE};
pub use undo::{
    BackupOwnership, EffectPath, PreservedTargetGuard, ProviderIdentity, RelocationIdentity,
    RelocationIdentityError, UndoEffect, UndoOrigin, UndoReceipt, UndoUnavailable,
    MAX_RELOCATION_IDENTITY_BYTES, RELOCATION_IDENTITY_VERSION, UNDO_EFFECT_VERSION,
    UNDO_RECEIPT_VERSION,
};
pub use undo_stack::{UndoLimits, UNDO_BACKUP_LIMIT_REASON};

pub use elevation::{ElevatedRequest, ElevationAudit, ElevationPlan};
