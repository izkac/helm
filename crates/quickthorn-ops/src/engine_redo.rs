//! Engine side of redo, and the submission path undo and redo share.
//!
//! An undo job that completes cleanly pushes the receipt it reversed onto the
//! redo stack, re-keyed by the undo job, or an honest unavailable entry when
//! the step has no provable forward action ([`redo_unavailable_reason`]).
//! A redo job replays that receipt forward through the ordinary queue. What
//! it realized pushes a normal undo entry carrying the original operation's
//! label, so undo and redo cycle. New mutating work durably empties the redo
//! stack first. Undo, redo, and archive verification keep it. Redo entries own no
//! backups, so they count nothing toward the byte budget.

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, PoisonError};

use quickthorn_api::JobId;
use quickthorn_vfs::VPath;

use super::{
    engine_undo, journal_write, lock, reverse_job_record, reverse_plan_matches_provider,
    reverse_preflight_target, unavailable_status, validated_provider_identity, Engine,
    EngineUndoDescriptor, EngineUndoStatus, JobEvent, JobRecord, ProviderIdentityIssue, Shared,
    UndoCandidate,
};
use crate::error::{OpsError, Result};
use crate::journal::{Journal, RecoveredUndo};
use crate::redo::{plan_redo, redo_unavailable_reason};
use crate::runner::UNPROVEN_RESULT_REASON;
use crate::undo_stack::{StackEntry, TopRef, UndoLimits, UndoStack};
use crate::{
    plan_reversal, preflight_reverse_plan_with_trash, JobRequest, JobState, ProviderIdentity,
    ReverseItemOutcome, ReversePlan, ReversePlanError, ReversePlanItem, UndoEffect, UndoReceipt,
    UndoSubmitError, UndoUnavailable,
};

/// Why an undone managed folder cleanup has no Redo: redoing it would put the
/// folder back without its managed receipt.
const MANAGED_REDO_REASON: &str =
    "Redo is not available for managed folder cleanup; apply it again from Managed Folders";

/// Effects and unavailable reasons one redo item realized.
pub(super) type Realized = (Vec<UndoEffect>, Vec<String>);

/// Which stack a reverse-direction submission pops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Direction {
    Undo,
    Redo,
}

impl Direction {
    fn cache_tag(self) -> u8 {
        match self {
            Self::Undo => 0,
            Self::Redo => 1,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Undo => "Undo",
            Self::Redo => "Redo",
        }
    }

    fn stack(self, shared: &Shared) -> &Mutex<UndoStack> {
        match self {
            Self::Undo => &shared.undo_stack,
            Self::Redo => &shared.redo_stack,
        }
    }

    fn plan(self, receipt: &UndoReceipt) -> std::result::Result<ReversePlan, ReversePlanError> {
        match self {
            Self::Undo => plan_reversal(receipt),
            Self::Redo => plan_redo(receipt),
        }
    }

    fn request(self, receipt: &UndoReceipt) -> JobRequest {
        let source_job_id = receipt.source_job_id();
        match self {
            Self::Undo => JobRequest::Undo { source_job_id },
            Self::Redo => JobRequest::Redo {
                source_job_id,
                origin: receipt.origin(),
            },
        }
    }

    fn record_prepared(
        self,
        journal: &mut Journal,
        receipt: &UndoReceipt,
        job: JobId,
    ) -> Result<()> {
        match self {
            Self::Undo => journal.record_undo_spend_prepared(receipt, job),
            Self::Redo => journal.record_redo_spend_prepared(receipt, job),
        }
    }

    fn record_submitted(
        self,
        journal: &mut Journal,
        job: JobId,
        receipt: &UndoReceipt,
        items: &[ReversePlanItem],
    ) -> Result<()> {
        match self {
            Self::Undo => journal.submitted_reverse(job, receipt.source_job_id(), items),
            Self::Redo => journal.submitted_redo(job, receipt, items),
        }
    }

    fn record_spent(self, journal: &mut Journal, receipt: &UndoReceipt) -> Result<()> {
        match self {
            Self::Undo => journal.record_undo_spent(receipt),
            Self::Redo => journal.record_redo_spent(receipt),
        }
    }

    fn error(self, error: UndoSubmitError) -> OpsError {
        match self {
            Self::Undo => error.into(),
            Self::Redo => OpsError::Redo(error.into()),
        }
    }
}

/// Whether any mutating job is active, parked, paused or recovered.
fn any_unfinished(shared: &Shared) -> bool {
    lock(&shared.jobs)
        .values()
        .any(|record| record.running || !record.state.is_terminal())
}

/// Pop the ready top of `direction`'s stack and submit its plan as one
/// durable queue job. The entry is marked prepared before the job is
/// journaled and spent after, so a crash in between recovers it once.
pub(super) fn submit(engine: &Engine, direction: Direction) -> Result<JobId> {
    let shared = &engine.shared;
    let _submission = lock(&shared.submission_lock);
    let guard = shared
        .undo_submission
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    let provider_identity = admission(shared).map_err(|error| direction.error(error))?;
    let mut stack = lock(direction.stack(shared));
    let (receipt, plan) = ready_plan(shared, &stack, direction, &provider_identity)
        .map_err(|error| direction.error(error))?;

    let id = JobId::new(shared.next_id.fetch_add(1, Ordering::Relaxed));
    journal_write(shared, |journal| {
        direction.record_prepared(journal, &receipt, id)
    })?;
    let (source, sequence) = (receipt.source_job_id().get(), receipt.submission_sequence());
    stack.mark_consuming(source, sequence, id);
    journal_write(shared, |journal| {
        direction.record_submitted(journal, id, &receipt, plan.items())
    })?;
    let record = job_record(direction, &receipt, plan.items().to_vec(), false);
    shared.note_job_inserted(&record);
    lock(&shared.jobs).insert(id.get(), record);
    shared.bump_order();
    if journal_write(shared, |journal| direction.record_spent(journal, &receipt)).is_ok() {
        stack.spend(source, sequence);
    }
    drop(stack);
    drop(guard);

    engine.emit(JobEvent {
        job: id,
        generation: 1,
    });
    engine.start_ready();
    Ok(id)
}

/// The queued job running `items` for `receipt` in `direction`.
fn job_record(
    direction: Direction,
    receipt: &UndoReceipt,
    items: Vec<ReversePlanItem>,
    awaiting_resume: bool,
) -> JobRecord {
    let mut record = reverse_job_record(receipt, items, awaiting_resume);
    Arc::make_mut(&mut record.spec).request = direction.request(receipt);
    record
}

/// Busy, persistence and provider-identity checks both directions share.
fn admission(shared: &Shared) -> std::result::Result<ProviderIdentity, UndoSubmitError> {
    if any_unfinished(shared) {
        return Err(UndoSubmitError::Busy);
    }
    if lock(&shared.journal).is_none() {
        return Err(UndoSubmitError::PersistenceUnavailable);
    }
    validated_provider_identity(shared).map_err(|issue| {
        if issue == ProviderIdentityIssue::Unconfigured {
            UndoSubmitError::ProviderIdentityUnavailable
        } else {
            UndoSubmitError::Unavailable {
                reason: issue.reason().to_owned(),
            }
        }
    })
}

/// The ready top entry and its plan, refused unless every item preflights.
fn ready_plan(
    shared: &Shared,
    stack: &UndoStack,
    direction: Direction,
    provider_identity: &ProviderIdentity,
) -> std::result::Result<(UndoReceipt, ReversePlan), UndoSubmitError> {
    let receipt = match stack.top() {
        RecoveredUndo::Empty => return Err(UndoSubmitError::Empty),
        RecoveredUndo::Ready(receipt) => receipt,
        RecoveredUndo::Unavailable(descriptor) => {
            return Err(UndoSubmitError::Unavailable {
                reason: descriptor.reason().to_owned(),
            });
        }
        RecoveredUndo::Consuming { .. } => return Err(UndoSubmitError::Consuming),
        RecoveredUndo::Spent(_) => return Err(UndoSubmitError::Spent),
    };
    let plan = direction.plan(&receipt)?;
    if !reverse_plan_matches_provider(&plan, provider_identity) {
        return Err(UndoSubmitError::Unavailable {
            reason: foreign_provider(direction),
        });
    }
    // Before the checks, which are faster in different folders too.
    let plan =
        if cfg!(windows) && direction == Direction::Undo && shared.provider.parallel_items() > 1 {
            plan.spread_moves()
        } else {
            plan
        };
    preflight_reverse_plan_with_trash(&plan, provider_identity, &*shared.provider, &*shared.trash)
        .map_err(|source| UndoSubmitError::Preflight {
            target: reverse_preflight_target(&plan, &source),
            source,
        })?;
    Ok((receipt, plan))
}

/// See [`Engine::undo_departures`].
pub(super) fn departures(shared: &Shared, direction: Direction) -> Vec<(VPath, VPath)> {
    let stack = lock(direction.stack(shared));
    let TopRef::Ready(receipt) = stack.top_ref() else {
        return Vec::new();
    };
    // Submission reports why a plan is refused.
    let Ok(plan) = direction.plan(receipt) else {
        return Vec::new();
    };
    drop(stack);
    let mut moves: Vec<(VPath, VPath)> = Vec::new();
    // Names that swap places go through a temporary one: follow each entry to
    // where it ends up.
    let mut by_destination: HashMap<VPath, usize> = HashMap::new();
    for item in plan.items() {
        let (from, to) = match item {
            ReversePlanItem::Relocate {
                source,
                destination,
                ..
            } => (source, destination),
            ReversePlanItem::RestoreCrossVolumeMove { from, to, .. } => (to, from),
            ReversePlanItem::RemoveCreated { target, .. }
            | ReversePlanItem::RemoveLink { target, .. } => (target, target),
            ReversePlanItem::RestoreReplaced { .. }
            | ReversePlanItem::RestoreTrashed { .. }
            | ReversePlanItem::CreateDirectory { .. } => continue,
        };
        let index = by_destination.remove(from.path()).unwrap_or_else(|| {
            moves.push((from.path().clone(), to.path().clone()));
            moves.len() - 1
        });
        moves[index].1 = to.path().clone();
        by_destination.insert(to.path().clone(), index);
    }
    moves
}

/// Why the storage identity blocks `direction`, naming that direction.
fn identity_reason(direction: Direction, issue: ProviderIdentityIssue) -> String {
    match issue {
        ProviderIdentityIssue::Unconfigured => {
            format!("{} requires a stable storage identity", direction.label())
        }
        ProviderIdentityIssue::Changed | ProviderIdentityIssue::Drive => issue.reason().to_owned(),
    }
}

fn foreign_provider(direction: Direction) -> String {
    format!(
        "{} needs the drive this step was made on. It is not connected, or another one took its place",
        direction.label()
    )
}

/// The top of `direction`'s stack as frontends show it. Any unfinished
/// mutating job masks it as busy.
///
/// Reads the top entry by reference and caches the plan/provider readiness
/// check on the stack, avoiding cloning large [`UndoReceipt`]s or rebuilding
/// 100k-item reverse plans on every poll.
pub(super) fn status(shared: &Shared, direction: Direction) -> EngineUndoStatus {
    if any_unfinished(shared) {
        return EngineUndoStatus::Busy;
    }
    let has_journal = lock(&shared.journal).is_some();
    let provider_identity = validated_provider_identity(shared);
    let mut stack = lock(direction.stack(shared));
    let (descriptor, key) = match stack.top_ref() {
        TopRef::Empty | TopRef::Spent => return EngineUndoStatus::Empty,
        TopRef::Consuming => return EngineUndoStatus::Busy,
        TopRef::Unavailable(descriptor) => {
            return EngineUndoStatus::Unavailable(descriptor.clone());
        }
        TopRef::Ready(receipt) => {
            let label = direction.label();
            if !has_journal {
                return unavailable_status(receipt, format!("{label} requires a durable queue"));
            }
            let descriptor = EngineUndoDescriptor {
                source_job_id: receipt.source_job_id(),
                origin: receipt.origin(),
                submission_sequence: receipt.submission_sequence(),
            };
            let key = (receipt.source_job_id().get(), receipt.submission_sequence());
            (descriptor, key)
        }
    };
    let label = direction.label();
    let provider_identity = match provider_identity {
        Ok(identity) => identity,
        Err(issue) => {
            return EngineUndoStatus::Unavailable(UndoUnavailable::new(
                descriptor.source_job_id,
                descriptor.origin,
                descriptor.submission_sequence,
                identity_reason(direction, issue),
            ));
        }
    };
    if let Some(cached) = stack.cached_ready_check(direction.cache_tag(), key, &provider_identity) {
        return match cached {
            Ok(()) => EngineUndoStatus::Ready(descriptor),
            Err(reason) => EngineUndoStatus::Unavailable(UndoUnavailable::new(
                descriptor.source_job_id,
                descriptor.origin,
                descriptor.submission_sequence,
                reason.clone(),
            )),
        };
    }
    let result = match stack.top_ref() {
        TopRef::Ready(receipt) => match direction.plan(receipt) {
            Ok(plan) => {
                if reverse_plan_matches_provider(&plan, &provider_identity) {
                    Ok(())
                } else {
                    Err(foreign_provider(direction))
                }
            }
            Err(error) => Err(format!("{label} plan is not supported: {error}")),
        },
        _ => return EngineUndoStatus::Empty,
    };
    stack.set_cached_ready_check(
        direction.cache_tag(),
        key,
        provider_identity,
        result.clone(),
    );
    match result {
        Ok(()) => EngineUndoStatus::Ready(descriptor),
        Err(reason) => EngineUndoStatus::Unavailable(UndoUnavailable::new(
            descriptor.source_job_id,
            descriptor.origin,
            descriptor.submission_sequence,
            reason,
        )),
    }
}

/// Finish a submission a crash interrupted after its prepared record:
/// journal the job if it never was, then spend the entry. Exactly once.
pub(super) fn recover_consuming(shared: &Arc<Shared>, direction: Direction) -> Result<()> {
    let consuming = lock(direction.stack(shared)).consuming();
    let Some((receipt, job)) = consuming else {
        return Ok(());
    };
    if !lock(&shared.jobs).contains_key(&job.get()) {
        let plan = direction
            .plan(&receipt)
            .map_err(|error| OpsError::Journal {
                message: format!(
                    "cannot reconstruct prepared {} job: {error}",
                    direction.label().to_lowercase()
                ),
            })?;
        journal_write(shared, |journal| {
            direction.record_submitted(journal, job, &receipt, plan.items())
        })?;
        let record = job_record(direction, &receipt, plan.items().to_vec(), true);
        shared.note_job_inserted(&record);
        lock(&shared.jobs).insert(job.get(), record);
    }
    journal_write(shared, |journal| direction.record_spent(journal, &receipt))?;
    lock(direction.stack(shared))
        .spend(receipt.source_job_id().get(), receipt.submission_sequence());
    Ok(())
}

/// A settled undo job feeds the redo stack; a settled redo job feeds the
/// undo stack. Every other job is left to ordinary undo arming.
pub(super) fn arm_reverse_job(shared: &Arc<Shared>, id: u64) {
    let jobs = lock(&shared.jobs);
    let Some(record) = jobs.get(&id).filter(|record| record.state.is_terminal()) else {
        return;
    };
    match record.spec.request {
        JobRequest::Undo { .. }
            if record.state == JobState::Completed && record.failures.is_empty() =>
        {
            let items = record.reverse_items.clone().unwrap_or_default();
            drop(jobs);
            arm_redo(shared, id, &items);
        }
        JobRequest::Redo {
            source_job_id,
            origin,
        } => {
            let candidate = UndoCandidate {
                source_job_id,
                origin,
                submission_sequence: id,
                facts: record.undo_facts.clone(),
            };
            drop(jobs);
            arm_redone(shared, candidate);
        }
        _ => {}
    }
}

/// A redo job pushes a normal undo entry under the original step's label.
fn arm_redone(shared: &Arc<Shared>, candidate: UndoCandidate) {
    let facts = &candidate.facts;
    if !facts.effects.is_empty() || !facts.unavailable_reasons.is_empty() {
        engine_undo::arm(shared, candidate);
    }
}

/// Push the receipt a clean undo job reversed: the undo stack's last spent
/// entry, proven to be this job's by planning it again. A failed or
/// cancelled undo arms nothing, since part of it may not have reversed.
fn arm_redo(shared: &Arc<Shared>, undo_job: u64, items: &[ReversePlanItem]) {
    let undone = lock(&shared.undo_stack)
        .spent()
        .filter(|receipt| {
            plan_reversal(receipt).is_ok_and(|plan| {
                // Receipts made before folder scheduling and single-worker jobs
                // keep the original order. Both orders must match exactly.
                plan.items() == items || (cfg!(windows) && plan.spread_moves().items() == items)
            })
        })
        .cloned();
    let Some(undone) = undone else {
        return;
    };
    engine_undo::refresh_preserved_targets_after_undo(shared, &undone);
    let (source, origin) = (undone.source_job_id(), undone.origin());
    let reason = if engine_undo::is_managed(shared, &undone) {
        Some(MANAGED_REDO_REASON)
    } else {
        redo_unavailable_reason(&undone)
    };
    let entry = match reason {
        None => StackEntry::ready(
            UndoReceipt::new(source, origin, undo_job, undone.effects().to_vec()),
            0,
        ),
        Some(reason) => StackEntry::barrier(UndoUnavailable::new(source, origin, undo_job, reason)),
    };
    let mut stack = lock(&shared.redo_stack);
    if stack.knows(undo_job)
        || journal_write(shared, |journal| journal.record_redo_entry(&entry)).is_err()
    {
        return;
    }
    stack.insert(entry);
    let limits = *lock(&shared.undo_limits);
    let _ = evict_over_limits(shared, &mut stack, limits);
}

/// Durably drop bottom redo entries beyond the step limit.
pub(super) fn evict_over_limits(
    shared: &Arc<Shared>,
    stack: &mut UndoStack,
    limits: UndoLimits,
) -> Result<()> {
    for (source, sequence) in stack.over_limits(limits) {
        journal_write(shared, |journal| {
            journal.record_redo_evicted(source, sequence)
        })?;
        stack.evict(source, sequence);
    }
    Ok(())
}

/// Durably empty the redo stack before admitting a mutating job.
pub(super) fn clear_for_submission(shared: &Arc<Shared>, request: &JobRequest) -> Result<()> {
    if matches!(request, JobRequest::TestArchive { .. }) {
        return Ok(());
    }
    let mut stack = lock(&shared.redo_stack);
    if stack.entries().is_empty() {
        return Ok(());
    }
    journal_write(shared, Journal::record_redo_cleared)?;
    stack.clear();
    Ok(())
}

/// What one finished item of job `id` realized, when `id` is a redo job:
/// the relocation it repeated, or the directory it created with a fresh
/// proof taken at once, so the redone step can be undone again.
pub(super) fn realized(
    shared: &Shared,
    id: u64,
    item: &ReversePlanItem,
    outcome: &ReverseItemOutcome,
) -> Realized {
    let redo = lock(&shared.jobs)
        .get(&id)
        .is_some_and(|record| matches!(record.spec.request, JobRequest::Redo { .. }));
    match (redo, item, outcome) {
        (
            true,
            ReversePlanItem::Relocate {
                source,
                destination,
                identity,
                ..
            },
            ReverseItemOutcome::Relocated,
        ) => (
            vec![UndoEffect::Relocated {
                from: source.clone(),
                to: destination.clone(),
                identity: identity.clone(),
            }],
            Vec::new(),
        ),
        (
            true,
            ReversePlanItem::CreateDirectory { target },
            ReverseItemOutcome::DirectoryCreated,
        ) => match shared.provider.capture_mutation_proof(target.path()) {
            Ok(proof) => (
                vec![UndoEffect::Created {
                    target: target.clone(),
                    proof,
                }],
                Vec::new(),
            ),
            Err(_) => (Vec::new(), vec![UNPROVEN_RESULT_REASON.to_owned()]),
        },
        _ => Realized::default(),
    }
}

/// Keep item `index`'s realized effects on its job, in item order.
pub(super) fn note_realized(record: &mut JobRecord, index: usize, realized: &Realized) {
    let (effects, reasons) = realized;
    record
        .undo_effect_items
        .extend(std::iter::repeat_n(index, effects.len()));
    record.undo_facts.effects.extend(effects.iter().cloned());
    record
        .undo_facts
        .unavailable_reasons
        .extend(reasons.iter().cloned());
}

/// Whether an undo or redo job may touch a path `touches` accepts; a job
/// whose plan is not known yet may touch anything.
pub(super) fn reverse_job_touches(record: &JobRecord, touches: impl Fn(&VPath) -> bool) -> bool {
    let item_touches = |item: &ReversePlanItem| match item {
        ReversePlanItem::RemoveLink { target, .. }
        | ReversePlanItem::RemoveCreated { target, .. }
        | ReversePlanItem::CreateDirectory { target } => touches(target.path()),
        ReversePlanItem::Relocate {
            source,
            destination,
            ..
        } => touches(source.path()) || touches(destination.path()),
        ReversePlanItem::RestoreReplaced { target, backup, .. } => {
            touches(target.path()) || touches(backup.destination().path())
        }
        ReversePlanItem::RestoreTrashed { original, .. } => touches(original.path()),
        ReversePlanItem::RestoreCrossVolumeMove { from, to, .. } => {
            touches(from.path()) || touches(to.path())
        }
    };
    record
        .reverse_items
        .as_ref()
        .is_none_or(|items| items.iter().any(item_touches))
}

/// Visit every path a reverse job's known plan touches. Returns `false` if the
/// plan is not known yet (caller must assume any target may be touched).
pub(super) fn for_each_reverse_job_path(record: &JobRecord, mut visit: impl FnMut(&VPath)) -> bool {
    let Some(items) = record.reverse_items.as_ref() else {
        return false;
    };
    for item in items {
        match item {
            ReversePlanItem::RemoveLink { target, .. }
            | ReversePlanItem::RemoveCreated { target, .. }
            | ReversePlanItem::CreateDirectory { target } => visit(target.path()),
            ReversePlanItem::Relocate {
                source,
                destination,
                ..
            } => {
                visit(source.path());
                visit(destination.path());
            }
            ReversePlanItem::RestoreReplaced { target, backup, .. } => {
                visit(target.path());
                visit(backup.destination().path());
            }
            ReversePlanItem::RestoreTrashed { original, .. } => visit(original.path()),
            ReversePlanItem::RestoreCrossVolumeMove { from, to, .. } => {
                visit(from.path());
                visit(to.path());
            }
        }
    }
    true
}
