//! Journal side of the redo stack: its records, replay, compaction and the
//! writer methods the engine calls.
//!
//! Every redo stack change is one [`Record::Redo`]. The writer declares
//! format 15 before the first one, so an older build refuses the journal
//! instead of skipping records it does not understand. Older journals hold no
//! redo records and open with an empty redo stack. A ready entry carries its
//! whole receipt in one record, so a torn write can never arm half an entry.

use quickthorn_api::JobId;
use serde::{Deserialize, Serialize};

use super::{
    Journal, Record, Recovered, RecoveredUndo, RequestRecord, UNDO_RECORD_VERSION,
    UNDO_STACK_FORMAT_VERSION,
};
use crate::error::Result;
use crate::reverse::ReversePlanItem;
use crate::undo::{UndoReceipt, UndoUnavailable};
use crate::undo_stack::{StackEntry, UndoStack};

/// One durable change to the redo stack.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub(super) enum RedoChange {
    /// Push an undone receipt that can be replayed forward.
    Ready { receipt: UndoReceipt },
    /// Push an undone step that cannot be redone, with the reason.
    Unavailable { descriptor: UndoUnavailable },
    /// A redo job is being committed; the entry is never offered again.
    SpendPrepared {
        source_job: u64,
        submission_sequence: u64,
        redo_job: u64,
    },
    /// The redo job is durable; the entry left the stack.
    Spent {
        source_job: u64,
        submission_sequence: u64,
    },
    /// The entry fell off the bottom of the step limit.
    Evicted {
        source_job: u64,
        submission_sequence: u64,
    },
    /// A new ordinary job was submitted: nothing undone can be redone now.
    Cleared,
}

/// The redo stack a journal replayed to.
#[derive(Debug, Default)]
pub(crate) struct ReplayedRedo {
    pub(crate) stack: UndoStack,
    max_job: u64,
}

impl ReplayedRedo {
    pub(super) fn apply(&mut self, change: RedoChange) {
        match change {
            RedoChange::Ready { receipt } => {
                self.note(receipt.submission_sequence());
                self.stack.insert(StackEntry::ready(receipt, 0));
            }
            RedoChange::Unavailable { descriptor } => {
                self.note(descriptor.submission_sequence());
                self.stack.insert(StackEntry::barrier(descriptor));
            }
            RedoChange::SpendPrepared {
                source_job,
                submission_sequence,
                redo_job,
            } => {
                self.note(redo_job);
                self.stack
                    .mark_consuming(source_job, submission_sequence, JobId::new(redo_job));
            }
            RedoChange::Spent {
                source_job,
                submission_sequence,
            } => {
                self.stack.spend(source_job, submission_sequence);
            }
            RedoChange::Evicted {
                source_job,
                submission_sequence,
            } => {
                self.stack.evict(source_job, submission_sequence);
            }
            RedoChange::Cleared => self.stack.clear(),
        }
    }

    fn note(&mut self, job: u64) {
        self.max_job = self.max_job.max(job);
    }

    /// Highest job id a redo record named, redo jobs included.
    pub(super) fn max_job(&self) -> u64 {
        self.max_job
    }

    pub(super) fn consuming(&self) -> bool {
        self.stack.consuming().is_some()
    }

    /// Re-emit the live entries; returns the header format they need.
    pub(super) fn compacted_into(&self, out: &mut Vec<Record>) -> u32 {
        let before = out.len();
        out.extend(
            self.stack
                .entries()
                .iter()
                .filter_map(|entry| entry_change(entry).map(redo_record)),
        );
        if out.len() > before {
            UNDO_STACK_FORMAT_VERSION
        } else {
            0
        }
    }
}

fn entry_change(entry: &StackEntry) -> Option<RedoChange> {
    match entry.state() {
        RecoveredUndo::Ready(receipt) => Some(RedoChange::Ready {
            receipt: receipt.clone(),
        }),
        RecoveredUndo::Unavailable(descriptor) => Some(RedoChange::Unavailable {
            descriptor: descriptor.clone(),
        }),
        _ => None,
    }
}

fn redo_record(change: RedoChange) -> Record {
    Record::Redo {
        version: UNDO_RECORD_VERSION,
        change,
    }
}

impl Recovered {
    /// Top of the durable redo stack (or what the last redo spent).
    pub fn redo(&self) -> RecoveredUndo {
        self.undo_replay.redo.stack.top()
    }
}

impl Journal {
    fn append_redo(&mut self, change: RedoChange) -> Result<()> {
        self.declare_format(UNDO_STACK_FORMAT_VERSION)?;
        self.append(&redo_record(change))
    }

    /// Durably push one ready or unavailable entry onto the redo stack.
    pub(crate) fn record_redo_entry(&mut self, entry: &StackEntry) -> Result<()> {
        match entry_change(entry) {
            Some(change) => self.append_redo(change),
            None => Ok(()),
        }
    }

    /// Durably stop offering a redo entry before its redo job is committed.
    pub fn record_redo_spend_prepared(
        &mut self,
        receipt: &UndoReceipt,
        redo_job: JobId,
    ) -> Result<()> {
        self.append_redo(RedoChange::SpendPrepared {
            source_job: receipt.source_job_id().get(),
            submission_sequence: receipt.submission_sequence(),
            redo_job: redo_job.get(),
        })
    }

    /// Durably consume one exact redo entry once its redo job is durable.
    pub(crate) fn record_redo_spent(&mut self, receipt: &UndoReceipt) -> Result<()> {
        self.append_redo(RedoChange::Spent {
            source_job: receipt.source_job_id().get(),
            submission_sequence: receipt.submission_sequence(),
        })
    }

    /// Durably drop the bottom redo entry beyond the step limit.
    pub(crate) fn record_redo_evicted(&mut self, source_job: u64, sequence: u64) -> Result<()> {
        self.append_redo(RedoChange::Evicted {
            source_job,
            submission_sequence: sequence,
        })
    }

    /// Durably empty the redo stack before a new ordinary job is submitted.
    pub(crate) fn record_redo_cleared(&mut self) -> Result<()> {
        self.append_redo(RedoChange::Cleared)
    }

    /// Durably submit one redo job replaying `receipt` through `items`.
    pub(crate) fn submitted_redo(
        &mut self,
        job: JobId,
        receipt: &UndoReceipt,
        items: &[ReversePlanItem],
    ) -> Result<()> {
        self.declare_format(UNDO_STACK_FORMAT_VERSION)?;
        let request = RequestRecord::Redo {
            source_job: receipt.source_job_id().get(),
            origin: receipt.origin(),
        };
        self.submitted_reverse_request(job, request, items)
    }
}
