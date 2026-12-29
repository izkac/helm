//! Journal side of the undo stack: replay rules, the writer's format choice,
//! and compaction re-emission.
//!
//! From format 15 the undo records have stack semantics: ready receipts and
//! barriers are pushed by submission sequence, a spend or an eviction removes
//! one exact entry. Older journals replay with the single-slot rule (the
//! newest submission sequence wins), so an upgraded queue opens with at most
//! one entry and never revives a receipt whose backups were already retired.
//! The writer declares format 15 only before the first record whose meaning
//! differs between the two rules, like every other lazy format transition.

use std::collections::{BTreeMap, BTreeSet};

use quickthorn_api::JobId;

use super::journal_redo::ReplayedRedo;
use super::{Record, RecoveredBackup, UNDO_RECORD_VERSION, UNDO_STACK_FORMAT_VERSION};
use crate::journal::RecoveredUndo;
use crate::undo::{BackupOwnership, UndoReceipt};
use crate::undo_stack::{StackEntry, UndoStack};

type BackupKey = (u64, usize);

/// `(source job, submission sequence)` an undo record names.
fn undo_key(record: &Record) -> Option<(u64, u64)> {
    match record {
        Record::UndoReceipt { receipt, .. } => {
            Some((receipt.source_job_id().get(), receipt.submission_sequence()))
        }
        Record::UndoUnavailable { descriptor, .. } => Some((
            descriptor.source_job_id().get(),
            descriptor.submission_sequence(),
        )),
        Record::UndoReady {
            source_job,
            submission_sequence,
            ..
        }
        | Record::UndoSpent {
            source_job,
            submission_sequence,
            ..
        }
        | Record::UndoSpendPrepared {
            source_job,
            submission_sequence,
            ..
        }
        | Record::UndoEvicted {
            source_job,
            submission_sequence,
            ..
        } => Some((*source_job, *submission_sequence)),
        _ => None,
    }
}

/// Folds undo records in journal order.
#[derive(Debug, Default)]
pub(super) struct UndoReplay {
    stack_format: bool,
    receipts: BTreeMap<(u64, u64), UndoReceipt>,
    stack: UndoStack,
    /// Highest sequence any undo record named: the single-slot frontier.
    frontier: Option<u64>,
    /// Single-slot record naming nothing ready; compaction keeps it.
    unarmed: Option<Record>,
    max_job: u64,
    redo: ReplayedRedo,
}

impl UndoReplay {
    /// A format transition; at 15 the single slot becomes a stack.
    pub(super) fn version(&mut self, version: u32) {
        if !self.stack_format && version >= UNDO_STACK_FORMAT_VERSION {
            self.retire_superseded();
            self.unarmed = None;
            self.stack_format = true;
        }
    }

    /// Single-slot replay dropped everything older than its frontier.
    fn retire_superseded(&mut self) {
        let retired = match (self.frontier, self.stack.entries().is_empty()) {
            (Some(frontier), true) => Some(frontier),
            (Some(frontier), false) => frontier.checked_sub(1),
            (None, _) => None,
        };
        if let Some(sequence) = retired {
            self.stack.retire(sequence);
        }
    }

    /// Apply one undo record. An eviction, and the size-limit barrier, also
    /// make the job's remaining overwrite backups pending cleanup: the record
    /// is the cleanup obligation, so a crash before the cleanup record loses
    /// nothing.
    pub(super) fn apply(
        &mut self,
        record: Record,
        backups: &BTreeMap<BackupKey, RecoveredBackup>,
        cleanups: &mut BTreeMap<BackupKey, BackupOwnership>,
    ) {
        if let Record::Redo { change, .. } = record {
            self.redo.apply(change);
            return;
        }
        let Some((source, sequence)) = undo_key(&record) else {
            return;
        };
        self.max_job = self.max_job.max(sequence);
        if let Record::UndoSpendPrepared { reverse_job, .. } = &record {
            self.max_job = self.max_job.max(*reverse_job);
        }
        let releases = matches!(
            record,
            Record::UndoUnavailable {
                releases_backups: true,
                ..
            }
        );
        if self.stack_format {
            if self.apply_stack(record, source, sequence).is_some() || releases {
                release_backups(source, backups, cleanups);
            }
        } else {
            self.apply_single_slot(record, source, sequence);
        }
        self.frontier = Some(self.frontier.map_or(sequence, |f| f.max(sequence)));
    }

    fn apply_stack(&mut self, record: Record, source: u64, sequence: u64) -> Option<StackEntry> {
        match record {
            Record::UndoReceipt { receipt, .. } => {
                self.receipts.insert((sequence, source), receipt);
            }
            Record::UndoReady { backup_bytes, .. } => {
                if let Some(receipt) = self.receipts.remove(&(sequence, source)) {
                    self.stack.insert(StackEntry::ready(receipt, backup_bytes));
                }
            }
            Record::UndoUnavailable { descriptor, .. } => {
                self.stack.insert(StackEntry::barrier(descriptor));
            }
            Record::UndoSpendPrepared { reverse_job, .. } => {
                self.stack
                    .mark_consuming(source, sequence, JobId::new(reverse_job));
            }
            Record::UndoSpent { .. } => {
                self.stack.spend(source, sequence);
            }
            Record::UndoEvicted { .. } => return self.stack.evict(source, sequence),
            _ => {}
        }
        None
    }

    /// The pre-15 rule: a record older than the frontier changes nothing.
    fn apply_single_slot(&mut self, record: Record, source: u64, sequence: u64) {
        let current = self.frontier.is_none_or(|frontier| sequence >= frontier);
        if let Record::UndoReceipt { receipt, version } = record {
            if current {
                self.stack.replace_with(None);
                self.unarmed = Some(Record::UndoReceipt {
                    version,
                    receipt: receipt.clone(),
                });
            }
            self.receipts.insert((sequence, source), receipt);
            return;
        }
        if !current {
            return;
        }
        let armed = match &record {
            Record::UndoReady { backup_bytes, .. } => {
                let ready = self.receipts.get(&(sequence, source)).cloned();
                let armed = ready.is_some();
                self.stack
                    .replace_with(ready.map(|receipt| StackEntry::ready(receipt, *backup_bytes)));
                armed
            }
            Record::UndoUnavailable { descriptor, .. } => {
                self.stack
                    .replace_with(Some(StackEntry::barrier(descriptor.clone())));
                true
            }
            Record::UndoSpent { .. } => self.stack.spend(source, sequence),
            Record::UndoSpendPrepared { reverse_job, .. } => {
                self.stack
                    .mark_consuming(source, sequence, JobId::new(*reverse_job))
            }
            _ => true,
        };
        if !armed {
            self.stack.replace_with(None);
        }
        self.unarmed = (!armed).then_some(record);
    }

    pub(super) fn finish(mut self) -> ReplayedUndo {
        if !self.stack_format {
            self.retire_superseded();
        }
        ReplayedUndo {
            stack: self.stack,
            stack_format: self.stack_format,
            frontier: self.frontier,
            unarmed: self.unarmed,
            max_job: self.max_job,
            redo: self.redo,
        }
    }
}

/// Schedule every backup the evicted entry's job still owns.
fn release_backups(
    job: u64,
    backups: &BTreeMap<BackupKey, RecoveredBackup>,
    cleanups: &mut BTreeMap<BackupKey, BackupOwnership>,
) {
    for (key, backup) in backups.range((job, 0)..=(job, usize::MAX)) {
        cleanups.insert(*key, backup.ownership.clone());
    }
}

/// The undo stack a journal replayed to.
#[derive(Debug, Default)]
pub(crate) struct ReplayedUndo {
    pub(crate) stack: UndoStack,
    stack_format: bool,
    frontier: Option<u64>,
    unarmed: Option<Record>,
    max_job: u64,
    pub(crate) redo: ReplayedRedo,
}

impl ReplayedUndo {
    /// Single-slot view: the top entry, or what the last undo spent.
    pub(crate) fn view(&self) -> RecoveredUndo {
        self.stack.top()
    }

    /// Highest sequence any undo record named.
    pub(super) fn frontier(&self) -> Option<u64> {
        self.frontier
    }

    /// Highest job id named by an undo or redo record, their jobs included.
    pub(super) fn max_job(&self) -> u64 {
        self.max_job.max(self.redo.max_job())
    }

    /// Whether an undo or redo submission was prepared but not finished.
    pub(super) fn consuming(&self) -> bool {
        self.stack.consuming().is_some() || self.redo.consuming()
    }

    /// Re-emit the final state, redo stack last, into a compacted journal and
    /// return the lowest header format that replays it the same way. A
    /// journal already on the stack format stays on it.
    pub(super) fn compacted_into(self, out: &mut Vec<Record>) -> u32 {
        let spent = self.stack.spent().cloned();
        let spent_sequence = spent.as_ref().map(UndoReceipt::submission_sequence);
        if let Some(receipt) = spent {
            let (source_job, submission_sequence) =
                (receipt.source_job_id().get(), receipt.submission_sequence());
            out.extend(ready_records(receipt, 0));
            out.push(Record::UndoSpent {
                version: UNDO_RECORD_VERSION,
                source_job,
                submission_sequence,
            });
        }
        let retired = self
            .stack
            .retired()
            .filter(|retired| self.stack_format && spent_sequence < Some(*retired));
        if let Some(retired) = retired {
            out.push(Record::UndoEvicted {
                version: UNDO_RECORD_VERSION,
                source_job: retired,
                submission_sequence: retired,
            });
        }
        if self.stack.entries().is_empty() && spent_sequence.is_none() {
            out.extend(self.unarmed);
        }
        for entry in self.stack.entries() {
            match entry.state() {
                RecoveredUndo::Ready(receipt) => {
                    out.extend(ready_records(receipt.clone(), entry.backup_bytes()));
                }
                RecoveredUndo::Unavailable(descriptor) => out.push(Record::UndoUnavailable {
                    version: UNDO_RECORD_VERSION,
                    descriptor: descriptor.clone(),
                    releases_backups: false,
                }),
                _ => {}
            }
        }
        let undo_format = if self.stack_format {
            UNDO_STACK_FORMAT_VERSION
        } else {
            0
        };
        undo_format.max(self.redo.compacted_into(out))
    }
}

/// The record pushing a durable receipt onto the stack.
pub(super) fn ready_marker(receipt: &UndoReceipt, backup_bytes: u64) -> Record {
    Record::UndoReady {
        version: UNDO_RECORD_VERSION,
        source_job: receipt.source_job_id().get(),
        submission_sequence: receipt.submission_sequence(),
        backup_bytes,
    }
}

fn ready_records(receipt: UndoReceipt, backup_bytes: u64) -> [Record; 2] {
    let ready = ready_marker(&receipt, backup_bytes);
    [
        Record::UndoReceipt {
            version: UNDO_RECORD_VERSION,
            receipt,
        },
        ready,
    ]
}

/// The writer's summary of the durable undo stack.
#[derive(Debug, Clone, Default)]
pub(crate) struct DurableUndo {
    /// Live entry sequences, `true` while being consumed.
    live: BTreeMap<u64, bool>,
    /// Live entries that are barriers: their undo can never be invoked.
    barriers: BTreeSet<u64>,
    retired: Option<u64>,
    frontier: Option<u64>,
}

impl DurableUndo {
    pub(super) fn from_replay(replayed: &ReplayedUndo) -> Self {
        Self {
            live: replayed
                .stack
                .entries()
                .iter()
                .map(|entry| {
                    let consuming = matches!(entry.state(), RecoveredUndo::Consuming { .. });
                    (entry.key().1, consuming)
                })
                .collect(),
            barriers: replayed
                .stack
                .entries()
                .iter()
                .filter(|entry| matches!(entry.state(), RecoveredUndo::Unavailable(_)))
                .map(|entry| entry.key().1)
                .collect(),
            retired: replayed.stack.retired(),
            frontier: replayed.frontier,
        }
    }

    /// Whether `record` would replay differently under the single-slot rule.
    pub(super) fn needs_stack_format(&self, record: &Record) -> bool {
        let Some((_, sequence)) = undo_key(record) else {
            return false;
        };
        match record {
            Record::UndoSpent { .. } | Record::UndoSpendPrepared { .. } => self.live.len() > 1,
            Record::UndoEvicted { .. }
            | Record::UndoUnavailable {
                releases_backups: true,
                ..
            } => true,
            _ => !self.live.is_empty() || self.frontier.is_some_and(|frontier| sequence < frontier),
        }
    }

    /// Account for one durable undo record.
    pub(super) fn note(&mut self, record: &Record) {
        let Some((_, sequence)) = undo_key(record) else {
            return;
        };
        self.frontier = Some(self.frontier.map_or(sequence, |f| f.max(sequence)));
        match record {
            Record::UndoReady { .. } => {
                self.live.insert(sequence, false);
                self.barriers.remove(&sequence);
            }
            Record::UndoUnavailable { .. } => {
                self.live.insert(sequence, false);
                self.barriers.insert(sequence);
            }
            Record::UndoSpendPrepared { .. } => {
                if let Some(consuming) = self.live.get_mut(&sequence) {
                    *consuming = true;
                }
            }
            Record::UndoSpent { .. } | Record::UndoEvicted { .. } => {
                self.live.remove(&sequence);
                self.barriers.remove(&sequence);
                self.retired = Some(self.retired.map_or(sequence, |r| r.max(sequence)));
            }
            _ => {}
        }
    }

    /// Whether the journal proves that `job`'s undo can no longer be invoked:
    /// it is a barrier, or it is not on the stack and was consumed, evicted or
    /// superseded.
    pub(crate) fn proves_obsolete(&self, job: JobId) -> bool {
        let job = job.get();
        if self.live.values().any(|consuming| *consuming) {
            return false;
        }
        if self.barriers.contains(&job) {
            return true;
        }
        if self.live.contains_key(&job) {
            return false;
        }
        self.retired.is_some_and(|retired| job <= retired)
            || self.live.keys().next_back().is_some_and(|top| *top > job)
    }
}
